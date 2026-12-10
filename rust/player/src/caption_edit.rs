//! 方案 2：画面里的字幕「双击就地改」。
//!
//! 画面是 mpv 自己开的子窗口，铺满视频区——egui 画什么都盖在它下面，
//! 也收不到鼠标事件。所以这一层只能走 Win32，分两半：
//!
//! - **平时完全不碰画面**：不建叠层、不挂窗口过程，只在主循环里轮询左键
//!   （`GetAsyncKeyState` + 光标位置），自己判「双击、而且落点在字幕带里」。
//! - **命中之后**才把无边框小窗口摆到字幕带上：译文在上、原文在下，
//!   回车完成、Esc 还原、点别处收工。没有标题栏、边框、按钮。
//!   底板**只包住文字本身**（宽度按 GDI 实测的字宽收紧），不是铺满整条字幕带，
//!   底色贴到近黑，看起来就是「这句字幕变成可编辑」，不是在字幕上盖了一块板。
//!
//! 两条走过的弯路，别再回头：
//!
//! 1. 「让编辑层透明」：两种结构都试过，本机都不成立——主窗口的子窗口设不上
//!    `WS_EX_LAYERED`（EX 写完读回 0）；改成 owner 浮窗后，浮窗本身能设上，
//!    但里面的 EDIT 子控件照样设不上（实测日志 `before=0 after32=0 after64=0`）。
//!    所以别再做透明：底板只能收窄到文字 + 用纯黑贴近 ASS 描边（见 `sync`）。
//! 2. 「在 mpv 的画面窗口上挂窗口过程」判双击：那个过程跑在 **mpv 的线程**上，
//!    而这里的命令队列、字幕带矩形都是 `thread_local`，在那边全是空的；
//!    转发时拿不到原过程，只能退到 `DefWindowProcW`，mpv 的窗口消息
//!    （`WM_SIZE`/`WM_PAINT`…）就此断掉，表现是**文件再也加载不出来**，
//!    进度条永远停在 00:00:00。窗口过程只能挂自己线程的控件。
//!
//! 保存走字幕表原有的防抖自动保存，所以这里没有保存按钮。

#![allow(non_snake_case)]

use crate::win_util::{RECT, POINT};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use crate::host::HostRect;
use crate::table::SegRow;

type HWND = *mut c_void;
type HINSTANCE = *mut c_void;
type HBRUSH = *mut c_void;
type HFONT = *mut c_void;
type HDC = *mut c_void;
type WPARAM = usize;
type LPARAM = isize;
type LRESULT = isize;

const WS_CHILD: u32 = 0x4000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
/// 单行 + 居中 + 横向滚动。
///
/// **必须是单行**：多行 EDIT 的文字从控件顶边往下排，而单行的由系统垂直居中，
/// 只要控件高度等于一行高，字的垂直位置就对得上；再用 ES_CENTER 把水平方向
/// 对齐成 ASS 的「居中」——这两条决定了「进入编辑时字不挪窝」。
const ES_CENTER: u32 = 0x0001;
const ES_AUTOHSCROLL: u32 = 0x0080;
const EM_SETMARGINS: u32 = 0x00D3;
const FONT_REGULAR: i32 = 400;
const FONT_BOLD: i32 = 700;

const WM_ERASEBKGND: u32 = 0x0014;
const WM_KEYDOWN: u32 = 0x0100;
const WM_COMMAND: u32 = 0x0111;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const EN_CHANGE: usize = 0x0300;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const VK_LBUTTON: i32 = 0x01;

const GWLP_WNDPROC: i32 = -4;
/// 「拆分」按钮用：把所属的原文输入框存在按钮自己的那格里
const GWLP_USERDATA: i32 = -21;
const GA_ROOT: u32 = 2;
const SW_HIDE: i32 = 0;
const SW_SHOWNA: i32 = 8;
const HWND_TOP: HWND = null_mut();

/// 「拆分」按钮的窗口尺寸。按钮已不再显示（拆句搬到时间轴右键菜单），
/// 窗口仍创建以保证 `split_proc` 与 `EditorCommand::Split` 这条通道还在。
const SPLIT_BTN_W: i32 = 56;
const SPLIT_BTN_H: i32 = 22;

const WM_PAINT: u32 = 0x000F;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const BTN_BG: (u8, u8, u8) = (33, 38, 48);
const BTN_BG_HOT: (u8, u8, u8) = (46, 53, 66);
const BTN_BORDER: (u8, u8, u8) = (60, 68, 82);
const BTN_TEXT: (u8, u8, u8) = (230, 233, 239);

/// 容器窗口的自留字段（`cbWndExtra` 里那几格）。
///
/// 注意：`Get/SetWindowLongPtrW` 的索引只要非负就是**字节偏移**，不是第几格。
/// 早先写成 0/1/2 结果是三格互相压着写，读出来的指针是拼出来的野值——
/// 表现成偶发的 `STATUS_FATAL_USER_CALLBACK_EXCEPTION`，很难查。
const SLOT_ROW: i32 = 0;
const SLOT_QUIET: i32 = std::mem::size_of::<isize>() as i32;
const SLOT_BRUSH: i32 = 2 * std::mem::size_of::<isize>() as i32;
const WND_EXTRA: usize = 3 * std::mem::size_of::<isize>();

/// 底板 / 输入框的底色。
///
/// 取纯黑：和 ASS 的白字黑边同色，看着像字幕自带的描边，不像另盖的一块板。
const FIELD_BG: (u8, u8, u8) = (0, 0, 0);

const ID_TRANSLATION: i32 = 101;
const ID_SOURCE: i32 = 102;

/// 两次按下的间隔和位移都在这以内才算「双击」
const DOUBLE_CLICK_SLOP: i32 = 6;

#[derive(Debug, Clone, PartialEq)]
pub enum EditorCommand {
    /// 双击了画面里的字幕：请进入编辑
    BeginEdit,
    SetText {
        row: usize,
        translation: bool,
        value: String,
    },
    /// 回车 / 点别处：收工（改动已经实时进表了）
    Finish,
    /// Esc：把这一句恢复成进来时的样子
    Cancel,
    /// 点了「拆分」：把这一句从中间切成两半（两半都保留原文，等人工改）
    Split,
}

