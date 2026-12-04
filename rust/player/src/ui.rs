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

use crate::find::Scope;
use crate::table::{self, Edge, SegTable};
use crate::theme::{
    self, ACCENT, BG, BORDER, OK, PANEL, ROW_CUR, ROW_HIT, ROW_HIT_CUR, ROW_ZEBRA, SURFACE, TEXT,
    TEXT_DIM, TEXT_FAINT, WARN,
};
use crate::ui_types::{UiAction, UiState};

/// 底部控制栏高度（外框，点）
///
/// 构成：上下内边距 8+8 + 进度条 20 + 间距 6 + 按钮行 30 = 72，留 2px 余量。
/// 进度条挪到了按钮上面（常见播放器的排列），所以比上一版略高一点点；
/// 改这里的数字时，`draw()` 里的行高要跟着对，不然会挤或留空。
pub const CONTROLS_H: f32 = 74.0;
/// 顶栏高度（外框，点）
///
/// 40 是给「强调色竖条 + 字号 15 的文件名 + 胶囊标签」留的高度，
/// 30 那版只放得下一行小字，看着像工具栏。
pub const TOPBAR_H: f32 = 40.0;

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

/// 画一帧，返回要执行的操作 + 视频区矩形（点坐标）
pub fn draw(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: Option<&mut SegTable>,
) -> (Vec<UiAction>, egui::Rect) {
    let mut actions = Vec::new();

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

                ui.label(
                    RichText::new(&st.media_name)
                        .size(15.0)
                        .strong()
                        .color(TEXT),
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

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 新建转录：主操作，用实心强调色
                    if ui
                        .add(theme::primary_button("新建转录…"))
                        .on_hover_text("选一个视频/音频，交给本机管线转录")
                        .clicked()
                    {
                        actions.push(UiAction::NewJob);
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
                    if theme::toggle_label(ui, st.show_playlist, "列表")
                        .on_hover_text("播放列表 (L)")
                        .clicked()
                    {
                        actions.push(UiAction::TogglePlaylist);
                    }
                    // 字幕表：只在挂着工作台任务时才有意义
                    if st.has_table
                        && theme::toggle_label(ui, st.show_table, "字幕表")
                            .on_hover_text("校对字幕 (T)")
                            .clicked()
                    {
                        actions.push(UiAction::ToggleTable);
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

    // ---- 底部控制栏 ----
    // 顺序很重要：先画面板（顶栏/底栏/侧栏），中央面板最后画，
    // 这样中央面板才知道自己该让出多少空间。
    egui::Panel::bottom("controls")
        .exact_size(CONTROLS_H)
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

                // 时间码：当前时间亮、总时长暗，眼睛先抓“播到哪了”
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

    // ---- 字幕表（底部抽屉，在控制栏之上）----
    //
    // 顺序：顶栏 → 控制栏 → 字幕表 → 侧栏 → 中央。
    // 面板按调用顺序从外层往里吃空间，所以字幕表自然落在控制栏上方、
    // 视频区上方让出来的那一段。
    if st.show_table {
        if let Some(tbl) = tbl {
            let screen_h = ui.ctx().content_rect().height();
            // 默认占屏高 45%，但给顶栏/控制栏/视频各留一口气：
            // 上下限必须保证 max ≥ default，否则面板会把视频区挤没
            let default_h = (screen_h * 0.45).clamp(160.0, 420.0);
            let max_h = (screen_h - CONTROLS_H - TOPBAR_H - 140.0).max(default_h + 40.0);
            egui::Panel::bottom("segtbl")
                .resizable(true)
                .default_size(default_h)
                .min_size(120.0)
                .max_size(max_h)
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::symmetric(10, 6)),
                )
                .show(ui, |ui| table_ui(ui, tbl, &mut actions));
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
            let rect = ui.available_rect_before_wrap();
            video_rect_points = rect;

            if st.audio_only {
                // 纯音频：没有帧可铺，视频区改当字幕舞台（见 audio_stage）
                audio_stage(ui, rect, st);
            } else if let Some(v) = &st.video {
                // 画面
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter()
                    .image(v.texture_id, rect, uv, egui::Color32::WHITE);
            }

            // 没在播的时候给个提示：一块居中的卡片，比一行干巴巴的文字好认
            if !st.audio_only && st.video.is_none() && st.duration <= 0.0 {
                hint_card(
                    ui.painter(),
                    rect,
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
    (actions, video_rect_points)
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

/// 进度条（带字幕刻度）。
///
/// 视觉：一条 6px 胶囊，悬停时涨到 8px、把手放大并带光晕；
/// 未播部分是暗轨，已播部分是强调色；刻度压在最下层，被已播色盖住。
///
/// 交互的两个坑（别改回去）：
/// - 感知里必须**同时**有 `click` 和 `drag`：只给 click 的话
///   `dragged()` 永远为假，表现就是「只能点，不能拖」；
/// - 拖动要跟手必须用 `hover_pos()`，`interact_pointer_pos()` 是按下那一刻的位置，
///   用它就成了「一直跳到按下的那一点」。
fn progress_bar(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 20.0),
        egui::Sense::click_and_drag(),
    );
    let dur = if st.duration > 0.0 { st.duration } else { 1.0 };
    let frac = (st.position / dur).clamp(0.0, 1.0) as f32;
    let active = response.hovered() || response.dragged();

    let rail_h = if active { 8.0 } else { 6.0 };
    let rail = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), rail_h));
    let round = CornerRadius::same((rail_h / 2.0) as u8);
    let painter = ui.painter().clone();

    painter.rect_filled(rail, round, theme::RAIL);

    // 字幕刻度：每句一根。400+ 句时全画会糊成一片，按 12px 一根本抽样
    let max_ticks = (rail.width() / 12.0).floor() as usize;
    let total = st.tick_positions.len();
    if total > 0 && max_ticks > 0 {
        let step = (total as f32 / max_ticks as f32).ceil().max(1.0);
        let mut i = 0usize;
        while i < total {
            let x = rail.left() + rail.width() * (st.tick_positions[i] as f32 / dur as f32);
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x, rail.top() + 2.0),
                    egui::pos2(x + 1.0, rail.bottom() - 2.0),
                ),
                CornerRadius::ZERO,
                theme::TICK,
            );
            i += step as usize;
        }
    }

    // 已播部分：圆角跟着轨道走，播到末尾也不会露出直角
    if frac > 0.0 {
        let played = egui::Rect::from_min_max(
            rail.left_top(),
            egui::pos2(rail.left() + rail.width() * frac, rail.bottom()),
        );
        painter.rect_filled(played, round, ACCENT);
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
            actions.push(UiAction::Seek(target));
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

/// 字幕表：表头状态 + 工具栏 + 虚拟滚动的表格。
///
/// 只画可见的那些行（`show_rows`）——一部片子几百到上千句，
/// 全量建控件会让每一帧都在给看不见的行排版。
fn table_ui(ui: &mut egui::Ui, tbl: &mut SegTable, actions: &mut Vec<UiAction>) {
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
    // ---- 表头：句数、保存状态、按钮 ----
    ui.horizontal_centered(|ui| {
        ui.label(RichText::new("字幕表").size(14.0).strong().color(TEXT));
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
        }

        // 存盘选项的初值：下拉改过就要告诉 main 记下来（下次启动还用这个）
        let choice_before = (tbl.save_fmt.clone(), tbl.save_kind.clone());

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(theme::ghost_button("收起"))
                .on_hover_text("收起字幕表 (T)")
                .clicked()
            {
                actions.push(UiAction::ToggleTable);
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
            // 存到视频同目录：内容（双语/译文/原文）+ 格式（ASS/SRT/VTT/…）都在旁边选。
            // 按钮不写死格式——写死过一次，用户选了 VTT 还存出 ASS。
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
            // 格式下拉：宽度按最长的「Markdown」留，换格式时按钮不会被挤动
            egui::ComboBox::from_id_salt("tbl_save_fmt")
                .selected_text(RichText::new(table::fmt_label(&tbl.save_fmt)).size(12.0))
                .width(84.0)
                .show_ui(ui, |ui| {
                    for (code, label) in table::SAVE_FMTS {
                        ui.selectable_value(&mut tbl.save_fmt, code.to_string(), *label);
                    }
                });
            // 内容下拉
            egui::ComboBox::from_id_salt("tbl_save_kind")
                .selected_text(RichText::new(table::kind_label(&tbl.save_kind)).size(12.0))
                .width(56.0)
                .show_ui(ui, |ui| {
                    for (code, label) in table::SAVE_KINDS {
                        ui.selectable_value(&mut tbl.save_kind, code.to_string(), *label);
                    }
                });
            // 重载：后端说「字幕已变化」时用它拉回最新的一份。
            // 有未落盘的改动时不给按——那等于把用户刚改的东西扔掉。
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
            // 翻译：先把改了的内容提交上去，再让后端开跑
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
            ui.checkbox(&mut tbl.follow, RichText::new("跟随播放").size(12.0))
                .on_hover_text("播放到哪一句就把表格滚到那儿（正在输入时自动让路）");
        });

        // 下拉改过：让 main 落到偏好文件里（不落的话下次启动又变回 ASS）
        if (tbl.save_fmt.clone(), tbl.save_kind.clone()) != choice_before {
            actions.push(UiAction::ExportChoice {
                fmt: tbl.save_fmt.clone(),
                kind: tbl.save_kind.clone(),
            });
        }
    });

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
    ui.horizontal(|ui| {
        let q = ui.add(
            egui::TextEdit::singleline(&mut tbl.find.query)
                .id(qid)
                .hint_text("查找")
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

    ui.horizontal(|ui| {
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
            tick_positions: Vec::new(),
            toast: None,
            workbench_status: None,
            workbench_progress: None,
            workbench_stage: String::new(),
            has_table,
            show_table: has_table,
            sub_style: Default::default(),
            style_open: false,
            video: None,
            audio_only: false,
            caption: None,
        }
    }

    fn table(rows: Vec<SegRow>) -> SegTable {
        SegTable {
            job_id: "j".into(),
            total: rows.len(),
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

    /// 样式面板展开时也要能画：面板占一条顶栏下面的高度，
    /// 视频区得跟着让位（这里只确认不 panic、动作不外溢）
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
        st.show_table = false;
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
}
