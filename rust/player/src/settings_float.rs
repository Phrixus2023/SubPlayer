//! 顶栏「设置」按钮点开的菜单（原生 GDI 浮窗）。
//!
//! 为什么不用 egui 画：mpv 的画面是主窗口的子 HWND，子窗口永远压在父窗口的
//! 绘制内容之上。菜单只要落进画面区域，就会被 mpv 整块盖掉（老版本只能靠
//! 「菜单打开时把画面收窄」绕开，视觉上画面会跳一下）。
//!
//! 所以菜单是一个 **owner 浮窗**：对主窗口是独立顶层窗口，天然压在 mpv 子窗口
//! 之上。位置由主线程给（顶栏设置按钮下方、右对齐窗口），窗口一移动就立刻重摆，
//! 不会出现「菜单留在原地、和窗口脱开」。
//!
//! 交互（hover / 点击 / 滑杆拖动）都在这个浮窗自己的 WndProc 里处理，
//! 结果通过 `Cmd` 队列回主线程（和 `caption_edit` 的做法一致）。
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null;
use std::ptr::null_mut;
use std::rc::Rc;
use crate::win_util::{RECT, contains, rect, wide, wide_cstr};
use crate::win32::*;
/// 内部圆角取主框架那一档的一半：Win11 给窗口的半径 8、内部一律 4。GDI 的 `RoundRect` /
/// `CreateRoundRectRgn` 收的是椭圆宽高，所以这里是 4 * 2。
const ROUND: i32 = 8;
/// GDI 的 NULL_BRUSH：`Ellipse` 用它就只描边不填
const NULL_BRUSH: i32 = 5;
// ---- 窗口消息 / 样式 ----
const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const LWA_ALPHA: u32 = 0x0000_0002;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_TIMER: u32 = 0x0113;
const WM_SETCURSOR: u32 = 0x0020;
const HTCLIENT: i32 = 1;
const MA_NOACTIVATE: LRESULT = 3;
const TME_LEAVE: u32 = 0x0000_0002;
const SW_SHOWNA: i32 = 8;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SRCCOPY: u32 = 0x00CC_0020;
const TRANSPARENT: i32 = 1;
const DEFAULT_CHARSET: u32 = 1;
const IDC_ARROW: usize = 32512;
const IDC_HAND: usize = 32649;
// ---- 配色（与 theme.rs 对齐）----
const C_PANEL: (u8, u8, u8) = (23, 26, 31);
const C_SURFACE: (u8, u8, u8) = (33, 38, 48);
const C_TEXT: (u8, u8, u8) = (230, 233, 239);
const C_TEXT_DIM: (u8, u8, u8) = (152, 160, 174);
const C_FAINT: (u8, u8, u8) = (110, 118, 130);
const C_ACCENT: (u8, u8, u8) = (76, 154, 255);
const C_ACCENT_DEEP: (u8, u8, u8) = (40, 92, 160);
const C_RAIL: (u8, u8, u8) = (38, 43, 52);
const C_WHITE: (u8, u8, u8) = (255, 255, 255);
// ---- 布局（逻辑像素，100% DPI 下等于物理像素）----
const PAD: i32 = 10;
const ROW_H: i32 = 30;
/// 主菜单最小宽度（中文够用）；实际宽度按当前语言的文案量出来
const W_MENU: i32 = 140;
/// 字幕二级菜单最小宽度
const W_SUB_MENU: i32 = 190;
/// 字幕样式页：四个滑杆 + 数值框，宽度动不得
const W_SUB: i32 = 430;
/// 关于页：品牌头 + 三个分组 + 页脚
const W_ABOUT: i32 = 330;
/// 展开二级菜单时两块面板之间的缝
const GAP: i32 = 6;
// 菜单宽度缓存：(语言 code, 主菜单宽, 二级面板宽)。切语言才重算。
thread_local! {
    static W_CACHE: std::cell::RefCell<(String, i32, i32, i32)> =
        const { std::cell::RefCell::new((String::new(), 0, 0, 0)) };
}

/// 用临时 DC 量一段文字宽。菜单宽度要靠它自适应——英文文案比中文长一截，
/// 写死 140/190 就会让文字顶出底色（按钮底只剩半截）。
fn text_px(s: &str, height: i32) -> i32 {
    unsafe {
        let hdc = GetDC(null_mut());
        if hdc.is_null() {
            return 0;
        }
        let font = make_font_face(height, "Microsoft YaHei UI");
        let w = text_w(hdc, font, s);
        DeleteObject(font as *mut c_void);
        ReleaseDC(null_mut(), hdc);
        w.max(0)
    }
}

