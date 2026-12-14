//! 「录制」面板：直播列表里右键 → 录制…，弹出的这一场的录制设置与开关。
//!
//! 为什么是原生浮窗：画面是 mpv 的 `WS_CHILD`，egui 画的东西落进画面矩形就被整块
//! 吞掉；面板要浮在画面中间，只能是独立顶层窗口（和 `live_add` / `settings_float`
//! 同一条路子）。
//!
//! 内容：这一场的「开播时自动录制」开关（原来挂在右键菜单里）、录制格式、录制目录，
//! 以及「开始录制 / 停止录制」。格式和目录是全局偏好，所有直播共用同一份。

#![allow(non_snake_case)]

use crate::win_util::{RECT, POINT};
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
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_KEYDOWN: u32 = 0x0100;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const VK_ESCAPE: usize = 0x1B;
const VK_LBUTTON: i32 = 0x01;
const GWLP_HWNDPARENT: i32 = -8;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const SWP_NOZORDER: u32 = 4;
const SWP_NOACTIVATE: u32 = 0x10;
const SRCCOPY: u32 = 0x00CC_0020;
const TRANSPARENT: i32 = 1;
const DEFAULT_CHARSET: u32 = 1;
const IDC_ARROW: usize = 32512;
const FONT_REGULAR: i32 = 400;
const FONT_BOLD: i32 = 700;
const MA_ACTIVATE: LRESULT = 1;
const LRESULT_0: LRESULT = 0;

// ---- 尺寸 ----
// 纵向按「标题 / 分隔线 / 一行开关 / 两组（标签 + 控件） / 说明 / 按钮」排，
// 每组之间留 14 px、标签和控件之间留 7 px：以前标签贴着控件只差 1 px，
// 一行行挤在一起，看着很闷。
const W: i32 = 380;
const H: i32 = 318;
const PAD: i32 = 20;
const TITLE_Y: i32 = 18;
const HEAD_LINE_Y: i32 = 52;
const AUTO_Y: i32 = 66;
const ROW_H: i32 = 34;
const FMT_LABEL_Y: i32 = 114;
const FMT_Y: i32 = 136;
const CHIP_H: i32 = 30;
const DIR_LABEL_Y: i32 = 180;
const DIR_Y: i32 = 202;
const DIR_H: i32 = 30;
const NOTE_Y: i32 = 244;
const BTN_Y: i32 = 268;
const BTN_H: i32 = 32;

// ---- 配色（与 theme.rs / 其它浮窗一致）----
const C_PANEL: (u8, u8, u8) = (23, 26, 31);
const C_SURFACE: (u8, u8, u8) = (33, 38, 48);
const C_SURFACE_HI: (u8, u8, u8) = (46, 53, 66);
const C_BORDER: (u8, u8, u8) = (42, 48, 58);
const C_FAINT: (u8, u8, u8) = (152, 160, 174);
const C_RAIL: (u8, u8, u8) = (38, 43, 52);
const C_TEXT: (u8, u8, u8) = (230, 233, 239);
const C_WHITE: (u8, u8, u8) = (255, 255, 255);
const C_ACCENT: (u8, u8, u8) = (76, 154, 255);
const C_ACCENT_DEEP: (u8, u8, u8) = (40, 92, 160);
const C_DANGER: (u8, u8, u8) = (236, 112, 112);

// ---- 命中 id ----
const HIT_AUTO: u8 = 0;
const HIT_FMT_BASE: u8 = 1; // 1..4
const HIT_DIR: u8 = 5;
const HIT_PRIMARY: u8 = 6;
const HIT_CLOSE: u8 = 7;

/// 录制格式清单（和 `live_rec::FORMATS` 对齐）
pub const FORMATS: [&str; 4] = ["FLV", "MP4", "MKV", "TS"];

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Start,
    Stop,
    ToggleAuto,
    SetFormat(u8),
    PickDir,
    Close,
}

/// 主线程每帧推过来的状态
#[derive(Clone, PartialEq, Default)]
pub struct View {
    pub open: bool,
    /// 这一场的名字（标题右边显示）
    pub name: String,
    pub auto: bool,
    pub recording: bool,
    /// 正在起录 / 停录（按钮显示「处理中…」并变灰）
    pub busy: bool,
    /// 0 flv / 1 mp4 / 2 mkv / 3 ts
    pub fmt: u8,
    /// 空 = 默认录制目录（面板显示成绝对路径）
    pub dir: String,
}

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
    fn GetWindowLongPtrW(hwnd: HWND, index: i32) -> isize;
    fn SetForegroundWindow(hwnd: HWND) -> bool;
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
    fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, w: i32, h: i32, flags: u32) -> bool;
    fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    fn SetWindowRgn(hwnd: HWND, rgn: *mut c_void, redraw: bool) -> i32;
    fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> *mut c_void;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> *mut c_void;
    fn GetCapture() -> HWND;
    fn SetCapture(hwnd: HWND) -> HWND;
    fn ReleaseCapture() -> bool;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetCursorPos(p: *mut POINT) -> i32;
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

