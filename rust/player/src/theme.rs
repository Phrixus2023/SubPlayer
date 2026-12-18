//! 主题：颜色、间距、字阶、常用控件样式，集中一处。
//!
//! 之前配色散在 `ui.rs` 顶部四个常量里，控件全用 egui 默认视觉——
//! 默认的按钮是灰色方块、滑杆是细线、面板之间靠 `ui.separator()` 竖线分隔，
//! 整体看着像调试工具而不是播放器。
//!
//! 这里不引第三方主题库，就是把 `Visuals` / `Spacing` / `TextStyle` 调一遍，
//! 再提供几个小控件（胶囊标签、次级按钮、卡片）给界面复用。
//!
//! 配色走「深色影院」路线：近黑底 + 两级灰面板 + 一个亮蓝强调色，
//! 正文不用纯白（#E6E9EF），长时间校对字幕不刺眼。

use egui::{
    Color32, CornerRadius, FontFamily, FontId, RichText, Stroke, TextStyle, Visuals,
};

// ---------------------------------------------------------------- 调色板

/// 视频区 / 窗口底色（最暗的一层）
pub const BG: Color32 = Color32::from_rgb(15, 17, 21);
/// 面板底色：顶栏、控制栏、字幕表、侧栏
pub const PANEL: Color32 = Color32::from_rgb(23, 26, 31);
/// 面板上的控件底色（按钮、输入框）
pub const SURFACE: Color32 = Color32::from_rgb(33, 38, 48);
/// 控件悬停 / 选中时的底色
pub const SURFACE_HI: Color32 = Color32::from_rgb(43, 50, 62);
/// 描边：1px，别太重，只要能把层级分开
pub const BORDER: Color32 = Color32::from_rgb(42, 48, 58);
/// 正文
pub const TEXT: Color32 = Color32::from_rgb(230, 233, 239);
/// 次要文字（时间码、提示）
pub const TEXT_DIM: Color32 = Color32::from_rgb(152, 160, 174);
/// 更淡的（禁用、占位）：比原来的 #88909C 提亮一档，
/// 10–11px 的小字在 1x 屏上不再发灰看不清
pub const TEXT_FAINT: Color32 = Color32::from_rgb(148, 156, 170);
/// 强调色：进度、当前行、主按钮
pub const ACCENT: Color32 = Color32::from_rgb(76, 154, 255);
/// 强调色的暗调（按下态、当前行底色）
pub const ACCENT_DEEP: Color32 = Color32::from_rgb(40, 92, 160);
/// 提示色（未保存、执行中）
pub const WARN: Color32 = Color32::from_rgb(232, 178, 92);
/// 严重提醒（配置跑不动模型之类）：比提示色更显眼，但不用纯红
pub const DANGER: Color32 = Color32::from_rgb(228, 116, 112);
/// 成功色（已保存）
pub const OK: Color32 = Color32::from_rgb(95, 208, 138);

/// 当前播放行底色
pub const ROW_CUR: Color32 = Color32::from_rgb(30, 42, 58);
/// 查找命中的行（比当前播放行更淡）
pub const ROW_HIT: Color32 = Color32::from_rgb(26, 32, 41);
/// 当前这一处命中所在行
pub const ROW_HIT_CUR: Color32 = Color32::from_rgb(34, 48, 63);
/// 斑马纹（偶数行），比透明只深一点点
pub const ROW_ZEBRA: Color32 = Color32::from_rgb(26, 30, 36);
/// 行悬停底色：比斑马纹亮一档、比控件底色暗一档，鼠标落在哪一行一眼看得出
pub const ROW_HOVER: Color32 = Color32::from_rgb(31, 36, 44);
/// 进度条轨道
pub const RAIL: Color32 = Color32::from_rgb(38, 43, 52);
/// 进度条上的字幕刻度
pub const TICK: Color32 = Color32::from_rgb(64, 71, 84);
/// 未播到的字幕区间块：比轨道亮一档，铺在轨道上才看得见
pub const RAIL_LIGHT: Color32 = Color32::from_rgb(58, 65, 78);
/// 时间轴波形带里的峰值柱：比轨道亮、比正文暗，看一眼有形状但不抢字幕块
pub const WAVE: Color32 = Color32::from_rgb(140, 152, 172);
/// 时间轴上的字幕块：半透明，底下的波形才透得出来（实心色会把波形整段盖掉）
/// 注意 egui 用的是预乘 alpha，三个通道已经按 alpha 缩过了。
pub const BLOCK: Color32 = Color32::from_rgba_premultiplied(46, 52, 62, 150);
/// 悬停 / 正在拖的块
pub const BLOCK_HOT: Color32 = Color32::from_rgba_premultiplied(34, 69, 115, 115);
/// 点选过的块（比悬停淡一档）
pub const BLOCK_SEL: Color32 = Color32::from_rgba_premultiplied(28, 57, 95, 95);

