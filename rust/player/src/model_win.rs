//! 模型设置（独立原生浮窗）。
//!
//! 以前模型页是设置菜单卡片里的第二页：同一张窄卡片换内容、只是变宽一点，
//! 看着像下拉菜单，后面还要放检测结果、源列表、下载进度，那点地方不够用。
//! 所以单独开一张卡片：从设置菜单点「模型」时先收起菜单、再把这张摆到窗口中央。
//!
//! 和设置菜单同一个套路（见 `settings_float.rs`）：mpv 画面是主窗口的 WS_CHILD
//! 子 HWND，任何落进画面矩形的 egui 内容都会被吞掉，所以必须是原生 owner 浮窗。
//! 交互在本窗口的 WndProc 里处理，结果走 `Cmd` 队列回主线程。
//!
//! 不复制粘贴设置菜单的滑杆/分页那套：这里只有「点行选权重」「点下载」
//! 「重新扫描」「关闭」四种动作，尺寸也就一页。

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null;
use std::ptr::null_mut;
use std::rc::Rc;

use crate::win_util::{RECT, contains, rect, wide, wide_cstr};
use crate::win_util::HWND;

/// 内部圆角取主框架那一档的一半：Win11 给窗口的半径 8、内部一律 4。GDI 的 `RoundRect` /
/// `CreateRoundRectRgn` 收的是椭圆宽高，所以这里是 4 * 2。
const ROUND: i32 = 8;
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
#[allow(non_snake_case)] // 照抄 Win32 官方字段名，改名反而和文档对不上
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
struct MONITORINFO {
    cb_size: u32,
    rc_monitor: RECT,
    rc_work: RECT,
    flags: u32,
}

#[repr(C)]
#[derive(Default)]
struct SCROLLINFO {
    cb_size: u32,
    f_mask: u32,
    n_min: i32,
    n_max: i32,
    n_page: u32,
    n_pos: i32,
    n_track_pos: i32,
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
    /// Windows 的 PAINTSTRUCT 是 72 字节：指针 8 + 4 + RECT 16 + 4 + 4 + 32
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
    fn SetLayeredWindowAttributes(hwnd: HWND, key: u32, alpha: u8, flags: u32) -> bool;
    fn SetWindowRgn(hwnd: HWND, rgn: HRGN, redraw: bool) -> i32;
    fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> bool;
    fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
    fn MonitorFromRect(rect: *const RECT, flags: u32) -> *mut c_void;
    fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MONITORINFO) -> bool;
    fn SetScrollInfo(hwnd: HWND, bar: i32, info: *const SCROLLINFO, redraw: bool) -> i32;
    fn GetScrollInfo(hwnd: HWND, bar: i32, info: *mut SCROLLINFO) -> bool;
    fn ShowScrollBar(hwnd: HWND, bar: i32, show: bool) -> bool;
    fn GetDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> bool;
    fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: bool) -> bool;
    fn TrackMouseEvent(tme: *mut TRACKMOUSEEVENT) -> bool;
    fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> *mut c_void;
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
    fn FillRect(hdc: HDC, rect: *const RECT, brush: HBRUSH) -> i32;
    fn RoundRect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) -> bool;
    fn Ellipse(hdc: HDC, l: i32, t: i32, r: i32, b: i32) -> bool;
    fn BitBlt(hdc: HDC, x: i32, y: i32, w: i32, h: i32, src: HDC, sx: i32, sy: i32, rop: u32)
        -> bool;
    fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) -> HRGN;
    fn GetStockObject(kind: i32) -> *mut c_void;
}
/// GDI 的 NULL_BRUSH：`Ellipse` 用它就只描边不填
const NULL_BRUSH: i32 = 5;

// ---- 窗口消息 / 样式 ----
const WS_POPUP: u32 = 0x8000_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const LWA_ALPHA: u32 = 0x0000_0002;

const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_VSCROLL: u32 = 0x0115;

