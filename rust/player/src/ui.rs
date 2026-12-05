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
//! │ 播放  00:06:18 / 02:17:48      音量 静音 全屏│ ← 控制栏 74px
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

use crate::find::{Punctuation, Scope};
use crate::table::{self, Edge, SegTable};
use crate::theme::{
    self, ACCENT, ACCENT_DEEP, BG, BORDER, DANGER, OK, PANEL, ROW_CUR, ROW_HIT, ROW_HIT_CUR,
    ROW_ZEBRA, SURFACE, TEXT, TEXT_DIM, TEXT_FAINT, WARN,
};
use crate::ui_types::{SubtitleEditMode, UiAction, UiState};

/// 底部控制栏高度（外框，点）
///
/// 构成：上下内边距 8+8 + 进度条 20 + 间距 6 + 按钮行 30 = 72，留 2px 余量。
/// 进度条挪到了按钮上面（常见播放器的排列），所以比上一版略高一点点；
/// 改这里的数字时，`draw()` 里的行高要跟着对，不然会挤或留空。
pub const CONTROLS_H: f32 = 74.0;
/// 方案 2 的进度条要加高到 14px 轨道，控制栏跟着长这一截。
pub const TIMELINE_EXTRA_H: f32 = 10.0;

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

/// 模型面板高度：识别 / 翻译两行 + 一行配置建议 + 内边距
///
/// 第三行是「这台机器能不能同时跑两个模型」，由后端按内存/显存算好；
/// 每行约 26 点、建议行 16 点，加上下内边距 8 正好 84，改行数时一起动。
pub const MODEL_BAR_H: f32 = 84.0;

/// 直播地址条高度（展开时才占）
pub const LIVE_BAR_H: f32 = 38.0;

/// 任务中心宽度：列表、错误摘要和新建参数需要足够空间。
const JOBS_W: f32 = 392.0;

/// 字幕表初始宽度（测试默认值；实际宽度保存在 SegTable 中）。
#[cfg(test)]
const SUBTITLE_SIDEBAR_W: f32 = 480.0;

/// 字幕表一行的固定高度（虚拟滚动按它算，别跟字体大小走）
const ROW_H: f32 = 24.0;

/// 时间列里单端把手的宽度（起点、终点各一个）
const HANDLE_W: f32 = 62.0;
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
    let (actions, video_rect, _) = draw_with_layout(ui, st, tbl, None);
    (actions, video_rect)
}

/// 正式播放器入口：额外绘制任务中心。测试可继续使用 `draw()`。
pub fn draw_with_jobs(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: Option<&mut SegTable>,
    jobs: &mut crate::jobs::Center,
) -> (Vec<UiAction>, egui::Rect) {
    let (actions, video_rect, _) = draw_with_layout(ui, st, tbl, Some(jobs));
    (actions, video_rect)
}