// ---------------------------------------------------------------- 圆角与间距
//
// 圆角以前散在 ui.rs 里，从 1 到 10 共九种取值，观感上就是"卡片、按钮、
// 胶囊各圆各的"。现在收敛成两档：
//
// - **主窗口**跟着 Win11 DWM 走（系统标准的 8px），那是系统决定的，改不了；
// - 播放器**内部**的所有圆角一律取它的一半，也就是 4px。
//
// 内部元素比窗口边框更"方"一点，层级才分得出来；窗口是外框、内部是内容，
// 弧度一拉开，画面才干净不腻。
//
// 名字保留四档，是为了以后真要分层时只改这几行，不用回头翻调用点。

/// 窗口、浮层（跟着主框架那一档，DWM 说了算）
pub const R_WIN: u8 = 8;
/// 卡片、胶囊标签
pub const R_CARD: u8 = 4;
/// 按钮、输入框、滑杆
pub const R_CTRL: u8 = 4;
/// 小标记、进度块这类几像素的东西（egui 会把圆角夹到短边的一半，不会画歪）
pub const R_TINY: u8 = 4;

/// 4px 栅格：常用间距只用这两个值，别再散着写 5/7/9/11
pub const SP2: f32 = 8.0;
pub const SP3: f32 = 12.0;

// ---------------------------------------------------------------- 安装

/// 把主题装进 egui context（构造 GUI 时调一次）
///
/// egui 0.38 把 `ctx.style()` 拆成了按主题的 `style_of` / `all_styles_mut`，
/// 这里直接对所有主题一起改：程序是固定深色的，浅色那套用不到，
/// 但万一系统切主题也别露出默认的浅色界面。
pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.visuals = visuals();
        style.spacing = spacing();
        style.text_styles = text_styles();
        // 控件状态切换的过渡时长：0.12s 够利落，默认 0.25 有点拖
        style.animation_time = 0.12;
        // 标签不是输入框，别做成可选文本：默认开着会让鼠标在卡片、说明行、
        // 列表文字上全变成 I 形输入光标，看着像到处都能编辑。
        style.interaction.selectable_labels = false;
    });
}

fn visuals() -> Visuals {
    let mut v = Visuals::dark();

    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;          // 输入框、滑杆槽的底
    v.faint_bg_color = ROW_ZEBRA;     // 斑马纹 / 表头
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(R_WIN);
    v.menu_corner_radius = CornerRadius::same(R_CARD);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    // 输入框获得焦点时，egui 用 selection.stroke 给整个框描一圈；默认是近白色 TEXT，
    // 在深色底上就是一道刺眼的白边。这里换成悬停时那档蓝（ACCENT 系），
    // 聚焦只是「亮一格」，不再跳白。颜色不能再暗下去：选中文字的前景色也取自这里，
    // 压到 0.7 倍会和选区底色糊在一起。
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARN;
    v.error_fg_color = Color32::from_rgb(240, 120, 120);
    // 滑杆已播部分用强调色填充（音量条、样式滑杆都吃这个）
    v.slider_trailing_fill = true;

    // 控件三态：默认是“近黑填充 + 灰描边”，提亮一档，看着有实体感
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = PANEL;
    w.noninteractive.weak_bg_fill = PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_DIM);
    w.noninteractive.corner_radius = CornerRadius::same(R_CTRL);

    w.inactive.bg_fill = SURFACE;
    w.inactive.weak_bg_fill = SURFACE;
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = CornerRadius::same(R_CTRL);

    w.hovered.bg_fill = SURFACE_HI;
    w.hovered.weak_bg_fill = SURFACE_HI;
    w.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.7));
    w.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    w.hovered.corner_radius = CornerRadius::same(R_CTRL);

    w.active.bg_fill = ACCENT_DEEP;
    w.active.weak_bg_fill = ACCENT_DEEP;
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    w.active.corner_radius = CornerRadius::same(R_CTRL);

    w.open.bg_fill = SURFACE_HI;
    w.open.weak_bg_fill = SURFACE_HI;
    w.open.bg_stroke = Stroke::new(1.0, BORDER);
    w.open.fg_stroke = Stroke::new(1.0, TEXT);
    w.open.corner_radius = CornerRadius::same(R_CTRL);

    v
}

