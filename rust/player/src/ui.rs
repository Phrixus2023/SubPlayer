//! 界面：egui 画的全部东西。
//!
//! 布局（自上而下）：
//! ```text
//! ┌──────────────────────────────────────────┐
//! │ 顶栏：文件名 · 引擎 · 字幕句数             │  ← egui
//! ├──────────────────────────────────────────┤
//! │                                          │
//! │            视频区                         │  ← mpv（子窗口容器）
//! │                                          │
//! ├──────────────────────────────────────────┤
//! │ 当前字幕行（可选）                        │  ← egui
//! │ ▶ 00:06:18 / 02:17:48   ━━━●━━━  🔊 全屏│  ← egui
//! │ 进度条（带每句字幕的刻度）                │  ← egui
//! └──────────────────────────────────────────┘
//! ```
//!
//! 视频区那一块是 mpv 的子窗口，egui 在那儿只画一块深色底（会被 mpv 盖住），
//! 真正的用途是把视频区的矩形位置算出来，好把子窗口挪过去。
//!
//! 注意：egui 0.38 的面板 API 变了——
//! `Panel::top(id)` / `.exact_size(h)` / `.show(ui, ...)`，
//! 面板尺寸是**外框**尺寸（含边框和 margin）。

use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke};

use crate::ui_types::{UiAction, UiState};

/// 主题色
const ACCENT: Color32 = Color32::from_rgb(120, 200, 255);
const BG: Color32 = Color32::from_rgb(24, 26, 30);
const PANEL: Color32 = Color32::from_rgb(38, 41, 47);
const TEXT_DIM: Color32 = Color32::from_rgb(150, 155, 165);

/// 底部控制栏高度（外框，点）
pub const CONTROLS_H: f32 = 96.0;
/// 顶栏高度（外框，点）
pub const TOPBAR_H: f32 = 30.0;

