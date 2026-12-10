//! 播放倍速菜单：控制栏那个「1.00×」按钮点开的小卡片。
//!
//! 为什么不用 egui 的 ComboBox：下拉层是 egui 画的，从底栏往上弹就会压进
//! 画面区，被 mpv 的子窗口整块吞掉（老版本的倍速下拉就是这么废掉的）。
//! 这里和右键菜单、设置菜单同一套路：`WS_POPUP` + `WS_EX_NOACTIVATE` 的
//! owner 浮窗，owner = 主窗口，天然压在 mpv 子窗口之上；配色照 `theme.rs`。
//!
//! 位置由主线程给（按钮的右上角），菜单从那里往上长；选中项打一个圆点。

#![allow(non_snake_case)]

use crate::win_util::{RECT, POINT};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null;
use std::ptr::null_mut;
use std::rc::Rc;

/// 内部圆角取主框架那一档的一半：Win11 给窗口的半径 8、内部一律 4。GDI 的 `RoundRect` /
/// `CreateRoundRectRgn` 收的是椭圆宽高，所以这里是 4 * 2。
const ROUND: i32 = 8;

type HWND = *mut c_void;
type HINSTANCE = *mut c_void;
type HDC = *mut c_void;
type HBRUSH = *mut c_void;
type HFONT = *mut c_void;
type HRGN = *mut c_void;
type WPARAM = usize;
type LPARAM = isize;
type LRESULT = isize;

#[repr(C)]
#[derive(Default)]
struct SIZE {
    cx: i32,
    cy: i32,
}

#[repr(C)]
#[allow(non_snake_case)]
struct WNDCLASSEXW {
    cbSize: u32,
    style: u32,
    lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: HINSTANCE,
    h_icon: HINSTANCE,
    h_cursor: *mut c_void,
    hbr_background: HBRUSH,
    menu_name: *const u16,
    class_name: *const u16,
    h_icon_sm: HINSTANCE,
}

#[repr(C)]
#[derive(Default)]
struct TRACKMOUSEEVENT {
    cb_size: u32,
    flags: u32,
    hwnd: HWND,
    hover_time: u32,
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

#[link(name = "user32")]
extern "system" {
    fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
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
    fn DestroyWindow(hwnd: HWND) -> bool;
    fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, w: i32, h: i32, flags: u32) -> bool;
    fn SetWindowRgn(hwnd: HWND, rgn: HRGN, redraw: bool) -> i32;
    fn GetDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> bool;
    fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: bool) -> bool;
    fn SetCapture(hwnd: HWND) -> HWND;
    fn ReleaseCapture() -> bool;
    fn TrackMouseEvent(tme: *mut TRACKMOUSEEVENT) -> bool;
    fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> *mut c_void;
    fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetCursorPos(p: *mut POINT) -> i32;
    fn GetAsyncKeyState(vk: i32) -> i16;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn CreateCompatibleBitmap(hdc: HDC, w: i32, h: i32) -> *mut c_void;
    fn DeleteDC(hdc: HDC) -> bool;
    fn DeleteObject(obj: *mut c_void) -> bool;
    fn SelectObject(hdc: HDC, obj: *mut c_void) -> *mut c_void;
    fn CreateSolidBrush(color: u32) -> HBRUSH;
    fn CreatePen(style: i32, width: i32, color: u32) -> *mut c_void;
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
        clip_precision: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> HFONT;
    fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    fn SetTextColor(hdc: HDC, color: u32) -> u32;
    fn TextOutW(hdc: HDC, x: i32, y: i32, s: *const u16, len: i32) -> bool;
    fn GetTextExtentPoint32W(hdc: HDC, s: *const u16, len: i32, size: *mut SIZE) -> bool;
    fn RoundRect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) -> bool;
    fn Ellipse(hdc: HDC, l: i32, t: i32, r: i32, b: i32) -> bool;
    fn BitBlt(hdc: HDC, x: i32, y: i32, w: i32, h: i32, src: HDC, sx: i32, sy: i32, rop: u32) -> bool;
    fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) -> HRGN;
}

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_MOUSELEAVE: u32 = 0x02A3;

const MA_NOACTIVATE: LRESULT = 3;
const TME_LEAVE: u32 = 2;
const SW_SHOWNA: i32 = 8;
const SWP_NOZORDER: u32 = 4;
const SWP_NOACTIVATE: u32 = 0x10;
const SRCCOPY: u32 = 0x00CC_0020;
const TRANSPARENT: i32 = 1;
const DEFAULT_CHARSET: u32 = 1;
const IDC_ARROW: usize = 32512;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