fn spacing() -> egui::Spacing {
    let mut s = egui::Spacing::default();
    s.item_spacing = egui::vec2(SP2, 6.0);
    s.button_padding = egui::vec2(10.0, 5.0);
    s.interact_size = egui::vec2(28.0, 26.0);
    s.slider_width = 110.0;
    s.combo_width = 72.0;
    s.text_edit_width = 180.0;
    s.window_margin = egui::Margin::same(SP3 as i8);
    s.menu_margin = egui::Margin::same(6);
    s.indent = 18.0;
    // 悬停提示的宽度上限。默认 480，长提示会拉成一条横贯屏幕的长条：
    // 字幕表贴着窗口右缘，提示一旦往左展开就会越出侧栏、落到画面区上
    // ——那块是 mpv 的原生子窗口，会把提示盖掉半截，看着像"被列表吃掉"。
    // 收到 220 之后提示自己换行，展开也留在侧栏里。
    s.tooltip_width = 220.0;
    // 滚动条细一点、悬浮在内容上，不占表格宽度
    s.scroll = egui::style::ScrollStyle {
        bar_width: 8.0,
        floating: true,
        ..Default::default()
    };
    s
}

fn text_styles() -> std::collections::BTreeMap<TextStyle, FontId> {
    use TextStyle::*;
    let mut m = std::collections::BTreeMap::new();
    let cjk = FontFamily::Proportional;
    let mono = FontFamily::Monospace;
    m.insert(Small, FontId::new(12.0, cjk.clone()));
    m.insert(Body, FontId::new(14.0, cjk.clone()));
    m.insert(Button, FontId::new(13.0, cjk.clone()));
    m.insert(Heading, FontId::new(17.0, cjk));
    m.insert(Monospace, FontId::new(13.0, mono));
    m
}

// ---------------------------------------------------------------- 常用控件

/// 胶囊标签：引擎名、句数这类次要信息，比 `ui.separator()` 竖线清爽
pub fn chip(ui: &mut egui::Ui, text: impl Into<String>, fg: Color32, bg: Color32) -> egui::Response {
    let text = text.into();
    let galley = ui.painter().layout_no_wrap(
        text,
        FontId::proportional(11.0),
        fg,
    );
    let pad = egui::vec2(9.0, 3.0);
    let (rect, resp) = ui.allocate_exact_size(galley.size() + pad * 2.0, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(R_CARD), bg);
        ui.painter()
            .galley(rect.min + pad, galley, fg);
    }
    resp
}

/// 次级按钮：面板上的「样式」「查找」这类，不抢主按钮的戏
pub fn ghost_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(text.into())
            .size(12.0)
            .color(TEXT),
    )
    .fill(Color32::TRANSPARENT)
    .stroke(Stroke::new(1.0, BORDER))
    .corner_radius(CornerRadius::same(R_CTRL))
}

/// 文字按钮：无底色、无描边，悬停只提亮字色。
/// 工具栏里一排描边小方块会把界面压得很重，次要动作改用这个。
pub fn plain_button(text: impl Into<String>) -> egui::Button<'static> {
    // 不指定字色：交给 visuals 走 inactive→hovered 那套（TEXT→WHITE），
    // 无框按钮仅靠字色变化也能看出悬停
    egui::Button::new(RichText::new(text.into()).size(12.0)).frame(false)
}

/// 提醒按钮：有问题、保存失败这类「需要被看见」的状态按钮。
/// 暖色字 + 淡暖底：不再是灰字里混一句，又不像主按钮那样抢戏。
pub fn warn_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).size(12.0).color(WARN))
        .fill(Color32::from_rgba_unmultiplied(232, 178, 92, 28))
        .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(232, 178, 92, 96)))
        .corner_radius(CornerRadius::same(R_CTRL))
}

