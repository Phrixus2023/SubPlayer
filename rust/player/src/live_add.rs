//! 「添加直播」弹窗：直播列表顶部的 ＋ 一点就弹出来。
//!
//! 为什么是原生窗口而不是 egui 的 `Window`／`Modal`：画面是 mpv 的 `WS_CHILD`
//! 子窗口，永远压在 egui 绘制内容之上——egui 画的任何东西只要落进画面矩形
//! 就会整块被吞掉。这个弹窗要浮在画面中央，所以只能是独立顶层窗口
//! （`WS_POPUP` + owner=主窗口），和 `settings_float` / `speed_menu` 同一路线。
//!
//! 和那几个浮窗的唯一区别：**这里有输入框**。手绘文字输入要处理光标、选区、
//! IME，不值得；直接用系统 `EDIT` 子控件，深色底靠 `WM_CTLCOLOREDIT` 给刷子。
//! 代价是得子类化它，只为了接住回车（=直接播）和 Esc（=取消）。
//!
//! 交互：回车把地址交给主线程去解析（弹窗**不关**，标题右边显示「正在解析…」
//! 或失败原因，成功后由主线程关掉）；「加入列表」只登记、立刻关；「取消」、
//! 右上角 × 和点弹窗外面（用 `GetAsyncKeyState` 边沿判，和倍速卡片同一招）
//! 都算放弃。地址没填完整（只剩前缀）时校验提示画在输入区下面那行（琥珀色），
//! 不再挤到标题右边去。

#![allow(non_snake_case)]

use crate::win_util::{RECT, POINT};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

use crate::win32::*;
/// 内部圆角取主框架那一档的一半：Win11 给窗口的半径 8、内部一律 4。GDI 的 `RoundRect` /
/// `CreateRoundRectRgn` 收的是椭圆宽高，所以这里是 4 * 2。
const ROUND: i32 = 8;

const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const ES_AUTOHSCROLL: u32 = 0x0080;
const EM_SETMARGINS: u32 = 0x00D3;
const EM_SETCUEBANNER: u32 = 0x1501;
const EM_SETSEL: u32 = 0x00B1;
const WM_SETTEXT: u32 = 0x000C;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_SETCURSOR: u32 = 0x0020;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_CLOSE: u32 = 0x0010;
const WM_PASTE: u32 = 0x0302;
const WM_CUT: u32 = 0x0300;
const WM_CLEAR: u32 = 0x0303;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const VK_LBUTTON: i32 = 0x01;
const GWLP_WNDPROC: i32 = -4;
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
const IDC_HAND: usize = 32649;
const HTCLIENT: isize = 1;
const FONT_REGULAR: i32 = 400;
const FONT_BOLD: i32 = 700;
const MA_ACTIVATE: LRESULT = 1;
/// `LRESULT` 是 `isize` 的别名，没有元组构造器，直接写 0 容易被误读成「空指针」，
/// 这个名字只是让「这里返回的是 0」看得清楚一点
const LRESULT_0: LRESULT = 0;

// ---- 尺寸（客户区坐标，窗口无边框所以客户区 == 整窗）----
//
// 纵向节奏：标题 14（18px 粗体，底 38）→ 输入区 46（高 34，底 80）→
// 提示行 88（底 104）→ 按钮 112（高 28，底 140）→ 底部留白 16，整窗 156 高。
// 输入区和平台选择器**共用一块圆角容器**（中间一条竖分隔线），不再是两个
// 各自带边框的小方块——那会把一行字拆成两块，看着就散。
const W: i32 = 460;
const H: i32 = 156;
const PAD: i32 = 16;
const TITLE_Y: i32 = 14;
const FIELD_Y: i32 = 46;
const FIELD_H: i32 = 34;
/// 输入框下面那行提示（左边是平台说明/校验提示，右边是「回车直接播放」）
const HINT_Y: i32 = 88;
const ROW_Y: i32 = 112;
const BTN_H: i32 = 28;
/// 标题行右上角的关闭按钮边长（热区 24×24，贴着右边距）
const CLOSE_SZ: i32 = 24;
/// 输入区左边平台名的宽度（从容器左沿算到竖分隔线）
const SEL_W: i32 = 84;
/// 分隔线到 EDIT 之间的留白，同时用作输入框右侧内边距
const SEL_GAP: i32 = 12;
/// 平台选择面板：9 个平台排成 3×3，直接在卡片里展开，比一条 9 行的长列表紧凑
const PICK_GAP: i32 = 8;
/// 面板底边到按钮行的间距，比面板顶部的 8 略松一点，免得按钮贴住面板
const PICK_BTN_GAP: i32 = 12;
const PICK_COLS: i32 = 3;
const PICK_ROW_H: i32 = 30;
const PICK_PAD: i32 = 6;
const PICK_W: i32 = W - PAD * 2;
/// 卡片底部留白（收起 / 展开两种高度共用）
const BOTTOM: i32 = 16;