const MA_NOACTIVATE: LRESULT = 3;
const TME_LEAVE: u32 = 0x0000_0002;
const SW_SHOWNA: i32 = 8;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const MONITOR_DEFAULTTONEAREST: u32 = 2;
const SB_VERT: i32 = 1;
const SIF_RANGE: u32 = 0x0001;
const SIF_PAGE: u32 = 0x0002;
const SIF_POS: u32 = 0x0004;
const SIF_TRACKPOS: u32 = 0x0010;
const SIF_ALL: u32 = SIF_RANGE | SIF_PAGE | SIF_POS | SIF_TRACKPOS;
const SB_LINEUP: usize = 0;
const SB_LINEDOWN: usize = 1;
const SB_PAGEUP: usize = 2;
const SB_PAGEDOWN: usize = 3;
const SB_THUMBTRACK: usize = 5;
const SRCCOPY: u32 = 0x00CC_0020;
const TRANSPARENT: i32 = 1;
const DEFAULT_CHARSET: u32 = 1;
const IDC_ARROW: usize = 32512;

// ---- 配色（与 theme.rs 对齐）----
const C_PANEL: (u8, u8, u8) = (23, 26, 31);
const C_SURFACE: (u8, u8, u8) = (33, 38, 48);
const C_TEXT: (u8, u8, u8) = (230, 233, 239);
const C_DIM: (u8, u8, u8) = (152, 160, 174);
const C_FAINT: (u8, u8, u8) = (110, 118, 130);
const C_ACCENT: (u8, u8, u8) = (76, 154, 255);
const C_ACCENT_DEEP: (u8, u8, u8) = (40, 92, 160);
const C_RAIL: (u8, u8, u8) = (42, 48, 58);
const C_WHITE: (u8, u8, u8) = (255, 255, 255);
/// 回落提醒用的暖色：比正文黄一点，又不至于像报错
const C_WARN: (u8, u8, u8) = (224, 174, 96);

// ---- 布局（逻辑像素，100% DPI 下等于物理像素）----
const W: i32 = 560;
const PAD: i32 = 14;
const HEAD: i32 = 24;
const GROUP_H: i32 = 18;
const ROW_H: i32 = 32;
const BTN_W: i32 = 84;
const BTN_H: i32 = 22;
const FOOT_H: i32 = 34;
/// 运行环境那一块：标题行、每行说明、回落提醒
const ENV_HEAD: i32 = 24;
const ENV_LINE: i32 = 16;
const ENV_NOTE: i32 = 18;

// ---- 命中 id ----
const HIT_CLOSE: i32 = 10;
const HIT_RESCAN: i32 = 11;
const HIT_RECHECK: i32 = 12;
const HIT_ROW: i32 = 100; // 100..131 每一行（点名字 = 切这份）
const HIT_DL: i32 = 1000; // 1000..1031 每行的「下载」按钮
const HIT_DEL: i32 = 2000; // 2000..2031 每行的「删除 / 确认删除」按钮

/// 交给主线程的动作
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Close,
    Rescan,
    /// 丢掉后端缓存重新探一次硬件
    Recheck,
    /// 切这份（主线程自己判断是识别还是翻译）
    Pick(String),
    /// 让后端挑通路下这份
    Download(String),
    /// 删掉这份已下载的权重（后端会拒绝「正在用 / 正在下」的那份）
    Delete(String),
}

/// 一行权重。组名只在该组第一行给出（空串表示延续上一组）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    pub group: String,
    pub label: String,
    pub selected: bool,
    pub key: String,
    /// 行右侧状态字：已就绪 / 未下载 / 下载中 42% · 魔搭 / 失败…
    pub status: String,
    pub can_download: bool,
    /// 磁盘上有权重、且没在下载：给「删除」按钮
    pub can_delete: bool,
    /// 已经点过一次删除：按钮显示成「确认删除」，4 秒后由主线程收回
    pub confirm_delete: bool,
}

/// 运行环境（硬件 + 档位 + 两个侧车实际用的参数）
///
/// 文案在主线程拼好：这里只负责排版，免得窗口里再写一遍「怎么描述显卡」。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Env {
    /// 每行一句：显卡 / CPU 与内存 / 识别参数 / 翻译参数 / 档位
    pub lines: Vec<String>,
    /// 自动回落 CPU 的提醒（空 = 没回落过）
    pub note: String,
    /// 正在重新检测：按钮文字跟着变，避免连点
    pub checking: bool,
}