// ---- 布局 ----
fn auto_rect() -> (i32, i32, i32, i32) {
    (PAD, AUTO_Y, W - PAD, AUTO_Y + ROW_H)
}

fn chip_rect(i: usize) -> (i32, i32, i32, i32) {
    let gap = 8;
    let usable = W - PAD * 2 - gap * 3;
    let cw = usable / 4;
    let l = PAD + i as i32 * (cw + gap);
    (l, FMT_Y, l + cw, FMT_Y + CHIP_H)
}

fn dir_rect() -> (i32, i32, i32, i32) {
    let pick_w = 66;
    (PAD, DIR_Y, W - PAD - pick_w - 8, DIR_Y + DIR_H)
}

fn pick_rect() -> (i32, i32, i32, i32) {
    let pick_w = 66;
    (W - PAD - pick_w, DIR_Y, W - PAD, DIR_Y + DIR_H)
}

fn primary_rect() -> (i32, i32, i32, i32) {
    (W - PAD - 112, BTN_Y, W - PAD, BTN_Y + BTN_H)
}

fn close_rect() -> (i32, i32, i32, i32) {
    (W - PAD - 112 - 10 - 66, BTN_Y, W - PAD - 112 - 10, BTN_Y + BTN_H)
}

fn hit(x: i32, y: i32) -> Option<u8> {
    let inside = |r: (i32, i32, i32, i32)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3;
    if inside(auto_rect()) {
        return Some(HIT_AUTO);
    }
    for i in 0..4 {
        if inside(chip_rect(i)) {
            return Some(HIT_FMT_BASE + i as u8);
        }
    }
    if inside(dir_rect()) || inside(pick_rect()) {
        return Some(HIT_DIR);
    }
    if inside(primary_rect()) {
        return Some(HIT_PRIMARY);
    }
    if inside(close_rect()) {
        return Some(HIT_CLOSE);
    }
    None
}

struct Inner {
    view: View,
    open: bool,
    hover: Option<u8>,
    pressed: Option<u8>,
    picking: Option<Cmd>,
    l_down: bool,
    title_font: HFONT,
    main_font: HFONT,
    small_font: HFONT,
    /// 区块小标题（「录制格式」「录制路径」）：比正文小一号，才看得出是标签
    label_font: HFONT,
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

fn hide_window(hwnd: HWND) {
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
        let owner = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
        if owner != 0 {
            SetForegroundWindow(owner as HWND);
        }
    }
    with_state(|i| i.open = false);
}

// ---- 绘制小工具 ----
fn circle(hdc: HDC, cx: i32, cy: i32, r: i32, c: (u8, u8, u8)) {
    unsafe {
        let br = CreateSolidBrush(rgb(c));
        let old = SelectObject(hdc, br);
        RoundRect(hdc, cx - r, cy - r, cx + r, cy + r, r * 2, r * 2);
        SelectObject(hdc, old);
        DeleteObject(br);
    }
}