/// 画一帧，返回要执行的操作 + 视频区矩形（点坐标）
pub fn draw(ui: &mut egui::Ui, st: &UiState) -> (Vec<UiAction>, egui::Rect) {
    let mut actions = Vec::new();

    // ---- 顶栏 ----
    egui::Panel::top("topbar")
        .exact_size(TOPBAR_H)
        .resizable(false)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .inner_margin(egui::Margin::symmetric(10, 4)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&st.media_name)
                        .strong()
                        .color(Color32::WHITE),
                );
                ui.separator();
                ui.label(RichText::new(&st.engine_desc).color(TEXT_DIM).small());
                if st.subtitle_cues > 0 {
                    ui.separator();
                    ui.label(
                        RichText::new(format!("字幕 {} 句", st.subtitle_cues))
                            .color(TEXT_DIM)
                            .small(),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 工作台状态：联动模式下显示进度
                    if let Some(wb) = &st.workbench_status {
                        ui.label(RichText::new(wb).color(ACCENT).small());
                        ui.separator();
                    }
                    if ui
                        .selectable_label(st.show_playlist, "列表")
                        .on_hover_text("播放列表 (L)")
                        .clicked()
                    {
                        actions.push(UiAction::TogglePlaylist);
                    }
                });
            });
        });

    // ---- 底部控制栏 ----
    // 顺序很重要：先画面板（顶栏/底栏/侧栏），中央面板最后画，
    // 这样中央面板才知道自己该让出多少空间。
    egui::Panel::bottom("controls")
        .exact_size(CONTROLS_H)
        .resizable(false)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .inner_margin(egui::Margin::symmetric(10, 8)),
        )
        .show(ui, |ui| {
            // 当前字幕行
            if let Some(line) = &st.current_line {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(line).color(Color32::WHITE).size(15.0));
                });
            }

            // 播放按钮 + 时间码 + 音量 + 全屏
            ui.horizontal(|ui| {
                // 播放/暂停（用文字，中文系统字体里没有 ▶/⏸ 这些字形）
                let btn_label = if st.paused { "播放" } else { "暂停" };
                if ui
                    .add_sized([46.0, 30.0], egui::Button::new(RichText::new(btn_label).size(14.0)))
                    .on_hover_text("播放/暂停 (空格)")
                    .clicked()
                {
                    actions.push(UiAction::TogglePlay);
                }

                // 时间码
                ui.label(
                    RichText::new(format!(
                        "{} / {}",
                        crate::hms(st.position),
                        crate::hms(st.duration)
                    ))
                    .monospace()
                    .color(Color32::WHITE),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 全屏（用几何符号，emoji 字形在中文系统字体里没有）
                    if ui
                        .add_sized(
                            [30.0, 26.0],
                            egui::Button::new(
                                RichText::new(if st.fullscreen { "还原" } else { "全屏" }).size(12.0),
                            ),
                        )
                        .on_hover_text("全屏 (F)")
                        .clicked()
                    {
                        actions.push(UiAction::ToggleFullscreen);
                    }
                    // 静音
                    if ui
                        .add_sized(
                            [30.0, 26.0],
                            egui::Button::new(
                                RichText::new(if st.muted { "静音" } else { "有声" }).size(12.0),
                            ),
                        )
                        .on_hover_text("静音 (M)")
                        .clicked()
                    {
                        actions.push(UiAction::ToggleMute);
                    }
                    // 音量条
                    let mut vol = st.volume;
                    if ui
                        .add(
                            egui::Slider::new(&mut vol, 0.0..=130.0)
                                .show_value(false),
                        )
                        .on_hover_text("音量")
                        .changed()
                    {
                        actions.push(UiAction::SetVolume(vol));
                    }
                });
            });

            // ---- 进度条（带字幕刻度）----
            let bar_h = 26.0;
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), bar_h), egui::Sense::click());
            let painter = ui.painter();
            let r = ui.visuals().widgets.inactive.bg_fill;
            let radius = CornerRadius::same(3);
            painter.rect_filled(rect, radius, r);

            // 字幕刻度：每句字幕在进度条上的位置。
            // 一句话一个刻度，字幕多的时候（比如 400+ 句）会挤成一片白，
            // 所以按可用宽度抽样，只画得下的那些（每 12 像素最多一个）。
            let dur = if st.duration > 0.0 { st.duration } else { 1.0 };
            let frac = (st.position as f64 / dur).clamp(0.0, 1.0) as f32;

            let max_ticks = (rect.width() / 12.0).floor() as usize;
            let total = st.tick_positions.len();
            if total > 0 && max_ticks > 0 {
                let step = (total as f32 / max_ticks as f32).ceil().max(1.0);
                let mut i = 0usize;
                while i < total {
                    let t = st.tick_positions[i];
                    let x = rect.left() + rect.width() * (t as f32 / dur as f32);
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(x, rect.top() + 6.0),
                            egui::pos2(x + 1.0, rect.bottom() - 6.0),
                        ),
                        CornerRadius::ZERO,
                        Color32::from_gray(80),
                    );
                    i += step as usize;
                }
            }

            // 已播放部分
            let played = egui::Rect::from_min_max(
                rect.left_top(),
                egui::pos2(rect.left() + rect.width() * frac, rect.bottom()),
            );
            painter.rect_filled(played, radius, ACCENT);

            // 拖动手柄
            let knob_x = rect.left() + rect.width() * frac;
            painter.circle_filled(egui::pos2(knob_x, rect.center().y), 7.0, Color32::WHITE);

            // 拖动 = 跳转
            if response.dragged() || response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    let f = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                    actions.push(UiAction::Seek(f as f64 * dur));
                }
            }
        });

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
                ui.label(RichText::new("播放列表").strong());
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (i, (name, is_cur)) in st.playlist.iter().enumerate() {
                        let text = if *is_cur {
                            RichText::new(format!("● {name}")).color(ACCENT).strong()
                        } else {
                            RichText::new(name).color(Color32::WHITE)
                        };
                        if ui.selectable_label(*is_cur, text).clicked() {
                            actions.push(UiAction::PlayIndex(i));
                        }
                        // 副标题：字幕文件
                        if let Some(sub) = st.playlist_subs.get(i).and_then(|s| s.as_ref()) {
                            let subname = std::path::Path::new(sub)
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy();
                            ui.label(
                                RichText::new(format!("  {subname}")).color(TEXT_DIM).size(11.0),
                            );
                        }
                    }
                });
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

            // 画面
            if let Some(v) = &st.video {
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter()
                    .image(v.texture_id, rect, uv, egui::Color32::WHITE);
            }

            // 悬浮 HUD：叠在画面上，不是另开一块地方
            if let Some(hud) = &st.hud {
                if hud.visible {
                    draw_hud(ui, rect, hud, &mut actions);
                }
            }

            // 没在播的时候给个提示
            if st.video.is_none() && st.duration <= 0.0 {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "把视频拖进来",
                    egui::FontId::proportional(20.0),
                    TEXT_DIM,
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
                egui::Frame::new()
                    .fill(Color32::from_rgb(20, 22, 26))
                    .corner_radius(6.0)
                    .stroke(Stroke::new(1.0, ACCENT))
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(msg).color(Color32::WHITE));
                    });
            });
    }

    // 视频区的矩形（点坐标）交给 main 去换算成像素、挪 mpv 的子窗口
    //
    // 顺序保证中央面板拿到的矩形已经扣掉了顶栏/底栏/侧栏，
    // 所以这里不用再手动减控制栏高度。
    (actions, video_rect_points)
}