/// 主线程每帧推过来的内容
#[derive(Debug, Clone, PartialEq, Default)]
pub struct View {
    pub rows: Vec<Row>,
    pub loading: bool,
    /// 底部第二行（「当前：…」这类说明）
    pub hint: String,
    /// 运行环境；老后端没给档位时是 `None`，这一块整个不画
    pub env: Option<Env>,
}

/// 运行环境这一块占的高度（画的时候必须按同样的数推进 y，不然点击区错位）
fn env_height(env: &Env) -> i32 {
    let mut h = ENV_HEAD + env.lines.len() as i32 * ENV_LINE;
    if !env.note.is_empty() {
        h += ENV_NOTE;
    }
    h + 11 // 留白 4 + 分隔线 1 + 6
}

/// 卡片尺寸。主线程摆位时也用它。
pub fn view_size(view: &View) -> (i32, i32) {
    let mut h = PAD + HEAD + 6;
    if let Some(env) = &view.env {
        h += env_height(env);
    }
    if view.loading || view.rows.is_empty() {
        h += 24;
    } else {
        for r in &view.rows {
            h += if r.group.is_empty() {
                ROW_H
            } else {
                GROUP_H + ROW_H
            };
        }
    }
    h += 8 + FOOT_H + PAD;
    (W, h)
}

/// 内容高度、工作区可用高度共同决定窗口高度；工作区无效时退回内容高度。
fn clamped_height(content_h: i32, work_h: i32) -> i32 {
    if work_h > 0 {
        content_h.max(1).min(work_h)
    } else {
        content_h.max(1)
    }
}

fn clamp_axis(pos: i32, start: i32, end: i32, size: i32) -> i32 {
    let available = end - start;
    if size >= available {
        start
    } else {
        pos.clamp(start + 4, end - size - 4)
    }
}

/// 只夹位置，不改尺寸；放得下时保留 4px 视觉间距。
fn clamp_origin(x: i32, y: i32, w: i32, h: i32, work: RECT) -> (i32, i32) {
    (
        clamp_axis(x, work.left, work.right, w),
        clamp_axis(y, work.top, work.bottom, h),
    )
}

fn work_area(x: i32, y: i32, w: i32, content_h: i32) -> Option<RECT> {
    unsafe {
        let target = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + content_h,
        };
        let monitor = MonitorFromRect(&target, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cb_size: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) {
            Some(info.rc_work)
        } else {
            None
        }
    }
}

struct Inner {
    view: View,
    hover: Option<i32>,
    pressed: Option<i32>,
    hits: Vec<(i32, RECT)>,
    cmds: Vec<Cmd>,
    origin: (i32, i32),
    painted_size: (i32, i32),
    /// 内容总高与当前纵向滚动偏移；绘制和命中共用这个偏移。
    content_h: i32,
    scroll: i32,
    tracking_leave: bool,
    shown: bool,
    drawn: bool,
    f_main: HFONT,
    f_small: HFONT,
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

fn color((r, g, b): (u8, u8, u8)) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    unsafe {
        let mut r = RECT::default();
        if GetClientRect(hwnd, &mut r) {
            (r.right - r.left, r.bottom - r.top)
        } else {
            (0, 0)
        }
    }
}

// ---- GDI 小工具 ----

