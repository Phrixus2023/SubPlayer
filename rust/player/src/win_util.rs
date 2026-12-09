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

/// 光标在屏幕上的位置（物理像素）。
///
/// 拿它和播放子窗口的屏幕矩形直接比，就不必操心窗口客户区原点、
/// DPI 缩放这些两套坐标各自怎么算——命中判定和拖动都用这一把尺子。
#[cfg(windows)]
pub fn cursor_screen() -> Option<(f32, f32)> {
    #[repr(C)]
    struct Pt {
        x: i32,
        y: i32,
    }
    extern "system" {
        fn GetCursorPos(p: *mut Pt) -> i32;
    }
    let mut pt = Pt { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut pt) == 0 {
            return None;
        }
    }
    Some((pt.x as f32, pt.y as f32))
}

#[cfg(not(windows))]
pub fn cursor_screen() -> Option<(f32, f32)> {
    None
}

/// 窗口的屏幕矩形：(left, top, width, height)，物理像素。
#[cfg(windows)]
pub fn window_screen_rect(hwnd: isize) -> Option<(f32, f32, f32, f32)> {
    let mut r = RECT::default();
    extern "system" {
        fn GetWindowRect(hwnd: isize, rect: *mut RECT) -> i32;
    }
    unsafe {
        if hwnd == 0 || GetWindowRect(hwnd, &mut r) == 0 {
            return None;
        }
    }
    Some((
        r.left as f32,
        r.top as f32,
        (r.right - r.left) as f32,
        (r.bottom - r.top) as f32,
    ))
}

#[cfg(not(windows))]
pub fn window_screen_rect(_hwnd: isize) -> Option<(f32, f32, f32, f32)> {
    None
}

/// 光标在窗口客户区里的位置（物理像素）。
///
/// 画面区被 mpv 的独立子窗口盖着，那上面的鼠标事件进不了 egui，
/// 「拖动画面上的字」只能靠系统这一路问。
#[cfg(windows)]
pub fn cursor_client(hwnd: isize) -> Option<(f32, f32)> {
    #[repr(C)]
    struct Pt {
        x: i32,
        y: i32,
    }
    extern "system" {
        fn GetCursorPos(p: *mut Pt) -> i32;
        fn ScreenToClient(h: isize, p: *mut Pt) -> i32;
    }
    let mut pt = Pt { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut pt) == 0 {
            return None;
        }
        if hwnd == 0 || ScreenToClient(hwnd, &mut pt) == 0 {
            return None;
        }
    }
    Some((pt.x as f32, pt.y as f32))
}

#[cfg(not(windows))]
pub fn cursor_client(_hwnd: isize) -> Option<(f32, f32)> {
    None
}

/// 左键、右键此刻是否按着（全局，不看窗口焦点）。
#[cfg(windows)]
pub fn mouse_buttons() -> (bool, bool) {
    extern "system" {
        fn GetAsyncKeyState(v: i32) -> i16;
    }
    unsafe {
        let down = |vk: i32| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
        (down(0x01), down(0x02)) // 左键、右键
    }
}

#[cfg(not(windows))]
pub fn mouse_buttons() -> (bool, bool) {
    (false, false)
}