/// 主菜单 / 字幕面板的宽度：按当前语言最长的那行文案定，中文窄、英文自动放宽。
fn widths() -> (i32, i32, i32) {
    W_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let lang = crate::i18n::current();
        if c.0.as_str() == lang && c.1 > 0 {
            return (c.1, c.2, c.3);
        }
        let mut menu = text_px("SubPlayer", -14);
        for &(k, _) in MENU_ROWS.iter() {
            menu = menu.max(text_px(crate::i18n::tr(k), -14));
        }
        let menu_w = (menu + PAD * 2 + 16).max(W_MENU);
        let mut sub = 0;
        for k in [
            "关闭字幕编辑模式",
            "列表编辑字幕",
            "时间轴编辑字幕",
            "字幕样式",
            "字幕显示",
        ] {
            sub = sub.max(text_px(crate::i18n::tr(k), -14));
        }
        // 右侧「当前」/箭头列占 64，再留两侧内边距
        let sub_w = (sub + 64 + PAD * 2 + 16).max(W_SUB_MENU);
        // 语言清单更短：只按语言名量，别跟着字幕页一起被撑宽
        let mut lang = text_px(crate::i18n::tr("跟随系统"), -14);
        for i in 0..crate::i18n::LANGS.len() {
            lang = lang.max(text_px(crate::i18n::display_name(i), -14));
        }
        // 右侧打勾的位置 20 + 两侧内边距
        let lang_w = (lang + 20 + PAD * 2 + 16).max(W_SUB_MENU);
        c.0 = lang.to_string();
        c.1 = menu_w;
        c.2 = sub_w;
        c.3 = lang_w;
        (menu_w, sub_w, lang_w)
    })
}
fn menu_w() -> i32 {
    widths().0
}
fn sub_menu_w() -> i32 {
    widths().1
}
/// 语言清单面板的宽度：语言名比字幕页短，单独量
fn lang_panel_w() -> i32 {
    widths().2
}
/// 主菜单本身有多宽（并排页里「钉住」的那一列）
pub fn menu_base_width() -> i32 {
    menu_w()
}
/// 并排页里二级面板要多占的宽度（含中间的缝）
pub fn sub_extra() -> i32 {
    sub_menu_w() + GAP
}
/// 语言清单页多占的宽度（面板比字幕页窄，单独算，否则主菜单会跟着错位）
pub fn lang_extra() -> i32 {
    lang_panel_w() + GAP
}
// ---- 命中 id ----
const HIT_MENU_BASE: i32 = 110;
// 110..119 菜单项
const HIT_BACK: i32 = 200;
const HIT_SLIDER_BASE: i32 = 210;
// 210..213 滑杆
const HIT_RESET: i32 = 220;
const HIT_LOAD_SUB: i32 = 221;
const HIT_SUB_BASE: i32 = 240;
// 240..243 字幕二级菜单（关闭 / 方案1 / 方案2 / 样式）
const HIT_SUB_DISPLAY_BASE: i32 = 244;
// 244..246 显示：双语 / 原文 / 译文
const HIT_SUB_VISIBLE: i32 = 247;
// 字幕显示总开关
const HIT_LANG_BASE: i32 = 250;
/// 关于页里的「网络中转」开关行（实验项）
const HIT_RELAY: i32 = 260;
/// 关于页头部版本号胶囊（点了复制版本号）
const HIT_ABOUT_VERSION: i32 = 261;
/// 关于页底部「打开帮助文档」
const HIT_ABOUT_HELP: i32 = 262;
/// 关于页可复制行（270..279，按绘制顺序编号）
const HIT_ABOUT_COPY_BASE: i32 = 270;
// 250..260 语言清单（0 = 跟随系统，1.. 各语言）
/// 菜单页的行：文字 + 命令编号。
//
//
// 「窗口置顶」已挪到顶栏右上角的图钉按钮（`ui::window_button` + Pin），
// 「列表」在右侧边缘有两枚拉手（`ui::drawer_handle`），都不占菜单位置；
/// 「直播地址…」也去掉，直播列表自己带「＋添加直播」。
const MENU_ROWS: [(&str, i32); 5] = [
    ("字幕", 1),
    ("界面语言", 2),
    ("模型", 3),
    ("帮助", 4),
    ("关于", 5),
];
/// 交给主线程的动作
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Page(u8),    EditMode(u8),
    /// 画面字幕显示 / 隐藏（总开关）
    SubVisible(bool),
    /// 画面字幕只显示一种语言：0 双语 / 1 原文 / 2 译文
    SubDisplay(u8),    Style([f64; 4]),    ResetStyle,    LoadSub,
    /// 打开独立的模型设置窗口（`model_win.rs`），本菜单随即收起
    Models,
    /// 「网络中转」开关：本机是否替网络当中转（改偏好 + 重启宿主）
    ToggleRelay,
    /// 界面语言：切到某个 code（`auto` = 跟随系统）
    SetLang(String),
    /// 打开本地帮助文档（HTML，用系统浏览器）
    OpenHelp,
    /// 复制一段文字到系统剪贴板（关于页的版本号 / 邮箱 / QQ 群）
    Copy(String),
}
/// 关于页的一行：分组（0 应用 / 1 技术栈 / 2 服务）+ 标签 + 值 + 是否可点复制
#[derive(Clone, PartialEq, Debug)]
pub struct AboutRow {
    pub group: u8,
    pub label: String,
    pub value: String,
    pub copy: bool,
}
/// 主线程每帧推过来的「菜单该显示什么」。只比较数据，不在浮窗里碰业务状态。
#[derive(Clone, PartialEq)]
pub struct View {
    pub open: bool,
    /// 0 主菜单 / 1 字幕样式 / 2 字幕二级菜单
    /// （模型页已拆成独立窗口 `model_win.rs`）
    pub page: u8,
    pub has_table: bool,
    /// 0 字幕表 / 1 时间线 / 2 关
    pub edit_mode: u8,
    /// 画面字幕显示：0 双语 / 1 原文 / 2 译文
    pub sub_display: u8,
    /// 画面字幕总开关：关掉时一句都不出，下面「双语 / 原文 / 译文」变灰不可选
    pub sub_visible: bool,
    /// 主行字号 / 副行字号 / 描边 / 贴底
    pub style: [f64; 4],
    /// 窗口在当前最前
    pub always_on_top: bool,
    /// 当前生效的界面语言 code：放在 View 里是为了切语言后浮窗能重画一次
    /// （浮窗只在 View 变化时 invalidate，不带这个字段文字会停在旧语言上）
    pub ui_lang: String,
    /// 偏好里选的是 `auto` 还是具体 code（「跟随系统」要不要点亮）
    pub lang_pref: String,
    /// 并排页（字幕 / 语言）二级面板放哪边：0 = 左侧，1 = 右侧。
    /// 默认右侧，右侧装不下才翻到左边（主线程按窗口边界算）。
    pub sub_side: u8,
    /// 本机是不是在替网络当中转（菜单右列要如实显示）
    pub relay_on: bool,
    /// 中转状态一句话：空 = 没开，否则「中转 · N」/「仅局域网」
    pub relay_status: String,
    /// 关于页的信息行（分组 + 标签 + 值 + 是否可复制）
    pub about: Vec<AboutRow>,
    /// 版本号（`CARGO_PKG_VERSION`），关于页头部胶囊用
    pub version: String,
}
impl Default
for View {
    fn default() -> Self {
        Self {
            open: false,            page: 0,            has_table: false,            edit_mode: 2,            sub_display: 0,            sub_visible: true,            style: [36.0, 30.0, 18.0, 30.0],            always_on_top: false,            ui_lang: "zh".into(),            lang_pref: "auto".into(),            sub_side: 1,            relay_on: false,            relay_status: String::new(),            about: Vec::new(),            version: String::new(),
        }
    }
}
/// 关于页头部的预乘好图标的位图（BGRA，已和面板底色合成）
struct LogoBmp {
    w: i32,
    h: i32,
    bgra: Vec<u8>,
}
struct Inner {
    view: View,    hover: Option<i32>,    pressed: Option<i32>,    dragging: Option<usize>,    hits: Vec<(i32, RECT)>,    tracks: [RECT; 4],    cmds: Vec<Cmd>,    origin: (i32, i32),
    /// 本帧可点击复制的命中 id → 要复制的文字（draw 时重建）
    copies: Vec<(i32, String)>,
    /// 鼠标停在「字幕 / 界面语言」上等着展开二级菜单：存的是目标页码
    /// （2 = 字幕，3 = 语言），None 表示没有挂定时器
    hover_arm: Option<u8>,
    /// 当前二级菜单是悬停摊开的（鼠标离开就收回），和点击进入的要区分开
    hover_opened: bool,
    /// 上一次真正 SetWindowPos 用的 (宽, 高)，用来判断「位置尺寸都没变」
    painted_size: (i32, i32),
    /// 上一次设的裁剪矩形（窗口内卡片位置）：翻页时裁剪区要跟着换
    painted_card: (i32, i32, i32, i32),
    tracking_leave: bool,
    /// 目前显示着吗
    shown: bool,
    /// 至少画过一帧吗（hits 表要等第一次 WM_PAINT 才有内容，
    /// 在那之前点上来会「点了没反应」）
    drawn: bool,    f_main: HFONT,    f_small: HFONT,
    /// 关于页的大标题（SubPlayer）与正文值
    f_title: HFONT,    f_body: HFONT,
    /// 关于页品牌图标（预解码缩放一次，绘制时直接贴）
    logo: Option<LogoBmp>,
}
thread_local! {
    static STATE: RefCell<Option<Rc<RefCell<Inner>>>> = RefCell::new(None);
}
fn with_inner(mut f:
impl FnMut(&mut Inner)) {
    STATE.with(|s| {
        if
        let Some(rc) = s.borrow().as_ref() {            f(&mut rc.borrow_mut());
        }
    });
}
fn color((r, g, b): (u8, u8, u8)) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}
fn sub_panel_h() -> i32 {
    // 字幕面板：标题 + 四项 + 开关 + 「显示」标签 + 三个 chip
    PAD + 26 + 8 + 4 * ROW_H + 6 + ROW_H + 6 + 14 + 4 + 26 + PAD
}
fn lang_panel_h() -> i32 {
    // 语言清单：跟随系统 + 各语言
    PAD + 16 + 6 + (crate::i18n::LANGS.len() as i32 + 1) * ROW_H + PAD
}
fn style_page_h(has_table: bool) -> i32 {
    // 字幕样式页：返回 + 标题 / 「样式」标签 / 四个滑杆 / 恢复默认
    if has_table {
        PAD + 26 + 8 + 16 + 4 * 32 + 6 + 28 + PAD
    }
    else {
        PAD + 26 + 8 + 28 + 6 + 16 + PAD
    }
}
/// 关于页布局常量：行高 / 分组标题高 / 网络中转开关行高
const ABOUT_ROW_H: i32 = 26;
const ABOUT_HEAD_H: i32 = 16;
const ABOUT_RELAY_H: i32 = 28;
/// 关于页分组标题（下标 = AboutRow.group）
const ABOUT_GROUPS: [&str; 3] = ["应用", "技术栈", "服务"];
/// 各分组固定行数：应用 5 行（版本/构建时间/作者/电子邮件/QQ群），
/// 技术栈 6 行，服务 1 行（在线播放器；网络中转开关行单独画）
const ABOUT_ROWS_APP: i32 = 5;
const ABOUT_ROWS_STACK: i32 = 6;
fn about_page_h() -> i32 {
    // 关于页：顶栏 + 品牌头 + 三个分组 + 页脚，高度按内容精确算，
    // 不预留空行（窗口尺寸恒定，翻页不抖）
    let mut h = PAD + (24 + 8) + (40 + 8);
    h += ABOUT_HEAD_H + ABOUT_ROWS_APP * ABOUT_ROW_H;
    h += 12 + ABOUT_HEAD_H + ABOUT_ROWS_STACK * ABOUT_ROW_H;
    h += 12 + ABOUT_HEAD_H + ABOUT_ROW_H + ABOUT_RELAY_H;
    h += 8 + 24 + 4 + 14 + PAD;
    h
}

/// 浮窗的布局：窗口尺寸全程固定，页面的卡片只是窗口里的一块矩形。
///
/// 这么做是为了让「展开二级菜单」不再移动/改变窗口：窗口从打开到关闭
/// 尺寸位置都不变，翻页只是换裁剪区和重绘的区域，系统没机会搬窗口，
/// 一级菜单也就不会闪。
#[derive(Clone, Copy)]
pub struct Layout {
    /// 窗口尺寸（恒定）
    pub win: (i32, i32),
    /// 当前页卡片在窗口内的左缘 / 上缘 / 宽 / 高
    pub card: (i32, i32, i32, i32),
    /// 主菜单左缘（相对窗口）——并排页里那一列钉在这
    pub menu_dx: i32,
}