/// 一次左键按下该怎么解读
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClickOutcome {
    /// 不关我们的事
    Ignore,
    /// 双击了字幕带：进编辑
    BeginEdit,
    /// 编辑中点到别处：收工
    Finish,
}

type SharedCommands = Rc<RefCell<Vec<EditorCommand>>>;

/// 「拆分」按钮自己画的缓冲（`BeginPaint` 的输出结构）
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

/// GDI 量文字宽度用（`GetTextExtentPoint32W` 的输出）
#[repr(C)]
#[derive(Default)]
struct SIZE {
    cx: i32,
    cy: i32,
}

/// 只用来量行高，字段名按 GDI 的 TEXTMETRICW 顺序排（大小必须一样，
/// 少写一个字段系统就会往后面写脏内存）。
#[repr(C)]
#[derive(Default)]
struct TEXTMETRICW {
    tm_height: i32,
    tm_ascent: i32,
    tm_descent: i32,
    tm_internal_leading: i32,
    tm_external_leading: i32,
    tm_ave_char_width: i32,
    tm_max_char_width: i32,
    tm_weight: i32,
    tm_overhang: i32,
    tm_digitized_aspect_x: i32,
    tm_digitized_aspect_y: i32,
    tm_first_char: u16,
    tm_last_char: u16,
    tm_default_char: u16,
    tm_break_char: u16,
    tm_italic: u8,
    tm_underlined: u8,
    tm_struck_out: u8,
    tm_pitch_and_family: u8,
    tm_char_set: u8,
}

#[repr(C)]
struct WNDCLASSEXW {
    cbSize: u32,
    style: u32,
    lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: HINSTANCE,
    hIcon: HINSTANCE,
    hCursor: *mut c_void,
    hbrBackground: HBRUSH,
    lpszMenuName: *const u16,
    lpszClassName: *const u16,
    hIconSm: HINSTANCE,
}

#[link(name = "user32")]
extern "system" {
    fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    fn CallWindowProcW(
        prev: *const c_void,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT;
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
    fn MoveWindow(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, repaint: bool) -> bool;
    fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, w: i32, h: i32, flags: u32) -> bool;
    fn SetWindowLongPtrW(hwnd: HWND, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: HWND, index: i32) -> isize;
    fn GetAncestor(hwnd: HWND, flags: u32) -> HWND;
    fn GetForegroundWindow() -> HWND;
    fn GetDlgItem(hwnd: HWND, id: i32) -> HWND;
    fn GetWindowTextW(hwnd: HWND, text: *mut u16, max: i32) -> i32;
    fn SetWindowTextW(hwnd: HWND, text: *const u16) -> bool;
    fn SendMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    fn EnableWindow(hwnd: HWND, enable: bool) -> bool;
    fn GetFocus() -> HWND;
    fn SetFocus(hwnd: HWND) -> HWND;
    fn IsChild(parent: HWND, child: HWND) -> bool;
    fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> bool;
    /// 只有测试用来断言「子窗口落在底板里」，正式构建用不到
    #[cfg_attr(not(test), allow(dead_code))]
    fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
    fn GetDoubleClickTime() -> u32;
    fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    fn GetAsyncKeyState(vk: i32) -> i16;
    // Win32 的 BOOL 是 32 位整型，声明成 Rust 的 bool（1 字节）ABI 不对，
    // 同一个符号在 win_util.rs 里还得再声明一份——签名不一致会互相打架。
    fn GetCursorPos(point: *mut POINT) -> i32;
    fn ScreenToClient(hwnd: HWND, point: *mut POINT) -> bool;
    fn ClientToScreen(hwnd: HWND, point: *mut POINT) -> bool;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount() -> u32;
    fn GetLastError() -> u32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn DeleteDC(hdc: HDC) -> bool;
    fn SelectObject(hdc: HDC, obj: *mut c_void) -> *mut c_void;
    fn GetTextMetricsW(hdc: HDC, tm: *mut TEXTMETRICW) -> bool;
    fn GetTextExtentPoint32W(hdc: HDC, s: *const u16, len: i32, size: *mut SIZE) -> bool;
    fn CreateSolidBrush(color: u32) -> HBRUSH;
    fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    fn SetBkColor(hdc: HDC, color: u32) -> u32;
    fn SetTextColor(hdc: HDC, color: u32) -> u32;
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
    fn DeleteObject(obj: *mut c_void) -> bool;
    fn FillRect(hdc: HDC, rect: *const RECT, brush: HBRUSH) -> i32;
    fn RoundRect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) -> bool;
    fn CreatePen(style: i32, width: i32, color: u32) -> *mut c_void;
    fn CreateCompatibleBitmap(hdc: HDC, w: i32, h: i32) -> *mut c_void;
    fn BitBlt(
        hdc: HDC,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: HDC,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> bool;
    fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> bool;
    fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: bool) -> bool;
    fn SetCapture(hwnd: HWND) -> HWND;
    fn ReleaseCapture() -> bool;
    fn GetCapture() -> HWND;
    fn TextOutW(hdc: HDC, x: i32, y: i32, s: *const u16, len: i32) -> bool;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgb((r, g, b): (u8, u8, u8)) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

// 真透明的代码已经全部去掉：两种窗口结构都实测失败，结论写在模块文档第 1 条。

// ---- 光标坐标：画面右键菜单也要用 ----
//
// 这些函数**只准在这里声明**：同一个 Win32 符号在多个模块里各声明一次，
// 只要签名差一个类型就会被编译器判成冲突（POINT 各写各的就会踩）。

/// 光标当前所在的屏幕坐标
pub fn cursor_screen() -> Option<(i32, i32)> {
    unsafe {
        let mut p = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut p) == 0 {
            None
        } else {
            Some((p.x, p.y))
        }
    }
}

/// 屏幕坐标 → 客户区坐标
pub fn screen_to_client(hwnd: HWND, at: (i32, i32)) -> Option<(i32, i32)> {
    unsafe {
        let mut p = POINT { x: at.0, y: at.1 };
        if !ScreenToClient(hwnd, &mut p) {
            return None;
        }
        Some((p.x, p.y))
    }
}

/// 客户区坐标 → 屏幕坐标
pub fn client_to_screen(hwnd: HWND, at: (i32, i32)) -> (i32, i32) {
    unsafe {
        let mut p = POINT { x: at.0, y: at.1 };
        if !ClientToScreen(hwnd, &mut p) {
            return at;
        }
        (p.x, p.y)
    }
}