/// 内部布局入口：额外返回字幕表矩形，供无窗口回归测试检查。
fn draw_with_layout(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: Option<&mut SegTable>,
    mut jobs: Option<&mut crate::jobs::Center>,
) -> (Vec<UiAction>, egui::Rect, egui::Rect) {
    let mut actions = Vec::new();
    let mut subtitle_rect = egui::Rect::NOTHING;

    // ---- 顶栏 ----
    // 左边：强调色竖条 + 文件名 + 引擎/句数胶囊
    // 右边：切换项（字幕表/列表/样式）+ 主按钮（新建转录）+ 进度
    let top = egui::Panel::top("topbar")
        .exact_size(TOPBAR_H)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .inner_margin(egui::Margin::symmetric(12, 6)),
        )
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                // 左侧强调色小竖条：给标题一个锚点，比纯文字有质感
                let (mark, _) =
                    ui.allocate_exact_size(egui::vec2(3.0, 15.0), egui::Sense::hover());
                ui.painter().rect_filled(mark, CornerRadius::same(2), ACCENT);
                ui.add_space(4.0);

                // 文件名不能无限挤占编辑入口；超长时省略，完整标题仍在窗口标题栏。
                let name_budget = (ui.available_width() * 0.28).clamp(120.0, 360.0);
                ui.add_sized(
                    [name_budget, TOPBAR_H - 14.0],
                    egui::Label::new(
                        RichText::new(&st.media_name)
                            .size(15.0)
                            .strong()
                            .color(TEXT),
                    )
                    .truncate(),
                );
                if !st.engine_desc.is_empty() {
                    theme::chip(ui, st.engine_desc.clone(), TEXT_DIM, SURFACE);
                }
                if st.subtitle_cues > 0 {
                    theme::chip(
                        ui,
                        format!("{} 句", st.subtitle_cues),
                        ACCENT,
                        ACCENT.gamma_multiply(0.16),
                    );
                }

                // 字幕编辑：方案 1（右侧表）/ 方案 2（时间线）/ 关。
                //
                // 摆在这里（左半区、紧跟文件名胶囊）而且用常驻分段按钮，
                // 两个原因都踩过坑：
                // 1. 下拉菜单的弹出层要落在画面区，而画面是 mpv 自己的子窗口，
                //    永远盖在 egui 上面——弹出的选项会被整块吞掉，
                //    表现就是「点了没反应、切不过去」；
                // 2. 右半区是 `right_to_left` 布局，东西一多就往左挤，窄窗口下
                //    最先被挤到面板外、看不见的正是这一组。
                ui.add_space(4.0);
                if st.local_table {
                    theme::chip(ui, "本地字幕", OK, OK.gamma_multiply(0.12));
                }
                ui.label(RichText::new("字幕编辑").size(11.5).color(TEXT_FAINT));
                if st.has_table {
                    for value in [
                        SubtitleEditMode::Table,
                        SubtitleEditMode::Timeline,
                        SubtitleEditMode::Off,
                    ] {
                        let on = st.edit_mode == value;
                        // 未选中也带底色和描边：只靠文字颜色区分的话，这一组会
                        // 跟顶栏里那堆灰字糊成一片，等于找不到入口。
                        let text = RichText::new(value.short_label())
                            .size(12.0)
                            .color(if on { Color32::WHITE } else { TEXT_DIM });
                        let btn = egui::Button::new(text)
                            .fill(if on { ACCENT_DEEP } else { SURFACE })
                            .stroke(Stroke::new(1.0, if on { ACCENT } else { BORDER }))
                            .corner_radius(CornerRadius::same(6));
                        if ui.add(btn).on_hover_text(value.label()).clicked() && !on {
                            actions.push(UiAction::SetEditMode(value));
                        }
                    }
                } else if ui
                    .add(
                        egui::Button::new(
                            RichText::new("载入字幕…").size(12.0).color(TEXT_DIM),
                        )
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(6)),
                    )
                    .on_hover_text("选择 ASS / SRT / VTT 字幕，然后即可校对文字和时间")
                    .clicked()
                {
                    actions.push(UiAction::LoadLocalSubtitle);
                }
                if st.has_table {
                    if st.edit_mode == SubtitleEditMode::Timeline {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(if st.caption_editing {
                                "回车完成 · Esc 放弃"
                            } else {
                                "暂停后双击画面里的字幕即可改字"
                            })
                            .size(11.0)
                            .color(if st.caption_editing { ACCENT } else { TEXT_FAINT }),
                        );
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 新建转录：打开任务中心里的参数表单，不再直接使用隐藏默认值。
                    if ui
                        .add(theme::primary_button("新建转录…"))
                        .on_hover_text("选择媒体、语言和保存参数后创建转录任务")
                        .clicked()
                    {
                        actions.push(UiAction::NewJob);
                    }
                    let jobs_on = jobs.as_ref().map(|j| j.open).unwrap_or(false);
                    if theme::toggle_label(ui, jobs_on, "任务")
                        .on_hover_text("历史任务、进度、取消/继续和新建转录")
                        .clicked()
                    {
                        actions.push(UiAction::ToggleJobs);
                    }
                    ui.add_space(2.0);
                    // 转录/翻译中显示百分比 + 阶段；空闲时显示任务状态
                    if let Some(p) = st.workbench_progress {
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
                        ui.label(RichText::new(wb).size(11.0).color(ACCENT));
                    }
                    ui.add_space(6.0);

                    // 样式：调字号 / 描边 / 贴底。参数存在后端，网页和导出共用一份
                    if theme::toggle_label(ui, st.style_open, "样式")
                        .on_hover_text("字幕字号 / 描边 / 贴底（存在后端，导出同步）")
                        .clicked()
                    {
                        actions.push(UiAction::ToggleStyle);
                    }
                    if theme::toggle_label(ui, st.models_open, "模型")
                        .on_hover_text("识别 / 翻译各用哪份权重（改了下次转录、翻译生效）")
                        .clicked()
                    {
                        actions.push(UiAction::ToggleModels);
                    }
                    if theme::toggle_label(ui, st.show_playlist, "列表")
                        .on_hover_text("播放列表 (L)")
                        .clicked()
                    {
                        actions.push(UiAction::TogglePlaylist);
                    }
                });
            });
        });

    // 顶栏底边 1px：有转录进度时那条 2px 进度线自己就是分隔，省得叠两层
    if st.workbench_progress.is_none() {
        theme::bottom_line(ui, top.response.rect, BORDER);
    }

    // 转录进度线：顶栏放不下进度条控件，就在底边画 2px。
    // 用面板返回的矩形而不是自己算，省得跟内边距、DPI 缩放较劲。
    if let Some(p) = st.workbench_progress {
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

    // ---- 字幕样式面板 ----
    // 展开时才占高度；参数保存在后端（work/subtitle_style.json），
    // 改完 ASS 流的 ETag 会变，libass 下一轮热重载就是新字号。
    if st.style_open {
        let bar = egui::Panel::top("stylebar")
            .exact_size(36.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 4)),
            )
            .show(ui, |ui| style_bar(ui, st, &mut actions));
        theme::bottom_line(ui, bar.response.rect, BORDER);
    }

    // ---- 模型设置面板 ----
    // 展开时才占高度：识别、翻译各一行，点一下就把选择推给后端。
    // 清单是后端扫 models/ 目录得来的——往目录里丢一份 gguf、重开面板就能选到。
    if st.models_open {
        let bar = egui::Panel::top("modelbar")
            .exact_size(MODEL_BAR_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 4)),
            )
            .show(ui, |ui| model_bar(ui, st, &mut actions));
        theme::bottom_line(ui, bar.response.rect, BORDER);
    }

    // ---- 直播地址条 ----
    // 展开时才占高度，位置在画面之上——绝不能做成浮层：egui 的弹层只要压到
    // 画面区就会被 mpv 的子窗口整块吞掉（倍速下拉就是这么废的）。
    // 做成一条常驻的输入栏，展开时把画面往下挤，谁也不盖谁。
    if st.live_open {
        let bar = egui::Panel::top("livebar")
            .exact_size(LIVE_BAR_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| live_bar(ui, st, &mut actions));
        theme::bottom_line(ui, bar.response.rect, BORDER);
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
                .inner_margin(egui::Margin::symmetric(12, 8)),
        )
        .show(ui, |ui| {
            // 顶边 1px 分隔，把控制栏和上面的视频/字幕表分开
            theme::top_line(ui, ui.max_rect(), BORDER);
            // 进度条在上、按钮在下：和常见播放器一致，手指扫过时先碰到进度
            progress_bar(ui, st, &mut actions);
            ui.add_space(6.0);
            // 播放按钮 + 时间码 + 音量 + 全屏
            ui.horizontal_centered(|ui| {
                // 播放/暂停（用文字，中文系统字体里没有 ▶/⏸ 这些字形）
                let btn_label = if st.paused { "播放" } else { "暂停" };
                if ui
                    .add_sized([64.0, 30.0], theme::primary_button(btn_label))
                    .on_hover_text("播放/暂停 (空格)")
                    .clicked()
                {
                    actions.push(UiAction::TogglePlay);
                }

                // 时间码：当前时间亮、总时长暗，眼睛先抓“播到哪了”。
                // 直播没有总时长，写 0:00:00 只会让人以为卡住了。
                if st.live_title.is_some() {
                    ui.label(RichText::new("直播中").size(13.0).color(ACCENT));
                    if let Some(title) = &st.live_title {
                        if !title.is_empty() {
                            ui.label(RichText::new(title).size(11.0).color(TEXT_FAINT));
                        }
                    }
                    // 直播没有进度可拖，这里放个「停止直播」比让人去右键找更直接
                    if ui.add(theme::ghost_button("停止直播")).clicked() {
                        actions.push(UiAction::LiveStop);
                    }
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

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 全屏（用汉字，emoji 字形在中文系统字体里没有）
                    if ui
                        .add_sized(
                            [48.0, 28.0],
                            theme::ghost_button(if st.fullscreen { "还原" } else { "全屏" }),
                        )
                        .on_hover_text("全屏 (F)")
                        .clicked()
                    {
                        actions.push(UiAction::ToggleFullscreen);
                    }
                    // 静音
                    if ui
                        .add_sized(
                            [48.0, 28.0],
                            theme::ghost_button(if st.muted { "静音" } else { "有声" }),
                        )
                        .on_hover_text("静音 (M)")
                        .clicked()
                    {
                        actions.push(UiAction::ToggleMute);
                    }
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
                    if st.live_title.is_some() {
                        // 直播不提供倍速：改了速度和源的时间轴对不上，
                        // 只会越积越多缓冲，看着像卡死
                        ui.label(speed_text);
                    } else {
                        let mut selected_speed = st.speed;
                        let speed = egui::ComboBox::from_id_salt("playback_speed")
                            .selected_text(speed_text)
                            .width(62.0)
                            .show_ui(ui, |ui| {
                                for value in SPEED_STEPS {
                                    let label = format!("{}×", format_speed(value));
                                    ui.selectable_value(&mut selected_speed, value, label);
                                }
                            });
                        if selected_speed.to_bits() != st.speed.to_bits() {
                            actions.push(UiAction::SetSpeed(selected_speed));
                        }
                        speed.response.on_hover_text(
                            "播放速度：[ / ] 逐级调整，0 恢复 1×（仅在未输入文字时）",
                        );
                    }
                    ui.add_space(4.0);
                    // 音量条：宽度收一点，别和进度条抢视觉
                    ui.spacing_mut().slider_width = 90.0;
                    let mut vol = st.volume;
                    if ui
                        .add(egui::Slider::new(&mut vol, 0.0..=130.0).show_value(false))
                        .on_hover_text("音量")
                        .changed()
                    {
                        actions.push(UiAction::SetVolume(vol));
                    }
                });
            });
        });

    // ---- 字幕表（右侧边栏，在控制栏之上）----
    //
    // 和底部抽屉相比，校对时原文/译文与视频能并排看；固定宽度，
    // 避免最大化/还原时边栏被重新排版。顺序在中央面板之前，视频区才会让出右侧。
    if st.edit_mode == SubtitleEditMode::Table {
        if let Some(tbl) = tbl {
            subtitle_rect = subtitle_sidebar(ui, tbl, st.can_reveal_export, &mut actions);
        }
    }

    // ---- 任务中心（右侧，与字幕表并列时进一步压缩视频区）----
    if let Some(jobs) = jobs.as_mut() {
        if jobs.open {
            jobs_panel(ui, st, jobs, &mut actions);
        }
    }

    // ---- 播放列表（左侧抽屉）----
    if st.show_playlist {
        egui::Panel::left("playlist")
            .exact_size(280.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(8, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(RichText::new("播放列表").size(14.0).strong().color(TEXT));
                    theme::chip(ui, format!("{} 个", st.playlist.len()), TEXT_DIM, SURFACE);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_sized([58.0, 26.0], theme::primary_button("添加"))
                            .on_hover_text("选择一个或多个视频/音频加入队列，不打断当前播放")
                            .clicked()
                        {
                            actions.push(UiAction::AddPlaylist);
                        }
                    });
                });
                ui.separator();
                if st.playlist.is_empty() {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("列表还是空的\n点「添加」，或把音视频拖进窗口")
                            .size(11.0)
                            .color(TEXT_FAINT),
                    );
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (i, (name, is_cur)) in st.playlist.iter().enumerate() {
                        ui.horizontal_top(|ui| {
                            ui.vertical(|ui| {
                                let text = if *is_cur {
                                    RichText::new(name).size(12.0).color(ACCENT).strong()
                                } else {
                                    RichText::new(name).size(12.0).color(TEXT)
                                };
                                if ui
                                    .add_sized([154.0, 22.0], egui::Button::new(text))
                                    .clicked()
                                {
                                    actions.push(UiAction::PlayIndex(i));
                                }
                                // 副标题：字幕文件
                                if let Some(sub) =
                                    st.playlist_subs.get(i).and_then(|s| s.as_ref())
                                {
                                    let subname = std::path::Path::new(sub)
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy();
                                    ui.label(
                                        RichText::new(format!("  {subname}"))
                                            .color(TEXT_FAINT)
                                            .size(10.0),
                                    );
                                }
                            });
                            ui.add_space(2.0);
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    let up = ui.add_enabled(
                                        i > 0,
                                        theme::ghost_button("↑"),
                                    );
                                    if up.on_hover_text("上移").clicked() {
                                        actions.push(UiAction::MovePlaylist {
                                            index: i,
                                            direction: -1,
                                        });
                                    }
                                    let down = ui.add_enabled(
                                        i + 1 < st.playlist.len(),
                                        theme::ghost_button("↓"),
                                    );
                                    if down.on_hover_text("下移").clicked() {
                                        actions.push(UiAction::MovePlaylist {
                                            index: i,
                                            direction: 1,
                                        });
                                    }
                                    let tr = ui.add(theme::ghost_button("转录"));
                                    if tr
                                        .on_hover_text("直接用这个本机文件新建转录任务（不复制、不上传）")
                                        .clicked()
                                    {
                                        if let Some(path) = st.playlist_paths.get(i) {
                                            actions.push(UiAction::TranscribePath(path.clone()));
                                        }
                                    }
                                    let del = ui.add(theme::ghost_button("删"));
                                    if del
                                        .on_hover_text("从列表移除（不删除磁盘文件，也不停止播放）")
                                        .clicked()
                                    {
                                        actions.push(UiAction::RemovePlaylist(i));
                                    }
                                });
                            });
                        });
                        ui.add_space(2.0);
                    }
                });
                ui.separator();
                ui.label(
                    RichText::new("移除只清理列表，不会删除磁盘文件。")
                        .size(10.0)
                        .color(TEXT_FAINT),
                );
            });
    }

    // ---- 中央：视频区 ----
    // render API 模式：画面是一张纹理，直接铺在中央面板里；
    // 老路子：画面是 mpv 自己的子窗口，这里只画块底色。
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
            let rect = if !st.audio_only {
                st.video_aspect
                    .map(|aspect| fit_aspect(available, aspect.clamp(0.2, 5.0)))
                    .unwrap_or(available)
            } else {
                available
            };
            video_rect_points = rect;
            if !st.audio_only && rect != available {
                // 留黑边；不要用主背景色，避免看起来像两块未对齐的面板。
                ui.painter().rect_filled(available, 0.0, egui::Color32::BLACK);
            }

            if st.audio_only {
                // 纯音频：没有帧可铺，视频区改当字幕舞台（见 audio_stage）
                audio_stage(ui, available, st);
            } else if let Some(v) = &st.video {
                // 画面
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter()
                    .image(v.texture_id, rect, uv, egui::Color32::WHITE);
            }

            // 没在播的时候给个提示：一块居中的卡片，比一行干巴巴的文字好认
            if !st.audio_only && st.video.is_none() && st.duration <= 0.0 && !is_live {
                hint_card(
                    ui.painter(),
                    available,
                    "拖入视频开始播放",
                    "或点右上角「新建转录…」交给本机管线",
                );
            }
        });

    // ---- 右下角提示 ----
    if let Some(msg) = &st.toast {
        // 用 Area 固定贴在右下角（Popup 在 0.38 里构造太啰嗦，这里没必要）
        let screen = ui.ctx().content_rect();
        let size = egui::vec2(280.0, 42.0);
        let rect = egui::Rect::from_min_size(
            egui::pos2(screen.max.x - size.x - 16.0, screen.max.y - size.y - 16.0),
            size,
        );
        egui::Area::new(egui::Id::unique("toast"))
            .fixed_pos(rect.min)
            .order(egui::Order::Tooltip)
            .show(ui.ctx(), |ui| {
                theme::card()
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 6],
                        blur: 18,
                        spread: 0,
                        color: Color32::from_black_alpha(140),
                    })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (mark, _) = ui
                                .allocate_exact_size(egui::vec2(3.0, 16.0), egui::Sense::hover());
                            ui.painter().rect_filled(mark, CornerRadius::same(2), ACCENT);
                            ui.label(RichText::new(msg).size(12.0).color(TEXT));
                        });
                    });
            });
    }

    // 视频区的矩形（点坐标）交给 main 去换算成像素、挪 mpv 的子窗口
    //
    // 顺序保证中央面板拿到的矩形已经扣掉了顶栏/底栏/侧栏，
    // 所以这里不用再手动减控制栏高度。
    (actions, video_rect_points, subtitle_rect)
}