pub fn layout(view: &View) -> Layout {
    // 并排页往左、往右最大要伸出去多少；主菜单左缘钉在这个固定列上，
    // 翻页只让卡片往左或往右长，窗口本身一像素都不动。
    let pad = sub_extra().max(lang_extra());
    let mw = menu_w();
    let mh = menu_h();
    let (card_w, card_h, grow_left) = match view.page {
        2 => {
            let e = sub_menu_w() + GAP;
            (mw + e, sub_panel_h().max(mh), if view.sub_side == 1 { 0 } else { e })
        }
        3 => {
            let e = lang_panel_w() + GAP;
            (mw + e, lang_panel_h().max(mh), if view.sub_side == 1 { 0 } else { e })
        }
        1 => (W_SUB, style_page_h(view.has_table), 0),
        4 => (W_ABOUT, about_page_h(), 0),
        _ => (mw, mh, 0),
    };
    let card_x = pad - grow_left;
    // 窗口尺寸按「所有页里最大的那种」固定算，不跟着当前页变
    let win_w = (pad + mw + pad)
        .max(pad + W_SUB)
        .max(pad + W_ABOUT);
    let win_h = (mh)
        .max(sub_panel_h())
        .max(lang_panel_h())
        .max(style_page_h(true))
        .max(about_page_h());
    Layout {
        win: (win_w, win_h),
        card: (card_x, 0, card_w, card_h),
        menu_dx: pad,
    }
}

/// 按「页 + 二级菜单朝向」算布局（主线程定位用，不需要完整 View）。
pub fn layout_for(page: u8, side: u8) -> Layout {
    let mut v = View::default();
    v.page = page;
    v.sub_side = side;
    layout(&v)
}