// ---- 配色（与 theme.rs / model_win.rs 同一套）----
const C_PANEL: (u8, u8, u8) = (23, 26, 31);
const C_SURFACE: (u8, u8, u8) = (33, 38, 48);
const C_SURFACE_HI: (u8, u8, u8) = (46, 53, 66);
const C_BORDER: (u8, u8, u8) = (46, 53, 66);
const C_RAIL: (u8, u8, u8) = (42, 48, 58);
const C_TEXT: (u8, u8, u8) = (230, 233, 239);
const C_TEXT_DIM: (u8, u8, u8) = (152, 160, 174);
const C_MUTED: (u8, u8, u8) = (116, 124, 138);
const C_WHITE: (u8, u8, u8) = (255, 255, 255);
const C_ACCENT: (u8, u8, u8) = (76, 154, 255);
const C_ACCENT_DEEP: (u8, u8, u8) = (40, 92, 160);
/// 聚焦描边比纯 ACCENT 收一档，避免整块容器亮得刺眼
const C_FOCUS: (u8, u8, u8) = (62, 130, 218);
const C_SEL_BORDER: (u8, u8, u8) = (47, 84, 132);
const C_ROW_CUR: (u8, u8, u8) = (30, 42, 58);
const C_ROW_CUR_HI: (u8, u8, u8) = (36, 50, 68);
const C_WARN: (u8, u8, u8) = (224, 174, 96);
const C_DANGER: (u8, u8, u8) = (228, 116, 112);
const C_FIELD: (u8, u8, u8) = (26, 30, 37);

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    /// 回车提交：地址交给主线程解析后直接播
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

/// 圆角块：实底 + 1px 描边，和 `model_win::round_box` 同一套画法
unsafe fn round_box(
    hdc: HDC,
    r: (i32, i32, i32, i32),
    fill: (u8, u8, u8),
    border: (u8, u8, u8),
    radius: i32,
) {
    let br = CreateSolidBrush(rgb(fill));
    let old_b = SelectObject(hdc, br);
    let pn = CreatePen(0, 1, rgb(border));
    let old_p = SelectObject(hdc, pn);
    RoundRect(hdc, r.0, r.1, r.2, r.3, radius, radius);
    SelectObject(hdc, old_p);
    DeleteObject(pn);
    SelectObject(hdc, old_b);
    DeleteObject(br);
}

/// 在 (x, y) 画一行字并返回它的像素尺寸（调用前先选好字体）
unsafe fn draw_text(hdc: HDC, s: &str, x: i32, y: i32, color: (u8, u8, u8)) -> SIZE {
    let w = wide(s);
    SetTextColor(hdc, rgb(color));
    TextOutW(hdc, x, y, w.as_ptr(), w.len() as i32 - 1);
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32 - 1, &mut sz);
    sz
}

/// 在矩形里居中画一行字（调用前先选好字体）
unsafe fn draw_centered(
    hdc: HDC,
    s: &str,
    r: (i32, i32, i32, i32),
    color: (u8, u8, u8),
) -> SIZE {
    let w = wide(s);
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32 - 1, &mut sz);
    SetTextColor(hdc, rgb(color));
    TextOutW(
        hdc,
        (r.0 + r.2 - sz.cx) / 2,
        (r.1 + r.3 - sz.cy) / 2,
        w.as_ptr(),
        w.len() as i32 - 1,
    );
    sz
}

/// 两个按钮的矩形：(加入列表, 取消)，从右往左排。
/// `ry` 是按钮行的顶边（面板展开时会下移）。
///
/// 「开始观看」那枚主按钮去掉了：输入完地址按回车就是直接播，点它就是
/// 加入列表——同一行摆两枚按钮反而让人在两件事之间做选择。
fn btn_rects(ry: i32) -> [(i32, i32, i32, i32); 2] {
    let add = (W - PAD - 88, ry, W - PAD, ry + BTN_H);
    let cancel = (add.0 - 10 - 52, ry, add.0 - 10, ry + BTN_H);
    [add, cancel]
}

/// 标题行右上角的关闭按钮（热区 24×24）
fn close_rect() -> (i32, i32, i32, i32) {
    (W - PAD - CLOSE_SZ, TITLE_Y - 2, W - PAD, TITLE_Y - 2 + CLOSE_SZ)
}

/// 输入区整块容器的矩形（平台名 + 竖分隔线 + 输入框都在里面）
fn box_rect() -> (i32, i32, i32, i32) {
    (PAD, FIELD_Y, W - PAD, FIELD_Y + FIELD_H)
}

/// 输入框左边的平台选择器（这块是命中区，视觉上不画独立边框）
fn selector_rect() -> (i32, i32, i32, i32) {
    (PAD, FIELD_Y, PAD + SEL_W, FIELD_Y + FIELD_H)
}