fn fill(hdc: HDC, r: RECT, c: (u8, u8, u8)) {
    unsafe {
        let b = CreateSolidBrush(color(c));
        FillRect(hdc, &r, b);
        DeleteObject(b);
    }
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

fn circle(hdc: HDC, cx: i32, cy: i32, radius: i32, c: (u8, u8, u8), filled: bool) {
    unsafe {
        let br = if filled {
            CreateSolidBrush(color(c))
        } else {
            GetStockObject(NULL_BRUSH)
        };
        let old = SelectObject(hdc, br);
        let pen = CreatePen(0, 1, color(c));
        let old_pen = SelectObject(hdc, pen);
        Ellipse(hdc, cx - radius, cy - radius, cx + radius, cy + radius);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
        SelectObject(hdc, old);
        if filled {
            DeleteObject(br);
        }
    }
}

/// 画一段文字，返回宽度
fn text(
    hdc: HDC,
    font: HFONT,
    s: &str,
    x: i32,
    y: i32,
    c: (u8, u8, u8),
    align_right_at: Option<i32>,
) -> i32 {
    if s.is_empty() {
        return 0;
    }
    unsafe {
        let old = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, color(c));
        let w = wide(s);
        let mut size = SIZE::default();
        GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32, &mut size);
        let tx = match align_right_at {
            Some(right) => right - size.cx,
            None => x,
        };
        TextOutW(hdc, tx, y, w.as_ptr(), w.len() as i32);
        SelectObject(hdc, old);
        size.cx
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

/// 按像素宽度截断，超了末尾补一个「…」
fn clip(hdc: HDC, font: HFONT, s: &str, room: i32) -> String {
    if room <= 0 {
        return String::new();
    }
    if text_w(hdc, font, s) <= room {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let mut trial = out.clone();
        trial.push(ch);
        if text_w(hdc, font, &format!("{trial}…")) > room {
            break;
        }
        out = trial;
    }
    out.push('…');
    out
}

// ---- 绘制 ----

fn draw(hwnd: HWND, inner: &mut Inner) {
    let (w, h) = client_size(hwnd);
    if w <= 0 || h <= 0 {
        return;
    }
    let content_h = view_size(&inner.view).1;
    inner.content_h = content_h;
    inner.scroll = inner.scroll.min((content_h - h).max(0));
    update_scrollbar(hwnd, inner, h);
    inner.drawn = true;
    inner.hits.clear();

    unsafe {
        let screen = GetDC(hwnd);
        if screen.is_null() {
            return;
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp);

        fill(mem, rect(0, 0, w, h), C_PANEL);
        // GDI 会自动裁掉客户区外的部分；命中测试使用同一滚动偏移。
        let card = RECT {
            left: 0,
            top: -inner.scroll,
            right: w,
            bottom: content_h - inner.scroll,
        };
        draw_body(mem, inner, card);

        BitBlt(screen, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(hwnd, screen);
    }
}

fn update_scrollbar(hwnd: HWND, inner: &Inner, page: i32) {
    unsafe {
        let max_scroll = (inner.content_h - page).max(0);
        let info = SCROLLINFO {
            cb_size: std::mem::size_of::<SCROLLINFO>() as u32,
            f_mask: SIF_RANGE | SIF_PAGE | SIF_POS,
            n_min: 0,
            n_max: (inner.content_h - 1).max(0),
            n_page: page.max(0) as u32,
            n_pos: inner.scroll,
            n_track_pos: 0,
        };
        SetScrollInfo(hwnd, SB_VERT, &info, true);
        ShowScrollBar(hwnd, SB_VERT, max_scroll > 0);
    }
}

fn scroll_to(hwnd: HWND, inner: &mut Inner, next: i32) {
    let page = client_size(hwnd).1;
    let max_scroll = (inner.content_h - page).max(0);
    let next = next.clamp(0, max_scroll);
    if next != inner.scroll {
        inner.scroll = next;
        update_scrollbar(hwnd, inner, page);
        invalidate(hwnd);
    }
}

fn scroll_by(hwnd: HWND, inner: &mut Inner, delta: i32) {
    scroll_to(hwnd, inner, inner.scroll + delta);
}

fn draw_body(hdc: HDC, inner: &mut Inner, card: RECT) {
    let l = card.left + PAD;
    let r = card.right - PAD;
    let mut y = card.top + PAD;

    // 标题 + 右上角「×」
    text(hdc, inner.f_main, "模型设置", l, y, C_TEXT, None);
    let close = rect(r - 24, y - 2, 24, 24);
    if matches!(inner.hover, Some(h) if h == HIT_CLOSE) {
        round_fill(hdc, close, C_SURFACE, ROUND);
    }
    text(
        hdc,
        inner.f_main,
        "×",
        0,
        close.top + 2,
        if matches!(inner.hover, Some(h) if h == HIT_CLOSE) {
            C_TEXT
        } else {
            C_DIM
        },
        Some(close.right - 7),
    );
    inner.hits.push((HIT_CLOSE, close));

    // 「重新扫描」：目录里手动丢了新权重时用
    let rescan = rect(r - 24 - 6 - 74, y - 2, 74, 24);
    if matches!(inner.hover, Some(h) if h == HIT_RESCAN) {
        round_fill(hdc, rescan, C_SURFACE, ROUND);
    }
    text(
        hdc,
        inner.f_small,
        "重新扫描",
        0,
        rescan.top + 6,
        if matches!(inner.hover, Some(h) if h == HIT_RESCAN) {
            C_TEXT
        } else {
            C_DIM
        },
        Some(rescan.right - 10),
    );
    inner.hits.push((HIT_RESCAN, rescan));

    y += HEAD + 6;
    if let Some(env) = inner.view.env.clone() {
        // 运行环境：本机显卡/内存、两个侧车实际用的参数、后端给的档位。
        // 「重新检测」丢后端缓存重探一次（插了显卡、换了驱动、刚腾出显存都能看见）
        text(hdc, inner.f_small, "运行环境", l, y + 5, C_FAINT, None);
        let recheck = rect(r - 74, y, 74, 22);
        let hot = matches!(inner.hover, Some(h) if h == HIT_RECHECK);
        if hot {
            round_fill(hdc, recheck, C_SURFACE, ROUND);
        }
        text(
            hdc,
            inner.f_small,
            if env.checking { "检测中…" } else { "重新检测" },
            0,
            recheck.top + 5,
            if hot { C_TEXT } else { C_DIM },
            Some(recheck.right - 12),
        );
        inner.hits.push((HIT_RECHECK, recheck));

        y += ENV_HEAD;
        for line in &env.lines {
            let col = if line.contains('⚠') { C_WARN } else { C_DIM };
            let shown = clip(hdc, inner.f_small, line, r - l);
            text(hdc, inner.f_small, &shown, l, y, col, None);
            y += ENV_LINE;
        }
        if !env.note.is_empty() {
            let shown = clip(hdc, inner.f_small, &env.note, r - l);
            text(hdc, inner.f_small, &shown, l, y, C_WARN, None);
            y += ENV_NOTE;
        }
        y += 4;
        fill(hdc, rect(l, y, r - l, 1), C_RAIL);
        y += 6;
    } else {
        fill(hdc, rect(l, y - 4, r - l, 1), C_RAIL);
    }

    if inner.view.loading {
        text(hdc, inner.f_small, "正在读取模型清单…", l, y + 4, C_FAINT, None);
        y += 24;
    } else if inner.view.rows.is_empty() {
        text(
            hdc,
            inner.f_small,
            "没扫到权重：把模型放进 models/ 后点「重新扫描」",
            l,
            y + 4,
            C_FAINT,
            None,
        );
        y += 24;
    } else {
        for i in 0..inner.view.rows.len() {
            let m = inner.view.rows[i].clone();
            if !m.group.is_empty() {
                text(hdc, inner.f_small, &m.group, l, y + 2, C_FAINT, None);
                y += GROUP_H;
            }

            let row = rect(l, y, r - l, ROW_H);
            let id = HIT_ROW + i as i32;
            if matches!(inner.hover, Some(h) if h == id) {
                round_fill(hdc, row, C_SURFACE, ROUND);
            }
            if m.selected {
                circle(hdc, row.left + 9, row.top + 16, 3, C_ACCENT, true);
            } else {
                circle(hdc, row.left + 9, row.top + 16, 3, C_RAIL, true);
            }
            let name_w = text(
                hdc,
                inner.f_main,
                &m.label,
                row.left + 22,
                row.top + 8,
                C_TEXT,
                None,
            );
            inner.hits.push((id, row));

            // 状态字右对齐；右侧有按钮（下载 / 删除）时让到按钮左边
            let has_btn = m.can_download || m.can_delete;
            let status_right = if has_btn {
                row.right - BTN_W - 12
            } else {
                row.right - 4
            };
            if !m.status.is_empty() && row.left + 22 + name_w + 12 < status_right - 10 {
                let room = status_right - (row.left + 22 + name_w + 12);
                text(
                    hdc,
                    inner.f_small,
                    &clip(hdc, inner.f_small, &m.status, room),
                    row.left + 22 + name_w + 12,
                    row.top + 11,
                    if m.can_download { C_FAINT } else { C_DIM },
                    None,
                );
            }

            if m.can_download {
                let btn = rect(row.right - BTN_W - 2, row.top + 5, BTN_W, BTN_H);
                let dl_id = HIT_DL + i as i32;
                let hot = matches!(inner.hover, Some(h) if h == dl_id);
                round_fill(hdc, btn, if hot { C_ACCENT_DEEP } else { C_RAIL }, ROUND);
                text(
                    hdc,
                    inner.f_small,
                    "下载",
                    0,
                    btn.top + 5,
                    if hot { C_WHITE } else { C_TEXT },
                    Some(btn.right - 16),
                );
                inner.hits.push((dl_id, btn));
            } else if m.can_delete {
                // 删除是两段式：第二下才真删，按钮在这 4 秒里变成暖色的「确认删除」
                let btn = rect(row.right - BTN_W - 2, row.top + 5, BTN_W, BTN_H);
                let del_id = HIT_DEL + i as i32;
                let hot = matches!(inner.hover, Some(h) if h == del_id);
                let label = if m.confirm_delete { "确认删除" } else { "删除" };
                let fg = if m.confirm_delete {
                    C_WARN
                } else if hot {
                    C_TEXT
                } else {
                    C_DIM
                };
                round_fill(hdc, btn, if hot { C_SURFACE } else { C_RAIL }, ROUND);
                text(hdc, inner.f_small, label, 0, btn.top + 5, fg, Some(btn.right - 14));
                inner.hits.push((del_id, btn));
            }
            y += ROW_H;
        }
    }

    // 底部两行说明
    y += 8;
    text(
        hdc,
        inner.f_small,
        "点名字切换，下次转录/翻译生效；标 GPU 的显存放不下会自动退 CPU",
        l,
        y,
        C_FAINT,
        None,
    );
    y += 16;
    let hint = if inner.view.hint.is_empty() {
        "缺失时按 魔搭 → HF 镜像 → HuggingFace 依次探测通路".to_string()
    } else {
        inner.view.hint.clone()
    };
    text(
        hdc,
        inner.f_small,
        &clip(hdc, inner.f_small, &hint, r - l),
        l,
        y,
        C_FAINT,
        None,
    );
}

// ---- 交互 ----

fn hit_at(inner: &Inner, x: i32, y: i32) -> Option<i32> {
    inner
        .hits
        .iter()
        .rev()
        .find(|(_, r)| contains(*r, x, y))
        .map(|(id, _)| *id)
}

fn invalidate(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, null(), false);
    }
}

