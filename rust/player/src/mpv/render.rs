//! libmpv 的 render API（OpenGL 后端）声明与封装。
//!
//! render API 是 mpv 的「把画面交给我画」模式：mpv 不再自己开窗口，
//! 而是把视频帧渲染到我们提供的 OpenGL FBO 里。这样画面就变成了
//! 一张普通纹理，egui 可以把它当背景图铺上，再在上面叠自己的 UI——
//! 这就是「悬浮 HUD」的前提。
//!
//! 规矩（render.h 里写死的，违反就出玄学问题）：
//! - 所有 mpv_render_* 调用必须在**同一个线程**（我们就是主线程）
//! - 调用时 OpenGL 上下文必须是 current，且和创建 render context 时同一个
//! - 参数数组以 type==0 结尾
//!
//! 结构体布局以 vendor/mpv/include/mpv/render.h、render_gl.h 为准。
#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, Result};

use super::ffi::MpvHandle;

// ---- mpv_render_param_type（render.h）----
pub const MPV_RENDER_PARAM_INVALID: c_int = 0;
pub const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
pub const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
pub const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
pub const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;
pub const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;

/// render API 类型（render.h）
pub const MPV_RENDER_API_TYPE_OPENGL: &[u8] = b"opengl\0";

/// `mpv_render_context_update()` 的返回值：有新帧要画
pub const MPV_RENDER_UPDATE_FRAME: u64 = 1;

/// `mpv_render_param`：两个字段，顺序由 mpv 保证（render.h 明说）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MpvRenderParam {
    pub param_type: c_int,
    pub data: *mut c_void,
}

impl MpvRenderParam {
    pub fn new(param_type: c_int, data: *mut c_void) -> MpvRenderParam {
        MpvRenderParam { param_type, data }
    }
}

/// `mpv_opengl_init_params`（render_gl.h）
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MpvOpenGlInitParams {
    pub get_proc_address: Option<
        unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    >,
    pub get_proc_address_ctx: *mut c_void,
}

/// `mpv_opengl_fbo`（render_gl.h）
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MpvOpenGlFbo {
    pub fbo: c_int,
    pub w: c_int,
    pub h: c_int,
    pub internal_format: c_int,
}

// ---- 函数指针类型 ----
pub type RenderContextCreateFn = unsafe extern "C" fn(
    *mut *mut c_void,
    MpvHandle,
    *mut MpvRenderParam,
) -> c_int;
pub type RenderContextSetUpdateCallbackFn =
    unsafe extern "C" fn(*mut c_void, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void);
pub type RenderContextUpdateFn = unsafe extern "C" fn(*mut c_void) -> u64;
pub type RenderContextRenderFn = unsafe extern "C" fn(*mut c_void, *mut MpvRenderParam);
pub type RenderContextFreeFn = unsafe extern "C" fn(*mut c_void);

/// 一个 render context。
///
/// 内部只存裸指针，所有方法都要求调用时 OpenGL 上下文是 current 的。
pub struct RenderContext {
    ctx: *mut c_void,
    /// mpv 有新帧时置位；由 mpv 的回调线程写，我们在渲染线程读。
    /// 放在 Box 里保证地址稳定，回调拿到的裸指针一直有效。
    frame_pending: Box<AtomicBool>,
    free_fn: RenderContextFreeFn,
    update_fn: RenderContextUpdateFn,
}

// mpv 的更新回调可能被从别的线程调用，所以回调里只碰一个原子量。
unsafe extern "C" fn on_update(cb_ctx: *mut c_void) {
    if cb_ctx.is_null() {
        return;
    }
    let flag = &*(cb_ctx as *const AtomicBool);
    flag.store(true, Ordering::Relaxed);
}

