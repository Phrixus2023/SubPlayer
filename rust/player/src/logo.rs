//! 界面 logo：启动后还没打开任何媒体时，这块图标画在画面正中央。
//!
//! 图标在编译期嵌进 exe（`assets/icon-256.png`），运行时不依赖 assets 目录；
//! PNG 解码只用了 `png` 这个小依赖，不引入整套图像库。

use egui::{ColorImage, Context, TextureHandle, TextureOptions};

pub(crate) const ICON: &[u8] = include_bytes!("../assets/icon-256.png");

/// 解出 logo 纹理；解不开就返回 None，界面退化成只有提示卡（不会崩）
pub fn install(ctx: &Context) -> Option<TextureHandle> {
    let image = decode(ICON)?;
    Some(ctx.load_texture("logo", image, TextureOptions::LINEAR))
}

/// 解出未预乘的 RGBA 像素（宽, 高, 数据）。设置浮窗的 GDI 关于页要自己
/// 做缩放 + 与面板底色合成，直接拿原始像素比从 egui 纹理里取更干净。
pub(crate) fn decode_rgba(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut decoder = png::Decoder::new(bytes);
    // 调色板 / 灰度统一展开成 8 位彩色，省得下面再分支
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .chunks_exact(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .chunks_exact(2)
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Indexed => return None, // EXPAND 之后不该还留调色板
    };
    Some((info.width as usize, info.height as usize, rgba))
}

fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let (w, h, rgba) = decode_rgba(bytes)?;
    Some(ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_logo_decodes() {
        let img = decode(ICON).expect("内置 logo 解不开");
        let [w, h] = img.resolution();
        assert!(w >= 64 && h >= 64, "logo 太小：{w}x{h}");
        // 解出来必须是非透明像素（防止解出全透明，画上去什么都看不到）
        assert!(img.pixels().iter().any(|p| p.a() > 0), "logo 全是透明像素");
    }
}