const VK_LBUTTON: i32 = 0x01;
const VK_RBUTTON: i32 = 0x02;

const C_PANEL: (u8, u8, u8) = (23, 26, 31);
const C_SURFACE: (u8, u8, u8) = (33, 38, 48);
const C_TEXT: (u8, u8, u8) = (230, 233, 239);
const C_ACCENT: (u8, u8, u8) = (76, 154, 255);
const C_BORDER: (u8, u8, u8) = (48, 54, 64);

const ROW_H: i32 = 30;
const PAD_V: i32 = 6;
const PAD_L: i32 = 26;
const PAD_R: i32 = 14;
const MIN_W: i32 = 116;

fn color((r, g, b): (u8, u8, u8)) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

unsafe fn wide_cstr(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn round_fill(hdc: HDC, r: RECT, c: (u8, u8, u8), radius: i32) {
    unsafe {
        // 圆角统一给 ROUND；控件比它还小时按短边夹一下，否则 GDI 会把圆角画成畸形。
        let radius = radius.min((r.right - r.left).min(r.bottom - r.top)).max(1);
        let br = CreateSolidBrush(color(c));
        let old = SelectObject(hdc, br);
        let pen = CreatePen(0, 1, color(c));
        let old_pen = SelectObject(hdc, pen);
        RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
        SelectObject(hdc, old);
        DeleteObject(br);
    }
}

fn round_stroke(hdc: HDC, r: RECT, c: (u8, u8, u8), radius: i32) {
    unsafe {
        // 圆角统一给 ROUND；控件比它还小时按短边夹一下，否则 GDI 会把圆角画成畸形。
        let radius = radius.min((r.right - r.left).min(r.bottom - r.top)).max(1);
        let br = CreateSolidBrush(color(C_PANEL));
        let old = SelectObject(hdc, br);
        let pen = CreatePen(0, 1, color(c));
        let old_pen = SelectObject(hdc, pen);
        RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
        SelectObject(hdc, old);
        DeleteObject(br);
    }
}

fn circle(hdc: HDC, cx: i32, cy: i32, radius: i32, c: (u8, u8, u8)) {
    unsafe {
        let br = CreateSolidBrush(color(c));
        let old = SelectObject(hdc, br);
        let pen = CreatePen(0, 1, color(c));
        let old_pen = SelectObject(hdc, pen);
        Ellipse(hdc, cx - radius, cy - radius, cx + radius, cy + radius);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
        SelectObject(hdc, old);
        DeleteObject(br);
    }
}

fn text_w(hdc: HDC, font: HFONT, s: &str) -> i32 {
    unsafe {
        let old = SelectObject(hdc, font);
        let w = wide(s);
        let mut size = SIZE::default();
        GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32, &mut size);
        SelectObject(hdc, old);
        size.cx
    }
}

fn text(hdc: HDC, font: HFONT, s: &str, x: i32, y: i32, c: (u8, u8, u8)) {
    unsafe {
        let old = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, color(c));
        let w = wide(s);
        TextOutW(hdc, x, y, w.as_ptr(), w.len() as i32);
        SelectObject(hdc, old);
    }
}

struct Inner {
    /// 菜单项文案（"0.5×" … "2.00×"）
    items: Vec<String>,
    /// 当前正在用的那一项（画圆点）
    current: Option<usize>,
    hover: Option<usize>,
    pressed: Option<usize>,
    hits: Vec<(usize, RECT)>,
    picked: Option<usize>,
    open: bool,
    tracking: bool,
    l_down: bool,
    r_down: bool,
    f_main: HFONT,
}

thread_local! {
    static STATE: RefCell<Option<Rc<RefCell<Inner>>>> = RefCell::new(None);
}

fn with_inner(mut f: impl FnMut(&mut Inner)) {
    STATE.with(|s| {
        if let Some(rc) = s.borrow().as_ref() {
            f(&mut rc.borrow_mut());
        }
    });
}

fn invalidate(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, null(), false);
    }
}

fn item_rects(n: usize, w: i32) -> Vec<(usize, RECT)> {
    let mut out = Vec::with_capacity(n);
    let mut y = PAD_V;
    for i in 0..n {
        out.push((i, rect(2, y, w - 4, ROW_H)));
        y += ROW_H;
    }
    out
}