/// 在可用区域内按宽高比居中 fit，不裁剪、不拉伸。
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
    p.rect_filled(tag_rect, CornerRadius::same(9), theme::SURFACE);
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
    let w = (rect.width() - 48.0).clamp(200.0, 380.0);
    let card = egui::Rect::from_center_size(rect.center(), egui::vec2(w, 96.0));
    p.rect_filled(card, CornerRadius::same(10), theme::SURFACE);
    p.rect_stroke(
        card,
        CornerRadius::same(10),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    // 左侧强调色小竖条，和顶栏那个呼应
    p.rect_filled(
        egui::Rect::from_min_size(
            card.left_top() + egui::vec2(0.0, 20.0),
            egui::vec2(3.0, 56.0),
        ),
        CornerRadius::same(2),
        ACCENT,
    );
    p.text(
        card.center() - egui::vec2(0.0, 12.0),
        egui::Align2::CENTER_CENTER,
        title,
        FontId::proportional(16.0),
        TEXT,
    );
    p.text(
        card.center() + egui::vec2(0.0, 14.0),
        egui::Align2::CENTER_CENTER,
        sub,
        FontId::proportional(12.0),
        TEXT_DIM,
    );
}

/// 进度条上点一下，该选中哪一句。
///
/// 点在色块里就选那一块；点在两句之间的空隙里，选最近的一句。
/// 必须先找命中区间再退回最近边——只按「起点最近」会在长句中间点一下
/// 却选中下一句（长句跨了很远，起点早跑前头去了）。
fn pick_cue(spans: &[(f64, f64)], target: f64) -> Option<usize> {
    let hit = spans.iter().position(|(s, e)| target >= *s && target <= *e);
    hit.or_else(|| {
        spans
            .iter()
            .enumerate()
            .min_by(|a, b| {
                let da = (a.1 .0 - target).abs().min((a.1 .1 - target).abs());
                let db = (b.1 .0 - target).abs().min((b.1 .1 - target).abs());
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
    })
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
                30.0
            } else {
                20.0
            }),
            egui::Sense::hover(),
        );
        let rail = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 6.0));
        let painter = ui.painter();
        painter.rect_filled(rail, CornerRadius::same(3), theme::RAIL);
        painter.rect_filled(
            egui::Rect::from_min_size(rail.left_top(), egui::vec2(56.0, rail.height())),
            CornerRadius::same(3),
            ACCENT_DEEP,
        );
        return;
    }

    let timeline = st.edit_mode == SubtitleEditMode::Timeline;
    let row_h = if timeline { 30.0 } else { 20.0 };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::click_and_drag(),
    );
    let dur = if st.duration > 0.0 { st.duration } else { 1.0 };
    let frac = (st.position / dur).clamp(0.0, 1.0) as f32;
    let active = response.hovered() || response.dragged();

    let rail_h = if timeline {
        if active { 16.0 } else { 14.0 }
    } else if active {
        8.0
    } else {
        6.0
    };
    let rail = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), rail_h));
    let round = CornerRadius::same((rail_h / 2.0) as u8);
    let painter = ui.painter().clone();

    painter.rect_filled(rail, round, theme::RAIL);

    // 已播部分先铺：后面画的字幕块要压在它上面，否则整片蓝底把块吃掉了
    if frac > 0.0 {
        let played = egui::Rect::from_min_max(
            rail.left_top(),
            egui::pos2(rail.left() + rail.width() * frac, rail.bottom()),
        );
        painter.rect_filled(played, round, ACCENT_DEEP);
    }

    // 每句字幕一个区间色块：起点到终点。
    //
    // 用区间而不是「起点一根刻度」：校对时真正要看的是「这句多长、两句之间
    // 空了多久、哪里扎堆」，一根刻度只能告诉你「这里有句」，答不了这些。
    // 一部长片几百句，块会细到 1–2px：那就保证至少 1px，靠色差而不是留缝
    // 区分相邻块——留缝会把 1px 的块直接切没。
    //
    // 配色只分两档：已播/未播。没做「改过/没改过」是因为块太窄，
    // 再多一档颜色就真分不出来了。
    for (start, end) in &st.cue_spans {
        let x0 = rail.left() + rail.width() * (*start as f32 / dur as f32);
        let x1 = rail.left() + rail.width() * (*end as f32 / dur as f32);
        if x1 < rail.left() || x0 > rail.right() {
            continue;
        }
        let x0 = x0.max(rail.left());
        let x1 = x1.min(rail.right()).max(x0 + 1.0);
        let past = x0 < rail.left() + rail.width() * frac;
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x0, rail.top() + 1.0),
                egui::pos2(x1, rail.bottom() - 1.0),
            ),
            CornerRadius::same(1),
            if past { theme::TICK } else { theme::RAIL_LIGHT },
        );
    }

    // 方案 2：当前这句再描一圈，和「所有句」区分开。
    // 起点/终点采用媒体时间轴，和进度条、mpv 保持一致。
    if let Some((start, end)) = st.timeline_cue {
        let x0 = rail.left() + rail.width() * (start as f32 / dur as f32);
        let x1 = rail.left() + rail.width() * (end as f32 / dur as f32);
        if x1 > x0 {
            let cue = egui::Rect::from_min_max(
                egui::pos2(x0, rail.top() - 3.0),
                egui::pos2(x1.max(x0 + 3.0), rail.bottom() + 3.0),
            );
            painter.rect_filled(cue, CornerRadius::same(3), ACCENT.gamma_multiply(0.35));
            painter.rect_stroke(
                cue,
                CornerRadius::same(3),
                Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
        }
    }

    // 把手：静止时是小圆点，指上去变大并带一圈光晕
    let knob = egui::pos2(rail.left() + rail.width() * frac, rail.center().y);
    let knob_r = if active { 7.0 } else { 5.0 };
    if active {
        painter.circle_filled(knob, knob_r + 5.0, ACCENT.gamma_multiply(0.22));
    }
    painter.circle_filled(knob, knob_r, Color32::WHITE);

    let pointer = if response.dragged() || response.drag_stopped() {
        response.hover_pos().or_else(|| response.interact_pointer_pos())
    } else {
        response.interact_pointer_pos()
    };
    if let Some(pos) = pointer {
        let f = ((pos.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
        let target = f as f64 * dur;
        if response.dragged() {
            actions.push(UiAction::SeekPreview(target));
        } else if response.drag_stopped() {
            // 松手帧的 hover_pos 通常就是最终位置；必须补最后一次，
            // 否则节流可能让画面停在倒数第二个预览点。
            actions.push(UiAction::SeekFinal(target));
        } else if response.clicked() {
            if st.edit_mode == SubtitleEditMode::Timeline && !st.cue_spans.is_empty() {
                if let Some(i) = pick_cue(&st.cue_spans, target) {
                    actions.push(UiAction::EditCue(i));
                }
            } else {
                actions.push(UiAction::Seek(target));
            }
        }
    } else if response.drag_stopped() {
        // 极端情况下松手时没有指针坐标：至少按当前位置结束拖动状态。
        actions.push(UiAction::SeekFinal(st.position.clamp(0.0, dur)));
    }
}

/// 字幕样式面板：一行四个滑杆 + 恢复默认。
///
/// 只负责「拖」：拖动时把整份样式交给 main，落盘由 main 防抖处理
/// （每拖一格发一次请求会把后端刷爆）。
/// 直播地址条：一行输入框 + 两个按钮。
///
/// 刻意做成「占一行、把画面往下挤」而不是弹窗：egui 的弹层只要压到画面区，
/// 就会被 mpv 的原生子窗口吞掉，输入框会变成点不到的鬼影。
fn live_bar(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    ui.horizontal_centered(|ui| {
        ui.label(RichText::new("直播地址").size(11.5).color(TEXT_DIM));
        let mut text = st.live_input.clone();
        let edit = ui.add(
            egui::TextEdit::singleline(&mut text)
                .desired_width(360.0)
                .hint_text("https://live.douyin.com/房间号")
                .font(egui::FontId::monospace(12.0)),
        );
        if st.live_focus {
            edit.request_focus();
            actions.push(UiAction::LiveFocused);
        }
        if edit.changed() {
            actions.push(UiAction::LiveInput(text.clone()));
        }
        if edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            actions.push(UiAction::LiveSubmit(text.clone()));
        }

        if st.live_busy {
            let _ = ui.add_enabled(false, theme::ghost_button("解析中…"));
        } else if ui.add(theme::primary_button("开始观看")).clicked() {
            actions.push(UiAction::LiveSubmit(text.clone()));
        }
        if ui.add(theme::ghost_button("取消")).clicked() {
            actions.push(UiAction::LiveCancel);
        }

        if st.live_msg.is_empty() {
            ui.label(
                RichText::new("粘地址或房间号，回车开始")
                    .size(10.5)
                    .color(TEXT_FAINT),
            );
        } else {
            ui.label(RichText::new(&st.live_msg).size(11.0).color(WARN));
        }
    });
}

/// 模型面板：识别 / 翻译各一行，每行是该栏可选的权重。
///
/// 选中项用强调色实心；缺 `mmproj` 的识别权重看得见但点不了（禁用 + 悬停说明），
/// 免得选了以后才在转录时报错。右侧的「已加载」是侧车当前状态——切换会把它停掉，
/// 所以这个标记会从「已加载」退回「未加载」，下次转录/翻译才用新权重。
fn model_bar(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    let Some(cat) = st.models.as_ref() else {
        ui.label(RichText::new("正在读取模型清单…").size(11.0).color(TEXT_DIM));
        return;
    };
    for kind in [crate::models::Kind::Asr, crate::models::Kind::Mt] {
        ui.horizontal(|ui| {
            ui.label(RichText::new(kind.title()).size(11.0).color(TEXT_DIM));
            let cur = cat.current(kind);
            for c in cat.list(kind) {
                let on = c.key == cur;
                let text = RichText::new(c.short()).size(11.5).color(if on {
                    Color32::WHITE
                } else if c.usable {
                    TEXT_DIM
                } else {
                    TEXT_FAINT
                });
                let btn = egui::Button::new(text)
                    .fill(if on { ACCENT_DEEP } else { SURFACE })
                    .stroke(Stroke::new(1.0, if on { ACCENT } else { BORDER }))
                    .corner_radius(CornerRadius::same(6));
                let hint = if c.usable {
                    format!("{}\n{}", c.name, c.key)
                } else {
                    format!("{}\n不可用：{}", c.name, c.note)
                };
                let resp = ui.add_enabled(c.usable && !on, btn).on_hover_text(hint);
                if resp.clicked() {
                    actions.push(UiAction::PickModel {
                        kind,
                        key: c.key.clone(),
                    });
                }
            }
            let (text, color) = if cat.running(kind) {
                ("已加载", OK)
            } else {
                ("未加载", TEXT_FAINT)
            };
            ui.label(RichText::new(text).size(10.5).color(color));
        });
        ui.add_space(2.0);
    }

    // 机器能力建议：显存装得下两份才谈得上「同时跑」，这行由后端算、播放器只上色。
    // 文字里已经带具体 GB 数，鼠标停上去能看到完整理由（含卡在哪一步）。
    if let Some(p) = cat.plan.as_ref() {
        ui.add_space(2.0);
        let color = if p.tier.is_bad() {
            DANGER
        } else if p.tier.is_warning() {
            WARN
        } else if matches!(p.tier, crate::models::Tier::Parallel) {
            OK
        } else {
            TEXT_DIM
        };
        let resp = ui.label(RichText::new(p.label.as_str()).size(10.5).color(color));
        if !p.reason.is_empty() {
            resp.on_hover_text(p.reason.as_str());
        }
    }
}

fn style_bar(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    let mut s = st.sub_style.clone();
    let mut changed = false;
    ui.spacing_mut().slider_width = 88.0;
    ui.horizontal_centered(|ui| {
        ui.label(RichText::new("字幕样式").size(11.0).color(TEXT_DIM));
        changed |= ui
            .add(egui::Slider::new(&mut s.fs_main, 20.0..=72.0).text("主行").step_by(1.0))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut s.fs_sub, 16.0..=72.0).text("副行").step_by(1.0))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut s.outline_main, 0.0..=4.0).text("描边").step_by(0.1))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut s.margin_v, 0.0..=120.0).text("贴底").step_by(2.0))
            .changed();
        if ui
            .add(theme::ghost_button("恢复默认"))
            .on_hover_text("回到 36 / 30 / 1.8 / 30")
            .clicked()
        {
            s = crate::style::SubStyle::default();
            changed = true;
        }
        ui.label(
            RichText::new("1080p 基准 · 停手自动保存，导出同步")
                .color(TEXT_FAINT)
                .size(10.0),
        );
    });
    if changed {
        actions.push(UiAction::SetSubStyle(Box::new(s)));
    }
}