/// 菜单卡片尺寸（不含任何边框）。主线程也用它算摆放位置。
pub fn view_size(view: &View) -> (i32, i32) {
    layout(view).win
}
fn menu_h() -> i32 {
    // 标题 + 菜单项
    PAD + 16 + 6 + MENU_ROWS.len() as i32 * ROW_H + PAD
}
/// 主菜单单独占的高度（不含二级面板）。摆浮窗时按它夹紧，
/// 展开二级菜单才不会把一级菜单往上推。
// 目前没有调用点：菜单高度改成按内容算之后这条路暂时没人走，先留着
#[allow(dead_code)]
pub fn menu_height() -> i32 {
    menu_h()
}
fn client_size(hwnd: HWND) -> (i32, i32) {
    unsafe {
        let mut r = RECT::default();
        if GetClientRect(hwnd, &mut r) {
            (r.right - r.left, r.bottom - r.top)
        }
        else {
            (0, 0)
        }
    }
}
// ---- GDI 小工具（每帧建、用完删，菜单很小，开销可忽略）----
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
        let br =
        if filled {
            CreateSolidBrush(color(c))
        }
        else {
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
//
//
// 波斯语这类右到左文字换成 Tahoma 来画：界面字体（微软雅黑）没有阿拉伯字形，
/// 光靠 GDI 的字体链接不稳，缺字就会画成方块。`i18n::tr` 那边已经把句子
/// 转成呈现形 + 视觉顺序，这里只管挑一个带字形的字体。
fn text(    hdc: HDC,    font: HFONT,    s: &str,    x: i32,    y: i32,    c: (u8, u8, u8),    align_right_at: Option<i32>,) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let font = rtl_font(font, s);
    unsafe {
        let old = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, color(c));
        let w = wide(s);
        let mut size = SIZE::default();
        GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32, &mut size);
        let tx =
        match align_right_at {
            Some(right) => right - size.cx,            None => x,
        };
        TextOutW(hdc, tx, y, w.as_ptr(), w.len() as i32);
        SelectObject(hdc, old);
        size.cx
    }
}
fn text_w(hdc: HDC, font: HFONT, s: &str) -> i32 {
    let font = rtl_font(font, s);
    unsafe {
        let old = SelectObject(hdc, font);
        let w = wide(s);
        let mut size = SIZE::default();
        GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32, &mut size);
        SelectObject(hdc, old);
        size.cx
    }
}
/// 按像素宽度截断，超了末尾补省略号，避免译文盖住右侧状态。
fn clip(hdc: HDC, font: HFONT, s: &str, room: i32) -> String {
    if room <= 0 {
        return String::new();
    }
    if text_w(hdc, font, s) <= room {
        return s.to_string();
    }
    if text_w(hdc, font, "…") > room {
        return String::new();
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
/// 串里含阿拉伯系字母（波斯语/阿拉伯语/乌尔都语等）吗
fn has_rtl_letters(s: &str) -> bool {
    s.chars().any(|c| {        matches!(            c as u32,            0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF        )
    })
}
/// 按内容挑字体：要画右到左文字就换成 `make_font` 顺手建好的 Tahoma 孪生
fn rtl_font(font: HFONT, s: &str) -> HFONT {
    if !has_rtl_letters(s) {
        return font;
    }
    ARA_TWIN.with(|t| {        t.borrow()            .iter()            .find(|(k, _)| *k == font as isize)            .map(|(_, v)| *v)            .unwrap_or(font)
    })
}
fn slider_spec(i: usize) -> (f64, f64, f64) {
    match i {
        0 => (20.0, 72.0, 1.0),        1 => (16.0, 72.0, 1.0),        2 => (0.0, 4.0, 0.1),        3 => (0.0, 120.0, 2.0),        _ => (0.0, 1.0, 1.0),
    }
}
fn slider_text(i: usize, v: f64) -> String {
    match i {
        2 => format!("{v:.2}"),        _ => format!("{v:.1}"),
    }
}
fn slider_label(i: usize) -> &'static str {
    match i {
        0 => "主行",        1 => "副行",        2 => "描边",        3 => "贴底",        _ => "",
    }
}
const VALUE_W: i32 = 118;
const VALUE_GAP: i32 = 14;
/// 数值框贴卡片右边；轨道右端只跟数值框左缘走，不再使用固定 300/240。
/// 返回 (轨道左, 轨道右, 数值框左, 数值框宽)。
fn slider_x(l: i32, right: i32) -> (i32, i32, i32, i32) {
    let value_w = VALUE_W.min((right - l).max(0));
    let box_left = right - value_w;
    let track_left = l + 46;
    let track_right = (box_left - VALUE_GAP).max(l);
    (track_left.min(track_right), track_right, box_left, value_w)
}
// ---- 绘制 ----
fn draw(hwnd: HWND, screen: HDC, inner: &mut Inner) {
    let (w, h) = client_size(hwnd);
    if w <= 0 || h <= 0 {
        return;
    }
    inner.drawn = true;
    inner.hits.clear();
    inner.copies.clear();
    inner.tracks = [RECT::default(); 4];
    let lay = layout(&inner.view);
    let card = rect(lay.card.0, lay.card.1, lay.card.2, lay.card.3);
    unsafe {
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp);
        fill(mem, card, C_PANEL);
        match inner.view.page {
            1 => draw_subtitle(mem, inner, card),            2 => draw_subtitle_menu(mem, inner, card),            3 => draw_language(mem, inner, card),            4 => draw_about(mem, inner, card),            _ => draw_menu(mem, inner, card),
        }
        // 画到 BeginPaint 给的 DC 上：它的裁剪区就是这次失效的那一块，
        // 用 GetDC 另开一个 DC 会把整窗贴一遍，行高亮换位时留下残影。
        BitBlt(screen, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
}
fn draw_menu(hdc: HDC, inner: &mut Inner, card: RECT) {
    let inner_l = card.left + PAD;
    let inner_r = card.right - PAD;
    let mut y = card.top + PAD;
    text(hdc, inner.f_small, crate::i18n::tr("设置"), inner_l, y, C_FAINT, None);
    y += 16 + 6;
    for (i, (label, _)) in MENU_ROWS.iter().enumerate() {
        let r = rect(inner_l, y, inner_r - inner_l, ROW_H);
        let id = HIT_MENU_BASE + i as i32;
        // 二级页展开时对应那一行保持高亮，让「一级菜单还在」看得明白
        let expanded_here =
        match inner.view.page {
            2 => *label == "字幕",            3 => *label == "界面语言",            4 => *label == "关于",            _ => false,
        };
        if matches!(inner.hover, Some(h)
        if h == id) || expanded_here {
            round_fill(hdc, r, C_SURFACE, ROUND);
        }
        text(hdc, inner.f_main, crate::i18n::tr(label), inner_l + 8, y + 7, C_TEXT, None);
        // 「字幕」「界面语言」是有二级页的，右边给个箭头
        if *label == "字幕" || *label == "界面语言" {
            text(hdc, inner.f_small, "›", 0, y + 7, C_FAINT, Some(inner_r - 8));
        }
        // 「网络中转」也是开关：右边显示「关 / 中转中 / 中转 · N / 仅局域网」
        // （2026-12-08 已从主菜单挪到关于页——实验项，别占首页位置）
        inner.hits.push((id, r));
        y += ROW_H;
    }
}
/// 字幕的二级菜单：和一级菜单并排，一级菜单不消失。
//
//
// 右边是完整的主菜单（贴着齿轮，位置一点不跳），左边是字幕面板：
/// 关闭 / 列表编辑 / 时间轴编辑 / 字幕样式 + 「字幕显示」开关 + 三个 chip。
/// 切到「字幕样式」滑杆页时才整块替换（那页要 430 宽，并排摆不下）。
fn draw_subtitle_menu(hdc: HDC, inner: &mut Inner, card: RECT) {
    let h = card.bottom - card.top;
    let (menu, sub) = panels(card, inner.view.sub_side, h, sub_menu_w());
    // 一级菜单原样
    draw_menu(hdc, inner, menu);
    // 中缝放在两块的中间
    let sep_x =
    if inner.view.sub_side == 1 {
        menu.right + GAP / 2
    }
    else {
        sub.right + GAP / 2
    };
    fill(hdc, rect(sep_x, card.top + PAD, 1, h - 2 * PAD), C_RAIL);
    draw_sub_panel(hdc, inner, sub);
}
/// 并排页的两块面板：side=1 时主菜单在左、面板在右；side=0 反过来。
fn panels(card: RECT, side: u8, h: i32, sub_w: i32) -> (RECT, RECT) {
    if side == 1 {
        (            rect(card.left, card.top, menu_w(), h),            rect(card.left + menu_w() + GAP, card.top, sub_w, h),        )
    }
    else {
        (            rect(card.right - menu_w(), card.top, menu_w(), h),            rect(card.left, card.top, sub_w, h),        )
    }
}
fn draw_sub_panel(hdc: HDC, inner: &mut Inner, card: RECT) {
    let l = card.left + PAD;
    let inner_r = card.right - PAD;
    let mut y = card.top + PAD;
    text(hdc, inner.f_main, crate::i18n::tr("字幕"), l, y + 2, C_TEXT, None);
    y += 26 + 8;
    let rows = [        ("关闭字幕编辑模式", Some(2u8)),        ("列表编辑字幕", Some(0u8)),        ("时间轴编辑字幕", Some(1u8)),        ("字幕样式", None),    ];
    for (i, (label, mode)) in rows.iter().enumerate() {
        let r = rect(l, y, inner_r - l, ROW_H);
        let id = HIT_SUB_BASE + i as i32;
        if matches!(inner.hover, Some(h) if h == id) {
            round_fill(hdc, r, C_SURFACE, ROUND);
        }
        // 右侧状态/箭头固定占一列，长译文只在自己的列内省略。
        const STATUS_W: i32 = 64;
        let label_x = l + 8;
        let label_room = inner_r - 8 - STATUS_W - 8 - label_x;
        let shown = clip(
            hdc,
            inner.f_main,
            crate::i18n::tr(*label),
            label_room,
        );
        // 没表时这三项点了也进不去（主程序会把它降级成「关闭」），先画灰，
        // 别让用户以为按钮坏了。
        let ink = if inner.view.has_table { C_TEXT } else { C_FAINT };
        text(hdc, inner.f_main, &shown, label_x, y + 7, ink, None);
        match mode {
            Some(m) if inner.view.edit_mode == *m => {
                text(
                    hdc,
                    inner.f_small,
                    crate::i18n::tr("当前"),
                    0,
                    y + 9,
                    C_ACCENT,
                    Some(inner_r - 8),
                );
            }
            Some(_) => {}
            None => {
                text(hdc, inner.f_small, "→", 0, y + 7, C_FAINT, Some(inner_r - 8));
            }
        }
        inner.hits.push((id, r));
        y += ROW_H;
    }
    // 字幕显示：总开关。关掉时画面上一句都不出——字幕表、编辑、导出照旧。
    // 开关在下面三个 chip 之上，关着的时候那三个选项直接灰掉、点了没反应。
    y += 6;
    let sw_row = rect(l, y, inner_r - l, ROW_H);
    if matches!(inner.hover, Some(h)
    if h == HIT_SUB_VISIBLE) {
        round_fill(hdc, sw_row, C_SURFACE, ROUND);
    }
    text(hdc, inner.f_main, crate::i18n::tr("字幕显示"), l + 8, y + 7, C_TEXT, None);
    {
        let on = inner.view.sub_visible;
        // 40×20 的小胶囊，开＝强调色底 + 右侧白点，关＝暗轨 + 左侧灰点
        let track = rect(inner_r - 8 - 40, y + 5, 40, 20);
        round_fill(hdc, track,
        if on { C_ACCENT
        }
        else { C_RAIL
        }, ROUND);
        let knob_x =
        if on {
            track.right - 10
        }
        else {
            track.left + 10
        };
        circle(hdc, knob_x, track.top + 10, 7,
        if on { C_WHITE
        }
        else { C_FAINT
        }, true);
    }
    inner.hits.push((HIT_SUB_VISIBLE, sw_row));
    y += ROW_H + 6;
    // 显示：双语 / 原文 / 译文
    //
    // 只管「画面里看到什么」，不会改字幕表里的内容——表里永远原文+译文两列。
    // 本地外挂字幕文件是死的，这组按钮对它们无效（main 会提示一句）。
    // 总开关关着时整组灰掉，也不挂命中区——「只显示原文」这种话在没字幕时没意义。
    text(hdc, inner.f_small, crate::i18n::tr("显示"), l + 8, y, C_FAINT, None);
    y += 14 + 4;
    let gap = 6;
    let cw = (inner_r - l - gap * 2) / 3;
    let visible = inner.view.sub_visible;
    for (i, label) in ["双语", "原文", "译文"].iter().enumerate() {
        let label = crate::i18n::tr(*label);
        let r = rect(l + i as i32 * (cw + gap), y, cw, 26);
        let id = HIT_SUB_DISPLAY_BASE + i as i32;
        if !visible {
            round_fill(hdc, r, C_RAIL, ROUND);
            text(hdc, inner.f_small, label, r.left + 10, r.top + 7, C_FAINT, None);
            continue;
        }
        let on = inner.view.sub_display == i as u8;
        if on {
            round_fill(hdc, r, C_ACCENT_DEEP, ROUND);
        }
        else
        if matches!(inner.hover, Some(h)
        if h == id) {
            round_fill(hdc, r, C_SURFACE, ROUND);
        }
        let ink =
        if on {
            C_WHITE
        }
        else {
            C_FAINT
        };
        text(hdc, inner.f_small, label, r.left + 10, r.top + 7, ink, None);
        inner.hits.push((id, r));
    }
}
/// 界面语言：左边语言清单，右边主菜单（同样保留一级菜单）。
fn draw_language(hdc: HDC, inner: &mut Inner, card: RECT) {
    let h = card.bottom - card.top;
    let (menu, panel) = panels(card, inner.view.sub_side, h, lang_panel_w());
    draw_menu(hdc, inner, menu);
    let sep_x =
    if inner.view.sub_side == 1 {
        menu.right + GAP / 2
    }
    else {
        panel.right + GAP / 2
    };
    fill(hdc, rect(sep_x, card.top + PAD, 1, h - 2 * PAD), C_RAIL);
    let l = panel.left + PAD;
    let inner_r = panel.right - PAD;
    let mut y = card.top + PAD;
    text(hdc, inner.f_small, crate::i18n::tr("界面语言"), l, y, C_FAINT, None);
    y += 16 + 6;
    let pref = inner.view.lang_pref.clone();
    for i in 0..=crate::i18n::LANGS.len() {
        let r = rect(l, y, inner_r - l, ROW_H);
        let id = HIT_LANG_BASE + i as i32;
        let on =
        if i == 0 {
            pref == "auto"
        }
        else {
            pref != "auto" && pref == crate::i18n::LANGS[i - 1].0
        };
        if on {
            round_fill(hdc, r, C_ACCENT_DEEP, ROUND);
        }
        else
        if matches!(inner.hover, Some(h)
        if h == id) {
            round_fill(hdc, r, C_SURFACE, ROUND);
        }
        let label =
        if i == 0 {
            crate::i18n::tr("跟随系统")
        }
        else {
            crate::i18n::display_name(i - 1)
        };
        text(hdc, inner.f_main, label, l + 8, y + 7,
        if on { C_WHITE
        }
        else { C_TEXT
        }, None);
        if on {
            text(hdc, inner.f_small, "✓", 0, y + 8, C_WHITE, Some(inner_r - 8));
        }
        inner.hits.push((id, r));
        y += ROW_H;
    }
}
fn draw_about(hdc: HDC, inner: &mut Inner, card: RECT) {
    let l = card.left + PAD;
    let r = card.right - PAD;
    let mut y = card.top + PAD;

    // 顶栏：返回 + 页标题
    back_button(hdc, inner, l, y);
    text(
        hdc,
        inner.f_main,
        crate::i18n::tr("关于 SubPlayer"),
        l + 34,
        y + 2,
        C_TEXT,
        None,
    );
    y += 24 + 8;

    // 品牌头：图标 + 名称 + 版本胶囊 + 定位语
    let logo_size = 40;
    draw_logo(hdc, inner, l, y, logo_size);
    let bx = l + logo_size + 12;
    let name_w = text(hdc, inner.f_title, "SubPlayer", bx, y + 1, C_TEXT, None);
    let version = inner.view.version.clone();
    if !version.is_empty() {
        let vt = format!("v{version}");
        let pill = rect(bx + name_w + 8, y + 3, text_w(hdc, inner.f_small, &vt) + 14, 18);
        let hot = matches!(inner.hover, Some(h) if h == HIT_ABOUT_VERSION);
        round_fill(hdc, pill, if hot { C_ACCENT } else { C_ACCENT_DEEP }, ROUND);
        text(hdc, inner.f_small, &vt, pill.left + 7, pill.top + 3, C_WHITE, None);
        inner.hits.push((HIT_ABOUT_VERSION, pill));
        inner.copies.push((HIT_ABOUT_VERSION, version.clone()));
    }
    let tag = clip(
        hdc,
        inner.f_small,
        crate::i18n::tr("本地字幕播放器 · 转录 · 翻译"),
        (r - 8 - bx).max(0),
    );
    text(hdc, inner.f_small, &tag, bx, y + 26, C_FAINT, None);
    y += logo_size + 8;

    let rows = inner.view.about.clone();
    let inner_w = r - l;
    // 标签列宽按当前语言最长的标签现量（封顶 42%，长译文别把值挤没）
    let mut label_w = text_w(hdc, inner.f_small, crate::i18n::tr("网络中转"));
    for row in &rows {
        label_w = label_w.max(text_w(hdc, inner.f_small, &row.label));
    }
    let label_w = label_w.min(inner_w * 42 / 100);
    let tx = l + 8;
    let value_x = tx + label_w + 10;
    let value_room = (r - 8 - value_x).max(0);

    let mut copy_idx = 0i32;
    for (g, title) in ABOUT_GROUPS.iter().enumerate() {
        if g > 0 {
            y += 4;
            fill(hdc, rect(l, y, inner_w, 1), C_RAIL);
            y += 1 + 7;
        }
        text(
            hdc,
            inner.f_small,
            crate::i18n::tr(title),
            tx,
            y + 1,
            C_TEXT_DIM,
            None,
        );
        y += ABOUT_HEAD_H;
        for row in rows.iter().filter(|r| r.group as usize == g) {
            draw_about_row(hdc, inner, l, r, row, y, tx, value_x, value_room, &mut copy_idx);
            y += ABOUT_ROW_H;
        }
        if g == 2 {
            // 「网络中转」开关（实验项，2026-12-08 从主菜单挪进来）：
            // 现在没有公网落点，只在本网段有实际作用，所以别占一级菜单的位置。
            draw_relay_row(hdc, inner, l, r, y);
            y += ABOUT_RELAY_H;
        }
    }

    // 页脚：帮助入口 + 版权小字
    y += 8;
    let help_label = crate::i18n::tr("打开帮助文档");
    let help = rect(l, y, inner_w, 24);
    let hot = matches!(inner.hover, Some(h) if h == HIT_ABOUT_HELP);
    round_fill(hdc, help, if hot { C_SURFACE } else { C_RAIL }, ROUND);
    text(
        hdc,
        inner.f_small,
        help_label,
        help.left + 10,
        help.top + 6,
        if hot { C_WHITE } else { C_TEXT },
        None,
    );
    text(hdc, inner.f_small, "↗", 0, help.top + 5, C_FAINT, Some(help.right - 10));
    inner.hits.push((HIT_ABOUT_HELP, help));
    y += 24 + 4;
    let copy = "© 2026 Phrixus · SubPlayer";
    let cw = text_w(hdc, inner.f_small, copy);
    text(hdc, inner.f_small, copy, l + ((inner_w - cw) / 2).max(0), y, C_FAINT, None);
    let _ = y;
}

/// 关于页一行：标签（次要色）+ 值（正文色，超长省略）；可复制行整行 hover
/// 高亮、值变强调色，点击由 `emit` 转成 `Cmd::Copy`。
#[allow(clippy::too_many_arguments)]
fn draw_about_row(
    hdc: HDC,
    inner: &mut Inner,
    l: i32,
    r: i32,
    row: &AboutRow,
    y: i32,
    tx: i32,
    value_x: i32,
    value_room: i32,
    copy_idx: &mut i32,
) {
    let row_rect = rect(l, y, r - l, ABOUT_ROW_H);
    let id = HIT_ABOUT_COPY_BASE + *copy_idx;
    let hot = row.copy && matches!(inner.hover, Some(h) if h == id);
    if row.copy {
        *copy_idx += 1;
    }
    if hot {
        round_fill(hdc, row_rect, C_SURFACE, ROUND);
    }
    text(hdc, inner.f_small, &row.label, tx, y + 7, C_TEXT_DIM, None);
    let shown = clip(hdc, inner.f_body, &row.value, value_room);
    text(
        hdc,
        inner.f_body,
        &shown,
        value_x,
        y + 6,
        if hot { C_ACCENT } else { C_TEXT },
        None,
    );
    if row.copy {
        inner.hits.push((id, row_rect));
        inner.copies.push((id, row.value.clone()));
    }
}

/// 关于页「网络中转」行：标签 + 实验小标 + 状态文字 + 胶囊开关。
fn draw_relay_row(hdc: HDC, inner: &mut Inner, l: i32, r: i32, y: i32) {
    let row = rect(l, y, r - l, ABOUT_RELAY_H);
    let hot = matches!(inner.hover, Some(h) if h == HIT_RELAY);
    if hot {
        round_fill(hdc, row, C_SURFACE, ROUND);
    }
    let tx = l + 8;
    let label = crate::i18n::tr("网络中转");
    text(hdc, inner.f_small, label, tx, y + 8, C_TEXT_DIM, None);
    // 「实验」小标签紧跟在标签后面
    let exp = crate::i18n::tr("实验");
    let lw = text_w(hdc, inner.f_small, label);
    let eb = rect(tx + lw + 8, y + 7, text_w(hdc, inner.f_small, exp) + 10, 16);
    round_fill(hdc, eb, C_RAIL, ROUND);
    text(hdc, inner.f_small, exp, eb.left + 5, eb.top + 2, C_FAINT, None);
    let on = inner.view.relay_on;
    let status = if !on {
        crate::i18n::tr("关").to_string()
    } else if inner.view.relay_status.is_empty() {
        crate::i18n::tr("中转中").to_string()
    } else {
        crate::i18n::tr_string(&inner.view.relay_status)
    };
    let sw = rect(r - 8 - 36, y + (ABOUT_RELAY_H - 18) / 2, 36, 18);
    let room = (sw.left - 8) - (eb.right + 6);
    let shown = clip(hdc, inner.f_small, &status, room);
    text(
        hdc,
        inner.f_small,
        &shown,
        0,
        y + 8,
        if on { C_ACCENT } else { C_FAINT },
        Some(sw.left - 8),
    );
    // 36×18 小胶囊：开＝强调色底 + 右侧白点，关＝暗轨 + 左侧灰点
    round_fill(hdc, sw, if on { C_ACCENT } else { C_RAIL }, ROUND);
    let knob_x = if on { sw.right - 9 } else { sw.left + 9 };
    circle(hdc, knob_x, sw.top + 9, 6, if on { C_WHITE } else { C_FAINT }, true);
    inner.hits.push((HIT_RELAY, row));
}

/// 把预解码好的品牌图标贴到 (x, y)，尺寸 size×size。
fn draw_logo(hdc: HDC, inner: &Inner, x: i32, y: i32, size: i32) {
    let Some(logo) = inner.logo.as_ref() else {
        return;
    };
    let bmi = BITMAPINFOHEADER {
        bi_size: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        bi_width: logo.w,
        bi_height: -logo.h, // 负数 = 自上而下，省得倒着贴
        bi_planes: 1,
        bi_bit_count: 32,
        bi_compression: 0, // BI_RGB
        bi_size_image: 0,
        bi_x_pels_per_meter: 0,
        bi_y_pels_per_meter: 0,
        bi_clr_used: 0,
        bi_clr_important: 0,
    };
    unsafe {
        StretchDIBits(
            hdc,
            x,
            y,
            size,
            size,
            0,
            0,
            logo.w,
            logo.h,
            logo.bgra.as_ptr() as *const c_void,
            &bmi,
            0, // DIB_RGB_COLORS
            SRCCOPY,
        );
    }
}

/// 启动时解一次内置图标，盒式缩到 size×size，并和面板底色做 alpha 合成
/// （GDI 的 StretchDIBits 不做透明混合，透明角落不合成会是一块黑/脏边）。
fn build_logo(size: usize) -> Option<LogoBmp> {
    let (sw, sh, rgba) = crate::logo::decode_rgba(crate::logo::ICON)?;
    if sw == 0 || sh == 0 || size == 0 {
        return None;
    }
    let (br, bg, bb) = (C_PANEL.0 as f32, C_PANEL.1 as f32, C_PANEL.2 as f32);
    let mut bgra = vec![0u8; size * size * 4];
    for dy in 0..size {
        let sy0 = dy * sh / size;
        let sy1 = ((dy + 1) * sh / size).max(sy0 + 1).min(sh);
        for dx in 0..size {
            let sx0 = dx * sw / size;
            let sx1 = ((dx + 1) * sw / size).max(sx0 + 1).min(sw);
            let (mut sr, mut sg, mut sb, mut sa, mut n) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let i = (sy * sw + sx) * 4;
                    let a = rgba[i + 3] as f32 / 255.0;
                    sr += rgba[i] as f32 * a;
                    sg += rgba[i + 1] as f32 * a;
                    sb += rgba[i + 2] as f32 * a;
                    sa += a;
                    n += 1.0;
                }
            }
            if n <= 0.0 {
                continue;
            }
            let a = sa / n;
            let out_r = sr / n + br * (1.0 - a);
            let out_g = sg / n + bg * (1.0 - a);
            let out_b = sb / n + bb * (1.0 - a);
            let o = (dy * size + dx) * 4;
            bgra[o] = out_b.round().clamp(0.0, 255.0) as u8;
            bgra[o + 1] = out_g.round().clamp(0.0, 255.0) as u8;
            bgra[o + 2] = out_r.round().clamp(0.0, 255.0) as u8;
            bgra[o + 3] = 255;
        }
    }
    Some(LogoBmp {
        w: size as i32,
        h: size as i32,
        bgra,
    })
}
fn back_button(hdc: HDC, inner: &mut Inner, l: i32, y: i32) {
    let back = rect(l, y, 26, 22);
    if matches!(inner.hover, Some(h)
    if h == HIT_BACK) {
        round_fill(hdc, back, C_SURFACE, ROUND);
    }
    let cx = back.left + 13;
    let cy = back.top + 11;
    for k in 0..6 {
        fill(hdc, rect(cx - 4 + k, cy - k, 2, 2), C_TEXT);
        fill(hdc, rect(cx - 4 + k, cy + k - 1, 2, 2), C_TEXT);
    }
    fill(hdc, rect(cx - 5, cy - 1, 9, 2), C_TEXT);
    inner.hits.push((HIT_BACK, back));
}
fn draw_subtitle(hdc: HDC, inner: &mut Inner, card: RECT) {
    let l = card.left + PAD;
    let right = card.right - PAD;
    let mut y = card.top + PAD;
    // 返回 + 标题
    back_button(hdc, inner, l, y);
    text(hdc, inner.f_main, crate::i18n::tr("字幕样式"), l + 34, y + 2, C_TEXT, None);
    y += 26 + 8;
    if inner.view.has_table {
        text(hdc, inner.f_small, crate::i18n::tr("样式"), l, y, C_FAINT, None);
        y += 16;
        for i in 0..4 {
            let v = inner.view.style[i];
            let (min, max, _step) = slider_spec(i);
            text(hdc, inner.f_main, crate::i18n::tr(slider_label(i)), l, y + 6, C_TEXT, None);
            let (track_l, track_r, box_l, box_w) = slider_x(l, right);
            let track = rect(track_l, y + 13, track_r - track_l, 4);
            fill(hdc, track, C_RAIL);
            let frac = ((v - min) / (max - min)).clamp(0.0, 1.0) as f32;
            let knob_x = track.left + ((track.right - track.left) as f32 * frac) as i32;
            fill(                hdc,                rect(track.left, track.top, knob_x - track.left, 4),                C_ACCENT,            );
            circle(hdc, knob_x, track.top + 2, 6, C_TEXT, true);
            inner.tracks[i] = track;
            let boxed = rect(box_l, y + 1, box_w, 26);
            round_fill(hdc, boxed, C_SURFACE, ROUND);
            text(                hdc,                inner.f_main,                &slider_text(i, v),                boxed.left + 8,                boxed.top + 5,                C_TEXT,                None,            );
            inner.hits.push((HIT_SLIDER_BASE + i as i32, boxed));
            y += 32;
        }
        y += 6;
        let rb = rect(l, y, 88, 26);
        if matches!(inner.hover, Some(h)
        if h == HIT_RESET) {
            round_fill(hdc, rb, C_SURFACE, ROUND);
        }
        else {
            round_fill(hdc, rb, C_RAIL, ROUND);
        }
        text(hdc, inner.f_main, crate::i18n::tr("恢复默认"), rb.left + 8, rb.top + 5, C_TEXT, None);
        inner.hits.push((HIT_RESET, rb));
        text(            hdc,            inner.f_small,            "1080p · auto-save",            rb.right + 10,            y + 8,            C_FAINT,            None,        );
        y += 28;
    }
    else {
        let r2 = rect(l, y, card.right - PAD - l, 28);
        let hot = matches!(inner.hover, Some(h)
        if h == HIT_LOAD_SUB);
        round_fill(hdc, r2,
        if hot { C_SURFACE
        }
        else { C_RAIL
        }, ROUND);
        text(            hdc,            inner.f_main,            crate::i18n::tr("载入本地字幕…"),            r2.left + 10,            r2.top + 6,            C_TEXT,            None,        );
        inner.hits.push((HIT_LOAD_SUB, r2));
        y += 28 + 6;
        text(            hdc,            inner.f_small,            crate::i18n::tr("还没有字幕：可载入本地字幕，或新建转录"),            l,            y + 2,            C_FAINT,            None,        );
        y += 16;
    }
    let _ = y;
}
// ---- 交互 ----
fn hit_at(inner: &Inner, x: i32, y: i32) -> Option<i32> {
    inner        .hits        .iter()        .rev()        .find(|(_, r)| contains(*r, x, y))        .map(|(id, _)| *id)
}
fn invalidate(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, null(), false);
    }
}
fn on_mouse_move(hwnd: HWND, inner: &mut Inner, x: i32, y: i32) -> bool {
    // 拖滑杆：值跟着鼠标走，边拖边发命令（主线程本来就有 400ms 防抖）
    if
    let Some(i) = inner.dragging {
        let t = inner.tracks[i];
        let (min, max, step) = slider_spec(i);
        let span = (t.right - t.left) as f64;
        let frac = ((x - t.left) as f64 / span).clamp(0.0, 1.0);
        let raw = min + frac * (max - min);
        let v = ((raw / step).round() * step).clamp(min, max);
        if (inner.view.style[i] - v).abs() > step * 0.4 {
            inner.view.style[i] = v;
            inner.cmds.push(Cmd::Style(inner.view.style));
            invalidate(hwnd);
            return true;
        }
        return false;
    }
    let hit = hit_at(inner, x, y);
    // 「字幕」「界面语言」：停住 220ms 自动摊开对应的二级菜单，滑过去不算。
    // 已经在那一页上就不重复排队，免得定时器空转。
    // 注意这两个 id 跟着 MENU_ROWS 的**位置**走：删掉「窗口置顶」那行以后，
    // 字幕变成第 0 行（110）、界面语言第 1 行（111）。写死 +1/+2 会让悬停
    // 「界面语言」弹出字幕页，两页互相顶掉。
    let arm = match hit {
        Some(h) if h == HIT_MENU_BASE && inner.view.page != 2 => Some(2u8),
        Some(h) if h == HIT_MENU_BASE + 1 && inner.view.page != 3 => Some(3u8),
        _ => None,
    };
    if arm != inner.hover_arm {
        inner.hover_arm = arm;
        unsafe {
            if arm.is_some() {
                SetTimer(hwnd, 1, 220, null());
            } else {
                KillTimer(hwnd, 1);
            }
        }
    }
    let mut repaint = false;
    if hit != inner.hover {
        // 只重画换位的这两行：整窗重绘在鼠标快速划过时会拖出残影。
        for id in [inner.hover, hit].into_iter().flatten() {
            if let Some((_, r)) = inner.hits.iter().find(|(i, _)| *i == id) {
                unsafe {
                    InvalidateRect(hwnd, r, false);
                }
            }
        }
        repaint = true;
        inner.hover = hit;
        // 可点项上换手型光标（WM_SETCURSOR 在移动前就到了，这里补一次）
        set_hand(hit.is_some());
    }
    if !inner.tracking_leave {
        inner.tracking_leave = true;
        let mut tme = TRACKMOUSEEVENT {
            cb_size: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,            flags: TME_LEAVE,            hwnd,            hover_time: 0,
        };
        unsafe {
            TrackMouseEvent(&mut tme);
        }
    }
    repaint
}
fn on_mouse_leave(hwnd: HWND, inner: &mut Inner) {
    inner.tracking_leave = false;
    inner.hover = None;
    if inner.hover_arm.is_some() {
        inner.hover_arm = None;
        unsafe {
            KillTimer(hwnd, 1);
        }
    }
    // 悬停摊开的二级菜单，鼠标一走就收回主菜单；点击进去的留着等「返回」
    if inner.hover_opened {
        inner.hover_opened = false;
        inner.cmds.push(Cmd::Page(0));
    }
    invalidate(hwnd);
}
fn on_lb_down(hwnd: HWND, inner: &mut Inner, x: i32, y: i32) {
    // 先看滑杆轨道（判定带放宽，圆钮周围也能抓）
    if inner.view.page == 1 && inner.view.has_table {
        for i in 0..4 {
            let t = inner.tracks[i];
            if x >= t.left - 8 && x <= t.right + 8 && y >= t.top - 9 && y <= t.bottom + 9 {
                inner.dragging = Some(i);
                unsafe {
                    SetCapture(hwnd);
                }
                let (min, max, step) = slider_spec(i);
                let span = (t.right - t.left) as f64;
                let frac = ((x - t.left) as f64 / span).clamp(0.0, 1.0);
                let v = ((min + frac * (max - min)) / step).round() * step;
                inner.view.style[i] = v.clamp(min, max);
                inner.cmds.push(Cmd::Style(inner.view.style));
                invalidate(hwnd);
                return;
            }
        }
    }
    inner.pressed = hit_at(inner, x, y);
}
fn on_lb_up(_hwnd: HWND, inner: &mut Inner, x: i32, y: i32) {
    if inner.dragging.take().is_some() {
        unsafe {
            ReleaseCapture();
        }
        return;
    }
    let Some(pressed) = inner.pressed.take()
    else {
        return;
    };
    if hit_at(inner, x, y) != Some(pressed) {
        return;
    }
    emit(inner, pressed);
}
fn emit(inner: &mut Inner, id: i32) {
    // 一旦真的点了什么，就不再有「悬停摊开的临时状态」
    inner.hover_opened = false;
    let cmd =
    if id == HIT_BACK {
        // 层级往回退：样式页回「字幕」二级菜单，二级菜单回主菜单
        Some(Cmd::Page(
        if inner.view.page == 1 { 2
        }
        else { 0
        }))
    }
    else
    if id == HIT_ABOUT_VERSION
        || id == HIT_ABOUT_HELP
        || (HIT_ABOUT_COPY_BASE..HIT_ABOUT_COPY_BASE + 16).contains(&id)
    {
        if id == HIT_ABOUT_HELP {
            Some(Cmd::OpenHelp)
        } else {
            inner
                .copies
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, text)| Cmd::Copy(text.clone()))
        }
    }
    else
    if id == HIT_RELAY {
        Some(Cmd::ToggleRelay)
    }
    else
    if id == HIT_RESET {
        Some(Cmd::ResetStyle)
    }
    else
    if id == HIT_LOAD_SUB {
        Some(Cmd::LoadSub)
    }
    else
    if (HIT_MENU_BASE..HIT_MENU_BASE + 16).contains(&id) {
        match id - HIT_MENU_BASE {
            0 => Some(Cmd::Page(2)),
            1 => Some(Cmd::Page(3)),
            2 => Some(Cmd::Models),
            3 => Some(Cmd::OpenHelp),
            4 => Some(Cmd::Page(4)),
            _ => None,
        }
    }
    else
    if (HIT_LANG_BASE..HIT_LANG_BASE + 12).contains(&id) {
        let i = (id - HIT_LANG_BASE) as usize;
        if i == 0 {
            Some(Cmd::SetLang("auto".to_string()))
        }
        else {
            crate::i18n::LANGS                .get(i - 1)                .map(|(code, _)| Cmd::SetLang(code.to_string()))
        }
    }
    else
    if (HIT_SUB_BASE..HIT_SUB_BASE + 4).contains(&id) {
        match id - HIT_SUB_BASE {
            // 0 关闭 / 1 方案 1（右侧表格）/ 2 方案 2（底部时间轴）/ 3 样式页
            0 => Some(Cmd::EditMode(2)),            1 => Some(Cmd::EditMode(0)),            2 => Some(Cmd::EditMode(1)),            _ => Some(Cmd::Page(1)),
        }
    }
    else
    if id == HIT_SUB_VISIBLE {
        Some(Cmd::SubVisible(!inner.view.sub_visible))
    }
    else
    if (HIT_SUB_DISPLAY_BASE..HIT_SUB_DISPLAY_BASE + 3).contains(&id) {
        // 字幕总开关关着时这一组没挂命中区，这里再兜一层保险
        if inner.view.sub_visible {
            Some(Cmd::SubDisplay((id - HIT_SUB_DISPLAY_BASE) as u8))
        }
        else {
            None
        }
    }
    else {
        None
    };
    if
    let Some(c) = cmd {
        inner.cmds.push(c);
    }
}
unsafe
extern "system"
fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE =>
        return MA_NOACTIVATE,        WM_MOUSEMOVE => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            // 先放开 inner 的可变借用再 UpdateWindow：UpdateWindow 会同步派发
            // WM_PAINT，在 with_inner 里面调用就是同一份 Inner 二次可变借用。
            let need = STATE.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|rc| on_mouse_move(hwnd, &mut rc.borrow_mut(), x, y))
                    .unwrap_or(false)
            });
            if need {
                unsafe {
                    UpdateWindow(hwnd);
                }
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            with_inner(|i| on_mouse_leave(hwnd, i));
            return 0;
        }
        WM_SETCURSOR => {
            // 鼠标停在可点项（行 / 按钮 / 滑杆）上给手型，其它位置箭头
            let in_client = (lp & 0xffff) as i32 == HTCLIENT;
            let on_hit = STATE.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|rc| rc.borrow().hover.is_some())
                    .unwrap_or(false)
            });
            set_hand(in_client && on_hit);
            return 1;
        }
        WM_TIMER => {
            if wp == 1 {
                unsafe {
                    KillTimer(hwnd, 1);
                }
                with_inner(|i| {
                    // 停够时间了：摊开那一行对应的二级菜单，鼠标离开时自动收回
                    if
                    let Some(page) = i.hover_arm.take() {
                        if i.view.page != page {                            i.hover_opened = true;                            i.cmds.push(Cmd::Page(page));
                        }
                    }
                });
            }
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
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            with_inner(|i| draw(hwnd, ps.hdc, i));
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_ERASEBKGND =>
        return 1,        _ => {
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
thread_local! {
    /// 每个界面字体的「阿拉伯孪生」（同一字号、Tahoma）。画波斯语时换成它，
    /// 中文的微软雅黑没有阿拉伯字形。键是主字体的指针值。
    static ARA_TWIN: RefCell<Vec<(isize, HFONT)>> =
    const {
        RefCell::new(Vec::new())
    };
}
fn set_hand(on: bool) {
    unsafe {
        let id = if on { IDC_HAND } else { IDC_ARROW };
        SetCursor(LoadCursorW(null_mut(), id as *const u16));
    }
}
fn make_font(height: i32) -> HFONT {
    make_font_w(height, 400)
}
/// 指定字重建字体（标题用粗体，正文 / 标签用常规）
fn make_font_w(height: i32, weight: i32) -> HFONT {
    unsafe {
        let main = make_font_face_w(height, "Microsoft YaHei UI", weight);
        let twin = make_font_face_w(height, "Tahoma", weight);
        ARA_TWIN.with(|t| t.borrow_mut().push((main as isize, twin)));
        main
    }
}
unsafe fn make_font_face(height: i32, face_name: &str) -> HFONT {
    make_font_face_w(height, face_name, 400)
}
unsafe fn make_font_face_w(height: i32, face_name: &str, weight: i32) -> HFONT {
    let face: Vec<u16> = face_name.encode_utf16().chain(std::iter::once(0)).collect();
    CreateFontW(        height,        0,        0,        0,        weight,        0,        0,        0,        DEFAULT_CHARSET,        0,        0,        0,        0,        face.as_ptr(),    )
}
pub struct FloatSettings {
    hwnd: HWND,
}
impl FloatSettings {
    pub
    fn new(parent: HWND) -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class_name = wide_cstr("subplayer_settings_float");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,                style: 0,                lpfnWndProc: Some(wndproc),                cb_cls_extra: 0,                cb_wnd_extra: 0,                h_instance: instance,                h_icon: null_mut(),                h_cursor: LoadCursorW(null_mut(), IDC_ARROW as *const u16),                hbr_background: null_mut(),                menu_name: null(),                class_name: class_name.as_ptr(),                h_icon_sm: null_mut(),
            };
            RegisterClassExW(&wc);
            let title = wide_cstr("");
            let (w, h) = view_size(&View::default());
            let hwnd = CreateWindowExW(                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,                class_name.as_ptr(),                title.as_ptr(),                WS_POPUP,                0,                0,                w,                h,                parent,                null_mut(),                instance,                null(),            );
            if hwnd.is_null() {
                return None;
            }
            let inner = Rc::new(RefCell::new(Inner {                view: View::default(),                hover: None,                pressed: None,                dragging: None,                hits: Vec::new(),                tracks: [RECT::default(); 4],                cmds: Vec::new(),                origin: (0, 0),                copies: Vec::new(),                hover_arm: None,                hover_opened: false,                painted_size: (0, 0),                painted_card: (0, 0, 0, 0),                tracking_leave: false,                shown: false,                drawn: false,                f_main: make_font(-14),                f_small: make_font(-11),                f_title: make_font_w(-18, 700),                f_body: make_font(-13),                logo: build_logo(40),
            }));
            STATE.with(|s| {                *s.borrow_mut() = Some(inner.clone());
            });
            // 圆角交给 SetWindowRgn，不用分层窗口：分层窗口每次 BitBlt 重绘
            // 会出现整窗闪烁（鼠标在两行之间划过时最明显）。
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            Some(Self { hwnd
            })
        }
    }
    /// 把菜单摆到 (x, y)（屏幕坐标，物理像素）；尺寸按当前页自动。
    /// 位置和尺寸都没变时什么都不做（每帧调用也不会抖）。
    pub
    fn set_origin(&self, x: i32, y: i32) {
        let lay = STATE.with(|s| {
            s.borrow()
                .as_ref()
                .map(|rc| layout(&rc.borrow().view))
                .unwrap_or_else(|| layout_for(0, 1))
        });
        let (w, h) = lay.win;
        let same = STATE.with(|s| {            s.borrow()                .as_ref()                .map(|rc| {
                let i = rc.borrow();                    i.origin == (x, y) && i.painted_size == (w, h) && i.painted_card == lay.card
            })                .unwrap_or(false)
        });
        if same {
            return;
        }
        with_inner(|i| {            i.origin = (x, y);            i.painted_size = (w, h);            i.painted_card = lay.card;
        });
        unsafe {
            // 窗口尺寸恒定：页与页之间只换裁剪区和重绘的区域，
            // 系统没有机会「搬窗口再重画」，一级菜单不会闪。
            SetWindowPos(                self.hwnd,                null_mut(),                x,                y,                w,                h,                SWP_NOZORDER | SWP_NOACTIVATE,            );
            // 裁剪区只留当前页那张卡片（圆角）。第三参给 false：true 会让
            // 系统先整窗重绘一遍，和我们自己的重绘叠在一起（闪）。
            let rgn = CreateRoundRectRgn(
                lay.card.0,
                lay.card.1,
                lay.card.0 + lay.card.2 + 1,
                lay.card.1 + lay.card.3 + 1,
                ROUND,
                ROUND,
            );
            SetWindowRgn(self.hwnd, rgn, false);
        }
        invalidate(self.hwnd);
        // 展开/收起二级页时窗口尺寸会变：这里同步把新画面画完，
        // 否则新扩出来的区域要等下一轮消息循环才填上，看着就是整窗闪一下。
        unsafe {
            UpdateWindow(self.hwnd);
        }
    }
    /// 把主线程的状态推过来：内容变了才重画。
    pub
    fn sync(&self, view: View) {
        let mut changed = false;
        STATE.with(|s| {
            if
            let Some(rc) = s.borrow().as_ref() {
                let mut i = rc.borrow_mut();
                if i.view != view {
                    // 拖滑杆时本地值可能比主线程回推的新，不覆盖
                    let mut next = view;
                    if i.dragging.is_some() {                        next.style = i.view.style;
                    }
                    i.view = next;                    changed = true;
                }
            }
        });
        if changed {
            invalidate(self.hwnd);
            return;
        }
        // 内容没变也要保证画过一帧：hits 表靠 WM_PAINT 建立，
        // 没画过的菜单会把第一次点击当空气。
        let drawn = STATE.with(|s| {            s.borrow()                .as_ref()                .map(|rc| rc.borrow().drawn)                .unwrap_or(true)
        });
        if !drawn {
            invalidate(self.hwnd);
        }
    }
    /// 主线程每帧取一次：菜单里发生的点击 / 拖动
    pub
    fn take_commands(&self) -> Vec<Cmd> {
        STATE.with(|s| {            s.borrow()                .as_ref()                .map(|rc| std::mem::take(&mut rc.borrow_mut().cmds))                .unwrap_or_default()
        })
    }
    /// 现在在屏幕上的位置（左, 上, 宽, 高）。主线程用它把这块区域
    /// 从「点画面暂停」里排掉——菜单盖着画面，点击该归菜单。
    pub
    fn screen_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let shown = STATE.with(|s| {            s.borrow()                .as_ref()                .map(|rc| rc.borrow().shown)                .unwrap_or(false)
        });
        if !shown {
            return None;
        }
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(self.hwnd, &mut r) != 0 {
                // 窗口比卡片大（两侧留着翻页的空区），对外只报卡片那一块
                let lay = STATE.with(|s| {
                    s.borrow()
                        .as_ref()
                        .map(|rc| layout(&rc.borrow().view))
                        .unwrap_or_else(|| layout_for(0, 1))
                });
                Some((                    r.left + lay.card.0,                    r.top + lay.card.1,                    lay.card.2,                    lay.card.3,                ))
            }
            else {
                None
            }
        }
    }
    pub
    fn hide(&self) {
        let mut need = false;
        STATE.with(|s| {
            if
            let Some(rc) = s.borrow().as_ref() {
                let mut i = rc.borrow_mut();
                if i.shown {                    i.shown = false;                    need = true;
                }
            }
        });
        if need {
            unsafe {
                ShowWindow(self.hwnd, 0);
            }
        }
    }
    pub
    fn show(&self) {
        let mut need = false;
        STATE.with(|s| {
            if
            let Some(rc) = s.borrow().as_ref() {
                let mut i = rc.borrow_mut();
                if !i.shown {                    i.shown = true;                    need = true;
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
impl Drop
for FloatSettings {
    fn drop(&mut self) {
        STATE.with(|s| {            *s.borrow_mut() = None;
        });
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{slider_x, VALUE_GAP, VALUE_W};

    #[test]
    fn slider_value_box_uses_card_right_edge_at_any_scale() {
        for (l, right) in [(20, 420), (40, 860), (60, 1290), (20, 421)] {
            let (track_l, track_r, box_l, box_w) = slider_x(l, right);
            assert_eq!(box_l + box_w, right);
            assert_eq!(box_w, VALUE_W);
            assert!(track_l >= l);
            assert!(track_r <= box_l - VALUE_GAP);
            assert!(track_r >= track_l);
        }
    }

    #[test]
    fn slider_layout_never_inverts_when_card_is_narrow() {
        let l = 20;
        let right = 90;
        let (track_l, track_r, box_l, box_w) = slider_x(l, right);
        assert_eq!(box_l + box_w, right);
        assert_eq!(box_w, right - l);
        assert!(track_r >= track_l);
        assert!(box_l >= l);
    }
}