/// 主按钮：强调色实心（播放 / 新建转录）
pub fn primary_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(text.into())
            .size(12.0)
            .strong()
            .color(Color32::WHITE),
    )
    .fill(ACCENT_DEEP)
    .stroke(Stroke::new(1.0, ACCENT))
    .corner_radius(CornerRadius::same(R_CTRL))
}

/// 选中的顶栏切换项（字幕表 / 列表 / 样式）：亮底 + 强调字色
///
/// 顶栏的常驻切换项已经收进设置抽屉，只剩主题测试在用；
/// 留着是因为抽屉里以后还要类似的开关，删了再抄回来没意义。
#[allow(dead_code)]
pub fn toggle_label(ui: &mut egui::Ui, on: bool, text: &str) -> egui::Response {
    let text = RichText::new(text)
        .size(12.0)
        .color(if on { Color32::WHITE } else { TEXT_DIM });
    let btn = egui::Button::new(text)
        .fill(if on { ACCENT_DEEP } else { Color32::TRANSPARENT })
        .stroke(if on {
            Stroke::new(1.0, ACCENT)
        } else {
            Stroke::new(1.0, Color32::TRANSPARENT)
        })
        .corner_radius(CornerRadius::same(R_CTRL));
    ui.add(btn)
}

/// 顶栏 / 控制栏底部那条 1px 分隔（比 Frame 描边只画底边更省事）
pub fn bottom_line(ui: &egui::Ui, rect: egui::Rect, color: Color32) {
    let y = rect.bottom() - 0.5;
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(rect.left(), y),
            egui::pos2(rect.right(), y + 1.0),
        ),
        CornerRadius::ZERO,
        color,
    );
}

/// 顶边 1px 分隔（控制栏顶端用）
pub fn top_line(ui: &egui::Ui, rect: egui::Rect, color: Color32) {
    let y = rect.top();
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(rect.left(), y),
            egui::pos2(rect.right(), y + 1.0),
        ),
        CornerRadius::ZERO,
        color,
    );
}

/// 卡片框：字幕表表头、空状态提示这类需要“浮起来”的块
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(R_CARD))
        .inner_margin(egui::Margin::symmetric(10, 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 主题装进去以后，各处画的东西得真的拿到这套颜色。
    /// 这类断言比“看起来好看”可靠：改色改了但没生效，这里会先炸。
    #[test]
    fn apply_installs_dark_palette() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let s = ctx.style_of(egui::Theme::Dark);
        assert_eq!(s.visuals.panel_fill, PANEL);
        assert_eq!(s.visuals.window_fill, PANEL);
        assert_eq!(s.visuals.extreme_bg_color, BG);
        assert_eq!(s.visuals.widgets.inactive.bg_fill, SURFACE);
        assert_eq!(s.visuals.widgets.hovered.bg_fill, SURFACE_HI);
        assert_eq!(s.visuals.widgets.active.bg_fill, ACCENT_DEEP);
        assert_eq!(s.visuals.window_corner_radius, CornerRadius::same(R_WIN));
        assert!(s.visuals.slider_trailing_fill, "滑杆得把已播部分填上色");
        assert_eq!(s.spacing.item_spacing, egui::vec2(8.0, 6.0));
        assert_eq!(s.spacing.button_padding, egui::vec2(10.0, 5.0));
        assert_eq!(s.spacing.scroll.bar_width, 8.0);
    }

    /// 字体没装、窗口没开也能画：胶囊/按钮/卡片这些自绘控件最容易
    /// 在无窗口帧里踩到 galley 或布局的坑
    #[test]
    fn helpers_render_without_panic() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 400.0),
        ));
        let mut out = ctx.run_ui(input, |ui| {
            ui.horizontal(|ui| {
                chip(ui, "88 句", ACCENT, ACCENT.gamma_multiply(0.16));
                chip(ui, "引擎", TEXT_DIM, SURFACE);
                let _ = ui.add(ghost_button("查找"));
                let _ = ui.add(primary_button("新建转录…"));
                let _ = toggle_label(ui, true, "字幕表");
                let _ = toggle_label(ui, false, "列表");
            });
            card().show(ui, |ui| {
                ui.label("卡片");
            });
        });
        out.textures_delta.clear();
    }
}