/// WM_COMMAND 的低字：控件 id
fn lo(wparam: WPARAM) -> i32 {
    (wparam & 0xffff) as i32
}

/// WM_COMMAND 的高字：通知码
fn hi(wparam: WPARAM) -> usize {
    (wparam >> 16) & 0xffff
}

thread_local! {
    /// 被我们子类化的**自己的**控件 → 它原来的窗口过程。
    ///
    /// 只用于同线程的 EDIT 控件（为了接住回车/Esc）。**别拿去挂别人的窗口**：
    /// 跨线程的过程跑在对方线程上，这张表在那边是空的，转发就成了断链。
    ///
    /// 另外**不能塞进 GWLP_USERDATA**：系统 EDIT 控件自己会往那个槽里放内部数据，
    /// 占用了就等于把控件的状态踩坏——表现是偶发的
    /// `STATUS_FATAL_USER_CALLBACK_EXCEPTION`（0xc000041d）。
    static PREV_PROCS: RefCell<HashMap<isize, isize>> = RefCell::new(HashMap::new());
    /// 命令队列（只有 UI 线程会碰）
    static COMMANDS: RefCell<Option<SharedCommands>> = const { RefCell::new(None) };
}

fn push_command(command: EditorCommand) {
    COMMANDS.with(|c| {
        if let Some(shared) = c.borrow().as_ref() {
            shared.borrow_mut().push(command);
        }
    });
}

/// 取某个窗口原来的窗口过程（没登记过就是 0）
unsafe fn prev_proc(hwnd: HWND) -> *const c_void {
    PREV_PROCS
        .with(|m| m.borrow().get(&(hwnd as isize)).copied())
        .unwrap_or(0) as *const c_void
}

/// 把窗口过程换成 `proc`，原来的记进表里。
unsafe fn subclass(hwnd: HWND, proc: *const c_void) {
    let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, proc as isize);
    if prev != 0 && prev != proc as isize {
        PREV_PROCS.with(|m| {
            m.borrow_mut().insert(hwnd as isize, prev);
        });
    }
}

/// 输入框的窗口过程：只为接住回车和 Esc，其余原样交回系统。
///
/// 不接管的话，回车在多行框里就是换行，Esc 什么也不做——用户改完一句
/// 还得去找鼠标点别的地方才能退出，那就不叫「就地」了。
unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let prev = prev_proc(hwnd);
    if prev.is_null() {
        // 没登记上就别硬调：CallWindowProcW(null) 是直接访问冲突
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    if msg == WM_KEYDOWN {
        if wp == VK_RETURN {
            push_command(EditorCommand::Finish);
            return 0;
        }
        if wp == VK_ESCAPE {
            push_command(EditorCommand::Cancel);
            return 0;
        }
    }
    CallWindowProcW(prev, hwnd, msg, wp, lp)
}

/// 画「拆分」按钮那张小卡片（双缓冲，免得一按就闪）。
unsafe fn paint_split_button(hwnd: HWND, hdc: HDC) {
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

    // 按着鼠标时底色亮一点，给一点「按下去」的反馈
    let bg = if GetCapture() == hwnd { BTN_BG_HOT } else { BTN_BG };
    let br = CreateSolidBrush(rgb(bg));
    let old_b = SelectObject(mem, br);
    let pen = CreatePen(0, 1, rgb(BTN_BORDER));
    let old_p = SelectObject(mem, pen);
    // 内部圆角取主框架那一档的一半：半径 4（GDI 收的是椭圆宽高，所以给 8）
    let cr = 8.min(w).min(h);
    RoundRect(mem, 0, 0, w, h, cr, cr);
    SelectObject(mem, old_p);
    DeleteObject(pen);
    SelectObject(mem, old_b);
    DeleteObject(br);

    let face = wide("Microsoft YaHei UI");
    let font = CreateFontW(-14, 0, 0, 0, FONT_REGULAR, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
    let old_f = SelectObject(mem, font);
    SetBkMode(mem, 1); // TRANSPARENT
    SetTextColor(mem, rgb(BTN_TEXT));
    let label = wide("拆分");
    let mut size = SIZE::default();
    GetTextExtentPoint32W(mem, label.as_ptr(), 2, &mut size);
    TextOutW(
        mem,
        (w - size.cx) / 2,
        (h - size.cy) / 2,
        label.as_ptr(),
        2,
    );
    SelectObject(mem, old_f);
    DeleteObject(font);

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, 0x00CC_0020);
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
}