/// 右侧字幕边栏。返回面板矩形，便于无窗口测试验证最大化/还原时的宽度稳定性。
fn subtitle_sidebar(
    ui: &mut egui::Ui,
    tbl: &mut SegTable,
    can_reveal_export: bool,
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
        .show(ui, |ui| table_ui(ui, tbl, can_reveal_export, actions));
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

/// 原生任务中心：历史任务 + 新建转录 + 生命周期操作。
fn jobs_panel(
    ui: &mut egui::Ui,
    st: &UiState,
    jobs: &mut crate::jobs::Center,
    actions: &mut Vec<UiAction>,
) {
    egui::Panel::right("jobcenter")
        .exact_size(JOBS_W)
        .resizable(false)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .inner_margin(egui::Margin::symmetric(12, 9)),
        )
        .show(ui, |ui| {
            // 右侧面板是纵向文档流，不能继承全局可能被 justified 布局放大的高度；
            // 搜索框、按钮和输入行都按自身内容紧凑排列，剩余高度留给任务列表。
            ui.spacing_mut().interact_size.y = 24.0;
            ui.spacing_mut().item_spacing.y = 5.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new("任务中心").size(16.0).strong().color(TEXT));
                let running = jobs.jobs.iter().filter(|j| j.is_running()).count();
                if running > 0 {
                    theme::chip(ui, format!("{running} 个进行中"), ACCENT, ACCENT.gamma_multiply(0.14));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(theme::ghost_button("收起")).clicked() {
                        actions.push(UiAction::ToggleJobs);
                    }
                    if ui.add_enabled(!jobs.loading, theme::ghost_button("刷新")).clicked() {
                        actions.push(UiAction::RefreshJobs);
                    }
                });
            });

            if let Some(err) = jobs.error.clone() {
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(err).size(11.5).color(DANGER)).wrap());
            }
            if let Some(notice) = jobs.notice.clone() {
                ui.add(egui::Label::new(RichText::new(notice).size(11.5).color(OK)).wrap());
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let search_resp = ui.add(
                    egui::TextEdit::singleline(&mut jobs.search)
                        .hint_text("搜索文件名 / 任务 id / 错误")
                        .desired_width(220.0),
                );
                let _ = search_resp;
                if ui.add(theme::primary_button(if jobs.show_new { "返回列表" } else { "＋ 新建" })).clicked() {
                    jobs.show_new = !jobs.show_new;
                    if jobs.show_new {
                        actions.push(UiAction::RefreshJobs);
                    }
                }
            });
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                for filter in crate::jobs::Filter::ALL {
                    let on = jobs.filter == filter;
                    let btn = egui::Button::new(
                        RichText::new(filter.label()).size(11.5).color(if on { Color32::WHITE } else { TEXT_DIM }),
                    )
                    .fill(if on { ACCENT_DEEP } else { SURFACE })
                    .stroke(Stroke::new(1.0, if on { ACCENT } else { BORDER }))
                    .corner_radius(CornerRadius::same(5));
                    if ui.add(btn).clicked() {
                        jobs.filter = filter;
                    }
                }
            });
            if !jobs.show_new {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("翻译为").size(11.5).color(TEXT_DIM));
                    egui::ComboBox::from_id_salt("job_center_target_lang")
                        .selected_text(lang_label(&jobs.target_lang))
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for (code, label) in &jobs.status.languages {
                                ui.selectable_value(&mut jobs.target_lang, code.clone(), label);
                            }
                            if jobs.status.languages.is_empty() {
                                for (code, label) in [("zh", "简体中文"), ("zh-tw", "繁体中文"), ("en", "英语"), ("ja", "日语")] {
                                    ui.selectable_value(&mut jobs.target_lang, code.to_string(), label);
                                }
                            }
                        });
                });
            }
            ui.separator();

            if jobs.show_new {
                new_job_form(ui, jobs, actions);
                // 不能从顶层面板闭包提前 return：否则后面的中央视频面板不会注册。
                return;
            }
            draw_job_list(ui, st, jobs, actions);
        });
}

