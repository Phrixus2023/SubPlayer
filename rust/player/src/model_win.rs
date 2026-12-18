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
use std::ptr::null;
use std::ptr::null_mut;
use std::rc::Rc;

use crate::win_util::{RECT, contains, rect, wide, wide_cstr};
use crate::win32::*;
/// 内部圆角取主框架那一档的一半：Win11 给窗口的半径 8、内部一律 4。GDI 的 `RoundRect` /
/// `CreateRoundRectRgn` 收的是椭圆宽高，所以这里是 4 * 2。
const ROUND: i32 = 8;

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
const C_SURFACE_HI: (u8, u8, u8) = (46, 53, 66);
/// 运行环境卡片的底：比面板亮一档、比控件底暗一档，托起整块信息
const C_CARD: (u8, u8, u8) = (28, 32, 40);
const C_TEXT: (u8, u8, u8) = (230, 233, 239);
const C_DIM: (u8, u8, u8) = (152, 160, 174);
/// 与 theme::TEXT_FAINT 同值（原 110,118,130 偏暗）
const C_FAINT: (u8, u8, u8) = (148, 156, 170);
/// 最弱一档：只给脚注、标签这类不该抢眼的字
const C_MUTED: (u8, u8, u8) = (116, 124, 138);
/// 环境行的值：比正文弱、比标签亮
const C_VALUE: (u8, u8, u8) = (198, 204, 214);
const C_ACCENT: (u8, u8, u8) = (76, 154, 255);
const C_ACCENT_DEEP: (u8, u8, u8) = (40, 92, 160);
const C_RAIL: (u8, u8, u8) = (42, 48, 58);
const C_BORDER: (u8, u8, u8) = (46, 53, 66);
const C_WHITE: (u8, u8, u8) = (255, 255, 255);
/// 回落提醒用的暖色：比正文黄一点，又不至于像报错
const C_WARN: (u8, u8, u8) = (224, 174, 96);
const C_OK: (u8, u8, u8) = (95, 208, 138);
const C_DANGER: (u8, u8, u8) = (228, 116, 112);
/// 选中行底色（和字幕表的当前行同色）
const C_ROW_CUR: (u8, u8, u8) = (30, 42, 58);
const C_ROW_CUR_HI: (u8, u8, u8) = (36, 50, 68);

// ---- 布局（逻辑像素，100% DPI 下等于物理像素）----
const W: i32 = 560;
const PAD: i32 = 14;
const HEAD: i32 = 28;
const GROUP_H: i32 = 26;
const ROW_H: i32 = 36;
const BTN_W: i32 = 72;
const BTN_H: i32 = 24;
const FOOT_H: i32 = 34;
/// 运行环境卡片：内边距、标题行、每行说明、回落提醒
const ENV_PAD: i32 = 12;
const ENV_HEAD: i32 = 24;
const ENV_LINE: i32 = 18;
const ENV_NOTE: i32 = 20;
/// 环境行「标签列」宽度（显卡 / 处理器 / 识别 / 翻译 / 档位）
const ENV_LABEL_W: i32 = 46;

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

/// 运行环境卡片占的高度（画的时候必须按同样的数推进 y，不然点击区错位）：
/// 卡片本身 + 和下面分组之间的 10px 留白。
fn env_height(env: &Env) -> i32 {
    let mut card = ENV_PAD * 2 + ENV_HEAD + env.lines.len() as i32 * ENV_LINE;
    if !env.note.is_empty() {
        card += ENV_NOTE;
    }
    card + 10
}

