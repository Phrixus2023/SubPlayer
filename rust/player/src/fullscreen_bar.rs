//! 全屏时的一枚「退出全屏」小条。
//!
//! 全屏后主界面整条让位给画面：顶栏、底栏、窗口按钮全都不画了，于是除了
//! `Esc` / `F` 就没有别的出路——人一旦忘了快捷键，就只能干等着。
//!
//! 画面是 mpv 的子窗口（`WS_CHILD`）压在客户端上，egui 画的任何东西落进画面
//! 矩形都被整块吞掉，所以这枚小条只能是自己开一个顶层浮窗：鼠标一动就浮现，
//! 停手 2 秒自己收起来，点一下退出全屏。

#![allow(non_snake_case)]

use crate::win_util::{RECT};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

/// 内部圆角取主框架那一档的一半：Win11 给窗口的半径 8、内部一律 4。GDI 的 `RoundRect` /
/// `CreateRoundRectRgn` 收的是椭圆宽高，所以这里是 4 * 2。
const ROUND: i32 = 8;

type HWND = *mut c_void;
type HINSTANCE = *mut c_void;
type HBRUSH = *mut c_void;
type HFONT = *mut c_void;
type HDC = *mut c_void;
type WPARAM = usize;
type LPARAM = isize;
type LRESULT = isize;
type COLORREF = u32;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const GWLP_HWNDPARENT: i32 = -8;
const SW_HIDE: i32 = 0;
const SW_SHOWNOACTIVATE: i32 = 4;
const SWP_NOZORDER: u32 = 4;
const SWP_NOACTIVATE: u32 = 0x10;
const SRCCOPY: u32 = 0x00CC_0020;
const TRANSPARENT: i32 = 1;
const DEFAULT_CHARSET: u32 = 1;
const IDC_ARROW: usize = 32512;
const FONT_REGULAR: i32 = 400;
const MA_NOACTIVATE: LRESULT = 3;
const MONITOR_DEFAULTTONEAREST: u32 = 2;

const W: i32 = 150;
const H: i32 = 40;
/// 贴右下角放：字幕在画面中间偏下，摆在中间会压到字幕
const RIGHT_GAP: i32 = 26;
const BOTTOM_GAP: i32 = 40;

// 配色和其它浮窗一致
const C_BG: (u8, u8, u8) = (23, 26, 31);
const C_BG_HOT: (u8, u8, u8) = (40, 46, 57);
const C_BORDER: (u8, u8, u8) = (56, 64, 78);
const C_TEXT: (u8, u8, u8) = (232, 235, 241);