fn draw_job_list(ui: &mut egui::Ui, st: &UiState, jobs: &mut crate::jobs::Center, actions: &mut Vec<UiAction>) {
            let current_id = st.workbench_job.as_deref();
            let mut open_id = None;
            let mut job_action = None;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !jobs.loaded_once && jobs.loading {
                        ui.add_space(18.0);
                        ui.label(RichText::new("正在读取历史任务…").size(12.0).color(TEXT_FAINT));
                    } else if jobs.visible_jobs().count() == 0 {
                        ui.add_space(14.0);
                        let msg = if jobs.jobs.is_empty() {
                            "还没有转录任务。\n点右上角「新建」，选择本机音视频开始。"
                        } else {
                            "没有符合搜索和筛选条件的任务。"
                        };
                        ui.label(RichText::new(msg).size(12.0).color(TEXT_FAINT));
                    }
                    // 先收集 id，避免 visible_jobs 的借用与 UI 可变状态冲突。
                    let ids: Vec<String> = jobs.visible_jobs().map(|j| j.id.clone()).collect();
                    for id in ids {
                        let Some(job) = jobs.jobs.iter().find(|j| j.id == id) else { continue };
                        let current = current_id == Some(job.id.as_str());
                        egui::Frame::new()
                            .fill(if current { ROW_CUR } else { SURFACE })
                            .stroke(Stroke::new(1.0, if current { ACCENT } else { BORDER }))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(egui::Margin::symmetric(9, 7))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let name = if current {
                                        RichText::new(&job.source_name).size(13.0).strong().color(ACCENT)
                                    } else {
                                        RichText::new(&job.source_name).size(13.0).color(TEXT)
                                    };
                                    if ui.add(egui::Label::new(name).truncate()).clicked() {
                                        open_id = Some(job.id.clone());
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                        if current {
                                            theme::chip(ui, "当前", ACCENT, ACCENT.gamma_multiply(0.16));
                                        }
                                        theme::chip(
                                            ui,
                                            job.status_label(),
                                            if job.status == "error" || job.status == "failed" { DANGER } else { TEXT_DIM },
                                            BG,
                                        );
                                    });
                                });
                                ui.add_space(3.0);
                                let pct = job.progress_percent();
                                let stage = if job.stage.is_empty() { job.status_label().to_string() } else { job.stage.clone() };
                                ui.add(egui::Label::new(RichText::new(format!("{pct}% · {stage}")).size(11.0).color(TEXT_DIM)).wrap());
                                if job.is_running() || job.progress > 0.0 {
                                    let rail = ui.available_width();
                                    let (rect, _) = ui.allocate_exact_size(egui::vec2(rail, 5.0), egui::Sense::hover());
                                    let painter = ui.painter();
                                    painter.rect_filled(rect, CornerRadius::same(2), BG);
                                    let mut fill = rect;
                                    fill.set_width(rect.width() * job.progress.clamp(0.0, 1.0) as f32);
                                    painter.rect_filled(fill, CornerRadius::same(2), ACCENT);
                                }
                                if !job.error.is_empty() {
                                    ui.add_space(3.0);
                                    ui.add(egui::Label::new(RichText::new(&job.error).size(11.0).color(DANGER)).wrap());
                                }
                                if !job.saved_path.is_empty() {
                                    ui.add(egui::Label::new(RichText::new(format!("已保存：{}", job.saved_path)).size(10.5).color(OK)).wrap());
                                }
                                ui.add_space(5.0);
                                ui.horizontal(|ui| {
                                    if ui.add(theme::ghost_button(if current { "已打开" } else { "打开" })).clicked() && !current {
                                        open_id = Some(job.id.clone());
                                    }
                                    if job.is_running() {
                                        let busy = jobs.action_job.as_deref() == Some(job.id.as_str());
                                        if ui.add_enabled(!busy, theme::ghost_button("取消任务")).clicked() {
                                            job_action = Some((job.id.clone(), "cancel".to_string()));
                                        }
                                    }
                                    if job.can_resume() {
                                        let busy = jobs.action_job.as_deref() == Some(job.id.as_str());
                                        if ui.add_enabled(!busy, theme::primary_button("继续转录")).clicked() {
                                            job_action = Some((job.id.clone(), "resume".to_string()));
                                        }
                                    }
                                    if job.can_translate() {
                                        let label = if job.status == "done" { "重新翻译" } else { "翻译" };
                                        if ui.add(theme::ghost_button(label)).clicked() {
                                            job_action = Some((job.id.clone(), "translate".to_string()));
                                        }
                                    }
                                    let created = job.created_label();
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · {} 句 · {} · {}",
                                            job.id, job.segments, crate::hms(job.duration), created
                                        ))
                                        .size(10.0)
                                        .color(TEXT_FAINT),
                                    );
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
            if let Some(id) = open_id {
                actions.push(UiAction::OpenJob(id));
            }
            if let Some((job_id, action)) = job_action {
                actions.push(UiAction::JobAction { job_id, action });
            }

    if st.workbench_job.is_some() {
        ui.separator();
        if ui.add(theme::ghost_button("关闭当前任务，返回本地播放")).clicked() {
            actions.push(UiAction::CloseJob);
        }
    }
}

fn new_job_form(ui: &mut egui::Ui, jobs: &mut crate::jobs::Center, actions: &mut Vec<UiAction>) {
    let form = &mut jobs.form;
    ui.label(RichText::new("新建转录").size(14.0).strong().color(TEXT));
    ui.add(
        egui::Label::new(
            RichText::new("选择本机音视频；不会复制或上传到外部服务器。")
                .size(11.0)
                .color(TEXT_FAINT),
        )
        .wrap(),
    );
    ui.add_space(6.0);
    if ui.add(theme::primary_button("选择音视频文件…")).clicked() {
        actions.push(UiAction::PickJobFiles);
    }
    ui.add_space(5.0);
    let mut remove = None;
    if form.paths.is_empty() {
        ui.label(RichText::new("尚未选择文件").size(11.5).color(TEXT_FAINT));
    } else {
        egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
            for (i, path) in form.paths.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(path).size(10.5).color(TEXT_DIM)).truncate());
                    if ui.add(theme::ghost_button("移除")).clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
    }
    if let Some(i) = remove {
        actions.push(UiAction::RemoveJobPath(i));
    }

    ui.add_space(8.0);
    egui::Grid::new("new_job_form_grid").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
        ui.label("源语言");
        let selected = form.language.clone();
        let label = jobs.status.asr_languages.iter()
            .find(|(code, _)| code == &selected)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| if selected == "auto" { "自动检测".into() } else { selected.clone() });
        egui::ComboBox::from_id_salt("new_job_language").selected_text(label).width(210.0).show_ui(ui, |ui| {
            let mut choices = jobs.status.asr_languages.clone();
            if choices.is_empty() {
                choices = vec![("auto".into(), "自动检测".into()), ("zh".into(), "中文".into()), ("en".into(), "英语".into()), ("ja".into(), "日语".into())];
            }
            for (code, label) in choices {
                ui.selectable_value(&mut form.language, code, label);
            }
        });
        ui.end_row();

        ui.label("识别引擎");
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

        ui.label("保存内容");
        egui::ComboBox::from_id_salt("new_job_save_kind")
            .selected_text(table::kind_label(&form.save_kind))
            .width(210.0)
            .show_ui(ui, |ui| {
                for (code, label) in table::SAVE_KINDS {
                    ui.selectable_value(&mut form.save_kind, code.to_string(), *label);
                }
            });
        ui.end_row();

        ui.label("保存格式");
        egui::ComboBox::from_id_salt("new_job_save_fmt").selected_text(table::fmt_label(&form.save_fmt)).width(210.0).show_ui(ui, |ui| {
            for (code, label) in table::SAVE_FMTS {
                ui.selectable_value(&mut form.save_fmt, code.to_string(), *label);
            }
        });
        ui.end_row();

        ui.label("自动保存");
        ui.checkbox(&mut form.auto_save, RichText::new("转录完成后保存到视频同目录").size(11.5));
        ui.end_row();

        ui.label("拖入文件");
        ui.checkbox(&mut form.drag_creates_job, RichText::new("拖入时创建转录任务（默认直接播放）").size(11.5));
        ui.end_row();
    });

    ui.add_space(10.0);
    let can_submit = !form.paths.is_empty() && !jobs.creating;
    if ui.add_enabled(can_submit, theme::primary_button(if jobs.creating { "正在创建…" } else { "开始转录" })).clicked() {
        actions.push(UiAction::SubmitNewJobs);
    }
    if jobs.creating {
        ui.label(RichText::new("正在依次创建任务，请勿重复提交。").size(11.0).color(ACCENT));
    }
    if !jobs.status.asr_ready {
        ui.add(egui::Label::new(RichText::new("提示：后端显示识别模型尚未就绪；任务仍可创建，实际开始时可能需要加载模型。").size(10.5).color(TEXT_FAINT)).wrap());
    }
}

