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

use crate::win32::*;
/// 内部圆角取主框架那一档的一半：Win11 给窗口的半径 8、内部一律 4。GDI 的 `RoundRect` /
/// `CreateRoundRectRgn` 收的是椭圆宽高，所以这里是 4 * 2。
const ROUND: i32 = 8;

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
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: instance,
                h_icon: null_mut(),
                h_cursor: LoadCursorW(null_mut(), IDC_ARROW as *const u16),
                hbr_background: null_mut(),
                menu_name: null(),
                class_name: class_name.as_ptr(),
                h_icon_sm: null_mut(),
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