fn rgb(c: (u8, u8, u8)) -> COLORREF {
    (c.0 as u32) | ((c.1 as u32) << 8) | ((c.2 as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[repr(C)]
#[derive(Default)]
struct MONITORINFO {
    cb_size: u32,
    rc_monitor: RECT,
    rc_work: RECT,
    flags: u32,
}

#[repr(C)]
#[derive(Default)]
struct SIZE {
    cx: i32,
    cy: i32,
}

#[repr(C)]
#[derive(Default)]
struct PAINTSTRUCT {
    hdc: HDC,
    erase: i32,
    paint: RECT,
    restore: i32,
    inc_update: i32,
    reserved: [u8; 32],
}

#[repr(C)]
struct WNDCLASSEXW {
    cbSize: u32,
    style: u32,
    lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: HINSTANCE,
    hIcon: *mut c_void,
    hCursor: *mut c_void,
    hbrBackground: HBRUSH,
    menu_name: *const u16,
    class_name: *const u16,
    hIconSm: *mut c_void,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(wc: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
        menu: *mut c_void,
        instance: HINSTANCE,
        param: *const c_void,
    ) -> HWND;
    fn DefWindowProcW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
    fn DestroyWindow(hwnd: HWND) -> bool;
    fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> bool;
    fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: bool) -> bool;
    fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> bool;
    fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
    fn GetWindowLongPtrW(hwnd: HWND, index: i32) -> isize;
    fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, w: i32, h: i32, flags: u32) -> bool;
    fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    fn SetWindowRgn(hwnd: HWND, rgn: *mut c_void, redraw: bool) -> i32;
    fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> *mut c_void;
    fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> *mut c_void;
    fn MonitorFromWindow(hwnd: HWND, flags: u32) -> *mut c_void;
    fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MONITORINFO) -> bool;
    fn SetCapture(hwnd: HWND) -> HWND;
    fn ReleaseCapture() -> bool;
    fn GetCapture() -> HWND;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(color: COLORREF) -> HBRUSH;
    fn CreatePen(style: i32, width: i32, color: COLORREF) -> *mut c_void;
    fn SelectObject(dc: HDC, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> bool;
    fn DeleteDC(dc: HDC) -> bool;
    fn CreateCompatibleDC(dc: HDC) -> HDC;
    fn CreateCompatibleBitmap(dc: HDC, w: i32, h: i32) -> *mut c_void;
    fn BitBlt(dst: HDC, x: i32, y: i32, w: i32, h: i32, src: HDC, sx: i32, sy: i32, rop: u32) -> bool;
    fn RoundRect(dc: HDC, l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> bool;
    fn TextOutW(dc: HDC, x: i32, y: i32, s: *const u16, len: i32) -> bool;
    fn GetTextExtentPoint32W(dc: HDC, s: *const u16, len: i32, size: *mut SIZE) -> bool;
    fn SetBkMode(dc: HDC, mode: i32) -> i32;
    fn SetTextColor(dc: HDC, color: COLORREF) -> COLORREF;
    fn CreateFontW(
        height: i32,
        width: i32,
        esc: i32,
        orient: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out_precision: u32,
        clip: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> HFONT;
}

struct Inner {
    view: bool,
    shown: bool,
    hot: bool,
    down: bool,
    font: HFONT,
}

thread_local! {
    static STATE: RefCell<Option<Inner>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut Inner) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = s.borrow_mut();
        b.as_mut().map(f)
    })
}

fn round_frame(
    hdc: HDC,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
    fill: (u8, u8, u8),
    border: (u8, u8, u8),
    radius: i32,
) {
    unsafe {
        let radius = radius.min((r - l).min(b - t)).max(1);
        let br = CreateSolidBrush(rgb(fill));
        let old = SelectObject(hdc, br);
        let pen = CreatePen(0, 1, rgb(border));
        let op = SelectObject(hdc, pen);
        RoundRect(hdc, l, t, r, b, radius, radius);
        SelectObject(hdc, op);
        DeleteObject(pen);
        SelectObject(hdc, old);
        DeleteObject(br);
    }
}

