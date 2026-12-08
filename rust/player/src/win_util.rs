//! 原生窗口代码共用的小型 Win32 数据转换，不封装窗口生命周期。

use std::ffi::c_void;

pub type HWND = *mut c_void;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// GDI 文本使用的 UTF-16，不带结尾 NUL。
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// 注册类名、窗口标题等 API 需要的 NUL 结尾 UTF-16。
pub fn wide_cstr(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

pub fn contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}