/// 输入框本体（分隔线右侧，两侧各留 SEL_GAP）。
///
/// 上边比容器低 6px、下边贴着描边：单行 EDIT 把文字画在自己矩形偏上的位置
/// （底下那几像素是行距），矩形和容器同心时字看起来是浮在上面的。把 EDIT
/// 整体往下压一截、高度收窄，靠它的居中把字压回容器的视觉中线上。
fn field_rect() -> (i32, i32, i32, i32) {
    let l = PAD + SEL_W + SEL_GAP;
    (l, FIELD_Y + 5, W - PAD - SEL_GAP, FIELD_Y + FIELD_H - 1)
}

/// 首批开放的 9 个平台。`prefix` 是输入框里预填的链接样板，用户只需要
/// 在后面补主播 ID；`id_label` 用于提示「这里该填什么」。
struct Platform {
    name: &'static str,
    prefix: &'static str,
    id_label: &'static str,
}

const PLATFORMS: &[Platform] = &[
    Platform {
        name: "抖音",
        prefix: "https://live.douyin.com/",
        id_label: "抖音号",
    },
    Platform {
        name: "快手",
        prefix: "https://live.kuaishou.com/u/",
        id_label: "快手号",
    },
    Platform {
        name: "虎牙",
        prefix: "https://www.huya.com/",
        id_label: "房间号",
    },
    Platform {
        name: "斗鱼",
        prefix: "https://www.douyu.com/",
        id_label: "房间号",
    },
    Platform {
        name: "B站",
        prefix: "https://live.bilibili.com/",
        id_label: "房间号",
    },
    Platform {
        name: "YY",
        prefix: "https://www.yy.com/",
        id_label: "YY 号",
    },
    Platform {
        name: "TikTok",
        prefix: "https://www.tiktok.com/@",
        id_label: "用户名",
    },
    Platform {
        name: "Twitch",
        prefix: "https://www.twitch.tv/",
        id_label: "频道名",
    },
    Platform {
        name: "YouTube",
        prefix: "https://www.youtube.com/watch?v=",
        id_label: "视频 ID",
    },
];

fn platform_at(i: usize) -> &'static Platform {
    PLATFORMS.get(i).unwrap_or(&PLATFORMS[0])
}

fn prefix_for(i: usize) -> &'static str {
    platform_at(i).prefix
}

/// 输入框下面那行小字：一行说完，别写成两句话把宽度撑满。
fn hint_for(i: usize) -> String {
    format!("只填{}，或直接粘贴完整链接", platform_at(i).id_label)
}

/// 把「主播 ID」拼成直播地址；用户直接粘贴完整链接时原样放行。
fn build_platform_url(i: usize, raw: &str) -> String {
    let p = platform_at(i);
    let s = raw.trim();
    if s.is_empty() {
        return p.prefix.to_string();
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        // 输入框预填了前缀，用户又直接粘贴完整链接时会变成「前缀+链接」；
        // 把后半段取出来，避免拼出两个 http。
        if let Some(tail) = s.strip_prefix(p.prefix) {
            if tail.starts_with("http://") || tail.starts_with("https://") {
                return tail.trim().to_string();
            }
        }
        return s.to_string();
    }
    let id = s.trim_start_matches('@').trim();
    format!("{}{}", p.prefix, id)
}

/// 命中测试。返回：0 加入列表 / 1 取消 / 2 关闭 × / 3 平台选择器 /
/// 4+idx 面板里的第 idx 个平台。
fn hit(x: i32, y: i32) -> Option<u8> {
    let pick_open = with_state(|i| i.pick_open).unwrap_or(false);
    for (i, (l, t, r, b)) in btn_rects(row_y(pick_open)).iter().enumerate() {
        if x >= *l && x < *r && y >= *t && y < *b {
            return Some(i as u8);
        }
    }
    let (xl, xt, xr, xb) = close_rect();
    if x >= xl && x < xr && y >= xt && y < xb {
        return Some(2);
    }
    let (l, t, r, b) = selector_rect();
    if x >= l && x < r && y >= t && y < b {
        return Some(3);
    }
    if pick_open {
        if let Some(idx) = pick_hit(x, y) {
            return Some(4 + idx as u8);
        }
    }
    None
}

