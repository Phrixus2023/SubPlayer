//! 画面在 OpenGL 里的落点：一个 FBO + 一张纹理。
//!
//! render API 模式下 mpv 把视频帧画进 FBO，FBO 的颜色附件就是一张纹理；
//! 把这张纹理注册给 egui，egui 就能当普通图片铺在中央面板里，
//! 于是我们的 UI 可以直接叠在画面上（悬浮 HUD）。
//!
//! 尺寸变了就得重建 FBO 和纹理（mpv 要按目标尺寸渲染），
//! 重建时用 `replace_native_texture` 换掉 egui 里登记的那张。
use anyhow::{anyhow, Result};
use glow::HasContext;

use crate::mpv::render::MpvOpenGlFbo;

/// 视频画面的落点
pub struct VideoSurface {
    fbo: Option<glow::Framebuffer>,
    texture: Option<glow::Texture>,
    w: u32,
    h: u32,
    /// egui 里的纹理 id
    texture_id: Option<egui::TextureId>,
}

impl VideoSurface {
    pub fn new() -> VideoSurface {
        VideoSurface {
            fbo: None,
            texture: None,
            w: 0,
            h: 0,
            texture_id: None,
        }
    }

    /// egui 纹理 id（还没建好时是 None）
    pub fn texture_id(&self) -> Option<egui::TextureId> {
        self.texture_id
    }

    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    /// 给 mpv 用的 FBO 描述
    pub fn fbo(&self) -> MpvOpenGlFbo {
        MpvOpenGlFbo {
            // glow 的 Framebuffer 是 NonZeroU32 的新类型，mpv 要的是裸的 GL 名字
            fbo: self.fbo.map(|f| f.0.get() as i32).unwrap_or(0),
            w: self.w as i32,
            h: self.h as i32,
            internal_format: glow::RGBA8 as i32,
        }
    }

    /// 保证有一张 `w`×`h` 的可用纹理；尺寸不对就重建。
    pub fn ensure_size(
        &mut self,
        gl: &glow::Context,
        painter: &mut egui_glow::Painter,
        w: u32,
        h: u32,
    ) -> Result<()> {
        if w < 16 || h < 16 {
            return Err(anyhow!("画面尺寸太小：{w}×{h}"));
        }
        if self.texture_id.is_some() && self.w == w && self.h == h {
            return Ok(());
        }

        // 先把旧的帧缓冲扔掉（纹理由 egui 那边换）
        self.destroy(gl, painter);

        unsafe {
            let texture = gl
                .create_texture()
                .map_err(|e| anyhow!("建纹理失败：{e}"))?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w as i32,
                h as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            // 线性过滤 + 边缘夹取，别让画面边缘出现黑缝
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);

            let fbo = gl
                .create_framebuffer()
                .map_err(|e| anyhow!("建帧缓冲失败：{e}"))?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            if status != glow::FRAMEBUFFER_COMPLETE {
                gl.delete_framebuffer(fbo);
                gl.delete_texture(texture);
                return Err(anyhow!("帧缓冲不完整（状态 {status:#x}）"));
            }

            self.fbo = Some(fbo);
            self.texture = Some(texture);
            self.w = w;
            self.h = h;
            match self.texture_id {
                Some(id) => painter.replace_native_texture(id, texture),
                None => self.texture_id = Some(painter.register_native_texture(texture)),
            }
        }
        Ok(())
    }

    /// 销毁 GL 对象。
    ///
    /// 纹理不在这儿删：注册给 egui 之后它归 egui 管，
    /// 换纹理时用 `replace_native_texture`，旧的由 egui 在下次 paint 时删。
    pub fn destroy(&mut self, gl: &glow::Context, _painter: &mut egui_glow::Painter) {
        self.texture = None;
        if let Some(fbo) = self.fbo.take() {
            unsafe {
                gl.delete_framebuffer(fbo);
            }
        }
        self.w = 0;
        self.h = 0;
    }
}