fn round_fill(hdc: HDC, l: i32, t: i32, r: i32, b: i32, c: (u8, u8, u8), radius: i32) {
    unsafe {
        let radius = radius.min((r - l).min(b - t)).max(1);
        let br = CreateSolidBrush(rgb(c));
        let old = SelectObject(hdc, br);
        let pen = CreatePen(0, 1, rgb(c));
        let op = SelectObject(hdc, pen);
        RoundRect(hdc, l, t, r, b, radius, radius);
        SelectObject(hdc, op);
        DeleteObject(pen);
        SelectObject(hdc, old);
        DeleteObject(br);
    }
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

unsafe fn text(hdc: HDC, font: HFONT, s: &str, x: i32, y: i32, c: (u8, u8, u8)) -> i32 {
    SelectObject(hdc, font);
    SetTextColor(hdc, rgb(c));
    let t = wide(s);
    TextOutW(hdc, x, y, t.as_ptr(), t.len() as i32 - 1);
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(hdc, t.as_ptr(), t.len() as i32 - 1, &mut sz);
    sz.cx
}

/// 一行文本的像素宽（居中、截断都要先量）
unsafe fn measure(hdc: HDC, font: HFONT, s: &str) -> i32 {
    SelectObject(hdc, font);
    let t = wide(s);
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(hdc, t.as_ptr(), t.len() as i32 - 1, &mut sz);
    sz.cx
}

/// 在矩形里横竖都居中写字（按钮、格式片都用它，别各算各的）
unsafe fn text_center(
    hdc: HDC,
    font: HFONT,
    s: &str,
    r: (i32, i32, i32, i32),
    c: (u8, u8, u8),
) -> i32 {
    SelectObject(hdc, font);
    let t = wide(s);
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(hdc, t.as_ptr(), t.len() as i32 - 1, &mut sz);
    let x = r.0 + ((r.2 - r.0) - sz.cx) / 2;
    // cy 含字体内部行距，按它居中比按字号估更准
    let y = r.1 + ((r.3 - r.1) - sz.cy) / 2;
    text(hdc, font, s, x, y, c)
}

/// 装不下就截尾加「…」，按像素宽而不是字数（中英文混排宽度差一倍）
unsafe fn fit_text(hdc: HDC, font: HFONT, s: &str, max_w: i32) -> String {
    if measure(hdc, font, s) <= max_w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    for keep in (1..chars.len()).rev() {
        let head: String = chars[..keep].iter().collect();
        let cand = format!("{head}…");
        if measure(hdc, font, &cand) <= max_w {
            return cand;
        }
    }
    "…".to_string()
}

/// 路径留空时显示**后端真正会写入的目录**（绝对路径）。
///
/// 以前这里写的是「默认（work/recordings）」这种相对文案：开发版和安装版
/// 同时开着、端口撞在一起时，录像会落到另一个安装目录里，用户看着面板
/// 完全发现不了。绝对路径是第一眼就能核对的东西。
fn default_dir_text() -> String {
    path_text(&crate::appenv::default_record_dir().display().to_string())
}

/// 路径太长只留尾巴
fn path_text(s: &str) -> String {
    const MAX: usize = 36;
    let n = s.chars().count();
    if n <= MAX {
        return s.to_string();
    }
    let tail: String = s.chars().skip(n - (MAX - 1)).collect();
    format!("…{tail}")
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
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old = SelectObject(mem, bmp);

    round_fill(mem, 0, 0, w, h, C_PANEL, ROUND);
    round_frame(mem, 1, 1, w - 1, h - 1, C_PANEL, C_BORDER, ROUND);

    let (view, hover, pressed, title_font, main_font, small_font, label_font) =
        match with_state(|i| {
            (
                i.view.clone(),
                i.hover,
                i.pressed,
                i.title_font,
                i.main_font,
                i.small_font,
                i.label_font,
            )
        }) {
            Some(v) => v,
            None => {
                DeleteObject(bmp);
                DeleteDC(mem);
                return;
            }
        };

    SetBkMode(mem, TRANSPARENT);

    // 标题行：左边「录制」，右边这一场的名字（占不下就按像素截）
    let title_w = text(mem, title_font, "录制", PAD, TITLE_Y, C_TEXT);
    {
        let full = if view.name.is_empty() {
            "这场直播".to_string()
        } else {
            view.name.clone()
        };
        let left_limit = PAD + title_w + 24;
        let right = W - PAD;
        let avail = (right - left_limit).max(0);
        let dot_w = if view.recording { 14 } else { 0 };
        let shown = fit_text(mem, small_font, &full, (avail - dot_w).max(0));
        let nw = measure(mem, small_font, &shown);
        let nx = right - nw;
        if view.recording {
            circle(mem, nx - 12, TITLE_Y + 11, 4, C_DANGER);
        }
        text(mem, small_font, &shown, nx, TITLE_Y + 3, C_FAINT);
    }

    // 标题下面一条细线：把「这是哪个窗口」和下面的设置分开
    round_fill(mem, PAD, HEAD_LINE_Y, W - PAD, HEAD_LINE_Y + 1, C_BORDER, 1);

    // 开播时自动录制：整行当按钮，右边是开关
    let row = auto_rect();
    if hover == Some(HIT_AUTO) {
        round_fill(mem, row.0, row.1, row.2, row.3, C_SURFACE, ROUND);
    }
    text(
        mem,
        main_font,
        "开播时自动录制",
        row.0 + 10,
        row.1 + (ROW_H - 20) / 2 + 1,
        C_TEXT,
    );
    {
        let on = view.auto;
        let track_l = row.2 - 10 - 40;
        let track_t = row.1 + (ROW_H - 20) / 2;
        round_fill(mem, track_l, track_t, track_l + 40, track_t + 20, if on { C_ACCENT } else { C_RAIL }, ROUND);
        let knob = if on { track_l + 30 } else { track_l + 10 };
        circle(mem, knob, track_t + 10, 7, if on { C_WHITE } else { C_FAINT });
    }

    // 录制格式：小标签 + 四个等宽片
    text(mem, label_font, "录制格式", PAD, FMT_LABEL_Y, C_FAINT);
    for (i, label) in FORMATS.iter().enumerate() {
        let r = chip_rect(i);
        let on = view.fmt == i as u8;
        if on {
            round_frame(mem, r.0, r.1, r.2, r.3, C_ACCENT_DEEP, C_ACCENT, ROUND);
        } else if hover == Some(HIT_FMT_BASE + i as u8) {
            round_fill(mem, r.0, r.1, r.2, r.3, C_SURFACE, ROUND);
        }
        text_center(
            mem,
            small_font,
            label,
            (r.0, r.1, r.2, r.3),
            if on { C_WHITE } else { C_FAINT },
        );
    }

    // 录制路径：一个只读框 + 选择按钮
    text(mem, label_font, "录制路径", PAD, DIR_LABEL_Y, C_FAINT);
    let d = dir_rect();
    let hot_dir = hover == Some(HIT_DIR);
    round_fill(
        mem,
        d.0,
        d.1,
        d.2,
        d.3,
        if hot_dir { C_SURFACE } else { C_RAIL },
        ROUND);
    let raw = if view.dir.trim().is_empty() {
        default_dir_text()
    } else {
        view.dir.trim().to_string()
    };
    // 按框宽截，不再按 36 个字硬切
    let shown = fit_text(mem, small_font, &raw, d.2 - d.0 - 16);
    let ink = if view.dir.trim().is_empty() { C_FAINT } else { C_TEXT };
    text_center(mem, small_font, &shown, (d.0 + 8, d.1, d.2 - 8, d.3), ink);

    let p = pick_rect();
    round_fill(mem, p.0, p.1, p.2, p.3, if hot_dir { C_SURFACE } else { C_RAIL }, ROUND);
    text_center(mem, small_font, "选择…", p, C_TEXT);

    // 格式说明跟着选中的格式走：FLV 不用转，其它都是收工后转封装
    let note = if view.fmt == 0 {
        "FLV 录完即用，不转码".to_string()
    } else {
        format!("收工后自动转封装成 {}", FORMATS[view.fmt as usize % 4])
    };
    text(mem, small_font, &note, PAD, NOTE_Y, C_FAINT);

    // 底部按钮：左边关闭、右边开始/停止录制
    let c = close_rect();
    round_fill(
        mem,
        c.0,
        c.1,
        c.2,
        c.3,
        if hover == Some(HIT_CLOSE) { C_SURFACE } else { C_RAIL }, ROUND);
    text_center(mem, main_font, "关闭", c, C_TEXT);

    let b = primary_rect();
    let (bg, fg) = if view.busy {
        (C_SURFACE, C_FAINT)
    } else if view.recording {
        (C_SURFACE_HI, C_TEXT)
    } else if hover == Some(HIT_PRIMARY) || pressed == Some(HIT_PRIMARY) {
        (C_ACCENT, C_WHITE)
    } else {
        (C_ACCENT_DEEP, C_WHITE)
    };
    round_frame(mem, b.0, b.1, b.2, b.3, bg, if view.recording { C_DANGER } else { C_ACCENT }, ROUND);
    let label = if view.busy {
        "处理中…"
    } else if view.recording {
        "停止录制"
    } else {
        "开始录制"
    };
    text_center(mem, main_font, label, b, fg);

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
        WM_MOUSEACTIVATE => MA_ACTIVATE,
        WM_MOUSEMOVE => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let h = hit(x, y);
            let changed = with_state(|i| {
                if i.hover != h {
                    i.hover = h;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(hwnd, null(), false);
            }
            LRESULT_0
        }
        WM_LBUTTONDOWN => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let h = hit(x, y);
            if h.is_some() {
                with_state(|i| i.pressed = h);
                let _ = SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, null(), false);
            }
            0
        }
        WM_LBUTTONUP => {
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let h = hit(x, y);
            let pressed = with_state(|i| i.pressed.take()).flatten();
            let _ = InvalidateRect(hwnd, null(), false);
            if let Some(p) = pressed {
                if h == Some(p) {
                    let cmd = match p {
                        HIT_AUTO => Some(Cmd::ToggleAuto),
                        HIT_DIR => Some(Cmd::PickDir),
                        HIT_PRIMARY => Some(with_state(|i| {
                            if i.view.recording {
                                Cmd::Stop
                            } else {
                                Cmd::Start
                            }
                        })
                        .unwrap_or(Cmd::Start)),
                        HIT_CLOSE => Some(Cmd::Close),
                        n if n >= HIT_FMT_BASE && n < HIT_FMT_BASE + 4 => {
                            Some(Cmd::SetFormat(n - HIT_FMT_BASE))
                        }
                        _ => None,
                    };
                    if let Some(c) = cmd {
                        with_state(|i| i.picking = Some(c));
                    }
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wp == VK_ESCAPE {
                with_state(|i| i.picking = Some(Cmd::Close));
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 「录制」面板（进程内只有一个实例）
pub struct LiveRecWin {
    hwnd: HWND,
}

impl LiveRecWin {
    pub fn new(parent: HWND) -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class_name = wide("subplayer_live_rec");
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
                WS_EX_TOOLWINDOW,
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
            let mk = |h: i32, weight: i32| {
                CreateFontW(h, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 5, 0, face.as_ptr())
            };
            let title_font = mk(-17, FONT_BOLD);
            let main_font = mk(-14, FONT_REGULAR);
            let small_font = mk(-13, FONT_REGULAR);
            let label_font = mk(-12, FONT_REGULAR);
            STATE.with(|s| {
                *s.borrow_mut() = Some(Inner {
                    view: View::default(),
                    open: false,
                    hover: None,
                    pressed: None,
                    picking: None,
                    l_down: false,
                    title_font,
                    main_font,
                    small_font,
                    label_font,
                });
            });
            Some(Self { hwnd })
        }
    }

    pub fn sync(&self, view: View, center: (i32, i32)) {
        let was = with_state(|i| i.view.clone()).unwrap_or_default();
        if view.open && !was.open {
            self.show(center, &view);
            return;
        }
        if !view.open && was.open {
            hide_window(self.hwnd);
            with_state(|i| i.view.open = false);
            return;
        }
        if view.open && view != was {
            with_state(|i| i.view = view);
            unsafe {
                let _ = InvalidateRect(self.hwnd, null(), false);
            }
        }
    }

    fn show(&self, center: (i32, i32), view: &View) {
        unsafe {
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let mut x = center.0 - W / 2;
            let mut y = center.1 - H / 2 - 30;
            x = x.min(sw - 8 - W).max(8);
            y = y.min(sh - 8 - H).max(8);
            with_state(|i| {
                i.view = view.clone();
                i.view.open = true;
                i.open = true;
                i.hover = None;
                i.pressed = None;
                i.picking = None;
                // 基线：面板是这次点击打开的，不留基线会被 away_click 立刻关掉
                i.l_down = GetAsyncKeyState(VK_LBUTTON) < 0;
            });
            SetWindowPos(self.hwnd, null_mut(), x, y, W, H, SWP_NOZORDER | SWP_NOACTIVATE);
            let rgn = CreateRoundRectRgn(0, 0, W + 1, H + 1, ROUND, ROUND);
            SetWindowRgn(self.hwnd, rgn, true);
            ShowWindow(self.hwnd, SW_SHOW);
            let _ = InvalidateRect(self.hwnd, null(), false);
        }
    }

    pub fn is_open(&self) -> bool {
        with_state(|i| i.open).unwrap_or(false)
    }

    pub fn close(&self) {
        if self.is_open() {
            hide_window(self.hwnd);
        }
    }

    pub fn poll(&self) -> Option<Cmd> {
        with_state(|i| i.picking.take()).flatten()
    }

    /// 点面板外面
    pub fn away_click(&self) -> bool {
        unsafe {
            let down = GetAsyncKeyState(VK_LBUTTON) < 0;
            let was = with_state(|i| {
                let was = i.l_down;
                i.l_down = down;
                was
            })
            .unwrap_or(down);
            if down && !was {
                let mut p = POINT::default();
                let mut r = RECT::default();
                if GetCursorPos(&mut p) != 0 && GetWindowRect(self.hwnd, &mut r) != 0 {
                    return p.x < r.left || p.x >= r.right || p.y < r.top || p.y >= r.bottom;
                }
            }
            false
        }
    }
}

impl Drop for LiveRecWin {
    fn drop(&mut self) {
        unsafe {
            let fonts = with_state(|i| (i.title_font, i.main_font, i.small_font));
            if let Some((f1, f2, f3)) = fonts {
                DeleteObject(f1 as *mut c_void);
                DeleteObject(f2 as *mut c_void);
                DeleteObject(f3 as *mut c_void);
            }
            STATE.with(|s| *s.borrow_mut() = None);
            if !self.hwnd.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}