struct Inner {
    hwnd: HWND,
    field: HWND,
    /// 已选中的平台下标（9 个平台，默认抖音）
    platform: usize,
    /// 已经显示了（不是「用户想要显示」：那个开关在主线程）
    open: bool,
    /// 平台面板是否展开（展开时窗口更高、按钮行下移）
    pick_open: bool,
    /// 面板里鼠标停在哪一格
    pick_hover: Option<usize>,
    hover: Option<u8>,
    pressed: Option<u8>,
    picking: Option<Cmd>,
    msg: String,
    /// 本地校验提示（「请补上抖音号」）：画在输入区下面那行，用户一改输入就清掉
    local_msg: String,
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
            // 面板开着时先收面板，再按一次才关弹窗
            if with_state(|i| i.pick_open).unwrap_or(false) {
                unsafe { set_pick_open(false) };
                return 0;
            }
            if let Some(i) = STATE.with(|s| s.borrow().as_ref().map(|x| x.hwnd)) {
                hide_window(i);
            }
            with_state(|i| i.picking = Some(Cmd::Cancel));
            return 0;
        }
    }
    // 焦点进/出输入框时，容器描边要在普通色和强调色之间换一次，得让
    // 弹窗重画；EDIT 自己是子控件，不会自动带累父窗口。
    if msg == WM_SETFOCUS || msg == WM_KILLFOCUS {
        if let Some(i) = STATE.with(|s| s.borrow().as_ref().map(|x| x.hwnd)) {
            let _ = InvalidateRect(i, null(), false);
        }
    }
    // 用户一改输入就把校验提示清掉（打字、退格、粘贴、剪切都会走这些消息）
    if msg == WM_CHAR || msg == WM_PASTE || msg == WM_CUT || msg == WM_CLEAR {
        let had = with_state(|i| {
            let had = !i.local_msg.is_empty();
            i.local_msg.clear();
            had
        })
        .unwrap_or(false);
        if had {
            if let Some(i) = STATE.with(|s| s.borrow().as_ref().map(|x| x.hwnd)) {
                let _ = InvalidateRect(i, null(), false);
            }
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

/// 写入输入框并把光标放到末尾，用户可以接着输入主播 ID。
unsafe fn set_field_text(field: HWND, text: &str) {
    let buf = wide(text);
    SendMessageW(field, WM_SETTEXT, 0, buf.as_ptr() as LPARAM);
    let n = (buf.len().saturating_sub(1)) as WPARAM;
    SendMessageW(field, EM_SETSEL, n, n as LPARAM);
}

/// 切换平台：保留已经输入的主播 ID；如果输入框里是完整链接，就重置成新前缀。
unsafe fn apply_platform(idx: usize) {
    let old = with_state(|i| i.platform).unwrap_or(0);
    let field = with_state(|i| i.field);
    let Some(field) = field else { return; };
    let current = field_text(field);
    let tail = current
        .strip_prefix(prefix_for(old))
        .unwrap_or("")
        .trim()
        .to_string();
    let text = if tail.starts_with("http://") || tail.starts_with("https://") {
        prefix_for(idx).to_string()
    } else {
        format!("{}{}", prefix_for(idx), tail)
    };
    with_state(|i| {
        i.platform = idx;
        i.local_msg.clear();
        SendMessageW(i.field, WM_SETTEXT, 0, wide("").as_ptr() as LPARAM);
    });
    set_field_text(field, &text);
    let cue = wide(&hint_for(idx));
    with_state(|i| {
        SendMessageW(i.field, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
    });
}

/// 回车 / 点「加入列表」：读地址、把命令放进队列
unsafe fn submit_from_field(play: bool) {
    let field = match with_state(|i| i.field) {
        Some(f) => f,
        None => return,
    };
    let platform = with_state(|i| i.platform).unwrap_or(0);
    let raw = field_text(field);
    if raw.is_empty() {
        return; // 空地址：什么也不做，光标还在框里
    }
    let text = build_platform_url(platform, &raw);
    if text == prefix_for(platform) {
        with_state(|i| {
            i.msg.clear();
            i.local_msg = format!("请补上{}", platform_at(platform).id_label);
        });
        if let Some(d) = with_state(|i| i.hwnd) {
            let _ = InvalidateRect(d, null(), false);
        }
        SetFocus(field);
        return;
    }
    with_state(|i| {
        i.local_msg.clear();
        i.picking = Some(if play {
            Cmd::Play(text)
        } else {
            Cmd::Add(text)
        });
    });
}

fn hide_window(hwnd: HWND) {
    unsafe {
        // 先收面板再藏窗口，下次打开时高度才是收起态
        if with_state(|i| i.pick_open).unwrap_or(false) {
            set_pick_open(false);
        }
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

// ---- 平台选择面板 ------------------------------------------------------
//
// 面板直接长在卡片里：点开时窗口向下拉高，平台按 3×3 铺在输入区下面，
// 按钮行顺势下移。这样不用第二个窗口，也不会有浮层盖住按钮、层级打架的问题，
// 收起后卡片又回到一行的高度。

/// 面板整体矩形（3 列，行数按平台个数算；收起时只是不画、窗口变矮）
fn pick_rect() -> (i32, i32, i32, i32) {
    let l = PAD;
    let t = FIELD_Y + FIELD_H + PICK_GAP;
    let rows = ((PLATFORMS.len() as i32) + PICK_COLS - 1) / PICK_COLS;
    let h = PICK_PAD * 2 + PICK_ROW_H * rows.max(1);
    (l, t, l + PICK_W, t + h)
}

/// 第 idx 个平台格子的矩形。
///
/// 三列按可用宽度整数均分（边界取整，余数摊到后两列），这样最右一列正好
/// 贴住面板右侧内边距，不会出现左边 6px、右边 8px 的错位。
fn pick_cell(idx: usize) -> (i32, i32, i32, i32) {
    let (pl, pt, pr, _) = pick_rect();
    let inner_l = pl + PICK_PAD;
    let inner_w = (pr - pl) - PICK_PAD * 2;
    let c = idx as i32 % PICK_COLS;
    let r = idx as i32 / PICK_COLS;
    let l = inner_l + inner_w * c / PICK_COLS;
    let rgt = inner_l + inner_w * (c + 1) / PICK_COLS;
    let t = pt + PICK_PAD + r * PICK_ROW_H;
    (l, t, rgt, t + PICK_ROW_H)
}

/// 卡片坐标 → 平台下标（不在面板里返回 None）
fn pick_hit(x: i32, y: i32) -> Option<usize> {
    let (pl, pt, pr, pb) = pick_rect();
    if x < pl || x >= pr || y < pt || y >= pb {
        return None;
    }
    let inner_l = pl + PICK_PAD;
    let inner_r = pr - PICK_PAD;
    if x < inner_l || x >= inner_r {
        return None;
    }
    let inner_w = inner_r - inner_l;
    let c = ((x - inner_l) * PICK_COLS) / inner_w;
    let r = (y - pt - PICK_PAD) / PICK_ROW_H;
    if c < 0 || c >= PICK_COLS || r < 0 {
        return None;
    }
    let idx = r * PICK_COLS + c;
    if (idx as usize) < PLATFORMS.len() {
        Some(idx as usize)
    } else {
        None
    }
}

/// 按钮行的 y：面板展开时整体下移，始终排在面板下面（间距比面板顶部的
/// `PICK_GAP` 略松一点）
fn row_y(pick_open: bool) -> i32 {
    if pick_open {
        pick_rect().3 + PICK_BTN_GAP
    } else {
        ROW_Y
    }
}

/// 窗口客户区高度：按面板开合算，收起就是常量 H
fn dialog_h() -> i32 {
    if with_state(|i| i.pick_open).unwrap_or(false) {
        row_y(true) + BTN_H + BOTTOM
    } else {
        H
    }
}

/// 面板展开 / 收起：改窗口高度并重算圆角区域。
///
/// 高度变化只改下沿，左上角不动，所以里的输入框、按钮都不会跳位；
/// 只有按钮行随 `row_y` 下移。往下长会顶出屏幕时把窗口整体上移一点。
unsafe fn set_pick_open(open: bool) {
    let Some(hwnd) = with_state(|i| i.hwnd) else {
        return;
    };
    with_state(|i| {
        i.pick_open = open;
        i.pick_hover = None;
    });
    resize_to_contents(hwnd);
    // 面板的格子都画在弹窗自己身上，焦点仍应留在输入框里，用户能接着打字；
    // 收起时也是同一套逻辑。
    if let Some(field) = with_state(|i| i.field) {
        let _ = SetFocus(field);
    }
    let _ = InvalidateRect(hwnd, null(), false);
}

/// 按「当前面板内容」重算窗口高度并摆回屏幕上。
///
/// 高度变化只改下沿，左上角不动，所以里的输入框、按钮都不会跳位；
/// 只有按钮行随 `row_y` 下移。往下长会顶出屏幕时把窗口整体上移一点。
unsafe fn resize_to_contents(hwnd: HWND) {
    let h = dialog_h();
    let mut r = RECT::default();
    if GetWindowRect(hwnd, &mut r) == 0 {
        return;
    }
    let mut y = r.top;
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    if y + h > screen_h - 8 {
        y = (screen_h - 8 - h).max(8);
    }
    SetWindowPos(
        hwnd,
        null_mut(),
        r.left,
        y,
        W,
        h,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    let rgn = CreateRoundRectRgn(0, 0, W + 1, h + 1, ROUND, ROUND);
    SetWindowRgn(hwnd, rgn, true);
}

/// 选中某个平台：换输入框前缀/提示、收起面板、焦点还给输入框
unsafe fn pick_platform(idx: usize) {
    apply_platform(idx);
    set_pick_open(false);
    if let Some(f) = with_state(|i| i.field) {
        SetFocus(f);
    }
}
/// 按像素宽度裁字：放不下就从尾部去掉字符并补省略号。
unsafe fn fit_width(mem: HDC, font: HFONT, s: &str, maxw: i32) -> String {
    if maxw <= 8 {
        return String::new();
    }
    SelectObject(mem, font);
    let full = wide(s);
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(mem, full.as_ptr(), full.len() as i32 - 1, &mut sz);
    if sz.cx <= maxw {
        return s.to_string();
    }
    let mut chars: Vec<char> = s.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let mut t: String = chars.iter().collect();
        t.push('…');
        let w2 = wide(&t);
        let mut sz2 = SIZE::default();
        GetTextExtentPoint32W(mem, w2.as_ptr(), w2.len() as i32 - 1, &mut sz2);
        if sz2.cx <= maxw {
            return t;
        }
    }
    String::new()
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
    round_box(mem, (0, 0, w, h), C_PANEL, C_BORDER, ROUND);

    let (
        title_font,
        small_font,
        btn_font,
        field_font,
        msg,
        local_msg,
        busy,
        hover,
        pressed,
        pick_open,
        pick_hover,
        platform,
    ) = match with_state(|i| {
        (
            i.title_font,
            i.small_font,
            i.btn_font,
            i.field_font,
            i.msg.clone(),
            i.local_msg.clone(),
            i.busy,
            i.hover,
            i.pressed,
            i.pick_open,
            i.pick_hover,
            i.platform,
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
    SetBkMode(mem, TRANSPARENT);
    SelectObject(mem, title_font);
    let tsize = draw_text(mem, "添加直播", PAD, TITLE_Y, C_TEXT);

    // 右上角关闭 ×：平时只有灰色符号，悬停/按下给一块圆角底
    let (xl, xt, xr, xb) = close_rect();
    let xhot = hover == Some(2) || pressed == Some(2);
    if xhot {
        round_box(mem, (xl, xt, xr, xb), C_SURFACE_HI, C_SURFACE_HI, ROUND);
    }
    SelectObject(mem, field_font);
    draw_centered(
        mem,
        "×",
        (xl, xt - 1, xr, xb - 1),
        if xhot { C_TEXT } else { C_MUTED },
    );

    // 标题右边：解析状态 / 失败原因（校验提示不放这里，见下面提示行）。
    // 右对齐让到 × 左边，字太多就截断加省略号。
    let note = if busy {
        "正在解析…".to_string()
    } else {
        msg
    };
    if !note.is_empty() {
        SelectObject(mem, small_font);
        let color = if busy { C_TEXT_DIM } else { C_DANGER };
        let left = PAD + tsize.cx + 14;
        let room = (xl - 8) - left;
        let text = fit_width(mem, small_font, &note, room);
        if !text.is_empty() {
            let n = wide(&text);
            let mut nsize = SIZE::default();
            GetTextExtentPoint32W(mem, n.as_ptr(), n.len() as i32 - 1, &mut nsize);
            SetTextColor(mem, rgb(color));
            TextOutW(
                mem,
                xl - 8 - nsize.cx,
                TITLE_Y + (tsize.cy - nsize.cy) / 2,
                n.as_ptr(),
                n.len() as i32 - 1,
            );
        }
    }

    // 输入区：一整块圆角容器。左边平台名 + 竖分隔线 + 右边输入框（EDIT 自己
    // 画底色和文字，这里只铺底板和描边）。输入框有焦点时描边转强调色。
    let (cl, ct, cr, cb) = box_rect();
    let focused = GetFocus() == with_state(|i| i.field).unwrap_or(null_mut());
    let edge = if focused { C_FOCUS } else { C_BORDER };
    round_box(mem, (cl, ct, cr, cb), C_FIELD, edge, ROUND);

    // 平台名和输入框之间的竖分隔线，两端各留 9px，不顶到圆角
    bar(mem, PAD + SEL_W, ct + 9, 1, FIELD_H - 18, C_RAIL);

    // 左边平台选择器：悬停/按下/面板展开时给一块内缩的圆角底，提示这块可点；
    // 面板展开时箭头翻成 ▲ 并染强调色，一眼能看出「现在是展开状态」。
    let (sl, st, sr, sb) = selector_rect();
    let sel_hot = hover == Some(3) || pressed == Some(3);
    if pick_open || sel_hot {
        let fill = if pick_open || pressed == Some(3) {
            C_SURFACE_HI
        } else {
            C_SURFACE
        };
        round_box(mem, (sl + 2, st + 2, sr - 2, sb - 2), fill, fill, ROUND);
    }
    SelectObject(mem, field_font);
    let name = wide(platform_at(platform).name);
    let mut size = SIZE::default();
    GetTextExtentPoint32W(mem, name.as_ptr(), name.len() as i32 - 1, &mut size);
    SetTextColor(
        mem,
        rgb(if pick_open || sel_hot {
            C_TEXT
        } else {
            C_TEXT_DIM
        }),
    );
    TextOutW(
        mem,
        sl + 12,
        (st + sb - size.cy) / 2 + 1,
        name.as_ptr(),
        name.len() as i32 - 1,
    );

    // 下拉箭头用字体里的 ▲ / ▼（雅黑自带，抗锯齿比 bar 拼的阶梯三角干净）
    SelectObject(mem, small_font);
    let arrow = if pick_open { "▲" } else { "▼" };
    let arrow_c = if pick_open {
        C_ACCENT
    } else if sel_hot {
        C_TEXT
    } else {
        C_TEXT_DIM
    };
    let aw = wide(arrow);
    let mut asize = SIZE::default();
    GetTextExtentPoint32W(mem, aw.as_ptr(), aw.len() as i32 - 1, &mut asize);
    SetTextColor(mem, rgb(arrow_c));
    TextOutW(
        mem,
        sr - 16 - asize.cx / 2,
        (st + sb - asize.cy) / 2,
        aw.as_ptr(),
        aw.len() as i32 - 1,
    );

    // 提示行（收起时）：左边是平台说明，有校验提示时顶替成琥珀色；
    // 右边补一句「回车直接播放」——这个隐藏操作之前完全没地方写。
    if !pick_open {
        SelectObject(mem, small_font);
        if !local_msg.is_empty() {
            draw_text(mem, &local_msg, PAD, HINT_Y, C_WARN);
        } else {
            draw_text(mem, &hint_for(platform), PAD, HINT_Y, C_TEXT_DIM);
        }
        let tip = "回车直接播放";
        let tw = wide(tip);
        let mut tsz = SIZE::default();
        GetTextExtentPoint32W(mem, tw.as_ptr(), tw.len() as i32 - 1, &mut tsz);
        SetTextColor(mem, rgb(C_MUTED));
        TextOutW(
            mem,
            W - PAD - tsz.cx,
            HINT_Y,
            tw.as_ptr(),
            tw.len() as i32 - 1,
        );
    }

    // 面板：3 列铺在输入区下面。底下一块浅色圆角板，格子里放平台名；
    // 当前平台用强调色淡底 + 细边（和模型窗口选中行同一套语义），
    // 鼠标停的那格用亮一档的实底。
    if pick_open {
        let (pl, pt, pr, pb) = pick_rect();
        round_box(mem, (pl, pt, pr, pb), C_SURFACE, C_SURFACE_HI, ROUND);

        SelectObject(mem, field_font);
        for (k, p) in PLATFORMS.iter().enumerate() {
            let (l, t, r, b) = pick_cell(k);
            let hot = pick_hover == Some(k);
            let selected = platform == k;
            let cell = (l + 2, t + 2, r - 2, b - 2);
            if selected {
                let fill = if hot { C_ROW_CUR_HI } else { C_ROW_CUR };
                let border = if hot { (64, 112, 176) } else { C_SEL_BORDER };
                round_box(mem, cell, fill, border, ROUND);
            } else if hot {
                round_box(mem, cell, C_SURFACE_HI, C_SURFACE_HI, ROUND);
            }
            let color = if selected { C_ACCENT } else { C_TEXT };
            draw_centered(mem, p.name, (l, t, r, b), color);
        }
    }

    // 按钮：主按钮（加入列表）实底，悬停/按下加深并亮一圈强调色描边；
    // 次按钮（取消）描边幽灵按钮，悬停提亮一档。
    let rects = btn_rects(row_y(pick_open));
    for (i, (l, t, r, b)) in rects.iter().enumerate() {
        let idx = i as u8;
        let hot = hover == Some(idx) || pressed == Some(idx);
        let is_add = i == 0;
        let (fill, border, fg) = if is_add {
            if busy {
                (C_SURFACE, C_BORDER, C_MUTED)
            } else if hot {
                (C_ACCENT_DEEP, C_ACCENT, C_WHITE)
            } else {
                (C_ACCENT, C_ACCENT, C_WHITE)
            }
        } else if hot {
            (C_SURFACE_HI, C_BORDER, C_TEXT)
        } else {
            (C_SURFACE, C_BORDER, C_TEXT_DIM)
        };
        round_box(mem, (*l, *t, *r, *b), fill, border, ROUND);
        let label = if is_add { "加入列表" } else { "取消" };
        SelectObject(mem, btn_font);
        draw_centered(mem, label, (*l, *t, *r, *b), fg);
    }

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
        WM_SETCURSOR => {
            // 悬停在按钮 / 关闭 / 选择器 / 面板格子上时换手型光标
            if (lp & 0xffff) as isize == HTCLIENT {
                let hand = with_state(|i| i.hover.is_some() || i.pick_hover.is_some())
                    .unwrap_or(false);
                let name = if hand { IDC_HAND } else { IDC_ARROW };
                let cur = LoadCursorW(null_mut(), name as *const u16);
                if !cur.is_null() {
                    SetCursor(cur);
                }
                return 1;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEMOVE => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let h = hit(x, y);
            // 按钮/选择器的高亮和面板格子的高亮分开记：一个 u8 装不下两种
            let btn = if h.is_some() && h.unwrap_or(0) < 4 {
                h
            } else {
                None
            };
            let cell = if with_state(|i| i.pick_open).unwrap_or(false) {
                pick_hit(x, y)
            } else {
                None
            };
            let changed = with_state(|i| {
                let mut dirty = false;
                if i.hover != btn {
                    i.hover = btn;
                    dirty = true;
                }
                if i.pick_hover != cell {
                    i.pick_hover = cell;
                    dirty = true;
                }
                dirty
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
            // 点在卡片的空白处：收起面板
            if h.is_none() && with_state(|i| i.pick_open).unwrap_or(false) {
                unsafe { set_pick_open(false) };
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
            let pressed = with_state(|i| i.pressed.take()).flatten();
            let _ = InvalidateRect(hwnd, null(), false);
            if let Some(p) = pressed {
                // 收起面板会让按钮行上移，这里按「按下那一刻」的语义判定：
                // 只要按下的和抬起的是同一个按钮就执行，不再按坐标二次比较。
                if p < 4 {
                    let same = hit(x, y) == Some(p);
                    if same {
                        // 按钮要执行了，面板先收（否则窗口还顶着面板的高度）
                        if p != 3 && with_state(|i| i.pick_open).unwrap_or(false) {
                            unsafe { set_pick_open(false) };
                        }
                        match p {
                            0 => submit_from_field(false),
                            1 => {
                                with_state(|i| i.picking = Some(Cmd::Cancel));
                            }
                            3 => {
                                let open = with_state(|i| i.pick_open).unwrap_or(false);
                                unsafe { set_pick_open(!open) };
                                // 点选择器会激活弹窗、焦点落到窗口本身；还回输入框，
                                // 这样光标和强调色描边都还在
                                if let Some(f) = with_state(|i| i.field) {
                                    let _ = SetFocus(f);
                                }
                            }
                            _ => {
                                with_state(|i| i.picking = Some(Cmd::Cancel));
                            }
                        }
                    }
                } else {
                    // 面板格子：抬起时还落在同一格才算选中
                    let idx = (p - 4) as usize;
                    if with_state(|i| i.pick_open).unwrap_or(false) && pick_hit(x, y) == Some(idx) {
                        unsafe { pick_platform(idx) };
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
            let class_name = wide("subplayer_live_add");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                // 试过 CS_DROPSHADOW：WS_POPUP + SetWindowRgn 的圆角窗口拿不到系统投影，
                // 层次感改由提亮描边（C_BORDER 对齐 model_win 卡片）来撑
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
                -12,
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
                -12,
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
            SendMessageW(field, EM_SETMARGINS, 0x0003, 2 | (2 << 16));
            // 空着时的灰提示；正常打开时输入框会直接预填平台前缀，cue 只在
            // 用户全选删空后短暂出现。
            let cue = wide(&hint_for(0));
            SendMessageW(field, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
            // 子类化：只为了接回车 / Esc
            let prev = SetWindowLongPtrW(field, GWLP_WNDPROC, edit_proc as *const () as isize);
            PREV.with(|p| p.set(prev));

            let brush = CreateSolidBrush(rgb(C_FIELD));
            STATE.with(|s| {
                *s.borrow_mut() = Some(Inner {
                    hwnd,
                    field,
                    platform: 0,
                    open: false,
                    pick_open: false,
                    pick_hover: None,
                    hover: None,
                    pressed: None,
                    picking: None,
                    msg: String::new(),
                    local_msg: String::new(),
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
                i.pick_hover = None;
                i.msg.clear();
                i.local_msg.clear();
                i.busy = false;
                // 基线对齐「此刻鼠标按没按着」：弹窗多半是被这次点击打开的，
                // 若不留基线，这一下会被 away_click 当成「点了外面」而立刻关掉。
                i.l_down = GetAsyncKeyState(VK_LBUTTON) < 0;
                // 每次打开都把当前平台的链接样板预填好，光标放到末尾：
                // 用户只需要接着输入主播 ID，不用自己敲一长串域名。
                let text = prefix_for(i.platform).to_string();
                let cue = wide(&hint_for(i.platform));
                SendMessageW(i.field, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
                set_field_text(i.field, &text);
            });
            SetWindowPos(
                self.hwnd,
                null_mut(),
                x,
                y,
                W,
                H,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let rgn = CreateRoundRectRgn(0, 0, W + 1, H + 1, ROUND, ROUND);
            SetWindowRgn(self.hwnd, rgn, true);
            ShowWindow(self.hwnd, SW_SHOW);
            // 弹窗是 owner 窗口的 popup，第一次 Show 不一定会被激活；不激活就
            // 拿不到键盘焦点，输入框的强调色描边也就亮不起来。这里明确抢一次
            // 前台，再把焦点交给输入框。
            SetForegroundWindow(self.hwnd);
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

    /// 取走用户的操作（回车直接播 / 加入列表 / 取消）
    pub fn poll(&self) -> Option<Cmd> {
        with_state(|i| i.picking.take()).flatten()
    }

    /// 点弹窗外面：左键按下这一刻、光标不在窗口矩形里。
    ///
    /// 面板开着时先把面板收起来，这一次点击不算「关闭弹窗」——面板在卡片里，
    /// 但它占的空间会让用户下意识点一下别处退出选平台。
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
                    let in_dialog = p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
                    if !in_dialog && with_state(|i| i.pick_open).unwrap_or(false) {
                        set_pick_open(false);
                        return false;
                    }
                    return !in_dialog;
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
            STATE.with(|s| *s.borrow_mut() = None);
            if !self.hwnd.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}
