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

use crate::find::Scope;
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
/// 查找命中的行（比当前播放行更淡，两者叠在一起时以播放行为准）
const ROW_HIT: Color32 = Color32::from_rgb(40, 50, 62);
/// 当前这一处命中所在行的底色
const ROW_HIT_CUR: Color32 = Color32::from_rgb(38, 58, 78);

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
                    // 样式：调字号 / 描边 / 贴底。参数存在后端，网页和导出共用一份
                    if ui
                        .selectable_label(st.style_open, "样式")
                        .on_hover_text("字幕字号 / 描边 / 贴底（存在后端，导出同步）")
                        .clicked()
                    {
                        actions.push(UiAction::ToggleStyle);
                    }
                    ui.separator();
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

    // ---- 字幕样式面板 ----
    // 展开时才占高度；参数保存在后端（work/subtitle_style.json），
    // 改完 ASS 流的 ETag 会变，libass 下一轮热重载就是新字号。
    if st.style_open {
        egui::Panel::top("stylebar")
            .exact_size(32.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show(ui, |ui| style_bar(ui, st, &mut actions));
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

/// 字幕样式面板：一行四个滑杆 + 恢复默认。
///
/// 只负责「拖」：拖动时把整份样式交给 main，落盘由 main 防抖处理
/// （每拖一格发一次请求会把后端刷爆）。
fn style_bar(ui: &mut egui::Ui, st: &UiState, actions: &mut Vec<UiAction>) {
    let mut s = st.sub_style.clone();
    let mut changed = false;
    ui.spacing_mut().slider_width = 88.0;
    ui.horizontal(|ui| {
        ui.label(RichText::new("字幕样式").color(TEXT_DIM).small());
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
            .add(egui::Button::new(RichText::new("恢复默认").size(12.0)))
            .on_hover_text("回到 36 / 30 / 1.8 / 30")
            .clicked()
        {
            s = crate::style::SubStyle::default();
            changed = true;
        }
        ui.label(
            RichText::new("1080p 基准 · 停手自动保存，导出同步")
                .color(TEXT_DIM)
                .small(),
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
            // 查找：已展开时再点就收起来
            if ui
                .add(egui::Button::new(RichText::new("查找").size(12.0)))
                .on_hover_text("查找与批量替换 (Ctrl+F)")
                .clicked()
            {
                tbl.find.open = !tbl.find.open;
                if tbl.find.open {
                    ui.ctx().memory_mut(|m| m.request_focus(qid));
                }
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

    if tbl.find.open {
        find_bar(ui, tbl, actions);
        ui.separator();
    }

    // ---- 列宽：表头和行必须用同一套数字，否则窄一点就错位 ----
    let avail = ui.available_width();
    let idx_w = 40.0;
    // 时间列里塞了「−」「+」两个微调按钮，得比原来宽一些
    let time_w = 120.0;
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
    let job = tbl.job_id.clone();
    let mut edited = false;
    let mut seek: Option<f64> = None;
    let mut focus_row: Option<usize> = None;
    let mut picked: Option<usize> = None;
    let mut nudges: Vec<(usize, f64)> = Vec::new();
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
                } else {
                    Color32::TRANSPARENT
                })
                .inner_margin(egui::Margin::ZERO)
                .show(ui, |ui| {
                    let row_rect = ui.max_rect();
                    if is_cur_hit {
                        // 当前命中：左边一条 3px 蓝边，扫一眼就知道现在在第几处
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                row_rect.left_top(),
                                egui::vec2(3.0, row_rect.height()),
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
                        let time = ui
                            .scope(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if editable {
                                    if nudge_btn(ui, "−")
                                        .on_hover_text("整句提前 0.1 秒")
                                        .clicked()
                                    {
                                        nudges.push((i, -0.1));
                                    }
                                }
                                let t = ui
                                    .add_sized(
                                        [time_w - 44.0, ROW_H],
                                        egui::Label::new(
                                            RichText::new(ts(r.start))
                                                .small()
                                                .monospace()
                                                .color(if is_cur { ACCENT } else { TEXT_DIM }),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                    .on_hover_text("点一下跳到这句；Alt+←/→ 微调 0.1 秒");
                                if editable {
                                    if nudge_btn(ui, "+")
                                        .on_hover_text("整句推后 0.1 秒")
                                        .clicked()
                                    {
                                        nudges.push((i, 0.1));
                                    }
                                }
                                t
                            })
                            .inner;
                        if time.clicked() {
                            seek = Some(r.start);
                            picked = Some(i);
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

    tbl.focus_row = focus_row;
    // 选中行：点了时间 / 正在输入的行，都能当 Alt+←/→ 的目标
    if let Some(i) = picked.or(focus_row) {
        tbl.sel = Some(i);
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
            .add_enabled(has_hits, egui::Button::new("↑").small())
            .on_hover_text("上一处（Shift+Enter）")
            .clicked()
        {
            step = -1;
        }
        if ui
            .add_enabled(has_hits, egui::Button::new("↓").small())
            .on_hover_text("下一处（Enter）")
            .clicked()
        {
            step = 1;
        }
        let count = tbl.find.count_text();
        if !count.is_empty() {
            ui.label(RichText::new(count).color(ACCENT).small());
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
            .add_enabled(can, egui::Button::new(RichText::new("替换本条").size(12.0)))
            .on_hover_text("只换当前这一处（就是带蓝边的那行）")
            .clicked()
        {
            do_one = true;
        }
        if ui
            .add_enabled(can, egui::Button::new(RichText::new("全部替换").size(12.0)))
            .on_hover_text("按当前范围替换所有命中")
            .clicked()
        {
            do_all = true;
        }
        if !editable {
            ui.label(
                RichText::new("任务执行中，只能看不能改")
                    .color(WARN)
                    .small(),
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

/// 表格里的时间码：一秒精度就够（校对看的是"第几句"，不是帧）
/// 表格行里的「−」「+」小按钮：整句平移 0.1 秒
fn nudge_btn(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add_sized(
        [18.0, ROW_H - 4.0],
        egui::Button::new(RichText::new(label).size(12.0)).frame(false),
    )
}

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
            paused: true,
            fullscreen: false,
            show_playlist: false,
            current_line: None,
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
        }
    }

    fn table(rows: Vec<SegRow>) -> SegTable {
        SegTable {
            job_id: "j".into(),
            total: rows.len(),
            rows,
            status: "transcribed".into(),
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
            find: Default::default(),
            focus_row: None,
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
}