/// 「拆分」按钮的窗口过程：左键抬起就发一条拆分命令。
///
/// 特意**不**把按下交给 DefWindowProc：那样按钮会抢走焦点，编辑层一失焦
/// 就被判成「点了别处」直接收工、按钮也随之消失——点了等于没点。
/// 这里既不换焦点也不激活，只发命令，然后把焦点送还原文输入框。
unsafe extern "system" fn split_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_split_button(hwnd, hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, null(), false);
            0
        }
        WM_LBUTTONUP => {
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
            let _ = InvalidateRect(hwnd, null(), false);
            // 按住拖到外面再松手算放弃：只认落点还在按钮里的
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let mut rc = RECT::default();
            if GetClientRect(hwnd, &mut rc) && x >= 0 && y >= 0 && x < rc.right && y < rc.bottom {
                let source = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND;
                push_command(EditorCommand::Split);
                // 拆完接着改前半段：焦点送回原文框
                if !source.is_null() {
                    SetFocus(source);
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 编辑框容器的窗口过程：自己擦背景、转发文字变化，其余交给系统。
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // 自己擦背景：这层只在编辑时可见，整块底色由这个画刷决定
        WM_ERASEBKGND => {
            let brush = GetWindowLongPtrW(hwnd, SLOT_BRUSH) as HBRUSH;
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if !brush.is_null() && GetClientRect(hwnd, &mut rc) {
                FillRect(wp as HDC, &rc, brush);
            }
            1
        }
        WM_COMMAND => {
            let quiet = GetWindowLongPtrW(hwnd, SLOT_QUIET) as *const Cell<bool>;
            if !quiet.is_null() && !(*quiet).get() {
                let id = lo(wp);
                if (id == ID_SOURCE || id == ID_TRANSLATION) && hi(wp) == EN_CHANGE {
                    let field = GetDlgItem(hwnd, id);
                    let len = GetWindowTextW(field, null_mut(), 0).max(0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    GetWindowTextW(field, buf.as_mut_ptr(), buf.len() as i32);
                    let row = GetWindowLongPtrW(hwnd, SLOT_ROW) as usize;
                    push_command(EditorCommand::SetText {
                        row,
                        translation: id == ID_TRANSLATION,
                        value: String::from_utf16_lossy(&buf[..len]),
                    });
                }
            }
            0
        }
        // 输入框沿用深底白字；STATIC 不用了（没有标签），留着兜底
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            SetBkMode(wp as HDC, 1); // TRANSPARENT
            SetBkColor(wp as HDC, rgb(FIELD_BG));
            SetTextColor(wp as HDC, rgb((238, 241, 246)));
            GetWindowLongPtrW(hwnd, SLOT_BRUSH)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 字幕带在画面里的位置和字号（物理像素，由 main 按当前样式算好）
#[derive(Debug, Clone, Copy)]
pub struct BandStyle {
    pub main_px: i32,
    pub sub_px: i32,
    pub margin_v: i32,
    pub margin_lr: i32,
    /// 这一句有译文吗（有就上下两行，没有就一行原文）
    pub two_lines: bool,
}

impl BandStyle {
    /// 这条带子该有多高。
    ///
    /// 两行时是主行 + 副行；单行时只有原文，而原文在 ASS 里走的是 **Main**
    /// 样式（没有译文时 `layout_segment` 就把它当主行），所以按主行算。
    ///
    /// 这里不带上下留白：留白只是底板，不参与排版，否则字会被推离原位。
    pub fn height(self, font: &str) -> i32 {
        let (main_h, sub_h) = self.lines(font);
        if self.two_lines {
            main_h + sub_h
        } else {
            main_h
        }
    }

    /// 主行、副行各有多高（物理像素）
    fn lines(self, font: &str) -> (i32, i32) {
        let r = line_ratio(font, FONT_REGULAR);
        (line_height(self.main_px, r), line_height(self.sub_px, r))
    }
}

thread_local! {
    /// 字体「行高 / 字号」的比例，按 (字体名, 粗细) 缓存。
    ///
    /// 以前这里拍了个 1.5，结果整块字被顶高一截；改成向 GDI 实测。
    static LINE_RATIO: RefCell<HashMap<(String, i32), f64>> = RefCell::new(HashMap::new());
}

/// 量一次字体行高比例（-100px 的同一字体，量出 tmHeight 再除以 100）
unsafe fn measure_ratio(face: &str, weight: i32) -> Option<f64> {
    const REF: i32 = 100;
    let name = wide(face);
    let font = CreateFontW(-REF, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, name.as_ptr());
    if font.is_null() {
        return None;
    }
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        let _ = DeleteObject(font as *mut c_void);
        return None;
    }
    let old = SelectObject(dc, font as *mut c_void);
    let mut tm = TEXTMETRICW::default();
    let ok = GetTextMetricsW(dc, &mut tm);
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    let _ = DeleteObject(font as *mut c_void);
    if !ok || tm.tm_height <= 0 {
        return None;
    }
    Some((tm.tm_height as f64 / REF as f64).clamp(1.0, 1.8))
}

/// 这个字体一行有多高（物理像素）
fn line_ratio(face: &str, weight: i32) -> f64 {
    LINE_RATIO.with(|m| {
        let key = (face.to_string(), weight);
        if let Some(v) = m.borrow().get(&key) {
            return *v;
        }
        // 量不出来就退回一个保守值：宁可略高一点，也别把字挤到一起
        let r = unsafe { measure_ratio(face, weight) }.unwrap_or(1.32);
        m.borrow_mut().insert(key, r);
        r
    })
}

/// 一行字的高度（物理像素）
fn line_height(font_px: i32, ratio: f64) -> i32 {
    ((font_px.max(8) as f64) * ratio).round().max(10.0) as i32
}

/// 一行字有多宽（物理像素，按当前 HFONT 实测）
unsafe fn text_width(font: HFONT, s: &str) -> i32 {
    if font.is_null() || s.is_empty() {
        return 0;
    }
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        return 0;
    }
    let old = SelectObject(dc, font as *mut c_void);
    let w = wide(s);
    let mut size = SIZE { cx: 0, cy: 0 };
    let ok = GetTextExtentPoint32W(dc, w.as_ptr(), (w.len() - 1) as i32, &mut size);
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    if ok {
        size.cx.max(0)
    } else {
        0
    }
}

/// 底板比文字块上下各多留一点，用来盖住描边和投影
const PLATE_PAD: i32 = 6;

/// 落点在不在字幕带里（带子还没算出来时一律算「不在」）
pub fn in_band(band: (i32, i32, i32, i32), point: (i32, i32)) -> bool {
    let (bx, by, bw, bh) = band;
    bw > 0 && bh > 0 && point.0 >= bx && point.0 < bx + bw && point.1 >= by && point.1 < by + bh
}

/// 一次左键按下该干什么——纯函数，单测直接打，不用开窗口。
///
/// `last` 是上一次「落在带子里」的按下 (时刻, x, y)，`(0, _, _)` 表示没有。
pub fn classify_click(
    band: (i32, i32, i32, i32),
    editing: bool,
    point: (i32, i32),
    last: (u32, i32, i32),
    now: u32,
    double_click_ms: u32,
) -> ClickOutcome {
    let hit = in_band(band, point);
    if editing {
        // 编辑中：点在带子以外就是「看够了」，收工（带子里是输入框自己）
        return if hit {
            ClickOutcome::Ignore
        } else {
            ClickOutcome::Finish
        };
    }
    if !hit {
        return ClickOutcome::Ignore;
    }
    let (t, lx, ly) = last;
    let quick = t != 0
        && now.wrapping_sub(t) <= double_click_ms
        && (point.0 - lx).abs() <= DOUBLE_CLICK_SLOP
        && (point.1 - ly).abs() <= DOUBLE_CLICK_SLOP;
    if quick {
        ClickOutcome::BeginEdit
    } else {
        ClickOutcome::Ignore
    }
}

pub struct CaptionEditor {
    hwnd: HWND,
    source: HWND,
    translation: HWND,
    /// 「拆分」按钮（主窗口的子窗口，跟着底板走；编辑时才显示）
    split_btn: HWND,
    brush: HBRUSH,
    /// 抑制 EN_CHANGE 回环的小旗子。**必须由这里持有**（不然就是悬空指针，
    /// 详见 `new()` 里的说明）。字段本身只在 wndproc 里通过裸指针读写，
    /// 这里纯粹是保命，所以带下划线。
    _quiet: Rc<Cell<bool>>,
    font_main: HFONT,
    font_sub: HFONT,
    /// 主窗口：编辑框是它的子窗口，光标坐标也按它换算
    parent: HWND,
    shown_row: Option<usize>,
    shown_editing: bool,
    has_translation: bool,
    /// 编辑期间焦点是不是真的落到过我们这边。没落过就谈不上「丢了」，
    /// 否则刚进编辑那一帧（SetFocus 还没生效）会被误判成点走了。
    focus_seen: bool,
    /// 字幕带矩形（主窗口客户区坐标），每帧刷新；为空表示「现在没有带子」
    band: (i32, i32, i32, i32),
    /// 此刻是不是在编辑——编辑时画面上的点击都算「点别处」
    editing: bool,
    /// 左键上一帧是不是按着，用来抓「按下的那一瞬」
    button_down: bool,
    /// 上一次落在字幕带里的按下 (时刻, x, y)
    last_click: (u32, i32, i32),
    /// 当前两个 HFONT 对应的（字体名, 主行字号, 副行字号）。
    /// 每帧无脑重建字体会把 GDI 对象刷成一片，还容易闪。
    font_spec: (String, i32, i32),
}

impl CaptionEditor {
    /// 建一个**平时隐藏**的无边框编辑层。
    ///
    /// `parent` 是主窗口：编辑层是它的子窗口，坐标直接按主窗口客户区算。
    pub fn new(parent: HWND, commands: SharedCommands) -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let brush = CreateSolidBrush(rgb(FIELD_BG));
            let class = wide("SubPlayerCaptionInline");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: WND_EXTRA as i32,
                hInstance: instance,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(), // 自己擦，见 WM_ERASEBKGND
                lpszMenuName: null(),
                lpszClassName: class.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);
            let quiet = Rc::new(Cell::new(false));
            // 真透明试过两种结构，本机都不成立：① 主窗口的子窗口设不上
            // `WS_EX_LAYERED`（EX 写完读回 0）；② 改成 owner 浮窗后，浮窗本身能设，
            // 但里面的 EDIT 子控件照样设不上（EX 读回 0，实测日志见模块文档）。
            // 所以不做透明，改成把底板收紧到文字本身（见 sync），
            // 再用纯黑贴近 ASS 描边，视觉上就是「这一句就地可编辑」。
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                wide("").as_ptr(),
                WS_CHILD,
                0,
                0,
                16,
                16,
                parent,
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                eprintln!("画面字幕层创建失败：CreateWindowExW 返回空（err={}）", GetLastError());
                return None;
            }
            SetWindowLongPtrW(hwnd, SLOT_ROW, 0);
            SetWindowLongPtrW(hwnd, SLOT_QUIET, Rc::as_ptr(&quiet) as isize);
            SetWindowLongPtrW(hwnd, SLOT_BRUSH, brush as isize);

            let make = |id: i32| {
                let c = wide("EDIT");
                CreateWindowExW(
                    0,
                    c.as_ptr(),
                    wide("").as_ptr(),
                    WS_CHILD | WS_TABSTOP | ES_CENTER | ES_AUTOHSCROLL,
                    0,
                    0,
                    10,
                    10,
                    hwnd,
                    id as *mut c_void,
                    instance,
                    null(),
                )
            };
            let translation = make(ID_TRANSLATION);
            let source = make(ID_SOURCE);
            if translation.is_null() || source.is_null() {
                let _ = DestroyWindow(hwnd);
                return None;
            }
            // 「拆分」按钮：主窗口的子窗口，自己画（parent 就是主窗口，
            // 所以能摆到底板外面——它不能被底板裁掉）。
            let btn_class = wide("SubPlayerSplitBtn");
            let btn_wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(split_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: btn_class.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&btn_wc);
            let split_btn = CreateWindowExW(
                0,
                btn_class.as_ptr(),
                wide("").as_ptr(),
                WS_CHILD,
                0,
                0,
                SPLIT_BTN_W,
                SPLIT_BTN_H,
                parent,
                null_mut(),
                instance,
                null(),
            );
            if !split_btn.is_null() {
                // 存下原文框：点完拆分要把焦点送回去
                SetWindowLongPtrW(split_btn, GWLP_USERDATA, source as isize);
                ShowWindow(split_btn, SW_HIDE);
            }
            let face = wide("Microsoft YaHei UI");
            let font_main =
                CreateFontW(-24, 0, 0, 0, FONT_BOLD, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let font_sub =
                CreateFontW(-20, 0, 0, 0, FONT_REGULAR, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            for field in [translation, source] {
                SendMessageW(field, 0x0030, font_sub as WPARAM, 1); // WM_SETFONT
                // 去掉控件自带的左右内边距：留着会让居中的字偏 1~2px
                SendMessageW(field, EM_SETMARGINS, 0x0003, 0);
                subclass(field, edit_proc as *const () as *const c_void);
            }
            COMMANDS.with(|c| *c.borrow_mut() = Some(commands));
            Some(Self {
                hwnd,
                source,
                translation,
                split_btn,
                brush,
                _quiet: quiet,
                font_main,
                font_sub,
                parent,
                shown_row: None,
                shown_editing: false,
                has_translation: false,
                focus_seen: false,
                band: (0, 0, 0, 0),
                editing: false,
                button_down: false,
                last_click: (0, -1, -1),
                font_spec: (String::new(), 0, 0),
            })
        }
    }

    /// 摘一次左键按下（每帧调，自己判是不是双击字幕带）。
    ///
    /// 为什么轮询而不是挂窗口过程：画面是 mpv 的子窗口，它的窗口过程跑在
    /// mpv 的线程上，我们的 thread_local 状态在那边全是空的，转发必然断链
    /// （见模块文档第 2 条）。轮询只在主线程读两个 Win32 状态，谁也不碰。
    pub fn poll_click(&mut self) {
        unsafe {
            let state = GetAsyncKeyState(VK_LBUTTON);
            let down = state < 0;
            // 低位是「上次调用之后按下过」：两次轮询之间完成的一下轻点也不会漏
            let pressed = (state as u16) & 0x0001 != 0;
            let edge = pressed || (down && !self.button_down);
            self.button_down = down;
            if !edge {
                return;
            }
            // 只看自己窗口是活动窗口时的点击：否则在别的程序里点两下也会命中
            let foreground = GetForegroundWindow();
            let root = GetAncestor(self.parent, GA_ROOT);
            if foreground.is_null() || (foreground != root && foreground != self.parent) {
                return;
            }
            let mut point = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut point) == 0 {
                return;
            }
            if !ScreenToClient(self.parent, &mut point) {
                return;
            }
            let point = (point.x, point.y);
            let now = GetTickCount();
            let outcome = classify_click(
                self.band,
                self.editing,
                point,
                self.last_click,
                now,
                GetDoubleClickTime(),
            );
            match outcome {
                ClickOutcome::BeginEdit => {
                    self.last_click = (0, -1, -1);
                    eprintln!("画面编辑：字幕带内双击 ({}, {})", point.0, point.1);
                    push_command(EditorCommand::BeginEdit);
                }
                ClickOutcome::Finish => {
                    self.last_click = (0, -1, -1);
                    push_command(EditorCommand::Finish);
                }
                ClickOutcome::Ignore => {
                    // 只有落在带子里的按下才参与双击判定；
                    // 带外的点击把记录清掉，免得「点一下表格、再点一下字幕」被当成双击
                    self.last_click = if in_band(self.band, point) {
                        (now, point.0, point.1)
                    } else {
                        (0, -1, -1)
                    };
                }
            }
        }
    }

    /// 把这一层贴到字幕带上。`editing` 为假时**只是隐藏**，什么都不盖。
    ///
    /// 平时不留任何叠层：留下就得靠透明，而透明这条路在本机不通
    /// （见模块文档），盖住就是字幕消失。
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        video: HostRect,
        style: BandStyle,
        font: &str,
        row: Option<(usize, &SegRow)>,
        editable: bool,
        editing: bool,
    ) {
        let (line_main, line_sub) = style.lines(font);
        let two = style.two_lines;
        // 文字块底边 = 画面底部再往上 margin_v —— 和 ASS 的 MarginV 同一个锚点。
        // 以前按「拍出来的总高」往上排，高度一多算就把整块字顶高了。
        let text_bottom = video.y + video.h - style.margin_v;
        let block_h = style.height(font);
        let text_top = text_bottom - block_h;
        // 双击命中区按 ASS 的排版宽度算（宽一点好点中），和真正贴上去的底板分开
        let band_w = (video.w - style.margin_lr * 2).max(160);
        let band_x = video.x + (video.w - band_w) / 2;
        // 底板只是背景：上下各留 PLATE_PAD 盖住描边，**不改文字位置**
        self.band = (band_x, text_top - PLATE_PAD, band_w, block_h + PLATE_PAD * 2);
        self.editing = editing;

        // 双击判定跑在本帧的带子矩形上，所以放在算完之后
        self.poll_click();

        unsafe {
            if !editing {
                if self.shown_editing {
                    ShowWindow(self.source, SW_HIDE);
                    ShowWindow(self.translation, SW_HIDE);
                    ShowWindow(self.hwnd, SW_HIDE);
                    if !self.split_btn.is_null() {
                        ShowWindow(self.split_btn, SW_HIDE);
                    }
                    // 退出编辑：把焦点还给主窗口，别让最后一次输入丢掉
                    SetFocus(self.parent);
                    self.shown_editing = false;
                    self.shown_row = None;
                    self.focus_seen = false;
                }
                return;
            }

            // 字体先就位：下面量文字宽度要用它
            self.ensure_fonts(font, style.main_px, style.sub_px);

            // 底板只包住文字本身。以前铺满整条字幕带，等于在字幕上盖了一块板；
            // 现在按实测文字宽度收紧，看着就是「字幕就地变成可编辑」。
            let pad_x = PLATE_PAD * 2;
            let text_w = match row {
                Some((_, r)) => text_width(
                    if two { self.font_sub } else { self.font_main },
                    &r.text,
                )
                .max(if two {
                    text_width(self.font_main, &r.translation)
                } else {
                    0
                }),
                None => 0,
            };
            let plate_w = if text_w > 0 {
                (text_w + pad_x * 2).clamp(160, band_w)
            } else {
                band_w
            };
            let plate = (
                video.x + (video.w - plate_w) / 2,
                text_top - PLATE_PAD,
                plate_w,
                block_h + PLATE_PAD * 2,
            );
            MoveWindow(self.hwnd, plate.0, plate.1, plate.2, plate.3, true);
            // 压在画面窗口之上，但不抢激活
            SetWindowPos(self.hwnd, HWND_TOP, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010);
            ShowWindow(self.hwnd, SW_SHOWNA);

            // 「拆分」按钮已经取消：拆句改由时间轴上右键「拆分这一句」完成
            // （拆的是指针所在的那一块，跟画面里正在编辑哪一句无关，更符合
            // 校对时的操作顺序）。按钮窗口仍保留但永不显示，随编辑器一起销毁。
            if !self.split_btn.is_null() {
                ShowWindow(self.split_btn, SW_HIDE);
            }

            // 输入框是**底板自己的子窗口**，坐标必须按底板的客户区算。
            //
            // 这里曾经直接套用主窗口坐标（plate_x / text_top），结果控件被摆到
            // 底板外面——子窗口超出父客户区就被裁掉，于是画面里只剩一条暗底，
            // 字一个都不显示，看着就是「双击之后字幕消失了」。
            //
            // 底板顶边 = text_top - PLATE_PAD，所以「贴着文字块顶」就是 PLATE_PAD。
            let src_h = if two { line_sub } else { line_main };
            MoveWindow(self.source, 0, plate.3 - PLATE_PAD - src_h, plate.2, src_h, true);
            if two {
                MoveWindow(self.translation, 0, PLATE_PAD, plate.2, line_main, true);
            }

            // 字体已经在上面就位过（量宽度需要它）
            SendMessageW(self.translation, 0x0030, self.font_main as WPARAM, 1);
            // 没有译文时原文走的是 Main 样式（见 layout_segment），字也跟着大一号
            let src_font = if two { self.font_sub } else { self.font_main };
            SendMessageW(self.source, 0x0030, src_font as WPARAM, 1);

            ShowWindow(self.translation, if two { SW_SHOWNA } else { SW_HIDE });
            ShowWindow(self.source, SW_SHOWNA);
            EnableWindow(self.source, editable);
            EnableWindow(self.translation, editable);

            if let Some((i, r)) = row {
                // 只在「换了一句」或「刚进入编辑」时灌一次文本，
                // 否则用户正在打的字会被自己覆盖掉
                if self.shown_row != Some(i) || !self.shown_editing {
                    let quiet = GetWindowLongPtrW(self.hwnd, SLOT_QUIET) as *mut Cell<bool>;
                    if !quiet.is_null() {
                        (*quiet).set(true);
                    }
                    SetWindowTextW(self.translation, wide(&r.translation).as_ptr());
                    SetWindowTextW(self.source, wide(&r.text).as_ptr());
                    if !quiet.is_null() {
                        (*quiet).set(false);
                    }
                    SetWindowLongPtrW(self.hwnd, SLOT_ROW, i as isize);
                    self.shown_row = Some(i);
                    // 光标直接落到原文上：改错字基本都是改原文
                    SetFocus(if editable { self.source } else { self.hwnd });
                    SendMessageW(self.source, 0x00B1, 0, -1); // EM_SETSEL 全选
                }
            }
            self.has_translation = two;
            self.shown_editing = true;
            self.focus_seen |= self.has_focus();
        }
    }

    /// 按当前字体/字号重建两个 HFONT（规格没变就直接返回）。
    ///
    /// 主行粗体、副行常规，和 ASS 的 Main/Sub 两个样式对齐——
    /// 粗细不一样，同样的字号看起来会差半个像素，编辑时字就会「抖」一下。
    fn ensure_fonts(&mut self, font: &str, main_px: i32, sub_px: i32) {
        let spec = (font.to_string(), main_px, sub_px);
        if self.font_spec == spec {
            return;
        }
        unsafe {
            let face = wide(font);
            let make = |px: i32, weight: i32| {
                CreateFontW(
                    -px.max(8),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    5,
                    0,
                    face.as_ptr(),
                )
            };
            let new_main = make(main_px, FONT_BOLD);
            if !new_main.is_null() {
                let _ = DeleteObject(self.font_main as *mut c_void);
                self.font_main = new_main;
            }
            let new_sub = make(sub_px, FONT_REGULAR);
            if !new_sub.is_null() {
                let _ = DeleteObject(self.font_sub as *mut c_void);
                self.font_sub = new_sub;
            }
            self.font_spec = spec;
        }
    }

    /// 整个都不该出现时（切出方案 2、没有字幕表）调这里。
    pub fn set_visible(&mut self, visible: bool) {        unsafe {
            if !visible {
                ShowWindow(self.source, SW_HIDE);
                ShowWindow(self.translation, SW_HIDE);
                ShowWindow(self.hwnd, SW_HIDE);
                if !self.split_btn.is_null() {
                    ShowWindow(self.split_btn, SW_HIDE);
                }
                self.shown_editing = false;
                self.shown_row = None;
                self.focus_seen = false;
            }
        }
        self.editing = false;
        // 顺手把带子矩形清掉：留着旧矩形就会照着旧位置判「双击字幕」，
        // 攒下的命令等下次切回来时突然生效——那太像见鬼了。
        self.band = (0, 0, 0, 0);
        self.last_click = (0, -1, -1);
    }

    /// 焦点本来在我们这儿、现在跑了——用户点了别处，该收工了。
    pub fn lost_focus(&self) -> bool {
        self.focus_seen && !self.has_focus()
    }

    pub fn has_focus(&self) -> bool {
        unsafe {
            let focus = GetFocus();
            !focus.is_null() && (focus == self.hwnd || IsChild(self.hwnd, focus))
        }
    }

    pub fn take_commands(&self) -> Vec<EditorCommand> {
        COMMANDS.with(|c| {
            c.borrow()
                .as_ref()
                .map(|shared| std::mem::take(&mut *shared.borrow_mut()))
                .unwrap_or_default()
        })
    }
}