unsafe fn paint(hwnd: HWND, hdc: HDC) {
    let mut rc = RECT::default();
    if !GetClientRect(hwnd, &mut rc) {
        return;
    }
    let (w, h) = (rc.right, rc.bottom);
    if w <= 0 || h <= 0 {
        return;
    }
    let hot = with_state(|i| i.hot).unwrap_or(false);
    let font = match with_state(|i| i.font) {
        Some(f) => f,
        None => return,
    };
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old = SelectObject(mem, bmp);

    round_frame(
        mem,
        0,
        0,
        w,
        h,
        if hot { C_BG_HOT } else { C_BG },
        C_BORDER, ROUND);
    SetBkMode(mem, TRANSPARENT);
    SelectObject(mem, font);
    SetTextColor(mem, rgb(C_TEXT));
    let t = wide("退出全屏");
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(mem, t.as_ptr(), t.len() as i32 - 1, &mut sz);
    TextOutW(mem, (w - sz.cx) / 2, (h - sz.cy) / 2, t.as_ptr(), t.len() as i32 - 1);

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint(hwnd, hdc);
            EndPaint(hwnd, &ps);
            0
        }
        // 不抢焦点：全屏的键盘（Esc / F）还留在主窗口那边
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        WM_MOUSEMOVE => {
            let inside = with_state(|i| {
                if i.hot {
                    false
                } else {
                    i.hot = true;
                    true
                }
            })
            .unwrap_or(false);
            if inside {
                let _ = InvalidateRect(hwnd, null(), false);
            }
            0
        }
        WM_LBUTTONDOWN => {
            with_state(|i| i.down = true);
            let _ = SetCapture(hwnd);
            0
        }
        WM_LBUTTONUP => {
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
            let was = with_state(|i| std::mem::replace(&mut i.down, false)).unwrap_or(false);
            if was {
                // 点一下就退全屏；主线程轮询拿走这个记号
                with_state(|i| i.view = true);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 全屏时的「退出全屏」小条（进程内只有一个）
pub struct Bar {
    hwnd: HWND,
    parent: HWND,
}

impl Bar {
    pub fn new(parent: HWND) -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class_name = wide("subplayer_fullscreen_bar");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: null_mut(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW as *const u16),
                hbrBackground: null_mut(),
                menu_name: null(),
                class_name: class_name.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);
            let title = wide("");
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                W,
                H,
                parent,
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let face = wide("Microsoft YaHei UI");
            let font = CreateFontW(
                -15,
                0,
                0,
                0,
                FONT_REGULAR,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                5,
                0,
                face.as_ptr(),
            );
            STATE.with(|s| {
                *s.borrow_mut() = Some(Inner {
                    view: false,
                    shown: false,
                    hot: false,
                    down: false,
                    font,
                });
            });
            Some(Self { hwnd, parent })
        }
    }

    /// 每帧推一次：`show` = 该露出来吗
    pub fn sync(&self, show: bool) {
        let shown = with_state(|i| i.shown).unwrap_or(false);
        if show && !shown {
            unsafe {
                // 挂在主窗口所在那台显示器上，屏幕底边居中等
                let mut info = MONITORINFO {
                    cb_size: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let mon = MonitorFromWindow(self.parent, MONITOR_DEFAULTTONEAREST);
                let (right, bottom) = if GetMonitorInfoW(mon, &mut info) {
                    (info.rc_monitor.right, info.rc_monitor.bottom)
                } else {
                    (1920, 1080)
                };
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    right - W - RIGHT_GAP,
                    bottom - BOTTOM_GAP - H,
                    W,
                    H,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let rgn = CreateRoundRectRgn(0, 0, W + 1, H + 1, ROUND, ROUND);
                SetWindowRgn(self.hwnd, rgn, true);
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = InvalidateRect(self.hwnd, null(), false);
            }
            with_state(|i| {
                i.shown = true;
                i.hot = false;
            });
            return;
        }
        if !show && shown {
            self.hide();
        }
    }

    pub fn hide(&self) {
        if !with_state(|i| i.shown).unwrap_or(false) {
            return;
        }
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
        with_state(|i| {
            i.shown = false;
            i.hot = false;
            i.view = false;
        });
    }

    /// 光标在条上吗（屏幕坐标）
    pub fn contains(&self, screen: (i32, i32)) -> bool {
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(self.hwnd, &mut r) == 0 {
                return false;
            }
            screen.0 >= r.left && screen.0 < r.right && screen.1 >= r.top && screen.1 < r.bottom
        }
    }

    /// 点过了就返回 true（调用方负责退出全屏）
    pub fn poll(&self) -> bool {
        with_state(|i| std::mem::replace(&mut i.view, false)).unwrap_or(false)
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        unsafe {
            if let Some(f) = with_state(|i| i.font) {
                DeleteObject(f as *mut c_void);
            }
            STATE.with(|s| *s.borrow_mut() = None);
            if !self.hwnd.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
            // 关窗时别把主窗口的置顶状态带偏，什么都不做
            let _ = GetWindowLongPtrW(self.parent, GWLP_HWNDPARENT);
        }
    }
}