/// 画面上的悬浮控制条。
///
/// 老式播放器把鼠标移到画面上时弹出来的那条：时间码、进度、音量。
/// 现在它是真的「浮在画面上」——因为画面是我们自己的纹理，UI 叠上去没问题。
fn draw_hud(
    ui: &mut egui::Ui,
    video_rect: egui::Rect,
    hud: &crate::ui_types::HudState,
    actions: &mut Vec<UiAction>,
) {
    let bar_h = 44.0;
    let margin = 16.0;
    // 贴着画面底部
    let bar = egui::Rect::from_min_size(
        egui::pos2(
            video_rect.left() + margin,
            video_rect.bottom() - bar_h - margin,
        ),
        egui::vec2((video_rect.width() - margin * 2.0).max(80.0), bar_h),
    );

    // 底板：半透明黑，压在画面上
    ui.painter().rect_filled(
        bar,
        CornerRadius::same(8),
        Color32::from_black_alpha(170),
    );

    let inner = egui::Rect::from_min_size(
        egui::pos2(bar.left() + 12.0, bar.top() + 6.0),
        egui::vec2(bar.width() - 24.0, bar.height() - 12.0),
    );

    // 用一个假的 Ui 区域来放控件，坐标换算到 bar 里
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("hud")
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );

    // 时间码
    child.label(
        RichText::new(format!(
            "{} / {}",
            crate::hms(hud.position),
            crate::hms(hud.duration)
        ))
        .monospace()
        .color(Color32::WHITE)
        .size(13.0),
    );
    if hud.paused {
        child.label(RichText::new("暂停").color(ACCENT).size(12.0));
    }

    // 进度条（可点可拖）
    let bar_h2 = 18.0;
    let (rect, response) = child.allocate_exact_size(
        egui::vec2((child.available_width() - 210.0).max(60.0), bar_h2),
        egui::Sense::click(),
    );
    let painter = child.painter();
    let r = Color32::from_gray(60);
    let radius = CornerRadius::same(3);
    painter.rect_filled(rect, radius, r);
    let dur = if hud.duration > 0.0 { hud.duration } else { 1.0 };
    let frac = (hud.position as f64 / dur).clamp(0.0, 1.0) as f32;
    let played = egui::Rect::from_min_max(
        rect.left_top(),
        egui::pos2(rect.left() + rect.width() * frac, rect.bottom()),
    );
    painter.rect_filled(played, radius, ACCENT);
    painter.circle_filled(
        egui::pos2(rect.left() + rect.width() * frac, rect.center().y),
        6.0,
        Color32::WHITE,
    );
    if response.dragged() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let f = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            actions.push(UiAction::Seek(f as f64 * dur));
        }
    }

    // 音量
    child.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let label = if hud.muted { "静音" } else { "有声" };
        if ui
            .add_sized([34.0, 24.0], egui::Button::new(RichText::new(label).size(12.0)))
            .on_hover_text("静音 (M)")
            .clicked()
        {
            actions.push(UiAction::ToggleMute);
        }
        let mut vol = hud.volume;
        if ui
            .add(egui::Slider::new(&mut vol, 0.0..=130.0).show_value(false))
            .on_hover_text("音量")
            .changed()
        {
            actions.push(UiAction::SetVolume(vol));
        }
    });
}