impl RenderContext {
    /// 创建 render context。
    ///
    /// `get_proc_address` 用来让 mpv 拿到 OpenGL 函数指针——我们把自己的
    /// loader 传进去，mpv 就用我们的上下文，不自己加载 GL 库。
    pub fn new(
        create: RenderContextCreateFn,
        set_update_callback: RenderContextSetUpdateCallbackFn,
        update_fn: RenderContextUpdateFn,
        free_fn: RenderContextFreeFn,
        mpv: MpvHandle,
        get_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
        proc_ctx: *mut c_void,
    ) -> Result<RenderContext> {
        let mut init = MpvOpenGlInitParams {
            get_proc_address: Some(get_proc_address),
            get_proc_address_ctx: proc_ctx,
        };
        let api_type = MPV_RENDER_API_TYPE_OPENGL.as_ptr() as *mut c_void;
        let mut params = [
            MpvRenderParam::new(MPV_RENDER_PARAM_API_TYPE, api_type),
            MpvRenderParam::new(
                MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                &mut init as *mut MpvOpenGlInitParams as *mut c_void,
            ),
            MpvRenderParam::new(MPV_RENDER_PARAM_INVALID, std::ptr::null_mut()),
        ];

        let mut ctx: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { create(&mut ctx, mpv, params.as_mut_ptr()) };
        if rc < 0 {
            return Err(anyhow!("mpv_render_context_create 失败（错误码 {rc}）"));
        }
        if ctx.is_null() {
            return Err(anyhow!("mpv_render_context_create 返回了空指针"));
        }

        let flag = Box::new(AtomicBool::new(true));
        unsafe {
            (set_update_callback)(
                ctx,
                Some(on_update),
                &*flag as *const AtomicBool as *mut c_void,
            );
        }

        Ok(RenderContext {
            ctx,
            frame_pending: flag,
            free_fn,
            update_fn,
        })
    }

    /// 问 mpv 有没有新帧。
    ///
    /// mpv 文档要求：每次更新回调之后都要调一次这个函数。
    /// 返回值的 `MPV_RENDER_UPDATE_FRAME` 位表示「有新帧，该画了」。
    pub fn update(&self) -> u64 {
        let flags = unsafe { (self.update_fn)(self.ctx) };
        if flags & MPV_RENDER_UPDATE_FRAME != 0 {
            self.frame_pending.store(true, Ordering::Relaxed);
        }
        flags
    }

    /// 有没有新帧要画。
    ///
    /// 顺便把「待画」标志清掉——只有真的画了才需要再画。
    pub fn take_pending(&self) -> bool {
        self.frame_pending.swap(false, Ordering::Relaxed)
    }

    /// 强制下一次 render：用于首帧、FBO 重建或 seek 后尺寸不变但画面失效的情况。
    pub fn mark_pending(&self) {
        self.frame_pending.store(true, Ordering::Relaxed);
    }

    /// 把当前帧画进 FBO。
    ///
    /// `fbo` 是我们自己建的帧缓冲，`w`/`h` 是它的尺寸。
    /// `flip_y` 让 mpv 把画面上下翻转（OpenGL 与 egui 的原点方向相反）。
    pub fn render(
        &self,
        render: RenderContextRenderFn,
        fbo: MpvOpenGlFbo,
        block_for_target_time: bool,
        flip_y: bool,
    ) {
        let mut fbo = fbo;
        let mut block: c_int = if block_for_target_time { 1 } else { 0 };
        let mut flip: c_int = if flip_y { 1 } else { 0 };
        let mut params = [
            MpvRenderParam::new(
                MPV_RENDER_PARAM_OPENGL_FBO,
                &mut fbo as *mut MpvOpenGlFbo as *mut c_void,
            ),
            MpvRenderParam::new(
                MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                &mut block as *mut c_int as *mut c_void,
            ),
            MpvRenderParam::new(
                MPV_RENDER_PARAM_FLIP_Y,
                &mut flip as *mut c_int as *mut c_void,
            ),
            MpvRenderParam::new(MPV_RENDER_PARAM_INVALID, std::ptr::null_mut()),
        ];
        unsafe {
            (render)(self.ctx, params.as_mut_ptr());
        }
    }

    /// 释放（必须在 mpv 核心销毁之前）
    pub fn free(&mut self) {
        if !self.ctx.is_null() {
            unsafe { (self.free_fn)(self.ctx) };
            self.ctx = std::ptr::null_mut();
        }
    }
}

impl Drop for RenderContext {
    fn drop(&mut self) {
        // mpv 文档要求：必须先 mpv_render_context_free 再销毁 mpv 核心
        self.free();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_param_layout() {
        // 两个字段，顺序不能反（render.h 明确保证）
        let p = MpvRenderParam::new(MPV_RENDER_PARAM_API_TYPE, std::ptr::null_mut());
        assert_eq!(p.param_type, 1);
        assert!(p.data.is_null());
    }

    #[test]
    fn fbo_defaults_to_zero() {
        let f = MpvOpenGlFbo::default();
        assert_eq!(f.fbo, 0);
        assert_eq!(f.w, 0);
        assert_eq!(f.h, 0);
    }
}
