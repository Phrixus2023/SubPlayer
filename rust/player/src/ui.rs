//! 界面：egui 画的全部东西。
//!
//! 布局（自上而下）：
//! ```text
//! ┌──────────────────────────────────────────┐
//! │▌文件名  [引擎] [240 句]   字幕表 列表 样式 新建转录…│ ← 顶栏 40px
//! ├──────────────────────────────────────────┤
//! │                                          │
//! │            视频区                         │  ← mpv（子窗口容器）
//! │                                          │
//! ├──────────────────────────────────────────┤
//! │ ━━━━━━●━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━  │  ← 进度条（带字幕刻度）
//! │ ▶  00:06:18 / 02:17:48   喇叭 音量 1× 全屏│ ← 控制栏 74px
//! └──────────────────────────────────────────┘
//! ```
//!
//! 颜色 / 圆角 / 间距 / 字阶全在 `theme.rs`，这里只管摆放。
//! 视频区那一块是 mpv 的子窗口，egui 在那儿只画一块深色底（会被 mpv 盖住），
//! 真正的用途是把视频区的矩形位置算出来，好把子窗口挪过去。
//!
//! 注意：egui 0.38 的面板 API 变了——
//! `Panel::top(id)` / `.exact_size(h)` / `.show(ui, ...)`，
//! 面板尺寸是**外框**尺寸（含边框和 margin）。

use egui::{Align, Color32, CornerRadius, FontId, Layout, RichText, Stroke};
use std::collections::BTreeSet;

use crate::find::Scope;
use crate::table::{self, Edge, SegTable};
use crate::theme::{
    self, ACCENT, ACCENT_DEEP, BG, BORDER, DANGER, OK, PANEL, ROW_CUR, ROW_HIT, ROW_HIT_CUR,
    ROW_HOVER, ROW_ZEBRA, SURFACE, SURFACE_HI, TEXT, TEXT_DIM, TEXT_FAINT, WARN,
};
use crate::ui_types::{MusicRepeat, SubtitleEditMode, UiAction, UiState};

/// 底部控制栏高度（外框，点）
///
/// 构成：上内边距 4 + 进度条 14 + 间距 4 + 按钮行 30 + 下内边距 16 ≈ 68，
/// 剩下几像素落在底部当余量（面板高度是固定的，多出来的不会把行顶上去）。
///
/// 上下内边距**故意不对称**：进度条可见的只有中间 6px，占的 14px 里大半是空，
/// 所以上面少留、下面多留——按钮行才落在栏的中线上，不贴住窗口底边。
/// 改这里的数字时，`draw()` 里的行高要跟着对，不然会挤或留空。
pub const CONTROLS_H: f32 = 74.0;
/// 控制栏里进度条占的高度（时间轴模式另算，见 `TIMELINE_ROW_H`）。
///
/// 可见的轨道只有 6px（悬停 8、手柄直径 9），所以不用给到 20：
/// 那 20 里大半是空，白占的高度会把下面那行按钮挤到栏底去。
const PROGRESS_ROW_H: f32 = 14.0;
/// 控制栏下内边距。底部比顶部多留，按钮行才不贴住窗口底边。
const CONTROLS_PAD_BOTTOM: f32 = 16.0;
/// 音量组（喇叭 + 滑块）和倍速按钮之间的间隔（逻辑点）。
///
/// 原来是 4，两边挤在一起；滑块又长了 96，喇叭被推到倍速跟前。
/// 现在滑块缩到 76，这里给到 32：音量组整体往左让出 8px，两组控件分开。
const VOL_SPEED_GAP: f32 = 32.0;
/// 方案 2 的进度条要加高到一整条时间轴（上面刻度、中间字幕块、下面音频波形），
/// 控制栏跟着长这一截。
///
/// 时间轴总高 `TIMELINE_ROW_H` = 56：16 刻度带 + 36 块轨 + 4 底边。
/// 块高 32，够鼠标抠左右边缘去改起止；再高就白占画面了。
pub const TIMELINE_EXTRA_H: f32 = 38.0;
/// 方案 2 时间轴的总高（含刻度带、波形带）
pub const TIMELINE_ROW_H: f32 = 56.0;
/// 时间轴顶部刻度带的高度
pub const TIMELINE_TICKS_H: f32 = 16.0;
/// 时间轴块轨的厚度（拖块靠它，别跟总高混为一谈）
pub const TIMELINE_BLOCK_H: f32 = 36.0;
/// 时间轴底部音频波形带的高度


/// 当前模式下的控制栏高度。
///
/// 进度条在方案 2 里是一整排字幕色块，矮了看不出句界，所以加高；
/// 面板高度必须同步，否则按钮行会被切掉。
pub fn controls_h(mode: SubtitleEditMode) -> f32 {
    if mode == SubtitleEditMode::Timeline {
        CONTROLS_H + TIMELINE_EXTRA_H
    } else {
        CONTROLS_H
    }
}
/// 顶栏高度（外框，点）
///
/// 40 是给「强调色竖条 + 字号 15 的文件名 + 胶囊标签」留的高度，
/// 30 那版只放得下一行小字，看着像工具栏。
pub const TOPBAR_H: f32 = 40.0;

/// 字幕表初始宽度（测试默认值；实际宽度保存在 SegTable 中）。
#[cfg(test)]
const SUBTITLE_SIDEBAR_W: f32 = 500.0;

/// 字幕表一行的固定高度（虚拟滚动按它算，别跟字体大小走）
const ROW_H: f32 = 24.0;

/// 时间列里单端把手的宽度（起点、终点各一个）。
/// 时间码是 monospace 10（`1:03.1` 约 36 点宽），52 够留出两侧余量，
/// 再宽就是在挤原文/译文两列。
const HANDLE_W: f32 = 52.0;
/// 起点和终点之间的那个小箭头
const ARROW_W: f32 = 8.0;
/// 拖时间时的灵敏度：一秒对应多少点。
///
/// 50pt = 1 秒：一句通常 1~5 秒，一手拖过去正好够；再灵敏就抖，
/// 再钝又得像滑杆那样来回蹭。按住 Shift 走 `FINE_PT_PER_SEC`。
const PT_PER_SEC: f64 = 50.0;
/// 按住 Shift 的精细档
const PT_PER_SEC_FINE: f64 = 500.0;

/// 可选速度档位。AI 和偏好设置可以取范围内的任意值，不受这个列表限制。
pub const SPEED_STEPS: [f64; 10] = [0.5, 0.6, 0.75, 0.8, 0.9, 1.0, 1.25, 1.5, 1.75, 2.0];
pub const SPEED_MIN: f64 = 0.5;
pub const SPEED_MAX: f64 = 2.0;
pub const SPEED_DEFAULT: f64 = 1.0;

/// 时间轴缩放的两个极限（秒）。
///
/// - **最多放大到 1 秒窗口**：一句字幕通常 2–4 秒，1 秒窗口已经让一整句铺满
///   整条 1084px 的轨，再往里放只会看到几个巨宽的字，拖端点也没意义。
/// - **最多缩小到全片**：比全片还宽就会在两端留出空白的「未来时间」，
///   色块全挤在中间一条，纯属浪费像素。
///
/// 到极限后滚轮不再有任何反馈（连 `TimelineView` 都不发），免得手一直滚、
/// 视图在原地抖。
pub const TIMELINE_MIN_SPAN: f64 = 1.0;

/// 把「想看的窗口」夹进合法范围。`dur` 未知（0）时返回最小窗口。
pub fn clamp_timeline_span(span: f64, dur: f64) -> f64 {
    // 短视频（不到 1 秒的全片）没有放大的余地，上下限都是全片
    let hi = if dur > 0.0 { dur } else { TIMELINE_MIN_SPAN };
    let lo = TIMELINE_MIN_SPAN.min(hi);
    if span.is_finite() {
        span.clamp(lo, hi)
    } else {
        hi
    }
}

/// 统一的速度边界。非有限值回落到原速，避免 NaN 传进 mpv。
pub fn clamp_speed(speed: f64) -> f64 {
    if !speed.is_finite() {
        SPEED_DEFAULT
    } else {
        speed.clamp(SPEED_MIN, SPEED_MAX)
    }
}

/// 速度显示：最多两位小数（保留 0.75），去掉多余的 0。
pub fn format_speed(speed: f64) -> String {
    let s = format!("{speed:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// 在档位列表里逐级调整；到边界后停在边界，不循环。
///
/// AI 可以设 1.1 这种不在列表里的值：加速取第一个更高档，
/// 减速取最后一个更低档，不要先就近归档再额外跳一格。
pub fn step_speed(speed: f64, direction: i32) -> f64 {
    let speed = clamp_speed(speed);
    if direction == 0 {
        return speed;
    }
    const EPS: f64 = 1e-9;
    if direction > 0 {
        SPEED_STEPS
            .iter()
            .copied()
            .find(|v| *v > speed + EPS)
            .unwrap_or(SPEED_MAX)
    } else {
        SPEED_STEPS
            .iter()
            .copied()
            .rev()
            .find(|v| *v < speed - EPS)
            .unwrap_or(SPEED_MIN)
    }
}

/// 画一帧，返回要执行的操作 + 视频区矩形（点坐标）。
/// 正式窗口使用 `draw_with_jobs`；这个精简入口只服务既有 UI 测试。
#[cfg(test)]
pub fn draw(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: Option<&mut SegTable>,
) -> (Vec<UiAction>, egui::Rect) {
    let (actions, video_rect, _) = draw_with_layout(
        ui,
        st,
        tbl,
        None,
        None,
        &mut String::new(),
        &mut String::new(),
    );
    (actions, video_rect)
}

/// 正式播放器入口：额外绘制任务中心。测试可继续使用 `draw()`。
pub fn draw_with_jobs(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: Option<&mut SegTable>,
    jobs: &mut crate::jobs::Center,
    music: Option<&mut crate::music::Form>,
    music_search: &mut String,
    music_rename: &mut String,
) -> (Vec<UiAction>, egui::Rect) {
    let (actions, video_rect, _) = draw_with_layout(
        ui,
        st,
        tbl,
        Some(jobs),
        music,
        music_search,
        music_rename,
    );
    (actions, video_rect)
}

/// 窗口最小客户区尺寸（逻辑点）。
///
/// 跟着右侧那栏走：抽屉（280）和字幕表（380）在窄窗口里会被挤成一条缝，
/// 开着栏时守 720 宽；栏关掉以后允许一路缩到接近竖屏视频的宽度。
/// `MinInnerSize` 命令和 `win_resize` 自己拖边时的下限都从这里取，别各写一份。
pub fn min_inner_size(show_playlist: bool, edit_mode: SubtitleEditMode) -> egui::Vec2 {
    if show_playlist || edit_mode == SubtitleEditMode::Table {
        egui::vec2(720.0, 480.0)
    } else {
        egui::vec2(420.0, 260.0)
    }
}

/// 内部布局入口：额外返回字幕表矩形，供无窗口回归测试检查。
fn draw_with_layout(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: Option<&mut SegTable>,
    mut jobs: Option<&mut crate::jobs::Center>,
    mut music: Option<&mut crate::music::Form>,
    music_search: &mut String,
    music_rename: &mut String,
) -> (Vec<UiAction>, egui::Rect, egui::Rect) {
    let mut actions = Vec::new();
    let mut subtitle_rect = egui::Rect::NOTHING;

    // 全屏（F）：整条界面让位给画面——顶栏、底栏、字幕表、侧栏、浮层都不画，
    // 屏幕上只剩视频本身，没有任何「上下边框」。
    // 退出靠 F / Esc：画面是独立的子窗口，host.rs 把键盘消息转给了主窗口，
    // 所以哪怕焦点在画面上，这两个键在全屏里也照常有效。
    if st.fullscreen {
        let video_rect = central_stage(ui, st);
        return (actions, video_rect, subtitle_rect);
    }

    // ---- 窗口最小尺寸跟着右侧那栏走 ----
    // 抽屉（280）和字幕表（380）在窄窗口里会被挤成一条缝，所以开着栏时
    // 仍然守着 720 宽；栏关掉以后允许一路缩到接近竖屏视频的宽度。
    // 只在档位变化时发一次命令，别每帧都发。
    let want_min = min_inner_size(st.show_playlist, st.edit_mode);
    let min_id = egui::Id::unique("window_min_inner");
    let last_min: Option<egui::Vec2> = ui.ctx().memory(|m| m.data.get_temp(min_id));
    if last_min != Some(want_min) {
        ui.ctx().memory_mut(|m| m.data.insert_temp(min_id, want_min));
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::MinInnerSize(want_min));
    }

    // ---- 顶栏 ----
    // 最简：左边是「SubPlayer」（点它开设置菜单）+ 在放什么（文件名），
    // 右边是自绘的窗口按钮组（图钉/最小化/最大化/全屏/关闭），
    // 顶栏本身就是标题栏，所以关掉系统装饰后这里要能拖动窗口。
    // 品牌名那块留给它自己点，拖动热区从它右边才开始。
    let mut brand_right = 0.0f32;
    let top = egui::Panel::top("topbar")
        .exact_size(TOPBAR_H)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .inner_margin(egui::Margin {
                    left: 12,
                    right: 0,
                    top: 0,
                    bottom: 0,
                }),
        )
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                // 左侧强调色小竖条：给标题一个锚点，比纯文字有质感
                let (mark, _) =
                    ui.allocate_exact_size(egui::vec2(3.0, 15.0), egui::Sense::hover());
                ui.painter().rect_filled(mark, CornerRadius::same(theme::R_TINY), ACCENT);
                ui.add_space(4.0);

                // 先报播放器名：它同时也是设置菜单的入口——点一下就从这儿往下展开。
                let brand = brand_name(ui, "SubPlayer", 15.0, TEXT_DIM);
                brand_right = brand.rect.right();
                if brand.clicked() {
                    actions.push(UiAction::ToggleSettings);
                }
                // 菜单贴着品牌名左缘往下挂；每帧把锚点报给 main（品牌名挪了菜单也跟着）
                actions.push(UiAction::SettingsAnchor(brand.rect.left()));
                ui.add_space(6.0);
                let (sep, _) =
                    ui.allocate_exact_size(egui::vec2(1.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(sep, CornerRadius::ZERO, BORDER);
                ui.add_space(6.0);

                // 文件名按文字实际宽度占位（最多 360）：以前按可用宽度的 28% 硬分配，
                // 短名字也会占一大片，左上角那块就变成「拖不动的死区」。
                let name_w = ui
                    .painter()
                    .layout_no_wrap(
                        st.media_name.clone(),
                        egui::FontId::proportional(15.0),
                        TEXT,
                    )
                    .size()
                    .x
                    .clamp(64.0, 360.0);
                ui.add_sized(
                    [name_w, TOPBAR_H - 14.0],
                    egui::Label::new(
                        RichText::new(&st.media_name)
                            .size(15.0)
                            .strong()
                            .color(TEXT),
                    )
                    .truncate(),
                );
                // 顶栏只留「在放什么」：引擎描述、句数、编辑模式都收掉了。
                // 句数右侧字幕表表头里就有，模式看界面本身就能分辨，不必常驻。
                if st.has_table && st.edit_mode == SubtitleEditMode::Timeline && st.caption_editing {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("回车完成 · Esc 放弃").size(11.0).color(ACCENT),
                    );
                }
                // 有没有字幕，一句话说清：有就「字幕」，没有就「无字幕」。
                // 不再区分「本地」——字幕表里看到的一律来自本机文件。
                ui.add_space(6.0);
                if st.has_table {
                    ui.label(
                        RichText::new(crate::i18n::tr("字幕"))
                            .size(10.5)
                            .color(OK),
                    );
                } else {
                    ui.label(
                        RichText::new(crate::i18n::tr("无字幕"))
                            .size(10.5)
                            .color(TEXT_FAINT),
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 无边框窗口：这一组就是 Windows 标题栏那排按钮，
                    // 从右到左依次是 关闭 / 全屏 / 最大化 / 最小化 / 设置。
                    // 置顶挪进了设置菜单里（不再单独占一格）。
                    // 窗口按钮之间不留缝（紧凑一列），后面的内容再显式补间距。
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if window_button(ui, WinIcon::Close, false, "关闭").clicked() {
                        actions.push(UiAction::RequestExit);
                    }
                    if window_button(
                        ui,
                        if st.fullscreen {
                            WinIcon::ExitFull
                        } else {
                            WinIcon::Full
                        },
                        false,
                        "全屏 (F)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ToggleFullscreen);
                    }
                    let maxed = ui
                        .ctx()
                        .input(|i| i.viewport().maximized)
                        .unwrap_or(false);
                    if window_button(
                        ui,
                        if maxed { WinIcon::Restore } else { WinIcon::Max },
                        false,
                        if maxed { "还原" } else { "最大化" },
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ToggleMaximize);
                    }
                    if window_button(ui, WinIcon::Min, false, "最小化").clicked() {
                        actions.push(UiAction::Minimize);
                    }
                    // 置顶：直接写字。图标试了两轮都不如一个「置顶」清楚，
                    // 钉住时整格实心强调色，再点取消。
                    let pin = text_button(
                        ui,
                        crate::i18n::tr("置顶"),
                        st.always_on_top,
                        if st.always_on_top {
                            "点一下取消置顶"
                        } else {
                            "让窗口总在最前"
                        },
                    );
                    if pin.clicked() {
                        actions.push(UiAction::ToggleAlwaysOnTop);
                    }
                    ui.add_space(8.0);
                    // 转录/翻译中显示百分比 + 阶段；空闲时显示任务状态
                    if let Some((done, total)) = st.translate_progress {
                        // 本地字幕翻译：按批回来，进度是「已翻/总句」
                        ui.label(
                            RichText::new(format!("翻译 {done}/{total}"))
                                .size(12.0)
                                .monospace()
                                .color(ACCENT),
                        );
                    } else if let Some(p) = st.workbench_progress {
                        let pct = (p * 100.0).round() as i32;
                        ui.label(
                            RichText::new(format!("{pct}%"))
                                .size(12.0)
                                .monospace()
                                .color(ACCENT),
                        );
                        if !st.workbench_stage.is_empty() {
                            ui.label(
                                RichText::new(&st.workbench_stage).size(11.0).color(TEXT_DIM),
                            );
                        }
                    } else if let Some(wb) = &st.workbench_status {
                        // 走到这里说明没有进度（已完成/待翻译/已取消这类常态），
                        // 用暗色就够了；真正在跑的阶段由上面那条带百分比的 ACCENT 显示。
                        ui.label(RichText::new(wb).size(11.0).color(TEXT_DIM));
                    }

                    // 状态提示条统一收在顶栏：以前是右下角一块浮动卡片，
                    // 会压住控制栏和画面，还和这排状态字分成两处。
                    if let Some(msg) = &st.toast {
                        ui.add_space(12.0);
                        ui.add(
                            egui::Label::new(RichText::new(msg).size(11.5).color(TEXT))
                                .truncate(),
                        );
                        ui.add_space(6.0);
                        let (mark, _) = ui.allocate_exact_size(
                            egui::vec2(2.0, 12.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().rect_filled(
                            mark,
                            CornerRadius::same(theme::R_TINY),
                            ACCENT,
                        );
                    }
                });
            });

            // 顶栏空白 = 标题栏。热区必须放在内容**之后**压一层：
            // egui 后加的 widget 命中优先，否则文件名 Label 和几个胶囊
            // 会先把按下吃掉，左上角那块就变成「拖不动的死区」。
            // 左边让开品牌名（它要接自己的点击），右边让开 250 点给窗口按钮。
            let full = ui.max_rect();
            let drag_rect = egui::Rect::from_min_max(
                egui::pos2((brand_right + 6.0).max(full.min.x), full.min.y),
                egui::pos2(full.max.x - 250.0, full.max.y),
            );
            let drag = ui.interact(
                drag_rect,
                egui::Id::unique("topbar_drag"),
                egui::Sense::click_and_drag(),
            );
            if drag.drag_started() {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if drag.double_clicked() {
                actions.push(UiAction::ToggleMaximize);
            }
        });

    // 顶栏底边 1px：有转录/翻译进度时那条 2px 进度线自己就是分隔，省得叠两层
    if st.workbench_progress.is_none() && st.translate_progress.is_none() {
        theme::bottom_line(ui, top.response.rect, BORDER);
    }

    // 进度线：顶栏放不下进度条控件，就在底边画 2px。
    // 用面板返回的矩形而不是自己算，省得跟内边距、DPI 缩放较劲。
    // 本地字幕翻译折成百分比喂给同一段画法。
    let progress = st
        .workbench_progress
        .or_else(|| st.translate_progress.map(|(d, t)| {
            if t == 0 { 0.0 } else { (d as f32 / t as f32).clamp(0.0, 1.0) }
        }));
    if let Some(p) = progress {
        let r = top.response.rect;
        let y = r.bottom() - 2.0;
        let painter = ui.painter();
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(r.left(), y), egui::pos2(r.right(), y + 2.0)),
            CornerRadius::ZERO,
            theme::RAIL,
        );
        let w = r.width() * p.clamp(0.0, 1.0);
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(r.left(), y), egui::pos2(r.left() + w, y + 2.0)),
            CornerRadius::ZERO,
            ACCENT,
        );
    }

    // ---- 底部控制栏 ----
    // 顺序很重要：先画面板（顶栏/底栏/侧栏），中央面板最后画，
    // 这样中央面板才知道自己该让出多少空间。
    egui::Panel::bottom("controls")
        .exact_size(controls_h(st.edit_mode))
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                // 上下不对称：上面 4、下面 16，按钮行才落在栏的中线上
                .inner_margin(egui::Margin {
                    left: 12,
                    right: 12,
                    top: 2,
                    bottom: CONTROLS_PAD_BOTTOM as i8,
                }),
        )
        .show(ui, |ui| {
            // 控制栏空白 = 第二条拖动条：整块先挂一个拖动热区，后面的播放键、
            // 进度条、音量条注册得更晚、命中优先，所以只有落在空白处的按下
            // 才变成拖动窗口。顶栏反过来是压层的（控件先画），两边顺序不能抄。
            let drag = ui.interact(
                ui.max_rect(),
                egui::Id::unique("controls_drag"),
                egui::Sense::click_and_drag(),
            );
            if drag.drag_started() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            // 顶边 1px 分隔，把控制栏和上面的视频/字幕表分开
            theme::top_line(ui, ui.max_rect(), BORDER);
            // 三套控制栏各管各的：视频 / 直播 / 音乐互不干扰。
            // 以前是一条通栏，音乐视图里那个播放键还会去动视频的音频。
            match bar_kind(st) {
                BarKind::Video => video_controls(ui, st, &mut actions),
                BarKind::Live => live_controls(ui, st, &mut actions),
                BarKind::Music => music_controls(ui, st, &mut actions),
            }
        });

    // ---- 右侧把手：上半展开播放列表，下半展开字幕表 ----
    // 原先贴左边缘的一条长拉手，现在整体挪到右缘、拆成上下两枚：
    // 上面管列表（L），下面管字幕表（T）。两枚各自独立开关、各自常亮。
    // 声明顺序 = 贴边顺序：把手最贴边，列表在它内侧，字幕表再往内。
    drawer_handle(ui, st, &mut actions);

    // ---- 列表侧栏（右侧抽屉）----
    // 三个标签页共用一条侧栏：视频队列 / 直播记录 / 音频队列。
    // 数据其实是同一份 playlist，音频只是按扩展名分出来的视图；
    // 直播记录是另一份小表（最近 10 条地址）。
    if st.show_playlist {
        egui::Panel::right("playlist")
            .exact_size(280.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(8, 8)),
            )
            .show(ui, |ui| {
                let tab = st.playlist_tab.min(2);
                // 用 horizontal 而不是 horizontal_centered：后者会垂直居中，
                // 在整条侧栏里把标签行摆到面板中下部，看着像掉到底了
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // 音频并回「播放」页（行首 ♪ 区分）：以前单开一页，
                    // 平时不拖音频就是一个常驻 0 的页签，白占位置。
                    for (i, label, count) in [
                        (0usize, "视频", st.playlist.len()),
                        (1, "直播", st.live_entries.len()),
                        (2, "音乐", st.music_songs.len()),
                    ] {
                        // 「音乐」页签本身就是入口：点它直接进生成视图，列表留在侧栏
                        if sidebar_tab(ui, label, count, tab == i, 11.5).clicked() {
                            if tab != i {
                                actions.push(UiAction::SetPlaylistTab(i));
                            }
                            if i == 2 {
                                actions.push(UiAction::OpenMusicView);
                            }
                        }
                    }
                    // 直播页的添加入口放在列表顶部（一个 ＋）；
                    // 视频/音频不再单设「添加」——入队走拖入或右键转录即可
                });
                ui.separator();
                match tab {
                  1 => live_list(ui, st, &mut actions),
                  2 => music_list(ui, st, &mut actions, music_search, music_rename),
                  _ => media_list(ui, st, &mut actions),
                }
                // 直播页底下不留说明小字（右键能做什么看菜单本身）
                if tab != 1 {
                    ui.separator();
                    ui.label(
                        RichText::new(match tab {
                            2 => "点「音乐」页签直接进生成视图；列表顶部可搜曲名，选中一首能改名、导出 WAV/FLAC、打开所在目录。",
                            _ => "♪ 开头是音频文件；移除会连这条的任务记录一起清，磁盘上的文件和已保存字幕不动。",
                        })
                        .size(10.0)
                        .color(TEXT_FAINT),
                    );
                }
            });
    }

    // ---- 字幕表（右侧边栏，落在列表内侧）----
    //
    // 和底部抽屉相比，校对时原文/译文与视频能并排看；固定宽度，
    // 避免最大化/还原时边栏被重新排版。顺序在中央面板之前，视频区才会让出右侧。
    // 这里不静默隐藏一个仍处于激活状态的面板。
    if st.edit_mode == SubtitleEditMode::Table {
        if let Some(tbl) = tbl {
            subtitle_rect = subtitle_sidebar(ui, st, tbl, &mut actions);
        }
    }

    // ---- 中央：视频区 / 音乐生成视图 ----
    // render API 模式：画面是一张纹理，直接铺在中央面板里；
    // 老路子：画面是 mpv 自己的子窗口，这里只画块底色。
    // 音乐视图开着时整块让给生成界面（子窗口由 main 藏起来）。
    let video_rect_points = if st.music_view {
        music_stage(
            ui,
            st,
            music.as_deref_mut(),
            &mut actions,
            music_rename,
        )
    } else {
        central_stage(ui, st)
    };

    // ---- 设置菜单已经搬到画面左上角的悬浮浮窗（settings_float.rs）----
    // 原生 owner 窗口对主窗口是独立顶层窗口，天然压在 mpv 画面子窗口之上，
    // 所以这里不再需要「让位」把画面收窄。

    // ---- 提示条已经搬进顶栏（见上），右下角不再浮卡片 ----

    // ---- 无边框窗口的拖边 ----
    // 窗口去掉了系统装饰，改大小只能自己挂 4 边 + 4 角；放最后，
    // 保证它压在视频、字幕表、弹层之上。
    if !st.fullscreen {
        window_resize_edges(ui.ctx(), want_min);
    }

    // ---- 转录设置框（模态，压在所有面板之上）----
    // 画面此刻已被 main 藏起来（Legacy 模式的 mpv 子窗口会在 egui 上面），
    // 所以这里能铺满整个窗口而不被画面吞掉。
    if st.transcribe_open {
        if let Some(jobs) = jobs.as_mut() {
            transcribe_modal(ui, st, jobs, &mut actions);
        }
    }

    // ---- 识图在跑：底栏上方挂一枚小胶囊，免得看起来像按钮没反应 ----
    if st.ocr_busy || st.ocr_scan.is_some() {
        let text = match st.ocr_scan {
            Some((done, total)) => {
                let pct = if total > 0 { done * 100 / total } else { 0 };
                format!("全片识图中 {}%（{}/{} 格）· 可随时停", pct.min(100), done, total)
            }
            None => "识别中…".to_string(),
        };
        egui::Area::new(egui::Id::unique("ocr_busy_pill"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -76.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(SURFACE)
                    .corner_radius(CornerRadius::same(theme::R_TINY))
                    .inner_margin(egui::Margin::symmetric(12, 5))
                    .show(ui, |ui| {
                        ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
                    });
            });
    }

    // ---- 识图结果：认出多行时让用户点一行（单行由 main 直接插，不弹）----
    if let Some(lines) = st.ocr_lines.as_ref() {
        ocr_pick_modal(ui, lines, &mut actions);
    }

    // 视频区的矩形（点坐标）交给 main 去换算成像素、挪 mpv 的子窗口
    //
    // 顺序保证中央面板拿到的矩形已经扣掉了顶栏/底栏/侧栏，
    // 所以这里不用再手动减控制栏高度。
    (actions, video_rect_points, subtitle_rect)
}

/// 中央画面区：算等比矩形、留黑边、画画面 / 空舞台 / 音频舞台。
/// 返回视频区矩形（点坐标，main 用它换算像素、摆 mpv 子窗口）。
///
/// 提取成函数是因为全屏也要用它：全屏时不画任何面板，只调这一个。
fn central_stage(ui: &mut egui::Ui, st: &UiState) -> egui::Rect {
    let mut video_rect_points = egui::Rect::NOTHING;
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(BG)
                .inner_margin(egui::Margin::ZERO),
        )
        .show(ui, |ui| {
            let available = ui.available_rect_before_wrap();
            let is_live = st.live_title.is_some();
            // 本地视频、工作台视频和直播都保持原始显示宽高比：竖屏在宽窗口
            // 中只占中间一条，横屏在矮区域中上下留黑，绝不拉伸或裁切。
            // 尺寸还没探测到时先给满可用区域；mpv 的 keepaspect=yes 会兜底。
            let rect = if !st.audio_only && !st.live_radio {
                st.video_aspect
                    .map(|aspect| fit_aspect(available, aspect.clamp(0.2, 5.0)))
                    .unwrap_or(available)
            } else {
                available
            };
            video_rect_points = rect;
            if !st.audio_only && !st.live_radio && rect != available {
                // 留黑边；用界面最暗的 BG 而不是纯黑，和四周面板同一色系，不出现一道生硬的黑边
                ui.painter().rect_filled(available, 0.0, theme::BG);
            }

            // 空窗口（启动后什么都没打开）：logo 居中在画面正中央，提示卡跟在下面。
            // 注意不能只看 audio_only——没有媒体时它也是 true（没画面就当音频），
            // 那样会错画音频舞台、logo 永远不出现。
            if st.live_radio {
                // 广播（FM/AM 纯音频频道）：整块画面换成频谱+调频盘。
                // 不看 has_video：电台流有时报「无视频轨」晚一拍，
                // 之前那一拍会画一帧黑画面，看起来就是「还是黑的」。
                radio_stage(ui, available, st);
            } else if !st.has_media && !is_live {
                // 直播页空着的时候不该画「把视频拖进来」：那是视频页的说法。
                // 这里给一块带 LIVE 标识的空舞台，一眼看出自己在直播页。
                if st.playlist_tab == 1 {
                    live_stage(ui, available, st);
                } else {
                    empty_stage(
                        ui.painter(),
                        available,
                        st.logo,
                        crate::i18n::tr("把视频拖进来开始播放"),
                        crate::i18n::tr("转录：在右侧列表里右键那个视频 →「转录」"),
                        Some(crate::i18n::tr("Ctrl+O 打开文件 · 拖进来也行")),
                    );
                }
            } else if st.audio_only {
                // 纯音频（本地音频）：没有帧可铺，视频区改当字幕舞台
                audio_stage(ui, available, st);
            } else if let Some(v) = &st.video {
                // 画面
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter()
                    .image(v.texture_id, rect, uv, egui::Color32::WHITE);
            }
        });
    video_rect_points
}

/// 直播页的空舞台：一枚会呼吸的 LIVE 徽标 + 一句去哪儿挑直播。
///
/// 视频页空着画的是 logo 和「把视频拖进来开始播放」，那是「文件」的说法。
/// 直播页空着一进来就该看出「这里是直播、从左边点一个就能看」，
/// 所以换成直播自己那套视觉语言：红底 LIVE 徽标 + 扩散圈。
fn live_stage(ui: &mut egui::Ui, rect: egui::Rect, st: &UiState) {
    let p = ui.painter();
    let center = rect.center();
    let badge = egui::pos2(center.x, center.y - 18.0);

    // 呼吸圈：1 秒一轮，从徽标往外扩散并淡出（只画在空舞台上，8fps 够用）
    let t = ui.ctx().input(|i| i.time);
    let phase = ((t * 1.2) as f32).rem_euclid(1.0);
    p.circle_stroke(
        badge,
        20.0 + 26.0 * phase,
        Stroke::new(1.2, DANGER.gamma_multiply((1.0 - phase) * 0.5)),
    );

    // 徽标：红底圆角块 + 白点 + LIVE，和底栏那个 LIVE 标记同一套语言
    let pill = egui::Rect::from_center_size(badge, egui::vec2(88.0, 30.0));
    p.rect_filled(pill, CornerRadius::same(15), DANGER);
    p.circle_filled(
        egui::pos2(pill.left() + 15.0, pill.center().y),
        4.2,
        Color32::WHITE,
    );
    p.text(
        egui::pos2(pill.left() + 27.0, pill.center().y),
        egui::Align2::LEFT_CENTER,
        "LIVE",
        FontId::proportional(13.0),
        Color32::WHITE,
    );

    // 标题和去哪儿挑都跟着当前页签说话：电视/广播页不该还写「等一场直播」
    let (title, hint) = match st.live_tab {
        1 => ("选一个电视频道", "「电视」频道表里点一个台，直接开看"),
        2 => ("选一个广播电台", "「广播」频道表里点一个台，直接开听"),
        _ if st.live_entries.is_empty() => ("正在等一场直播", "点侧栏「直播」左边的 ＋ 添加一个直播间"),
        _ => ("正在等一场直播", "添加直播间，开始观看精彩内容"),
    };
    p.text(
        egui::pos2(center.x, center.y + 20.0),
        egui::Align2::CENTER_CENTER,
        title,
        FontId::proportional(15.0),
        TEXT,
    );
    p.text(
        egui::pos2(center.x, center.y + 46.0),
        egui::Align2::CENTER_CENTER,
        hint,
        FontId::proportional(11.5),
        TEXT_FAINT,
    );

    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(120));
}

/// 音量条：自绘——3px 细轨、圆点手柄（悬停/拖动时放大并标出百分比）。
/// 比 egui::Slider 矮、窄、安静。
///
/// 量程 0–100：以前做到 130，右端多出来的那截是「数字增益」——
/// 系统音量早就 100 了，再往上只会让人以为音量没调上去，白占地方。
fn volume_slider(ui: &mut egui::Ui, vol: f64, muted: bool, narrow: bool) -> Option<f64> {
    // 96 太长了：滑块一占宽，喇叭那颗按钮就被顶到倍速跟前去。
    // 缩到五分之四，和倍速之间再留 VOL_SPEED_GAP 的空，音量组整体左移一截。
    // 窄窗口（< 560 宽）再砍一半：不砍的话右侧这组会把居中的播放键压住。
    let w = if narrow { 40.0 } else { 76.0 };
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(w, 20.0),
        egui::Sense::click_and_drag(),
    );
    let p = ui.painter();
    let hot = resp.hovered() || resp.dragged();
    let rail = egui::Rect::from_center_size(rect.center(), egui::vec2(w, 3.0));
    let round = CornerRadius::same(theme::R_TINY);
    p.rect_filled(
        rail,
        round,
        if hot { theme::SURFACE_HI } else { BORDER },
    );
    let frac = (vol / 100.0) as f32;
    let hx = rail.left() + rail.width() * frac;
    if frac > 0.0 {
        p.rect_filled(
            egui::Rect::from_min_max(rail.left_top(), egui::pos2(hx, rail.bottom())),
            round,
            if muted { TEXT_FAINT } else { ACCENT },
        );
    }
    // 手柄：静止 3.5、悬停/拖动 4.5；拖动时头顶报百分比
    let pos = egui::pos2(hx, rail.center().y);
    let r = if hot { 4.5 } else { 3.5 };
    p.circle_filled(pos, r + 0.8, PANEL);
    p.circle_filled(pos, r, if muted { TEXT_DIM } else { Color32::WHITE });
    if hot {
        p.circle_stroke(pos, r, Stroke::new(1.0, ACCENT));
        p.text(
            pos + egui::vec2(0.0, -9.0),
            egui::Align2::CENTER_BOTTOM,
            format!("{vol:.0}%"),
            FontId::proportional(10.0),
            TEXT,
        );
    }
    let mut out = None;
    if resp.clicked() || resp.dragged() {
        if let Some(ip) = resp.interact_pointer_pos() {
            let f = ((ip.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
            out = Some((f as f64 * 100.0).round());
        }
    }
    resp.on_hover_text("音量（0–100）");
    out
}

/// 喇叭按钮：自绘图标。
///
/// 为什么不用字符：中文系统字体（simhei）里没有 `🔊/🔇` 的字形，emoji 会渲染成方块，
/// 项目里其他图标（▶/⏸）也都是同样的原因改用汉字。这里干脆用 painter 画，
/// 保证任何机器上形状一致，也不受字号影响。
fn speaker_button(ui: &mut egui::Ui, muted: bool, volume: f64) -> egui::Response {
    let size = egui::vec2(26.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let c = rect.center();
    let p = ui.painter();

    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(theme::R_CTRL), theme::SURFACE);
    }
    let fg = if muted {
        theme::TEXT_FAINT
    } else if resp.hovered() {
        theme::TEXT
    } else {
        theme::TEXT_DIM
    };

    // 喇叭 = 一个小矩形（体）+ 一个梯形（锥），同色填充看起来是一体的。
    // 比之前收窄一档，给右边三道声波留出位置。
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(c.x - 9.0, c.y - 2.6),
            egui::pos2(c.x - 5.2, c.y + 2.6),
        ),
        CornerRadius::same(theme::R_TINY),
        fg,
    );
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 5.2, c.y - 2.6),
            egui::pos2(c.x - 5.2, c.y + 2.6),
            egui::pos2(c.x + 0.4, c.y + 6.6),
            egui::pos2(c.x + 0.4, c.y - 6.6),
        ],
        fg,
        Stroke::NONE,
    ));

    if muted {
        // 一道斜杠表示关掉；红的比灰的更容易一眼看出来
        p.line_segment(
            [
                egui::pos2(c.x - 10.5, c.y + 7.0),
                egui::pos2(c.x + 9.0, c.y - 7.0),
            ],
            Stroke::new(1.5, theme::DANGER),
        );
        return resp;
    }

    // 声波按音量分档：0 不画、低音量 1 道、中 2 道、高 3 道。
    // 拖音量条时图标跟着「变响」，比固定两道弧多一层反馈。
    let level = if volume < 1.0 {
        0
    } else if volume < 34.0 {
        1
    } else if volume < 72.0 {
        2
    } else {
        3
    };
    for k in 0..level {
        let radius = 4.0 + 2.6 * k as f32;
        let mut pts = Vec::with_capacity(13);
        for step in 0..=12 {
            let angle = (-46.0 + 92.0 * step as f32 / 12.0).to_radians();
            pts.push(egui::pos2(
                c.x + 0.4 + radius * angle.cos(),
                c.y + radius * angle.sin(),
            ));
        }
        p.add(egui::Shape::line(pts, Stroke::new(1.2, fg)));
    }
    resp
}

/// 控制栏现在管哪一摊：视频 / 直播 / 音乐。
///
/// 三套分开画，是为了互不干扰：同一条通栏里，音乐视图那会儿的播放键实际去动
/// 的是视频的音频，直播时又摆着改不了的倍速和拖不动的进度条。
#[derive(Clone, Copy, PartialEq, Eq)]
enum BarKind {
    Video,
    Live,
    Music,
}

fn bar_kind(st: &UiState) -> BarKind {
    if st.music_view {
        BarKind::Music
    } else if st.live_title.is_some() {
        BarKind::Live
    } else {
        BarKind::Video
    }
}

/// 右侧音量组（喇叭 + 滑块），三栏共用
fn volume_group(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>, gap: f32) {
    // 整条控制栏窄于 560 时收着放：滑块砍半、间距压到一半，
    // 让中间的播放键和时间码不至于和这组叠在一起。
    let narrow = ui.available_width() < 560.0;
    ui.add_space(if narrow { (gap * 0.45).max(6.0) } else { gap });
    // 自绘细轨 + 圆点手柄，量程 0–100。
    // 不用 egui::Slider：它的厚轨道和大圆点在这条栏里太抢眼。
    if let Some(v) = volume_slider(ui, st.volume, st.muted, narrow) {
        actions.push(UiAction::SetVolume(v));
    }
    ui.add_space(2.0);
    if speaker_button(ui, st.muted, st.volume)
        .on_hover_text("静音 (M)")
        .clicked()
    {
        actions.push(UiAction::ToggleMute);
    }
}

/// 视频栏：进度条 + 播放/时间 + 倍速/音量。
fn video_controls(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    // 进度条在上、按钮在下：和常见播放器一致，手指扫过时先碰到进度
    progress_bar(ui, st, actions);
    ui.add_space(4.0);
    // 播放按钮 + 时间码挪到整条控制栏的**正中**，右下角那组（倍速 / 音量）靠右。
    //
    // 这两拨要挤在同一条横线上，普通布局办不到：
    // 先放谁，另一个就被顶到边上。所以中间组改成浮层画——
    // 横向位置由整条栏算出来，不受右侧组宽度影响。
    let row = ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.0);
            // 没打开文件时不摆倍速：空窗口上「1×」点了也没东西可调
            if st.has_media {
                // 播放速度：复读/校对常用，放在音量旁边。
                // 非原速用强调色，避免长期开着 0.8× 却没察觉。
                let speed_color = if (st.speed - SPEED_DEFAULT).abs() < 0.001 {
                    TEXT_DIM
                } else {
                    ACCENT
                };
                let speed_text = RichText::new(format!("{}×", format_speed(st.speed)))
                    .size(12.0)
                    .color(speed_color);
                // 只留一个按钮，菜单由 main 弹原生浮窗（speed_menu.rs）。
                // 这里不用 ComboBox：它的下拉层是 egui 画的，从底栏往上
                // 弹会压进画面区，被 mpv 的子窗口整块吞掉，点了看不见。
                // 固定 46×22：窄于它 "1.00×" 会被挤换行。
                let btn = ui.add(
                    egui::Button::new(speed_text)
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(theme::R_CTRL))
                        .min_size(egui::vec2(46.0, 22.0)),
                );
                if btn.clicked() {
                    actions.push(UiAction::ToggleSpeedMenu {
                        at: btn.rect.right_top(),
                        btn: btn.rect,
                    });
                }
                btn.on_hover_text("播放速度：[ / ] 逐级调整，0 恢复 1×（仅在未输入文字时）");
            }
            // 音量组（喇叭 + 滑块）和倍速之间留宽一点：
            // 右边这两个是「改东西」的控件，挤在一起容易点错
            volume_group(ui, st, actions, VOL_SPEED_GAP);
        });
    });
    center_anchor(ui, "controls_center_cluster", row.response.rect, |ui| {
        center_cluster(ui, st, actions);
    });
}

/// 拉流速度那行小字：字节/秒 → 好读的 KB/s、MB/s。
/// 数字比单位更值得看，所以小数位只留一位，宽度不会跳。
fn live_speed_text(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 {
        format!("↓ {:.1} MB/s", bps / 1024.0 / 1024.0)
    } else if bps >= 1024.0 {
        format!("↓ {:.0} KB/s", bps / 1024.0)
    } else {
        format!("↓ {:.0} B/s", bps)
    }
}

/// 直播栏：LIVE 标记 + 频道名 + 已看时长 + 停止直播 + 音量。
///
/// 直播没有总长、不能拖、也不该给倍速：改了速度和源的时间轴对不上，
/// 只会越积越多缓冲，看着像卡死。
fn live_controls(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    // 顶上先占一条静止轨道：直播没有总长，画不出「播到哪了」，
    // 只表示「正在播」。它同时也把下面这行按钮顶到和视频栏完全相同的高度——
    // 之前直播栏只画按钮，省掉这一带，按钮行就贴着栏顶往上跑。
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), PROGRESS_ROW_H),
        egui::Sense::hover(),
    );
    let rail = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 6.0));
    let painter = ui.painter();
    painter.rect_filled(rail, CornerRadius::same(theme::R_TINY), theme::RAIL);
    painter.rect_filled(
        egui::Rect::from_min_size(rail.left_top(), egui::vec2(56.0, rail.height())),
        CornerRadius::same(theme::R_TINY),
        ACCENT_DEEP,
    );
    ui.add_space(4.0);
    let row = ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
        ui.painter().circle_filled(dot.center(), 3.6, DANGER);
        ui.label(RichText::new("LIVE").size(12.0).color(DANGER).strong());
        if let Some(title) = &st.live_title {
            if !title.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(title).size(11.0).color(TEXT_DIM))
                        .truncate(),
                );
            }
        }
        // 左下角这行速度：本机中转每秒真的搬回来多少字节。
        // 卡的时候先看它——数字塌下去就是源/网络不行，和播放器无关。
        if st.live_bps > 0.0 {
            ui.add_space(8.0);
            let slow = st.live_bps < 300.0 * 1024.0;
            ui.label(
                RichText::new(live_speed_text(st.live_bps))
                    .monospace()
                    .size(11.0)
                    .color(if slow { DANGER } else { TEXT_FAINT }),
            )
            .on_hover_text("这条直播本机中转的实时拉流速度");
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(theme::ghost_button("停止直播"))
                .on_hover_text("断开这场直播，回到普通播放")
                .clicked()
            {
                actions.push(UiAction::LiveStop);
            }
            volume_group(ui, st, actions, 8.0);
        });
    });
    center_anchor(ui, "controls_live_cluster", row.response.rect, |ui| {
        // 播放/暂停放在整条栏的正中（和视频栏的播放键同一个位置），
        // 右边只留「已看」时长。直播没有分母，所以不画总时长。
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            if play_button(ui, st.paused)
                .on_hover_text(if st.paused { "继续播放" } else { "暂停" })
                .clicked()
            {
                actions.push(UiAction::TogglePlay);
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!("已看 {}", crate::hms(st.position)))
                    .monospace()
                    .size(12.0)
                    .color(TEXT_DIM),
            );
        });
    });
}

/// 音乐栏：当前这首歌的播放/暂停 + 时长；生成中就直接显示进度。
///
/// 这里只动音乐这边的东西，不会去碰视频那条音轨——以前通栏的播放键在音乐视图里
/// 按下去，动的其实是背景视频的音频。
/// 音乐栏：封面、歌名、状态/时长、进度条、播放/暂停，全在这一条里。
///
/// 封面、标题、时长、进度都从生成视图搬过来了——那里不再重复画一遍，
/// 底栏就是这首歌唯一的显示与控制处。只动音乐这边，不碰视频那条音轨。
fn music_controls(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    let song = st.music_sel.and_then(|i| st.music_songs.get(i));
    let working = song.is_some_and(|s| {
        matches!(s.status.as_str(), "running" | "queued" | "created")
    });
    // 进度：生成中走服务端那份，播歌时走播放位置；都没有就空着不画
    let frac = if working {
        st.music_progress.map(|f| f.clamp(0.0, 1.0))
    } else if st.music_playing && st.duration > 0.5 {
        Some((st.position / st.duration).clamp(0.0, 1.0) as f32)
    } else {
        None
    };
    // 细条只有 4px，但命中区给 14px：看着细，鼠标好抓、也能拖
    let seekable = st.music_playing && st.duration > 0.5;
    let (track, drag) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 14.0),
        if seekable {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::hover()
        },
    );
    let rail = egui::Rect::from_center_size(
        track.center(),
        egui::vec2(track.width(), if drag.hovered() { 6.0 } else { 4.0 }),
    );
    ui.painter()
        .rect_filled(rail, CornerRadius::same(theme::R_TINY), SURFACE_HI);
    if let Some(f) = frac {
        let mut fill = rail;
        fill.set_width(rail.width() * f);
        ui.painter()
            .rect_filled(fill, CornerRadius::same(theme::R_TINY), ACCENT);
    }
    // 点击/拖动 = 把播放位置挪到这儿。拖动发 preview（允许节流和关键帧快速定位），
    // 松手补一次 final 精确落点，否则可能停在倒数第二个预览位置
    if seekable {
        let drag = drag.on_hover_cursor(egui::CursorIcon::PointingHand);
        if drag.dragged() || drag.drag_stopped() || drag.clicked() {
            if let Some(pos) = drag.hover_pos().or_else(|| drag.interact_pointer_pos()) {
                let f = ((pos.x - rail.left()) / rail.width()).clamp(0.0, 1.0) as f64;
                let t = f * st.duration;
                if drag.drag_stopped() {
                    actions.push(UiAction::SeekFinal(t));
                } else if drag.dragged() {
                    actions.push(UiAction::SeekPreview(t));
                } else {
                    actions.push(UiAction::Seek(t));
                }
            } else if drag.drag_stopped() {
                actions.push(UiAction::SeekFinal(st.position.clamp(0.0, st.duration)));
            }
        }
    }
    // 和视频/直播栏同一条进度行高度 + 同一段 4px 间隔：
    // 三套栏的总高都是「14 + 4 + 22 + 内边距」，切页签时底栏不会上下跳。
    ui.add_space(4.0);
    let row = ui.horizontal(|ui| {
        // 封面缩到一行高：和三套控制栏统一在同一根 22px 的按钮行上。
        // 之前这里放 44px 封面 + 两行文字，整条栏比视频/直播高出 20px，
        // 切换页签时底栏会跳一下。
        if let Some(tex) = &st.music_cover {
            ui.add(
                egui::Image::new((tex.id(), egui::vec2(22.0, 22.0)))
                    .corner_radius(CornerRadius::same(theme::R_TINY)),
            );
        } else {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme::R_TINY), SURFACE_HI);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "♪",
                egui::FontId::proportional(12.0),
                TEXT_FAINT,
            );
        }
        ui.add_space(6.0);
        // 一首歌的信息压成一行：歌名（亮）+ 状态/时长（暗）。
        // 字数多了靠 truncate 收尾，高度不会跟着变。
        match song {
            Some(s) => {
                let room = (ui.available_width() - 190.0).max(90.0);
                ui.set_max_width(room);
                let title = if st.music_stem.is_empty() {
                    s.label()
                } else {
                    format!("{} · {}", s.label(), st.music_stem)
                };
                ui.add(
                    egui::Label::new(RichText::new(title).size(12.0).strong().color(TEXT))
                        .truncate(),
                );
                let sub = if working {
                    let stage = if st.music_stage.is_empty() {
                        "生成中".to_string()
                    } else {
                        st.music_stage.clone()
                    };
                    format!("{} · {}", stage, crate::hms(st.music_secs))
                } else {
                    let state = match s.status.as_str() {
                        "complete" => "已生成",
                        "failed" => "生成失败",
                        "stopped" => "已停止",
                        "paused" => "已暂停",
                        _ => "",
                    };
                    let total = s.seconds.max(s.duration).max(1.0);
                    if state.is_empty() {
                        crate::hms(total)
                    } else {
                        format!("{} · {}", state, crate::hms(total))
                    }
                };
                let color = if s.status == "failed" { DANGER } else { TEXT_FAINT };
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new(sub).size(10.5).color(color)).truncate());
            }
            None => {
                ui.label(RichText::new("曲库里还没选歌").size(11.0).color(TEXT_FAINT));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            volume_group(ui, st, actions, 4.0);
            ui.add_space(4.0);
            // 循环方式：顺序 → 单曲 → 列表，点一下换一个
            let (text, hint, on) = match st.music_repeat {
                MusicRepeat::Off => ("顺序", "顺序播放：一首接一首，到最后一首就停", false),
                MusicRepeat::One => ("单曲", "单曲循环：这首放完从头再来", true),
                MusicRepeat::All => ("列表", "列表循环：最后一首放完回到第一首", true),
            };
            let btn = egui::Button::new(
                RichText::new(text)
                    .size(10.0)
                    .color(if on { ACCENT } else { TEXT_DIM }),
            )
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(theme::R_CTRL));
            if ui.add(btn).on_hover_text(hint).clicked() {
                actions.push(UiAction::MusicRepeatCycle);
            }
        });
    });
    // 中间那组和视频栏完全同一套对齐：直接把按钮行的矩形交给 center_anchor，
    // 播放键的垂直位置、相对底边的距离都和视频/直播一致。
    // 以前递了一个「高 28、以行中心为中心」的矩形，比行高出 3px，切页签时会看得出来。
    let band = row.response.rect;
    center_anchor(ui, "controls_music_cluster", band, |ui| {
        // 还没选歌 / 正在生成：按钮照样画出来，位置不跳。
        // 没歌时按下去不说话，只提示先选一首；生成中就是还没音频，先不给按。
        let ready = song.is_some() && !working;
        let Some(idx) = st.music_sel.filter(|_| ready) else {
            ui.horizontal(|ui| {
                play_button(ui, true).on_hover_text(if working {
                    "还在生成，完成后就能播"
                } else {
                    "先在左边曲库选一首歌"
                });
            });
            return;
        };
        let Some(_song) = song else {
            return;
        };
        ui.horizontal(|ui| {
            // 正在播这首才算「暂停过」；播完了也显示 ▶（再按从头播）；停在别的媒体上时按钮仍是 ▶
            let paused = !st.music_playing || st.paused || st.music_ended;
            if play_button(ui, paused)
                .on_hover_text("播放/暂停这首")
                .clicked()
            {
                actions.push(UiAction::MusicPlay(idx));
            }
            let pos = if st.music_playing { st.position } else { 0.0 };
            let total = if st.music_playing && st.duration > 0.5 {
                st.duration
            } else {
                _song.seconds.max(_song.duration).max(1.0)
            };
            ui.label(RichText::new(crate::hms(pos)).monospace().size(13.0).color(TEXT));
            ui.label(RichText::new("/").size(12.0).color(TEXT_FAINT));
            ui.label(
                RichText::new(crate::hms(total))
                    .monospace()
                    .size(13.0)
                    .color(TEXT_FAINT),
            );
        });
    });
}

/// 把中间那组按钮钉在控制栏正中（不占布局空间）
fn center_anchor(
    ui: &mut egui::Ui,
    id: &str,
    row: egui::Rect,
    add: impl FnOnce(&mut egui::Ui),
) {
    // 纵向偏移按按钮行自己的底边算（不是写死的内边距），
    // 栏变高时中间这组仍然和右侧控件同一条中线。
    // 想垂直居中的调用方传一个「以目标中线为中心、高 28」的矩形即可。
    let off_y = row.bottom() - ui.ctx().viewport_rect().bottom();
    egui::Area::new(egui::Id::unique(id))
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, off_y))
        .order(egui::Order::Middle)
        .show(ui.ctx(), add);
}

/// 控制栏正中那一组：播放 / 暂停 + 时间码。
///
/// 以前这一组在左下角，右下角是音量那一堆。现在整组挪到控制栏正中，
/// 用浮层画（见 draw 里的 Area），所以单独抽成一个函数。
fn center_cluster(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    // 横着排：播放键在左，时间码在右。
    // 竖排的话整组会撑到进度条上面去。
    ui.horizontal(|ui| {
        // 播放/暂停：只画图形（中文系统字体里没有 ▶/⏸ 这些字形，
        // 塞字符会变成豆腐块，所以三角和双竖线直接画出来）
        // 没打开媒体时固定显示 ▶（原来沿用 paused=false，空窗口上会画成暂停双竖线）
        let show_paused = st.paused || (st.live_title.is_none() && !st.has_media);
        if play_button(ui, show_paused)
            .on_hover_text("播放/暂停 (空格)")
            .clicked()
        {
            actions.push(UiAction::TogglePlay);
        }

        // 时间码：当前时间亮、总时长暗，眼睛先抓“播到哪了”。
        // 直播没有总时长，写 0:00:00 只会让人以为卡住了。
        if st.live_title.is_some() {
            ui.label(RichText::new(crate::i18n::tr("直播中")).size(13.0).color(ACCENT));
            if let Some(title) = &st.live_title {
                if !title.is_empty() {
                    ui.label(RichText::new(title).size(11.0).color(TEXT_FAINT));
                }
            }
            // 直播没有进度可拖，这里放个「停止直播」比让人去右键找更直接
            if ui.add(theme::ghost_button(crate::i18n::tr("停止直播"))).clicked() {
                actions.push(UiAction::LiveStop);
            }
        } else if !st.has_media {
            // 空窗口不摆 00:00:00 / 00:00:00，换成一句状态
            let msg = if st.playlist_tab == 1 { "直播未开始" } else { "未打开文件" };
            ui.label(RichText::new(msg).size(12.0).color(TEXT_FAINT));
        } else {
            ui.label(
                RichText::new(crate::hms(st.position))
                    .monospace()
                    .size(13.0)
                    .color(TEXT),
            );
            ui.label(RichText::new("/").size(12.0).color(TEXT_FAINT));
            ui.label(
                RichText::new(crate::hms(st.duration))
                    .monospace()
                    .size(13.0)
                    .color(TEXT_FAINT),
            );
        }
    });
}

/// 控制栏的播放 / 暂停：强调色圆角块 + 白色图形，不带文字。
///
/// 为什么画而不是写字符：中文系统字体的回退链里没有 `▶`/`⏸`，
/// 直接放字符会变成豆腐块或者被别的字体替换成大小不一致的图标。
fn play_button(ui: &mut egui::Ui, paused: bool) -> egui::Response {
    let size = egui::vec2(44.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let c = rect.center();
    let p = ui.painter();
    let down = resp.is_pointer_button_down_on();
    let fill = if down {
        theme::ACCENT_DEEP
    } else if resp.hovered() {
        // 悬停提亮一档，不用换描边也有「能按下去」的反馈
        Color32::from_rgb(96, 170, 255)
    } else {
        theme::ACCENT
    };
    p.rect_filled(rect, CornerRadius::same(theme::R_CTRL), fill);
    if resp.hovered() && !down {
        // 只提亮一点点：整块变白会看不出这是主按钮
        p.rect_filled(
            rect,
            CornerRadius::same(theme::R_CTRL),
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 20),
        );
    }
    let fg = theme::TEXT;
    if paused {
        // ▶：底边 11、高 13，重心往右挪 1px 才看着居中
        p.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(c.x - 4.5, c.y - 6.5),
                egui::pos2(c.x - 4.5, c.y + 6.5),
                egui::pos2(c.x + 6.5, c.y),
            ],
            fg,
            Stroke::NONE,
        ));
    } else {
        // ⏸：两条 3px 竖线，间距 6px
        for dx in [-3.0_f32, 3.0] {
            p.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(c.x + dx - 1.5, c.y - 6.5),
                    egui::pos2(c.x + dx + 1.5, c.y + 6.5),
                ),
                CornerRadius::same(theme::R_TINY),
                fg,
            );
        }
    }
    resp
}

/// 自绘标题栏按钮的图标种类。
#[derive(Clone, Copy, PartialEq, Eq)]
enum WinIcon {
    /// 设置（三条横线：最通用的「菜单」符号，比齿轮好认也好画）。
    /// 设置入口已挪到左上角品牌名，这枚图标暂时没有按钮挂它。
    #[allow(dead_code)]
    Menu,
    Min,
    Max,
    /// 已最大化时的「还原」
    Restore,
    /// 进入全屏（四角朝外）
    Full,
    /// 退出全屏（四角朝内）
    ExitFull,
    /// 关闭
    Close,
}

/// 顶栏品牌名：逐个字母摆放，但**按墨迹边缘算间隙**。
///
/// 比例字体里 b / P / l 的字形宽窄不同、两侧留白也各算各的，整串交给 egui
/// 排版时肉眼看到的就是「字距忽紧忽松」。这里拿字体真实的 ink 范围（x_min /
/// x_max），让相邻字母的墨迹之间永远隔同样的 `gap`，间隙才是均匀的。
///
/// 拿不到字体度量时退回「等距网格」：每个字母占同样宽的格子并居中。
fn brand_name(
    ui: &mut egui::Ui,
    text: &str,
    size: f32,
    color: egui::Color32,
) -> egui::Response {
    let font = egui::FontId::new(size, crate::fonts::brand_family());
    let galleys: Vec<_> = text
        .chars()
        .map(|c| {
            ui.painter()
                .layout_no_wrap(c.to_string(), font.clone(), color)
        })
        .collect();
    let gap = (size * 0.11).max(1.0);
    let line_h = size + 2.0;

    // 每个字符的墨迹左右边界（已换算成点）；拿不到字体就 None
    let ink: Option<Vec<(f32, f32)>> = crate::fonts::brand_face_bytes()
        .or_else(crate::fonts::default_proportional_face)
        .and_then(|bytes| {
            let face = ttf_parser::Face::parse(bytes, 0).ok()?;
            let s = size / face.units_per_em() as f32;
            let mut v = Vec::with_capacity(text.chars().count());
            for c in text.chars() {
                let bb = face.glyph_bounding_box(face.glyph_index(c)?)?;
                v.push((bb.x_min as f32 * s, bb.x_max as f32 * s));
            }
            Some(v)
        });

    let resp;
    if let Some(ink) = ink {
        let total = ink.iter().map(|(l, r)| r - l).sum::<f32>()
            + gap * galleys.len().saturating_sub(1) as f32;
        let (rect, r) = ui.allocate_exact_size(
            egui::vec2(total.ceil() + 12.0, line_h),
            egui::Sense::click(),
        );
        let mut x = rect.left();
        for (i, g) in galleys.iter().enumerate() {
            // 让这个字母的墨迹左缘正好落在 x 上：笔位往左退掉自身的 x_min
            let pen = x - ink[i].0;
            let by = rect.center().y - g.size().y * 0.5;
            ui.painter().galley(egui::pos2(pen, by), g.clone(), color);
            x += (ink[i].1 - ink[i].0) + gap;
        }
        resp = r;
    } else {
        // 没有度量：所有字母放进等宽格子居中，至少看上去是一列排开的
        let step = galleys.iter().map(|g| g.size().x).fold(0.0f32, f32::max) + gap;
        let (rect, r) = ui.allocate_exact_size(
            egui::vec2(step * galleys.len() as f32 + 12.0, line_h),
            egui::Sense::click(),
        );
        for (i, g) in galleys.iter().enumerate() {
            let w = g.size().x;
            let cx = rect.left() + step * i as f32 + (step - gap - w) * 0.5;
            let by = rect.center().y - g.size().y * 0.5;
            ui.painter().galley(egui::pos2(cx, by), g.clone(), color);
        }
        resp = r;
    }
    // 右侧一枚小三角：暗示「点这里会往下拉出菜单」，比下划线安静
    {
        let c = egui::pos2(resp.rect.right() - 6.0, resp.rect.center().y + 0.5);
        let col = if resp.hovered() { ACCENT } else { TEXT_FAINT };
        let s = Stroke::new(1.2, col);
        ui.painter()
            .line_segment([egui::pos2(c.x - 3.5, c.y - 2.0), egui::pos2(c.x, c.y + 1.5)], s);
        ui.painter()
            .line_segment([egui::pos2(c.x, c.y + 1.5), egui::pos2(c.x + 3.5, c.y - 2.0)], s);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// 一个窗口按钮：40 × TOPBAR_H，关闭 46 —— 和 Windows 11 标题栏按钮同尺寸，
/// 用户不用重新学位置；悬停只换底色，没有动效。
fn window_button(ui: &mut egui::Ui, icon: WinIcon, on: bool, hint: &str) -> egui::Response {
    let w = if icon == WinIcon::Close { 46.0 } else { 40.0 };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, TOPBAR_H), egui::Sense::click());
    let hot = resp.hovered();
    let bg = if icon == WinIcon::Close && hot {
        Color32::from_rgb(196, 43, 28)
    } else if on {
        ACCENT_DEEP
    } else if hot {
        SURFACE
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
    }
    let color = if on || (icon == WinIcon::Close && hot) {
        Color32::WHITE
    } else if hot {
        TEXT
    } else {
        TEXT_DIM
    };
    paint_win_icon(ui.painter(), rect.center(), icon, color);
    resp.on_hover_text(hint)
}

/// 文字按钮（和窗口按钮同高）：置顶这种状态型按钮，写字比画图标省事，
// 也不会有“这图标到底是啥”的问题。开着淡强调色底 + 强调色字，关着灰字、
// 悬停出浅底；宽度固定，开关切换时按钮组不跳。
fn text_button(ui: &mut egui::Ui, text: &str, on: bool, hint: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(52.0, TOPBAR_H), egui::Sense::click());
    let hot = resp.hovered();
    // 钉住时铺一层淡强调色底 + 强调色字：只把字染蓝在深色顶栏上不够显眼，
    // 又不铺满整格实心色，保持和旁边窗口按钮同一档的安静。
    let bg = if on {
        Color32::from_rgba_unmultiplied(76, 154, 255, if hot { 56 } else { 34 })
    } else if hot {
        SURFACE
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
    }
    let fg = if on {
        ACCENT
    } else if hot {
        TEXT
    } else {
        TEXT_DIM
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        FontId::proportional(11.5),
        fg,
    );
    resp.on_hover_text(hint)
}

/// 图标只用 1 点线画，和系统标题栏一样轻；每枚都控制在 12 × 12 点以内。
fn paint_win_icon(p: &egui::Painter, c: egui::Pos2, icon: WinIcon, color: Color32) {
    let s = Stroke::new(1.0, color);
    let at = |dx: f32, dy: f32| egui::pos2(c.x + dx, c.y + dy);
    let seg = |a: egui::Pos2, b: egui::Pos2| p.line_segment([a, b], s);
    match icon {
        WinIcon::Min => {
            seg(at(-5.0, 0.0), at(5.0, 0.0));
        }
        WinIcon::Max | WinIcon::Restore => {
            p.rect_stroke(
                egui::Rect::from_center_size(c, egui::vec2(10.0, 10.0)),
                CornerRadius::ZERO,
                s,
                egui::StrokeKind::Inside,
            );
        }
        WinIcon::Close => {
            seg(at(-5.0, -5.0), at(5.0, 5.0));
            seg(at(-5.0, 5.0), at(5.0, -5.0));
        }
        WinIcon::Menu => {
            // 三条等宽短线：设置菜单的通用符号，任何字号下都清楚
            for dy in [-4.5_f32, 0.0, 4.5] {
                seg(at(-7.0, dy), at(7.0, dy));
            }
        }
        WinIcon::Full => {
            seg(at(-6.0, -6.0), at(-6.0, -2.0));
            seg(at(-6.0, -6.0), at(-2.0, -6.0));
            seg(at(6.0, -6.0), at(6.0, -2.0));
            seg(at(6.0, -6.0), at(2.0, -6.0));
            seg(at(-6.0, 6.0), at(-6.0, 2.0));
            seg(at(-6.0, 6.0), at(-2.0, 6.0));
            seg(at(6.0, 6.0), at(6.0, 2.0));
            seg(at(6.0, 6.0), at(2.0, 6.0));
        }
        WinIcon::ExitFull => {
            // 拐点在内侧：视觉上「往里收」
            seg(at(-6.0, -2.0), at(-2.0, -2.0));
            seg(at(-2.0, -2.0), at(-2.0, -6.0));
            seg(at(6.0, -2.0), at(2.0, -2.0));
            seg(at(2.0, -2.0), at(2.0, -6.0));
            seg(at(-6.0, 2.0), at(-2.0, 2.0));
            seg(at(-2.0, 2.0), at(-2.0, 6.0));
            seg(at(6.0, 2.0), at(2.0, 2.0));
            seg(at(2.0, 2.0), at(2.0, 6.0));
        }
    }
}

/// 无边框窗口的 8 个拖边抓取区（4 边 + 4 角），4 点厚。
///
/// 只是不可见的交互条：放在 Foreground 层，压在视频、字幕表、设置弹层之上；
/// 最大化时不挂，否则整窗都在拖边。
///
/// Windows 上按下后不交给系统的模态缩放循环（`BeginResize` 会卡住整个事件
/// 循环，拖边时画面不重画、露出一圈黑），而是交给 `win_resize`：主循环每帧
/// 读鼠标位置摆窗口，窗口跟着鼠标走、画面同步重画。
fn window_resize_edges(ctx: &egui::Context, min_inner: egui::Vec2) {
    let maxed = ctx.input(|i| i.viewport().maximized).unwrap_or(false);
    if maxed {
        return;
    }
    let screen = ctx.content_rect();
    let t = 4.0;
    let br = screen.right_bottom();
    let (l, r, tp, bt) = (screen.left(), br.x, screen.top(), br.y);
    use egui::ResizeDirection as D;
    let spots: [(D, egui::Rect, egui::CursorIcon); 8] = [
        (
            D::North,
            egui::Rect::from_min_max(egui::pos2(l + t, tp), egui::pos2(r - t, tp + t)),
            egui::CursorIcon::ResizeNorth,
        ),
        (
            D::South,
            egui::Rect::from_min_max(egui::pos2(l + t, bt - t), egui::pos2(r - t, bt)),
            egui::CursorIcon::ResizeSouth,
        ),
        (
            D::West,
            egui::Rect::from_min_max(egui::pos2(l, tp + t), egui::pos2(l + t, bt - t)),
            egui::CursorIcon::ResizeWest,
        ),
        (
            D::East,
            egui::Rect::from_min_max(egui::pos2(r - t, tp + t), egui::pos2(r, bt - t)),
            egui::CursorIcon::ResizeEast,
        ),
        (
            D::NorthWest,
            egui::Rect::from_min_max(egui::pos2(l, tp), egui::pos2(l + t, tp + t)),
            egui::CursorIcon::ResizeNorthWest,
        ),
        (
            D::NorthEast,
            egui::Rect::from_min_max(egui::pos2(r - t, tp), egui::pos2(r, tp + t)),
            egui::CursorIcon::ResizeNorthEast,
        ),
        (
            D::SouthWest,
            egui::Rect::from_min_max(egui::pos2(l, bt - t), egui::pos2(l + t, bt)),
            egui::CursorIcon::ResizeSouthWest,
        ),
        (
            D::SouthEast,
            egui::Rect::from_min_max(egui::pos2(r - t, bt - t), egui::pos2(r, bt)),
            egui::CursorIcon::ResizeSouthEast,
        ),
    ];
    // 拖边期间指针常常滑到窗口外（或者贴在边上），egui 的 hover 会掉；
    // 这时候按「正在拖的那条边」继续挂缩放光标，手感和系统拖边一致。
    #[cfg(windows)]
    let active_dir = crate::win_resize::active_dir();
    egui::Area::new(egui::Id::unique("resize_edges"))
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            for (i, (dir, rect, icon)) in spots.iter().enumerate() {
                let resp = ui.interact(
                    *rect,
                    egui::Id::unique("resize_edge").with(i),
                    egui::Sense::drag(),
                );
                #[cfg(windows)]
                let dragging_this = active_dir.is_some_and(|d| d == resize_dir(*dir));
                #[cfg(not(windows))]
                let dragging_this = false;
                if resp.hovered() || dragging_this {
                    ctx.set_cursor_icon(*icon);
                }
                if resp.drag_started() {
                    #[cfg(windows)]
                    {
                        // 下限和 MinInnerSize 同源，只是换成物理像素交给 win_resize
                        let ppp = ctx.pixels_per_point();
                        crate::win_resize::begin(
                            resize_dir(*dir),
                            (min_inner.x * ppp, min_inner.y * ppp),
                        );
                    }
                    #[cfg(not(windows))]
                    ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(*dir));
                }
            }
        });
}

/// egui 的缩放方向 → win_resize 的方向。
#[cfg(windows)]
fn resize_dir(d: egui::ResizeDirection) -> crate::win_resize::Dir {
    use egui::ResizeDirection as D;
    use crate::win_resize::Dir;
    match d {
        D::North => Dir::North,
        D::South => Dir::South,
        D::East => Dir::East,
        D::West => Dir::West,
        D::NorthEast => Dir::NorthEast,
        D::NorthWest => Dir::NorthWest,
        D::SouthEast => Dir::SouthEast,
        D::SouthWest => Dir::SouthWest,
    }
}

/// 卡片上的小按钮：10.5px 字、18 高，比 ghost_button 矮一截——
/// 一屏能多放两条卡片，操作行也不显得笨重。
fn tiny_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).size(10.5).color(TEXT_DIM))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(theme::R_CTRL))
        .min_size(egui::vec2(0.0, 18.0))
}

/// 侧栏标签：文字 + 计数，选中时一条 2px 强调色下划线。
/// 比三颗胶囊按钮轻——侧栏里最该抢眼的应该是列表内容本身。
fn sidebar_tab(
    ui: &mut egui::Ui,
    label: &str,
    count: usize,
    on: bool,
    font_size: f32,
) -> egui::Response {
    let text = format!("{label} {count}");
    let size_galley = ui.painter().layout_no_wrap(
        text.clone(),
        FontId::proportional(font_size),
        TEXT,
    );
    // 字号大一点时左右留白跟着放宽，否则字会贴到边上
    let pad = if font_size > 12.0 { 18.0 } else { 16.0 };
    let size = egui::vec2(size_galley.size().x + pad, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let hot = resp.hovered();
    if ui.is_rect_visible(rect) {
        let fg = if on {
            TEXT
        } else if hot {
            TEXT
        } else {
            TEXT_DIM
        };
        let galley = ui
            .painter()
            .layout_no_wrap(text, FontId::proportional(font_size), fg);
        let pos = rect.center() - galley.size() / 2.0 - egui::vec2(0.0, 1.0);
        ui.painter().galley(pos, galley, fg);
        if on || hot {
            let w = if on { 20.0 } else { 12.0 };
            ui.painter().rect_filled(
                egui::Rect::from_center_size(
                    egui::pos2(rect.center().x, rect.bottom() - 1.0),
                    egui::vec2(w, 2.0),
                ),
                CornerRadius::same(theme::R_TINY),
                if on { ACCENT } else { ACCENT.gamma_multiply(0.45) },
            );
        }
    }
    resp
}

/// 队列用扩展名分「视频 / 音频」两页：同一份列表，只是视图过滤。
///
/// 不按 mpv 的探测结果分：探测要等文件打开，列表刚加进来时还没结果，
/// 会出现「先出现在视频页、播一下跳到音频页」的闪动。
pub(crate) fn is_audio_name(name: &str) -> bool {
    let ext = std::path::Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "mp3" | "wav" | "m4a" | "aac" | "flac" | "ogg" | "opus" | "wma" | "aif" | "aiff"
            | "ape" | "amr"
    )
}

/// 视频或音频队列的一页。`audio` 只决定过滤哪一半，操作都作用在原下标上。
fn media_list(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    let shown: usize;
    // 音频文件也在这一页：行首的 ♪ 就是区分标记（以前它们单独占一个页签）。
    let indices: Vec<usize> = (0..st.playlist.len()).collect();
    shown = indices.len();
    // 可选文本已在 theme::apply 里全局关掉（否则整屏标签都是 I 形光标）
    egui::ScrollArea::vertical().show(ui, |ui| {
        // 每张卡占的矩形（拖动排序时用来判断落点）
        let mut rects: Vec<(usize, egui::Rect)> = Vec::new();
        for &i in indices.iter() {
            let (name, is_cur) = &st.playlist[i];
            // 整张卡的矩形（内容画完才知道）；右键判定用它——不能给卡片加
            // Sense::click 占位，否则会比内部按钮后注册、把左键全抢走。
            let mut card_rect = egui::Rect::NOTHING;
            let mut card_top = 0.0f32;
            let card_frame = egui::Frame::new()
                .fill(if *is_cur {
                    ROW_CUR
                } else if st.playlist_drag == Some(i) {
                    // 被拎起来的那张：底色提一档，光靠一圈描边不够显眼
                    SURFACE_HI
                } else {
                    SURFACE
                })
                // 当前播放那张：只靠底色（ROW_CUR）和标题的强调色区分。
                // 原来还套一圈蓝色描边，三种提示叠在一张卡上，看着太吵。
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(theme::R_CTRL))
                .inner_margin(egui::Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    // 卡片铺满侧栏宽度：进度条需要完整的一条轨道
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
                    card_top = ui.min_rect().top();
                    // 第一行：标题（点一下播放）+ 右侧任务状态胶囊。
                    // 状态、进度不再各自占一行——卡片高度就是空间，
                    // 挤成一行后一屏能多看几条。
                    let task = st.playlist_tasks.get(i).and_then(|t| t.as_ref());
                    ui.horizontal(|ui| {
                        let status_w = if task.is_some() { 96.0 } else { 0.0 };
                        let w = (ui.available_width() - status_w).max(60.0);
                        // 音频文件在标题前加 ♪：和视频混在一页里也能一眼认出，
                        // 悬停仍显示完整文件名。
                        let label = if is_audio_name(name) {
                            format!("♪ {name}")
                        } else {
                            name.clone()
                        };
                        let text = if *is_cur {
                            RichText::new(&label).size(12.0).color(ACCENT).strong()
                        } else {
                            RichText::new(&label).size(12.0).color(TEXT)
                        };
                        let title = ui.allocate_ui_with_layout(
                            egui::vec2(w, 18.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.set_max_width(w);
                                ui.add(egui::Label::new(text).truncate().sense(egui::Sense::click()))
                            },
                        );
                        let title_resp = title
                            .inner
                            .on_hover_text(name)
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if title_resp.clicked() {
                            actions.push(UiAction::PlayIndex(i));
                        }
                        if let Some(t) = task {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let color = if t.failed {
                                    DANGER
                                } else if t.active || *is_cur {
                                    ACCENT
                                } else {
                                    TEXT_DIM
                                };
                                let label = if t.active {
                                    format!("{} {}%", t.label, (t.progress * 100.0).round() as i32)
                                } else {
                                    t.label.clone()
                                };
                                theme::chip(ui, label, color, color.gamma_multiply(0.14));
                            });
                        }
                    });
                    // 第二行：这一条最关键的信息压成一条，用 · 分隔、超宽截断，
                    // 悬停能看全文。顺序按「丢了最可惜」排：先阶段/错误，
                    // 再句数时长、成品文件名，最后才是字幕（标题里已有片名）。
                    let mut parts: Vec<(String, Color32)> = Vec::new();
                    if let Some(t) = task {
                        if t.active && !t.stage.is_empty() {
                            parts.push((t.stage.clone(), TEXT_FAINT));
                        }
                        if !t.error.is_empty() {
                            parts.push((t.error.clone(), DANGER));
                        }
                        if !t.meta.is_empty() {
                            parts.push((t.meta.clone(), TEXT_FAINT));
                        }
                        if !t.saved_name.is_empty() {
                            parts.push((
                                format!("{}：{}", crate::i18n::tr("已保存"), t.saved_name),
                                OK,
                            ));
                        }
                    }
                    if let Some(sub) = st.playlist_subs.get(i).and_then(|s| s.as_ref()) {
                        let subname = std::path::Path::new(sub)
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string();
                        parts.push((
                            format!("{}：{subname}", crate::i18n::tr("字幕")),
                            TEXT_FAINT,
                        ));
                    }
                    if !parts.is_empty() {
                        // 一条多色文本：错误红、成品绿、其余灰；超宽截断
                        let font = FontId::proportional(10.0);
                        let mut job = egui::text::LayoutJob::default();
                        for (k, (t, c)) in parts.iter().enumerate() {
                            if k > 0 {
                                job.append(
                                    " · ",
                                    0.0,
                                    egui::TextFormat {
                                        font_id: font.clone(),
                                        color: TEXT_FAINT,
                                        ..Default::default()
                                    },
                                );
                            }
                            job.append(
                                t,
                                0.0,
                                egui::TextFormat {
                                    font_id: font.clone(),
                                    color: *c,
                                    ..Default::default()
                                },
                            );
                        }
                        job.wrap =
                            egui::text::TextWrapping::truncate_at_width(ui.available_width());
                        let mut all = parts
                            .iter()
                            .map(|(t, _)| t.as_str())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        // 产物全路径放进悬停：卡面上只留文件名，路径太长
                        if let Some(t) = task {
                            if !t.saved_path.is_empty() {
                                all.push('\n');
                                all.push_str(&t.saved_path);
                            }
                        }
                        ui.add(egui::Label::new(job)).on_hover_text(all);
                    }
                    // 进行中才画细进度条：3px 够看比例，又不多吃一行高度
                    if let Some(t) = task {
                        if t.active {
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 3.0),
                                egui::Sense::hover(),
                            );
                            let painter = ui.painter();
                            painter.rect_filled(rect, CornerRadius::same(theme::R_TINY), BG);
                            let mut fill = rect;
                            fill.set_width(rect.width() * t.progress.clamp(0.0, 1.0));
                            painter.rect_filled(fill, CornerRadius::same(theme::R_TINY), ACCENT);
                        }
                    }
                    ui.add_space(2.0);
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
                    // 卡面只留「这一条正在发生什么」的按钮：取消 / 继续。
                    // 移除、上移、下移都收进右键菜单——三个小按钮和右键重复，
                    // 平时也没人点，白白占着卡片高度。
                    if let Some(t) = task {
                        if t.active || t.resumable {
                            ui.horizontal(|ui| {
                                if t.active
                                    && ui
                                        .add_enabled(!t.busy, tiny_button(crate::i18n::tr("取消任务")))
                                        .clicked()
                                {
                                    actions.push(UiAction::JobAction {
                                        job_id: t.job_id.clone(),
                                        action: "cancel".to_string(),
                                    });
                                }
                                if t.resumable
                                    && ui
                                        .add_enabled(
                                            !t.busy,
                                            tiny_button(crate::i18n::tr("继续转录"))
                                                .fill(ACCENT_DEEP)
                                                .stroke(Stroke::new(1.0, ACCENT)),
                                        )
                                        .clicked()
                                {
                                    actions.push(UiAction::JobAction {
                                        job_id: t.job_id.clone(),
                                        action: "resume".to_string(),
                                    });
                                }
                            });
                        }
                    }
                    card_rect = egui::Rect::from_min_max(
                        egui::pos2(ui.min_rect().left(), card_top),
                        ui.min_rect().max,
                    );
                    rects.push((i, card_rect));
                });
            // 描边画在整张卡的外框上（和 Frame 自己那条描边同一条线）。
            // 画在内容矩形上会变成内外两圈，拖动时尤其明显。
            let card_outer = card_frame.response.rect;
            // 正在被拖着的那张卡：描一圈强调色，说明「就是它」
            if st.playlist_drag == Some(i) {
                ui.painter().rect_stroke(
                    card_outer,
                    CornerRadius::same(theme::R_CTRL),
                    Stroke::new(1.0, ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
            // 悬停时叠一圈半亮描边：卡片是可点的一张，鼠标上来要有点回应；
            // 当前播放那条本来就是实心强调色边，不再加重。
            if ui.rect_contains_pointer(card_outer) && !*is_cur {
                ui.painter().rect_stroke(
                    card_outer,
                    CornerRadius::same(theme::R_CTRL),
                    Stroke::new(1.0, ACCENT.gamma_multiply(0.55)),
                    egui::StrokeKind::Inside,
                );
            }
            // 右键这一张卡 = 「新建转录 / 从列表移除」
            if ui.rect_contains_pointer(card_rect)
                && ui.input(|i| i.pointer.secondary_clicked())
            {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                    actions.push(UiAction::PlaylistMenu { index: i, at: p });
                }
            }
            ui.add_space(4.0);
        }
        // 拖动排序：卡片上没有手柄，按住一张卡挪到别的卡上就换位。
        // 只在同一页（视频 / 音频）里换——跨页拖过去会看不出发生了什么。
        // 这里用原始指针而不是给卡片加 Sense，避免把卡内按钮的点击抢走。
        let (pressed, down, released, pos) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
            )
        });
        if pressed {
            if let Some(p) = pos {
                if let Some((i, _)) = rects.iter().find(|(_, r)| r.contains(p)) {
                    actions.push(UiAction::PlaylistGrab(*i));
                }
            }
        }
        if let Some(from) = st.playlist_drag {
            if down {
                if let Some(p) = pos {
                    if let Some((to, _)) = rects.iter().find(|(_, r)| r.contains(p)) {
                        if *to != from {
                            actions.push(UiAction::PlaylistDrop { from, to: *to });
                        }
                    }
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
            } else if released {
                actions.push(UiAction::PlaylistDragEnd);
            }
        }
    });
    if shown == 0 {
        ui.add_space(8.0);
        ui.label(
            RichText::new("队列里还没有文件\n把视频、mp3 / wav / m4a 拖进播放器就会列在这里")
                .size(11.0)
                .color(TEXT_FAINT),
        );
    }
}

/// ACE Music 曲库：一行一首，点名字进生成视图。
///
/// 和视频卡片不同，这里没有拖动排序和任务胶囊：一首歌只有「生成中 / 已完成」
/// 两件事要看，剩下（改参数重生成、试听、取回、删）都在生成视图里做。
fn music_list(
    ui: &mut egui::Ui,
    st: &UiState,
    actions: &mut Vec<UiAction>,
    search: &mut String,
    // 改名框画在生成视图里，列表这侧只留占位保持签名一致
    _rename: &mut String,
) {
    ui.horizontal(|ui| {
        let btn = egui::Button::new(RichText::new("＋").size(15.0).color(TEXT))
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(theme::R_CTRL));
        if ui
            .add_sized([26.0, 26.0], btn)
            .on_hover_text("新写一首（打开生成视图）")
            .clicked()
        {
            actions.push(UiAction::NewMusic);
        }
        ui.label(RichText::new("新写一首").size(11.0).color(TEXT_FAINT));
    });
    ui.add_space(6.0);
    // 引擎状态压在列表顶上：没装/没启动时，用户在这儿就能看出为什么点了没反应。
    // 已经在音乐生成视图里就不重复了——那边标题行有同一条状态 + 权重提示条
    if !st.music_view {
        let engine_color = if st.music_running && st.music_weights {
            OK
        } else if st.music_installed && st.music_weights {
            WARN
        } else {
            DANGER
        };
        ui.label(RichText::new(&st.music_line).size(10.5).color(engine_color));
        ui.add_space(4.0);
    }

    // 曲库多了以后按标题/描述找，空的就不占位
    if st.music_songs.len() > 6 || !search.is_empty() {
        ui.add(
            egui::TextEdit::singleline(search)
                .desired_width(f32::INFINITY)
                .hint_text("搜曲名 / 描述"),
        );
        ui.add_space(4.0);
    }
    let needle = search.trim().to_lowercase();
    let hit = |s: &crate::music::Song| {
        needle.is_empty()
            || s.title.to_lowercase().contains(&needle)
            || s.params.to_lowercase().contains(&needle)
    };

    if st.music_songs.is_empty() {
        ui.add_space(4.0);
        ui.label(
            RichText::new("还没有生成的歌\n点上面的 ＋ 写一首，完成后会列在这里")
                .size(11.0)
                .color(TEXT_FAINT),
        );
        return;
    }
    if !needle.is_empty() && !st.music_songs.iter().any(hit) {
        ui.add_space(4.0);
        ui.label(RichText::new("没有匹配的歌").size(11.0).color(TEXT_FAINT));
        return;
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for (i, song) in st.music_songs.iter().enumerate() {
            if !hit(song) {
                continue;
            }
            let selected = st.music_view && st.music_sel == Some(i);
            let frame = egui::Frame::new()
                .fill(if selected { ROW_CUR } else { SURFACE })
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(theme::R_CTRL))
                .inner_margin(egui::Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
                    ui.horizontal(|ui| {
                        // 封面只在选中的那首上画（服务端生成一张渐变图，看一眼就知道是哪首）
                        if selected {
                            if let Some(tex) = &st.music_cover {
                                ui.add(
                                    egui::Image::new((tex.id(), egui::vec2(34.0, 34.0)))
                                        .corner_radius(CornerRadius::same(theme::R_TINY)),
                                );
                            }
                        }
                        let w = (ui.available_width() - 70.0).max(60.0);
                        let text = if selected {
                            RichText::new(song.label()).size(12.0).color(ACCENT).strong()
                        } else {
                            RichText::new(song.label()).size(12.0).color(TEXT)
                        };
                        let title = ui.allocate_ui_with_layout(
                            egui::vec2(w, 18.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.set_max_width(w);
                                ui.add(egui::Label::new(text).truncate())
                            },
                        );
                        let _ = title;
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let color = match song.status.as_str() {
                                "running" | "queued" | "created" => ACCENT,
                                "failed" => DANGER,
                                "complete" => OK,
                                _ => TEXT_DIM,
                            };
                            theme::chip(ui, song.meta(), color, color.gamma_multiply(0.14));
                            // 分过轨的卡片右上挂个「6 轨」：一眼知道这是个带分轨的工程
                            if !song.stems.is_empty() {
                                let c = Color32::from_rgb(140, 175, 255);
                                theme::chip(
                                    ui,
                                    format!("{} 轨", song.stems.len()),
                                    c,
                                    c.gamma_multiply(0.16),
                                );
                            }
                        });
                    });
                    // 第二行：描述。以前这里写「未取回音频」，可成品在服务端本来就有了，
                    // 本地这份是播放时才拿的，不该让用户操心
                    if !song.params.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&song.params).size(10.0).color(TEXT_FAINT),
                            )
                            .truncate(),
                        );
                    }
                });
            let outer = frame.response.rect;
            // 整张卡片一起接管点击：单击选中/展开，双击直接开播（常见播放器的手感）。
            // 双击那一帧 clicked() 也是真，所以先判双击。
            let row = ui
                .interact(
                    outer,
                    ui.scope_id().with(("music_song_row", i)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("{}（单击打开工程 · 双击播放整曲）", song.title));
            if row.double_clicked() {
                actions.push(UiAction::OpenMusic(i));
                actions.push(UiAction::MusicPlayMaster(i));
            } else if row.clicked() {
                actions.push(UiAction::OpenMusic(i));
            }
            // 歌相关的动作全收进右键：行上、生成视图里都不再摆按钮
            row.context_menu(|ui| {
                ui.set_min_width(120.0);
                if !song.stems.is_empty() && ui.button("多轨视图").clicked() {
                    actions.push(UiAction::MusicTracksOpen(i));
                    ui.close();
                }
                if song.has_score && ui.button("乐谱").clicked() {
                    actions.push(UiAction::MusicScoreOpen(i));
                    ui.close();
                }
                if ui.button("改名").clicked() {
                    actions.push(UiAction::MusicRenameStart(i));
                    ui.close();
                }
                if song.stem_status != "running"
                    && !matches!(song.status.as_str(), "running" | "queued" | "created")
                {
                    let name = if song.stems.is_empty() {
                        "分离分轨"
                    } else {
                        "重新分离分轨"
                    };
                    if ui
                        .button(name)
                        .on_hover_text("拆成人声、鼓、贝斯、吉他、钢琴、其他 6 条分轨")
                        .clicked()
                    {
                        actions.push(UiAction::MusicSeparate(i));
                        ui.close();
                    }
                }
                if !song.file.is_empty() {
                    ui.separator();
                    for fmt in ["wav", "flac"] {
                        if ui.button(format!("导出 {}", fmt.to_uppercase())).clicked() {
                            actions.push(UiAction::MusicExport(i, fmt.to_string()));
                            ui.close();
                        }
                    }
                    if ui.button("在目录中显示").clicked() {
                        actions.push(UiAction::MusicReveal(i));
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("从曲库删除").clicked() {
                    actions.push(UiAction::MusicDelete(i));
                    ui.close();
                }
            });
            if ui.rect_contains_pointer(outer) && !selected {
                ui.painter().rect_stroke(
                    outer,
                    CornerRadius::same(theme::R_CTRL),
                    Stroke::new(1.0, ACCENT.gamma_multiply(0.55)),
                    egui::StrokeKind::Inside,
                );
            }
            // 分轨：正在拆 / 失败时在卡片下提示一句；拆好的分轨不在这里铺开——
            // 双击卡片或右键「多轨视图」进工程里看
            if song.stem_status == "running" {
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    ui.label(RichText::new("分轨分离中…").size(10.5).color(ACCENT));
                });
            } else if song.stem_status == "failed" && !song.stem_error.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    ui.label(RichText::new("分轨失败").size(10.5).color(DANGER))
                        .on_hover_text(&song.stem_error);
                });
            }
            ui.add_space(4.0);
        }
    });
}

/// 音乐生成视图：占住整个中央区（视频子窗口由 main 藏起来）。
///
/// 左边一列是表单，下面是当前这首的状态和试听入口。表单缓冲放在 main 里
/// （`music::Form`），跨帧不丢；这里只负责画和把动作丢回去。
/// 乐谱面板：谱面 / ABC 两个页签 + 存 `.abc`。
///
/// 谱面是 `crate::score` 自己画的单声部主旋律（和弦标记写在谱表上方），够看
/// 旋律走向；想正式排版就切到 ABC 存文件，用 MuseScore / EasyABC 打开。
fn score_panel(
    ui: &mut egui::Ui,
    st: &UiState,
    idx: usize,
    abc: &str,
    actions: &mut Vec<UiAction>,
) {
    let sc = crate::score::parse(abc);
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(theme::R_CTRL))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let cur = usize::from(st.music_score_tab);
                for (k, name) in ["谱面", "ABC"].iter().enumerate() {
                    let on = cur == k;
                    let color = if on { ACCENT } else { TEXT_DIM };
                    let btn = egui::Button::new(RichText::new(*name).size(11.0).color(color))
                        .fill(if on { ROW_CUR } else { SURFACE })
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(theme::R_CTRL));
                    if ui.add(btn).clicked() {
                        actions.push(UiAction::MusicScoreTab(k == 1));
                    }
                }
                // 纸张开关：白底黑字适合打印/截图，深色适合一直盯屏
                {
                    let on = st.music_score_paper;
                    let btn = egui::Button::new(
                        RichText::new("白底")
                            .size(11.0)
                            .color(if on { ACCENT } else { TEXT_DIM }),
                    )
                    .fill(if on { ROW_CUR } else { SURFACE })
                    .stroke(Stroke::new(1.0, if on { ACCENT } else { BORDER }))
                    .corner_radius(CornerRadius::same(theme::R_CTRL));
                    if ui
                        .add(btn)
                        .on_hover_text("谱面换成白纸黑字；再点一次回到深色")
                        .clicked()
                    {
                        actions.push(UiAction::MusicScorePaper(!on));
                    }
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(crate::score::summary(&sc))
                        .size(10.0)
                        .color(TEXT_FAINT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("存 .abc").size(11.0).color(TEXT))
                                .fill(SURFACE)
                                .stroke(Stroke::new(1.0, BORDER))
                                .corner_radius(CornerRadius::same(theme::R_CTRL)),
                        )
                        .on_hover_text("存到 mp3 旁边，MuseScore / EasyABC 能直接打开")
                        .clicked()
                    {
                        actions.push(UiAction::MusicScoreSave(idx));
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("×").size(12.0).color(TEXT_DIM),
                            )
                            .fill(SURFACE)
                            .stroke(Stroke::new(1.0, BORDER))
                            .corner_radius(CornerRadius::same(theme::R_CTRL)),
                        )
                        .on_hover_text("关掉乐谱，回到生成表单")
                        .clicked()
                    {
                        actions.push(UiAction::MusicScoreClose);
                    }
                });
            });
            ui.add_space(6.0);
            if st.music_score_tab {
                ui.add(
                    egui::Label::new(
                        RichText::new(abc).monospace().size(11.0).color(TEXT_DIM),
                    )
                    .selectable(true),
                );
            } else {
                // 时间轴跟着底栏的播放进度走：没在音乐视图里就是 -1（不画线）
                let play = if st.music_view && st.position > 0.0 {
                    st.position
                } else {
                    -1.0
                };
                let head = crate::score::draw(ui, &sc, play, st.duration, st.music_score_paper);
                // 自动跟着竖线滚：播放时才跟；用户自己滚过，3 秒内不抢滚动权
                if let Some(r) = head {
                    if st.music_playing {
                        let now = ui.input(|i| i.time);
                        let scrolled = ui.input(|i| {
                            i.smooth_scroll_delta.y.abs() > 0.0
                                || (i.pointer.any_down()
                                    && i.pointer.is_decidedly_dragging()
                                    && i.pointer.hover_pos().is_some())
                        });
                        let id = egui::Id::unique("score_follow_hold");
                        let last: f64 =
                            ui.ctx().data_mut(|d| d.get_temp(id)).unwrap_or(f64::MIN);
                        let mut last = last;
                        if scrolled {
                            last = now;
                            ui.ctx().data_mut(|d| d.insert_temp(id, now));
                        }
                        if now - last > 3.0 {
                            // 只在竖线快走出可视区时才滚：每帧都往中间拉会让人看着发晃
                            let clip = ui.clip_rect();
                            let need = r.top() < clip.top() + 34.0
                                || r.bottom() > clip.bottom() - 34.0;
                            if need {
                                ui.scroll_to_rect(
                                    r.expand2(egui::vec2(0.0, 60.0)),
                                    Some(Align::Center),
                                );
                            }
                        }
                    }
                }
            }
        });
}

/// 一个参数「标签 + 控件」打包成固定宽度的一格，方便横着排、窄了整格换行。
///
/// 标签固定 46 宽：几格并排时标签起点对齐；控件宽度由调用方给，
/// 拖动值、下拉、输入框统一 22 高，横排才不会高低不齐。
fn param_item(ui: &mut egui::Ui, text: &str, w: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(46.0 + 8.0 + w, 22.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            // 标签固定 46 宽：无论「时长」还是「采样器」，右边的控件都从同一条竖线起
            ui.allocate_ui_with_layout(
                egui::vec2(46.0, 22.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
                },
            );
            add(ui);
        },
    );
}

/// 分轨配色：一条轨一个色，表头圆点 / 波形 / 选中描边都用它
fn track_color(id: &str) -> Color32 {
    match id {
        "master" => Color32::from_rgb(110, 165, 255),
        "vocals" => Color32::from_rgb(245, 118, 150),
        "drums" => Color32::from_rgb(245, 172, 60),
        "bass" => Color32::from_rgb(160, 125, 255),
        "guitar" => Color32::from_rgb(235, 105, 95),
        "piano" => Color32::from_rgb(95, 205, 150),
        _ => Color32::from_rgb(150, 160, 178),
    }
}

/// 时间尺 / 轨道上点一下或拖一下：换算成秒，交给底栏同一套 Seek 动作
fn track_seek(resp: &egui::Response, rect: egui::Rect, total: f64, actions: &mut Vec<UiAction>) {
    if rect.width() <= 0.0 || total <= 0.0 {
        return;
    }
    let at = |pos: egui::Pos2| -> f64 {
        (((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64) * total
    };
    if resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            actions.push(UiAction::SeekPreview(at(pos)));
        }
    } else if resp.drag_stopped() {
        if let Some(pos) = resp.interact_pointer_pos() {
            actions.push(UiAction::SeekFinal(at(pos)));
        }
    } else if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            actions.push(UiAction::Seek(at(pos)));
        }
    }
}

/// 画一条轨的波形：每 2px 一列，从波形缓存里取那一段的 (min, max)
fn draw_track_wave(
    p: &egui::Painter,
    rect: egui::Rect,
    wave: Option<&crate::waveform::Waveform>,
    total: f64,
    color: Color32,
    pos: f64,
    label: &str,
) {
    let mid = rect.center().y;
    p.line_segment(
        [egui::pos2(rect.left(), mid), egui::pos2(rect.right(), mid)],
        Stroke::new(1.0, BORDER.gamma_multiply(0.55)),
    );
    match wave {
        Some(w) if !w.is_empty() && total > 0.0 => {
            let cols = (rect.width() / 2.0).floor().max(1.0) as usize;
            let half = rect.height() * 0.44;
            let mut segs: Vec<egui::Shape> = Vec::with_capacity(cols);
            for c in 0..cols {
                let x = rect.left() + rect.width() * (c as f32 + 0.5) / cols as f32;
                let t0 = total * c as f64 / cols as f64;
                let t1 = total * (c + 1) as f64 / cols as f64;
                let (lo, hi) = w.range(t0, t1);
                let y0 = mid - hi * half;
                let y1 = (mid - lo * half).max(y0 + 1.0);
                segs.push(egui::Shape::line_segment(
                    [egui::pos2(x, y0), egui::pos2(x, y1)],
                    Stroke::new(1.5, color),
                ));
            }
            p.extend(segs);
        }
        _ => {
            p.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("{label} · 波形生成中…"),
                egui::FontId::proportional(10.0),
                TEXT_FAINT,
            );
        }
    }
    if pos >= 0.0 && total > 0.0 {
        let x = rect.left() + rect.width() * (pos / total).clamp(0.0, 1.0) as f32;
        p.line_segment(
            [egui::pos2(x, rect.top() - 2.0), egui::pos2(x, rect.bottom() + 2.0)],
            Stroke::new(1.5, Color32::WHITE),
        );
    }
}

/// 多轨视图：生成的歌当成一个工程，整曲 + 分轨竖着排，共用一条时间轴和播放头。
///
/// 点左侧 ▶（或轨道头）单独听这一条；在时间尺/轨道上点或拖可以定位。
/// 播放本身走播放器那条音频通道，所以底栏的播放/暂停/进度条和时间轴上的播放头
/// 是同一个位置——这里不再另起一套播放器。
fn tracks_panel(ui: &mut egui::Ui, st: &UiState, idx: usize, actions: &mut Vec<UiAction>) {
    let Some(song) = st.music_songs.get(idx) else {
        return;
    };
    const HEAD_W: f32 = 132.0;
    const LANE_H: f32 = 48.0;

    // 工程里的轨：整曲（master）+ 各分轨
    let mut lanes: Vec<(String, String, String)> = Vec::new();
    if !song.file.is_empty() {
        lanes.push(("master".into(), "整曲".into(), song.file.clone()));
    }
    for stem in &song.stems {
        lanes.push((stem.id.clone(), stem.label().to_string(), stem.file.clone()));
    }
    let total = if st.music_playing && st.duration > 0.5 {
        st.duration
    } else {
        song.seconds.max(song.duration).max(1.0)
    };
    let playing_here = st.music_playing;
    let cur = if playing_here { st.position } else { -1.0 };

    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(theme::R_WIN))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            // ---- 顶行：工程名 / 播放整曲 / 时间 ----
            ui.horizontal(|ui| {
                ui.label(RichText::new("多轨视图").size(13.0).strong().color(TEXT));
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(RichText::new(song.label()).size(11.5).color(TEXT_DIM))
                        .truncate(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let master_on = st.music_active_track == "master" && !st.music_ended;
                    let label = if master_on && !st.paused {
                        "暂停整曲"
                    } else {
                        "播放整曲"
                    };
                    if ui
                        .add(theme::ghost_button(label))
                        .on_hover_text("整曲 = 生成好的混音成品（底栏也能控制）")
                        .clicked()
                    {
                        actions.push(UiAction::MusicPlayMaster(idx));
                    }
                    ui.add_space(10.0);
                    let pos = if st.music_playing { st.position } else { 0.0 };
                    ui.label(
                        RichText::new(format!("{} / {}", crate::hms(pos), crate::hms(total)))
                            .monospace()
                            .size(12.0)
                            .color(if playing_here { TEXT } else { TEXT_FAINT }),
                    );
                });
            });
            ui.add_space(6.0);

            // ---- 时间尺 ----
            let full_w = ui.available_width();
            let (rrect, _) =
                ui.allocate_exact_size(egui::vec2(full_w, 20.0), egui::Sense::hover());
            let wave_left = rrect.left() + HEAD_W;
            let wave_right = (rrect.right() - 6.0).max(wave_left + 10.0);
            let seek_rect = egui::Rect::from_min_max(
                egui::pos2(wave_left, rrect.top()),
                egui::pos2(wave_right, rrect.bottom()),
            );
            let seek_sense = if playing_here {
                egui::Sense::click_and_drag()
            } else {
                egui::Sense::hover()
            };
            let ruler_resp =
                ui.interact(seek_rect, ui.scope_id().with(("tracks_ruler", idx)), seek_sense);
            {
                let p = ui.painter();
                let steps = [0.5_f64, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0];
                let step = steps
                    .iter()
                    .copied()
                    .find(|s| total / s <= 9.0)
                    .unwrap_or(600.0);
                let mut t = 0.0;
                while t <= total + 0.001 {
                    let x = seek_rect.left() + seek_rect.width() * (t / total) as f32;
                    p.line_segment(
                        [
                            egui::pos2(x, rrect.bottom() - 5.0),
                            egui::pos2(x, rrect.bottom() - 1.0),
                        ],
                        Stroke::new(1.0, BORDER),
                    );
                    if x < seek_rect.right() - 26.0 {
                        p.text(
                            egui::pos2(x + 3.0, rrect.top() + 1.0),
                            egui::Align2::LEFT_TOP,
                            crate::hms(t),
                            egui::FontId::proportional(9.5),
                            TEXT_FAINT,
                        );
                    }
                    t += step;
                }
                if cur >= 0.0 {
                    let x = seek_rect.left()
                        + seek_rect.width() * (cur / total).clamp(0.0, 1.0) as f32;
                    p.line_segment(
                        [
                            egui::pos2(x, rrect.top()),
                            egui::pos2(x, rrect.bottom()),
                        ],
                        Stroke::new(1.5, Color32::WHITE),
                    );
                }
            }
            if playing_here {
                track_seek(&ruler_resp, seek_rect, total, actions);
            }
            ui.add_space(4.0);

            // ---- 轨道：整曲 + 分轨 ----
            for (lane_i, (lid, label, file)) in lanes.iter().enumerate() {
                // 选中状态 = 独奏选择：整曲在「没选任何分轨」时点亮；
                // 分轨可多选叠加（对应的混音由后端 amix 出来播）
                let selected = if lid == "master" {
                    st.music_solo.is_empty()
                } else {
                    st.music_solo.iter().any(|s| s == lid)
                };
                let lane_playing = selected && playing_here && !st.paused && !st.music_ended;
                let color = track_color(lid);
                let (lane_rect, _) =
                    ui.allocate_exact_size(egui::vec2(full_w, LANE_H), egui::Sense::hover());
                // 每轨只有一个「独奏」开关（可多选）；轨道上不放播放/暂停键，统一走底栏
                let solo_rect = egui::Rect::from_center_size(
                    egui::pos2(lane_rect.left() + 8.0 + 18.0, lane_rect.center().y),
                    egui::vec2(36.0, 20.0),
                );
                let solo_resp = ui
                    .interact(
                        solo_rect,
                        ui.scope_id().with(("track_solo", idx, lane_i)),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if lid == "master" {
                        "整曲：清空独奏选择，听完整混音（点分轨的「独奏」可多选叠加）"
                    } else {
                        "独奏：可多选几条一起听；再点一次取消。播放/暂停用底栏"
                    });
                let wave_rect = egui::Rect::from_min_max(
                    egui::pos2(wave_left, lane_rect.top() + 4.0),
                    egui::pos2(seek_rect.right(), lane_rect.bottom() - 4.0),
                );
                let wave_sense = if playing_here {
                    egui::Sense::click_and_drag()
                } else {
                    egui::Sense::hover()
                };
                let wave_resp =
                    ui.interact(wave_rect, ui.scope_id().with(("track_wave", idx, lane_i)), wave_sense);

                let p = ui.painter();
                let fill = if selected { color.gamma_multiply(0.13) } else { SURFACE };
                let stroke = if selected {
                    Stroke::new(1.0, color.gamma_multiply(0.85))
                } else {
                    Stroke::new(1.0, BORDER)
                };
                p.rect_filled(lane_rect, CornerRadius::same(theme::R_CTRL), fill);
                p.rect_stroke(
                    lane_rect,
                    CornerRadius::same(theme::R_CTRL),
                    stroke,
                    egui::StrokeKind::Inside,
                );

                // 独奏小胶囊：点亮（该轨在独奏组合里）用轨道色实心，悬停提亮，未选是一枚安静的描边键
                let hot = solo_resp.hovered();
                let (solo_bg, solo_fg, solo_bd) = if selected {
                    (color.gamma_multiply(0.92), Color32::from_rgb(14, 18, 26), color)
                } else if hot {
                    (color.gamma_multiply(0.42), Color32::WHITE, color.gamma_multiply(0.9))
                } else {
                    (
                        Color32::from_rgb(44, 50, 62),
                        TEXT_DIM,
                        Color32::from_rgb(64, 72, 86),
                    )
                };
                p.rect_filled(solo_rect, CornerRadius::same(5), solo_bg);
                p.rect_stroke(
                    solo_rect,
                    CornerRadius::same(5),
                    Stroke::new(1.0, solo_bd),
                    egui::StrokeKind::Inside,
                );
                p.text(
                    solo_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "独奏",
                    egui::FontId::proportional(10.0),
                    solo_fg,
                );

                p.text(
                    egui::pos2(lane_rect.left() + 52.0, lane_rect.center().y - 5.0),
                    egui::Align2::LEFT_CENTER,
                    label,
                    egui::FontId::proportional(11.5),
                    if selected { color } else { TEXT },
                );
                if lane_playing {
                    p.text(
                        egui::pos2(lane_rect.left() + 52.0, lane_rect.center().y + 8.0),
                        egui::Align2::LEFT_CENTER,
                        "播放中",
                        egui::FontId::proportional(9.0),
                        TEXT_FAINT,
                    );
                }

                let wave = st
                    .music_track_waves
                    .iter()
                    .find(|(f, _)| f == file)
                    .and_then(|(_, w)| w.as_deref());
                draw_track_wave(
                    p,
                    wave_rect,
                    wave,
                    total,
                    color.gamma_multiply(if selected { 1.0 } else { 0.72 }),
                    if playing_here { cur } else { -1.0 },
                    label,
                );

                if solo_resp.clicked() {
                    actions.push(UiAction::MusicSoloToggle(idx, lid.clone()));
                }
                if playing_here {
                    track_seek(&wave_resp, wave_rect, total, actions);
                }
                ui.add_space(4.0);
            }

            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "点轨道上的「独奏」只听这一条，可多选叠加，再点一次取消；点「整曲」的独奏清空选择。播放/暂停用底栏。在时间尺或轨道上点一下可定位，右键项目卡片「多轨视图」随时回来。",
                )
                .size(10.0)
                .color(TEXT_FAINT),
            );
        });
}

fn music_stage(
    ui: &mut egui::Ui,
    st: &UiState,
    form: Option<&mut crate::music::Form>,
    actions: &mut Vec<UiAction>,
    rename: &mut String,
) -> egui::Rect {
    let mut rect = egui::Rect::NOTHING;
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(BG)
                .inner_margin(egui::Margin::symmetric(18, 12)),
        )
        .show(ui, |ui| {
            rect = ui.max_rect();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("音乐生成").size(15.0).strong().color(TEXT));
                        if st.music_installed {
                            ui.add_space(6.0);
                            ui.label(RichText::new("audiocpp 引擎").size(10.0).color(TEXT_FAINT))
                                .on_hover_text(
                                    "本地生成引擎 audiocpp_server（GGUF + Vulkan，tools\\audiocpp 下），\
                                     和模型权重分开：权重在「模型设置 · 音乐生成」里选",
                                );
                        }
                        ui.add_space(8.0);
                        // 标题右端只放一句人话：进度、加载、失败这些状态。
                        // 「服务未启动」不在这重复——按钮自己就写着，点了就启动。
                        // 权重没下时下面有专门的提示条，这里不再重复同一条状态
                        let show_status = st.music_line != "服务未启动"
                            && !(st.music_installed && !st.music_weights);
                        if show_status {
                            let color = if st.music_running && st.music_weights {
                                OK
                            } else if st.music_installed && st.music_weights {
                                WARN
                            } else {
                                DANGER
                            };
                            let (dot, _) =
                                ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot.center(), 2.6, color);
                            ui.label(RichText::new(&st.music_line).size(10.5).color(color));
                        }
                        // 启停服务就贴在标题右边：一眼看到它、顺手就能点
                        if st.music_installed && st.music_weights {
                            ui.add_space(6.0);
                            if st.music_running {
                                if ui
                                    .add(theme::ghost_button("服务已启动"))
                                    .on_hover_text("点击停止服务，释放显存；曲库和已生成的音频都保留")
                                    .clicked()
                                {
                                    actions.push(UiAction::MusicService(false));
                                }
                            } else if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("服务未启动")
                                            .size(11.0)
                                            .color(Color32::WHITE),
                                    )
                                    .fill(ACCENT_DEEP)
                                    .stroke(Stroke::new(1.0, ACCENT))
                                    .corner_radius(CornerRadius::same(theme::R_CTRL)),
                                )
                                .on_hover_text(
                                    "点击启动服务：加载 6.3 GB 权重，8 GB 显存会走分阶段模式，要等一两分钟",
                                )
                                .clicked()
                            {
                                actions.push(UiAction::MusicService(true));
                            }
                        }
                        // 选中这首分过轨：标题栏右端给「生成 / 多轨」切换（把歌当成一个工程）
                        if st.music_tracks_ready {
                            if let Some(i) = st.music_sel {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    for (label, want_tracks) in [("多轨", true), ("生成", false)] {
                                        let on = if want_tracks {
                                            st.music_tracks
                                        } else {
                                            !st.music_tracks && st.music_score.is_none()
                                        };
                                        let btn = egui::Button::new(
                                            RichText::new(label)
                                                .size(11.0)
                                                .color(if on { ACCENT } else { TEXT_DIM }),
                                        )
                                        .fill(if on { ROW_CUR } else { SURFACE })
                                        .stroke(Stroke::new(1.0, if on { ACCENT } else { BORDER }))
                                        .corner_radius(CornerRadius::same(theme::R_CTRL));
                                        if ui.add(btn).clicked() {
                                            if want_tracks {
                                                actions.push(UiAction::MusicTracksOpen(i));
                                            } else {
                                                actions.push(UiAction::MusicTracksClose);
                                                actions.push(UiAction::MusicScoreClose);
                                            }
                                        }
                                    }
                                });
                            }
                        }
                    });
                    ui.add_space(10.0);

                    // 引擎没就绪：只说原因是哪一条，别把表单画得像能用
                    if !st.music_installed {
                        ui.label(
                            RichText::new(&st.music_hint)
                                .size(10.5)
                                .color(TEXT_FAINT),
                        );
                        ui.add_space(10.0);
                    } else if !st.music_weights {
                        // 权重没下：收成一张提示条（标题 + 一句人话 + 直达按钮），
                        // 不再把仓库名/路径甩成一行黄色长句，也不和顶栏、侧栏重复三遍
                        egui::Frame::new()
                            .fill(WARN.gamma_multiply(0.07))
                            .stroke(Stroke::new(1.0, WARN.gamma_multiply(0.32)))
                            .corner_radius(CornerRadius::same(theme::R_CARD))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("音乐权重还没下载")
                                            .size(12.0)
                                            .strong()
                                            .color(WARN),
                                    );
                                    ui.label(
                                        RichText::new("约 6.3 GB · 到「模型设置 · 音乐生成」里选 Q8_0 或 Q4_0")
                                            .size(11.0)
                                            .color(TEXT_DIM),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(theme::ghost_button("打开模型设置"))
                                            .on_hover_text("在模型设置里下载音乐生成权重")
                                            .clicked()
                                        {
                                            actions.push(UiAction::OpenModels);
                                        }
                                    });
                                });
                            });
                        ui.add_space(10.0);
                    }

                    // 多轨视图：选中这首的工程开着就占住表单的位置（整曲 + 6 条分轨）
                    if st.music_tracks {
                        if let Some(i) = st.music_sel {
                            if st.music_songs.get(i).is_some_and(|s| !s.stems.is_empty()) {
                                tracks_panel(ui, st, i, actions);
                                return;
                            }
                        }
                    }

                    // 乐谱打开着就占住表单的位置：谱面比表单更值得看
                    if let (Some(i), Some((sid, abc))) = (st.music_sel, &st.music_score) {
                        if st
                            .music_songs
                            .get(i)
                            .is_some_and(|s| s.id.as_str() == sid.as_str())
                        {
                            score_panel(ui, st, i, abc, actions);
                            return;
                        }
                    }

                    // 改名：入口在列表右键，这里只临时出现一行输入框
                    if st.music_rename_on {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("改名").size(10.5).color(TEXT_DIM));
                            ui.add(
                                egui::TextEdit::singleline(rename)
                                    .desired_width(200.0)
                                    .hint_text("新名字"),
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("存").size(11.0).color(Color32::WHITE),
                                    )
                                    .fill(ACCENT_DEEP)
                                    .corner_radius(CornerRadius::same(theme::R_CTRL)),
                                )
                                .clicked()
                            {
                                actions.push(UiAction::MusicRenameCommit);
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("取消").size(11.0).color(TEXT_DIM),
                                    )
                                    .fill(SURFACE)
                                    .stroke(Stroke::new(1.0, BORDER))
                                    .corner_radius(CornerRadius::same(theme::R_CTRL)),
                                )
                                .clicked()
                            {
                                actions.push(UiAction::MusicRenameCancel);
                            }
                        });
                        ui.add_space(8.0);
                    }

                    let Some(form) = form else {
                        return;
                    };
                    let editable = st.music_running && st.music_weights && !st.music_busy;

                    // 表单收进一张卡片里：和侧栏同一套圆角/描边/内边距，
                    // 内容不再直接铺在中央面板上显得散
                    egui::Frame::new()
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(theme::R_WIN))
                        .inner_margin(egui::Margin::symmetric(16, 14))
                        .show(ui, |ui| {
                    // 一、描述：最先要写的东西，给满宽、三行
                    ui.label(RichText::new("描述").size(11.5).color(TEXT_DIM));
                    ui.add(
                        egui::TextEdit::multiline(&mut form.caption)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .hint_text("风格、乐器、情绪、嗓音、速度，例如：温暖爵士钢琴，刷鼓，慢速女声"),
                    );
                    ui.add_space(10.0);

                    // 二、歌词：留空即纯音乐，这件事写在标题里，不再另占一行小字
                    ui.label(RichText::new("歌词（留空 = 纯音乐）").size(11.5).color(TEXT_DIM));
                    ui.add(
                        egui::TextEdit::multiline(&mut form.lyrics)
                            .desired_rows(6)
                            .desired_width(f32::INFINITY)
                            .hint_text("[Verse]\n……\n\n[Chorus]\n……"),
                    );
                    ui.add_space(10.0);

                    // 三、基本参数：四项并排成一行；窄了整格换行，不会挤成一团
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(14.0, 8.0);
                        param_item(ui, "时长", 110.0, |ui| {
                            ui.add_sized(
                                [110.0, 22.0],
                                egui::DragValue::new(&mut form.duration)
                                    .speed(1.0)
                                    .range(10.0..=600.0)
                                    .suffix(" 秒"),
                            )
                            .on_hover_text(
                                "整首歌的目标长度；到点就收，模型不会自己补尾奏（180 秒 ≈ 完整一首）",
                            );
                        });
                        param_item(ui, "种子", 110.0, |ui| {
                            ui.add_sized(
                                [110.0, 22.0],
                                egui::DragValue::new(&mut form.seed)
                                    .speed(1.0)
                                    .range(-1..=2_000_000_000),
                            )
                            .on_hover_text("-1 = 每次都不一样；固定值可以复现同一首");
                        });
                        param_item(ui, "步数", 110.0, |ui| {
                            ui.add_sized(
                                [110.0, 22.0],
                                egui::DragValue::new(&mut form.steps)
                                    .speed(1.0)
                                    .range(0..=100),
                            )
                            .on_hover_text("0 = 默认 15；越多越细但越慢，一般 15–30");
                        });
                        param_item(ui, "采样器", 110.0, |ui| {
                            let sampler = if form.sampler.is_empty() {
                                "默认".to_string()
                            } else {
                                form.sampler.clone()
                            };
                            egui::ComboBox::from_id_salt("music_sampler")
                                .selected_text(sampler)
                                .width(110.0)
                                .show_ui(ui, |ui| {
                                    for opt in ["", "ab3", "euler"] {
                                        let name = if opt.is_empty() { "默认" } else { opt };
                                        if ui
                                            .selectable_label(form.sampler == opt, name)
                                            .clicked()
                                        {
                                            form.sampler = opt.to_string();
                                        }
                                    }
                                });
                        });
                    });
                    ui.add_space(10.0);

                    // 四、生成：按钮贴卡片右边；禁用时用中性灰，不再是一块点不动的蓝
                    // 固定行高 32：with_layout 直接放进竖向 ui 会把剩余高度全吃掉，
                    // 卡片底下就多出一大片空白
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 32.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                        let can = editable && form.ready();
                        let (fill, stroke, fg) = if can {
                            (ACCENT_DEEP, ACCENT, Color32::WHITE)
                        } else {
                            (SURFACE, BORDER, TEXT_FAINT)
                        };
                        if ui
                            .add_enabled(
                                can,
                                egui::Button::new(RichText::new("生成").size(12.5).color(fg))
                                    .fill(fill)
                                    .stroke(Stroke::new(1.0, stroke))
                                    .min_size(egui::vec2(104.0, 32.0))
                                    .corner_radius(CornerRadius::same(theme::R_CTRL)),
                            )
                            .on_disabled_hover_text(if !st.music_running {
                                "服务没在运行，先点标题右边的「服务未启动」"
                            } else if !form.ready() {
                                "先写一句描述"
                            } else {
                                "正在提交…"
                            })
                            .clicked()
                        {
                            actions.push(UiAction::MusicGenerate);
                        }
                        if !st.music_stage.is_empty() {
                            ui.add_space(10.0);
                            ui.label(RichText::new(&st.music_stage).size(10.5).color(TEXT_DIM));
                        }
                    });
                        });
                    ui.add_space(6.0);
                });
        });
    rect
}

/// 直播列表：一行一场直播，左边状态点、中间名字、右边「自动/录制中」。
///
/// 左键点行 = 打开这场直播；右键 = 「开始/停止录制、删除」菜单（浮窗由 main 画，
/// 因为菜单只要伸出侧栏就会压到画面，而画面是 mpv 的子窗口，egui 画的会被吞掉）。
fn live_list(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    // 页签行：＋ / 直播 / 电视 / 广播，「＋」摆在最前面。
    // 点开的是**独立的「添加直播」弹窗**（原生窗口，浮在画面之上），
    // 不再像以前那样在播放器里展开一条地址栏。三个页签都挂这一个入口——
    // 以前 ＋ 只跟着「直播」页签、单独占一行，电视/广播页就找不到添加入口了。
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 24.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            // ＋ 放页签最前：在「直播」左边，先看到入口再看页签
            let btn = egui::Button::new(RichText::new("＋").size(14.0).color(TEXT))
                .fill(SURFACE)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(theme::R_CTRL));
            if ui
                .add_sized([24.0, 22.0], btn)
                .on_hover_text("添加直播地址")
                .clicked()
            {
                actions.push(UiAction::LiveOpen);
            }
            // 直播 / 电视 / 广播：三个页签各管各的。直播页只有自己存的短视频直播，
            // 电视、广播页是内置频道表，点一个直接开看，不往直播列表里混。
            for (k, name) in ["直播", "电视", "广播"].iter().enumerate() {
                let on = st.live_tab as usize == k;
                let btn = egui::Button::new(
                    RichText::new(*name)
                        .size(11.0)
                        .color(if on { ACCENT } else { TEXT_DIM }),
                )
                .fill(if on { ROW_CUR } else { SURFACE })
                .stroke(Stroke::new(1.0, if on { ACCENT.gamma_multiply(0.6) } else { BORDER }))
                .corner_radius(CornerRadius::same(theme::R_CTRL))
                .min_size(egui::vec2(46.0, 22.0));
                if ui.add(btn).clicked() && !on {
                    actions.push(UiAction::LiveTab(k as u8));
                }
            }
        },
    );
    ui.add_space(6.0);
    // 直播页空列表给一句引导，不然下面一大片空白像没加载出来
    if st.live_tab == 0 && st.live_entries.is_empty() {
        ui.label(
            RichText::new("还没有添加直播间\n点页签左边的 ＋ 添加，或切到「电视 / 广播」挑台")
                .size(11.0)
                .color(TEXT_FAINT),
        );
        return;
    }
    if st.live_tab != 0 {
        // 频道表还没拉到时不再放小字提示：列表空着就是空着，
        // 切回「直播」再切过来会自动重拉。
        if st.live_presets.is_empty() {
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            let width = ui.available_width();
            let mut last_group = String::new();
            for (group, name, url) in st.live_presets.iter() {
                if *group != last_group {
                    ui.add_space(6.0);
                    ui.label(RichText::new(group.clone()).size(10.5).color(TEXT_DIM));
                    ui.add_space(2.0);
                    last_group = group.clone();
                }
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::click());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let cur = st.live_current.as_deref() == Some(url.as_str());
                let hovered = resp.hovered();
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(theme::R_CTRL),
                    if cur {
                        ROW_CUR
                    } else if hovered {
                        ROW_HOVER
                    } else {
                        // 频道行平时透明：一整列实心卡片看着像按钮墙，列表该是列表
                        Color32::TRANSPARENT
                    },
                );
                if cur {
                    ui.painter().rect_stroke(
                        rect,
                        CornerRadius::same(theme::R_CTRL),
                        Stroke::new(1.0, ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                let name_w = (rect.width() - 28.0).max(40.0);
                let mut job = egui::text::LayoutJob::simple_singleline(
                    name.clone(),
                    FontId::proportional(12.0),
                    if cur { ACCENT } else { TEXT },
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(name_w);
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                ui.painter().galley(
                    egui::pos2(
                        rect.left() + 10.0,
                        rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    if cur { ACCENT } else { TEXT },
                );
                if resp.on_hover_text(url.as_str()).clicked() {
                    actions.push(UiAction::PlayLiveNamed(url.clone(), name.clone()));
                }
                ui.add_space(2.0);
            }
        });
        // 列表底下不留说明文字（点频道只是看、不进列表这件事靠交互本身）
        return;
    }
    if st.live_entries.is_empty() {
        // 空列表也不写字，只留空白
        return;
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        let width = ui.available_width();
        for (i, e) in st.live_entries.iter().enumerate() {
            let (rect, resp) =
                ui.allocate_exact_size(egui::vec2(width, 32.0), egui::Sense::click());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let hovered = resp.hovered();
            // 正在看的那一场：和播放列表卡同一套语言（底色提一档 + 强调色描边 + 强调色名字）
            let is_cur = st.live_current.as_deref() == Some(e.url.as_str());

            // 右侧小字：录制中优先（红），否则只是「自动」开着（灰）
            let (tag, tag_color) = if e.recording {
                ("录制中", DANGER)
            } else if e.auto_record {
                ("自动", TEXT_DIM)
            } else {
                ("", TEXT_FAINT)
            };

            // 名字优先；没解析到名字就显示地址（去掉协议头，省地方）
            let shown = if e.name.is_empty() {
                e.url
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .to_string()
            } else {
                e.name.clone()
            };
            let name_color = if is_cur { ACCENT } else { TEXT };

            // 量字要 &mut fonts，先量完再拿画笔（painter() 是借用 ui 的）
            let tag_galley = (!tag.is_empty()).then(|| {
                ui.fonts_mut(|f| {
                    f.layout_no_wrap(tag.to_string(), FontId::proportional(10.5), tag_color)
                })
            });
            let tag_w = tag_galley.as_ref().map(|g| g.size().x).unwrap_or(0.0);
            // 名字超宽就截断带省略号（原来用裁剪矩形硬切，会在字中间切一刀）；
            // 右边只在真有标签时让位，没标签就写满，不白留一截。
            let name_w = (rect.width()
                - 20.0
                - 8.0
                - if tag_w > 0.0 { tag_w + 6.0 } else { 0.0 })
            .max(40.0);
            let mut job =
                egui::text::LayoutJob::simple_singleline(shown, FontId::proportional(11.5), name_color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(name_w);
            let name_galley = ui.fonts_mut(|f| f.layout_job(job));

            let p = ui.painter();
            p.rect_filled(
                rect,
                CornerRadius::same(theme::R_CTRL),
                if is_cur {
                    ROW_CUR
                } else if hovered {
                    ROW_HOVER
                } else {
                    SURFACE
                },
            );
            if is_cur {
                p.rect_stroke(
                    rect,
                    CornerRadius::same(theme::R_CTRL),
                    Stroke::new(1.0, ACCENT),
                    egui::StrokeKind::Inside,
                );
            }

            // 状态点：绿=在播、灰=明确没在播/还没探过、黄=探不通（网络/解析失败）。
            // 注意「没在播」后端也会带一句原因，那是正常状态，不能画成黄。
            let dot = match (e.live, e.note.is_empty()) {
                (Some(true), _) => OK,
                (Some(false), _) => TEXT_FAINT,
                (_, false) => WARN,
                _ => TEXT_FAINT,
            };
            p.circle_filled(
                egui::pos2(rect.left() + 9.0, rect.center().y),
                3.0,
                dot,
            );

            p.galley(
                egui::pos2(
                    rect.left() + 20.0,
                    rect.center().y - name_galley.size().y * 0.5,
                ),
                name_galley,
                name_color,
            );
            if let Some(g) = tag_galley {
                p.galley(
                    egui::pos2(
                        rect.right() - 8.0 - tag_w,
                        rect.center().y - g.size().y * 0.5,
                    ),
                    g,
                    tag_color,
                );
            }

            // 悬停给全名 + 地址 + 备注：卡面上的名字会被截断，只给地址不够
            let mut tip = String::new();
            if !e.name.is_empty() {
                tip.push_str(&e.name);
                tip.push('\n');
            }
            tip.push_str(&e.url);
            if !e.note.is_empty() {
                tip.push('\n');
                tip.push_str(&e.note);
            }
            let resp = resp.on_hover_text(tip);
            if resp.clicked() {
                actions.push(UiAction::PlayLive(e.url.clone()));
            }
            if resp.secondary_clicked() {
                actions.push(UiAction::LiveMenu {
                    index: i,
                    at: resp
                        .interact_pointer_pos()
                        .unwrap_or_else(|| rect.center()),
                });
            }
            ui.add_space(2.0);
        }
    });
}

fn fit_aspect(area: egui::Rect, aspect: f32) -> egui::Rect {
    let area_size = area.size();
    if area_size.x <= 0.0 || area_size.y <= 0.0 || !aspect.is_finite() || aspect <= 0.0 {
        return area;
    }
    let area_aspect = area_size.x / area_size.y;
    let size = if area_aspect > aspect {
        egui::vec2(area_size.y * aspect, area_size.y)
    } else {
        egui::vec2(area_size.x, area_size.x / aspect)
    };
    let min = area.center() - size / 2.0;
    egui::Rect::from_min_size(min, size)
}

/// 纯音频的「字幕舞台」：没有画面可铺，就在中央把当前这句画出来。
///
/// 为什么非得自己画：mpv 挂的 ASS 是 libass 画在**视频帧**上的，
/// 纯音频没有帧，libass 什么都不输出——声音在放，屏幕上却一个字都没有。
/// 所以这里用 egui 补一份，内容和字幕表同源（改表里的字，画面立刻跟着变）。
///
/// 排版约定：
/// - 字号跟着视频区高度走（5.2%），窗口拉大就变大，但卡在 18~44；
/// - 副行与主行的比例沿用字幕样式里的 `fs_sub / fs_main`，和导出看到的一致；
/// - 长句按 78% 宽度折行，不压到两侧边缘。
/// 广播舞台：只有声音、没有画面，所以整块改画一台「收音机」——
/// 外壳面板 + 台名 + 真实电平的频谱条 + 下面一条仿真的 FM 刻度盘。
///
/// 频谱条的幅度来自后端 `/api/live/level`（ffmpeg 解同一条流的音频算 RMS），
/// 不是拿时间凑的假动画；指针停在这台「频率」上，不再来回扫。
fn radio_stage(ui: &mut egui::Ui, rect: egui::Rect, st: &UiState) {
    let center = rect.center();
    let t = ui.ctx().input(|i| i.time) as f32;

    // ---- 外壳：一块深色面板，带阴影、描边、顶部高光 ----
    let w = (rect.width() * 0.62).clamp(340.0, 760.0);
    let h = (rect.height() * 0.60).clamp(230.0, 430.0);
    let plate = egui::Rect::from_center_size(center, egui::vec2(w, h));
    // 落影：三层递淡，别用纯黑，深色主题上会糊成一块
    for (dy, a) in [(14.0, 26.0), (9.0, 34.0), (4.0, 44.0)] {
        ui.painter().rect_filled(
            plate.translate(egui::vec2(0.0, dy)).expand(2.0),
            CornerRadius::same(theme::R_WIN),
            egui::Color32::from_black_alpha(a as u8),
        );
    }
    ui.painter().rect_filled(plate, CornerRadius::same(theme::R_WIN), egui::Color32::from_rgb(25, 28, 33));
    ui.painter().rect_stroke(
        plate,
        CornerRadius::same(theme::R_WIN),
        Stroke::new(1.0, egui::Color32::from_rgb(56, 61, 70)),
        egui::StrokeKind::Inside,
    );
    // 顶部一道 1px 高光 + 底部内阴影：一眼像块有厚度的面板，不是一张纸
    ui.painter().line_segment(
        [plate.left_top() + egui::vec2(10.0, 1.0), plate.right_top() + egui::vec2(-10.0, 1.0)],
        Stroke::new(1.0, egui::Color32::from_white_alpha(12)),
    );
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            plate.left_bottom() + egui::vec2(1.0, -18.0),
            plate.right_bottom() + egui::vec2(-1.0, -1.0),
        ),
        CornerRadius::same(10),
        egui::Color32::from_black_alpha(22),
    );
    let p = ui.painter().with_clip_rect(plate.shrink(1.0));

    // ---- 台名 + 标签 ----
    let name = st
        .live_title
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "广播".to_string());
    let title_size = (h * 0.075).clamp(17.0, 30.0);
    let name_y = plate.top() + 26.0 + title_size * 0.5;
    p.text(
        egui::pos2(plate.center().x, name_y),
        egui::Align2::CENTER_CENTER,
        name.clone(),
        FontId::proportional(title_size),
        TEXT,
    );

    // 小标签：RADIO · FM，加上一颗会亮的信号灯
    let tag = "RADIO · FM";
    let gal = p.layout_no_wrap(tag.to_string(), FontId::proportional(10.0), TEXT_DIM);
    let pill_h = 18.0;
    let pill_w = gal.size().x + 34.0;
    let pill = egui::Rect::from_center_size(
        egui::pos2(plate.center().x, name_y + title_size * 0.5 + 8.0 + pill_h * 0.5),
        egui::vec2(pill_w, pill_h),
    );
    p.rect_filled(pill, CornerRadius::same((pill_h * 0.5) as u8), egui::Color32::from_rgb(34, 38, 45));
    p.rect_stroke(
        pill,
        CornerRadius::same((pill_h * 0.5) as u8),
        Stroke::new(1.0, egui::Color32::from_rgb(60, 66, 76)),
        egui::StrokeKind::Inside,
    );
    let lit = st.live_level > 0.04;
    let led = egui::pos2(pill.left() + 11.0, pill.center().y);
    let led_col = if lit {
        egui::Color32::from_rgb(74, 222, 128)
    } else {
        egui::Color32::from_rgb(58, 74, 62)
    };
    if lit {
        p.circle_filled(led, 5.5 + st.live_level * 4.0, led_col.gamma_multiply(0.18 + st.live_level * 0.12));
    }
    p.circle_filled(led, 3.0, led_col);
    p.galley(
        egui::pos2(led.x + 7.0, pill.center().y - gal.size().y * 0.5),
        gal,
        TEXT_DIM,
    );

    // ---- 刻度盘的位置先定：频谱区到盘口为止 ----
    let dial_h = 70.0;
    let dial = egui::Rect::from_min_max(
        egui::pos2(plate.left() + 30.0, plate.bottom() - 24.0 - dial_h),
        egui::pos2(plate.right() - 30.0, plate.bottom() - 24.0),
    );

    // ---- 波形：底部对齐的柱状频谱（经典均衡器样式），幅度来自后端真实包络 ----
    //
    // 后端把音频切成 0.125 秒一段、每段 64 个短窗的包络；主线程那边已经把它
    // 插值成 46 根柱子并按起音/落音逐帧平滑过（radio_meter_step），这里只负责
    // 画：柱子从底线往上长，越高越亮，底下带一层淡倒影，顶上压一枚慢落的峰值帽。
    let wave = egui::Rect::from_min_max(
        egui::pos2(plate.left() + 28.0, pill.bottom() + 18.0),
        egui::pos2(plate.right() - 28.0, dial.top() - 14.0),
    );
    let bars = 46usize;
    let vals: Vec<f32> = if st.radio_bars.len() == bars {
        st.radio_bars.clone()
    } else {
        // 兜底（测试或旧状态）：直接从原始包络插值
        let src = st.live_wave.len();
        (0..bars)
            .map(|i| {
                if src >= 2 {
                    let pos = i as f32 / (bars - 1) as f32 * (src - 1) as f32;
                    let i0 = pos.floor() as usize;
                    let i1 = (i0 + 1).min(src - 1);
                    let w = pos - i0 as f32;
                    let ww = (1.0 - (w * std::f32::consts::PI).cos()) * 0.5;
                    st.live_wave[i0] * (1.0 - ww) + st.live_wave[i1] * ww
                } else {
                    0.0
                }
            })
            .collect()
    };
    let peaks: Vec<f32> = if st.radio_peaks.len() == bars {
        st.radio_peaks.clone()
    } else {
        vec![0.0; bars]
    };
    // 底线压到偏下：下面留一条给倒影，上面留出峰值帽的位置
    let base_y = wave.bottom() - (wave.height() * 0.20).max(10.0);
    let max_h = (base_y - wave.top() - 7.0).max(8.0);
    let refl_room = (wave.bottom() - base_y - 2.0).max(0.0);
    let slot = wave.width() / bars as f32;
    let bar_w = (slot * 0.58).max(2.0);
    // 底线：一根很淡的横线，静音时画面不至于空成一片
    p.line_segment(
        [egui::pos2(wave.left(), base_y), egui::pos2(wave.right(), base_y)],
        Stroke::new(1.0, egui::Color32::from_rgb(31, 37, 45)),
    );
    for i in 0..bars {
        let v = vals[i].clamp(0.0, 1.0);
        let x = wave.left() + slot * (i as f32 + 0.5);
        let h = (max_h * v).max(2.0);
        // 高的柱子更亮、偏青；低的沉一点，整排有层次不糊成一根色带
        let col = egui::Color32::from_rgb(
            (64.0 + 58.0 * v) as u8,
            (134.0 + 64.0 * v) as u8,
            (206.0 + 46.0 * v) as u8,
        );
        if v > 0.22 {
            // 柔光：同色低透明、宽一圈，像灯管在暗底上的一点晕
            p.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x - bar_w * 0.5 - 1.3, base_y - h - 1.5),
                    egui::pos2(x + bar_w * 0.5 + 1.3, base_y + 1.5),
                ),
                CornerRadius::same(2),
                egui::Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 24),
            );
        }
        // 倒影：底线下面一层淡的同色影子，高度约为柱子的 38%，不越过波区
        let rh = (h * 0.38).min(refl_room);
        if rh >= 1.5 {
            p.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x - bar_w * 0.5, base_y + 2.0),
                    egui::pos2(x + bar_w * 0.5, base_y + 2.0 + rh),
                ),
                CornerRadius::same(2),
                egui::Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 46),
            );
        }
        p.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x - bar_w * 0.5, base_y - h),
                egui::pos2(x + bar_w * 0.5, base_y),
            ),
            CornerRadius::same(2),
            col,
        );
        // 峰值帽：柱顶上方一小横，慢落（真电平表的 peak hold）
        let pv = peaks[i].clamp(0.0, 1.0);
        if pv > 0.03 {
            let py = base_y - max_h * pv - 4.0;
            p.rect_filled(
                egui::Rect::from_center_size(egui::pos2(x, py), egui::vec2(bar_w, 1.8)),
                CornerRadius::same(1),
                egui::Color32::from_rgb(162, 216, 255),
            );
        }
    }

    // ---- FM 刻度盘：玻璃窗 + 刻度 + 红色指针 ----
    p.rect_filled(dial, CornerRadius::same(theme::R_CARD), egui::Color32::from_rgb(12, 14, 18));
    p.rect_stroke(
        dial,
        CornerRadius::same(theme::R_CARD),
        Stroke::new(1.0, egui::Color32::from_rgb(48, 53, 62)),
        egui::StrokeKind::Inside,
    );
    // 玻璃反光：一条斜的淡白，别做成均匀灰
    p.rect_filled(
        egui::Rect::from_min_max(
            dial.left_top() + egui::vec2(1.0, 1.0),
            egui::pos2(dial.right() - 1.0, dial.top() + dial.height() * 0.35),
        ),
        CornerRadius::same(theme::R_CARD),
        egui::Color32::from_white_alpha(6),
    );

    let axis_y = dial.center().y + 4.0;
    let (lo, hi) = (87.0f32, 108.0f32);
    let dleft = dial.left() + 34.0;
    let dright = dial.right() - 34.0;
    p.line_segment(
        [egui::pos2(dleft, axis_y), egui::pos2(dright, axis_y)],
        Stroke::new(1.0, egui::Color32::from_rgb(150, 156, 168)),
    );
    // 刻度：0.2 MHz 一小格，整 MHz 长刻 + 数字（真机就是密密的细齿）
    let ticks = ((hi - lo) / 0.2).round() as i32;
    for i in 0..=ticks {
        let frac = i as f32 / ticks as f32;
        let x = dleft + (dright - dleft) * frac;
        let mhz = lo + (hi - lo) * frac;
        let integer = (mhz - lo).rem_euclid(1.0) < 0.05;
        let len = if integer { 10.0 } else { 5.0 };
        p.line_segment(
            [egui::pos2(x, axis_y), egui::pos2(x, axis_y + len)],
            Stroke::new(
                if integer { 1.0 } else { 0.8 },
                if integer {
                    egui::Color32::from_rgb(186, 192, 204)
                } else {
                    egui::Color32::from_rgb(108, 114, 126)
                },
            ),
        );
        if integer && (mhz.round() as i32) % 2 == 0 {
            p.text(
                egui::pos2(x, dial.top() + 10.0),
                egui::Align2::CENTER_CENTER,
                format!("{:.0}", mhz.round()),
                FontId::proportional(10.5),
                egui::Color32::from_rgb(164, 170, 184),
            );
        }
    }
    // 左边 FM / 右边 MHz：真机面板上的两个丝印
    p.text(
        egui::pos2(dial.left() + 12.0, dial.center().y - 10.0),
        egui::Align2::LEFT_CENTER,
        "FM",
        FontId::proportional(11.0),
        egui::Color32::from_rgb(170, 176, 188),
    );
    p.text(
        egui::pos2(dial.right() - 12.0, dial.center().y - 10.0),
        egui::Align2::RIGHT_CENTER,
        "MHz",
        FontId::proportional(10.5),
        egui::Color32::from_rgb(150, 156, 168),
    );

    // 指针：固定在这台「频率」上（按台名算，各台位置不同、不乱跳）
    let mut hash: u64 = 1469598103934665603;
    for b in name.as_bytes() {
        hash = (hash ^ *b as u64).wrapping_mul(1099511628211);
    }
    let freq = lo + (hash % 1000) as f32 / 1000.0 * (hi - lo);
    let fx = dleft + (dright - dleft) * ((freq - lo) / (hi - lo));
    // 弱信号时指针微微发抖：这是模拟表头的毛病，也是个「有信号」的暗示
    let jitter = if st.live_level > 0.05 { 0.0 } else { ((t * 9.0).sin()) * 0.6 };
    let nx = fx + jitter;
    // 指针和读数用强调蓝：红色留给 LIVE / 录制 / 警告，指针再用红会稀释语义
    let needle = egui::Color32::from_rgb(120, 180, 255);
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(nx - 2.6, dial.top() + 4.0),
            egui::pos2(nx + 2.6, dial.bottom() - 6.0),
        ),
        CornerRadius::same(3),
        egui::Color32::from_rgba_unmultiplied(76, 154, 255, 46),
    );
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(nx - 0.8, dial.top() + 6.0),
            egui::pos2(nx + 0.8, dial.bottom() - 8.0),
        ),
        CornerRadius::same(1),
        needle,
    );
    // 指针顶端的小三角
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(nx, dial.top() + 3.0),
            egui::pos2(nx - 4.0, dial.top() - 3.0),
            egui::pos2(nx + 4.0, dial.top() - 3.0),
        ],
        needle,
        Stroke::NONE,
    ));
    // 频率读数：挂在盘右下的一个暗盒里，像整机的数字显示
    let read = format!("{freq:.1} MHz");
    let rgal = p.layout_no_wrap(read.clone(), FontId::monospace(10.5), needle);
    let box_w = rgal.size().x + 16.0;
    let readbox = egui::Rect::from_min_max(
        egui::pos2(dial.right() - box_w - 10.0, dial.bottom() + 4.0),
        egui::pos2(dial.right() - 10.0, dial.bottom() + 22.0),
    );
    p.rect_filled(readbox, CornerRadius::same(3), egui::Color32::from_rgb(16, 18, 22));
    p.galley(
        egui::pos2(readbox.center().x - rgal.size().x * 0.5, readbox.center().y - rgal.size().y * 0.5),
        rgal,
        needle,
    );

    // 只有真的在播才持续重绘（25 帧足够）
    if !st.paused {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(40));
    }
}

fn audio_stage(ui: &egui::Ui, rect: egui::Rect, st: &UiState) {
    let p = ui.painter();
    let center = rect.center();

    // 中心一团很淡的蓝光：整块近黑底上只有文字会显得空。
    // 同心圆叠出来，不做动画——播放器平时是按需重绘，动画会逼着它一直刷新。
    for k in 0..5 {
        let r = rect.height() * (0.44 - k as f32 * 0.07);
        if r > 8.0 {
            p.circle_filled(center, r, ACCENT.gamma_multiply(0.004 + k as f32 * 0.004));
        }
    }

    // 左上角一枚小胶囊：解释「为什么没有画面」，省得以为播放器坏了
    let tag = "纯音频 · 无画面";
    let gal = p.layout_no_wrap(tag.to_string(), FontId::proportional(11.0), TEXT_DIM);
    let pad = egui::vec2(9.0, 3.0);
    let tag_rect =
        egui::Rect::from_min_size(rect.min + egui::vec2(14.0, 12.0), gal.size() + pad * 2.0);
    p.rect_filled(tag_rect, CornerRadius::same(theme::R_CARD), theme::SURFACE);
    p.galley(tag_rect.min + pad, gal, TEXT_DIM);

    let main_size = (rect.height() * 0.052).clamp(18.0, 44.0);
    let ratio = ((st.sub_style.fs_sub / st.sub_style.fs_main.max(1.0)).clamp(0.55, 1.0)) as f32;
    let wrap_w = (rect.width() * 0.78).max(160.0);

    match &st.caption {
        Some(c) => {
            let main = p.layout(
                c.main.clone(),
                FontId::proportional(main_size),
                TEXT,
                wrap_w,
            );
            let sub = (!c.sub.trim().is_empty()).then(|| {
                p.layout(
                    c.sub.clone(),
                    FontId::proportional(main_size * ratio),
                    TEXT_DIM,
                    wrap_w,
                )
            });
            let gap = (main_size * 0.5).max(8.0);
            let total = main.size().y + gap + sub.as_ref().map(|g| g.size().y).unwrap_or(0.0);
            // 稍微偏上：视觉重心在几何中心之上才稳，压到正中间会显得往下掉
            let mut y = center.y - total * 0.5 - rect.height() * 0.02;
            let x = center.x - main.size().x * 0.5;
            p.galley(egui::pos2(x, y), main.clone(), TEXT);
            y += main.size().y + gap;
            if let Some(g) = sub {
                let x = center.x - g.size().x * 0.5;
                p.galley(egui::pos2(x, y), g, TEXT_DIM);
            }
        }
        // 一句字幕都没有：给个空状态，说明不是界面坏了
        None if st.subtitle_cues == 0 => {
            hint_card(
                p,
                rect,
                "纯音频",
                "这份媒体还没有字幕，转录完会在这里逐句显示",
            );
        }
        // 句子之间的空隙：什么都不画。
        // 这里千万别塞提示卡片——每句话之间都会闪一下，比空着难看得多。
        None => {}
    }
}

/// 中央空状态卡片：标题 + 说明，左边一条强调色竖条。
///
/// 空视频区和纯音频共用同一套样式，省得两处各调一遍圆角描边。
fn hint_card(p: &egui::Painter, rect: egui::Rect, title: &str, sub: &str) {
    hint_card_text(p, rect, title, sub, None);
}

/// 带第三行小字（快捷键、补充说明）的空状态卡。
/// 三行时卡片加高 14px，避免文字贴着圆角。
fn hint_card_text(
    p: &egui::Painter,
    rect: egui::Rect,
    title: &str,
    sub: &str,
    hint: Option<&str>,
) {
    let w = (rect.width() - 48.0).clamp(200.0, 380.0);
    let h = if hint.is_some() { 110.0 } else { 96.0 };
    let card = egui::Rect::from_center_size(rect.center(), egui::vec2(w, h));
    p.rect_filled(card, CornerRadius::same(theme::R_WIN), theme::SURFACE);
    p.rect_stroke(
        card,
        CornerRadius::same(theme::R_WIN),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    // 左侧强调色小竖条，和顶栏那个呼应
    p.rect_filled(
        egui::Rect::from_min_size(
            card.left_top() + egui::vec2(0.0, 20.0),
            egui::vec2(3.0, if hint.is_some() { 62.0 } else { 56.0 }),
        ),
        CornerRadius::same(theme::R_TINY),
        ACCENT,
    );
    // 两行版沿用原来的间距；三行版把标题抬高、sub 居中、hint 落在下面
    let (dy_title, dy_sub, dy_hint) = if hint.is_some() {
        (-24.0, 0.0, 24.0)
    } else {
        (-12.0, 14.0, 0.0)
    };
    p.text(
        card.center() + egui::vec2(0.0, dy_title),
        egui::Align2::CENTER_CENTER,
        title,
        FontId::proportional(16.0),
        TEXT,
    );
    p.text(
        card.center() + egui::vec2(0.0, dy_sub),
        egui::Align2::CENTER_CENTER,
        sub,
        FontId::proportional(12.0),
        TEXT_DIM,
    );
    if let Some(ht) = hint {
        p.text(
            card.center() + egui::vec2(0.0, dy_hint),
            egui::Align2::CENTER_CENTER,
            ht,
            FontId::proportional(10.5),
            TEXT_FAINT,
        );
    }
}

/// 空画面（还没打开任何媒体）：logo 在中央，提示卡跟在下面，整组垂直居中。
/// 窗口矮的时候先缩 logo，实在放不下就只留提示卡。
fn empty_stage(
    p: &egui::Painter,
    rect: egui::Rect,
    logo: Option<egui::TextureId>,
    title: &str,
    sub: &str,
    hint: Option<&str>,
) {
    let card_h: f32 = if hint.is_some() { 110.0 } else { 96.0 };
    const GAP: f32 = 26.0;
    let logo_side = 128.0f32.min(rect.height() - card_h - GAP - 24.0);
    let show_logo = logo.is_some() && logo_side >= 48.0;
    let total = if show_logo {
        logo_side + GAP + card_h
    } else {
        card_h
    };
    let top = rect.center().y - total / 2.0;
    if let (Some(tex), true) = (logo, show_logo) {
        let logo_rect = egui::Rect::from_center_size(
            egui::pos2(rect.center().x, top + logo_side / 2.0),
            egui::vec2(logo_side, logo_side),
        );
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        // logo 背后一圈很淡的强调色柔光：空窗口不再是一块死黑，
        // 首屏有个视觉中心。用同心圆叠透明度，比画渐变省事。
        for k in 1..=8u32 {
            let r = logo_side * (0.40 + 0.055 * k as f32);
            p.circle_filled(
                logo_rect.center(),
                r,
                ACCENT.gamma_multiply(0.006 + 0.004 * (9 - k) as f32),
            );
        }
        p.image(tex, logo_rect, uv, egui::Color32::WHITE);
    }
    let card_rect = egui::Rect::from_center_size(
        egui::pos2(rect.center().x, top + total - card_h / 2.0),
        rect.size(),
    );
    hint_card_text(p, card_rect, title, sub, hint);
}

/// 拖/点时间轴时的「磁性吸附」：只吸块的首尾两条边。
///
/// 只在 `tol`（按像素换算成秒，6px 左右）以内才吸，其它位置原样返回——
/// 这样指针在块的中段、在两句之间的空隙里都能自由停住，不会被整块吞掉。
/// 以前点时间轴会 `pick_cue` 选最近一句并跳到句首，观感就是「指针被吸到块上」。
fn snap_to_cue_edge(t: f64, spans: &[(f64, f64)], tol: f64) -> f64 {
    let mut best = t;
    let mut best_d = tol;
    for (s, e) in spans {
        for edge in [*s, *e] {
            let d = (edge - t).abs();
            if d < best_d {
                best_d = d;
                best = edge;
            }
        }
    }
    best
}

/// 进度条（带字幕区间）。
///
/// 视觉：一条 6px 胶囊，悬停时涨到 8px、把手放大并带光晕；
/// 未播部分是暗轨，已播部分是强调色。方案 2 里整条会加高到 14px——
/// 每句一个色块，块太矮就糊成一条，看不出「哪里是一句、哪里是空隙」。
///
/// 交互的两个坑（别改回去）：
/// - 感知里必须**同时**有 `click` 和 `drag`：只给 click 的话
///   `dragged()` 永远为假，表现就是「只能点，不能拖」；
/// - 拖动要跟手必须用 `hover_pos()`，`interact_pointer_pos()` 是按下那一刻的位置，
///   用它就成了「一直跳到按下的那一点」。
fn progress_bar(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    // 直播没有时长：进度条画不出「播到哪了」，拖也没用（mpv 对直播不给 seek）。
    // 这里只留一条静止的轨道 + 左端一小段强调色，表示「正在播」。
    if st.live_title.is_some() {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), if st.edit_mode == SubtitleEditMode::Timeline {
                TIMELINE_ROW_H
            } else {
                PROGRESS_ROW_H
            }),
            egui::Sense::hover(),
        );
        let rail = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 6.0));
        let painter = ui.painter();
        painter.rect_filled(rail, CornerRadius::same(theme::R_TINY), theme::RAIL);
        painter.rect_filled(
            egui::Rect::from_min_size(rail.left_top(), egui::vec2(56.0, rail.height())),
            CornerRadius::same(theme::R_TINY),
            ACCENT_DEEP,
        );
        return;
    }

    // 没打开任何媒体：只画一条静止轨道，不画手柄和进度
    // （空窗口时一个停在最左端的白点看着像「进度卡在 0」）
    if !st.has_media {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), if st.edit_mode == SubtitleEditMode::Timeline {
                TIMELINE_ROW_H
            } else {
                PROGRESS_ROW_H
            }),
            egui::Sense::hover(),
        );
        let rail = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 4.0));
        ui.painter()
            .rect_filled(rail, CornerRadius::same(theme::R_TINY), theme::RAIL);
        return;
    }

    let timeline = st.edit_mode == SubtitleEditMode::Timeline;
    // 方案 2：16px 刻度带 + 一整条块轨，块能拖
    let row_h = if timeline { TIMELINE_ROW_H } else { PROGRESS_ROW_H };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::click_and_drag(),
    );
    let dur = if st.duration > 0.0 { st.duration } else { 1.0 };

    // 可见窗口：没放大时 span 就是全片（老行为），放大后只显示一段。
    // 缩放/平移的夹紧放在 main，这里只负责「怎么摆」。
    let view_span = if timeline {
        let want = st.timeline_view.1;
        if want <= 0.0 || want > dur {
            dur
        } else {
            want
        }
    } else {
        dur
    };
    let view_start = if view_span >= dur {
        0.0
    } else {
        st.timeline_view.0.clamp(0.0, dur - view_span)
    };
    let active = response.hovered() || response.dragged();

    let rail_h = if timeline {
        // 时间轴那一整块就是轨道：块轨要有厚度，才拖得动
        TIMELINE_BLOCK_H
    } else if active {
        8.0
    } else {
        6.0
    };
    let rail = if timeline {
        egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.top() + TIMELINE_TICKS_H),
            egui::vec2(rect.width(), rail_h),
        )
    } else {
        egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), rail_h))
    };
    let round = CornerRadius::same(theme::R_TINY);
    let painter = ui.painter().clone();

    // 时间轴底色用近乎纯黑的 BG：波形要在它上面才看得清，
    // 普通进度条仍用亮一点的 RAIL（细条上不需要层次）。
    painter.rect_filled(rail, round, if timeline { theme::BG } else { theme::RAIL });
    if timeline {
        // 轨道一圈 1px 内描边：块轨和刻度带、底边之间有个明确的边界，
        // 不然近黑底色直接融进底栏，看着像「块浮在空气里」。
        painter.rect_stroke(
            rail,
            round,
            Stroke::new(1.0, theme::BORDER),
            egui::StrokeKind::Inside,
        );
    }

    // ---- 波形：直接铺在时间轴轨上当背景 ----
    // 数据是后端算的峰值（每 20ms 一个 min/max，见 app/waveform.py），
    // 这里按「可见窗口 → 像素列」重新聚合，所以放大到 1 秒也能看出波包，
    // 而不是一张贴上去、一缩放就糊的图。
    // 字幕块是半透明的（见下面 1819 附近），波形从块底下透出来，
    // 于是「这句在哪一段声音上」一眼能对上，也不额外占高度。
    if timeline {
        if let Some(w) = &st.waveform {
            if !w.is_empty() {
                let wave = egui::Rect::from_min_max(
                    egui::pos2(rail.left(), rail.top() + 3.0),
                    egui::pos2(rail.right(), rail.bottom() - 3.0),
                );
                let wpx = wave.width().max(1.0) as usize;
                let half = (wave.height() * 0.5 - 1.0).max(1.0);
                let mid = wave.center().y;
                // 波形压暗一档：它是背景参照，不该和字幕块抢视线。
                // 块里的原文小字也要压在它上面看得清。
                let wave_col = theme::WAVE.gamma_multiply(0.5);
                for i in 0..wpx {
                    let t0 = view_start + i as f64 / wpx as f64 * view_span;
                    let t1 = view_start + (i + 1) as f64 / wpx as f64 * view_span;
                    let (lo, hi) = w.range(t0, t1);
                    let x = wave.left() + i as f32;
                    let y_a = mid - (hi * half).clamp(-half, half);
                    let y_b = mid - (lo * half).clamp(-half, half);
                    let y0 = y_a.min(y_b);
                    let y1 = y_a.max(y_b).max(y0 + 1.0);
                    painter.rect_filled(
                        egui::Rect::from_min_max(egui::pos2(x, y0), egui::pos2(x + 1.0, y1)),
                        CornerRadius::ZERO,
                        wave_col,
                    );
                }
            }
        }
    }

    // 时间 → 轨上 x。缩放/平移只改这一个映射，其它绘制照旧。
    let x_of = |t: f64| rail.left() + ((t - view_start) / view_span) as f32 * rail.width();
    // 播放头落在窗口外时钉在端点上：至少还看得出「它跑到视野外面了」
    let played_to = st.position.clamp(view_start, view_start + view_span);

    // 已播部分先铺：后面画的字幕块要压在它上面，否则整片蓝底把块吃掉了。
    //
    // 时间轴模式（方案 2）**不铺这块**：蓝底一铺，播放过的区域所有块都糊成
    // 一片蓝，根本看不出那里有几句、边界在哪。时间轴上播放位置只由播放头
    // （2px 竖线）表达。
    if played_to > view_start && !timeline {
        let played = egui::Rect::from_min_max(
            rail.left_top(),
            egui::pos2(x_of(played_to), rail.bottom()),
        );
        painter.rect_filled(played, round, ACCENT_DEEP);
        // 已播段顶部一条 1.5px 的亮线：细轨道上做不出渐变，
        // 一条高光就能让「播放过的部分」亮起来、和暗轨分开两档。
        painter.rect_filled(
            egui::Rect::from_min_max(
                played.min,
                egui::pos2(played.max.x, played.min.y + 1.5),
            ),
            CornerRadius {
                nw: round.nw,
                ne: round.ne,
                sw: 0,
                se: 0,
            },
            ACCENT,
        );
    }

    // 时间轴模式下刻度带常驻：步长按「相邻标签至少隔 78px」挑，
    // 全片视图也不会糊成一条；不给刻度的话块轨上没有任何时间参照。
    if timeline {
        paint_time_ticks(&painter, rect, rail, view_start, view_span, x_of);
    }

    // 拖时间轴时指针要跟手：preview seek 有 120ms 节流，mpv 还会落到最近的
    // 关键帧上，光用 `st.position` 画指针会长时间钉在旧位置，看着就像被吸在
    // 某一块上。拖动期间直接拿鼠标位置画（并按块的首尾轻微吸附）。
    // 拖的是字幕块时不跟手——那会儿播放位置压根不该动。
    let snap_tol = 6.0 / rail.width().max(1.0) as f64 * view_span;

    // 每句字幕一个区间色块：起点到终点。
    //
    // 用区间而不是「起点一根刻度」：校对时真正要看的是「这句多长、两句之间
    // 空了多久、哪里扎堆」。块会细到 1–2px 时保证至少 1px，靠色差区分相邻块。
    //
    // 方案 2 里这些块可以直接拖：拖块中间 = 整体平移，拖左右 7px 边缘 = 改
    // 起点/终点。拖动只发绝对值（`SetCueSpan`），夹紧全交给 table——
    // 这样每帧重算目标，不会像「累积 delta」那样越拖越快。
    let drag_id = cue_drag_id(ui);
    // 当前的指针位置（每帧都要重读）。`interact_pointer_pos()` 是「按下那一刻」
    // 的位置，拿它算拖动位移会恒等于 0——块按住了不动就是这么来的。
    let press_pos = ui
        .ctx()
        .input(|i| i.pointer.latest_pos().or(i.pointer.interact_pos()));
    // 指向的位置（块 hover / 光标形状都靠它判断，块自己没有 widget 了）
    let hover_pos = ui.ctx().input(|i| i.pointer.hover_pos());
    // 主键是否真的按着。egui 的 `dragged()` 在丢了 mouse-up 的环境里会一直
    // 为真，所以「能不能继续跟手」「结束要不要清记录」都以这个为准。
    let pointer_down = ui.ctx().input(|i| i.pointer.primary_down());
    // 按下原点 + 是否已经离开原点 3px 以上。块拖动只认这两个事实，
    // 不依赖 egui 的 drag 判定（它会把「按下与移动同帧」判成 click）。
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let moved = match (press_origin, press_pos) {
        (Some(a), Some(b)) => (b - a).length() > 3.0,
        _ => false,
    };
    let cue_drag = ui.ctx().data(|d| d.get_temp::<(usize, u8, f64, f64, f64)>(drag_id));
    let dragging_cue = matches!(cue_drag, Some((d, _, _, _, _)) if d != usize::MAX);
    let drag_t: Option<f64> = if response.dragged() && !dragging_cue {
        press_pos.map(|p| {
            let f = ((p.x - rail.left()) / rail.width()).clamp(0.0, 1.0) as f64;
            let raw = view_start + f * view_span;
            if timeline {
                snap_to_cue_edge(raw, &st.cue_spans, snap_tol)
            } else {
                raw
            }
        })
    } else {
        None
    };
    // 正在拖时间轴指针：这期间**冻结所有块的 hover 效果**。
    // 指针划过时相邻块的命中区会互相抢 hover，而 hot 会把块补宽到 3px、
    // 变亮、画白条——于是拖一下指针，前后几块就轮着变宽变亮，看着在闪。
    let seek_dragging = response.dragged() || response.drag_stopped();
    // 拖动期间冻结「当前句」高亮：preview seek 落在最近关键帧上，位置会在
    // 句边界附近来回跳，`timeline_cue` 跟着变，就是好几块轮流亮起来在闪。
    let sel_id = ui.make_persistent_id("timeline_seek_sel");
    if response.drag_started() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(sel_id, st.timeline_cue));
    }
    let sel_cue = if seek_dragging {
        ui.ctx()
            .data(|d| d.get_temp::<Option<(f64, f64)>>(sel_id))
            .flatten()
    } else {
        st.timeline_cue
    };
    // 悬停信息牌的内容（块中心 x + 文案）。循环里只记，循环后统一画在最上层。
    let mut hover_chip: Option<(f32, String)> = None;
    for (i, (start, end)) in st.cue_spans.iter().enumerate() {
        let x0 = x_of(*start);
        let x1 = x_of(*end);
        if x1 < rail.left() || x0 > rail.right() {
            continue;
        }
        let x0 = x0.max(rail.left());
        let x1 = x1.min(rail.right()).max(x0 + 1.0);
        let past = x0 < x_of(played_to);
        let pad = if timeline { 2.0 } else { 1.0 };
        // 右侧收 1px 当分隔缝：放大后相邻两句的块颜色本来就接近，没有缝就
        // 连成一整条，看不出「这是一句、那是一句」。全片视图（块只有 1~2px）
        // 不留缝，否则整条会碎成斑马线。命中区仍按完整区间算。
        let bx1 = if timeline && x1 - x0 >= 4.0 {
            x1 - 1.0
        } else {
            x1
        };
        let block = egui::Rect::from_min_max(
            egui::pos2(x0, rail.top() + pad),
            egui::pos2(bx1, rail.bottom() - pad),
        );
        if !timeline {
            painter.rect_filled(
                block,
                CornerRadius::same(theme::R_TINY),
                if past { theme::TICK } else { theme::RAIL_LIGHT },
            );
            continue;
        }

        let selected = matches!(sel_cue, Some((s, e)) if (s - start).abs() < 1e-6 && (e - end).abs() < 1e-6);
        // 命中区两侧各外扩 3px、上下各多 2px。1242 句铺满 1280px 时每块只有 1px，
        // 不外扩就等于「鼠标根本抠不到」，看着像没这个功能。
        // 相邻块的命中区会重叠，落到索引大（后加入）的那一块上——放大之后才点得准。
        let hit = egui::Rect::from_min_max(
            egui::pos2((x0 - 3.0).max(rail.left()), block.min.y - 2.0),
            egui::pos2((x1 + 3.0).min(rail.right()).max(x0 + 6.0), block.max.y + 2.0),
        );
        // 块不建自己的 widget。只要在轨上再放一个可交互 widget，它就会把按下
        // 事件从整条轨手里抢走（哪怕只声明 click）：整条 response 拿不到 press，
        // `drag_started()` 永远不触发，块就「怎么按都拖不动」。所以命中判断全用
        // 几何来做，手势只由整条轨这一个 widget 负责。
        let under_pointer = hover_pos.map(|p| hit.contains(p)).unwrap_or(false);
        // 拖指针期间只认「自己这块在被拖」，不再看 hover——否则相邻块会跟着
        // 指针的每一像素轮流点亮、补宽，看起来就是一片闪烁。
        let mine_in_hand = matches!(cue_drag, Some((d, _, _, _, _)) if d == i);
        let hot = mine_in_hand || (!seek_dragging && under_pointer);
        // 块本身可能只有 1px：抓到时补到至少 3px，才看得出抓到的是哪一句
        let shown = egui::Rect::from_min_max(
            block.min,
            egui::pos2(if hot { bx1.max(x0 + 3.0) } else { bx1 }, block.max.y),
        );
        painter.rect_filled(
            shown,
            CornerRadius::same(theme::R_TINY),
            // 时间轴上所有块同色：已播/未播不再是两种灰，否则播放过一次，
            // 播放过的区域就变成另一种颜色，和相邻块的分界线又糊掉。
            if hot {
                theme::BLOCK_HOT
            } else if selected {
                theme::BLOCK_SEL
            } else {
                theme::BLOCK
            },
        );
        if selected || hot {
            painter.rect_stroke(
                shown,
                CornerRadius::same(theme::R_TINY),
                Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        // 顶帽：块顶上一条 2px 亮线，普通块用 TICK、选中/悬停用强调色。
        // 有了它一排块才像「一条条卡片」，而不是一片平涂的色块。
        if shown.width() >= 3.0 {
            let cap = egui::Rect::from_min_size(shown.min, egui::vec2(shown.width(), 2.0));
            painter.rect_filled(
                cap,
                CornerRadius {
                    nw: theme::R_TINY,
                    ne: theme::R_TINY,
                    sw: 0,
                    se: 0,
                },
                if hot || selected { ACCENT } else { theme::TICK },
            );
        }
        // 块够宽就把原文直接画进去（裁到块内）：校对时不用点开也认得出是哪一句。
        if shown.width() >= 48.0 {
            if let Some(txt) = st
                .cue_texts
                .get(i)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                let inner = egui::Rect::from_min_max(
                    egui::pos2(shown.min.x + 6.0, shown.min.y + 2.0),
                    egui::pos2(shown.max.x - 4.0, shown.max.y),
                );
                // 文字底下垫一条半透明暗带：波形是贯穿整条轨的，
                // 不垫的话波形柱会从字里穿过去，小字根本读不清。
                let band = egui::Rect::from_min_max(
                    egui::pos2(shown.min.x + 2.0, shown.center().y - 7.0),
                    egui::pos2(shown.max.x - 2.0, shown.center().y + 8.0),
                );
                painter.rect_filled(
                    band,
                    CornerRadius::same(2),
                    theme::BG.gamma_multiply(0.72),
                );
                painter.with_clip_rect(inner).text(
                    egui::pos2(inner.left(), shown.center().y + 1.0),
                    egui::Align2::LEFT_CENTER,
                    txt,
                    egui::FontId::proportional(11.0),
                    if hot || selected {
                        theme::TEXT
                    } else {
                        theme::TEXT_DIM
                    },
                );
            }
        }
        // 悬停信息牌：起止 + 时长 + 原文。块太窄看不全时靠它一次给全。
        if under_pointer && !seek_dragging && !mine_in_hand {
            let mut label = format!(
                "{} → {} · {:.2}s",
                clock_precise(*start),
                clock_precise(*end),
                end - start
            );
            if let Some(t) = st.cue_texts.get(i) {
                let one = t.replace('\n', " ");
                let one = one.trim();
                if !one.is_empty() {
                    label.push_str("  ");
                    label.push_str(one);
                }
            }
            hover_chip = Some((block.center().x, label));
        }
        // 宽到 20px 以上才有「两端」可言：更窄的时候只做整块平移，
        // 否则 1px 的块永远只会被当成拖端点，整句挪不动。
        let grabbable = x1 - x0 >= 20.0;
        if hot {
            let at = ui.ctx().input(|i| i.pointer.hover_pos());
            let icon = match at {
                Some(_) if mine_in_hand => egui::CursorIcon::Grabbing,
                Some(p) if grabbable && (p.x - x0).abs() <= 7.0 => {
                    egui::CursorIcon::ResizeHorizontal
                }
                Some(p) if grabbable && (x1 - p.x).abs() <= 7.0 => {
                    egui::CursorIcon::ResizeHorizontal
                }
                Some(_) => egui::CursorIcon::Grab,
                None => egui::CursorIcon::Grab,
            };
            ui.ctx().set_cursor_icon(icon);
            // 两个端点各画一根白条：告诉用户「这里能拖」。
            // 白条必须整体落在块内部——中心放在 x0 / x1 上会各溢出 1.5px，
            // 正好盖到前一句尾巴和后一句开头，看起来像邻居多长出一个圆头。
            if grabbable {
                for gx in [block.left() + 1.5, block.right() - 1.5] {
                    let grip = egui::Rect::from_center_size(
                        egui::pos2(gx, block.center().y),
                        egui::vec2(3.0, block.height() - 10.0),
                    );
                    painter.rect_filled(grip, CornerRadius::same(theme::R_TINY), Color32::WHITE.gamma_multiply(0.6));
                }
            }
        }

        if response.clicked() && under_pointer {
            actions.push(UiAction::EditCue(i));
        }
        // —— 拖动（由整条 response 统一路由，见上）——
        // 这里**不用 egui 的 `drag_started()/dragged()`**：它们依赖 egui 自己的
        // 「决定开始拖」时机，按下的那一帧如果和移动落在同一个事件批次里
        // （自动化、快速甩动都是这样），那一帧就被判成 click，块永远抓不起来。
        // 改用最原始的事实：主键按着 + 指针离按下原点超过 3px。
        if moved && pointer_down && !dragging_cue {
            if let Some(p) = press_origin {
                if hit.contains(p) {
                    let grab = view_start + ((p.x - rail.left()) / rail.width()) as f64 * view_span;
                    // 贴边 7px 内算「拖这一端」，否则整体挪；太窄的块只整体挪。
                    // ⚠️ 类型必须和读取时的 `(usize, u8, f64, f64, f64)` 完全一致：
                    // 这里若让字面量自己推断成 i32，写进去的是 `(usize, i32, …)`，
                    // `get_temp` 按 u8 取会类型对不上、永远返回 None——表现就是
                    // 记录写进去了但每帧都读不到，块一动不动。
                    let mode: u8 = if !grabbable {
                        0
                    } else if p.x - x0 <= 7.0 {
                        1
                    } else if x1 - p.x <= 7.0 {
                        2
                    } else {
                        0
                    };
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(drag_id, (i, mode, *start, *end, grab)));
                }
            }
        }
        if pointer_down && moved {
            let cur = ui
                .ctx()
                .data(|d| d.get_temp::<(usize, u8, f64, f64, f64)>(drag_id));
            if let Some((di, mode, gs, ge, grab)) = cur {
                if di == i {
                    if let Some(p) = press_pos {
                        let t = view_start + ((p.x - rail.left()) / rail.width()) as f64 * view_span;
                        let (s, e) = match mode {
                            // 整体挪：抓点跟着鼠标走
                            0 => {
                                let dlt = t - grab;
                                (gs + dlt, ge + dlt)
                            }
                            // 拖左缘：终点钉住
                            1 => (t.min(ge - 0.05), ge),
                            // 拖右缘：起点钉住
                            _ => (gs, t.max(gs + 0.05)),
                        };
                        actions.push(UiAction::SetCueSpan {
                            index: i,
                            start: s.max(0.0),
                            end: e.max(0.0),
                        });
                    }
                }
            }
        }
    }

    // 当前句的高亮已经画在块自己身上（`selected` 那一档 + 描边），
    // 这里不再额外套一圈「外壳」：外壳上下各比块大 3px、还是填充色，
    // 一放大就会盖住相邻块，让人分不清相邻块到底在哪。

    // 播放头：时间轴用「2px 竖线 + 顶上一个小标记」——圆点半径 5~7px 会
    // 压住正在改的那一块，也容易被误认成名一个块。普通进度条还是圆点。
    // 拖动中画在鼠标处（`drag_t`），否则播放头永远慢半拍。
    let x_play = x_of(drag_t.unwrap_or(played_to));
    if timeline {
        painter.line_segment(
            [egui::pos2(x_play, rect.top()), egui::pos2(x_play, rail.bottom())],
            Stroke::new(2.0, ACCENT),
        );
        painter.rect_filled(
            egui::Rect::from_center_size(
                egui::pos2(x_play, rect.top() + 6.0),
                egui::vec2(7.0, 8.0),
            ),
            CornerRadius::same(theme::R_TINY),
            ACCENT,
        );
        // 播放头时间牌：刻度带里跟着指针走的小标签，拖动时显示的是鼠标处的时间。
        // 没有它就只能靠刻度估位置，拖块时对不上小数位。
        let label = clock_precise(drag_t.unwrap_or(played_to));
        let font = egui::FontId::proportional(10.0);
        let w = painter
            .layout_no_wrap(label.clone(), font.clone(), theme::BG)
            .size()
            .x
            + 10.0;
        let mut cx = x_play + 6.0;
        if cx + w > rect.right() {
            cx = x_play - 6.0 - w;
        }
        let chip = egui::Rect::from_min_size(egui::pos2(cx, rect.top() + 0.5), egui::vec2(w, 14.0));
        painter.rect_filled(chip, CornerRadius::same(theme::R_CTRL), ACCENT);
        painter.text(
            egui::pos2(chip.left() + 5.0, chip.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            font,
            theme::BG,
        );
    } else {
        // 把手：静止时是小圆点，指上去变大并带一圈光晕
        let knob = egui::pos2(x_play, rail.center().y);
        let knob_r = if active { 7.0 } else { 5.0 };
        if active {
            painter.circle_filled(knob, knob_r + 5.0, ACCENT.gamma_multiply(0.22));
        }
        painter.circle_filled(knob, knob_r, Color32::WHITE);
    }

    if timeline {
        // 悬停信息牌：画在刻度带里、跟着块走。纯绘制，不建 widget，
        // 所以不会从整条轨手里抢走按下事件（块能拖全靠整条轨那一个 widget）。
        if let Some((cx, label)) = hover_chip {
            let font = egui::FontId::proportional(11.0);
            let w = (painter
                .layout_no_wrap(label.clone(), font.clone(), theme::TEXT)
                .size()
                .x
                + 14.0)
                .min(380.0);
            let h = 15.0;
            let x = (cx - w * 0.5).clamp(rect.left(), (rect.right() - w).max(rect.left()));
            let chip = egui::Rect::from_min_size(egui::pos2(x, rect.top() + 0.5), egui::vec2(w, h));
            painter.rect_filled(chip, CornerRadius::same(theme::R_CTRL), theme::SURFACE_HI);
            painter.rect_stroke(
                chip,
                CornerRadius::same(theme::R_CTRL),
                Stroke::new(1.0, theme::BORDER),
                egui::StrokeKind::Inside,
            );
            let inner = egui::Rect::from_min_max(
                egui::pos2(chip.left() + 7.0, chip.top()),
                egui::pos2(chip.right() - 7.0, chip.bottom()),
            );
            painter.with_clip_rect(inner).text(
                egui::pos2(inner.left(), chip.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                font,
                theme::TEXT,
            );
        }

        // 底部全片视口条：放大之后能一眼看出「现在看的是全片哪一段」。
        // 只画不碰，不新增手势（整条轨的点击/拖动已经排满了）。
        let mini = egui::Rect::from_min_max(
            egui::pos2(rail.left(), rail.bottom() + 1.0),
            egui::pos2(rail.right(), rect.bottom()),
        );
        if mini.height() >= 1.0 {
            painter.rect_filled(mini, CornerRadius::same(1), theme::RAIL);
            let full = dur.max(0.001);
            let v0 = mini.left() + (view_start / full).clamp(0.0, 1.0) as f32 * mini.width();
            let v1 =
                mini.left() + ((view_start + view_span) / full).clamp(0.0, 1.0) as f32 * mini.width();
            let win = egui::Rect::from_min_max(
                egui::pos2(v0, mini.top()),
                egui::pos2(v1.max(v0 + 2.0), mini.bottom()),
            );
            let zoomed = view_span < dur * 0.999;
            painter.rect_filled(
                win,
                CornerRadius::same(1),
                if zoomed { ACCENT_DEEP } else { theme::TICK },
            );
        }
    }

    let pointer = if response.dragged() || response.drag_stopped() {
        response.hover_pos().or_else(|| response.interact_pointer_pos())
    } else {
        response.interact_pointer_pos()
    };
    if let Some(pos) = pointer {
        let f = ((pos.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
        let raw = view_start + f as f64 * view_span;
        // 时间轴上只做「块首尾 6px 内吸附」，其余位置原样。
        // 点击/拖动一律是「把播放位置挪到这里」，不再顺带选中某一句——
        // 选中句子要靠点那块本身（块的 click 会发 EditCue），
        // 否则点哪都被吸到句首，指针就没法自由挪了。
        let target = if timeline {
            snap_to_cue_edge(raw, &st.cue_spans, snap_tol)
        } else {
            raw
        };
        // 正在拖某一块字幕时，整条轨就不要再去 seek 了：
        // 两个手势叠在一起会让画面跟着跳、块也跟着抖。
        let cue_in_hand = matches!(
            ui.ctx()
                .data(|d| d.get_temp::<(usize, u8, f64, f64, f64)>(drag_id)),
            Some((d, _, _, _, _)) if d != usize::MAX
        );
        if pointer_down && moved && !cue_in_hand {
            actions.push(UiAction::SeekPreview(target));
        } else if response.drag_stopped() && !cue_in_hand {
            // 松手帧的 hover_pos 通常就是最终位置；必须补最后一次，
            // 否则节流可能让画面停在倒数第二个预览点。
            actions.push(UiAction::SeekFinal(target));
        } else if response.clicked() {
            actions.push(UiAction::Seek(target));
        }
    } else if response.drag_stopped() {
        // 极端情况下松手时没有指针坐标：至少按当前位置结束拖动状态。
        actions.push(UiAction::SeekFinal(st.position.clamp(0.0, dur)));
    }

    // 右键：在时间轴上弹「新建字幕块 / 拆分这一句」小菜单。
    // 位置和内容都按右键那一刻算好（行号是按下位置覆盖的那一句，没有就 None，
    // 菜单里「拆分」那一项跟着变灰）。
    if timeline && response.secondary_clicked() {
        if let Some(p) = ui
            .ctx()
            .input(|i| i.pointer.interact_pos())
            .or(hover_pos)
        {
            if rail.contains(p) || rect.contains(p) {
                let f = ((p.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
                let t = view_start + f as f64 * view_span;
                let row = st
                    .cue_spans
                    .iter()
                    .position(|(s, e)| t >= *s && t <= *e);
                actions.push(UiAction::OpenTimelineMenu {
                    at: p,
                    time: t,
                    row,
                });
            }
        }
    }

    // 缩放在轨上操作，像剪辑软件一样：Ctrl+滚轮以鼠标位置为锚点放大/缩小，
    // 裸滚轮慢翻（一屏 1/8），Shift+滚轮快翻（半屏）。
    //
    // 判定用「指针在不在时间轴矩形里」而不是 `response.hovered()`：块上
    // 各有一个 `interact`，指针落在块上时整条的 hover 是 false——
    // 1242 句几乎铺满整条轨，就会变成「有时缩放有效、有时完全没反应」。
    let over_timeline = ui.rect_contains_pointer(rect);
    if timeline && over_timeline && !response.dragged() {
        let (zoom, scroll_y, shift, ctrl) = ui.input(|i| {
            (
                i.zoom_delta(),
                i.smooth_scroll_delta.y,
                i.modifiers.shift,
                i.modifiers.ctrl || i.modifiers.command,
            )
        });
        let anchor_x = ui
            .input(|i| i.pointer.hover_pos())
            .map(|p| p.x)
            .unwrap_or(rail.center().x);
        let af = ((anchor_x - rail.left()) / rail.width()).clamp(0.0, 1.0) as f64;
        // 两条路径都认：egui 给的 zoom_delta（触摸板捏合/系统缩放），
        // 以及 Ctrl+滚轮——有些环境里后者不一定合成成 zoom_delta。
        let factor = if (zoom - 1.0).abs() > 1e-3 {
            zoom as f64
        } else if ctrl && scroll_y.abs() > 0.0 {
            1.0 + (scroll_y as f64 / 120.0) * 0.15
        } else {
            1.0
        };
        if factor > 1.0 + 1e-3 || factor < 1.0 - 1e-3 {
            // 锚点下的时间在缩放前后落在同一像素上，手才有「抓得住」的感觉
            let new_span = clamp_timeline_span(view_span / factor, dur);
            let t_anchor = view_start + af * view_span;
            let new_start = (t_anchor - af * new_span).clamp(0.0, (dur - new_span).max(0.0));
            // 到极限了：span 没变化、起点也没变化，就别再发动作了——
            // 每次滚轮都发一遍会让面板重算、看着像在原地抖。
            let moved = (new_span - view_span).abs() > 1e-9
                || (new_start - view_start).abs() > 1e-9;
            if moved {
                actions.push(UiAction::TimelineView {
                    start: new_start,
                    span: new_span,
                });
            }
        } else if !ctrl && scroll_y.abs() > 0.0 {
            let k = if shift { 0.5 } else { 0.12 };
            let delta = -(scroll_y as f64 / 120.0) * view_span * k;
            let new_start = (view_start + delta).clamp(0.0, (dur - view_span).max(0.0));
            actions.push(UiAction::TimelineView {
                start: new_start,
                span: view_span,
            });
        }
        if active {
            // 贴右下角：右上角要和刻度标签抢位置
            painter.text(
                egui::pos2(rect.right() - 4.0, rect.bottom() - 1.0),
                egui::Align2::RIGHT_BOTTOM,
                "Ctrl+滚轮 缩放 · 滚轮 平移",
                egui::FontId::proportional(9.5),
                TEXT_FAINT,
            );
        }
    }

    // 松手后把手势记录清成空闲。放在最后：`pointer` 那一段还要靠它判断
    // 「这次拖动是拉块、不是拖指针」，先清了就会多补一次 SeekFinal。
    // 判据用「指针真的还按着吗」而不是 `drag_stopped()`：后者依赖 mouse-up
    // 事件，丢了就一直不触发，块会一直粘着鼠标。
    if timeline && !pointer_down && dragging_cue {
        ui.ctx()
            .data_mut(|d| d.insert_temp(drag_id, (usize::MAX, 0u8, 0.0, 0.0, 0.0)));
    }
}

/// 时间轴上正在拖的那个块：(行号, 模式 0=整体/1=左缘/2=右缘, 原起点, 原终点, 抓点时间)
///
/// 存在 egui 的临时数据里（不是 UiState）：拖动是本帧内的连续动作，
/// 主线程不需要知道，也不需要落盘。行号 `usize::MAX` 表示空闲。
///
/// ⚠️ 这个 Id 必须**跨帧稳定**。早前用的是 `egui::Id::unique(..)`，它每次
/// 调用都返回新的全局 Id，等于每帧换一把钥匙：上一帧写进去的状态下一帧
/// 读不到，块拖动的位移永远是 0，表现就是「按住不动」。
fn cue_drag_id(ui: &egui::Ui) -> egui::Id {
    ui.make_persistent_id("timeline_cue_drag")
}

/// 时间轴刻度带：主刻度（带时间标签）+ 次刻度（每格五等分）+ 底部分隔线。
///
/// 步长按「相邻标签至少隔 78px」挑（1s→1h），全片视图和放大后是同一套规则，
/// 不会因为放大突然多出一堆标签；次刻度只在够稀（≥6px）时才画。
fn paint_time_ticks(
    painter: &egui::Painter,
    band: egui::Rect,
    rail: egui::Rect,
    view_start: f64,
    view_span: f64,
    x_of: impl Fn(f64) -> f32,
) {
    const STEPS: [f64; 12] = [
        1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0,
    ];
    let width = rail.width() as f64;
    let mut step = STEPS[STEPS.len() - 1];
    for s in STEPS {
        if s / view_span * width >= 78.0 {
            step = s;
            break;
        }
    }
    let mut t = (view_start / step).ceil() * step;
    // 刻度带和块轨之间的分隔线：两块明暗不同，再给一条线才像「刻度在上、轨道在下」
    painter.line_segment(
        [
            egui::pos2(band.left(), rail.top() - 0.5),
            egui::pos2(band.right(), rail.top() - 0.5),
        ],
        Stroke::new(1.0, theme::BORDER),
    );
    // 次刻度：每格五等分。落在主刻度位置上的不画，免得叠成一根粗线。
    let minor = step / 5.0;
    if minor / view_span * width >= 6.0 {
        let mut tm = (view_start / minor).ceil() * minor;
        while tm <= view_start + view_span {
            if tm >= 0.0 {
                let k = tm / step;
                if (k - k.round()).abs() > 1e-6 {
                    let x = x_of(tm);
                    painter.line_segment(
                        [
                            egui::pos2(x, rail.top() - 4.0),
                            egui::pos2(x, rail.top() - 1.0),
                        ],
                        Stroke::new(1.0, theme::BORDER),
                    );
                }
            }
            tm += minor;
        }
    }
    while t <= view_start + view_span {
        if t >= 0.0 {
            let x = x_of(t);
            // 只画在顶部刻度带里：整条竖线会穿过字幕块，拖动时看着很乱
            painter.line_segment(
                [egui::pos2(x, band.top()), egui::pos2(x, rail.top())],
                Stroke::new(1.0, theme::TICK),
            );
            painter.text(
                egui::pos2(x + 3.0, band.top() + 1.0),
                egui::Align2::LEFT_TOP,
                clock(t),
                egui::FontId::proportional(10.0),
                theme::TEXT_DIM,
            );
        }
        t += step;
    }
}

/// 秒 → 轨道标签：不足一小时只写 mm:ss
fn clock(t: f64) -> String {
    let secs = t.max(0.0) as u64;
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// 秒 → 带百分秒的标签：校对字幕要对到小数位，`clock` 的 mm:ss 不够用
fn clock_precise(t: f64) -> String {
    // 先整体换算成百分秒再拆分，避免 1.999 秒被四舍五入成「1 秒 + 100 厘」
    let total = (t.max(0.0) * 100.0).round() as u64;
    let (secs, cs) = (total / 100, total % 100);
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{cs:02}")
    } else {
        format!("{m}:{s:02}.{cs:02}")
    }
}

/// 字幕样式面板：一行四个滑杆 + 恢复默认。
///
/// 只负责「拖」：拖动时把整份样式交给 main，落盘由 main 防抖处理
/// （每拖一格发一次请求会把后端刷爆）。
/// 右侧字幕边栏。返回面板矩形，便于无窗口测试验证最大化/还原时的宽度稳定性。
///
/// 抽屉里可能是两张表：默认是对白表，切到「画面文字」轨时整块换成那一轨的列表。
fn subtitle_sidebar(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: &mut SegTable,
    actions: &mut Vec<UiAction>,
) -> egui::Rect {
    let panel = egui::Panel::right("segtbl")
        .resizable(false)
        .exact_size(tbl.width)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .inner_margin(egui::Margin::symmetric(10, 6)),
        )
        .show(ui, |ui| table_ui(ui, st, tbl, actions));
    let rect = panel.response.rect;

    // 自己画左侧 6px 拖拽条：宽度存在 SegTable 里，只响应明确的鼠标拖拽，
    // 不参与 egui Panel 的尺寸状态，因此窗口最大化/还原不会把它带着跑。
    let handle_h = rect.height();
    egui::Area::new(egui::Id::unique("segtbl_width_drag"))
        .fixed_pos(rect.left_top())
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |area| {
            let (_, response) = area.allocate_exact_size(
                egui::vec2(6.0, handle_h),
                egui::Sense::click_and_drag(),
            );
            if response.dragged() {
                // 只有拖拽时才钳制；普通窗口缩放绝不改写用户选好的宽度。
                let max_w = (ui.ctx().content_rect().width() - 320.0).max(400.0);
                tbl.width = (tbl.width - response.drag_delta().x).clamp(400.0, max_w);
            }
            if response.hovered() || response.dragged() {
                area.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                area.painter().rect_filled(
                    response.rect,
                    egui::CornerRadius::ZERO,
                    ACCENT.gamma_multiply(if response.dragged() { 0.65 } else { 0.28 }),
                );
            }
        });
    rect
}

/// 工具栏分组之间的细竖线：1px 宽、14 高，左右留白由行的 item_spacing 给。
fn tool_sep(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 14.0), egui::Sense::hover());
    ui.painter().rect_filled(
        rect,
        CornerRadius::ZERO,
        Color32::from_rgb(54, 62, 76),
    );
}

/// 右边缘的两枚竖拉手：上=播放列表，下=字幕表。
///
/// 原先是一条贴左边缘的长拉手，列表也开在左侧。两者现在都落在右侧：
/// 把手最贴边、列表在它内侧、字幕表再往内，所以入口拆成上下两枚。
/// 右侧一次只容一栏（两者互斥，见 main 的 set_edit_mode / TogglePlaylist）。
fn drawer_handle(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    let list_on = st.show_playlist;
    let table_on = st.edit_mode == SubtitleEditMode::Table;
    egui::Panel::right("drawer_handle")
        .exact_size(14.0)
        .resizable(false)
        .frame(egui::Frame::new().fill(PANEL))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            let h = ui.available_height();
            // 两枚把整条右侧拉手列等分成上下两半：上面半条管列表，下面半条管字幕表。
            // 点哪半条都行——热区就是整块，不用再对准那一小截竖条。
            let gap = 6.0;
            let half = ((h - gap) * 0.5).max(40.0);
            if side_grip(ui, list_on, "播放列表（L）", half).clicked() {
                actions.push(UiAction::TogglePlaylist);
            }
            ui.add_space(gap);
            let rest = ui.available_height().max(40.0);
            if side_grip(ui, table_on, "字幕表（T）", rest).clicked() {
                actions.push(UiAction::SetEditMode(if table_on {
                    SubtitleEditMode::Off
                } else {
                    SubtitleEditMode::Table
                }));
            }
        });
}

/// 半条拉手：14 宽、按剩余高度铺满的点击热区，中间一条 4×44 的竖条。
/// 热区就是整块（贴着窗口右缘，太窄会被拖边热区抢走）；
/// 打开时整块染一层淡强调色、竖条常亮，悬停也点亮——各自表示自己那一栏的状态。
fn side_grip(ui: &mut egui::Ui, on: bool, hint: &str, h: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(14.0, h), egui::Sense::click());
    let hot = resp.hovered();
    // 整块铺实底：这两块把右侧整条占满，颜色上必须能看出是上下两枚按钮，
    // 不能和旁边的面板糊成一片。开启那块偏蓝，关闭那块只比面板亮一档。
    let fill = if on {
        Color32::from_rgb(29, 46, 68)
    } else if hot {
        Color32::from_rgb(41, 48, 60)
    } else {
        // 比面板亮一档：整条右侧要能看出被分成上下两块按钮，
        // 只比 PANEL 深一点点的话，跟旁边的表糊成一片
        Color32::from_rgb(33, 38, 47)
    };
    ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    // 中央竖条：开着常亮强调色，关着是暗灰，悬停点亮
    let bar = egui::Rect::from_center_size(
        rect.center(),
        egui::vec2(if hot { 5.0 } else { 4.0 }, if hot { 50.0 } else { 44.0 }),
    );
    ui.painter().rect_filled(
        bar,
        CornerRadius::same(theme::R_TINY),
        if on || hot {
            ACCENT
        } else {
            Color32::from_rgb(70, 78, 92)
        },
    );
    resp.on_hover_text(hint)
}

/// 识图结果选择框：认出多行时列出来，点哪行就用哪行。
///
/// 只有一行时不弹这个框——main 直接用掉它，少一次点击。
/// 选中的那一行记进「画面文字」轨（独立一轨，不碰对白表），并按原位挂在画面上。
/// 和转录浮层同一套画法：铺在 root ui 上，排在所有面板之后。
fn ocr_pick_modal(ui: &mut egui::Ui, lines: &[(String, f32)], actions: &mut Vec<UiAction>) {
    let screen = ui.ctx().content_rect();
    let scrim = ui.interact(
        screen,
        egui::Id::unique("ocr_pick_scrim"),
        egui::Sense::click(),
    );
    ui.painter()
        .rect_filled(screen, 0.0, Color32::from_black_alpha(140));
    if scrim.clicked() {
        actions.push(UiAction::OcrClose);
        return;
    }

    let row_h = 28.0_f32;
    let w = 470.0_f32;
    // 标题 + 提示 + 每行 + 取消按钮 + 内边距
    let h = 14.0 * 2.0 + 22.0 + 18.0 + 6.0 + row_h * lines.len() as f32 + 36.0;
    let card = egui::Rect::from_center_size(screen.center(), egui::vec2(w, h));
    let painter = ui.painter();
    painter.rect_filled(card, CornerRadius::same(theme::R_WIN), PANEL);
    painter.rect_stroke(
        card,
        CornerRadius::same(theme::R_WIN),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    painter.rect_filled(
        egui::Rect::from_min_max(card.left_top(), egui::pos2(card.right(), card.top() + 2.5)),
        CornerRadius {
            nw: theme::R_WIN,
            ne: theme::R_WIN,
            sw: 0,
            se: 0,
        },
        ACCENT,
    );

    let inner = card.shrink(14.0);
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.set_width(inner.width());
        ui.label(
            RichText::new("这一帧认出的字")
                .size(13.5)
                .strong()
                .color(TEXT),
        );
        ui.add_space(2.0);
        ui.label(
            RichText::new("点一行记进「画面文字」轨（不碰对白字幕）· Esc 关闭")
                .size(10.5)
                .color(TEXT_FAINT),
        );
        ui.add_space(6.0);
        for (i, (text, score)) in lines.iter().enumerate() {
            let (rect, resp) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::click());
            if resp.hovered() {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(theme::R_CTRL), SURFACE);
            }
            // 文本区左边；右边留给置信度，长句裁掉而不是压上去
            let text_area = egui::Rect::from_min_max(
                rect.left_top() + egui::vec2(8.0, 0.0),
                egui::pos2(rect.right() - 44.0, rect.bottom()),
            );
            ui.painter().with_clip_rect(text_area).text(
                text_area.left_center(),
                egui::Align2::LEFT_CENTER,
                text,
                FontId::proportional(12.5),
                if resp.hovered() { TEXT } else { TEXT_DIM },
            );
            ui.painter().text(
                rect.right_center() + egui::vec2(-8.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                format!("{:.0}%", score * 100.0),
                FontId::proportional(10.0),
                TEXT_FAINT,
            );
            if resp.clicked() {
                actions.push(UiAction::OcrUse(i));
            }
        }
        ui.add_space(4.0);
        if ui.add(theme::ghost_button("取消")).clicked() {
            actions.push(UiAction::OcrClose);
        }
    });
}

/// 转录设置框：模态浮层，播放列表右键「转录」弹的就是它。
///
/// Legacy 视频模式下画面是 mpv 的子窗口，会盖住 egui 画的东西；所以 main
/// 在表单打开时把子窗口收起来（`host.show(... && !jobs.show_new)`），
/// 这里才能铺满整个窗口。
///
/// 画在 root ui 上（不是 Area）有两个原因：顺序上排在所有面板之后、
/// 天然盖住它们；而且测试里 `texts_from_shapes` 只看得到 root 层的形状。
fn transcribe_modal(
    ui: &mut egui::Ui,
    _st: &UiState,
    jobs: &mut crate::jobs::Center,
    actions: &mut Vec<UiAction>,
) {
    let screen = ui.ctx().content_rect();
    let scrim = ui.interact(
        screen,
        egui::Id::unique("transcribe_scrim_hit"),
        egui::Sense::click(),
    );
    ui.painter()
        .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
    if scrim.clicked() {
        actions.push(UiAction::CloseNewJob);
    }
    // 只剩「点空白」一条路显得单薄，Esc 也给一条（不占界面，和点遮罩等价）
    if ui
        .ctx()
        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        actions.push(UiAction::CloseNewJob);
    }

    let card = egui::Rect::from_center_size(screen.center(), egui::vec2(470.0, 470.0));
    let painter = ui.painter();
    painter.rect_filled(card, CornerRadius::same(theme::R_WIN), PANEL);
    painter.rect_stroke(
        card,
        CornerRadius::same(theme::R_WIN),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    // 顶部一条强调色：浮层和主界面用同一个语言（顶栏那条竖条、卡片下划线都认这个色）
    painter.rect_filled(
        egui::Rect::from_min_max(card.left_top(), egui::pos2(card.right(), card.top() + 2.5)),
        CornerRadius {
            nw: theme::R_WIN,
            ne: theme::R_WIN,
            sw: 0,
            se: 0,
        },
        ACCENT,
    );

    // 卡片本身也要吃掉点击，别让点在表单上的手势穿到遮罩上去关框
    ui.interact(
        card,
        egui::Id::unique("transcribe_card_hit"),
        egui::Sense::click(),
    );
    let inner = card.shrink(16.0);
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.set_width(inner.width());
        // 没有「取消」按钮：点卡片外面那层遮罩就关（Esc 也关），
        // 摆一个和这层遮罩重复的按钮只是多占一行
        new_job_form(ui, jobs, actions);
    });
}

fn new_job_form(ui: &mut egui::Ui, jobs: &mut crate::jobs::Center, actions: &mut Vec<UiAction>) {
    let form = &mut jobs.form;
    ui.label(RichText::new(crate::i18n::tr("新建转录")).size(14.0).strong().color(TEXT));
    ui.add(
        egui::Label::new(
            RichText::new(crate::i18n::tr("转录的就是播放器里当前这个文件。换片子请先在播放器里打开（拖进来也行）。"))
                .size(11.0)
                .color(TEXT_FAINT),
        )
        .wrap(),
    );
    ui.add_space(6.0);
    // 只读展示，不再让用户挑文件：路径由 main 在打开面板/提交时按当前播放媒体填。
    if form.paths.is_empty() {
        ui.add(
            egui::Label::new(
                RichText::new(crate::i18n::tr("现在没有在播放的本地文件。把一个音视频拖进播放器，再回来新建。"))
                    .size(11.5)
                    .color(DANGER),
            )
            .wrap(),
        );
    } else {
        for path in form.paths.iter() {
            let name = std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            ui.horizontal(|ui| {
                ui.label(RichText::new(name).size(12.5).color(TEXT));
                theme::chip(ui, crate::i18n::tr("当前播放"), ACCENT, ACCENT.gamma_multiply(0.16));
            });
            ui.add(egui::Label::new(RichText::new(path).size(10.0).color(TEXT_FAINT)).truncate());
        }
    }

    ui.add_space(8.0);
    egui::Grid::new("new_job_form_grid").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
        ui.label(crate::i18n::tr("源语言"));
        let selected = form.language.clone();
        let label = jobs.status.asr_languages.iter()
            .find(|(code, _)| code == &selected)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| if selected == "auto" { crate::i18n::tr("自动检测").into() } else { selected.clone() });
        egui::ComboBox::from_id_salt("new_job_language").selected_text(label).width(210.0).show_ui(ui, |ui| {
            let mut choices = jobs.status.asr_languages.clone();
            if choices.is_empty() {
                choices = vec![("auto".into(), crate::i18n::tr("自动检测").into()), ("zh".into(), crate::i18n::tr("中文").into()), ("en".into(), "English".into()), ("ja".into(), "日本語".into())];
            }
            for (code, label) in choices {
                ui.selectable_value(&mut form.language, code, label);
            }
        });
        ui.end_row();

        ui.label(crate::i18n::tr("识别引擎"));
        let engine_label = jobs.status.engines.iter().find(|(key, _, _)| key == &form.asr_engine).map(|(_, label, _)| label.clone()).unwrap_or_else(|| "Qwen3-ASR".into());
        egui::ComboBox::from_id_salt("new_job_engine").selected_text(engine_label).width(210.0).show_ui(ui, |ui| {
            let mut engines = jobs.status.engines.clone();
            if engines.is_empty() {
                engines.push(("qwen3".into(), "Qwen3-ASR".into(), true));
            }
            for (key, label, available) in engines {
                ui.add_enabled_ui(available, |ui| ui.selectable_value(&mut form.asr_engine, key, label));
            }
        });
        ui.end_row();

        ui.label(crate::i18n::tr("保存内容"));
        egui::ComboBox::from_id_salt("new_job_save_kind")
            .selected_text(crate::i18n::tr_string(table::kind_label(&form.save_kind)))
            .width(210.0)
            .show_ui(ui, |ui| {
                for (code, label) in table::SAVE_KINDS {
                    ui.selectable_value(&mut form.save_kind, code.to_string(), crate::i18n::tr(label));
                }
            });
        ui.end_row();

        ui.label(crate::i18n::tr("保存格式"));
        egui::ComboBox::from_id_salt("new_job_save_fmt").selected_text(table::fmt_label(&form.save_fmt)).width(210.0).show_ui(ui, |ui| {
            for (code, label) in table::SAVE_FMTS {
                ui.selectable_value(&mut form.save_fmt, code.to_string(), *label);
            }
        });
        ui.end_row();

        ui.label(crate::i18n::tr("自动保存"));
        ui.checkbox(&mut form.auto_save, RichText::new(crate::i18n::tr("转录完成后保存到视频同目录")).size(11.5));
        ui.end_row();

        ui.label(crate::i18n::tr("拖入文件"));
        ui.checkbox(&mut form.drag_creates_job, RichText::new(crate::i18n::tr("拖入时创建转录任务（默认直接播放）")).size(11.5));
        ui.end_row();
    });

    ui.add_space(10.0);
    // 表单状态提示压在左上方，提交按钮单独贴右下角：
    // 「填完 → 提交」的动作落在右下角是习惯位置，也和左边一堆字段分开
    if !jobs.status.asr_ready {
        ui.add(egui::Label::new(RichText::new(crate::i18n::tr("提示：后端显示识别模型尚未就绪；任务仍可创建，实际开始时可能需要加载模型。")).size(10.5).color(TEXT_FAINT)).wrap());
        ui.add_space(6.0);
    }
    let can_submit = !form.paths.is_empty() && !jobs.creating;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui
            .add_enabled(
                can_submit,
                theme::primary_button(if jobs.creating {
                    crate::i18n::tr("正在创建…")
                } else {
                    crate::i18n::tr("开始转录")
                }),
            )
            .clicked()
        {
            actions.push(UiAction::SubmitNewJobs);
        }
        if jobs.creating {
            ui.label(
                RichText::new(crate::i18n::tr("正在依次创建任务，请勿重复提交。"))
                    .size(11.0)
                    .color(ACCENT),
            );
        }
    });
}

/// 一支小箭头：rake 到箭头尖，靠这点笔画说清方向。
fn draw_arrow_glyph(ui: &egui::Ui, rect: egui::Rect, right: bool, color: egui::Color32) {
    let p = ui.painter();
    let c = rect.center();
    let half = 4.6;
    let (tail, tip) = if right {
        (c.x - half, c.x + half)
    } else {
        (c.x + half, c.x - half)
    };
    let stroke = Stroke::new(1.5, color);
    p.line_segment([egui::pos2(tail, c.y), egui::pos2(tip, c.y)], stroke);
    let back = if right { -2.6 } else { 2.6 };
    p.line_segment([egui::pos2(tip + back, c.y - 2.4), egui::pos2(tip, c.y)], stroke);
    p.line_segment([egui::pos2(tip + back, c.y + 2.4), egui::pos2(tip, c.y)], stroke);
}

/// 字幕表：表头状态 + 工具栏 + 虚拟滚动的表格。
///
/// 只画可见的那些行（`show_rows`）——一部片子几百到上千句，
/// 全量建控件会让每一帧都在给看不见的行排版。
/// 「画面文字」轨：OCR 认出来的字单独成一轨，不和对白混在一张表里。
///
/// 排布照抄对白表：一行一条，序号 / 时间 / 原文 / 译文四列，斑马纹 + 当前行高亮，
/// 没有卡片框。这一轨要的是译文，所以译文列最宽；删除收进右键，行上不放按钮。
fn notes_panel(
    ui: &mut egui::Ui,
    st: &UiState,
    target_lang: &mut String,
    actions: &mut Vec<UiAction>,
) {
    // ---- 操作行：识图排最左（这一轨唯一的「往里加东西」），翻译跟在后面 ----
    ui.horizontal_wrapped(|ui| {
        // 有底有边的正式按钮，左边仍让出一点，别和抽屉边线挤在一起
        ui.add_space(4.0);
        if ui
            .add(
                egui::Button::new(
                    RichText::new(crate::i18n::tr("识图"))
                        .size(13.0)
                        .strong()
                        .color(TEXT),
                )
                .fill(SURFACE)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(theme::R_CTRL)),
            )
            .on_hover_text("认出当前这一帧上的字（不碰对白字幕）\n快捷键 O")
            .clicked()
        {
            actions.push(UiAction::OcrFrame);
        }
        // 全片识图：自动从头扫到尾，扫的时候这个按钮变成进度 + 停止
        match st.ocr_scan {
            Some((done, total)) => {
                let pct = if total > 0 { done * 100 / total } else { 0 };
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("停止 · {}%", pct.min(100)))
                                .size(13.0)
                                .strong()
                                .color(theme::DANGER),
                        )
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(theme::R_CTRL)),
                    )
                    .on_hover_text(format!(
                        "全片识图进行中：{}/{} 格（每 2 秒一格）\n点这里停下，已经扫到的都留着"
                        , done, total
                    ))
                    .clicked()
                {
                    actions.push(UiAction::OcrScanStop);
                }
            }
            None => {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("全片识图").size(13.0).color(TEXT_DIM),
                        )
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(theme::R_CTRL)),
                    )
                    .on_hover_text(
                        "从头到尾自动识：每 2 秒抽一帧，边扫边记进这一轨\n\
                         不打断播放，随时能停；只支持本机视频文件",
                    )
                    .clicked()
                {
                    actions.push(UiAction::OcrScan);
                }
            }
        }
        let label = ui_lang_label(lang_label_in(target_lang.as_str(), &st.languages));
        if ui
            .add_enabled(
                !st.ocr_notes.is_empty(),
                theme::primary_button(format!("{} {}", crate::i18n::tr("翻译成"), label)),
            )
            .on_hover_text("把这轨里还没译文的条目一次翻完（已有译文的跳过）")
            .clicked()
        {
            actions.push(UiAction::TranslateOcrNotes);
        }
        egui::ComboBox::from_id_salt("note_lang")
            .selected_text(RichText::new(label).size(12.0))
            .width(96.0)
            // 102 种语言，必须限高，否则下拉顶出屏幕（和字幕表同一个理由）
            .height(360.0)
            .show_ui(ui, |ui| {
                if st.languages.is_empty() {
                    for code in ["zh", "en", "ja"] {
                        ui.selectable_value(
                            target_lang,
                            code.to_string(),
                            ui_lang_label(lang_label(code)),
                        );
                    }
                } else {
                    for (code, name) in &st.languages {
                        ui.selectable_value(target_lang, code.clone(), ui_lang_label(name));
                    }
                }
            });
    });
    ui.add_space(4.0);

    if st.ocr_notes.is_empty() {
        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("这一轨还是空的").size(12.0).color(TEXT_DIM));
            ui.add_space(4.0);
            ui.label(
                RichText::new("播放到有字的画面，点右上「识图」认一次")
                    .size(10.5)
                    .color(TEXT_FAINT),
            );
        });
        return;
    }

    // ---- 列宽：和对白表同一套序号/时间列，只省掉时间两侧的 ±0.1 按钮 ----
    // 36 + 8 + (HANDLE_W + 2 + ARROW_W + 2 + HANDLE_W) + 8 + 原文 + 8 + 译文 = 抽屉宽
    let avail = ui.available_width();
    let idx_w = 36.0;
    let time_w = HANDLE_W * 2.0 + ARROW_W + 4.0;
    let gap = 8.0;
    let rest = (avail - idx_w - time_w - gap * 2.0).max(140.0);
    // 译文比原文更常读，多分一点
    let src_w = (rest * 0.42).floor();
    let dst_w = rest - src_w;

    // 表头：浅色带 + 逐格占位手绘，和字幕表同一套画法（居中不受 item_spacing 影响）
    egui::Frame::new()
        .fill(SURFACE)
        .corner_radius(CornerRadius::same(theme::R_CTRL))
        .inner_margin(egui::Margin::symmetric(0, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let hdr = |ui: &egui::Ui, rect: egui::Rect, s: &str, center: bool| {
                    let g = ui.painter().layout_no_wrap(
                        s.to_string(),
                        egui::FontId::proportional(11.5),
                        TEXT_DIM,
                    );
                    let x = if center {
                        rect.center().x - g.size().x * 0.5
                    } else {
                        // 数据是左对齐的文本，列名也贴左边：一列空着的时候
                        // 居中的列名会飘在中间，看着像错列
                        rect.left() + 10.0
                    };
                    ui.painter().galley(
                        egui::pos2(x, rect.center().y - g.size().y * 0.5),
                        g,
                        TEXT_DIM,
                    );
                };
                let (r, _) = ui.allocate_exact_size(egui::vec2(idx_w, 14.0), egui::Sense::hover());
                // 序号列右对齐，跟数据行走同一条右边线
                let g = ui.painter().layout_no_wrap(
                    "#".to_string(),
                    egui::FontId::proportional(11.5),
                    TEXT_DIM,
                );
                ui.painter().galley(
                    egui::pos2(r.right() - 10.0 - g.size().x, r.center().y - g.size().y * 0.5),
                    g,
                    TEXT_DIM,
                );
                // 时间列居中：它下面是两个把手，合起来正好居中
                let (r, _) = ui.allocate_exact_size(egui::vec2(time_w, 14.0), egui::Sense::hover());
                hdr(ui, r, crate::i18n::tr("时间"), true);
                for (w, name) in [
                    (src_w, crate::i18n::tr("原文")),
                    (dst_w, crate::i18n::tr("译文")),
                ] {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(w, 14.0), egui::Sense::hover());
                    hdr(ui, r, name, false);
                }
            });
        });
    ui.add_space(2.0);

    let cur = st.position;
    let fine = ui.input(|i| i.modifiers.shift);
    // 和对白表同处一个抽屉：滚动区必须是两个 id，否则切页签会互相带走滚动量
    egui::ScrollArea::vertical()
        .id_salt("note-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 行距压到 2px，和表格一样密
            ui.spacing_mut().item_spacing.y = 2.0;
            for (i, (start, end, text, translation)) in st.ocr_notes.iter().enumerate() {
                // 画面上正显示的那条：底色 + 左边一条强调，和表格的当前行同一套
                let is_cur = cur >= *start && cur < *end;
                // 行高是固定的（内容都塞在 ROW_H 里），矩形能在画之前算出来，
                // 底色和悬停判定都用它；不能用 max_rect（那是剩余空间，会算进下面几行）
                let top = ui.cursor().top();
                let row_rect = egui::Rect::from_min_size(
                    egui::pos2(ui.max_rect().left(), top),
                    egui::vec2(ui.max_rect().width(), ROW_H),
                );
                let hovered = ui.rect_contains_pointer(row_rect);
                let row = egui::Frame::new()
                    .fill(if is_cur {
                        ROW_CUR
                    } else if hovered {
                        ROW_HOVER
                    } else if i % 2 == 1 {
                        ROW_ZEBRA
                    } else {
                        Color32::TRANSPARENT
                    })
                    .inner_margin(egui::Margin::ZERO)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (idx_rect, _) = ui.allocate_exact_size(
                                egui::vec2(idx_w, ROW_H),
                                egui::Sense::hover(),
                            );
                            ui.painter().text(
                                egui::pos2(idx_rect.right() - 10.0, idx_rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                format!("{}", i + 1),
                                egui::FontId::monospace(12.0),
                                if is_cur {
                                    ACCENT
                                } else if hovered {
                                    TEXT
                                } else {
                                    TEXT_DIM
                                },
                            );
                            ui.scope(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                // 起止两个把手：拖这一端改这一端，点一下跳到那一端
                                let t0 =
                                    time_handle(ui, &clock_precise(*start), HANDLE_W, true, is_cur)
                                        .on_hover_text(
                                            "开头：拖动改起点（按住 Shift 更精细）\n点一下跳到开头",
                                        );
                                ui.add_sized(
                                    [ARROW_W, ROW_H],
                                    egui::Label::new(
                                        RichText::new("→").size(9.0).color(TEXT_FAINT),
                                    ),
                                );
                                let t1 =
                                    time_handle(ui, &clock_precise(*end), HANDLE_W, true, is_cur)
                                        .on_hover_text(
                                            "结尾：拖动改终点（按住 Shift 更精细）\n点一下跳到结尾",
                                        );
                                if t0.dragged() {
                                    let d = drag_secs(t0.drag_delta().x, fine);
                                    if d != 0.0 {
                                        actions.push(UiAction::OcrNoteTime {
                                            index: i,
                                            start: *start + d,
                                            end: *end,
                                        });
                                    }
                                }
                                if t1.dragged() {
                                    let d = drag_secs(t1.drag_delta().x, fine);
                                    if d != 0.0 {
                                        actions.push(UiAction::OcrNoteTime {
                                            index: i,
                                            start: *start,
                                            end: *end + d,
                                        });
                                    }
                                }
                                if t0.clicked() {
                                    actions.push(UiAction::OcrNoteSeek(i));
                                }
                                if t1.clicked() {
                                    // 跳到结尾前一点：正好落在 end 上会看不到这条
                                    actions.push(UiAction::OcrNoteSeekEnd(i));
                                }
                            });
                            // 原文：OCR 会认错，所以也能改；只是中间产物，灰一档
                            let mut src_buf = text.clone();
                            let src = ui.add_sized(
                                [src_w, ROW_H],
                                egui::TextEdit::singleline(&mut src_buf)
                                    .id(ui.make_persistent_id(("note-src", i)))
                                    .frame(egui::Frame::NONE)
                                    .margin(egui::Margin::symmetric(4, 2))
                                    .text_color(TEXT_DIM)
                                    .desired_width(src_w),
                            );
                            if src.changed() {
                                actions.push(UiAction::OcrNoteSource { index: i, text: src_buf });
                            }
                            // 译文：真正要的那一列，能直接改
                            let mut dst_buf = translation.clone();
                            let dst = ui.add_sized(
                                [dst_w, ROW_H],
                                egui::TextEdit::singleline(&mut dst_buf)
                                    .id(ui.make_persistent_id(("note-dst", i)))
                                    .frame(egui::Frame::NONE)
                                    .margin(egui::Margin::symmetric(4, 2))
                                    .hint_text("待翻译")
                                    .desired_width(dst_w),
                            );
                            if dst.changed() {
                                actions.push(UiAction::OcrNoteTranslation {
                                    index: i,
                                    text: dst_buf,
                                });
                            }
                        });
                    });
                if is_cur {
                    let fr = row.response.rect;
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(fr.left_top(), egui::vec2(2.0, fr.height())),
                        0.0,
                        ACCENT,
                    );
                }
                // 删除收进右键：行上不再摆按钮（连着画面上的图层一起撤掉）
                row.response.container_context_menu(|ui| {
                    if ui.button(crate::i18n::tr("删除这条")).clicked() {
                        actions.push(UiAction::OcrNoteRemove(i));
                        ui.close();
                    }
                });
            }
        });
}

/// 行的双击窗口：同一行在这个时间内又点一下，算双击进编辑。
/// 手慢三五百毫秒也不会失灵，再长就会把「点两下看看」也当成编辑。
const DOUBLE_CLICK_SECS: f64 = 0.5;

/// 字幕表的交互状态：选中行、正在编辑的格子、上一次单击落在哪。
///
/// 存进 egui 的临时数据而不是表上，是因为「正在改哪一行」属于界面，
/// 不该跟着表的正文一起被重载冲掉（换任务、外部改文件都会重载表）。
#[derive(Clone, Default)]
struct SegUiState {
    job: String,
    sel: Option<usize>,
    /// 多选集合：Ctrl 点选 / Shift 连选。`sel` 是主选/锚点（Shift 区间的起点）。
    multi: BTreeSet<usize>,
    /// 正在编辑的格子：(行号, 0 = 原文 / 1 = 译文)。
    /// 只让点中的那一格变输入框——两格同时变输入框，光标放哪儿都不对。
    editing: Option<(usize, u8)>,
    last_click: Option<(usize, u8, f64)>,
}

impl SegUiState {
    fn select_single(&mut self, row: usize) {
        self.sel = Some(row);
        self.multi.clear();
        self.multi.insert(row);
    }

    fn normalize_selection(&mut self, len: usize) {
        self.multi.retain(|&i| i < len);
        if let Some(s) = self.sel {
            if s >= len {
                self.sel = self.multi.iter().next_back().copied();
            }
        }
        if self.multi.is_empty() {
            if let Some(s) = self.sel {
                self.multi.insert(s);
            }
        } else if self.sel.is_none() || !self.multi.contains(&self.sel.unwrap()) {
            self.sel = self.multi.iter().next_back().copied();
        }
    }

    fn is_selected(&self, row: usize) -> bool {
        self.multi.contains(&row) || (self.multi.is_empty() && self.sel == Some(row))
    }

    fn selected_rows(&self) -> Vec<usize> {
        let mut rows: Vec<usize> = self.multi.iter().copied().collect();
        if rows.is_empty() {
            if let Some(s) = self.sel {
                rows.push(s);
            }
        }
        rows
    }

    fn toggle_selection(&mut self, row: usize) {
        if self.multi.contains(&row) {
            self.multi.remove(&row);
            if self.sel == Some(row) {
                self.sel = self.multi.iter().next_back().copied();
            }
        } else {
            self.multi.insert(row);
            self.sel = Some(row);
        }
        if self.multi.is_empty() {
            self.sel = None;
        }
        self.last_click = None;
        self.editing = None;
    }

    fn range_selection(&mut self, row: usize, visible: Option<&[usize]>) {
        let anchor = self
            .sel
            .filter(|&a| visible.map_or(true, |v| v.contains(&a)))
            .unwrap_or(row);
        let mut range = BTreeSet::new();
        if let Some(v) = visible {
            let (Some(ap), Some(rp)) = (
                v.iter().position(|&x| x == anchor),
                v.iter().position(|&x| x == row),
            ) else {
                self.select_single(row);
                self.last_click = None;
                self.editing = None;
                return;
            };
            let (lo, hi) = if ap <= rp { (ap, rp) } else { (rp, ap) };
            for &x in &v[lo..=hi] {
                range.insert(x);
            }
        } else {
            let (lo, hi) = if anchor <= row {
                (anchor, row)
            } else {
                (row, anchor)
            };
            for x in lo..=hi {
                range.insert(x);
            }
        }
        if !range.is_empty() {
            self.multi = range;
            self.sel = Some(anchor);
        }
        self.last_click = None;
        self.editing = None;
    }

    /// 记一次单击；返回 true 表示这一下构成双击，该进编辑了。
    ///
    /// 双击按「同一个格子」判：先点原文再点译文不算连击，否则手抖跨列就进编辑。
    fn click(&mut self, row: usize, col: u8, now: f64) -> bool {
        let dbl = self
            .last_click
            .is_some_and(|(last, c, t)| last == row && c == col && now - t < DOUBLE_CLICK_SECS);
        self.select_single(row);
        if dbl {
            self.editing = Some((row, col));
            // 用掉这一次配对：连点三下不该一路编辑下去
            self.last_click = None;
        } else {
            self.last_click = Some((row, col, now));
        }
        dbl
    }
}

fn table_ui(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: &mut SegTable,
    actions: &mut Vec<UiAction>,
) {
    let languages = &st.languages;
    let mode = st.edit_mode;
    // 自检结果这一帧共用：表头报条数，行里标红点。
    // 纯规则、线性扫一遍，几十到几千行都是微秒级
    let issues = crate::inspect::inspect(&tbl.rows);

    // ---- 表头：两个页签（字幕 / 画面文字）+ 收起 ----
    //
    // 页签只换下面这块内容，抽屉本身留着：以前点「画面文字」是整块替换，
    // 看着像字幕表被关掉了，回来还得再点一次。
    // 两个页签常驻，条数写在名字后面，和播放列表抽屉里那排页签是同一套。
    ui.horizontal_wrapped(|ui| {
        // 这两个页签比对白表里的字号大一号：抽屉里它们是最顶上的"位置"，
        // 显示这块内容属于哪一轨，比工具栏按钮更值得占视觉重量
        if sidebar_tab(ui, crate::i18n::tr("字幕"), tbl.rows.len(), !st.notes_tab, 13.0)
            .clicked()
            && st.notes_tab
        {
            actions.push(UiAction::ToggleNotesTab);
        }
        if sidebar_tab(
            ui,
            crate::i18n::tr("画面文字"),
            st.ocr_notes.len(),
            st.notes_tab,
            13.0,
        )
        .clicked()
            && !st.notes_tab
        {
            actions.push(UiAction::ToggleNotesTab);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // 收起贴在这行最右：它管的是整张表，不该跟工具栏里的导出动作混排
            if ui
                .add(theme::plain_button(crate::i18n::tr("收起")))
                .on_hover_text(crate::i18n::tr("收起字幕表 (T)"))
                .clicked()
            {
                actions.push(UiAction::SetEditMode(SubtitleEditMode::Off));
            }
            // 保存失败的重试只属于对白表；只读提示仍统一在顶栏显示
            if !st.notes_tab
                && tbl.dirty
                && !tbl.saving
                && tbl.editable()
                && ui
                    .add(theme::warn_button(crate::i18n::tr("重试保存")))
                    .clicked()
            {
                actions.push(UiAction::RetrySave);
            }
            // 切到时间轴编辑：入口就摆在表头上，不用翻设置菜单。
            // 时间轴拖的是对白块，画面文字那一页没有它。
            if !st.notes_tab
                && mode != SubtitleEditMode::Timeline
                && ui
                    .add(theme::plain_button(crate::i18n::tr("时间轴")))
                    .on_hover_text("切到时间轴编辑：拖色块改每句的起止")
                    .clicked()
            {
                actions.push(UiAction::SetEditMode(SubtitleEditMode::Timeline));
            }
            // 自检：没有问题时完全不出现，免得天天挂着一个绿灯占位置
            if !st.notes_tab && !issues.is_empty() {
                let label = format!("{} {}", crate::i18n::tr("问题"), issues.len());
                if ui
                    .add(theme::warn_button(label))
                    .on_hover_text("点一下跳到下一个有问题的句子")
                    .clicked()
                {
                    // 从当前选中的下一行开始找，转一圈回到第一个
                    let from = tbl.sel.map(|s| s + 1).unwrap_or(0);
                    let next = issues
                        .iter()
                        .find(|x| x.row >= from)
                        .or_else(|| issues.first())
                        .map(|x| x.row)
                        .unwrap_or(0);
                    tbl.scroll_to = Some(next);
                    tbl.sel = Some(next);
                }
            }
        });
    });

    // 画面文字页签：下面整块换成那一轨的列表，对白表的工具栏/查找/撤销都不沾
    // （语言共用对白表选的那个，省得同一部片子设两次）
    if st.notes_tab {
        notes_panel(ui, st, &mut tbl.target_lang, actions);
        return;
    }

    // Ctrl+F 开查找栏并聚焦到输入框（Esc 收起）。
    // 快捷键放在 egui 里而不是主循环：主循环那套在看输入框时会被让开。
    let qid = egui::Id::unique("find-query");
    if ui
        .ctx()
        .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
    {
        tbl.find.open = true;
        ui.ctx().memory_mut(|m| m.request_focus(qid));
    }
    // Ctrl+Z 撤销一步。焦点在输入框时不抢——那儿的 Ctrl+Z 是撤文本。
    if !ui.ctx().egui_wants_keyboard_input()
        && ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z))
        && tbl.can_undo()
    {
        actions.push(UiAction::Undo);
    }
    // ---- 表头之后的旧位置留空：句数 / 画面文字入口 / 收起都已挪到上面那行页签里 ----

    // ---- 工具栏：两行分组，组间用细竖线隔开 ----
    //  第一行：翻译（主操作 + 目标语言） ｜ 术语表 · 查找
    //  第二行：跟随播放 · 撤销 ｜ 偏移 · 重置 ｜ 另存为
    // 以前七件东西全挤在第一行、第二行只剩两个按钮，偏移框还夹在导出和
    // 重置之间没有名字；现在按「翻译 / 查找 / 时间与导出 / 编辑视图」分开。
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.horizontal_wrapped(|ui| {
        // 翻译对本地表同样可用：没有任务 id 时后端走 /api/translate，
        // 译文写进译文列、随编辑自动落盘，不需要先建任务。
        // 摆在最左：它是这张表的主要动作，语言选择紧跟着它。
        {
            let can_translate = tbl.editable() && !tbl.rows.is_empty();
            let target_label = ui_lang_label(lang_label_in(&tbl.target_lang, languages));
            if ui
                .add_enabled(
                    can_translate,
                    theme::primary_button(format!(
                        "{} {}",
                        crate::i18n::tr("翻译成"),
                        target_label
                    )),
                )
                .on_hover_text(if tbl.local {
                    "翻译本地字幕：译文写进译文列，并保存回这个字幕文件"
                } else {
                    "提交翻译（会用上表里改过的原文）"
                })
                .clicked()
            {
                actions.push(UiAction::TranslateJob(tbl.target_lang.clone()));
            }
            egui::ComboBox::from_id_salt("tbl_lang")
                .selected_text(RichText::new(target_label.clone()).size(12.0))
                .width(96.0)
                // 102 种语言，必须限高，否则下拉顶出屏幕。
                .height(360.0)
                .show_ui(ui, |ui| {
                    // 语言清单以后端为准（Hy-MT3 支持的全量）；
                    // 后端没连上时留三种常用的，别让下拉空着。
                    if languages.is_empty() {
                        for code in ["zh", "en", "ja"] {
                            ui.selectable_value(
                                &mut tbl.target_lang,
                                code.to_string(),
                                ui_lang_label(lang_label(code)),
                            );
                        }
                    } else {
                        for (code, label) in languages {
                            ui.selectable_value(
                                &mut tbl.target_lang,
                                code.clone(),
                                ui_lang_label(label),
                            );
                        }
                    }
                });
        }
        tool_sep(ui);
        // 术语表：全局表 + 本片表的合集，翻译时由后端按同一顺序读取。
        // 摆在语言后面——它改的是「怎么译」，不是「译成什么」。
        {
            let n = tbl.glossary.merged_len();
            let label = if n > 0 {
                format!("{} {}", crate::i18n::tr("术语表"), n)
            } else {
                crate::i18n::tr("术语表").to_string()
            };
            if ui
                .add(theme::plain_button(label))
                .on_hover_text("把人名、专有词钉死成一个译法：全局表所有任务共用，本片表只管这一部；翻译时只注入本批真出现的条目")
                .clicked()
            {
                tbl.glossary.open = !tbl.glossary.open;
            }
        }
        // 查找：已展开时再点就收起来
        if ui
            .add(theme::plain_button(crate::i18n::tr("查找")))
            .on_hover_text("查找与批量替换 (Ctrl+F)")
            .clicked()
        {
            tbl.find.open = !tbl.find.open;
            if tbl.find.open {
                ui.ctx().memory_mut(|m| m.request_focus(qid));
            }
        }
        });
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        // 不再提示「保存到原字幕文件（.bak）」：表头的保存状态已经说清楚了，
        // 这行常驻说明只是噪音。
        ui.checkbox(
            &mut tbl.follow,
            RichText::new(crate::i18n::tr("跟随播放")).size(12.0),
        )
        .on_hover_text("播放到哪一句就把表格滚到那儿（正在输入时自动让路）");
        // 撤销跟在「跟随播放」后面：整表动作排在行尾，不插进编辑控件中间
        let can = tbl.can_undo();
        if ui
            .add_enabled(can, theme::plain_button(crate::i18n::tr("撤销")))
            .on_hover_text(if can {
                "撤销上一步改动 (Ctrl+Z)"
            } else {
                "还没有可撤销的改动"
            })
            .clicked()
        {
            actions.push(UiAction::Undo);
        }
        tool_sep(ui);
        // 整表偏移：框里带「偏移」前缀，不然只看到一串 0.00s 不知道是什么。
        // 本地表的偏移是真改时间并写回文件，任务表是挂到 job 上。
        {
            let offset = tbl.sub_offset;
            if ui
                .add(
                    egui::DragValue::new(&mut tbl.sub_offset)
                        .speed(0.05)
                        .range(-10.0..=10.0)
                        .prefix(format!("{} ", crate::i18n::tr("偏移")))
                        .suffix("s"),
                )
                .on_hover_text(if tbl.local {
                    "整体平移所有句子的时间（秒）；正数延后、负数提前，直接写回字幕文件，可撤销"
                } else {
                    "整体字幕偏移（秒）；正数延后，负数提前。重置为 0 恢复原始时间"
                })
                .changed()
            {
                actions.push(UiAction::SetSubtitleOffset(tbl.sub_offset));
            }
            // 没有偏移时不摆一个永远点不动的「重置偏移」占位置
            if offset.abs() > 0.0001
                && ui
                    .add(theme::plain_button(crate::i18n::tr("重置偏移")))
                    .on_hover_text("把偏移恢复为 0（回到原始时间）")
                    .clicked()
            {
                tbl.sub_offset = 0.0;
                actions.push(UiAction::SetSubtitleOffset(0.0));
            }
        }
        tool_sep(ui);
        // 字幕格式/内容不在这里选：转录任务创建时就定了（保存内容 + 保存格式），
        // 想另存成别的格式用「另存为」——那个按最终文件名的扩展名走。
        // 也不放「重载」：编辑本来就自动落盘，译文/句数变了主循环会自己重拉，
        // 手动重拉只剩「把界面改动扔掉」这一种用处，不该占一个按钮。
        if ui.add(theme::plain_button(crate::i18n::tr("另存为"))).clicked() {
            actions.push(UiAction::ExportAs);
        }
        });
    });

    ui.add_space(2.0);

    if tbl.glossary.open {
        // 和查找栏同一套：浅色卡片框起来，不然编辑框会和表格糊在一起
        theme::card().show(ui, |ui| glossary_bar(ui, tbl, actions));
        ui.add_space(2.0);
    }

    if tbl.find.open {
        // 查找栏放进一块浅色卡片：两行输入 + 一堆按钮，不框起来会跟表格糊在一起
        theme::card().show(ui, |ui| find_bar(ui, tbl, actions));
        ui.add_space(2.0);
    }

    // ---- 列宽：表头和行必须用同一套数字，否则窄一点就错位 ----
    let avail = ui.available_width();
    // 序号列：三位数也放得下，别让时间列把原文/译文挤没了
    let idx_w = 36.0;
    // 时间列：起点、终点各一个可拖把手，中间一个箭头，两侧照旧是 ±0.1 按钮。
    // 18 + 2 + HANDLE_W + 2 + 8 + 2 + HANDLE_W + 2 + 18（与行里的占位严格一致）
    let time_w = 18.0 + 2.0 + HANDLE_W + 2.0 + ARROW_W + 2.0 + HANDLE_W + 2.0 + 18.0;
    let gap = 8.0;
    let rest = (avail - idx_w - time_w - gap * 3.0).max(160.0);
    // 原文/译文的分界可拖：长译文读不全时把分界往左拉，这一栏就宽了。
    // 比例存在 egui memory 里（本次运行记住），默认各占一半。
    let split_id = egui::Id::unique("sub_source_split");
    let mut split = ui
        .data(|d| d.get_temp::<f32>(split_id))
        .unwrap_or(0.42)
        .clamp(0.25, 0.75);
    let mut src_w = (rest * split).floor();
    let mut dst_w = rest - src_w;

    // 表头做成一条浅色带：列名和数据行有明确分界，不用再加分隔线
    let hdr = egui::Frame::new()
        .fill(SURFACE)
        .corner_radius(CornerRadius::same(theme::R_CTRL))
        .inner_margin(egui::Margin::symmetric(0, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // 表头不再用 label + 布局去“挤”，改成占格 + 手绘：
                // 每格先按列宽占位（占位即对齐），字和箭头按格子中心画，
                // 居中就是数学意义上的居中，不受任何 item_spacing 影响。
                let text_at = |ui: &egui::Ui, rect: egui::Rect, s: &str| {
                    let g = ui.painter().layout_no_wrap(
                        s.to_string(),
                        egui::FontId::proportional(11.5),
                        TEXT_DIM,
                    );
                    ui.painter().galley(
                        egui::pos2(rect.center().x - g.size().x * 0.5, rect.center().y - g.size().y * 0.5),
                        g,
                        TEXT_DIM,
                    );
                };
                let (r, _) = ui.allocate_exact_size(egui::vec2(idx_w, 14.0), egui::Sense::hover());
                // 序号列右对齐，表头跟着数据行走同一条右边线
                let g = ui.painter().layout_no_wrap(
                    "#".to_string(),
                    egui::FontId::proportional(11.5),
                    TEXT_DIM,
                );
                ui.painter().galley(
                    egui::pos2(
                        r.right() - 10.0 - g.size().x,
                        r.center().y - g.size().y * 0.5,
                    ),
                    g,
                    TEXT_DIM,
                );
                let (r, _) = ui.allocate_exact_size(egui::vec2(time_w, 14.0), egui::Sense::hover());
                text_at(ui, r, crate::i18n::tr("时间"));
                // 原文/译文：列名 + 对调箭头当成一组压在列中心，箭头贴在列名右侧
                for (w, name, right, id) in [
                    (src_w, crate::i18n::tr("原文"), true, "sub_swap_src"),
                    (dst_w, crate::i18n::tr("译文"), false, "sub_swap_dst"),
                ] {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(w, 14.0), egui::Sense::hover());
                    let font = egui::FontId::proportional(11.5);
                    let g = ui.painter().layout_no_wrap(name.to_string(), font, TEXT_DIM);
                    let gw = g.size().x;
                    let group = gw + 6.0 + 16.0;
                    let left = r.center().x - group * 0.5;
                    ui.painter().galley(
                        egui::pos2(left, r.center().y - g.size().y * 0.5),
                        g,
                        TEXT_DIM,
                    );
                    let arrow = egui::Rect::from_center_size(
                        egui::pos2(left + gw + 6.0 + 8.0, r.center().y),
                        egui::vec2(16.0, 14.0),
                    );
                    let resp = ui
                        .interact(arrow, egui::Id::unique(id), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(if right {
                            "点一下：原文挪到译文那栏（画面上下行跟着换）"
                        } else {
                            "点一下：译文挪到原文那栏（画面上下行跟着换）"
                        });
                    if resp.hovered() {
                        ui.painter().rect_filled(
                            arrow,
                            CornerRadius::same(theme::R_TINY),
                            SURFACE,
                        );
                    }
                    draw_arrow_glyph(ui, arrow, right, if resp.hovered() { ACCENT } else { TEXT_FAINT });
                    if resp.clicked() {
                        actions.push(UiAction::SwapCueColumns);
                    }
                }
            });
        });
    // 分界手柄：8px 宽、和表头同高，压在两列之间，只管拖宽度。
    // 对调交给两侧的小箭头了，这条缝不再兼职按钮——之前点它容易误触。
    let hdr_rect = hdr.response.rect;
    let bx = hdr_rect.left() + idx_w + time_w + gap * 2.0 + src_w;
    let handle = egui::Rect::from_center_size(
        egui::pos2(bx, hdr_rect.center().y),
        egui::vec2(8.0, hdr_rect.height().max(14.0)),
    );
    let hit = egui::Rect::from_center_size(handle.center(), egui::vec2(6.0, handle.height().max(16.0)));
    let drag = ui
        .interact(hit, egui::Id::unique("sub_source_split_drag"), egui::Sense::drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text("左右拖：调原文与译文两列宽度");
    if drag.dragged() {
        split = (split + drag.drag_delta().x / rest).clamp(0.25, 0.75);
        ui.data_mut(|d| d.insert_temp(split_id, split));
        src_w = (rest * split).floor();
        dst_w = rest - src_w;
        ui.painter()
            .rect_filled(handle, CornerRadius::ZERO, ACCENT.gamma_multiply(0.55));
    }
    ui.add_space(2.0);

    if tbl.rows.is_empty() {
        ui.add_space(10.0);
        ui.label(
            RichText::new(if tbl.editable() {
                "这个任务还没有字幕"
            } else {
                "转录中，字幕会一段一段出现"
            })
            .color(TEXT_DIM),
        );
        return;
    }

    // ---- 表格本体 ----
    // 查找结果先跟上当前内容：「只看匹配」要按它决定画哪些行
    tbl.ensure_find();
    let visible = tbl.find.visible(tbl.rows.len(), tbl.focus_row);
    let shown = visible.as_ref().map(|v| v.len()).unwrap_or(tbl.rows.len());
    // 命中行去重（画底色用）；过滤开启时不刷整片底色，否则跟没过滤一样
    let mut hit_rows: Vec<usize> = tbl.find.hits.iter().map(|h| h.row).collect();
    hit_rows.dedup();
    let cur_hit = tbl.find.current().map(|h| h.row);
    let row_pos = |row: usize| -> Option<usize> {
        match &visible {
            Some(v) => v.binary_search(&row).ok(),
            None if row < tbl.rows.len() => Some(row),
            None => None,
        }
    };

    // 行距收紧到 2px：表格要的是“密”，上下各 6px 会显得稀稀拉拉
    ui.spacing_mut().item_spacing.y = 2.0;
    // 行高是内容撑出来的（TextEdit 比 ROW_H 高几像素），虚拟滚动必须按真实行高算：
    // 拿 ROW_H 喂 show_rows，总高会被低估——滚动条偏长，最后几行滚不到，
    // 「跳到第 N 行」的偏移也会算偏。行高各行一致，量上一帧的就行
    // （Id 必须跨帧稳定，`Id::unique` 每帧都换钥匙，读不到上一帧的值）。
    let row_h_id = ui.make_persistent_id("sub_row_h");
    let row_h = ui
        .data(|d| d.get_temp::<f32>(row_h_id))
        .unwrap_or(ROW_H)
        .clamp(ROW_H, ROW_H + 16.0);
    let step_y = row_h + ui.spacing().item_spacing.y;
    let view_h = ui.available_height();
    // 和对白表共用抽屉的还有画面文字列表，两个滚动区必须分开记位置
    let mut scroll = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt("tbl-scroll");
    // 进/出编辑的那一帧要钉住滚动位置：Edit 格与展示格差半个像素，
    // 虚拟滚动按新行高重算就会让整张表往下一滑（下面用完再写回）
    let last_off_id = ui.make_persistent_id("tbl-last-off");
    let was_editing_id = ui.make_persistent_id("tbl-was-editing");
    // 找下一处优先于跟随播放：用户刚按的键，得先满足它
    //
    // 两条路的滚动语义不一样，混在一起就会「每走一行整表弹一下」：
    //  · 查找跳转 = 一次性动作，把目标行摆到偏上位置，越靠上越好找；
    //  · 跟随播放 = 持续动作，只在当前行**要出视口**时挪一屏，平时一动不动。
    //    以前两者都按 35% 重排，于是从第一屏最后一行的下一行开始，每换一行
    //    都把整张表往上顶一次（本来在视口里的行被重新对到 35% 高度），
    //    看上去就是列表反复回弹。
    let find_jump = tbl.find.scroll_to.take();
    // 跟随的那条无论用不用都要取走：留着它下一帧就会按一个过期的行号再跳一次
    let follow_jump = tbl.scroll_to.take();
    if let Some(row) = find_jump {
        if let Some(p) = row_pos(row) {
            let y = (p as f32 * step_y - view_h * 0.35).max(0.0);
            scroll = scroll.vertical_scroll_offset(y);
        }
    } else if let Some(row) = follow_jump {
        if let Some(p) = row_pos(row) {
            // 上一帧实际停在哪（clamped），据此判断这一行还在不在视口里
            let off = ui
                .data(|d| d.get_temp::<f32>(last_off_id))
                .unwrap_or(0.0);
            let top = p as f32 * step_y;
            let bottom = top + row_h;
            let pad = 2.0;
            let outside = top < off + pad || bottom > off + view_h - pad;
            if outside {
                // 挪一屏：把当前行放到 60% 高度，往后约 10 行都不用再动
                let y = (top - view_h * 0.6).max(0.0);
                scroll = scroll.vertical_scroll_offset(y);
            }
        }
    }

    let cur = tbl.current;
    let editable = tbl.editable();
    // 本地表的时间已经包含偏移（平移直接改行、写回文件），显示时不能再加一次
    let sub_offset = if tbl.local { 0.0 } else { tbl.sub_offset };
    let job = tbl.job_id.clone();
    let mut edited = false;
    let mut seek: Option<f64> = None;
    let mut focus_row: Option<usize> = None;
    let mut picked: Option<usize> = None;
    // 多选点击先在循环里记账，出了循环再落到 `sui`（那时才拿得到 visible 顺序）
    let mut row_click: Option<(usize, u8, bool, bool)> = None;
    // 点序号格也支持 Ctrl / Shift 多选（不改文字、不进编辑）
    let mut index_click: Option<(usize, bool, bool)> = None;
    let mut nudges: Vec<(usize, f64)> = Vec::new();
    // 拖动攒一帧再提交：改值是 &mut rows 之外的事（table 的夹紧逻辑）
    let mut drags: Vec<(usize, Edge, f64)> = Vec::new();
    // Shift 走精细档：一句通常几秒，粗档 20ms/点，够用又不抖
    let modifier_state = ui.input(|i| i.modifiers);
    let fine = modifier_state.shift;
    let toggle_click = modifier_state.ctrl || modifier_state.command;
    let range_click = modifier_state.shift && !toggle_click;
    let filtering = visible.is_some();
    // 行右键：循环里整表被 `rows` 借着，先记在局部，出了循环再落到表上
    let mut open_menu: Option<(usize, egui::Pos2)> = None;
    // 编辑态：双击才进来，循环里只读一份快照
    // 交互状态以 egui data 为准：表正文重载不影响「正在改哪一行」
    let ui_state_id = ui.make_persistent_id("seg-ui-state");
    // 表头自检按钮 / 主循环动作会直接改 tbl.sel；如果和界面状态里的主选不同，
    // 说明是外部发起的单行跳转，把多选收成这一行。
    let wanted_sel = tbl.sel;
    let mut sui = ui
        .data(|d| d.get_temp::<SegUiState>(ui_state_id))
        .unwrap_or_default();
    let mut state_reset = false;
    if sui.job != job {
        sui = SegUiState {
            job: job.clone(),
            ..Default::default()
        };
        state_reset = true;
    }
    if !state_reset && wanted_sel != sui.sel {
        match wanted_sel {
            Some(row) => sui.select_single(row),
            None => {
                sui.sel = None;
                sui.multi.clear();
            }
        }
    }
    sui.normalize_selection(tbl.rows.len());
    if sui
        .editing
        .map(|(i, _)| i >= tbl.rows.len())
        .unwrap_or(false)
    {
        sui.editing = None;
    }
    let editing_row = sui.editing.map(|(i, _)| i);
    let editing_col = sui.editing.map(|(_, c)| c);
    // 编辑态刚翻转的这一帧：按上一帧的偏移钉回来，别让重排把列表推下去
    let was_editing = ui
        .data(|d| d.get_temp::<bool>(was_editing_id))
        .unwrap_or(false);
    if editing_row.is_some() != was_editing {
        let off = ui
            .data(|d| d.get_temp::<f32>(last_off_id))
            .unwrap_or(0.0);
        scroll = scroll.vertical_scroll_offset(off);
    }
    let sel_set: BTreeSet<usize> = if sui.multi.is_empty() {
        sui.sel.into_iter().collect()
    } else {
        sui.multi.clone()
    };
    let multi_selected = sel_set.len() > 1;
    let mut enter_edit: Option<(usize, u8)> = None;
    let mut leave_edit = false;
    // 每个格子的稳定 id 基座：request_focus 和 TextEdit 必须用同一个 id，
    // 否则光标进不去，进编辑也像没进
    let cell_base = ui.make_persistent_id("seg-cell");
    // 刚进编辑的宽限：双击那一下的鼠标抬起还在同一批输入里，
    // 不放一马就会当场把编辑态关掉
    let edit_at_id = ui.make_persistent_id("seg_edit_at");
    let rows = &mut tbl.rows;
    // 行高其实是内容撑出来的（TextEdit 比 ROW_H 高几像素，各行之间还可能差一两像素），
    // 悬停带按「这一行顶到下一行顶」算：既不留死区，也不会两行同时命中。
    // 第一行没有上一行可量，用上一帧量到的步长兜底；
    // 这个 Id 必须跨帧稳定，`Id::unique` 每帧都换钥匙，读不到上一帧的值。
    let step_id = ui.make_persistent_id("sub_row_step");
    let mut step = ui.data(|d| d.get_temp::<f32>(step_id)).unwrap_or(ROW_H + 6.0);
    let mut prev_top: Option<f32> = None;
    // 记住第一对相邻行量出来的步长：下一帧第一行要用的就是它（自己的行高），
    // 而不是列表末尾那对行的
    let mut first_step: Option<f32> = None;
    // 本帧量到的最大行高，留给下一帧的虚拟滚动用
    let mut max_row_h = 0.0f32;

    let scroll_out = scroll.show_rows(ui, row_h, shown, |ui, range| {
        for k in range {
            let i = match &visible {
                Some(v) => v[k],
                None => k,
            };
            let r = &mut rows[i];
            let is_cur = cur == Some(i);
            let is_cur_hit = cur_hit == Some(i);
            let is_sel = sel_set.contains(&i);
            let is_hit = !filtering && hit_rows.binary_search(&i).is_ok();
            // 行矩形按几何算：行是虚拟滚动里固定步长排的，`ui.cursor()` 就是这一行的顶。
            // 不能用 `max_rect()` 判断悬停——子控件加进来之前它是「剩余空间」，
            // 会把下面几行也算成悬停。
            let row_top = ui.cursor().top();
            if let Some(p) = prev_top {
                if row_top > p {
                    step = row_top - p;
                    if first_step.is_none() {
                        first_step = Some(step);
                    }
                }
            }
            prev_top = Some(row_top);
            let row_rect = egui::Rect::from_min_max(
                egui::pos2(ui.max_rect().left(), row_top),
                // 下沿收半像素：Rect::contains 是闭区间，不收的话
                // 两行交界那一像素会同时命中上下两行
                egui::pos2(ui.max_rect().right(), row_top + (step - 0.5).max(1.0)),
            );
            let hovered = ui.rect_contains_pointer(row_rect);
            // 整行右键：输入框不拦右键（egui 的 TextEdit 没有自己的右键菜单），
            // 所以这里能拿到；落点在指针上，菜单就贴着点的地方出来
            if hovered && ui.input(|i| i.pointer.secondary_clicked()) {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                    open_menu = Some((i, egui::pos2(p.x + 4.0, p.y + 2.0)));
                }
            }
            let row_frame = egui::Frame::new()
                .fill(if is_cur_hit {
                    ROW_HIT_CUR
                } else if is_cur {
                    ROW_CUR
                } else if is_hit {
                    ROW_HIT
                } else if is_sel {
                    // 单击选中的行：压在悬停色之上，点完立刻看得见选的是哪一行
                    SURFACE_HI
                } else if hovered {
                    // 悬停底色只给「没有更重要状态」的行：当前行/命中行/选中行
                    // 已经有自己的颜色，再叠一层悬停色会把它们和普通行混在一起
                    ROW_HOVER
                } else if i % 2 == 1 {
                    // 斑马纹：行高小，纯靠间距容易看串行
                    ROW_ZEBRA
                } else {
                    Color32::TRANSPARENT
                })
                .inner_margin(egui::Margin::ZERO)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        // 序号右对齐：个位数和两位数混在一起时，左对齐会让数字列参差不齐
                        let (idx_rect, idx_resp) =
                            ui.allocate_exact_size(egui::vec2(idx_w, ROW_H), egui::Sense::click());
                        if idx_resp.clicked() {
                            index_click = Some((i, toggle_click, range_click));
                        }
                        // 自检命中的行：序号转红、左边点一个小红点。
                        // 颜色优先级压在「当前行」之上——有问题这件事比播到哪儿更该被看见
                        let issue = issues
                            .binary_search_by(|x| x.row.cmp(&i))
                            .ok()
                            .map(|k| issues[k].kind);
                        ui.painter().text(
                            egui::pos2(idx_rect.right() - 10.0, idx_rect.center().y),
                            egui::Align2::RIGHT_CENTER,
                            format!("{}", i + 1),
                            egui::FontId::monospace(12.0),
                            if issue.is_some() {
                                theme::DANGER
                            } else if is_cur {
                                ACCENT
                            } else if hovered {
                                TEXT
                            } else {
                                TEXT_DIM
                            },
                        );
                        if let Some(kind) = issue {
                            ui.painter().circle_filled(
                                egui::pos2(idx_rect.left() + 3.0, idx_rect.center().y),
                                2.0,
                                theme::DANGER,
                            );
                            ui.interact(
                                idx_rect,
                                ui.scope_id().with(("sub_issue", i)),
                                egui::Sense::hover(),
                            )
                            .on_hover_text(kind.label());
                        }
                        let _ = ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if editable {
                                // ±0.1 秒微调按钮平时藏起来，整行干净；鼠标落到这一行才出现。
                                // 宽度必须照旧占位，否则按钮一出现整行内容就左右跳。
                                if hovered {
                                    if nudge_btn(ui, "−")
                                        .on_hover_text("整句提前 0.1 秒")
                                        .clicked()
                                    {
                                        nudges.push((i, -0.1));
                                    }
                                } else {
                                    ui.allocate_exact_size(
                                        egui::vec2(18.0, ROW_H - 4.0),
                                        egui::Sense::hover(),
                                    );
                                }
                            }
                            // 提示自己带换行：这一句在小字号下接近 300px，
                            // 一行铺出去会顶到侧栏边甚至画面区（被 mpv 子窗口盖住）
                            let drag_tip = if editable {
                                "拖动改这一端的时间（按住 Shift 更精细）\n点一下从这儿播"
                            } else {
                                "点一下从这儿播"
                            };
                            let t0 = time_handle(
                                ui,
                                &ts(r.start + sub_offset),
                                HANDLE_W,
                                editable,
                                is_cur,
                            )
                            .on_hover_text(format!("开头 {drag_tip}"));
                            ui.add_sized(
                                [ARROW_W, ROW_H],
                                egui::Label::new(
                                    RichText::new("→").size(9.0).color(TEXT_FAINT),
                                ),
                            );
                            let t1 = time_handle(
                                ui,
                                &ts(r.end + sub_offset),
                                HANDLE_W,
                                editable,
                                is_cur,
                            )
                            .on_hover_text(format!("结尾 {drag_tip}"));
                            if editable {
                                if hovered {
                                    if nudge_btn(ui, "+")
                                        .on_hover_text("整句推后 0.1 秒")
                                        .clicked()
                                    {
                                        nudges.push((i, 0.1));
                                    }
                                } else {
                                    ui.allocate_exact_size(
                                        egui::vec2(18.0, ROW_H - 4.0),
                                        egui::Sense::hover(),
                                    );
                                }
                            }
                            // 拖动：按指针位移换算成秒，夹紧在 table 里做
                            for (resp, edge) in [(&t0, Edge::Start), (&t1, Edge::End)] {
                                if resp.dragged() {
                                    let d = drag_secs(resp.drag_delta().x, fine);
                                    if d != 0.0 {
                                        drags.push((i, edge, d));
                                    }
                                }
                            }
                            if t0.clicked() {
                                if toggle_click || range_click {
                                    row_click = Some((i, 0, toggle_click, range_click));
                                } else {
                                    seek = Some(r.start + sub_offset);
                                    picked = Some(i);
                                }
                            }
                            if t1.clicked() {
                                if toggle_click || range_click {
                                    row_click = Some((i, 0, toggle_click, range_click));
                                } else {
                                    // 跳到结尾前一点：直接跳到 end 会正好看到字幕消失
                                    seek = Some((r.end - 0.3).max(r.start) + sub_offset);
                                    picked = Some(i);
                                }
                            }
                        });

                        if editing_row == Some(i) {
                            // 编辑态：只有点中的那一格是输入框，另一格仍是展示态，
                            // 点它就换到那一格去改。两格同时变输入框的话光标落在
                            // 哪一列全看运气，改完还要 Tab 才换得了列。
                            // id 里带行号和列号：虚拟滚动会复用控件位置，
                            // 用自动 id 的话滚动时焦点会跳到别的行上
                            let col = editing_col.unwrap_or(0);
                            let mut holding = false;
                            // 输入框自己吞掉了 Esc（egui 的 TextEdit 收到 Esc 就交还焦点），
                            // 所以光看按键事件等不到退出——还得看它这一帧有没有丢焦点
                            let mut dropped = false;
                            // ---- 原文格 ----
                            if col == 0 {
                                let src = ui.add_sized(
                                    [src_w, ROW_H],
                                    egui::TextEdit::singleline(&mut r.text)
                                        .id(cell_base.with((job.as_str(), i, 0u8)))
                                        .frame(egui::Frame::NONE.fill(SURFACE_HI))
                                        // 纵向不留边距：TextEdit 比展示用的 Label 高的话，
                                        // 这一行会把整张表的行高顶大，进编辑时列表往下滑一截
                                        .margin(egui::Margin::symmetric(4, 0))
                                        .hint_text("原文")
                                        .desired_width(src_w),
                                );
                                // 描边用 painter 画在格子内侧：给 Frame 加 stroke 会把
                                // 尺寸撑大两像素，行高一变整张表就跳
                                ui.painter().rect_stroke(
                                    src.rect,
                                    2.0,
                                    egui::Stroke::new(1.0, ACCENT),
                                    egui::StrokeKind::Inside,
                                );
                                if src.changed() {
                                    edited = true;
                                }
                                // 焦点要在弹出悬停提示（会消耗 Response）之前取
                                let focus = src.has_focus();
                                if src.lost_focus() {
                                    dropped = true;
                                }
                                if focus {
                                    focus_row = Some(i);
                                }
                                holding |= focus;
                            } else {
                                let src = ui.add_sized(
                                    [src_w, ROW_H],
                                    egui::Label::new(RichText::new(&r.text).color(TEXT))
                                        .truncate()
                                        // 截断后不再浮一层同样的全文：那一层贴在格子下面，
                                        // 看着像同一句又印了一行。看全文双击进编辑
                                        .show_tooltip_when_elided(false)
                                        .sense(egui::Sense::click()),
                                );
                                if src.clicked() {
                                    if toggle_click || range_click {
                                        row_click = Some((i, 0, toggle_click, range_click));
                                        leave_edit = true;
                                    } else {
                                        picked = Some(i);
                                        enter_edit = Some((i, 0));
                                    }
                                }
                            }
                            // ---- 译文格 ----
                            if col == 1 {
                                let dst = ui.add_sized(
                                    [dst_w, ROW_H],
                                    egui::TextEdit::singleline(&mut r.translation)
                                        .id(cell_base.with((job.as_str(), i, 1u8)))
                                        .frame(egui::Frame::NONE.fill(SURFACE_HI))
                                        .margin(egui::Margin::symmetric(4, 0))
                                        .hint_text("待翻译")
                                        .desired_width(dst_w),
                                );
                                ui.painter().rect_stroke(
                                    dst.rect,
                                    2.0,
                                    egui::Stroke::new(1.0, ACCENT),
                                    egui::StrokeKind::Inside,
                                );
                                if dst.changed() {
                                    edited = true;
                                }
                                let focus = dst.has_focus();
                                if dst.lost_focus() {
                                    dropped = true;
                                }
                                if focus {
                                    focus_row = Some(i);
                                }
                                holding |= focus;
                            } else {
                                let dst = ui.add_sized(
                                    [dst_w, ROW_H],
                                    egui::Label::new(
                                        RichText::new(if r.translation.is_empty() {
                                            "—"
                                        } else {
                                            r.translation.as_str()
                                        })
                                        .color(TEXT_DIM),
                                    )
                                    .truncate()
                                    .show_tooltip_when_elided(false)
                                    .sense(egui::Sense::click()),
                                );
                                if dst.clicked() {
                                    if toggle_click || range_click {
                                        row_click = Some((i, 1, toggle_click, range_click));
                                        leave_edit = true;
                                    } else {
                                        picked = Some(i);
                                        enter_edit = Some((i, 1));
                                    }
                                }
                            }
                            // 什么时候退出编辑：Enter / Esc 是明说的；
                            // 点走别处（那一格没焦点、指针也不在这一行）也算。
                            // 刚进来的 0.35 秒不判「没焦点」——焦点要下一帧才落地
                            let now = ui.input(|i| i.time);
                            let just_opened = ui
                                .data(|d| d.get_temp::<f64>(edit_at_id))
                                .map(|t| now - t < 0.35)
                                .unwrap_or(false);
                            let keys = ui.input(|i| {
                                i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Escape)
                            });
                            if keys || dropped || (!just_opened && !holding && !hovered) {
                                leave_edit = true;
                            }
                        } else if editable {
                            // 展示态：单击只选中，双击才进编辑。
                            // 以前格子里常驻输入框，手一碰就落光标，改字幕像拆炸弹
                            let src = ui.add_sized(
                                [src_w, ROW_H],
                                egui::Label::new(RichText::new(&r.text).color(TEXT))
                                    .truncate()
                                    .show_tooltip_when_elided(false)
                                    .sense(egui::Sense::click()),
                            );
                            if src.clicked() {
                                if toggle_click || range_click {
                                    row_click = Some((i, 0, toggle_click, range_click));
                                } else {
                                    picked = Some(i);
                                    focus_row = Some(i);
                                    let now = ui.input(|inp| inp.time);
                                    if sui.click(i, 0, now) {
                                        enter_edit = Some((i, 0));
                                    }
                                }
                            }
                            if src.double_clicked() && !toggle_click && !range_click {
                                picked = Some(i);
                                enter_edit = Some((i, 0));
                            }
                            let dst = ui.add_sized(
                                [dst_w, ROW_H],
                                egui::Label::new(
                                    RichText::new(if r.translation.is_empty() {
                                        "—"
                                    } else {
                                        r.translation.as_str()
                                    })
                                    .color(TEXT_DIM),
                                )
                                .truncate()
                                .show_tooltip_when_elided(false)
                                .sense(egui::Sense::click()),
                            );
                            if dst.clicked() {
                                if toggle_click || range_click {
                                    row_click = Some((i, 1, toggle_click, range_click));
                                } else {
                                    picked = Some(i);
                                    focus_row = Some(i);
                                    let now = ui.input(|inp| inp.time);
                                    if sui.click(i, 1, now) {
                                        enter_edit = Some((i, 1));
                                    }
                                }
                            }
                            if dst.double_clicked() && !toggle_click && !range_click {
                                picked = Some(i);
                                enter_edit = Some((i, 1));
                            }
                        } else {
                            // 只读态：用 Label，别让人以为能改
                            ui.add_sized(
                                [src_w, ROW_H],
                                egui::Label::new(RichText::new(&r.text).color(TEXT))
                                    .truncate()
                                    .show_tooltip_when_elided(false),
                            );
                            ui.add_sized(
                                [dst_w, ROW_H],
                                egui::Label::new(
                                    RichText::new(if r.translation.is_empty() {
                                        "—"
                                    } else {
                                        r.translation.as_str()
                                    })
                                    .color(TEXT_DIM),
                                )
                                .truncate()
                                .show_tooltip_when_elided(false),
                            );
                        }
                    });
                });
            // 左边一条强调色：当前播放行 2px，当前命中那处 3px。
            // 必须按这一行实际的框画——Frame 里的 max_rect 是「剩余空间」，
            // 高度会一路伸到列表底，条就会顺着当前行往下拖一整条。
            // 编辑格是 TextEdit，天生比展示用的 Label 高一点点。让它参与行高测量，
            // 整张表的行高就会被这一行顶大，虚拟滚动一重算，列表就整体往下滑一截。
            if editing_row != Some(i) {
                max_row_h = max_row_h.max(row_frame.response.rect.height());
            }
            if is_cur || is_cur_hit {
                let w = if is_cur_hit { 3.0 } else { 2.0 };
                let fr = row_frame.response.rect;
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(fr.left_top(), egui::vec2(w, fr.height())),
                    0.0,
                    ACCENT,
                );
            } else if multi_selected && is_sel {
                // 多选时用左侧细强调条标出每一句，和当前播放行区分开
                let fr = row_frame.response.rect;
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(fr.left_top(), egui::vec2(2.0, fr.height())),
                    0.0,
                    ACCENT,
                );
            }
        }
    });
    // 这一帧量到的步长留给下一帧的第一行用
    ui.data_mut(|d| d.insert_temp(step_id, first_step.unwrap_or(step)));
    // 进/出编辑的那一帧钉住滚动位置：编辑格哪怕只高半个像素，虚拟滚动也会
    // 按新的行高重算，玩家看到的就是「双击之后整张表往下滑了一截」
    ui.data_mut(|d| d.insert_temp(last_off_id, scroll_out.state.clamped_offset().y));
    ui.data_mut(|d| d.insert_temp(was_editing_id, editing_row.is_some()));
    // 行高同样留给下一帧：虚拟滚动按它算总高和可见范围
    ui.data_mut(|d| {
        d.insert_temp(
            row_h_id,
            if max_row_h > 0.0 { max_row_h } else { row_h },
        )
    });

    // 点序号格：普通点击只选中，Ctrl/Shift 走多选，不进入编辑
    if let Some((row, toggle, range)) = index_click {
        if row < tbl.rows.len() {
            if toggle {
                sui.toggle_selection(row);
            } else if range {
                sui.range_selection(row, visible.as_deref());
            } else {
                sui.select_single(row);
                picked = Some(row);
                focus_row = Some(row);
            }
        }
    }
    // 多选点击在循环结束后统一落地：Shift 连选要按当前可见行顺序取区间
    if let Some((row, col, toggle, range)) = row_click {
        if row < tbl.rows.len() {
            if toggle {
                sui.toggle_selection(row);
            } else if range {
                sui.range_selection(row, visible.as_deref());
            } else {
                let now = ui.input(|x| x.time);
                picked = Some(row);
                focus_row = Some(row);
                if sui.click(row, col, now) {
                    enter_edit = Some((row, col));
                }
            }
        }
    }
    tbl.focus_row = focus_row;
    // F2：选中哪行就改哪行的原文。双击是鼠标的走法，键盘也得有一条路
    if enter_edit.is_none()
        && editable
        && editing_row.is_none()
        && ui.input(|i| i.key_pressed(egui::Key::F2))
    {
        if let Some(i) = picked.or(sui.sel) {
            enter_edit = Some((i, 0));
        }
    }
    // 编辑态：进了哪一格，下一帧就把光标放进去；Enter/Esc/点走别处就退出
    if let Some((i, col)) = enter_edit {
        if i < tbl.rows.len() {
            sui.editing = Some((i, col));
            sui.select_single(i);
            // 时间要先取出来：egui 的 Context 一把锁管输入和数据，
            // 在 data_mut 里再 input() 就是同线程二次加锁——窗口会当场卡死（不吃 CPU）
            let now = ui.input(|x| x.time);
            ui.data_mut(|d| d.insert_temp(edit_at_id, now));
            ui.ctx().memory_mut(|m| {
                m.request_focus(cell_base.with((job.as_str(), i, col)))
            });
        }
    } else if leave_edit {
        sui.editing = None;
    }
    // 行被删掉之后，编辑态不能指着一个不存在的行
    if sui
        .editing
        .map(|(i, _)| i >= tbl.rows.len())
        .unwrap_or(false)
    {
        sui.editing = None;
    }
    // 单击（非多选）落到新的行；多选点击上面已经处理过，不再拆散选择
    if let Some(i) = picked {
        sui.select_single(i);
    }
    // Delete 删除所有选中行（输入框里打字时不抢 Backspace/Delete）
    if editable
        && sui.editing.is_none()
        && !ui.ctx().egui_wants_keyboard_input()
        && ui.input(|i| i.key_pressed(egui::Key::Delete))
    {
        let rows = sui.selected_rows();
        if !rows.is_empty() {
            actions.push(UiAction::DeleteCues(rows));
            sui.multi.clear();
            sui.sel = None;
            sui.last_click = None;
        }
    }
    // 拖动先落地：表格的夹紧规则（不越过邻居、留最短时长）都在 table 里
    if !drags.is_empty() {
        if let Some(i) = drags.first().map(|d| d.0) {
            sui.select_single(i);
            tbl.sel = Some(i);
        }
        let mut moved = false;
        for (i, edge, d) in drags {
            if tbl.drag_edge(i, edge, d).is_some() {
                moved = true;
            }
        }
        // 只置 dirty 不重扫查找：拖时间不动文本，命中位置没必要重算
        if moved {
            tbl.note_time_edit();
        }
    }
    for (i, d) in nudges {
        actions.push(UiAction::NudgeCue(i, d));
    }
    if edited {
        tbl.note_edit();
    }
    if let Some(t) = seek {
        actions.push(UiAction::Seek(t));
    }
    // 行右键菜单：先落到表上，再画在最后——画在滚动区里会被裁掉。
    // 右键点在多选范围里就保留多选做批量操作；点在范围外则先单选这一行。
    if let Some((row, pos)) = open_menu {
        if row < tbl.rows.len() {
            if !sui.is_selected(row) {
                sui.select_single(row);
            }
            tbl.cue_menu = Some(crate::table::CueMenu {
                row,
                pos,
                fresh: true,
            });
        }
    }
    tbl.sel = sui.sel;
    tbl.sel_rows = sui.selected_rows();
    if let Some(menu) = tbl.cue_menu {
        cue_menu_ui(ui, tbl, menu, actions);
    }
    // 落回 egui data（下一帧从这里读），同时给表留镜像：
    // 其它地方（Alt+←/→、右键菜单）仍然看表上的这两个字段
    ui.data_mut(|d| d.insert_temp(ui_state_id, sui.clone()));
    tbl.sel = sui.sel;
    tbl.sel_rows = sui.selected_rows();
    tbl.editing_row = sui.editing.map(|(i, _)| i);
}

/// 术语表面板：全局表 + 本片表，两张都按表格编辑。
///
/// 改动即写盘——TSV 就几十行，不该再点一次「保存」；字幕表本来就是
/// 编辑即落盘，术语表没道理例外。单击选中、双击进编辑，和对白表同一套手感。
fn glossary_bar(ui: &mut egui::Ui, tbl: &mut SegTable, actions: &mut Vec<UiAction>) {
    use crate::glossary::Scope;
    let row_h = 24.0;
    let g = &mut tbl.glossary;
    // 表格每个格子的稳定 id：编辑框和 request_focus 必须用同一个，
    // 否则焦点给不到框里，双击完还得再点一下才能打字
    let cell_base = ui.make_persistent_id("gloss-cell");
    let edit_bg = SURFACE_HI;
    let mut enter_edit: Option<(usize, u8)> = None;
    let mut leave_edit = false;
    // 按 Tab 时从这一格挪到下一格（同行译法 → 下一行原词）
    let mut advance: Option<(usize, u8)> = None;

    // 来源切换 + 文件名 + 重新载入
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let local_n = g.local.entries.len();
        let global_n = g.global.entries.len();
        for (scope, text, n) in [
            (Scope::Local, crate::i18n::tr("本片"), local_n),
            (Scope::Global, crate::i18n::tr("全局"), global_n),
        ] {
            let active = g.scope == scope;
            if ui
                .selectable_label(active, RichText::new(format!("{text} {n}")).size(12.0))
                .clicked()
                && !active
            {
                g.scope = scope;
                g.editing = None;
                g.sel = None;
            }
        }
        let missing = g.sheet().missing();
        let full = g
            .sheet()
            .path
            .clone()
            .or_else(|| g.sheet().want.clone())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        ui.label(
            RichText::new(g.sheet().label())
                .size(11.5)
                .color(if missing { TEXT_FAINT } else { TEXT_DIM }),
        )
        .on_hover_text(if missing {
            format!("还没有这个文件；第一次编辑就会建出来\n{full}")
        } else {
            full
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(theme::plain_button(crate::i18n::tr("重新载入")))
                .on_hover_text("丢掉这里的改动，按磁盘上的文件重读")
                .clicked()
            {
                actions.push(UiAction::ReloadGlossary);
            }
        });
    });

    // 列宽：原词略窄，译法占剩下的
    let avail = ui.available_width();
    let del_w = 20.0;
    let gap = 6.0;
    let src_w = ((avail - del_w - gap * 2.0) * 0.42).max(72.0);
    let dst_w = (avail - del_w - gap * 2.0 - src_w).max(72.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.add_sized(
            [src_w, 16.0],
            egui::Label::new(RichText::new("原词").size(11.0).color(TEXT_FAINT)),
        );
        ui.add_sized(
            [dst_w, 16.0],
            egui::Label::new(RichText::new("译法").size(11.0).color(TEXT_FAINT)),
        );
    });

    let n = g.sheet().entries.len();
    let now = ui.input(|inp| inp.time);
    // 刚进编辑的 0.35 秒内不判「点走别处」：开启编辑那一下的鼠标抬起
    // 也在同一批输入里，不放它一马就会当场把输入框关掉
    let just_opened = g
        .edit_at
        .map(|t| now - t < 0.35)
        .unwrap_or(false);
    let mut del: Option<usize> = None;
    let mut changed = false;
    let mut click: Option<(usize, u8)> = None;
    let mut add = false;

    egui::ScrollArea::vertical()
        .max_height(220.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for i in 0..n {
                let editing_col = match g.editing {
                    Some((r, c)) if r == i => Some(c),
                    _ => None,
                };
                let sel = g.sel == Some(i);
                egui::Frame::new()
                    .fill(if sel { SURFACE_HI } else { Color32::TRANSPARENT })
                    .inner_margin(egui::Margin::symmetric(2, 0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for col in 0u8..2u8 {
                                let w = if col == 0 { src_w } else { dst_w };
                                if editing_col == Some(col) {
                                    let sheet = g.sheet_mut();
                                    let Some(entry) = sheet.entries.get_mut(i) else {
                                        continue;
                                    };
                                    let buf = if col == 0 {
                                        &mut entry.src
                                    } else {
                                        &mut entry.dst
                                    };
                                    let id = cell_base.with(i).with(col as u16);
                                    let resp = ui.add_sized(
                                        [w, row_h],
                                        egui::TextEdit::singleline(buf)
                                            .id(id)
                                            .frame(egui::Frame::NONE.fill(edit_bg).stroke(
                                                egui::Stroke::new(1.0, ACCENT),
                                            ))
                                            .margin(egui::Margin::symmetric(4, 2))
                                            .hint_text(if col == 0 { "原词" } else { "译法" })
                                            .desired_width(w),
                                    );
                                    if resp.changed() {
                                        changed = true;
                                    }
                                    let holding = resp.has_focus();
                                    let keys = ui.input(|inp| {
                                        inp.key_pressed(egui::Key::Enter)
                                            || inp.key_pressed(egui::Key::Escape)
                                    });
                                    // 刚进编辑的那一帧还没拿到键盘焦点（request_focus 上一帧
                                    // 才发出），不能因为「没焦点」就当场退出去；只在真的点走
                                    // 别处时才结束编辑。
                                    let clicked_elsewhere = !just_opened
                                        && !holding
                                        && !resp.hovered()
                                        && ui.input(|inp| inp.pointer.any_click());
                                    if keys || clicked_elsewhere {
                                        leave_edit = true;
                                    }
                                    if ui.input(|inp| inp.key_pressed(egui::Key::Tab)) {
                                        advance = Some((i, col));
                                        leave_edit = true;
                                    }
                                } else {
                                    let sheet = g.sheet();
                                    let Some(entry) = sheet.entries.get(i) else {
                                        continue;
                                    };
                                    let text = if col == 0 {
                                        entry.src.as_str()
                                    } else {
                                        entry.dst.as_str()
                                    };
                                    let show = if text.trim().is_empty() {
                                        if col == 0 { "—" } else { "—" }
                                    } else {
                                        text
                                    };
                                    let color = if col == 0 { TEXT } else { TEXT_DIM };
                                    let lbl = ui.add_sized(
                                        [w, row_h],
                                        egui::Label::new(
                                            RichText::new(show).size(12.0).color(color),
                                        )
                                        .truncate()
                                        .show_tooltip_when_elided(false)
                                        .sense(egui::Sense::click()),
                                    );
                                    if lbl.clicked() {
                                        click = Some((i, col));
                                    }
                                }
                            }
                            if ui
                                .add_sized(
                                    [del_w, row_h],
                                    egui::Button::new(
                                        RichText::new("×").size(13.0).color(TEXT_FAINT),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text("删掉这一条，改完立刻保存")
                                .clicked()
                            {
                                del = Some(i);
                            }
                        });
                    });
            }
        });

    // 双击进编辑：同一行 0.45 秒内第二次单击（和对白表同一套判定）
    if let Some((i, col)) = click {
        let now = ui.input(|inp| inp.time);
        if g.last_click
            .is_some_and(|(last, t)| last == i && now - t < DOUBLE_CLICK_SECS)
        {
            enter_edit = Some((i, col));
            g.last_click = None;
        } else {
            g.last_click = Some((i, now));
            g.sel = Some(i);
        }
    }
    if let Some((i, col)) = enter_edit {
        g.editing = Some((i, col));
        g.edit_at = Some(ui.input(|inp| inp.time));
        g.sel = Some(i);
        let id = cell_base.with(i).with(col as u16);
        ui.ctx().memory_mut(|m| m.request_focus(id));
    } else if leave_edit {
        g.editing = None;
    }
    // Tab：填完原词直接跳到译法，译法填完跳到下一行原词
    if let Some((i, col)) = advance {
        let next = if col == 0 { (i, 1) } else { (i + 1, 0) };
        if next.0 < n {
            g.editing = Some(next);
            g.edit_at = Some(ui.input(|inp| inp.time));
            g.sel = Some(next.0);
            ui.ctx()
                .memory_mut(|m| m.request_focus(cell_base.with(next.0).with(next.1 as u16)));
        }
        if changed {
            g.save();
        }
    }

    // 底部：加一行 + 说明
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if ui
            .add(theme::plain_button(crate::i18n::tr("加一行")))
            .on_hover_text("在末尾加一条空行，接着填")
            .clicked()
        {
            add = true;
        }
        if let Some(i) = del {
            g.delete_row(i);
        } else if add {
            g.add_row();
            // 新行直接落在编辑态，省得再双击一次
            let i = g.sheet().entries.len().saturating_sub(1);
            g.editing = Some((i, 0));
            g.edit_at = Some(ui.input(|inp| inp.time));
            g.sel = Some(i);
            ui.ctx().memory_mut(|m| m.request_focus(cell_base.with(i).with(0u16)));
        } else if changed {
            g.save();
        }
    });

    let hint = g.hint();
    if let Some(e) = g.sheet().error.as_deref() {
        ui.label(RichText::new(e).size(11.5).color(DANGER));
    } else {
        let text = if hint.is_empty() {
            "单击选中、双击才改；改完自动保存，翻译下一批就生效".to_string()
        } else {
            hint
        };
        ui.label(RichText::new(text).size(11.5).color(TEXT_FAINT));
    }
}

/// 字幕表的行右键菜单：插一句、删这句、只重译这句。
///
/// 用 egui 自己的浮层（`Area` + 竖排按钮）而不是原生菜单：表格在右侧抽屉里，
/// 永远不会被 mpv 子窗口盖住，egui 画的省一套 Win32 代码。
fn cue_menu_ui(
    ui: &mut egui::Ui,
    tbl: &mut SegTable,
    menu: crate::table::CueMenu,
    actions: &mut Vec<UiAction>,
) {
    let row = menu.row;
    let mut selected: Vec<usize> = tbl
        .sel_rows
        .iter()
        .copied()
        .filter(|&i| i < tbl.rows.len())
        .collect();
    selected.sort_unstable();
    selected.dedup();
    // 右键落在多选范围内：保留多选做批量操作；否则按单行处理
    if selected.len() < 2 || !selected.contains(&row) {
        selected = vec![row];
    }
    let multi = selected.len() > 1;
    let struct_ok = tbl.can_edit_structure();
    let editable = tbl.editable();
    let can_delete = struct_ok && tbl.rows.len() > selected.len();
    let Some(r) = tbl.rows.get(row) else {
        tbl.cue_menu = None;
        return;
    };
    let end = r.end;
    let translate_rows: Vec<usize> = if editable {
        selected
            .iter()
            .copied()
            .filter(|&i| {
                tbl.rows
                    .get(i)
                    .map(|r| !r.text.trim().is_empty())
                    .unwrap_or(false)
            })
            .collect()
    } else {
        Vec::new()
    };
    let can_translate = editable && !translate_rows.is_empty();
    // 菜单贴着指针出来，别越过窗口右边
    let width = 196.0;
    let pos = egui::pos2(
        menu.pos
            .x
            .min(ui.ctx().content_rect().right() - width - 8.0),
        menu.pos.y,
    );

    let mut act: Option<UiAction> = None;
    let area = egui::Area::new(egui::Id::unique("cue_row_menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ui.ctx(), |ui| {
            ui.scope(|ui| {
                // 菜单项的底色交给 egui：悬停淡色、无边框，和整个界面同一套手感
                ui.style_mut().spacing.button_padding = egui::vec2(10.0, 6.0);
                let v = &mut ui.style_mut().visuals;
                v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                v.widgets.inactive.bg_stroke = Stroke::NONE;
                v.widgets.hovered.weak_bg_fill = ROW_HOVER;
                v.widgets.hovered.bg_stroke = Stroke::NONE;
                v.widgets.active.weak_bg_fill = ROW_HIT;
                v.widgets.active.bg_stroke = Stroke::NONE;

                egui::Frame::popup(ui.style())
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(theme::R_CTRL))
                    .inner_margin(egui::Margin::symmetric(4, 4))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        let item = |ui: &mut egui::Ui, text: &str, on: bool, tip: &str| {
                            let r = ui.add_sized(
                                [width, 26.0],
                                egui::Button::new(RichText::new(text).size(12.5))
                                    .frame(true),
                            );
                            // 禁用项也要能说清为什么不能点
                            let r = if on {
                                r.on_hover_text(tip)
                            } else {
                                r.on_disabled_hover_text(tip)
                            };
                            on && r.clicked()
                        };
                        if multi {
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new(format!("已选 {} 句", selected.len()))
                                        .size(11.5)
                                        .color(TEXT_FAINT),
                                );
                            });
                            if item(
                                ui,
                                &format!("{}所选 {} 句", crate::i18n::tr("删除"), selected.len()),
                                can_delete,
                                if can_delete {
                                    "一次删掉选中的所有句子（可撤销）"
                                } else {
                                    "至少留一句，或者表正在跑任务"
                                },
                            ) {
                                act = Some(UiAction::DeleteCues(selected.clone()));
                            }
                            if item(
                                ui,
                                crate::i18n::tr("所选整体提前 0.1 秒"),
                                struct_ok,
                                if struct_ok {
                                    "把选中的句子时间一起提前 0.1 秒（可撤销）"
                                } else {
                                    "表正在跑任务，现在不能改时间"
                                },
                            ) {
                                act = Some(UiAction::NudgeCue(row, -0.1));
                            }
                            if item(
                                ui,
                                crate::i18n::tr("所选整体推后 0.1 秒"),
                                struct_ok,
                                if struct_ok {
                                    "把选中的句子时间一起推后 0.1 秒（可撤销）"
                                } else {
                                    "表正在跑任务，现在不能改时间"
                                },
                            ) {
                                act = Some(UiAction::NudgeCue(row, 0.1));
                            }
                            ui.separator();
                            if item(
                                ui,
                                &format!(
                                    "{}所选 {} 句",
                                    crate::i18n::tr("重新翻译"),
                                    translate_rows.len()
                                ),
                                can_translate,
                                if can_translate {
                                    "把选中的句子一起重新交给翻译模型，覆盖它们现在的译文"
                                } else {
                                    "所选句子没有原文，或者表正在跑任务"
                                },
                            ) {
                                act = Some(UiAction::TranslateCues(translate_rows.clone()));
                            }
                        } else {
                            // 插在「这一句结束」那个时间点：insert_at 会避开重叠，
                            // 后面没空档就顺延两秒
                            if item(
                                ui,
                                crate::i18n::tr("在下方插入行"),
                                struct_ok,
                                if struct_ok {
                                    "在这一句下面加一行空字幕，接着往里写字"
                                } else {
                                    "表正在跑任务，先等它结束"
                                },
                            ) {
                                act = Some(UiAction::NewCueAt(tbl.media_time(end)));
                            }
                            if item(
                                ui,
                                crate::i18n::tr("删除这一句"),
                                can_delete,
                                if can_delete {
                                    "删掉这一句（可撤销）"
                                } else {
                                    "只剩一句了，或者表正在跑任务"
                                },
                            ) {
                                act = Some(UiAction::DeleteCue(row));
                            }
                            ui.separator();
                            if item(
                                ui,
                                crate::i18n::tr("重新翻译这一句"),
                                can_translate,
                                if can_translate {
                                    "只把这一句重新交给翻译模型，覆盖它现在的译文"
                                } else {
                                    "这一句没有原文，或者表正在跑任务"
                                },
                            ) {
                                act = Some(UiAction::TranslateCue(row));
                            }
                        }
                        // 禁用不是坏掉，是这种格式就是不能增删：原因直接写在菜单里，
                        // 比藏进悬停提示更该被看见
                        if !struct_ok {
                            ui.separator();
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space(6.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(crate::i18n::tr(
                                            "表正在跑任务，现在不能增删",
                                        ))
                                        .size(11.0)
                                        .color(TEXT_FAINT),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                    });
            });
        });

    // 点击菜单外面 / Esc 关掉；打开它的那一次右键不算
    if menu.fresh {
        if let Some(m) = tbl.cue_menu.as_mut() {
            m.fresh = false;
        }
    } else {
        let clicked = ui.ctx().input(|i| i.pointer.any_click());
        let inside = ui
            .ctx()
            .pointer_interact_pos()
            .map(|p| area.response.rect.contains(p))
            .unwrap_or(false);
        let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
        if esc || (clicked && !inside) {
            tbl.cue_menu = None;
        }
    }
    if let Some(a) = act {
        tbl.cue_menu = None;
        actions.push(a);
    }
}

/// 查找栏：上面一行条件，下面一行替换。
///
/// 计数器放在查找框右边——改一个字就要立刻看到命中数变化，
/// 所以这里比别处多调一次 `ensure_find()`，不等下一帧。
fn find_bar(ui: &mut egui::Ui, tbl: &mut SegTable, actions: &mut Vec<UiAction>) {
    let editable = tbl.editable();
    let qid = egui::Id::unique("find-query");
    let mut step = 0i32;
    let mut do_one = false;
    let mut do_all = false;

    let mut enter = false;
    let mut esc = false;
    ui.horizontal_wrapped(|ui| {
        let q = ui.add(
            egui::TextEdit::singleline(&mut tbl.find.query)
                .id(qid)
                .hint_text(crate::i18n::tr("查找（输入即定位）"))
                .desired_width(180.0),
        );
        // 单行输入框按 Enter 会主动交还焦点，所以从响应里取这一下，
        // 不能等后面再去查 has_focus（那时已经不是它了）
        if q.lost_focus() {
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                enter = true;
            } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                esc = true;
            }
        }
        egui::ComboBox::from_id_salt("find_scope")
            .selected_text(RichText::new(tbl.find.scope.label()).size(12.0))
            .width(56.0)
            .show_ui(ui, |ui| {
                for s in Scope::ALL {
                    ui.selectable_value(&mut tbl.find.scope, s, s.label());
                }
            });
        ui.checkbox(
            &mut tbl.find.case_sensitive,
            RichText::new(crate::i18n::tr("区分大小写")).size(12.0),
        );
        ui.checkbox(
            &mut tbl.find.only_matching,
            RichText::new(crate::i18n::tr("只看匹配")).size(12.0),
        )
        .on_hover_text(crate::i18n::tr("表格只剩命中行；正在编辑的那行不会消失"));

        // 条件刚改过就先重扫一遍，计数才是这一帧的
        tbl.ensure_find();
        let has_hits = !tbl.find.hits.is_empty();
        if ui
            .add_enabled(has_hits, theme::ghost_button("↑"))
            .on_hover_text(crate::i18n::tr("上一处（Shift+Enter）"))
            .clicked()
        {
            step = -1;
        }
        if ui
            .add_enabled(has_hits, theme::ghost_button("↓"))
            .on_hover_text(crate::i18n::tr("下一处（Enter）"))
            .clicked()
        {
            step = 1;
        }
        let count = tbl.find.count_text();
        if !count.is_empty() {
            theme::chip(ui, count, ACCENT, ACCENT.gamma_multiply(0.16));
        }
    });

    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut tbl.find.replace)
                .hint_text(crate::i18n::tr("替换为（留空即删除）"))
                .desired_width(180.0),
        );
        let can = editable && !tbl.find.hits.is_empty();
        if ui
            .add_enabled(can, theme::primary_button(crate::i18n::tr("替换本条")))
            .on_hover_text(crate::i18n::tr("只换当前这一处（就是带蓝边的那行）"))
            .clicked()
        {
            do_one = true;
        }
        if ui
            .add_enabled(can, theme::ghost_button(crate::i18n::tr("全部替换")))
            .on_hover_text(crate::i18n::tr("按当前范围替换所有命中"))
            .clicked()
        {
            do_all = true;
        }
        if !editable {
            ui.label(
                RichText::new(crate::i18n::tr("任务执行中，只能看不能改"))
                    .size(11.0)
                    .color(WARN),
            );
        }
    });

    if esc {
        tbl.find.open = false;
        return;
    }

    // 查找框里按 Enter 走下一处、Shift+Enter 上一处。
    // 走完把焦点还回输入框，好让人接着按 Enter 一直往下跳。
    if enter {
        step = if ui.input(|i| i.modifiers.shift) { -1 } else { 1 };
        ui.ctx().memory_mut(|m| m.request_focus(qid));
    }

    if step != 0 {
        if let Some(row) = tbl.find_step(step) {
            tbl.find.scroll_to = Some(row);
        }
    }
    if do_one {
        let n = tbl.replace_current();
        if let Some(h) = tbl.find.current() {
            tbl.find.scroll_to = Some(h.row);
        }
        actions.push(UiAction::Toast(if n > 0 {
            "替换 1 处（未保存）".to_string()
        } else {
            "这一处已经不存在了，重新查一下".to_string()
        }));
    }
    if do_all {
        let n = tbl.replace_all();
        actions.push(UiAction::Toast(if n > 0 {
            format!("替换 {n} 处（未保存）")
        } else {
            "没有可替换的内容".to_string()
        }));
    }
}

/// 表格行里的「−」「+」小按钮：整句平移 0.1 秒。
///
/// 手绘，不用 `Button`：Button 的最小高度（interact_size.y + 内边距）比行高还高，
/// 按钮一出现就把整行撑高 3px，下面所有行跟着往下跳——鼠标划过列表会抖。
/// 这里固定占 18×(ROW_H-4)，和隐藏时的占位块一模一样，出现/消失不改变布局。
fn nudge_btn(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(18.0, ROW_H - 4.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::R_TINY), SURFACE_HI);
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.0),
        if resp.hovered() { TEXT } else { TEXT_FAINT },
    );
    resp
}

/// 时间列里的一个可拖把手：横向拖动它，改这一端的时间。
///
/// 为什么不用 Slider：一行才 24px 高，滑杆塞进去没多少可拖的行程；
/// 直接拖时间文字更接近校对时的动作（「这句从 3.2 秒开始」）。
/// 悬停给左右箭头光标 + 一层底色，免得用户不知道这里能拖。
fn time_handle(
    ui: &mut egui::Ui,
    text: &str,
    w: f32,
    editable: bool,
    hot: bool,
) -> egui::Response {
    let sense = if editable {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::click()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, ROW_H), sense);
    let dragging = resp.dragged();
    let bg = if dragging {
        ACCENT.gamma_multiply(0.28)
    } else if editable && resp.hovered() {
        SURFACE
    } else {
        Color32::TRANSPARENT
    };
    let fg = if dragging {
        TEXT
    } else if hot {
        ACCENT
    } else {
        TEXT_DIM
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(theme::R_TINY), bg);
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        FontId::monospace(10.0),
        fg,
    );
    if editable && (resp.hovered() || dragging) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    resp
}

/// 指针横向位移（点）换算成秒。往左拖给负数，`drag_edge` 自己会夹住。
fn drag_secs(dx_pts: f32, fine: bool) -> f64 {
    let per_sec = if fine { PT_PER_SEC_FINE } else { PT_PER_SEC };
    dx_pts as f64 / per_sec
}

/// 表格里的时间码：一秒精度就够（校对看的是"第几句"，不是帧）
fn ts(t: f64) -> String {
    let t = t.max(0.0);
    let h = (t / 3600.0) as u64;
    let m = ((t % 3600.0) / 60.0) as u64;
    let s = t % 60.0;
    if h > 0 {
        format!("{h}:{m:02}:{s:04.1}")
    } else {
        format!("{m}:{s:04.1}")
    }
}

/// 语言代码的展示名：优先后端清单（102 种全量），后端没连上才用内置的常用几种。
fn lang_label_in<'a>(code: &'a str, languages: &'a [(String, String)]) -> &'a str {
    languages
        .iter()
        .find(|(c, _)| c == code)
        .map(|(_, label)| label.as_str())
        .unwrap_or_else(|| lang_label(code))
}

/// 语言名的显示：后端／内置表里那几个中文名（中文、粵語、繁體中文）跟着界面语言走，
/// 其余语言本来就是自称（English、日本語、Русский…），原样显示。
fn ui_lang_label(label: &str) -> String {
    match label {
        "中文" => crate::i18n::tr("中文").to_string(),
        "粵語" => crate::i18n::tr("粵語").to_string(),
        "繁體中文" => crate::i18n::tr("繁體中文").to_string(),
        other => other.to_string(),
    }
}

/// 目标语言的中文名（常用几种给中文名，其余按代码显示）
fn lang_label(code: &str) -> &str {
    match code {
        "zh" => "中文",
        "zh-tw" => "繁體中文",
        "ja" => "日本語",
        "en" => "English",
        "ko" => "한국어",
        "fr" => "Français",
        "de" => "Deutsch",
        "es" => "Español",
        "ru" => "Русский",
        "pt" => "Português",
        "it" => "Italiano",
        "ar" => "العربية",
        "th" => "ไทย",
        "vi" => "Tiếng Việt",
        "id" => "Bahasa Indonesia",
        "tr" => "Türkçe",
        "nl" => "Nederlands",
        "pl" => "Polski",
        "uk" => "Українська",
        other => other,
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::SegRow;

    fn state(has_table: bool) -> UiState {
        UiState {
            local_table: false,
            media_name: "t.mp4".into(),
            has_media: true,
            logo: None,
            subtitle_cues: 0,
            position: 0.0,
            duration: 0.0,
            volume: 100.0,
            muted: false,
            speed: 1.0,
            paused: true,
            fullscreen: false,
            always_on_top: false,
            playlist_tab: 0,
            live_entries: Vec::new(),
            live_current: None,
            live_tab: 0,
            live_bps: 0.0,
            live_presets: Vec::new(),
            show_playlist: false,
            playlist: Vec::new(),
            playlist_subs: Vec::new(),
            playlist_tasks: Vec::new(),
            playlist_drag: None,
            transcribe_open: false,
            cue_spans: Vec::new(),
            cue_texts: Vec::new(),
            timeline_view: (0.0, 0.0),
            waveform: None,
            toast: None,
            workbench_status: None,
            languages: Vec::new(),
            workbench_progress: None,
            translate_progress: None,
            workbench_stage: String::new(),
            has_table,
            edit_mode: if has_table {
                SubtitleEditMode::Table
            } else {
                SubtitleEditMode::Off
            },
            timeline_cue: None,
            caption_editing: false,
            sub_style: Default::default(),
            video: None,
            audio_only: false,
            video_aspect: None,
            caption: None,
            live_title: None,
            live_radio: false,
            live_level: 0.0,
            live_wave: Vec::new(),
            radio_bars: Vec::new(),
            radio_peaks: Vec::new(),
            ocr_busy: false,
            ocr_scan: None,
            ocr_lines: None,
            ocr_notes: Vec::new(),
            notes_tab: false,
            music_view: false,
            music_installed: false,
            music_running: false,
            music_weights: false,
            music_line: String::new(),
            music_songs: Vec::new(),
            music_sel: None,
            music_stage: String::new(),
            music_progress: None,
            music_secs: 0.0,
            music_busy: false,
            music_hint: String::new(),
            music_rename_on: false,
            music_cover: None,
            music_score: None,
            music_score_tab: false,
            music_score_paper: true,
            music_playing: false,
            music_stem: String::new(),
            music_active_track: String::new(),
            music_solo: Vec::new(),
            music_ended: false,
            music_tracks_ready: false,
            music_tracks: false,
            music_track_waves: Vec::new(),
            music_repeat: MusicRepeat::Off,
        }
    }

    fn table(rows: Vec<SegRow>) -> SegTable {
        SegTable {
            job_id: "j".into(),
            local: false,
            local_path: None,
            local_modified: None,
            local_source_lines: Vec::new(),
            new_rows: Vec::new(),
            local_original: String::new(),
            width: SUBTITLE_SIDEBAR_W,
            total: rows.len(),
            translated: rows.iter().filter(|r| !r.translation.trim().is_empty()).count(),
            baseline: crate::table::Snap {
                rows: rows.clone(),
                source_lines: Vec::new(),
                new_rows: Vec::new(),
            },
            rows,
            status: "transcribed".into(),
            sub_offset: 0.0,
            dirty: false,
            last_edit: None,
            saving: false,
            saved_at: None,
            error: None,
            follow: true,
            scroll_to: None,
            current: None,
            sel: None,
            sel_rows: Vec::new(),
            target_lang: "zh".into(),
            save_fmt: table::SAVE_FMT_DEFAULT.into(),
            save_kind: table::SAVE_KIND_DEFAULT.into(),
            find: Default::default(),
            glossary: Default::default(),
            cue_menu: None,
            editing_row: None,
            focus_row: None,
            io: Default::default(),
            undo: Vec::new(),
            undo_gate: None,
        }
    }

    fn seg(text: &str) -> SegRow {
        SegRow {
            start: 0.0,
            end: 1.0,
            text: text.into(),
            translation: String::new(),
        }
    }

    /// 时间轴缩放的两个极限：最放大 1 秒窗口、最缩小全片，别无限缩下去。
    #[test]
    fn timeline_span_has_two_limits() {
        let dur = 6934.0; // 1:55:34
        // 最放大：1 秒窗口，再往里也停住
        assert!((clamp_timeline_span(0.05, dur) - TIMELINE_MIN_SPAN).abs() < 1e-9);
        assert!((clamp_timeline_span(-3.0, dur) - TIMELINE_MIN_SPAN).abs() < 1e-9);
        // 最缩小：全片，不会超过片长
        assert!((clamp_timeline_span(99999.0, dur) - dur).abs() < 1e-9);
        // 中间的值原样保留
        assert!((clamp_timeline_span(90.0, dur) - 90.0).abs() < 1e-9);
        // 短视频（全片不到 1 秒）：上下限都收成全片，不能 panic
        assert!((clamp_timeline_span(0.2, 0.4) - 0.4).abs() < 1e-9);
        // 时长未知（0）：退到最小窗口
        assert!((clamp_timeline_span(5.0, 0.0) - TIMELINE_MIN_SPAN).abs() < 1e-9);
        // NaN 不能漏进去
        assert!((clamp_timeline_span(f64::NAN, dur) - dur).abs() < 1e-9);
    }

    /// 时间轴上的吸附：只吸块的首尾，中段和空隙一律自由。
    #[test]
    fn snap_only_near_cue_edges() {
        let spans = [(10.0, 20.0), (22.0, 40.0)];
        let tol = 0.5;
        // 边界本身就吸到边界
        assert!((snap_to_cue_edge(10.0, &spans, tol) - 10.0).abs() < 1e-9);
        // 6px 以内：吸到最近的边
        assert!((snap_to_cue_edge(20.3, &spans, tol) - 20.0).abs() < 1e-9);
        assert!((snap_to_cue_edge(21.8, &spans, tol) - 22.0).abs() < 1e-9);
        // 块中段、两句空隙的正中间：原样返回，不被整块吞掉
        assert!((snap_to_cue_edge(15.0, &spans, tol) - 15.0).abs() < 1e-9);
        assert!((snap_to_cue_edge(21.0, &spans, tol) - 21.0).abs() < 1e-9);
        // 首句之前、末句之后：同样自由
        assert!((snap_to_cue_edge(9.2, &spans, tol) - 9.2).abs() < 1e-9);
        assert!((snap_to_cue_edge(41.3, &spans, tol) - 41.3).abs() < 1e-9);
        // 没有字幕块时不做任何事
        assert!((snap_to_cue_edge(7.25, &[], tol) - 7.25).abs() < 1e-9);
    }

    /// 最简顶栏：标题 + 自绘窗口按钮组，工具入口一个都不在顶栏。
    ///
    /// 盯三件事：窗口按钮画在顶栏右端（不会被挤出去），
    /// 顶栏只剩标题类文字，以及字幕/转录/样式这些入口不该常驻顶栏。
    #[test]
    fn minimal_topbar_keeps_only_window_buttons() {
        for width in [1440.0f32, 1280.0, 1024.0, 900.0] {
            let ctx = egui::Context::default();
            let mut st = state(true);
            st.edit_mode = SubtitleEditMode::Timeline;
            st.media_name = "20261128_客户访谈_第一段_最终版_v3.mp4".into();
            st.subtitle_cues = 240;
            st.workbench_progress = Some(0.42);
            st.workbench_stage = "已翻译 120/240 句".into();
            let mut tbl = table(vec![seg("x")]);
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(width, 800.0),
            ));
            let mut texts: Vec<(String, egui::Rect)> = Vec::new();
            let mut top_lines = 0usize;
            let mut top_right = 0.0f32;
            for i in 0..6 {
                input.time = Some(i as f64 * 0.1);
                let mut out = ctx.run_ui(input.clone(), |ui| {
                    let _ = draw(ui, &st, Some(&mut tbl));
                });
                texts = out
                    .shapes
                    .iter()
                    .filter_map(|cs| match &cs.shape {
                        egui::Shape::Text(t) => Some((
                            t.galley.text().to_string(),
                            egui::Rect::from_min_size(t.pos, t.galley.size()),
                        )),
                        _ => None,
                    })
                    .collect();
                // 自绘图标只有线段：统计顶栏带里的线段，顺手记最右边的 x
                top_lines = 0;
                top_right = 0.0;
                for cs in &out.shapes {
                    if let egui::Shape::LineSegment { points, .. } = &cs.shape {
                        if points[0].y <= TOPBAR_H && points[1].y <= TOPBAR_H {
                            top_lines += 1;
                            top_right = top_right.max(points[0].x).max(points[1].x);
                        }
                    }
                }
                out.textures_delta.clear();
            }

            // 五个图标（置顶/最小化/最大化/全屏/关闭）合计远不止 6 段线
            assert!(
                top_lines >= 6,
                "{width} 宽下顶栏没画出窗口按钮：{top_lines} 段线"
            );
            assert!(
                top_right > width - 250.0 && top_right <= width,
                "{width} 宽下窗口按钮不在右上角：最右 {top_right}"
            );

            let name = texts
                .iter()
                .find(|(t, _)| t.starts_with("20261128_客户访谈"))
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("{width} 宽下没画出文件名"));
            assert!(
                name.min.x >= 0.0 && name.max.x <= width,
                "{width} 宽下文件名跑到面板外了：{name:?}"
            );
            assert!(
                name.min.y >= 0.0 && name.max.y <= TOPBAR_H,
                "{width} 宽下文件名不在顶栏里：{name:?}"
            );
            // 「置顶」现在是文字按钮（不再画图钉），它应该出现在右上按钮组里
            let pin = texts
                .iter()
                .find(|(t, _)| t == "置顶")
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("{width} 宽下没画出「置顶」按钮"));
            assert!(
                pin.min.y >= 0.0 && pin.max.y <= TOPBAR_H && pin.min.x > width - 320.0
                    && pin.min.x <= width,
                "{width} 宽下「置顶」不在右上按钮组：{pin:?}"
            );
            for gone in [
                "新建转录…",
                "方案1",
                "方案2",
                "载入本地字幕…",
                "全屏",
                "240 句",
                "时间线字幕",
                "字幕表",
            ] {
                assert!(
                    texts.iter().all(|(t, _)| t != gone),
                    "{width} 宽下最简顶栏不该常驻「{gone}」"
                );
            }
        }
    }

    /// 设置面板已经搬进画面左上角的原生浮窗（settings_float.rs）。
    /// 这里只守一件事：egui 的画面里不该再冒出这些设置文案，
    /// 否则就是两条路线并存、用户会看到重复入口。
    #[test]
    fn settings_texts_moved_out_of_egui() {
        let gone = [
            "列表编辑字幕",
            "时间轴编辑字幕",
            "关闭字幕编辑模式",
            "主行",
            "副行",
            "描边",
            "贴底",
            "恢复默认",
            "载入本地字幕…",
            "重新扫描",
        ];
        for width in [1440.0f32, 1280.0, 1024.0, 900.0] {
            for has_table in [true, false] {
                let ctx = egui::Context::default();
                let mut st = state(has_table);
                st.media_name = "一个名字非常非常长的本地竖屏视频文件_最终版.mp4".into();
                let mut tbl = table(vec![seg("x")]);
                let mut input = egui::RawInput::default();
                input.screen_rect = Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(width, 800.0),
                ));
                for i in 0..4 {
                    input.time = Some(i as f64 * 0.1);
                    let mut out = ctx.run_ui(input.clone(), |ui| {
                        let _ = draw(ui, &st, if has_table { Some(&mut tbl) } else { None });
                    });
                    let texts = texts_of(&out);
                    for needle in gone {
                        assert!(
                            texts.iter().all(|(t, _)| t != needle),
                            "{width} 宽、has_table={has_table} 时 egui 里还画着「{needle}」"
                        );
                    }
                    out.textures_delta.clear();
                }
            }
        }
    }

    #[test]
    fn speed_clamps_and_formats() {
        assert_eq!(clamp_speed(1.0), 1.0);
        assert_eq!(clamp_speed(0.1), 0.5);
        assert_eq!(clamp_speed(4.0), 2.0);
        assert_eq!(clamp_speed(f64::NAN), 1.0);
        assert_eq!(clamp_speed(f64::INFINITY), 1.0);
        assert_eq!(format_speed(1.0), "1");
        assert_eq!(format_speed(1.25), "1.25");
        assert_eq!(format_speed(0.8), "0.8");
    }

    #[test]
    fn speed_steps_stop_at_ends() {
        assert_eq!(step_speed(1.0, -1), 0.9);
        assert_eq!(step_speed(1.0, 1), 1.25);
        assert_eq!(step_speed(0.5, -1), 0.5);
        assert_eq!(step_speed(2.0, 1), 2.0);
        // AI 设了非档位值时，从最近的档位继续走。
        assert_eq!(step_speed(1.1, 1), 1.25);
        assert_eq!(step_speed(1.1, -1), 1.0);
        assert_eq!(step_speed(1.4, 1), 1.5);
    }

    /// 无窗口跑几帧：egui 的布局/ID/虚拟滚动问题多半在这一层就炸，
    /// 不用开真窗口也不需要截图。只断言"不 panic 且动作合理"。
    fn run(ctx: &egui::Context, st: &UiState, tbl: &mut SegTable) -> Vec<UiAction> {
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        let mut acts = Vec::new();
        let mut out = ctx.run_ui(input, |ui| {
            let (a, _) = draw(ui, st, Some(tbl));
            acts = a;
        });
        // 没接真渲染器，纹理增量没人消费；不清掉 epaint 会在 drop 时 panic
        out.textures_delta.clear();
        acts
    }

    #[test]
    fn frames_render_with_and_without_find_bar() {
        let ctx = egui::Context::default();
        let st = state(true);
        let mut tbl = table(vec![seg("嗯，你好"), seg("再见"), seg("嗯，走吧")]);

        // 空表 + 关闭查找栏
        run(&ctx, &st, &mut tbl);
        // 打开查找栏、有命中（同时验证计数与高亮分支）
        tbl.find.open = true;
        tbl.find.query = "嗯，".into();
        for _ in 0..2 {
            run(&ctx, &st, &mut tbl);
        }
        assert_eq!(tbl.find.hits.len(), 2);
        // 只看匹配 + 记着某行有焦点：过滤后的行数会变，但必须能画出来
        tbl.find.only_matching = true;
        tbl.focus_row = Some(1);
        for _ in 0..2 {
            run(&ctx, &st, &mut tbl);
        }
        // focus_row 每帧由真实焦点重算，没人点就归零；这里只确认没被画崩
        assert_eq!(tbl.find.hits.len(), 2);
    }

    /// 字幕表的手感：一下只选中，同一格第二下才进编辑。
    /// 这两件事必须分开——格子一碰就变成输入框的话，改字幕像拆炸弹。
    #[test]
    fn seg_row_single_click_selects_and_second_click_edits() {
        let mut sui = SegUiState::default();

        // 第一下：选中，不编辑
        assert!(!sui.click(2, 0, 10.0));
        assert_eq!(sui.sel, Some(2));
        assert_eq!(sui.editing, None);

        // 0.2 秒后同一格再来一下：进编辑，只进原文那一格
        assert!(sui.click(2, 0, 10.2));
        assert_eq!(sui.sel, Some(2));
        assert_eq!(sui.editing, Some((2, 0)));
        // 配对用掉了：第三下不算双击，否则连点会一直粘在编辑态
        assert_eq!(sui.last_click, None);
        assert!(!sui.click(2, 0, 10.3));

        // 译文格同样只认自己那一列
        let mut sui = SegUiState::default();
        assert!(!sui.click(7, 1, 20.0));
        assert!(sui.click(7, 1, 20.1));
        assert_eq!(sui.editing, Some((7, 1)));
    }

    /// 先点原文再马上点译文，不算双击：跨列连点只是换格看，不能把人拽进编辑。
    #[test]
    fn seg_row_click_across_columns_is_not_double_click() {
        let mut sui = SegUiState::default();
        assert!(!sui.click(3, 0, 30.0));
        assert!(!sui.click(3, 1, 30.2));
        assert_eq!(sui.editing, None);
        assert_eq!(sui.sel, Some(3));
    }

    /// 隔太久、或者点在别的行，都只算单击。
    #[test]
    fn seg_row_slow_or_other_row_is_not_double_click() {
        let mut sui = SegUiState::default();
        assert!(!sui.click(2, 0, 10.0));
        // 超过双击窗口
        assert!(!sui.click(2, 0, 10.0 + DOUBLE_CLICK_SECS + 0.01));
        assert_eq!(sui.editing, None);
        // 换一行同样不算
        assert!(!sui.click(5, 0, 10.6));
        assert_eq!(sui.editing, None);
        assert_eq!(sui.sel, Some(5));
    }

    /// 双击进来的编辑态要能跨帧留住：状态放在 egui 的临时数据里，
    /// 表正文重载（换任务、外部改文件）都不该把它清掉。
    #[test]
    fn seg_edit_state_survives_frames() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("seg-ui-state-test");
        // 借一次 UI 拿到同一份 Memory，模拟两帧之间只隔一次重绘
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut sui = SegUiState {
                job: "local:a.ass".into(),
                editing: Some((3, 0)),
                sel: Some(3),
                last_click: None,
                ..Default::default()
            };
            ui.data_mut(|d| d.insert_temp(id, sui.clone()));
            sui.editing = Some((4, 1));
            ui.data_mut(|d| d.insert_temp(id, sui));
        });
        out.textures_delta.clear();

        let mut got = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            got = ui.data(|d| d.get_temp::<SegUiState>(id));
        });
        out.textures_delta.clear();
        let got = got.expect("编辑态在下一帧丢了");
        assert_eq!(got.editing, Some((4, 1)));
        assert_eq!(got.job, "local:a.ass");
    }

    /// Ctrl 点选和 Shift 连选：Ctrl 切换单行，Shift 按当前可见顺序取区间。
    #[test]
    fn seg_ctrl_click_and_shift_click_select_multiple_rows() {
        let mut sui = SegUiState::default();
        assert!(!sui.click(2, 0, 1.0));
        sui.toggle_selection(5);
        assert_eq!(sui.selected_rows(), vec![2, 5]);
        assert_eq!(sui.sel, Some(5));
        // Ctrl 再点一次取消这一行，只剩其他选中项
        sui.toggle_selection(2);
        assert_eq!(sui.selected_rows(), vec![5]);
        assert_eq!(sui.sel, Some(5));

        // 过滤后可见行是 [1, 3, 5, 7]：锚点 5 连选到 3 只选可见的 3、5
        let visible = [1usize, 3, 5, 7];
        sui.range_selection(3, Some(&visible));
        assert_eq!(sui.selected_rows(), vec![3, 5]);
        assert_eq!(sui.sel, Some(5));
        sui.range_selection(7, Some(&visible));
        assert_eq!(sui.selected_rows(), vec![5, 7]);

        // 全部 Ctrl 取消后清空选择
        sui.toggle_selection(5);
        sui.toggle_selection(7);
        assert!(sui.selected_rows().is_empty());
        assert_eq!(sui.sel, None);
    }

    /// 字幕表在右侧：打开后视频区必须让出右边，而不是从底部被挤矮。
    #[test]
    fn subtitle_sidebar_leaves_video_on_the_left() {
        let ctx = egui::Context::default();
        let mut st = state(true);
        let mut tbl = table(vec![seg("你好")]);
        st.timeline_cue = Some((0.0, 1.0));
        let video_rect = |ctx: &egui::Context, st: &UiState, tbl: &mut SegTable| {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 800.0),
            ));
            let mut rect = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(input, |ui| {
                (_, rect) = draw(ui, st, Some(tbl));
            });
            out.textures_delta.clear();
            rect
        };

        let with_table = video_rect(&ctx, &st, &mut tbl);
        assert!(with_table.right() < 900.0, "视频区没有给右侧字幕表让位");
        assert!(with_table.height() > 600.0, "字幕表仍从底部占用视频高度");

        st.edit_mode = SubtitleEditMode::Off;
        let without_table = video_rect(&ctx, &st, &mut tbl);
        assert!(without_table.right() > 1200.0, "收起后视频区没有恢复全宽");
    }

    /// 方案 2 不占用右侧边栏：时间线字幕编辑时，视频区应保持全宽。
    #[test]
    fn timeline_mode_leaves_video_full_width() {
        let ctx = egui::Context::default();
        let mut st = state(true);
        st.edit_mode = SubtitleEditMode::Timeline;
        let mut tbl = table(vec![seg("画面里的字幕")]);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        let mut rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(input, |ui| {
            (_, rect) = draw(ui, &st, Some(&mut tbl));
        });
        out.textures_delta.clear();
        assert!(rect.right() > 1200.0, "方案 2 仍给字幕表让出了宽度");
    }

    /// 左侧拖拽条改变宽度；随后最大化/还原不能把用户选好的宽度重置。
    #[test]
    fn subtitle_sidebar_drag_width_survives_window_changes() {
        let ctx = egui::Context::default();
        let mut tbl = table(vec![seg("你好")]);
        let st = state(true);
        let frame = |ctx: &egui::Context, tbl: &mut SegTable, width: f32, events: Vec<egui::Event>| {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(width, 800.0),
            ));
            input.events = events;
            let mut rect = egui::Rect::NOTHING;
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(input, |ui| {
                rect = subtitle_sidebar(ui, &st, tbl, &mut actions);
            });
            out.textures_delta.clear();
            rect
        };
        let pointer = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        let initial = frame(&ctx, &mut tbl, 2560.0, Vec::new());
        assert_eq!(initial.width(), SUBTITLE_SIDEBAR_W);
        let start = egui::pos2(initial.left() + 2.0, initial.center().y);
        let end = egui::pos2(start.x - 100.0, start.y);
        for events in [
            vec![egui::Event::PointerMoved(start)],
            vec![pointer(start, true)],
            vec![egui::Event::PointerMoved(end)],
            vec![pointer(end, false)],
        ] {
            frame(&ctx, &mut tbl, 2560.0, events);
        }
        let dragged = frame(&ctx, &mut tbl, 2560.0, Vec::new());
        assert_eq!(dragged.width(), SUBTITLE_SIDEBAR_W + 100.0);

        let restored = frame(&ctx, &mut tbl, 1280.0, Vec::new());
        assert_eq!(restored.width(), dragged.width(), "还原时把拖拽宽度重置了");
    }

    /// 完整界面（不是单独面板）连续放大/还原，字幕表宽度必须稳定。
    #[test]
    fn full_layout_sidebar_width_is_stable_across_window_changes() {
        let ctx = egui::Context::default();
        let mut tbl = table(vec![seg("你好")]);
        let frame = |ctx: &egui::Context, tbl: &mut SegTable, width: f32| {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(width, 800.0),
            ));
            let mut rect = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(input, |ui| {
                (_, _, rect) = draw_with_layout(ui, &state(true), Some(tbl), None, None, &mut String::new(), &mut String::new());
            });
            out.textures_delta.clear();
            rect
        };

        let first = frame(&ctx, &mut tbl, 1280.0);
        for width in [1920.0, 2560.0, 1280.0, 2560.0, 1280.0] {
            let rect = frame(&ctx, &mut tbl, width);
            assert!(
                (rect.width() - first.width()).abs() < 1.0,
                "窗口宽度 {width} 时字幕表宽度从 {} 变成 {}",
                first.width(),
                rect.width()
            );
            assert!(rect.right() <= width + 1.0, "字幕表跑出窗口右侧");
        }
    }

    fn playlist_task(status: &str, progress: f32) -> crate::ui_types::PlaylistTask {
        crate::ui_types::PlaylistTask {
            job_id: "run".into(),
            status: status.into(),
            label: "转录中".into(),
            stage: "识别中 10/100".into(),
            progress,
            active: true,
            failed: false,
            resumable: true,
            busy: false,
            error: "模型加载失败".into(),
            saved_name: "a.ass".into(),
            saved_path: r"D:\media\a.ass".into(),
            meta: "run · 40 句 · 00:03:00".into(),
        }
    }

    /// 任务卡的一切都画在播放列表卡上，转录表单是独立模态。
    #[test]
    fn playlist_cards_carry_job_state_and_modal_form() {
        let ctx = egui::Context::default();
        let mut jobs = crate::jobs::Center::new();
        let mut st = state(true);
        st.show_playlist = true;
        st.playlist = vec![("a.mp4".into(), false)];
        st.playlist_tasks = vec![Some(playlist_task("running", 0.42))];
        let mut input = egui::RawInput::default();
        input.screen_rect =
            Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1440.0, 900.0)));
        let mut actions = Vec::new();
        let mut video = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(input, |ui| {
            let (a, r) = draw_with_jobs(ui, &st, None, &mut jobs, None, &mut String::new(), &mut String::new());
            actions = a;
            video = r;
        });
        out.textures_delta.clear();
        let all = texts_from_shapes(&out.shapes).join("\n");
        for expected in [
            "转录中",
            "42%",
            "识别中 10/100",
            "模型加载失败",
            "已保存：a.ass",
            "run · 40 句 · 00:03:00",
            "取消任务",
            "继续转录",
        ] {
            assert!(all.contains(expected), "播放列表卡缺少 {expected}\n{all}");
        }
        assert!(!all.contains("任务中心"), "右侧任务中心应当已经撤掉\n{all}");
        assert!(video.width() > 200.0, "没有右栏时视频区不该这么窄");
        // 顶栏每帧都会回报设置按钮位置（浮窗贴靠用），它不是“动作”
        assert!(
            actions
                .iter()
                .all(|a| matches!(a, UiAction::SettingsAnchor(_))),
            "仅绘制不应产生任务动作"
        );

        // 转录设置框：模态，字段都在（「取消」已撤，关法是点遮罩或 Esc）
        jobs.show_new = true;
        jobs.form.paths = vec![r"D:\media\a.mp4".into()];
        st.transcribe_open = true;
        let mut input = egui::RawInput::default();
        input.screen_rect =
            Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 800.0)));
        let mut out = ctx.run_ui(input, |ui| {
            let _ = draw_with_jobs(ui, &st, None, &mut jobs, None, &mut String::new(), &mut String::new());
        });
        out.textures_delta.clear();
        let modal = texts_from_shapes(&out.shapes).join("\n");
        for expected in [
            "新建转录",
            "源语言",
            "识别引擎",
            "保存内容",
            "保存格式",
            "自动保存",
            "拖入文件",
            "开始转录",
            r"D:\media\a.mp4",
        ] {
            assert!(modal.contains(expected), "新建表单缺少 {expected}");
        }
        // 「取消」已经去掉：点遮罩或按 Esc 就关，再摆一个按钮是多余的。
        // 只比整串相等：卡片上的「取消任务」是另一回事，不能算进来
        let texts = texts_from_shapes(&out.shapes);
        assert!(
            !texts.iter().any(|t| t.trim() == "取消"),
            "新建表单不该再有「取消」按钮"
        );
        // 提交按钮贴右下角：卡片中线在屏幕中心（640），字得落在它右边
        let submit_x = out
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text().contains("开始转录") => Some(t.pos.x),
                _ => None,
            })
            .expect("没画出「开始转录」");
        assert!(
            submit_x > 640.0,
            "「开始转录」应该靠右，实际 x={submit_x}"
        );
    }


    fn texts_from_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        let mut out = Vec::new();
        for clipped in shapes {
            if let egui::Shape::Text(text) = &clipped.shape {
                out.push(text.galley.text().to_string());
            }
        }
        out
    }

    #[test]
    fn playlist_panel_renders_empty_and_populated() {
        let ctx = egui::Context::default();
        let mut st = state(false);
        st.show_playlist = true;
        let mut tbl = table(Vec::new());
        run(&ctx, &st, &mut tbl);

        st.playlist = vec![
            ("第一集.mp4".into(), true),
            (
                "这是一个名字非常非常长的音频文件，用来检查侧栏按钮会不会被挤出去.mp3"
                    .into(),
                false,
            ),
            ("第三集.wav".into(), false),
        ];
        st.playlist_subs = vec![
            Some("第一集.ass".into()),
            None,
            Some("第三集.srt".into()),
        ];
        for _ in 0..3 {
            let acts = run(&ctx, &st, &mut tbl);
            // 设置按钮位置的每帧回报不算操作
            assert!(
                acts.iter()
                    .all(|a| matches!(a, UiAction::SettingsAnchor(_))),
                "只是绘制不应产生操作"
            );
        }
    }

    /// 把一串事件灌进一帧（模拟键盘/输入）
    fn run_events(
        ctx: &egui::Context,
        st: &UiState,
        tbl: &mut SegTable,
        events: Vec<egui::Event>,
    ) -> Vec<UiAction> {
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        input.events = events;
        let mut acts = Vec::new();
        let mut out = ctx.run_ui(input, |ui| {
            let (a, _) = draw(ui, st, Some(tbl));
            acts = a;
        });
        out.textures_delta.clear();
        acts
    }

    fn press(key: egui::Key, mods: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: mods,
        }
    }

    /// 真的走一遍：Ctrl+F 开栏 → 聚焦 → 打字 → 命中变化 → Enter 跳下一处。
    /// 这条比上面那两帧画出来的测试值钱——它验证的是连线，不是布局。
    #[test]
    fn ctrl_f_then_typing_drives_the_find_bar() {
        let ctx = egui::Context::default();
        let st = state(true);
        let mut tbl = table(vec![seg("嗯，你好"), seg("再见"), seg("嗯，走吧")]);
        let none = egui::Modifiers::NONE;

        // 先稳定一帧，把字体、面板尺寸这些初始化掉
        run(&ctx, &st, &mut tbl);
        assert!(!tbl.find.open);

        // Ctrl+F 打开并聚焦。egui-winit 在非 mac 上会把 ctrl 同时映射成
        // command，这里照着造，否则 matches_logically 不认。
        let ctrl = egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        run_events(&ctx, &st, &mut tbl, vec![press(egui::Key::F, ctrl)]);
        assert!(tbl.find.open, "Ctrl+F 没打开查找栏");

        // 打字进查找框
        run_events(&ctx, &st, &mut tbl, vec![egui::Event::Text("嗯，".into())]);
        assert_eq!(tbl.find.query, "嗯，", "文字没进查找框（焦点没落到输入框）");
        assert_eq!(tbl.find.hits.len(), 2);

        // Enter 下一处
        run_events(&ctx, &st, &mut tbl, vec![press(egui::Key::Enter, none)]);
        assert_eq!(tbl.find.idx, 1);
        // scroll_to 在同一帧就被表格消费掉了，这里查当前命中落在哪一行
        assert_eq!(tbl.find.current().map(|h| h.row), Some(2));

        // Esc 收起
        run_events(&ctx, &st, &mut tbl, vec![press(egui::Key::Escape, none)]);
        assert!(!tbl.find.open, "Esc 没收起查找栏");
    }

    #[test]
    fn frames_render_without_table() {
        let ctx = egui::Context::default();
        let st = state(false);
        let mut tbl = table(Vec::new());
        for _ in 0..2 {
            run(&ctx, &st, &mut tbl);
        }
    }

    /// 把手必须真的收拖动：`Sense` 少给一个 drag、或者写成 hover，
    /// 拖起来会一点反应都没有，而画面上完全看不出来（悬停底色照样有）。
    ///
    /// 这里不经过 `draw()` —— 整页布局在无窗口帧里会把表格面板排到屏幕外，
    /// 指针落不上去；直接单摆一个把手，测的就是「这个控件能不能拖」。
    #[test]
    fn time_handle_accepts_drag() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(400.0, 200.0),
        ));
        let button = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        // 先空跑一帧，拿到把手实际落在哪儿
        let mut rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(input.clone(), |ui| {
            rect = time_handle(ui, "0:01.0", HANDLE_W, true, false).rect;
        });
        out.textures_delta.clear();
        assert!(rect.width() > 0.0, "把手没占到位");
        let c = rect.center();

        let mut dragged = false;
        let mut delta = egui::Vec2::ZERO;
        let mut steps: Vec<Vec<egui::Event>> = vec![
            vec![egui::Event::PointerMoved(c), button(c, true)],
            vec![egui::Event::PointerMoved(c + egui::vec2(10.0, 0.0))],
            vec![egui::Event::PointerMoved(c + egui::vec2(25.0, 0.0))],
            vec![button(c + egui::vec2(25.0, 0.0), false)],
        ];
        for (k, ev) in steps.iter_mut().enumerate() {
            input.time = Some(0.1 + k as f64 * 0.1);
            input.events = std::mem::take(ev);
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let r = time_handle(ui, "0:01.0", HANDLE_W, true, false);
                if r.dragged() {
                    dragged = true;
                    delta += r.drag_delta();
                }
            });
            out.textures_delta.clear();
        }
        assert!(dragged, "把手收不到拖动（Sense 写错了？）");
        assert!(
            delta.x > 10.0,
            "拖动位移没传出来，累计只有 {}",
            delta.x
        );
    }

    /// 像素 → 秒：粗档 50pt/秒，按住 Shift 十倍的精细度
    #[test]
    fn drag_distance_maps_to_seconds() {
        assert!((drag_secs(50.0, false) - 1.0).abs() < 1e-9);
        assert!((drag_secs(5.0, false) - 0.1).abs() < 1e-9);
        assert!((drag_secs(50.0, true) - 0.1).abs() < 1e-9);
        // 往左拖是负数，别把方向弄反
        assert!(drag_secs(-50.0, false) < 0.0);
    }

    /// 纯音频的字幕得真的画在视频区中央、不越界、主行在译文上面。
    ///
    /// 断言走 FullOutput 里的 text shape：位置和尺寸都是排版结果，
    /// 比肉眼看「好像居中」可靠，也省得截图。
    #[test]
    fn audio_caption_is_centered_and_inside() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut st = state(false);
        st.audio_only = true;
        st.subtitle_cues = 1;
        let main_text = "今日はいい天気ですね、散歩でもしませんか";
        let sub_text = "今天天气真好，要不要去散散步";
        st.caption = Some(crate::ui_types::Caption {
            main: main_text.into(),
            sub: sub_text.into(),
        });
        let mut tbl = table(vec![seg("x")]);

        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        let mut video = egui::Rect::NOTHING;
        let mut texts: Vec<(String, egui::Rect)> = Vec::new();
        for i in 0..8 {
            input.time = Some(i as f64 * 0.1);
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let (_, r) = draw(ui, &st, Some(&mut tbl));
                video = r;
            });
            texts = out
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    )),
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
        }

        let find = |needle: &str| {
            texts
                .iter()
                .find(|(t, _)| t == needle)
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("没画出「{needle}」"))
        };
        let main = find(main_text);
        let sub = find(sub_text);

        // 水平居中（允许 1px 的去整误差）
        assert!(
            (main.center().x - video.center().x).abs() <= 1.0,
            "主行没居中：{} vs {}",
            main.center().x,
            video.center().x
        );
        assert!((sub.center().x - video.center().x).abs() <= 1.0, "译文没居中");
        // 不出界：上下左右都在视频区里
        for (name, r) in [("主行", main), ("译文", sub)] {
            assert!(
                video.contains_rect(r),
                "{name}跑出视频区了：{r:?} / {video:?}"
            );
        }
        // 折行宽度不超过 78%：长句不能贴到边
        assert!(
            main.width() <= video.width() * 0.8,
            "主行没折行：宽 {} / 可用 {}",
            main.width(),
            video.width()
        );
        // 主行在上、译文在下
        assert!(main.bottom() <= sub.top(), "译文跑到主行上面了");

        // 句子之间的空隙：不留任何字幕文字（也不该蹦出空状态卡片）
        st.caption = None;
        let mut out = ctx.run_ui(input.clone(), |ui| {
            let _ = draw(ui, &st, Some(&mut tbl));
        });
        let leftover: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .filter(|t| t == main_text || t == sub_text || t == "纯音频")
            .collect();
        assert!(leftover.is_empty(), "空隙里不该再画字幕/卡片");
        out.textures_delta.clear();
    }


    /// 纯音频的三种画面都得画得出来：有当前句、句子之间空隙、一句字幕都没有。
    /// 这几条走的都是自绘 galley 的路子，最容易在无窗口帧里踩到折行/空文本。
    #[test]
    fn frames_render_audio_stage() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut tbl = table(vec![seg("今日はいい天気ですね")]);

        // 有当前句（主行 + 译文）
        let mut st = state(true);
        st.audio_only = true;
        st.subtitle_cues = 1;
        st.caption = Some(crate::ui_types::Caption {
            main: "今日はいい天気ですね、散歩でもしませんか".into(),
            sub: "今天天气真好，要不要去散散步".into(),
        });
        run(&ctx, &st, &mut tbl);

        // 句子之间的空隙：caption 是空，但整份字幕是有句子的——不能蹦出空状态卡片
        st.caption = None;
        run(&ctx, &st, &mut tbl);

        // 一句字幕都没有：走空状态卡片
        st.subtitle_cues = 0;
        run(&ctx, &st, &mut tbl);

        // 只有主行（独立播放的外挂字幕，没有译文）
        st.subtitle_cues = 1;
        st.caption = Some(crate::ui_types::Caption {
            main: "外挂字幕示例".into(),
            sub: String::new(),
        });
        run(&ctx, &st, &mut tbl);
    }

    #[test]
    fn local_video_keeps_portrait_aspect_instead_of_stretching() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut st = state(false);
        st.live_title = None; // 关键：这是拖入的普通本地视频，不是直播
        st.video_aspect = Some(1080.0 / 1920.0);
        st.duration = 123.0;
        let mut tbl = table(Vec::new());
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        let mut rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(input, |ui| {
            let (_, video) = draw(ui, &st, Some(&mut tbl));
            rect = video;
        });
        out.textures_delta.clear();

        assert!(rect.height() > 500.0, "竖屏应使用可用高度：{rect:?}");
        assert!(
            rect.width() < rect.height() * 0.60,
            "本地竖屏被铺成横屏或拉伸了：{rect:?}"
        );
        assert!(rect.center().x > 500.0 && rect.center().x < 800.0);
        let aspect = rect.width() / rect.height();
        assert!(
            (aspect - 1080.0 / 1920.0).abs() < 0.01,
            "视频矩形宽高比错误：{aspect}"
        );

        // 换成横屏后仍按比例适配，不能一直沿用竖屏的窄矩形。
        st.video_aspect = Some(16.0 / 9.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        let mut landscape = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(input, |ui| {
            let (_, video) = draw(ui, &st, Some(&mut tbl));
            landscape = video;
        });
        out.textures_delta.clear();
        assert!(landscape.width() > rect.width() * 2.0);
        assert!((landscape.width() / landscape.height() - 16.0 / 9.0).abs() < 0.01);
    }

    #[test]
    fn live_video_fits_narrow_without_stretching() {
        let area = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 800.0));
        let vertical = fit_aspect(area, 1080.0 / 1920.0);
        assert!((vertical.height() - 800.0).abs() < 0.01);
        assert!((vertical.width() - 450.0).abs() < 0.01);
        assert!((vertical.center().x - 600.0).abs() < 0.01);

        let landscape = fit_aspect(area, 16.0 / 9.0);
        assert!((landscape.width() - 1200.0).abs() < 0.01);
        assert!((landscape.height() - 675.0).abs() < 0.01);
        assert!((landscape.center().y - 400.0).abs() < 0.01);
        assert_eq!(fit_aspect(area, 0.0), area);
    }

    /// 布局的硬约束：顶栏 + 控制栏不能把画面吃掉。
    ///
    /// 调高度时最容易犯的错就是只改常量、不改里面的行高，表现是画面底部
    /// 被裁一条或者多出一块空白。这里锁住两条：顶栏正好压在顶上、控制栏
    /// 只占它标称的高度。允许 8px 误差是因为面板的边框/内边距由 egui 自己
    /// 再分摊几个像素，硬要像素级相等会变成测试 egui 而不是测我们的布局。
    #[test]
    fn panels_leave_room_for_video() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut st = state(false);
        st.edit_mode = SubtitleEditMode::Off;
        let mut tbl = table(Vec::new());

        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        let mut video = egui::Rect::NOTHING;
        // 面板尺寸逐帧收敛，跑几帧再量（真程序一直在跑，无所谓）
        for i in 0..8 {
            input.time = Some(i as f64 * 0.1);
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let (_, r) = draw(ui, &st, Some(&mut tbl));
                video = r;
            });
            out.textures_delta.clear();
        }

        assert_eq!(video.top(), TOPBAR_H, "顶栏没压在最上面");
        let reserved = 800.0 - video.bottom();
        assert!(
            (reserved - CONTROLS_H).abs() <= 8.0,
            "控制栏占了 {reserved}，标称 {CONTROLS_H}"
        );
        assert!(
            video.height() > 600.0,
            "画面被面板挤没了：高 {}",
            video.height()
        );
        // 右侧把手常驻（14 点，上下两枚拉手都关着也占位），其余宽度全给画面
        assert!(
            (video.width() - (1280.0 - 14.0)).abs() <= 1.0,
            "视频区宽度 {}",
            video.width()
        );
    }

    /// 方案 2 的进度条加高了，控制栏必须跟着长，不然按钮行被切掉。
    #[test]
    fn timeline_mode_grows_the_control_bar() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut st = state(true);
        st.edit_mode = SubtitleEditMode::Timeline;
        st.duration = 60.0;
        st.cue_spans = vec![(0.0, 2.0), (3.5, 6.0), (7.0, 9.25)];
        let mut tbl = table(vec![
            seg("第一句"),
            seg("第二句"),
            seg("第三句"),
        ]);

        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        let mut video = egui::Rect::NOTHING;
        for i in 0..8 {
            input.time = Some(i as f64 * 0.1);
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let (_, r) = draw(ui, &st, Some(&mut tbl));
                video = r;
            });
            out.textures_delta.clear();
        }

        let want = controls_h(SubtitleEditMode::Timeline);
        let reserved = 800.0 - video.bottom();
        assert!(
            (reserved - want).abs() <= 8.0,
            "方案 2 控制栏占了 {reserved}，标称 {want}"
        );
        assert!(want > CONTROLS_H, "时间线模式没有长高");
        assert!(
            video.height() > 580.0,
            "加高后画面被挤没了：高 {}",
            video.height()
        );
    }

    fn texts_of(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        out.shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    /// 直播态：独立的直播栏——LIVE 标记、频道名、已看时长、停止直播，没有进度条。
    ///
    /// 直播的 duration 是 0，照原样画会出现「0:00:00 / 0:00:00」和一个永远
    /// 拖不动的把手——看着像卡死。这里把这几件事一起钉住。
    #[test]
    fn live_mode_swaps_progress_for_a_live_badge() {
        let ctx = egui::Context::default();
        let mut st = state(false);
        st.live_title = Some("某主播 · 凌晨档".into());
        st.paused = false;
        let mut acts: Vec<UiAction> = Vec::new();
        let mut texts = Vec::new();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        ));
        for i in 0..4 {
            input.time = Some(i as f64 * 0.1);
            acts.clear();
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let (a, _) = draw(ui, &st, None);
                acts.extend(a);
            });
            texts = texts_of(&out);
            out.textures_delta.clear();
        }

        assert!(texts.iter().any(|(t, _)| t == "LIVE"), "没有直播标识");
        assert!(
            texts.iter().any(|(t, _)| t.contains("某主播")),
            "直播栏没带频道名"
        );
        assert!(texts.iter().any(|(t, _)| t == "停止直播"), "没有停止直播的入口");
        assert!(
            !texts.iter().any(|(t, _)| t == "0:00:00"),
            "直播不该显示 0:00:00 的时间码"
        );
        assert!(
            !acts
                .iter()
                .any(|a| matches!(a, UiAction::Seek(_) | UiAction::SeekPreview(_) | UiAction::SeekFinal(_))),
            "直播不能拖进度条"
        );
    }

    /// 点字幕表里的时间码要发出跳转；点正文格只选中，不跳。
    #[test]
    fn table_time_click_seeks_and_text_click_only_selects() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let st = state(true);
        let mut tbl = table(vec![
            SegRow {
                start: 5.0,
                end: 6.0,
                text: "第一句".into(),
                translation: "first".into(),
            },
            SegRow {
                start: 8.0,
                end: 9.0,
                text: "第二句".into(),
                translation: "second".into(),
            },
        ]);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        ));
        let mut acts: Vec<UiAction> = Vec::new();
        let mut out_shapes = Vec::new();
        for i in 0..4 {
            input.time = Some(i as f64 * 0.1);
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let mut a = Vec::new();
                subtitle_sidebar(ui, &st, &mut tbl, &mut a);
                acts.extend(a);
            });
            out_shapes = texts_of(&out);
            out.textures_delta.clear();
        }
        let center_of = |label: &str| {
            out_shapes
                .iter()
                .find(|(t, _)| t == label)
                .map(|(_, r)| r.center())
                .unwrap_or_else(|| panic!("没找到文字 {label}"))
        };
        let mut click = |pos: egui::Pos2, t: f64, acts: &mut Vec<UiAction>, tbl: &mut SegTable| {
            input.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            input.time = Some(t);
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let mut a = Vec::new();
                subtitle_sidebar(ui, &st, tbl, &mut a);
                acts.extend(a);
            });
            out.textures_delta.clear();
            input.events = vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }];
            input.time = Some(t + 0.05);
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let mut a = Vec::new();
                subtitle_sidebar(ui, &st, tbl, &mut a);
                acts.extend(a);
            });
            out.textures_delta.clear();
        };

        let t_pos = center_of("0:05.0");
        click(t_pos, 1.0, &mut acts, &mut tbl);
        assert!(
            acts.iter()
                .any(|a| matches!(a, UiAction::Seek(t) if (*t - 5.0).abs() < 0.01)),
            "点时间码没发出跳转"
        );

        acts.clear();
        let text_pos = center_of("第一句");
        click(text_pos, 2.0, &mut acts, &mut tbl);
        assert!(
            !acts.iter().any(|a| matches!(a, UiAction::Seek(_))),
            "点正文不该跳转"
        );
    }
}