fn draw(hwnd: HWND, inner: &mut Inner) {
    let mut r = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut r) == 0 {
            return;
        }
    }
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w <= 0 || h <= 0 {
        return;
    }
    inner.hits.clear();

    unsafe {
        let screen = GetDC(hwnd);
        if screen.is_null() {
            return;
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp);

        round_fill(mem, rect(0, 0, w, h), C_PANEL, ROUND);
        round_stroke(mem, rect(1, 1, w - 2, h - 2), C_BORDER, ROUND - 1);

        for (i, item) in item_rects(inner.items.len(), w) {
            if matches!(inner.hover, Some(hv) if hv == i) {
                round_fill(mem, item, C_SURFACE, ROUND);
            }
            let cur = inner.current == Some(i);
            if cur {
                circle(mem, PAD_L - 12, item.top + ROW_H / 2, 3, C_ACCENT);
            }
            text(
                mem,
                inner.f_main,
                &inner.items[i],
                PAD_L,
                item.top + (ROW_H - 17) / 2,
                if cur { C_ACCENT } else { C_TEXT },
            );
            inner.hits.push((i, item));
        }

        BitBlt(screen, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(hwnd, screen);
    }
}

fn hit_at(inner: &Inner, x: i32, y: i32) -> Option<usize> {
    inner
        .hits
        .iter()
        .rev()
        .find(|(_, r)| contains(*r, x, y))
        .map(|(i, _)| *i)
}

