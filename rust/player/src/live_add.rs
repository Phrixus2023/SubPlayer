//! 「添加直播」弹窗：直播列表顶部的 ＋ 一点就弹出来。
//!
//! 为什么是原生窗口而不是 egui 的 `Window`／`Modal`：画面是 mpv 的 `WS_CHILD`
//! 子窗口，永远压在 egui 绘制内容之上——egui 画的任何东西只要落进画面矩形
//! 就会整块被吞掉。这个弹窗要浮在画面中央，所以只能是独立顶层窗口
//! （`WS_POPUP` + owner=主窗口），和 `settings_float` / `speed_menu` 同一路线。
//!
//! 和那几个浮窗的唯一区别：**这里有输入框**。手绘文字输入要处理光标、选区、
//! IME，不值得；直接用系统 `EDIT` 子控件，深色底靠 `WM_CTLCOLOREDIT` 给刷子。
//! 代价是得子类化它，只为了接住回车（=开始观看）和 Esc（=取消）。
//!
//! 交互：点「开始观看」把地址交给主线程去解析（弹窗**不关**，标题右边显示
//! 「正在解析…」或失败原因，成功后由主线程关掉）；「加入列表」只登记、立刻关；
//! 点弹窗外面（用 `GetAsyncKeyState` 边沿判，和倍速卡片同一招）算取消。

#![allow(non_snake_case)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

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
const WS_CHILD: u32 = 0x4000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const ES_AUTOHSCROLL: u32 = 0x0080;
const EM_SETMARGINS: u32 = 0x00D3;
const EM_SETCUEBANNER: u32 = 0x1501;
const WM_SETTEXT: u32 = 0x000C;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_CLOSE: u32 = 0x0010;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const VK_LBUTTON: i32 = 0x01;
const GWLP_WNDPROC: i32 = -4;
const GWLP_HWNDPARENT: i32 = -8;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
/// 显示但不抢焦点（下拉列表用：焦点留在输入框里，用户接着打字）
const SW_SHOWNA: i32 = 8;
const SWP_NOZORDER: u32 = 4;
const SWP_NOACTIVATE: u32 = 0x10;
const SRCCOPY: u32 = 0x00CC_0020;
const TRANSPARENT: i32 = 1;
const DEFAULT_CHARSET: u32 = 1;
const IDC_ARROW: usize = 32512;
const FONT_REGULAR: i32 = 400;
const FONT_BOLD: i32 = 700;
const MA_ACTIVATE: LRESULT = 1;
/// 被点也不激活（下拉列表自己接鼠标消息，但焦点不能跑到它身上）
const MA_NOACTIVATE: LRESULT = 3;
/// `LRESULT` 是 `isize` 的别名，没有元组构造器，直接写 0 容易被误读成「空指针」，
/// 这个名字只是让「这里返回的是 0」看得清楚一点
const LRESULT_0: LRESULT = 0;

// ---- 尺寸（客户区坐标，窗口无边框所以客户区 == 整窗）----
const W: i32 = 520;
const H: i32 = 168;
const PAD: i32 = 20;
const TITLE_Y: i32 = 14;
const FIELD_Y: i32 = 46;
const FIELD_H: i32 = 34;
/// 输入框下面那行模版示例（EM_SETCUEBANNER 在深色 EDIT 上不显，只能自己画）
const HINT_Y: i32 = 87;
const ROW_Y: i32 = 118;
const BTN_H: i32 = 30;
/// 输入框左边的平台选择器：一个按钮 + 展开的小列表
const SEL_W: i32 = 92;
const SEL_GAP: i32 = 8;
const DROP_W: i32 = 132;
const DROP_ROW_H: i32 = 30;
const DROP_PAD: i32 = 6;