/// 字幕表：表头状态 + 工具栏 + 虚拟滚动的表格。
///
/// 只画可见的那些行（`show_rows`）——一部片子几百到上千句，
/// 全量建控件会让每一帧都在给看不见的行排版。
fn table_ui(ui: &mut egui::Ui, tbl: &mut SegTable, can_reveal_export: bool, actions: &mut Vec<UiAction>) {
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
    // ---- 表头：句数、保存状态 ----
    // 右边栏比底部抽屉窄，状态和操作分成两行，错误信息允许换行。
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("字幕表").size(14.0).strong().color(TEXT));
        if tbl.local {
            theme::chip(ui, "本地文件", OK, OK.gamma_multiply(0.12));
        }
        theme::chip(
            ui,
            format!("{} 句", tbl.rows.len()),
            TEXT_DIM,
            SURFACE,
        );

        // 保存状态：能一眼看出改动有没有落盘
        let (text, color) = if tbl.saving {
            ("保存中…".to_string(), ACCENT)
        } else if let Some(e) = &tbl.error {
            (format!("未保存：{e}"), WARN)
        } else if tbl.dirty {
            ("未保存".to_string(), WARN)
        } else if tbl.saved_at.is_some() {
            ("已保存".to_string(), OK)
        } else {
            (String::new(), TEXT_DIM)
        };
        if !text.is_empty() {
            ui.label(RichText::new(text).size(11.0).color(color));
        }
        if !tbl.editable() {
            ui.label(RichText::new("转录进行中 · 暂时只读").size(11.0).color(WARN));
        } else if tbl.dirty && !tbl.saving && ui.small_button("重试保存").clicked() {
            actions.push(UiAction::RetrySave);
        }
    });

    // ---- 工具栏：窄边栏自动换行，不能把翻译按钮挤出屏幕 ----
    // 存盘选项的初值：下拉改过就要告诉 main 记下来（下次启动还用这个）
    let choice_before = (tbl.save_fmt.clone(), tbl.save_kind.clone());
    let mut strip: Option<(Scope, Punctuation)> = None;
    ui.horizontal_wrapped(|ui| {
        if ui
            .add(theme::ghost_button("收起"))
            .on_hover_text("收起字幕表 (T)")
            .clicked()
        {
            actions.push(UiAction::SetEditMode(SubtitleEditMode::Off));
        }
        // 查找：已展开时再点就收起来
        if ui
            .add(theme::ghost_button("查找"))
            .on_hover_text("查找与批量替换 (Ctrl+F)")
            .clicked()
        {
            tbl.find.open = !tbl.find.open;
            if tbl.find.open {
                ui.ctx().memory_mut(|m| m.request_focus(qid));
            }
        }
        // 去除标点：按原文/译文/两者分档，英文小数点始终保留。
        ui.scope(|ui| {
            if !tbl.editable() {
                ui.disable();
            }
            egui::ComboBox::from_id_salt("strip_punct")
                .selected_text(RichText::new("去除标点").size(12.0))
                .width(92.0)
                .show_ui(ui, |ui| {
                    for scope in Scope::ALL {
                        ui.label(RichText::new(scope.label()).strong().color(TEXT_DIM));
                        for mode in [
                            Punctuation::Period,
                            Punctuation::SentenceEnd,
                            Punctuation::Common,
                        ] {
                            if ui.selectable_label(false, mode.label()).clicked() {
                                strip = Some((scope, mode));
                            }
                        }
                        ui.separator();
                    }
                })
                .response
        })
        .inner
        .on_hover_text("批量删除标点；不会删除英文小数点，避免误伤 3.14 等内容");
        // “存到同目录”和格式/内容下拉属于工作台导出。本地表的编辑会直接
        // 自动保存回原字幕，不能让用户误以为这里还会按另一种格式导出。
        if !tbl.local {
            // 存到视频同目录：内容（双语/译文/原文）+ 格式（ASS/SRT/VTT/…）。
            if ui
                .add(theme::ghost_button("存到同目录"))
                .on_hover_text(format!(
                    "按「{}」写成 {} 到源文件旁（带 .bak 备份）",
                    table::kind_label(&tbl.save_kind),
                    table::fmt_label(&tbl.save_fmt)
                ))
                .clicked()
            {
                actions.push(UiAction::SaveToMedia);
            }
            if ui.add(theme::ghost_button("另存为…")).clicked() {
                actions.push(UiAction::ExportAs);
            }
            if ui
                .add_enabled(can_reveal_export, theme::ghost_button("打开所在位置"))
                .on_hover_text("在资源管理器中选中最近一次成功导出的字幕")
                .clicked()
            {
                actions.push(UiAction::RevealLastExport);
            }
            let offset = tbl.sub_offset;
            if ui
                .add(egui::DragValue::new(&mut tbl.sub_offset).speed(0.05).range(-10.0..=10.0).suffix("s"))
                .on_hover_text("整体字幕偏移（秒）；正数延后，负数提前。重置为 0 恢复原始时间")
                .changed()
            {
                actions.push(UiAction::SetSubtitleOffset(tbl.sub_offset));
            }
            if ui.add_enabled(offset.abs() > 0.0001, theme::ghost_button("重置偏移")).clicked() {
                tbl.sub_offset = 0.0;
                actions.push(UiAction::SetSubtitleOffset(0.0));
            }
            egui::ComboBox::from_id_salt("tbl_save_fmt")
                .selected_text(RichText::new(table::fmt_label(&tbl.save_fmt)).size(12.0))
                .width(84.0)
                .show_ui(ui, |ui| {
                    for (code, label) in table::SAVE_FMTS {
                        ui.selectable_value(&mut tbl.save_fmt, code.to_string(), *label);
                    }
                });
            egui::ComboBox::from_id_salt("tbl_save_kind")
                .selected_text(RichText::new(table::kind_label(&tbl.save_kind)).size(12.0))
                .width(56.0)
                .show_ui(ui, |ui| {
                    for (code, label) in table::SAVE_KINDS {
                        ui.selectable_value(&mut tbl.save_kind, code.to_string(), *label);
                    }
                });
            // 有未落盘改动时不允许整表重拉，避免丢掉刚编辑的内容。
            let can_reload = !tbl.dirty && !tbl.saving;
            if ui
                .add_enabled(can_reload, theme::ghost_button("重载"))
                .on_hover_text(if can_reload {
                    "从后端重新拉一遍字幕（丢掉界面上的改动）"
                } else {
                    "先等改动存好再重载"
                })
                .clicked()
            {
                actions.push(UiAction::ReloadTable);
            }
            // 翻译必须绑定工作台任务；本地文件不调用任务接口。
            let can_translate = tbl.editable() && !tbl.rows.is_empty();
            if ui
                .add_enabled(
                    can_translate,
                    theme::primary_button(format!("翻译成{}", lang_label(&tbl.target_lang))),
                )
                .on_hover_text("提交翻译（会用上表里改过的原文）")
                .clicked()
            {
                actions.push(UiAction::TranslateJob(tbl.target_lang.clone()));
            }
            egui::ComboBox::from_id_salt("tbl_lang")
                .selected_text(RichText::new(lang_label(&tbl.target_lang)).size(12.0))
                .width(64.0)
                .show_ui(ui, |ui| {
                    for (code, label) in [("zh", "中文"), ("ja", "日文"), ("en", "英文")] {
                        ui.selectable_value(&mut tbl.target_lang, code.to_string(), label);
                    }
                });
        }
        if tbl.local {
            ui.label(
                RichText::new("修改后自动保存到原字幕文件（首次保存留 .bak）")
                    .size(11.0)
                    .color(TEXT_FAINT),
            );
        }
        ui.checkbox(&mut tbl.follow, RichText::new("跟随播放").size(12.0))
            .on_hover_text("播放到哪一句就把表格滚到那儿（正在输入时自动让路）");
    });

    if let Some((scope, mode)) = strip {
        let n = tbl.strip_punctuation(scope, mode);
        actions.push(UiAction::Toast(if n > 0 {
            format!("已去除 {n} 个标点（未保存）")
        } else {
            "没有找到可去除的标点".to_string()
        }));
    }

    // 下拉改过：让 main 落到偏好文件里（不落的话下次启动又变回 ASS）
    if (tbl.save_fmt.clone(), tbl.save_kind.clone()) != choice_before {
        actions.push(UiAction::ExportChoice {
            fmt: tbl.save_fmt.clone(),
            kind: tbl.save_kind.clone(),
        });
    }

    ui.add_space(2.0);

    if tbl.find.open {
        // 查找栏放进一块浅色卡片：两行输入 + 一堆按钮，不框起来会跟表格糊在一起
        theme::card().show(ui, |ui| find_bar(ui, tbl, actions));
        ui.add_space(2.0);
    }

    // ---- 列宽：表头和行必须用同一套数字，否则窄一点就错位 ----
    let avail = ui.available_width();
    let idx_w = 40.0;
    // 时间列：起点、终点各一个可拖把手，中间一个箭头，两侧照旧是 ±0.1 按钮。
    // 18 + 2 + 62 + 2 + 8 + 2 + 62 + 2 + 18 = 176
    let time_w = 176.0;
    let gap = 8.0;
    let rest = (avail - idx_w - time_w - gap * 3.0).max(160.0);
    let src_w = (rest * 0.5).floor();
    let dst_w = rest - src_w;

    // 表头做成一条浅色带：列名和数据行有明确分界，不用再加分隔线
    egui::Frame::new()
        .fill(SURFACE)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(egui::Margin::symmetric(0, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (w, name) in [(idx_w, "#"), (time_w, "时间"), (src_w, "原文"), (dst_w, "译文")] {
                    ui.add_sized(
                        [w, 14.0],
                        egui::Label::new(RichText::new(name).size(11.0).color(TEXT_DIM)),
                    );
                }
            });
        });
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
    let step_y = ROW_H + ui.spacing().item_spacing.y;
    let view_h = ui.available_height();
    let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
    // 找下一处优先于跟随播放：用户刚按的键，得先满足它
    let jump = tbl
        .find
        .scroll_to
        .take()
        .or_else(|| tbl.scroll_to.take());
    if let Some(row) = jump {
        if let Some(p) = row_pos(row) {
            let y = (p as f32 * step_y - view_h * 0.35).max(0.0);
            scroll = scroll.vertical_scroll_offset(y);
        }
    }

    let cur = tbl.current;
    let editable = tbl.editable();
    let sub_offset = tbl.sub_offset;
    let job = tbl.job_id.clone();
    let mut edited = false;
    let mut seek: Option<f64> = None;
    let mut focus_row: Option<usize> = None;
    let mut picked: Option<usize> = None;
    let mut nudges: Vec<(usize, f64)> = Vec::new();
    // 拖动攒一帧再提交：改值是 &mut rows 之外的事（table 的夹紧逻辑）
    let mut drags: Vec<(usize, Edge, f64)> = Vec::new();
    // Shift 走精细档：一句通常几秒，粗档 20ms/点，够用又不抖
    let fine = ui.input(|i| i.modifiers.shift);
    let filtering = visible.is_some();
    let rows = &mut tbl.rows;

    scroll.show_rows(ui, ROW_H, shown, |ui, range| {
        for k in range {
            let i = match &visible {
                Some(v) => v[k],
                None => k,
            };
            let r = &mut rows[i];
            let is_cur = cur == Some(i);
            let is_cur_hit = cur_hit == Some(i);
            let is_hit = !filtering && hit_rows.binary_search(&i).is_ok();
            egui::Frame::new()
                .fill(if is_cur_hit {
                    ROW_HIT_CUR
                } else if is_cur {
                    ROW_CUR
                } else if is_hit {
                    ROW_HIT
                } else if i % 2 == 1 {
                    // 斑马纹：行高小，纯靠间距容易看串行
                    ROW_ZEBRA
                } else {
                    Color32::TRANSPARENT
                })
                .inner_margin(egui::Margin::ZERO)
                .show(ui, |ui| {
                    let row_rect = ui.max_rect();
                    if is_cur || is_cur_hit {
                        // 左边一条强调色：当前播放行 2px，当前命中那处 3px
                        let w = if is_cur_hit { 3.0 } else { 2.0 };
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                row_rect.left_top(),
                                egui::vec2(w, row_rect.height()),
                            ),
                            0.0,
                            ACCENT,
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [idx_w, ROW_H],
                            egui::Label::new(
                                RichText::new(format!("{}", i + 1))
                                    .small()
                                    .monospace()
                                    .color(if is_cur { ACCENT } else { TEXT_DIM }),
                            ),
                        );
                        let _ = ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if editable {
                                if nudge_btn(ui, "−")
                                    .on_hover_text("整句提前 0.1 秒")
                                    .clicked()
                                {
                                    nudges.push((i, -0.1));
                                }
                            }
                            let drag_tip = if editable {
                                "拖动改这一端的时间（按住 Shift 更精细）；点一下从这儿播"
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
                                if nudge_btn(ui, "+")
                                    .on_hover_text("整句推后 0.1 秒")
                                    .clicked()
                                {
                                    nudges.push((i, 0.1));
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
                                seek = Some(r.start + sub_offset);
                                picked = Some(i);
                            }
                            if t1.clicked() {
                                // 跳到结尾前一点：直接跳到 end 会正好看到字幕消失
                                seek = Some((r.end - 0.3).max(r.start) + sub_offset);
                                picked = Some(i);
                            }
                        });

                        if editable {
                            // id 里带行号：虚拟滚动会复用控件位置，
                            // 用自动 id 的话滚动时焦点会跳到别的行上
                            let src = ui.add_sized(
                                [src_w, ROW_H],
                                egui::TextEdit::singleline(&mut r.text)
                                    .id(ui.make_persistent_id(("seg-src", &job, i)))
                                    .frame(egui::Frame::NONE)
                                    .margin(egui::Margin::symmetric(4, 2))
                                    .desired_width(src_w),
                            );
                            if src.changed() {
                                edited = true;
                            }
                            if src.has_focus() {
                                focus_row = Some(i);
                            }
                            let dst = ui.add_sized(
                                [dst_w, ROW_H],
                                egui::TextEdit::singleline(&mut r.translation)
                                    .id(ui.make_persistent_id(("seg-dst", &job, i)))
                                    .frame(egui::Frame::NONE)
                                    .margin(egui::Margin::symmetric(4, 2))
                                    .hint_text("待翻译")
                                    .desired_width(dst_w),
                            );
                            if dst.changed() {
                                edited = true;
                            }
                            if dst.has_focus() {
                                focus_row = Some(i);
                            }
                        } else {
                            // 只读态：用 Label，别让人以为能改
                            ui.add_sized(
                                [src_w, ROW_H],
                                egui::Label::new(RichText::new(&r.text).color(TEXT))
                                    .truncate(),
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
                                .truncate(),
                            );
                        }
                    });
                });
        }
    });

    tbl.focus_row = focus_row;
    // 选中行：点了时间 / 正在输入的行，都能当 Alt+←/→ 的目标
    if let Some(i) = picked.or(focus_row) {
        tbl.sel = Some(i);
    }
    // 拖动先落地：表格的夹紧规则（不越过邻居、留最短时长）都在 table 里
    if !drags.is_empty() {
        if let Some(i) = drags.first().map(|d| d.0) {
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
                .hint_text("查找（输入即定位）")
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
            RichText::new("区分大小写").size(12.0),
        );
        ui.checkbox(
            &mut tbl.find.only_matching,
            RichText::new("只看匹配").size(12.0),
        )
        .on_hover_text("表格只剩命中行；正在编辑的那行不会消失");

        // 条件刚改过就先重扫一遍，计数才是这一帧的
        tbl.ensure_find();
        let has_hits = !tbl.find.hits.is_empty();
        if ui
            .add_enabled(has_hits, theme::ghost_button("↑"))
            .on_hover_text("上一处（Shift+Enter）")
            .clicked()
        {
            step = -1;
        }
        if ui
            .add_enabled(has_hits, theme::ghost_button("↓"))
            .on_hover_text("下一处（Enter）")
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
                .hint_text("替换为（留空即删除）")
                .desired_width(180.0),
        );
        let can = editable && !tbl.find.hits.is_empty();
        if ui
            .add_enabled(can, theme::primary_button("替换本条"))
            .on_hover_text("只换当前这一处（就是带蓝边的那行）")
            .clicked()
        {
            do_one = true;
        }
        if ui
            .add_enabled(can, theme::ghost_button("全部替换"))
            .on_hover_text("按当前范围替换所有命中")
            .clicked()
        {
            do_all = true;
        }
        if !editable {
            ui.label(
                RichText::new("任务执行中，只能看不能改")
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

/// 表格行里的「−」「+」小按钮：整句平移 0.1 秒
fn nudge_btn(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add_sized(
        [18.0, ROW_H - 4.0],
        egui::Button::new(RichText::new(label).size(12.0)).frame(false),
    )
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
    p.rect_filled(rect, CornerRadius::same(3), bg);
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

/// 目标语言的中文名（只列常用的三种，其余按代码显示）
fn lang_label(code: &str) -> &str {
    match code {
        "zh" => "中文",
        "ja" => "日文",
        "en" => "英文",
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
            engine_desc: "测试".into(),
            subtitle_cues: 0,
            position: 0.0,
            duration: 0.0,
            volume: 100.0,
            muted: false,
            speed: 1.0,
            paused: true,
            fullscreen: false,
            show_playlist: false,
            playlist: Vec::new(),
            playlist_subs: Vec::new(),
            playlist_paths: Vec::new(),
            can_reveal_export: false,
            cue_spans: Vec::new(),
            toast: None,
            workbench_status: None,
            workbench_job: None,
            workbench_progress: None,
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
            models_open: false,
            models: None,
            style_open: false,
            video: None,
            audio_only: false,
            video_aspect: None,
            caption: None,
            live_title: None,
            live_open: false,
            live_input: String::new(),
            live_busy: false,
            live_msg: String::new(),
            live_focus: false,
        }
    }

    fn table(rows: Vec<SegRow>) -> SegTable {
        SegTable {
            job_id: "j".into(),
            local: false,
            local_path: None,
            local_modified: None,
            local_source_lines: Vec::new(),
            local_original: String::new(),
            width: SUBTITLE_SIDEBAR_W,
            total: rows.len(),
            translated: rows.iter().filter(|r| !r.translation.trim().is_empty()).count(),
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
            target_lang: "zh".into(),
            save_fmt: table::SAVE_FMT_DEFAULT.into(),
            save_kind: table::SAVE_KIND_DEFAULT.into(),
            find: Default::default(),
            focus_row: None,
            io: Default::default(),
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

    /// 进度条点选：落在块里选块，落在空隙选最近的一句。
    #[test]
    fn click_picks_the_cue_under_the_pointer() {
        let spans = [(10.0, 20.0), (22.0, 40.0), (41.0, 42.0)];
        // 块内：哪怕离起点很远也还是这一句（长句中间点一下不该跳到下一句）
        assert_eq!(pick_cue(&spans, 19.5), Some(0));
        assert_eq!(pick_cue(&spans, 35.0), Some(1));
        // 空隙：21 落在第一二句之间，离 20 更近
        assert_eq!(pick_cue(&spans, 21.0), Some(0));
        assert_eq!(pick_cue(&spans, 21.6), Some(1));
        // 边界：区间两端都算命中
        assert_eq!(pick_cue(&spans, 20.0), Some(0));
        assert_eq!(pick_cue(&spans, 22.0), Some(1));
        // 首尾之外
        assert_eq!(pick_cue(&spans, 0.0), Some(0));
        assert_eq!(pick_cue(&spans, 99.0), Some(2));
        assert_eq!(pick_cue(&[], 1.0), None);
    }

    /// 顶栏的字幕编辑开关：三种模式都得画出来、都在面板里、都在右侧按钮左边。
    ///
    /// 这条盯的是两个真实翻车点：下拉菜单的弹层被 mpv 子窗口吞掉（切不过去），
    /// 以及开关被挤到面板外（找不到入口）。
    #[test]
    fn subtitle_edit_switch_sits_visible_in_the_topbar() {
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
                out.textures_delta.clear();
            }

            let find = |needle: &str| {
                texts
                    .iter()
                    .find(|(t, _)| t == needle)
                    .map(|(_, r)| *r)
                    .unwrap_or_else(|| panic!("{width} 宽下没画出「{needle}」"))
            };
            let new_job = find("新建转录…");
            for label in ["方案1", "方案2", "关"] {
                let r = find(label);
                assert!(
                    r.min.x >= 0.0 && r.max.x <= width,
                    "{width} 宽下「{label}」跑到面板外了：{r:?}"
                );
                assert!(
                    r.min.y >= 0.0 && r.max.y <= TOPBAR_H,
                    "{width} 宽下「{label}」不在顶栏里：{r:?}"
                );
                // 开关在左半区，绝不能被右侧那堆按钮压住
                assert!(
                    r.max.x < new_job.min.x,
                    "{width} 宽下「{label}」压到「新建转录」上了：{r:?} vs {new_job:?}"
                );
            }
            // 顺序得是 方案1 → 方案2 → 关，别又是反的
            assert!(find("方案1").min.x < find("方案2").min.x);
            assert!(find("方案2").min.x < find("关").min.x);
        }
    }

    #[test]
    fn local_video_without_table_still_offers_subtitle_loading() {
        for width in [1440.0f32, 1280.0, 1024.0, 900.0] {
            let ctx = egui::Context::default();
            let mut st = state(false);
            st.live_title = None;
            st.media_name = "一个名字非常非常长的本地竖屏视频文件_最终版.mp4".into();
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(width, 800.0),
            ));
            let mut texts = Vec::new();
            let mut actions = Vec::new();
            for i in 0..4 {
                input.time = Some(i as f64 * 0.1);
                actions.clear();
                let mut out = ctx.run_ui(input.clone(), |ui| {
                    let (a, _) = draw(ui, &st, None);
                    actions.extend(a);
                });
                texts = texts_of(&out);
                out.textures_delta.clear();
            }
            let rect = texts
                .iter()
                .find(|(t, _)| t == "载入字幕…")
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("{width} 宽下字幕入口消失"));
            assert!(rect.min.x >= 0.0 && rect.max.x <= width, "{rect:?}");
            assert!(rect.min.y >= 0.0 && rect.max.y <= TOPBAR_H, "{rect:?}");
            assert!(texts.iter().any(|(t, _)| t == "字幕编辑"));
            // 最后一帧没有点击，不应误发动作。
            assert!(!actions.iter().any(|a| matches!(a, UiAction::LoadLocalSubtitle)));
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
                rect = subtitle_sidebar(ui, tbl, false, &mut actions);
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
                (_, _, rect) = draw_with_layout(ui, &state(true), Some(tbl), None);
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

    fn job(id: &str, name: &str, status: &str, progress: f64) -> crate::jobs::JobSummary {
        crate::jobs::JobSummary {
            id: id.into(),
            source_name: name.into(),
            source_path: format!(r"D:\media\{name}"),
            status: status.into(),
            stage: "识别中 10/100".into(),
            progress,
            resumable: status == "cancelled",
            error: if status == "error" { "模型加载失败".into() } else { String::new() },
            ..Default::default()
        }
    }

    #[test]
    fn job_center_renders_history_errors_actions_and_new_form() {
        let ctx = egui::Context::default();
        let mut jobs = crate::jobs::Center::new();
        jobs.open = true;
        jobs.loaded_once = true;
        jobs.jobs = vec![
            job("run", "正在处理的长文件名.mp4", "running", 0.42),
            job("cancel", "已取消.mp4", "cancelled", 0.3),
            job("bad", "失败任务.mp4", "error", 0.0),
            job("done", "完成.mp4", "done", 1.0),
        ];
        let mut st = state(true);
        st.workbench_job = Some("run".into());
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1440.0, 900.0)));
        let mut actions = Vec::new();
        let mut video = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(input, |ui| {
            let (a, r) = draw_with_jobs(ui, &st, None, &mut jobs);
            actions = a;
            video = r;
        });
        out.textures_delta.clear();
        let texts = texts_from_shapes(&out.shapes);
        let all = texts.join("\n");
        for expected in ["任务中心", "正在处理的长文件名.mp4", "42%", "取消任务", "继续转录", "模型加载失败", "重新翻译", "当前", "已完成"] {
            assert!(all.contains(expected), "任务中心缺少 {expected}\n{all}");
        }
        assert!(video.right() < 1440.0, "任务面板应让出视频区");
        assert!(actions.is_empty(), "仅绘制不应产生任务动作");

        jobs.show_new = true;
        jobs.form.paths = vec![r"D:\media\a.mp4".into()];
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 800.0)));
        let mut out = ctx.run_ui(input, |ui| {
            let _ = draw_with_jobs(ui, &st, None, &mut jobs);
        });
        out.textures_delta.clear();
        let new_text = texts_from_shapes(&out.shapes).join("\n");
        for expected in ["新建转录", "源语言", "识别引擎", "保存内容", "保存格式", "自动保存", "拖入文件", "开始转录", r"D:\media\a.mp4"] {
            assert!(new_text.contains(expected), "新建表单缺少 {expected}");
        }
    }

    #[test]
    fn job_center_empty_and_loading_error_states_do_not_panic() {
        for (loaded, loading, error) in [(false, true, None), (true, false, Some("连接后端失败".to_string())), (true, false, None)] {
            let ctx = egui::Context::default();
            let mut jobs = crate::jobs::Center::new();
            jobs.open = true;
            jobs.loaded_once = loaded;
            jobs.loading = loading;
            jobs.error = error;
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 720.0)));
            let mut out = ctx.run_ui(input, |ui| {
                let _ = draw_with_jobs(ui, &state(false), None, &mut jobs);
            });
            out.textures_delta.clear();
            let text = texts_from_shapes(&out.shapes).join("\n");
            assert!(text.contains("任务中心"), "{text}");
            if !loaded && loading {
                assert!(text.contains("正在读取历史任务"), "{text}");
            }
            if jobs.jobs.is_empty() && loaded && jobs.error.is_none() {
                assert!(text.contains("还没有转录任务"));
            }
        }
    }

    #[test]
    fn job_toggle_stays_visible_and_collapse_restores_video() {
        for width in [900.0, 1280.0, 1440.0] {
            let ctx = egui::Context::default();
            let mut jobs = crate::jobs::Center::new();
            jobs.open = true;
            jobs.loaded_once = true;
            jobs.jobs = vec![job("1", "a.mp4", "done", 1.0)];
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, 800.0)));
            let mut video = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(input, |ui| {
                let (_, r) = draw_with_jobs(ui, &state(true), None, &mut jobs);
                video = r;
            });
            out.textures_delta.clear();
            let text = texts_from_shapes(&out.shapes).join("\n");
            assert!(text.contains("任务"), "{width} 宽缺少任务入口");
            assert!(text.contains("新建转录…"), "{width} 宽缺少新建入口");
            assert!(video.width() > 200.0, "{width} 宽视频区被压得过窄");

            jobs.open = false;
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, 800.0)));
            let mut restored = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(input, |ui| {
                let (_, r) = draw_with_jobs(ui, &state(true), None, &mut jobs);
                restored = r;
            });
            out.textures_delta.clear();
            assert!(restored.width() > video.width(), "收起任务面板后视频区未恢复");
        }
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

    /// 样式面板展开时也要能画：面板占一条顶栏下面的高度，
    /// 视频区得跟着让位（这里只确认不 panic、动作不外溢）
    fn fake_catalog() -> crate::models::Catalog {
        let choice = |key: &str, dir: &str, size: &str, usable: bool, note: &str| {
            crate::models::Choice {
                key: key.to_string(),
                name: format!("{key}.gguf"),
                dir: dir.to_string(),
                size: size.to_string(),
                usable,
                note: note.to_string(),
            }
        };
        crate::models::Catalog {
            asr: vec![
                choice("a", "models/qwen3-asr-ja", "1.7 GB", true, ""),
                choice("b", "models/qwen3-asr", "2.0 GB", false, "缺 mmproj 投影，起不来"),
            ],
            mt: vec![choice("m", "models/hy-mt3-7b", "4.8 GB", true, "")],
            current_asr: "a".into(),
            current_mt: "m".into(),
            running_asr: true,
            running_mt: false,
            stopped: Vec::new(),
            plan: Some(crate::models::Plan {
                tier: crate::models::Tier::Serial,
                label: "显存 8.0 GB · 一次跑一个（先识别后翻译）".into(),
                reason: "识别约 2.8 GB、翻译约 5.8 GB，合计超过显存。".into(),
                concurrent: false,
            }),
        }
    }

    /// 模型面板：两栏都画出来、点当前项不发动作、面板会真的占掉一条高度。
    #[test]
    fn models_panel_renders_both_rows() {
        let ctx = egui::Context::default();
        let mut tbl = table(vec![seg("你好")]);

        // 先量不展开时视频区有多高
        let mut closed = state(true);
        closed.models = Some(fake_catalog());
        let mut video_closed = egui::Rect::NOTHING;
        {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 800.0),
            ));
            let mut out = ctx.run_ui(input, |ui| {
                let (_, r, _) = draw_with_layout(ui, &closed, Some(&mut tbl), None);
                video_closed = r;
            });
            out.textures_delta.clear();
        }

        let mut st = state(true);
        st.models_open = true;
        st.models = Some(fake_catalog());

        let mut texts: Vec<String> = Vec::new();
        let mut video_open = egui::Rect::NOTHING;
        for i in 0..4 {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 800.0),
            ));
            input.time = Some(i as f64 * 0.1);
            let mut out = ctx.run_ui(input, |ui| {
                let (_, r, _) = draw_with_layout(ui, &st, Some(&mut tbl), None);
                video_open = r;
            });
            texts = out
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
        }

        // 两栏标题 + 三个权重都在
        for want in ["识别模型", "翻译模型", "qwen3-asr-ja · 1.7 GB", "qwen3-asr", "hy-mt3-7b · 4.8 GB"] {
            assert!(texts.iter().any(|t| t == want), "没画出「{want}」");
        }
        // 「已加载 / 未加载」要如实反映侧车状态
        assert!(texts.iter().any(|t| t == "已加载"));
        assert!(texts.iter().any(|t| t == "未加载"));
        // 第三行：这台机器怎么跑（串行/并行/CPU），文案是后端算的
        assert!(
            texts.iter().any(|t| t.contains("一次跑一个")),
            "没画出配置建议行：{:?}",
            texts
        );

        // 面板真的占了高度，不是画在控制栏上
        assert!(
            video_closed.height() - video_open.height() >= MODEL_BAR_H - 1.0,
            "面板没占高度：开 {} 关 {}",
            video_open.height(),
            video_closed.height()
        );
    }

    #[test]
    fn frames_render_with_style_panel() {
        let ctx = egui::Context::default();
        let mut st = state(true);
        st.style_open = true;
        st.sub_style = crate::style::SubStyle {
            fs_main: 48.0,
            fs_sub: 40.0,
            margin_v: 60.0,
            ..Default::default()
        };
        let mut tbl = table(vec![seg("你好")]);
        for _ in 0..2 {
            let acts = run(&ctx, &st, &mut tbl);
            assert!(!acts.iter().any(|a| matches!(a, UiAction::SetSubStyle(_))));
        }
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
            assert!(acts.is_empty(), "只是绘制不应产生操作");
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
        assert!(
            (video.width() - 1280.0).abs() <= 1.0,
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

    /// 直播态：时间码换成「直播中」、进度条不能拖、多一个「停止直播」。
    ///
    /// 直播的 duration 是 0，照原样画会出现「0:00:00 / 0:00:00」和一个永远
    /// 拖不动的把手——看着像卡死。这里把三件事一起钉住。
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

        assert!(texts.iter().any(|(t, _)| t == "直播中"), "没有直播标识");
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

    /// 直播地址条必须整条落在画面之上。
    ///
    /// 这条测试的存在意义：这个输入框之所以不做成弹窗，就是因为 egui 的浮层
    /// 一压到画面区就会被 mpv 的子窗口吞掉（底栏倍速下拉就是这么废的）。
    /// 哪天有人把它改成 overlay，这条会立刻红。
    #[test]
    fn live_bar_stays_above_the_video_rect() {
        let ctx = egui::Context::default();
        let mut st = state(false);
        st.live_open = true;
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        ));
        let mut video = egui::Rect::NOTHING;
        let mut labels = Vec::new();
        for i in 0..4 {
            input.time = Some(i as f64 * 0.1);
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let (_, r) = draw(ui, &st, None);
                video = r;
            });
            labels = texts_of(&out);
            out.textures_delta.clear();
        }

        let (_, bar) = labels
            .iter()
            .find(|(t, _)| t == "直播地址")
            .expect("地址条的标签没画出来");
        assert!(
            bar.bottom() <= video.top() + 0.5,
            "地址条压到画面区了：条 {bar:?}，画面 {video:?}"
        );
        assert!(video.height() > 500.0, "地址条把画面挤没了：{:?}", video);
    }
}
