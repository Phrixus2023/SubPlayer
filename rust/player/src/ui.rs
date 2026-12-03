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

use crate::table::SegTable;
use crate::ui_types::{UiAction, UiState};

/// 主题色
const ACCENT: Color32 = Color32::from_rgb(120, 200, 255);
const BG: Color32 = Color32::from_rgb(24, 26, 30);
const PANEL: Color32 = Color32::from_rgb(38, 41, 47);
const TEXT_DIM: Color32 = Color32::from_rgb(150, 155, 165);
/// 提示色（未保存、执行中等）
const WARN: Color32 = Color32::from_rgb(240, 190, 110);
/// 当前播放行的高亮底色
const ROW_CUR: Color32 = Color32::from_rgb(46, 62, 82);

/// 底部控制栏高度（外框，点）
pub const CONTROLS_H: f32 = 96.0;
/// 顶栏高度（外框，点）
pub const TOPBAR_H: f32 = 30.0;

/// 字幕表一行的固定高度（虚拟滚动按它算，别跟字体大小走）
const ROW_H: f32 = 24.0;

/// 画一帧，返回要执行的操作 + 视频区矩形（点坐标）
pub fn draw(
    ui: &mut egui::Ui,
    st: &UiState,
    tbl: Option<&mut SegTable>,
) -> (Vec<UiAction>, egui::Rect) {
    let mut actions = Vec::new();

    // ---- 顶栏 ----
    let top = egui::Panel::top("topbar")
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
                    if ui
                        .selectable_label(st.show_playlist, "列表")
                        .on_hover_text("播放列表 (L)")
                        .clicked()
                    {
                        actions.push(UiAction::TogglePlaylist);
                    }
                    ui.separator();
                    // 字幕表：只在挂着工作台任务时才有意义
                    if st.has_table {
                        if ui
                            .selectable_label(st.show_table, "字幕表")
                            .on_hover_text("校对字幕 (T)")
                            .clicked()
                        {
                            actions.push(UiAction::ToggleTable);
                        }
                        ui.separator();
                    }
                    // 新建转录：拖放只管本地播放，要建任务走这个按钮
                    if ui
                        .add(egui::Button::new(RichText::new("新建转录…").size(12.0)))
                        .on_hover_text("选一个视频/音频，交给本机管线转录")
                        .clicked()
                    {
                        actions.push(UiAction::NewJob);
                    }
                    // 转录/翻译中显示百分比 + 阶段；空闲时显示任务状态
                    if let Some(p) = st.workbench_progress {
                        let pct = (p * 100.0).round() as i32;
                        ui.label(
                            RichText::new(format!("{pct}%")).color(ACCENT).small(),
                        );
                        if !st.workbench_stage.is_empty() {
                            ui.label(
                                RichText::new(&st.workbench_stage).color(TEXT_DIM).small(),
                            );
                        }
                    } else if let Some(wb) = &st.workbench_status {
                        ui.label(RichText::new(wb).color(ACCENT).small());
                    }
                });
            });
        });

    // 转录进度线：顶栏只有 30px，塞不下进度条控件，就在底边画 2px。
    // 用面板返回的矩形而不是自己算，省得跟内边距、DPI 缩放较劲。
    if let Some(p) = st.workbench_progress {
        let r = top.response.rect;
        let y = r.bottom() - 2.0;
        let painter = ui.painter();
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(r.left(), y), egui::pos2(r.right(), y + 2.0)),
            CornerRadius::ZERO,
            Color32::from_rgb(50, 54, 62),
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
            // 感知里必须同时有 click 和 drag：
            // 只给 click 的话，拖动不会被这个控件接住（dragged() 永远为假），
            // 表现就是「只能点，不能拖」。
            let (rect, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), bar_h),
                egui::Sense::click_and_drag(),
            );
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

            // 拖动 = 跳转；点击 = 跳到点上的位置
            //
            // 两个坑：
            // - interact_pointer_pos() 是「按下时」的位置，不是当前的，
            //   拖动时用它就变成「一直跳到按下的那一点」
            // - 拖动要跟手，得用 hover_pos()（当前指针位置）
            let pointer = if response.dragged() {
                response.hover_pos().or_else(|| response.interact_pointer_pos())
            } else {
                response.interact_pointer_pos()
            };
            if response.dragged() || response.clicked() {
                if let Some(pos) = pointer {
                    let f = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                    actions.push(UiAction::Seek(f as f64 * dur));
                }
            }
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

            // 没在播的时候给个提示
            if st.video.is_none() && st.duration <= 0.0 {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "拖入视频开始播放，或点右上角「新建转录…」",
                    egui::FontId::proportional(18.0),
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

/// 字幕表：表头状态 + 工具栏 + 虚拟滚动的表格。
///
/// 只画可见的那些行（`show_rows`）——一部片子几百到上千句，
/// 全量建控件会让每一帧都在给看不见的行排版。
fn table_ui(ui: &mut egui::Ui, tbl: &mut SegTable, actions: &mut Vec<UiAction>) {
    // ---- 表头：句数、保存状态、按钮 ----
    ui.horizontal(|ui| {
        ui.label(RichText::new("字幕表").strong().color(Color32::WHITE));
        ui.label(
            RichText::new(format!("{} 句", tbl.rows.len()))
                .color(TEXT_DIM)
                .small(),
        );

        // 保存状态：能一眼看出改动有没有落盘
        let (text, color) = if tbl.saving {
            ("保存中…".to_string(), ACCENT)
        } else if let Some(e) = &tbl.error {
            (format!("未保存：{e}"), WARN)
        } else if tbl.dirty {
            ("未保存".to_string(), WARN)
        } else if tbl.saved_at.is_some() {
            ("已保存".to_string(), TEXT_DIM)
        } else {
            (String::new(), TEXT_DIM)
        };
        if !text.is_empty() {
            ui.label(RichText::new(text).color(color).small());
        }
        if !tbl.editable() {
            ui.label(
                RichText::new("转录进行中 · 暂时只读")
                    .color(WARN)
                    .small(),
            );
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(egui::Button::new(RichText::new("收起").size(12.0)))
                .on_hover_text("收起字幕表 (T)")
                .clicked()
            {
                actions.push(UiAction::ToggleTable);
            }
            if ui
                .add(egui::Button::new(RichText::new("存到视频同目录").size(12.0)))
                .on_hover_text("按当前内容写 ASS 到源文件旁（带 .bak 备份）")
                .clicked()
            {
                actions.push(UiAction::SaveToMedia);
            }
            // 重载：后端说「字幕已变化」时用它拉回最新的一份。
            // 有未落盘的改动时不给按——那等于把用户刚改的东西扔掉。
            let can_reload = !tbl.dirty;
            if ui
                .add_enabled(
                    can_reload,
                    egui::Button::new(RichText::new("重载").size(12.0)),
                )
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
                    egui::Button::new(
                        RichText::new(format!("翻译成{}", lang_label(&tbl.target_lang))).size(12.0),
                    ),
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
            ui.checkbox(&mut tbl.follow, "跟随播放")
                .on_hover_text("播放到哪一句就把表格滚到那儿（正在输入时自动让路）");
        });
    });

    ui.separator();

    // ---- 列宽：表头和行必须用同一套数字，否则窄一点就错位 ----
    let avail = ui.available_width();
    let idx_w = 40.0;
    let time_w = 86.0;
    let gap = 8.0;
    let rest = (avail - idx_w - time_w - gap * 3.0).max(160.0);
    let src_w = (rest * 0.5).floor();
    let dst_w = rest - src_w;

    ui.horizontal(|ui| {
        for (w, name) in [(idx_w, "#"), (time_w, "时间"), (src_w, "原文"), (dst_w, "译文")] {
            ui.add_sized(
                [w, 16.0],
                egui::Label::new(RichText::new(name).color(TEXT_DIM).small()),
            );
        }
    });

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
    let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
    // 跟随播放：只换句时给一次目标偏移，平时不动——否则手动滚动会被每帧拽回去
    if let Some(i) = tbl.scroll_to.take() {
        let step = ROW_H + ui.spacing().item_spacing.y;
        let y = (i as f32 * step - ui.available_height() * 0.35).max(0.0);
        scroll = scroll.vertical_scroll_offset(y);
    }

    let cur = tbl.current;
    let editable = tbl.editable();
    let job = tbl.job_id.clone();
    let mut edited = false;
    let mut seek: Option<f64> = None;
    let rows = &mut tbl.rows;

    scroll.show_rows(ui, ROW_H, rows.len(), |ui, range| {
        for i in range {
            let r = &mut rows[i];
            let is_cur = cur == Some(i);
            egui::Frame::new()
                .fill(if is_cur { ROW_CUR } else { Color32::TRANSPARENT })
                .inner_margin(egui::Margin::ZERO)
                .show(ui, |ui| {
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
                        let time = ui
                            .add_sized(
                                [time_w, ROW_H],
                                egui::Label::new(
                                    RichText::new(ts(r.start))
                                        .small()
                                        .monospace()
                                        .color(if is_cur { ACCENT } else { TEXT_DIM }),
                                )
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_text("点一下跳到这句");
                        if time.clicked() {
                            seek = Some(r.start);
                        }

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
                        } else {
                            // 只读态：用 Label，别让人以为能改
                            ui.add_sized(
                                [src_w, ROW_H],
                                egui::Label::new(RichText::new(&r.text).color(Color32::WHITE))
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

    if edited {
        tbl.note_edit();
    }
    if let Some(t) = seek {
        actions.push(UiAction::Seek(t));
    }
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