impl Drop for CaptionEditor {
    fn drop(&mut self) {
        unsafe {
            if !self.split_btn.is_null() {
                let _ = DestroyWindow(self.split_btn);
            }
            let _ = DestroyWindow(self.hwnd);
            let _ = DeleteObject(self.font_main as *mut c_void);
            let _ = DeleteObject(self.font_sub as *mut c_void);
            let _ = DeleteObject(self.brush as *mut c_void);
        }
        // 句柄会被系统复用，留着旧记录迟早错认成别人的原过程
        PREV_PROCS.with(|m| {
            let mut m = m.borrow_mut();
            for hwnd in [self.source, self.translation] {
                if !hwnd.is_null() {
                    m.remove(&(hwnd as isize));
                }
            }
        });
        COMMANDS.with(|c| *c.borrow_mut() = None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GWL_STYLE: i32 = -16;
    const WS_VISIBLE: u32 = 0x1000_0000;

    /// 窗口**自己**有没有 WS_VISIBLE。
    ///
    /// 不用 `IsWindowVisible`：它要求整条父链都可见，而测试里的父窗口本来就不显示，
    /// 于是「编辑时该显示」这条断言永远测不出东西。
    unsafe fn shown(hwnd: HWND) -> bool {
        GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE != 0
    }

    unsafe fn fake_parent() -> HWND {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("test").as_ptr(),
            // 带 WS_VISIBLE：分层样式只在可见窗口的子窗口上才认（测试里得模拟真窗口）
            0x1000_0000,
            0,
            0,
            400,
            300,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    }

    fn video_and_style() -> (HostRect, BandStyle) {
        let video = HostRect {
            x: 0,
            y: 0,
            w: 1280,
            h: 720,
        };
        let style = BandStyle {
            main_px: 36,
            sub_px: 30,
            margin_v: 30,
            margin_lr: 80,
            two_lines: true,
        };
        (video, style)
    }

    fn seg_row() -> SegRow {
        SegRow {
            start: 1.0,
            end: 3.0,
            text: "测试原文".into(),
            translation: "测试译文".into(),
        }
    }

    /// 底板按文字宽度收紧，不铺满整条字幕带——盖住的面积越小越像「就地编辑」。
    #[test]
    fn plate_is_narrower_than_the_band() {
        unsafe {
            let parent = fake_parent();
            let commands = Rc::new(RefCell::new(Vec::new()));
            let mut editor = CaptionEditor::new(parent, commands).expect("画面字幕层创建失败");
            let (rect, style) = video_and_style();
            let row = seg_row();
            editor.sync(rect, style, "Microsoft YaHei UI", Some((0, &row)), true, true);

            let mut pr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            assert_ne!(GetWindowRect(editor.hwnd, &mut pr), 0);
            let w = pr.right - pr.left;
            assert!(
                w < editor.band.2,
                "底板宽度 {w} 不该等于整条字幕带 {}",
                editor.band.2
            );
            assert!(w >= 160, "底板宽度 {w} 连一行字都装不下");

            editor.sync(rect, style, "Microsoft YaHei UI", Some((0, &row)), true, false);
            let _ = DestroyWindow(parent);
        }
    }

    /// 平时不留叠层：不进编辑就必须是隐藏的，否则会盖住画面里的字幕。
    #[test]
    fn idle_state_covers_nothing() {
        unsafe {
            let parent = fake_parent();
            assert!(!parent.is_null(), "测试父窗口创建失败");
            let commands = Rc::new(RefCell::new(Vec::new()));
            let mut editor = CaptionEditor::new(parent, commands).expect("画面字幕层创建失败");
            let (rect, style) = video_and_style();
            let row = seg_row();
            editor.sync(rect, style, "Microsoft YaHei UI", Some((0, &row)), true, false);

            assert!(!editor.shown_editing);
            assert!(!shown(editor.hwnd), "空闲时不该显示任何叠层");
            // 字幕带矩形算出来了（双击靠它判落点）
            assert!(editor.band.2 > 0, "字幕带宽度没算出来");
            // 文字块底边落在「离画面底部 margin_v」处；底板只比它多留一点
            assert_eq!(editor.band.1 + editor.band.3, 720 - 30 + PLATE_PAD);
            assert!(editor.take_commands().is_empty());

            let _ = DestroyWindow(parent);
        }
    }

    /// 进编辑：同一个窗口显示出来；退出后重新隐藏。
    #[test]
    fn editing_shows_inline_fields_only_while_editing() {
        unsafe {
            let parent = fake_parent();
            let commands = Rc::new(RefCell::new(Vec::new()));
            let mut editor = CaptionEditor::new(parent, commands).expect("画面字幕层创建失败");
            let (rect, style) = video_and_style();
            let row = seg_row();

            editor.sync(rect, style, "Microsoft YaHei UI", Some((0, &row)), true, true);
            assert!(editor.shown_editing);
            assert!(editor.has_translation);
            assert!(shown(editor.hwnd), "编辑时该显示");
            // 输入框必须落在底板里：一旦按主窗口坐标摆，它们会被裁到板外，
            // 用户看到的就是「只剩一块暗底，字幕没了」。
            for field in [editor.translation, editor.source] {
                let mut pr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                let mut fr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                GetWindowRect(editor.hwnd, &mut pr);
                GetWindowRect(field, &mut fr);
                assert!(
                    fr.left >= pr.left && fr.right <= pr.right && fr.top >= pr.top
                        && fr.bottom <= pr.bottom,
                    "输入框跑到底板外面了: field={:?} plate={:?}",
                    (fr.left, fr.top, fr.right, fr.bottom),
                    (pr.left, pr.top, pr.right, pr.bottom)
                );
                assert!(fr.bottom > fr.top, "输入框高度是 0");
            }

            editor.sync(rect, style, "Microsoft YaHei UI", Some((0, &row)), true, false);
            assert!(!editor.shown_editing);
            assert!(!shown(editor.hwnd), "退出编辑后必须藏起来");

            let _ = DestroyWindow(parent);
        }
    }

    /// 一次按下 → 双击 → 收工，全靠纯函数判定，不开窗口。
    #[test]
    fn click_classification() {
        let band = (100, 600, 800, 80); // x, y, w, h
        let inside = (500, 640);
        let outside = (500, 100);
        let none = (0, -1, -1);

        // 带外按两下：不关我们的事
        assert_eq!(
            classify_click(band, false, outside, (1000, 500, 100), 1100, 500),
            ClickOutcome::Ignore
        );
        // 带内第一下：只记时间
        assert_eq!(
            classify_click(band, false, inside, none, 1000, 500),
            ClickOutcome::Ignore
        );
        // 带内第二下、够快够近：进编辑
        assert_eq!(
            classify_click(band, false, inside, (1000, 500, 640), 1200, 500),
            ClickOutcome::BeginEdit
        );
        // 太慢：不算双击
        assert_eq!(
            classify_click(band, false, inside, (1000, 500, 640), 1600, 500),
            ClickOutcome::Ignore
        );
        // 太远（手抖出格）：不算双击
        assert_eq!(
            classify_click(band, false, inside, (1000, 500, 500), 1200, 500),
            ClickOutcome::Ignore
        );
        // 编辑中：带内是输入框自己，带外就是「看够了」
        assert_eq!(
            classify_click(band, true, inside, none, 1000, 500),
            ClickOutcome::Ignore
        );
        assert_eq!(
            classify_click(band, true, outside, none, 1000, 500),
            ClickOutcome::Finish
        );
        // 带子还没算出来（空矩形）：永远不命中
        assert_eq!(
            classify_click((0, 0, 0, 0), false, inside, (1000, 500, 640), 1100, 500),
            ClickOutcome::Ignore
        );
    }

    /// 字幕带高度必须装得下两行字，否则第二行永远被裁掉。
    #[test]
    fn band_height_fits_both_lines() {
        let two = BandStyle {
            main_px: 40,
            sub_px: 32,
            margin_v: 30,
            margin_lr: 80,
            two_lines: true,
        };
        let one = BandStyle {
            two_lines: false,
            ..two
        };
        let f = "Microsoft YaHei UI";
        assert!(two.height(f) > one.height(f));
        let r = line_ratio(f, FONT_REGULAR);
        assert!(two.height(f) >= line_height(40, r) + line_height(32, r));
    }
}