fn on_mouse_move(hwnd: HWND, inner: &mut Inner, x: i32, y: i32) {
    let y = y + inner.scroll;
    let hot = hit_at(inner, x, y);
    if inner.hover != hot {
        inner.hover = hot;
        invalidate(hwnd);
    }
    if !inner.tracking_leave {
        inner.tracking_leave = true;
        unsafe {
            let mut tme = TRACKMOUSEEVENT {
                cb_size: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                flags: TME_LEAVE,
                hwnd,
                hover_time: 0,
            };
            TrackMouseEvent(&mut tme);
        }
    }
}

fn on_mouse_leave(hwnd: HWND, inner: &mut Inner) {
    inner.tracking_leave = false;
    if inner.hover.take().is_some() {
        invalidate(hwnd);
    }
}

fn on_lb_down(hwnd: HWND, inner: &mut Inner, x: i32, y: i32) {
    inner.pressed = hit_at(inner, x, y + inner.scroll);
    if inner.pressed.is_some() {
        invalidate(hwnd);
    } else {
        // 点在卡片空白处 = 什么也不做（卡片本身是浮窗，点它不该关）
    }
}

fn on_lb_up(_hwnd: HWND, inner: &mut Inner, x: i32, y: i32) {
    let Some(pressed) = inner.pressed.take() else {
        return;
    };
    if hit_at(inner, x, y + inner.scroll) != Some(pressed) {
        return;
    }
    emit(inner, pressed);
}