fn emit(hwnd: HWND, inner: &mut Inner, i: usize) {
    inner.picked = Some(i);
    inner.open = false;
    inner.hover = None;
    inner.pressed = None;
    unsafe {
        ShowWindow(hwnd, 0);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE,
        WM_MOUSEMOVE => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            with_inner(|i| {
                let hit = hit_at(i, x, y);
                if hit != i.hover {
                    i.hover = hit;
                    invalidate(hwnd);
                }
                if !i.tracking {
                    i.tracking = true;
                    let mut tme = TRACKMOUSEEVENT {
                        cb_size: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        flags: TME_LEAVE,
                        hwnd,
                        hover_time: 0,
                    };
                    TrackMouseEvent(&mut tme);
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            with_inner(|i| {
                i.tracking = false;
                i.hover = None;
                invalidate(hwnd);
            });
            return 0;
        }
        WM_LBUTTONDOWN => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            with_inner(|i| {
                i.pressed = hit_at(i, x, y);
                if i.pressed.is_some() {
                    SetCapture(hwnd);
                }
            });
            return 0;
        }
        WM_LBUTTONUP => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            with_inner(|i| {
                let Some(pressed) = i.pressed.take() else {
                    return;
                };
                ReleaseCapture();
                if hit_at(i, x, y) == Some(pressed) {
                    emit(hwnd, i, pressed);
                }
            });
            return 0;
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            with_inner(|i| draw(hwnd, i));
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe fn make_font() -> HFONT {
    let face: Vec<u16> = "Microsoft YaHei UI"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    CreateFontW(
        -14, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0,
        face.as_ptr(),
    )
}

pub struct SpeedMenu {
    hwnd: HWND,
}

impl SpeedMenu {
    pub fn new(parent: HWND) -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class_name = wide_cstr("subplayer_speed_menu");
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
            let title = wide_cstr("");
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                MIN_W,
                ROW_H * 4,
                parent,
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let inner = Rc::new(RefCell::new(Inner {
                items: Vec::new(),
                current: None,
                hover: None,
                pressed: None,
                hits: Vec::new(),
                picked: None,
                open: false,
                tracking: false,
                l_down: false,
                r_down: false,
                f_main: make_font(),
            }));
            STATE.with(|s| {
                *s.borrow_mut() = Some(inner.clone());
            });
            Some(Self { hwnd })
        }
    }

    /// `at` 是按钮右上角（屏幕坐标）：菜单从那里往左、往上长。
    /// `items` 是各项文案，`current` 是当前正在用的那一项。
    pub fn open(&self, at: (i32, i32), items: Vec<String>, current: Option<usize>) {
        let (w, h) = unsafe {
            let screen = GetDC(self.hwnd);
            let mem = CreateCompatibleDC(screen);
            let font = STATE.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|rc| rc.borrow().f_main)
                    .unwrap_or(null_mut())
            });
            let mut max_w = 0;
            for it in &items {
                max_w = max_w.max(text_w(mem, font, it));
            }
            DeleteDC(mem);
            ReleaseDC(self.hwnd, screen);
            (
                (PAD_L + max_w + PAD_R).max(MIN_W),
                PAD_V * 2 + ROW_H * items.len() as i32,
            )
        };
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let mut x = at.0 - w;
        let mut y = at.1 - h;
        if x < 4 {
            x = 4;
        }
        if x + w > sw - 4 {
            x = sw - 4 - w;
        }
        if y < 4 {
            // 按钮上方放不下（窗口很小）就翻到下面去
            y = at.1 + 4;
        }
        if y + h > sh - 4 {
            y = sh - 4 - h;
        }

        STATE.with(|s| {
            if let Some(rc) = s.borrow().as_ref() {
                let mut i = rc.borrow_mut();
                i.items = items;
                i.current = current;
                i.hover = None;
                i.pressed = None;
                i.picked = None;
                i.open = true;
                i.l_down = unsafe { GetAsyncKeyState(VK_LBUTTON) } < 0;
                i.r_down = unsafe { GetAsyncKeyState(VK_RBUTTON) } < 0;
            }
        });
        unsafe {
            SetWindowPos(
                self.hwnd,
                null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, ROUND, ROUND);
            SetWindowRgn(self.hwnd, rgn, true);
            ShowWindow(self.hwnd, SW_SHOWNA);
        }
        invalidate(self.hwnd);
    }

    pub fn is_open(&self) -> bool {
        STATE.with(|s| {
            s.borrow()
                .as_ref()
                .map(|rc| rc.borrow().open)
                .unwrap_or(false)
        })
    }

    /// 用户点了第几项（点外面返回 None）
    pub fn poll(&self) -> Option<usize> {
        STATE.with(|s| {
            s.borrow()
                .as_ref()
                .and_then(|rc| rc.borrow_mut().picked.take())
        })
    }

    /// 点了菜单外面吗（左键或右键刚按下，且光标不在卡片上）。
    ///
    /// `ignore` 是「打开这张卡片的那个按钮」的屏幕矩形（物理像素）：
    /// 按在它上面不算点外面——那是「再点一下收起」，得留给 Toggle 去判。
    /// 否则按下这一帧先被当成点了外面关掉，松手又当成没开过重新打开，
    /// 结果就是第二次点击永远收不起来。
    pub fn away_click(&self, ignore: Option<(i32, i32, i32, i32)>) -> bool {
        let Some(r) = self.rect() else {
            return false;
        };
        let mut p = POINT::default();
        unsafe {
            if GetCursorPos(&mut p) == 0 {
                return false;
            }
        }
        let inside = contains(
            RECT {
                left: r.0,
                top: r.1,
                right: r.0 + r.2,
                bottom: r.1 + r.3,
            },
            p.x,
            p.y,
        );
        let on_button = ignore
            .map(|(l, t, rr, b)| {
                contains(
                    RECT {
                        left: l,
                        top: t,
                        right: rr,
                        bottom: b,
                    },
                    p.x,
                    p.y,
                )
            })
            .unwrap_or(false);
        let mut away = false;
        with_inner(|i| {
            let ld = unsafe { GetAsyncKeyState(VK_LBUTTON) } < 0;
            let rd = unsafe { GetAsyncKeyState(VK_RBUTTON) } < 0;
            let ledge = ld && !i.l_down;
            let redge = rd && !i.r_down;
            i.l_down = ld;
            i.r_down = rd;
            if !inside && !on_button && (ledge || redge) {
                away = true;
            }
        });
        away
    }

    pub fn close(&self) {
        let mut was = false;
        STATE.with(|s| {
            if let Some(rc) = s.borrow().as_ref() {
                let mut i = rc.borrow_mut();
                if i.open {
                    i.open = false;
                    i.hover = None;
                    i.pressed = None;
                    was = true;
                }
            }
        });
        if was {
            unsafe {
                ShowWindow(self.hwnd, 0);
            }
        }
    }

    pub fn rect(&self) -> Option<(i32, i32, i32, i32)> {
        let mut r = RECT::default();
        unsafe {
            if GetWindowRect(self.hwnd, &mut r) == 0 {
                return None;
            }
        }
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
    }
}

impl Drop for SpeedMenu {
    fn drop(&mut self) {
        STATE.with(|s| {
            *s.borrow_mut() = None;
        });
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