/// 卡片尺寸。主线程摆位时也用它。
pub fn view_size(view: &View) -> (i32, i32) {
    let mut h = PAD + HEAD + 8;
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
    // 分隔线前的留白 8 + 1px 线 + 8 + 两行脚注
    h += 8 + 1 + 8 + FOOT_H + PAD;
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
    f_title: HFONT,
    f_group: HFONT,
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

/// 圆角块 + 1px 描边：卡片、胶囊、描边按钮共用
fn round_box(hdc: HDC, r: RECT, fill_c: (u8, u8, u8), border_c: (u8, u8, u8), radius: i32) {
    unsafe {
        let radius = radius.min((r.right - r.left).min(r.bottom - r.top)).max(1);
        let br = CreateSolidBrush(color(fill_c));
        let pen = CreatePen(0, 1, color(border_c));
        let old = SelectObject(hdc, br);
        let old_pen = SelectObject(hdc, pen);
        RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old);
        DeleteObject(pen);
        DeleteObject(br);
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

    // 标题 + 右上角「重新扫描」「×」
    text(hdc, inner.f_title, "模型设置", l, y - 3, C_TEXT, None);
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

    // 「重新扫描」：目录里手动丢了新权重时用。画成轻描边按钮，看得出能点
    let rescan = rect(r - 24 - 8 - 76, y, 76, 24);
    let rescan_hot = matches!(inner.hover, Some(h) if h == HIT_RESCAN);
    round_box(
        hdc,
        rescan,
        if rescan_hot { C_SURFACE_HI } else { C_PANEL },
        if rescan_hot { C_BORDER } else { C_RAIL },
        ROUND,
    );
    text(
        hdc,
        inner.f_small,
        "重新扫描",
        0,
        rescan.top + 5,
        if rescan_hot { C_TEXT } else { C_DIM },
        Some(rescan.right - 12),
    );
    inner.hits.push((HIT_RESCAN, rescan));

    y += HEAD + 8;
    if let Some(env) = inner.view.env.clone() {
        // 运行环境收进一块浅色卡片：标签列 + 值列，五行不再糊成一段灰字。
        // 「重新检测」丢后端缓存重探一次（插了显卡、换了驱动、刚腾出显存都能看见）
        let card_h = ENV_PAD * 2
            + ENV_HEAD
            + env.lines.len() as i32 * ENV_LINE
            + if env.note.is_empty() { 0 } else { ENV_NOTE };
        round_box(hdc, rect(l, y, r - l, card_h), C_CARD, C_BORDER, ROUND);
        let il = l + ENV_PAD;
        let ir = r - ENV_PAD;
        text(
            hdc,
            inner.f_group,
            "运行环境",
            il,
            y + ENV_PAD + 2,
            C_DIM,
            None,
        );
        let recheck = rect(ir - 68, y + ENV_PAD, 68, 20);
        let hot = matches!(inner.hover, Some(h) if h == HIT_RECHECK);
        if hot {
            round_fill(hdc, recheck, C_SURFACE, ROUND);
        }
        text(
            hdc,
            inner.f_small,
            if env.checking { "检测中…" } else { "重新检测" },
            0,
            recheck.top + 4,
            if hot { C_TEXT } else { C_DIM },
            Some(recheck.right - 10),
        );
        inner.hits.push((HIT_RECHECK, recheck));

        let mut ly = y + ENV_PAD + ENV_HEAD;
        for line in &env.lines {
            let (lab, val) = line.split_once(' ').unwrap_or((line.as_str(), ""));
            let lab = if lab == "CPU" { "处理器" } else { lab };
            text(hdc, inner.f_small, lab, il, ly + 3, C_MUTED, None);
            let col = if line.contains('⚠') { C_WARN } else { C_VALUE };
            let vx = il + ENV_LABEL_W;
            let shown = clip(hdc, inner.f_small, val, ir - vx);
            text(hdc, inner.f_small, &shown, vx, ly + 3, col, None);
            ly += ENV_LINE;
        }
        if !env.note.is_empty() {
            let shown = clip(hdc, inner.f_small, &env.note, ir - il);
            text(hdc, inner.f_small, &shown, il, ly + 3, C_WARN, None);
        }
        y += env_height(&env);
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
                // 分组标题：加粗小字 + 右侧一条细线，和模型行拉开层级
                let gy = y + 8;
                let gw = text(hdc, inner.f_group, &m.group, l, gy, C_DIM, None);
                let line_x = l + gw + 10;
                if line_x < r {
                    fill(hdc, rect(line_x, gy + 7, r - line_x, 1), C_RAIL);
                }
                y += GROUP_H;
            }

            let row = rect(l, y, r - l, ROW_H);
            let id = HIT_ROW + i as i32;
            let hot = matches!(inner.hover, Some(h) if h == id);
            if m.selected {
                // 选中行：底色 + 左侧强调条，和字幕表的当前行同一套语言
                round_fill(hdc, row, if hot { C_ROW_CUR_HI } else { C_ROW_CUR }, ROUND);
                round_fill(
                    hdc,
                    rect(row.left + 2, row.top + 9, 3, ROW_H - 18),
                    C_ACCENT,
                    3,
                );
            } else if hot {
                round_fill(hdc, row, C_SURFACE, ROUND);
            }
            inner.hits.push((id, row));

            // 名字和规格分开：名字亮、规格暗，不再是一整串同色字
            let (name, specs) = split_label(&m.label);
            let name_x = row.left + 14;
            let name_w = text(
                hdc,
                inner.f_main,
                name,
                name_x,
                row.top + 10,
                if m.selected { C_WHITE } else { C_TEXT },
                None,
            );

            // 右侧：按钮（下载 / 删除）→ 状态胶囊
            let has_btn = m.can_download || m.can_delete;
            let btn = rect(
                row.right - 8 - BTN_W,
                row.top + (ROW_H - BTN_H) / 2,
                BTN_W,
                BTN_H,
            );
            let chip_right = if has_btn { btn.left - 8 } else { row.right - 10 };
            let (kind, status_text) = status_of(&m);
            let mut chip_left = chip_right;
            if !status_text.is_empty() {
                let (fg, bg, bd) = match kind {
                    StatusKind::Active | StatusKind::Busy => {
                        (C_ACCENT, (28, 42, 62), (47, 84, 132))
                    }
                    StatusKind::Ready => (C_OK, (30, 48, 42), (55, 108, 79)),
                    StatusKind::Idle => (C_DIM, C_PANEL, C_RAIL),
                    StatusKind::Error => (C_DANGER, (52, 39, 42), (115, 66, 67)),
                };
                let shown = clip(hdc, inner.f_small, &status_text, 150);
                let cw = text_w(hdc, inner.f_small, &shown) + 16;
                let chip = rect(chip_right - cw, row.top + (ROW_H - 20) / 2, cw, 20);
                round_box(hdc, chip, bg, bd, 10);
                text(hdc, inner.f_small, &shown, chip.left + 8, chip.top + 4, fg, None);
                chip_left = chip.left;
            }
            if !specs.is_empty() {
                let sx = name_x + name_w + 8;
                let room = chip_left - 8 - sx;
                if room > 30 {
                    let shown = clip(hdc, inner.f_small, specs, room);
                    text(hdc, inner.f_small, &shown, sx, row.top + 12, C_DIM, None);
                }
            }

            if m.can_download {
                let dl_id = HIT_DL + i as i32;
                let hot = matches!(inner.hover, Some(h) if h == dl_id);
                let pressed = matches!(inner.pressed, Some(h) if h == dl_id);
                if hot || pressed {
                    round_box(hdc, btn, C_ACCENT_DEEP, C_ACCENT, ROUND);
                    text(hdc, inner.f_small, "下载", 0, btn.top + 6, C_WHITE, Some(btn.right - 14));
                } else {
                    // 淡蓝底 + 强调色描边：和灰色的「删除」区分开，又不像实心蓝那么重
                    round_box(hdc, btn, (28, 42, 62), (47, 84, 132), ROUND);
                    text(hdc, inner.f_small, "下载", 0, btn.top + 6, C_ACCENT, Some(btn.right - 14));
                }
                inner.hits.push((dl_id, btn));
            } else if m.can_delete {
                // 删除是两段式：第二下才真删，按钮在这 4 秒里变成暖色的「确认删除」
                let del_id = HIT_DEL + i as i32;
                let hot = matches!(inner.hover, Some(h) if h == del_id);
                let label = if m.confirm_delete { "确认删除" } else { "删除" };
                let (bg, bd, fg) = if m.confirm_delete {
                    ((53, 48, 41), (124, 100, 63), C_WARN)
                } else if hot {
                    (C_SURFACE_HI, C_BORDER, C_TEXT)
                } else {
                    (C_PANEL, C_RAIL, C_DIM)
                };
                round_box(hdc, btn, bg, bd, ROUND);
                text(hdc, inner.f_small, label, 0, btn.top + 6, fg, Some(btn.right - 12));
                inner.hits.push((del_id, btn));
            }

            // 下载中：行底一条 2px 进度条，比只看百分比更直观
            if let Some(pct) = percent_of(&m.status) {
                let track = rect(row.left + 14, row.bottom - 5, r - l - 28, 2);
                round_fill(hdc, track, C_RAIL, 2);
                let w = (track.right - track.left) * pct / 100;
                if w > 0 {
                    round_fill(hdc, rect(track.left, track.top, w.max(2), 2), C_ACCENT, 2);
                }
            }
            y += ROW_H;
        }
    }

    // 底部：分隔线 + 当前选择（亮一档）+ 操作说明（最弱）
    y += 8;
    fill(hdc, rect(l, y, r - l, 1), C_RAIL);
    y += 8;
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
        if inner.view.hint.is_empty() {
            C_MUTED
        } else {
            C_DIM
        },
        None,
    );
    y += 16;
    text(
        hdc,
        inner.f_small,
        &clip(
            hdc,
            inner.f_small,
            "点名字切换，下次转录/翻译生效；标 GPU 的显存放不下会自动退 CPU",
            r - l,
        ),
        l,
        y,
        C_MUTED,
        None,
    );
}