fn emit(inner: &mut Inner, id: i32) {
    let cmd = if id == HIT_CLOSE {
        Some(Cmd::Close)
    } else if id == HIT_RESCAN {
        Some(Cmd::Rescan)
    } else if id == HIT_RECHECK {
        Some(Cmd::Recheck)
    } else if (HIT_ROW..HIT_ROW + 32).contains(&id) {
        inner
            .view
            .rows
            .get((id - HIT_ROW) as usize)
            .map(|m| Cmd::Pick(m.key.clone()))
    } else if (HIT_DL..HIT_DL + 32).contains(&id) {
        inner
            .view
            .rows
            .get((id - HIT_DL) as usize)
            .filter(|m| m.can_download)
            .map(|m| Cmd::Download(m.key.clone()))
    } else if (HIT_DEL..HIT_DEL + 32).contains(&id) {
        inner
            .view
            .rows
            .get((id - HIT_DEL) as usize)
            .filter(|m| m.can_delete)
            .map(|m| Cmd::Delete(m.key.clone()))
    } else {
        None
    };
    if let Some(c) = cmd {
        inner.cmds.push(c);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE,
        WM_MOUSEMOVE => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            with_inner(|i| on_mouse_move(hwnd, i, x, y));
            return 0;
        }
        WM_MOUSELEAVE => {
            with_inner(|i| on_mouse_leave(hwnd, i));
            return 0;
        }
        WM_LBUTTONDOWN => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            with_inner(|i| on_lb_down(hwnd, i, x, y));
            return 0;
        }
        WM_LBUTTONUP => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            with_inner(|i| on_lb_up(hwnd, i, x, y));
            return 0;
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xffff) as i16 as i32;
            with_inner(|i| scroll_by(hwnd, i, -delta / 120 * ROW_H));
            return 0;
        }
        WM_VSCROLL => {
            let action = wp & 0xffff;
            with_inner(|i| match action {
                SB_LINEUP => scroll_by(hwnd, i, -ENV_LINE),
                SB_LINEDOWN => scroll_by(hwnd, i, ENV_LINE),
                SB_PAGEUP => scroll_by(hwnd, i, -client_size(hwnd).1),
                SB_PAGEDOWN => scroll_by(hwnd, i, client_size(hwnd).1),
                SB_THUMBTRACK => {
                    let mut si = SCROLLINFO {
                        cb_size: std::mem::size_of::<SCROLLINFO>() as u32,
                        f_mask: SIF_ALL,
                        ..Default::default()
                    };
                    if GetScrollInfo(hwnd, SB_VERT, &mut si) {
                        scroll_to(hwnd, i, si.n_track_pos);
                    }
                }
                _ => {}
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

unsafe fn make_font(height: i32) -> HFONT {
    let face: Vec<u16> = "Microsoft YaHei UI"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    CreateFontW(
        height,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        0,
        0,
        0,
        0,
        face.as_ptr(),
    )
}

pub struct ModelWin {
    hwnd: HWND,
}

impl ModelWin {
    pub fn create(parent: HWND) -> Option<Self> {
        unsafe {
            let class_name = wide_cstr("subplayer_model_win");
            let instance = GetModuleHandleW(null());
            let cursor = LoadCursorW(null_mut(), IDC_ARROW as *const u16);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(wndproc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: instance,
                h_icon: null_mut(),
                h_cursor: cursor,
                hbr_background: null_mut(),
                menu_name: null(),
                class_name: class_name.as_ptr(),
                h_icon_sm: null_mut(),
            };
            RegisterClassExW(&wc);
            let title = wide_cstr("");
            let (w, h) = view_size(&View::default());
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VSCROLL,
                0,
                0,
                w,
                h,
                parent,
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return None;
            }

            let inner = Rc::new(RefCell::new(Inner {
                view: View::default(),
                hover: None,
                pressed: None,
                hits: Vec::new(),
                cmds: Vec::new(),
                origin: (0, 0),
                painted_size: (0, 0),
                content_h: h,
                scroll: 0,
                tracking_leave: false,
                shown: false,
                drawn: false,
                f_main: make_font(-15),
                f_small: make_font(-11),
            }));
            STATE.with(|s| {
                *s.borrow_mut() = Some(inner.clone());
            });
            // 卡片不透明，分层只用来做圆角外的裁切
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            Some(Self { hwnd })
        }
    }

    /// 摆到 (x, y)（屏幕坐标，物理像素）；高度不超过当前显示器工作区。
    pub fn set_origin(&self, x: i32, y: i32) {
        let (w, content_h) = STATE.with(|s| {
            s.borrow()
                .as_ref()
                .map(|rc| view_size(&rc.borrow().view))
                .unwrap_or((W, 1))
        });
        let work = work_area(x, y, w, content_h);
        let work_h = work.map(|r| r.bottom - r.top).unwrap_or(0);
        let h = clamped_height(content_h, work_h);
        let (x, y) = work
            .map(|r| clamp_origin(x, y, w, h, r))
            .unwrap_or((x, y));
        let same = STATE.with(|s| {
            s.borrow()
                .as_ref()
                .map(|rc| {
                    let i = rc.borrow();
                    i.origin == (x, y) && i.painted_size == (w, h)
                })
                .unwrap_or(false)
        });
        if same {
            return;
        }
        with_inner(|i| {
            i.origin = (x, y);
            i.painted_size = (w, h);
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
        }
        invalidate(self.hwnd);
    }

    /// 推内容：变了才重画；没画过也补一帧（否则第一次点击打空）
    pub fn sync(&self, view: View) {
        let mut changed = false;
        STATE.with(|s| {
            if let Some(rc) = s.borrow().as_ref() {
                let mut i = rc.borrow_mut();
                if i.view != view {
                    i.view = view;
                    changed = true;
                }
            }
        });
        if changed {
            invalidate(self.hwnd);
            return;
        }
        let drawn = STATE.with(|s| {
            s.borrow()
                .as_ref()
                .map(|rc| rc.borrow().drawn)
                .unwrap_or(true)
        });
        if !drawn {
            invalidate(self.hwnd);
        }
    }

    pub fn take_commands(&self) -> Vec<Cmd> {
        STATE.with(|s| {
            s.borrow()
                .as_ref()
                .map(|rc| std::mem::take(&mut rc.borrow_mut().cmds))
                .unwrap_or_default()
        })
    }

    /// 屏幕上的 (左, 上, 宽, 高)；用它在主线程把「点画面暂停」排掉
    pub fn screen_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let shown = STATE.with(|s| {
            s.borrow()
                .as_ref()
                .map(|rc| rc.borrow().shown)
                .unwrap_or(false)
        });
        if !shown {
            return None;
        }
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(self.hwnd, &mut r) != 0 {
                Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
            } else {
                None
            }
        }
    }

    pub fn hide(&self) {
        let mut need = false;
        STATE.with(|s| {
            if let Some(rc) = s.borrow().as_ref() {
                let mut i = rc.borrow_mut();
                if i.shown {
                    i.shown = false;
                    need = true;
                }
            }
        });
        if need {
            unsafe {
                ShowWindow(self.hwnd, 0);
            }
        }
    }

    pub fn show(&self) {
        let mut need = false;
        STATE.with(|s| {
            if let Some(rc) = s.borrow().as_ref() {
                let mut i = rc.borrow_mut();
                if !i.shown {
                    i.shown = true;
                    need = true;
                }
            }
        });
        if need {
            unsafe {
                ShowWindow(self.hwnd, SW_SHOWNA);
            }
            invalidate(self.hwnd);
        }
    }
}

impl Drop for ModelWin {
    fn drop(&mut self) {
        STATE.with(|s| {
            *s.borrow_mut() = None;
        });
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{clamp_origin, clamped_height, RECT};

    #[test]
    fn height_is_clamped_to_work_area() {
        assert_eq!(clamped_height(1200, 800), 800);
        assert_eq!(clamped_height(420, 800), 420);
        assert_eq!(clamped_height(900, 0), 900);
        assert_eq!(clamped_height(0, 800), 1);
    }

    #[test]
    fn origin_is_clamped_inside_work_area() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1000 };
        assert_eq!(clamp_origin(-100, 2000, 560, 700, work), (4, 296));
        assert_eq!(clamp_origin(1000, -100, 560, 700, work), (1000, 4));
        assert_eq!(clamp_origin(100, 100, 560, 700, work), (100, 100));
    }

    #[test]
    fn oversized_window_starts_at_work_area_origin() {
        let work = RECT { left: 100, top: 50, right: 900, bottom: 750 };
        assert_eq!(clamp_origin(0, 0, 1000, 800, work), (100, 50));
    }
}