// ---- 配色（与 theme.rs 一致）----
const C_PANEL: (u8, u8, u8) = (23, 26, 31);
const C_SURFACE: (u8, u8, u8) = (33, 38, 48);
const C_SURFACE_HI: (u8, u8, u8) = (46, 53, 66);
const C_BORDER: (u8, u8, u8) = (42, 48, 58);
const C_TEXT: (u8, u8, u8) = (230, 233, 239);
const C_TEXT_DIM: (u8, u8, u8) = (152, 160, 174);
const C_TEXT_FAINT: (u8, u8, u8) = (110, 118, 130);
const C_ACCENT: (u8, u8, u8) = (76, 154, 255);
const C_ACCENT_DEEP: (u8, u8, u8) = (40, 92, 160);
const C_DANGER: (u8, u8, u8) = (228, 116, 112);
const C_FIELD: (u8, u8, u8) = (26, 30, 37);

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    /// 输入了地址要点「开始观看」
    Play(String),
    /// 只加进直播列表
    Add(String),
    /// 用户取消（Esc / 点外面 / 取消按钮）
    Cancel,
}

fn rgb(c: (u8, u8, u8)) -> COLORREF {
    (c.0 as u32) | ((c.1 as u32) << 8) | ((c.2 as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// 画一根实心小方块：GDI 没导出 `FillRect`，用「同色笔 + 同色刷」的 `RoundRect` 顶替
unsafe fn bar(hdc: HDC, x: i32, y: i32, w: i32, h: i32, c: (u8, u8, u8)) {
    let br = CreateSolidBrush(rgb(c));
    let old_b = SelectObject(hdc, br);
    let pn = CreatePen(0, 1, rgb(c));
    let old_p = SelectObject(hdc, pn);
    RoundRect(hdc, x, y, x + w, y + h, 0, 0);
    SelectObject(hdc, old_p);
    DeleteObject(pn);
    SelectObject(hdc, old_b);
    DeleteObject(br);
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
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
    fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> bool;
    fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, w: i32, h: i32, flags: u32) -> bool;
    fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    fn SetWindowRgn(hwnd: HWND, rgn: *mut c_void, redraw: bool) -> i32;
    fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> *mut c_void;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> *mut c_void;
    fn SetWindowLongPtrW(hwnd: HWND, index: i32, value: isize) -> isize;
    fn CallWindowProcW(prev: *const c_void, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
    fn SendMessageW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
    fn SetFocus(hwnd: HWND) -> HWND;
    fn GetCapture() -> HWND;
    fn SetCapture(hwnd: HWND) -> HWND;
    fn ReleaseCapture() -> bool;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetCursorPos(p: *mut POINT) -> bool;
    fn GetWindowTextW(hwnd: HWND, buf: *mut u16, max: i32) -> i32;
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
    fn SetBkColor(dc: HDC, color: COLORREF) -> COLORREF;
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

/// 三个按钮的矩形：(开始观看, 加入列表, 取消)，从右往左排。
fn btn_rects() -> [(i32, i32, i32, i32); 3] {
    let play = (W - PAD - 120, ROW_Y, W - PAD, ROW_Y + BTN_H);
    let add = (play.0 - 8 - 104, ROW_Y, play.0 - 8, ROW_Y + BTN_H);
    let cancel = (add.0 - 8 - 64, ROW_Y, add.0 - 8, ROW_Y + BTN_H);
    [play, add, cancel]
}

/// 输入框左边的平台选择器（抖音图标 + 名称 + 下拉箭头）
fn selector_rect() -> (i32, i32, i32, i32) {
    (PAD, FIELD_Y, PAD + SEL_W, FIELD_Y + FIELD_H)
}

/// 输入框本体（选择器右侧，剩多少用多少）
fn field_rect() -> (i32, i32, i32, i32) {
    let l = PAD + SEL_W + SEL_GAP;
    (l, FIELD_Y, W - PAD, FIELD_Y + FIELD_H)
}

/// 目前只接抖音：以后加平台往这里追加，"链接模版"也一起给。
const PLATFORMS: &[(&str, &str)] = &[("抖音", "https://live.douyin.com/抖音号")];

fn cue_for(i: usize) -> &'static str {
    PLATFORMS
        .get(i)
        .map(|(_, cue)| *cue)
        .unwrap_or("粘贴直播间地址或房间号")
}

fn hit(x: i32, y: i32) -> Option<u8> {
    for (i, (l, t, r, b)) in btn_rects().iter().enumerate() {
        if x >= *l && x < *r && y >= *t && y < *b {
            return Some(i as u8);
        }
    }
    let (l, t, r, b) = selector_rect();
    if x >= l && x < r && y >= t && y < b {
        return Some(3);
    }
    None
}

struct Inner {
    hwnd: HWND,
    field: HWND,
    /// 已选中的平台下标（只接抖音，默认 0）
    platform: usize,
    /// 已经显示了（不是「用户想要显示」：那个开关在主线程）
    open: bool,
    hover: Option<u8>,
    pressed: Option<u8>,
    picking: Option<Cmd>,
    msg: String,
    busy: bool,
    /// 上一次左键状态（判「点外面」的边沿）
    l_down: bool,
    brush: HBRUSH,
    title_font: HFONT,
    small_font: HFONT,
    btn_font: HFONT,
    field_font: HFONT,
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

/// 真正的输入框窗口过程（子类化时替换进来）。
unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_KEYDOWN {
        if wp == VK_RETURN {
            submit_from_field(true);
            return 0;
        }
        if wp == VK_ESCAPE {
            if let Some(i) = STATE.with(|s| s.borrow().as_ref().map(|x| x.hwnd)) {
                hide_window(i);
            }
            with_state(|i| i.picking = Some(Cmd::Cancel));
            return 0;
        }
    }
    let prev = PREV.with(|p| p.get());
    if prev == 0 {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    CallWindowProcW(prev as *const c_void, hwnd, msg, wp, lp)
}

thread_local! {
    static PREV: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// 读输入框的文字（去掉首尾空白）
unsafe fn field_text(field: HWND) -> String {
    let len = SendMessageW(field, WM_GETTEXTLENGTH, 0, 0);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let got = GetWindowTextW(field, buf.as_mut_ptr(), buf.len() as i32);
    let s = String::from_utf16_lossy(&buf[..got.max(0) as usize]);
    s.trim().to_string()
}

/// 回车 / 点「开始观看」或「加入列表」：读地址、把命令放进队列
unsafe fn submit_from_field(play: bool) {
    let field = match with_state(|i| i.field) {
        Some(f) => f,
        None => return,
    };
    let text = field_text(field);
    if text.is_empty() {
        return; // 空地址：什么也不做，光标还在框里
    }
    with_state(|i| {
        i.picking = Some(if play {
            Cmd::Play(text)
        } else {
            Cmd::Add(text)
        });
    });
}

fn hide_window(hwnd: HWND) {
    unsafe {
        drop_close();
        ShowWindow(hwnd, SW_HIDE);
        // 焦点还给 owner（播放器）：弹窗一直是前台，藏起来后如果不还焦点，
        // 主窗口处于失活状态，用户下一次点击只会用来激活窗口、不触发按钮。
        let owner = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
        if owner != 0 {
            SetForegroundWindow(owner as HWND);
        }
    }
    with_state(|i| i.open = false);
}

// ---- 平台下拉的小列表 --------------------------------------------------
//
// 一个独立的 `WS_POPUP`（owner = 弹窗），自己画。为什么不是系统 COMBOBOX：
// 深色主题下 combo 的框和列表底色是系统画的，`WM_CTLCOLORLISTBOX` 只能救一半，
// 出来的白边很扎眼。这里只有几行字，手画反而干净。

struct DropInner {
    hwnd: HWND,
    open: bool,
    hover: Option<usize>,
    font: HFONT,
}

thread_local! {
    static DROP: RefCell<Option<DropInner>> = const { RefCell::new(None) };
}

fn with_drop<R>(f: impl FnOnce(&mut DropInner) -> R) -> Option<R> {
    DROP.with(|s| {
        let mut b = s.borrow_mut();
        b.as_mut().map(f)
    })
}

unsafe fn drop_paint(hwnd: HWND, hdc: HDC) {
    let mut rc = RECT::default();
    if !GetClientRect(hwnd, &mut rc) {
        return;
    }
    let (w, h) = (rc.right, rc.bottom);
    if w <= 0 || h <= 0 {
        return;
    }
    let mem = CreateCompatibleDC(hdc);
    if mem.is_null() {
        return;
    }
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old = SelectObject(mem, bmp);

    let br = CreateSolidBrush(rgb(C_SURFACE));
    let old_b = SelectObject(mem, br);
    let pen = CreatePen(0, 1, rgb(C_SURFACE_HI));
    let old_p = SelectObject(mem, pen);
    RoundRect(mem, 0, 0, w, h, 20, 20);
    SelectObject(mem, old_p);
    DeleteObject(pen);
    SelectObject(mem, old_b);
    DeleteObject(br);

    let (font, hover) = with_drop(|i| (i.font, i.hover)).unwrap_or((null_mut(), None));
    let current = with_state(|i| i.platform).unwrap_or(0);
    SetBkMode(mem, TRANSPARENT);
    SelectObject(mem, font);
    for (k, (name, _)) in PLATFORMS.iter().enumerate() {
        let t = DROP_PAD + k as i32 * DROP_ROW_H;
        let b = t + DROP_ROW_H;
        let hot = hover == Some(k);
        if hot {
            let hb = CreateSolidBrush(rgb(C_SURFACE_HI));
            let ob = SelectObject(mem, hb);
            let hp = CreatePen(0, 1, rgb(C_SURFACE_HI));
            let op = SelectObject(mem, hp);
            RoundRect(mem, 4, t, w - 4, b, 12, 12);
            SelectObject(mem, op);
            DeleteObject(hp);
            SelectObject(mem, ob);
            DeleteObject(hb);
        }
        // 当前选中的用强调色，一眼能看出「现在是谁」
        SetTextColor(mem, rgb(if current == k { C_ACCENT } else { C_TEXT }));
        let s = wide(name);
        TextOutW(mem, 14, t + (DROP_ROW_H - 17) / 2, s.as_ptr(), s.len() as i32 - 1);
    }

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
}

unsafe extern "system" fn drop_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            drop_paint(hwnd, hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        WM_MOUSEMOVE => {
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let idx = (y - DROP_PAD) / DROP_ROW_H;
            let k = if idx >= 0 && (idx as usize) < PLATFORMS.len() {
                Some(idx as usize)
            } else {
                None
            };
            let changed = with_drop(|i| {
                if i.hover != k {
                    i.hover = k;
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
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let idx = (y - DROP_PAD) / DROP_ROW_H;
            if idx >= 0 && (idx as usize) < PLATFORMS.len() {
                drop_pick(idx as usize);
            } else {
                drop_close();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 选中某个平台：改状态、换输入框的 cue、重画、收起列表
unsafe fn drop_pick(idx: usize) {
    let cue = wide(cue_for(idx));
    with_state(|i| {
        i.platform = idx;
        SendMessageW(i.field, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
    });
    if let Some(d) = with_state(|i| i.hwnd) {
        let _ = InvalidateRect(d, null(), false);
    }
    drop_close();
    // 选完把焦点还给输入框，用户可以接着粘贴
    if let Some(f) = with_state(|i| i.field) {
        SetFocus(f);
    }
}

unsafe fn drop_close() {
    let dh = with_drop(|i| {
        i.open = false;
        i.hover = None;
        i.hwnd
    })
    .unwrap_or(null_mut());
    if !dh.is_null() {
        ShowWindow(dh, SW_HIDE);
    }
}

/// 建下拉列表窗口（建好先藏着；样式和弹窗本体同一套）
unsafe fn init_drop(owner: HWND, instance: HINSTANCE) -> Option<HWND> {
    let class_name = wide("subtrans_live_platform");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(drop_proc),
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
    let h = DROP_PAD * 2 + DROP_ROW_H * PLATFORMS.len() as i32;
    let dh = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        class_name.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        0,
        0,
        DROP_W,
        h,
        owner,
        null_mut(),
        instance,
        null(),
    );
    if dh.is_null() {
        return None;
    }
    let face = wide("Microsoft YaHei UI");
    let font = CreateFontW(
        -14,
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
    DROP.with(|s| {
        *s.borrow_mut() = Some(DropInner {
            hwnd: dh,
            open: false,
            hover: None,
            font,
        })
    });
    Some(dh)
}

unsafe fn drop_open() {    let dialog = match with_state(|i| i.hwnd) {
        Some(h) => h,
        None => return,
    };
    let dh = with_drop(|i| i.hwnd).unwrap_or(null_mut());
    if dh.is_null() {
        return;
    }
    // 已经开着就收起来：同一个按钮点两下 = 开关
    if with_drop(|i| i.open).unwrap_or(false) {
        drop_close();
        return;
    }
    let mut r = RECT::default();
    if !GetWindowRect(dialog, &mut r) {
        return;
    }
    let h = DROP_PAD * 2 + DROP_ROW_H * PLATFORMS.len() as i32;
    let x = r.left + PAD;
    // 往上展开：列表底边贴住选择器上沿，不压住下面的按钮行
    let mut y = r.top + FIELD_Y - 4 - h;
    if y < 4 {
        y = r.top + FIELD_Y + FIELD_H + 4;
    }
    with_drop(|i| {
        i.open = true;
        i.hover = None;
    });
    SetWindowPos(dh, null_mut(), x, y, DROP_W, h, SWP_NOZORDER | SWP_NOACTIVATE);
    let rgn = CreateRoundRectRgn(0, 0, DROP_W + 1, h + 1, 20, 20);
    SetWindowRgn(dh, rgn, true);
    ShowWindow(dh, SW_SHOWNA);
    let _ = InvalidateRect(dh, null(), false);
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

    // 背景 + 1px 描边
    let br = CreateSolidBrush(rgb(C_PANEL));
    let old_b = SelectObject(mem, br);
    let pen = CreatePen(0, 1, rgb(C_BORDER));
    let old_p = SelectObject(mem, pen);
    RoundRect(mem, 0, 0, w, h, 24, 24);
    SelectObject(mem, old_p);
    DeleteObject(pen);
    SelectObject(mem, old_b);
    DeleteObject(br);

    let (title_font, small_font, btn_font, field_font, msg, busy, hover, pressed) =
        match with_state(|i| {
            (
                i.title_font,
                i.small_font,
                i.btn_font,
                i.field_font,
                i.msg.clone(),
                i.busy,
                i.hover,
                i.pressed,
            )
        }) {
        Some(v) => v,
        None => {
            DeleteObject(bmp);
            DeleteDC(mem);
            return;
        }
    };

    // 标题
    let old_f = SelectObject(mem, title_font);
    SetBkMode(mem, TRANSPARENT);
    SetTextColor(mem, rgb(C_TEXT));
    let title = wide("添加直播");
    TextOutW(mem, PAD, TITLE_Y, title.as_ptr(), title.len() as i32 - 1);

    // 标题右边：解析状态 / 失败原因（占满剩下的宽度，字太多就截）
    let note = if busy {
        "正在解析…".to_string()
    } else {
        msg
    };
    if !note.is_empty() {
        let color = if busy { C_TEXT_DIM } else { C_DANGER };
        SetTextColor(mem, rgb(color));
        SelectObject(mem, small_font);
        let trimmed: String = note.chars().take(40).collect();
        let n = wide(&trimmed);
        TextOutW(
            mem,
            PAD + 76,
            TITLE_Y + 4,
            n.as_ptr(),
            n.len() as i32 - 1,
        );
    }

    // 输入框的边框（EDIT 自己画底色和文字，这里只给它一圈描边，看着像卡片里的框）
    let (fl, ft, fr, fbottom) = field_rect();
    let fb = CreateSolidBrush(rgb(C_BORDER));
    let old_b2 = SelectObject(mem, fb);
    let p2 = CreatePen(0, 1, rgb(C_BORDER));
    let old_p2 = SelectObject(mem, p2);
    RoundRect(mem, fl - 1, ft - 1, fr + 1, fbottom + 1, 12, 12);
    SelectObject(mem, old_p2);
    DeleteObject(p2);
    SelectObject(mem, old_b2);
    DeleteObject(fb);

    // 左边平台选择器：一块小圆角按钮，里面「抖音」+ 下拉箭头
    let (sl, st, sr, sb) = selector_rect();
    let sel_hot = hover == Some(3) || pressed == Some(3);
    let sel_bg = if sel_hot { C_SURFACE_HI } else { C_SURFACE };
    let sfill = CreateSolidBrush(rgb(sel_bg));
    let old_sb = SelectObject(mem, sfill);
    let spen = CreatePen(0, 1, rgb(C_BORDER));
    let old_sp = SelectObject(mem, spen);
    RoundRect(mem, sl - 1, st - 1, sr + 1, sb + 1, 12, 12);
    SelectObject(mem, old_sp);
    DeleteObject(spen);
    SelectObject(mem, old_sb);
    DeleteObject(sfill);

    let platform = with_state(|i| i.platform).unwrap_or(0);
    let name = wide(PLATFORMS.get(platform).map(|(n, _)| *n).unwrap_or("抖音"));
    SelectObject(mem, field_font);
    SetTextColor(mem, rgb(C_TEXT));
    let mut size = SIZE::default();
    GetTextExtentPoint32W(mem, name.as_ptr(), name.len() as i32 - 1, &mut size);
    TextOutW(
        mem,
        sl + 10,
        (st + sb - size.cy) / 2 + 1,
        name.as_ptr(),
        name.len() as i32 - 1,
    );

    // 下拉箭头：两条斜线，纯 GDI 画，避免字体里没有 ▾ 时出豆腐块
    let cx = sr - 12;
    let cy = (st + sb) / 2;
    for k in 0..7 {
        bar(mem, cx - 6 + k, cy - 3 + k / 2, 2, 2, C_TEXT_DIM);
        bar(mem, cx + 4 - k, cy - 3 + k / 2, 2, 2, C_TEXT_DIM);
    }

    // 模版示例（按平台走）。EM_SETCUEBANNER 在深色 EDIT 上不显字，
    // 索性画在输入框正下方一行，永远看得见
    SelectObject(mem, small_font);
    SetTextColor(mem, rgb(C_TEXT_FAINT));
    let hint = wide(&format!("示例  {}", cue_for(platform)));
    TextOutW(
        mem,
        fl + 2,
        HINT_Y,
        hint.as_ptr(),
        hint.len() as i32 - 1,
    );

    // 按钮
    let rects = btn_rects();
    for (i, (l, t, r, b)) in rects.iter().enumerate() {
        let idx = i as u8;
        let hot = hover == Some(idx) || pressed == Some(idx);
        let is_play = i == 0;
        let is_add = i == 1;
        let bg = if is_play {
            if busy {
                C_SURFACE
            } else if hot {
                C_SURFACE_HI
            } else {
                C_ACCENT_DEEP
            }
        } else if is_add {
            if busy {
                C_PANEL
            } else if hot {
                C_SURFACE_HI
            } else {
                C_SURFACE
            }
        } else {
            C_PANEL
        };
        let fg = if is_play {
            if busy {
                C_TEXT_FAINT
            } else {
                C_TEXT
            }
        } else if is_add {
            if busy {
                C_TEXT_FAINT
            } else {
                C_TEXT
            }
        } else if hot {
            C_TEXT
        } else {
            C_TEXT_DIM
        };

        if is_play || is_add {
            let fill = CreateSolidBrush(rgb(bg));
            let ob = SelectObject(mem, fill);
            let pn = CreatePen(0, 1, rgb(if is_play { C_ACCENT } else { C_BORDER }));
            let op = SelectObject(mem, pn);
            RoundRect(mem, *l, *t, *r, *b, 16, 16);
            SelectObject(mem, op);
            DeleteObject(pn);
            SelectObject(mem, ob);
            DeleteObject(fill);
        }

        let label = if is_play {
            if busy {
                "解析中…"
            } else {
                "开始观看"
            }
        } else if is_add {
            "加入列表"
        } else {
            "取消"
        };
        let f = wide(label);
        SelectObject(mem, btn_font);
        SetTextColor(mem, rgb(fg));
        let mut size = SIZE::default();
        GetTextExtentPoint32W(mem, f.as_ptr(), f.len() as i32 - 1, &mut size);
        TextOutW(
            mem,
            (l + r - size.cx) / 2,
            (t + b - size.cy) / 2,
            f.as_ptr(),
            f.len() as i32 - 1,
        );
    }

    SelectObject(mem, old_f);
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
            // 点弹窗里别的地方：先收起下拉（不打断这次点击）
            if h != Some(3) {
                unsafe { drop_close() };
            }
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
                    match p {
                        0 => submit_from_field(true),
                        1 => submit_from_field(false),
                        3 => unsafe { drop_open() },
                        _ => {
                            with_state(|i| i.picking = Some(Cmd::Cancel));
                        }
                    }
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wp == VK_ESCAPE {
                with_state(|i| i.picking = Some(Cmd::Cancel));
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CTLCOLOREDIT => {
            // 输入框深色底：给刷子 + 文字色
            let hdc = wp as HDC;
            SetTextColor(hdc, rgb(C_TEXT));
            SetBkColor(hdc, rgb(C_FIELD));
            with_state(|i| i.brush as LRESULT).unwrap_or(0)
        }
        WM_CLOSE => {
            hide_window(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 弹窗。进程里只有一个实例（`thread_local` 状态），和 `speed_menu` 同款。
pub struct LiveAdd {
    hwnd: HWND,
}

impl LiveAdd {
    pub fn new(parent: HWND) -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class_name = wide("subtrans_live_add");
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

            // 输入框：单行 EDIT，子控件（左边留给平台选择器）
            let (fl, ft, fr, fb) = field_rect();
            let ec = wide("EDIT");
            let field = CreateWindowExW(
                0,
                ec.as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                fl,
                ft,
                fr - fl,
                fb - ft,
                hwnd,
                null_mut(),
                instance,
                null(),
            );
            if field.is_null() {
                let _ = DestroyWindow(hwnd);
                return None;
            }
            let face = wide("Microsoft YaHei UI");
            let f_title = CreateFontW(
                -18,
                0,
                0,
                0,
                FONT_BOLD,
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
            let f_small = CreateFontW(
                -13,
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
            let f_btn = CreateFontW(
                -14,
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
            let f_field = CreateFontW(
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
            SendMessageW(field, 0x0030, f_field as WPARAM, 1); // WM_SETFONT
            SendMessageW(field, EM_SETMARGINS, 0x0003, 6 | (6 << 16));
            // 空着时的灰提示。EDIT 自己的背景会盖掉父窗口画的字，只有 cue 能留在框里。
            // 文案按平台走：抖音给的是「固定链接 + 抖音号」，粘整个链接也行（后端都认）
            let cue = wide(cue_for(0));
            SendMessageW(field, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
            // 子类化：只为了接回车 / Esc
            let prev = SetWindowLongPtrW(field, GWLP_WNDPROC, edit_proc as *const () as isize);
            PREV.with(|p| p.set(prev));

            // 平台下拉列表（独立小窗，owner = 弹窗）
            let _ = init_drop(hwnd, instance);

            let brush = CreateSolidBrush(rgb(C_FIELD));
            STATE.with(|s| {
                *s.borrow_mut() = Some(Inner {
                    hwnd,
                    field,
                    platform: 0,
                    open: false,
                    hover: None,
                    pressed: None,
                    picking: None,
                    msg: String::new(),
                    busy: false,
                    l_down: false,
                    brush,
                    title_font: f_title,
                    small_font: f_small,
                    btn_font: f_btn,
                    field_font: f_field,
                });
            });
            Some(Self { hwnd })
        }
    }

    /// 主线程每帧推一次：`open` 变了就显示/隐藏，busy/msg 变了就重画。
    ///
    /// `center` 是主窗口客户区中心的**屏幕坐标**（弹窗摆在那儿，略偏上）。
    pub fn sync(&self, open: bool, busy: bool, msg: &str, center: (i32, i32)) {
        let (was_open, was_busy, was_msg) = match with_state(|i| (i.open, i.busy, i.msg.clone())) {
            Some(v) => v,
            None => return,
        };
        if open != was_open {
            // 状态翻面才动窗口：一样的状态每帧都 ShowWindow 会闪
        }
        if open && !was_open {
            self.show(center);
            return;
        }
        if !open && was_open {
            hide_window(self.hwnd);
            return;
        }
        if busy != was_busy || msg != was_msg {
            with_state(|i| {
                i.busy = busy;
                i.msg = msg.to_string();
            });
            unsafe {
                let _ = InvalidateRect(self.hwnd, null(), false);
            }
        }
    }

    fn show(&self, center: (i32, i32)) {
        unsafe {
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let mut x = center.0 - W / 2;
            let mut y = center.1 - H / 2 - 40;
            if x + W > sw - 8 {
                x = sw - 8 - W;
            }
            if x < 8 {
                x = 8;
            }
            if y + H > sh - 8 {
                y = sh - 8 - H;
            }
            if y < 8 {
                y = 8;
            }
            with_state(|i| {
                i.open = true;
                i.hover = None;
                i.pressed = None;
                i.picking = None;
                i.msg.clear();
                i.busy = false;
                // 基线对齐「此刻鼠标按没按着」：弹窗多半是被这次点击打开的，
                // 若不留基线，这一下会被 away_click 当成「点了外面」而立刻关掉。
                i.l_down = GetAsyncKeyState(VK_LBUTTON) < 0;
                // 每次打开都空着：上一次失败的地址留着会让人以为没生效
                SendMessageW(i.field, WM_SETTEXT, 0, wide("").as_ptr() as LPARAM);
                // cue 跟着当前平台走（切过平台后重新打开也得对）
                let cue = wide(cue_for(i.platform));
                SendMessageW(i.field, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
            });
            drop_close();
            SetWindowPos(
                self.hwnd,
                null_mut(),
                x,
                y,
                W,
                H,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let rgn = CreateRoundRectRgn(0, 0, W + 1, H + 1, 24, 24);
            SetWindowRgn(self.hwnd, rgn, true);
            ShowWindow(self.hwnd, SW_SHOW);
            let field = with_state(|i| i.field).unwrap_or(null_mut());
            SetFocus(field);
            let _ = InvalidateRect(self.hwnd, null(), false);
        }
    }

    pub fn is_open(&self) -> bool {
        with_state(|i| i.open).unwrap_or(false)
    }

    #[allow(dead_code)]
    pub fn close(&self) {
        if self.is_open() {
            hide_window(self.hwnd);
        }
    }

    /// 取走用户的操作（开始观看 / 加入列表 / 取消）
    pub fn poll(&self) -> Option<Cmd> {
        with_state(|i| i.picking.take()).flatten()
    }

    /// 点弹窗外面：左键按下这一刻、光标不在窗口矩形里。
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
                if GetCursorPos(&mut p) && GetWindowRect(self.hwnd, &mut r) {
                    let in_dialog = p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
                    // 下拉列表是独立小窗，点在它上面不算「点外面」
                    let mut in_drop = false;
                    if with_drop(|i| i.open).unwrap_or(false) {
                        let dh = with_drop(|i| i.hwnd).unwrap_or(null_mut());
                        let mut dr = RECT::default();
                        if !dh.is_null() && GetWindowRect(dh, &mut dr) {
                            in_drop =
                                p.x >= dr.left && p.x < dr.right && p.y >= dr.top && p.y < dr.bottom;
                        }
                    }
                    return !(in_dialog || in_drop);
                }
            }
            false
        }
    }

    /// 取当前输入内容（主线程偶尔要回填/校验）
    #[allow(dead_code)]
    pub fn text(&self) -> String {
        let field = match with_state(|i| i.field) {
            Some(f) => f,
            None => return String::new(),
        };
        unsafe { field_text(field) }
    }
}

impl Drop for LiveAdd {
    fn drop(&mut self) {
        unsafe {
            let handles = with_state(|i| {
                (i.brush, i.title_font, i.small_font, i.btn_font, i.field_font)
            });
            if let Some((br, f1, f2, f3, f4)) = handles {
                DeleteObject(br as *mut c_void);
                DeleteObject(f1 as *mut c_void);
                DeleteObject(f2 as *mut c_void);
                DeleteObject(f3 as *mut c_void);
                DeleteObject(f4 as *mut c_void);
            }
            let drop = DROP.with(|s| {
                s.borrow_mut().take().map(|d| {
                    ShowWindow(d.hwnd, SW_HIDE);
                    (d.hwnd, d.font)
                })
            });
            if let Some((dh, df)) = drop {
                DeleteObject(df as *mut c_void);
                if !dh.is_null() {
                    let _ = DestroyWindow(dh);
                }
            }
            STATE.with(|s| *s.borrow_mut() = None);
            if !self.hwnd.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}