/// 把「名字 · 2.3 GB · GGUF · GPU」拆成名字和规格两段
fn split_label(label: &str) -> (&str, &str) {
    let t = label.trim_start();
    match t.split_once(" · ") {
        Some((name, rest)) => (name, rest),
        None => (t, ""),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum StatusKind {
    /// 当前在用
    Active,
    /// 已下载可用
    Ready,
    /// 还没下
    Idle,
    /// 下载中 / 探测通路
    Busy,
    /// 失败 / 不可用
    Error,
}

/// 状态字 → (类别, 要显示的字)。
/// 选中的识别/翻译模型后端仍报「已就绪」，这里统一说成「使用中」；
/// 下载中的「· 魔搭」不塞进胶囊，免得胶囊太长把规格挤没。
fn status_of(m: &Row) -> (StatusKind, String) {
    let raw = m.status.as_str();
    if raw.is_empty() {
        return (StatusKind::Idle, String::new());
    }
    if m.selected && (raw == "已就绪" || raw == "使用中") {
        return (StatusKind::Active, "使用中".to_string());
    }
    if raw == "已就绪" {
        (StatusKind::Ready, raw.to_string())
    } else if raw.starts_with("下载中") || raw.starts_with("探测") {
        let short = raw.split(" · ").next().unwrap_or(raw);
        (StatusKind::Busy, short.to_string())
    } else if raw.starts_with("失败") || raw == "不可用" {
        (StatusKind::Error, raw.to_string())
    } else {
        (StatusKind::Idle, raw.to_string())
    }
}

/// 从「下载中 42%」里取百分比，取不到就不画进度条
fn percent_of(status: &str) -> Option<i32> {
    let rest = status.strip_prefix("下载中 ")?;
    let num = rest.split('%').next()?.trim();
    num.parse::<i32>().ok().map(|v| v.clamp(0, 100))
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

unsafe fn make_font(height: i32, weight: i32) -> HFONT {
    let face: Vec<u16> = "Microsoft YaHei UI"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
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
                f_title: make_font(-18, 700),
                f_group: make_font(-12, 700),
                f_main: make_font(-15, 400),
                f_small: make_font(-11, 400),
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
