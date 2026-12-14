//! 谱面：把模型写出来的 ABC 记谱画成五线谱。
//!
//! 为什么自己画：ACE Music 是「先写谱再渲染」，谱本身是 ABC 文本。装 abcm2ps /
//! MuseScore 能把谱排得很漂亮，但要多几十 MB 的外部程序和 SVG 渲染库，跟「安装包
//! 零增量」冲突。这首歌的谱结构又很简单——单声部主旋律 + 和弦标记 + 拍号调号，
//! 自己在 egui 里画足够看，而且能顺手做播放同步高亮。
//!
//! 覆盖：`X/T/M/L/Q/K` 头、音符（`A-G a-g`、`^ _ =`、`' ,`、时值 `2 /2 3/2 .`）、
//! 休止 `z x Z`、小节线 `| || |] :|`、和弦标记 `"Am"`、段落标记 `[Chorus]`、简单和弦。
//! 忽略：`V:` 多声部、`w:` 歌词、装饰音 `{}`、连音线、反复跳转——只按线性顺序画一遍。

use egui::{Align2, Color32, FontId, Pos2, Sense, Shape, Stroke, vec2};

use crate::theme::{ACCENT, TEXT_DIM, TEXT_FAINT};

/// 五线谱相邻两条线的距离
const SP: f32 = 7.0;
/// 每行谱面顶部留给和弦标记 / 段落标记的高度
const HEADER: f32 = 16.0;
/// 每行谱面总高：标记 + 五线 + 悬挂音符（低音下加线 / 高音上加线）
const SYSTEM_H: f32 = 76.0;
/// 一拍（四分音符）画多宽。小节宽度按时值比例算，谱面疏密才正常
const QUARTER_PX: f32 = 44.0;

// ---------- 数据 ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Note {
    /// 全音阶序号：C0 = 0，C4 = 28（中央 C），E4 = 30（一线）
    pub step: i32,
    /// 变音：-2 双降 … 2 双升
    pub acc: i8,
    /// 时值，以 `L:` 为单位；1.0 = 默认音长
    pub dur: f64,
    pub dot: bool,
    pub rest: bool,
    /// 跨小节线的连音（`-`），画成延音线
    pub tie: bool,
}

impl Default for Note {
    fn default() -> Self {
        Note { step: 0, acc: 0, dur: 1.0, dot: false, rest: true, tie: false }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Bar {
    pub notes: Vec<Note>,
    /// 这一小节里的和弦 / 段落标记，画在谱表上方
    pub marks: Vec<String>,
    /// 小节总时值（以 `L:` 为单位），用来按比例定宽度
    pub beats: f64,
}

#[derive(Clone, Debug)]
pub struct Score {
    pub title: String,
    pub meter: (u32, u32),
    /// `L:` 默认音长（占全音符的比例），如 0.125
    pub unit: f64,
    /// `K:` 原样
    pub key: String,
    /// `Q:` 速度，0 = 没写
    pub tempo: u32,
    pub bars: Vec<Bar>,
}

impl Default for Score {
    fn default() -> Self {
        Score {
            title: String::new(),
            meter: (4, 4),
            unit: 0.125,
            key: "C".to_string(),
            tempo: 0,
            bars: Vec::new(),
        }
    }
}

// ---------- 解析 ----------

pub fn parse(text: &str) -> Score {
    let mut sc = Score::default();
    // 多声部：模型常写成 `V: Vocal` / `V: Ins` 两轨（人声那轨在纯音乐里全是休止）。
    // 分轨收，最后挑音符最多的那轨当主旋律。
    let mut voices: Vec<(String, String)> = vec![(String::new(), String::new())];
    let mut cur = 0usize;
    let mut headers = true;
    for raw in text.lines() {
        // 模型写谱时会带 `<abc>` 包裹标签，先剥掉再看头部（末尾那次常常只写到 `</abc`）
        let line = raw
            .trim()
            .replace("<abc>", "")
            .replace("</abc>", "")
            .replace("</abc", "")
            .replace("<abc", "");
        let line = line.trim();
        if line.is_empty() || line.starts_with('%') {
            continue;
        }
        if headers {
            let chars: Vec<char> = line.chars().collect();
            if chars.len() >= 2 && chars[1] == ':' && chars[0].is_ascii_uppercase() {
                let val: String = chars[2..].iter().collect();
                let val = val.trim();
                match chars[0] {
                    'T' => {
                        if sc.title.is_empty() {
                            sc.title = val.to_string();
                        }
                    }
                    'M' => {
                        if let Some((n, d)) = meter_of(val) {
                            sc.meter = (n, d);
                        }
                    }
                    'L' => {
                        if let Some(f) = frac_of(val) {
                            sc.unit = f.clamp(1.0 / 128.0, 1.0);
                        }
                    }
                    'Q' => {
                        if let Some(q) = tempo_of(val) {
                            sc.tempo = q;
                        }
                    }
                    'K' => {
                        sc.key = val.to_string();
                        headers = false;
                    }
                    'V' => {
                        cur = voice_index(&mut voices, val);
                    }
                    _ => {}
                }
                continue;
            }
            // 还在头部却来了行不像头部的：模型写谱前的说明文字、`<abc>` 标签之类，跳过
            continue;
        }
        if let Some(name) = line.strip_prefix("V:") {
            cur = voice_index(&mut voices, name.trim());
            continue;
        }
        // 歌词行 `w:`、内联字段 `[K:G]` 之类不进旋律
        if line.starts_with("w:") || line.starts_with("[K:") {
            continue;
        }
        if let Some(slot) = voices.get_mut(cur) {
            slot.1.push_str(line);
            slot.1.push(' ');
        }
    }
    // 挑主旋律：数「有音高的音」，人声那轨全是休止符就自然落选
    let mut all: Vec<Vec<Bar>> = voices.iter().map(|(_, b)| parse_body(b)).collect();
    let mut best = 0usize;
    let mut best_pitched = 0usize;
    for (i, bars) in all.iter().enumerate() {
        let pitched = bars
            .iter()
            .flat_map(|b| b.notes.iter())
            .filter(|n| !n.rest)
            .count();
        if pitched > best_pitched {
            best_pitched = pitched;
            best = i;
        }
    }
    // 和弦标记通常写在另一轨（人声轨常带 `"Bb"` 在休止符前），按小节号搬过来
    let mut melody = all.get(best).cloned().unwrap_or_default();
    if all.len() > 1 {
        for (i, b) in melody.iter_mut().enumerate() {
            if !b.marks.is_empty() {
                continue;
            }
            for other in &all {
                if let Some(src) = other.get(i) {
                    if !src.marks.is_empty() {
                        b.marks = src.marks.clone();
                        break;
                    }
                }
            }
        }
    }
    if melody.is_empty() {
        // 全休止 / 只有和弦标记：至少把结构画出来
        melody = all.into_iter().next().unwrap_or_default();
    }
    sc.bars = melody;
    sc
}

fn voice_index(voices: &mut Vec<(String, String)>, name: &str) -> usize {
    // `V: Ins clef=treble name="Ins Melody"` 只取第一段当轨名
    let key = name.split_whitespace().next().unwrap_or("").to_string();
    if let Some(i) = voices.iter().position(|(n, _)| *n == key) {
        return i;
    }
    voices.push((key, String::new()));
    voices.len() - 1
}

fn meter_of(v: &str) -> Option<(u32, u32)> {
    let v = v.trim();
    if v.starts_with('C') {
        return Some(if v.contains('|') { (2, 2) } else { (4, 4) });
    }
    let (n, d) = v.split_once('/')?;
    Some((n.trim().parse().ok()?, d.split_whitespace().next()?.parse().ok()?))
}

fn frac_of(v: &str) -> Option<f64> {
    let (n, d) = v.trim().split_once('/')?;
    let n: f64 = n.trim().parse().ok()?;
    let d: f64 = d.split_whitespace().next()?.parse().ok()?;
    if d <= 0.0 {
        None
    } else {
        Some(n / d)
    }
}

fn tempo_of(v: &str) -> Option<u32> {
    let v = v.trim();
    // `Q:1/4=120` 或 `Q:"Slowly" 1/4=72`
    let tail = v.rsplit('=').next()?;
    let num: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    num.parse().ok()
}

fn parse_body(body: &str) -> Vec<Bar> {
    let chars: Vec<char> = body.chars().collect();
    let mut bars: Vec<Bar> = Vec::new();
    let mut bar = Bar::default();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '|' | ':' | ']' => {
                i += 1;
                while i < chars.len() && matches!(chars[i], '|' | ']' | ':') {
                    i += 1;
                }
                flush(&mut bars, &mut bar);
            }
            ' ' | '\t' | '\r' | '\n' => i += 1,
            '[' => {
                let start = i + 1;
                let mut j = start;
                while j < chars.len() && chars[j] != ']' {
                    j += 1;
                }
                let inside: String = chars[start..j.min(chars.len())].iter().collect();
                i = if j < chars.len() { j + 1 } else { j };
                let inside = inside.trim().to_string();
                if inside.is_empty() || inside.contains(':') {
                    continue;
                }
                if inside.chars().next().is_some_and(|c| "ABCDEFGabcdefgzZ^_=".contains(c)) {
                    // `[CEG]` 这类和弦：只画最高的那个音，免得糊成一团
                    let mut best: Option<Note> = None;
                    let mut k = 0usize;
                    let cs: Vec<char> = inside.chars().collect();
                    while k < cs.len() {
                        let (n, next) = parse_note(&cs, k);
                        k = next.max(k + 1);
                        if let Some(n) = n {
                            if best.as_ref().is_none_or(|b| n.step > b.step) {
                                best = Some(n);
                            }
                        }
                    }
                    if let Some(mut n) = best {
                        let (dur, dot) = read_dur(&chars, &mut i);
                        n.dur = dur;
                        n.dot = dot;
                        bar.beats += dur * if dot { 1.5 } else { 1.0 };
                        bar.notes.push(n);
                    }
                } else {
                    bar.marks.push(inside);
                }
            }
            '"' => {
                let start = i + 1;
                let mut j = start;
                while j < chars.len() && chars[j] != '"' {
                    j += 1;
                }
                let txt: String = chars[start..j.min(chars.len())].iter().collect();
                i = if j < chars.len() { j + 1 } else { j };
                let txt = txt.trim().to_string();
                if !txt.is_empty() {
                    bar.marks.push(txt);
                }
            }
            '{' => {
                let mut j = i + 1;
                while j < chars.len() && chars[j] != '}' {
                    j += 1;
                }
                i = if j < chars.len() { j + 1 } else { j };
            }
            '(' | ')' | '~' | '<' | '>' | '!' | '+' | '\\' | '-' => {
                if c == '-' {
                    // 连音：给前一个音打标记，画延音线
                    if let Some(last) = bar.notes.last_mut() {
                        last.tie = true;
                    }
                }
                i += 1;
            }
            _ => {
                let (note, next) = parse_note(&chars, i);
                i = next.max(i + 1);
                if let Some(mut n) = note {
                    let (dur, dot) = read_dur(&chars, &mut i);
                    n.dur = dur;
                    n.dot = dot;
                    if n.rest && c.eq_ignore_ascii_case(&'Z') {
                        n.dur = (bar.beats + 1.0).max(1.0);
                    }
                    bar.beats += n.dur * if dot { 1.5 } else { 1.0 };
                    bar.notes.push(n);
                }
            }
        }
    }
    flush(&mut bars, &mut bar);
    bars
}

fn flush(bars: &mut Vec<Bar>, bar: &mut Bar) {
    if bar.notes.is_empty() && bar.marks.is_empty() {
        return;
    }
    let b = std::mem::take(bar);
    bars.push(b);
}

fn parse_note(chars: &[char], mut i: usize) -> (Option<Note>, usize) {
    let mut acc: i8 = 0;
    while i < chars.len() {
        match chars[i] {
            '^' => {
                acc += 1;
                i += 1;
            }
            '_' => {
                acc -= 1;
                i += 1;
            }
            '=' => {
                acc = 0;
                i += 1;
            }
            _ => break,
        }
    }
    if i >= chars.len() {
        return (None, i);
    }
    let c = chars[i];
    if matches!(c, 'z' | 'x' | 'Z') {
        return (Some(Note { rest: true, ..Note::default() }), i + 1);
    }
    let base = match c {
        'C' => 0,
        'D' => 1,
        'E' => 2,
        'F' => 3,
        'G' => 4,
        'A' => 5,
        'B' => 6,
        'c' => 0,
        'd' => 1,
        'e' => 2,
        'f' => 3,
        'g' => 4,
        'a' => 5,
        'b' => 6,
        _ => return (None, i + 1),
    };
    let mut oct = if c.is_ascii_lowercase() { 5 } else { 4 };
    i += 1;
    while i < chars.len() {
        match chars[i] {
            '\'' => {
                oct += 1;
                i += 1;
            }
            ',' => {
                oct -= 1;
                i += 1;
            }
            _ => break,
        }
    }
    (
        Some(Note {
            step: oct * 7 + base,
            acc: acc.clamp(-2, 2),
            dur: 1.0,
            dot: false,
            rest: false,
            tie: false,
        }),
        i,
    )
}

fn read_dur(chars: &[char], i: &mut usize) -> (f64, bool) {
    let mut num = String::new();
    while *i < chars.len() && chars[*i].is_ascii_digit() {
        num.push(chars[*i]);
        *i += 1;
    }
    let mut den = 1.0f64;
    if *i < chars.len() && chars[*i] == '/' {
        *i += 1;
        let mut d = String::new();
        while *i < chars.len() && chars[*i].is_ascii_digit() {
            d.push(chars[*i]);
            *i += 1;
        }
        den = if d.is_empty() { 2.0 } else { d.parse().unwrap_or(2.0) };
    }
    while *i < chars.len() && (chars[*i] == '>' || chars[*i] == '<') {
        *i += 1;
    }
    let mut dot = false;
    if *i < chars.len() && chars[*i] == '.' {
        dot = true;
        *i += 1;
    }
    let n = if num.is_empty() { 1.0 } else { num.parse().unwrap_or(1.0) };
    ((n / den.max(0.25)).max(0.0625), dot)
}

/// 调号：正数 = 几个升号，负数 = 几个降号
pub fn key_sig(key: &str) -> i32 {
    let first = key.split_whitespace().next().unwrap_or("C");
    let minor = first.ends_with('m') || key.to_lowercase().contains("minor");
    let core = first.trim_end_matches('m').trim_end_matches("min");
    if minor {
        match core {
            "A" => 0,
            "E" => 1,
            "B" => 2,
            "F#" => 3,
            "C#" => 4,
            "G#" => 5,
            "D#" => 6,
            "D" => -1,
            "G" => -2,
            "C" => -3,
            "F" => -4,
            "Bb" => -5,
            "Eb" => -6,
            _ => 0,
        }
    } else {
        match core {
            "G" => 1,
            "D" => 2,
            "A" => 3,
            "E" => 4,
            "B" => 5,
            "F#" => 6,
            "C#" => 7,
            "F" => -1,
            "Bb" => -2,
            "Eb" => -3,
            "Ab" => -4,
            "Db" => -5,
            "Gb" => -6,
            "Cb" => -7,
            _ => 0,
        }
    }
}

pub fn key_name(key: &str) -> String {
    let first = key.split_whitespace().next().unwrap_or("C");
    let minor = first.ends_with('m') || key.to_lowercase().contains("minor");
    let core = first.trim_end_matches('m');
    format!("{core} {}", if minor { "小调" } else { "大调" })
}

/// 一行摘要：「4/4 · C 大调 · 120 BPM · 32 小节」
pub fn summary(sc: &Score) -> String {
    let mut bits = vec![format!("{}/{}", sc.meter.0, sc.meter.1)];
    if !sc.key.is_empty() {
        bits.push(key_name(&sc.key));
    }
    if sc.tempo > 0 {
        bits.push(format!("{} BPM", sc.tempo));
    }
    bits.push(format!("{} 小节", sc.bars.len()));
    bits.join(" · ")
}

// ---------- 画 ----------

fn pos(x: f32, y: f32) -> Pos2 {
    Pos2::new(x, y)
}

fn bar_w(b: &Bar, unit: f64) -> f32 {
    // beats 以 L 为单位；乘 4 换成四分音符数，再按固定像素画
    let q = (b.beats * unit * 4.0).max(1.0) as f32;
    (q * QUARTER_PX).max(38.0)
}

/// 把整份谱画进当前 UI（调用方负责放进滚动区）
///
/// `play` 是当前播放到第几秒（负数 = 没在放，不画跟随线）。时间轴按 `L:` + `Q:`
/// 算：每个音符占 `dur × L` 个全音符，一个全音符 = 4 拍，一拍 = 60/Q 秒。
pub fn draw(ui: &mut egui::Ui, sc: &Score, play: f64, total: f64, paper: bool) -> Option<egui::Rect> {
    if sc.bars.is_empty() {
        ui.label(
            egui::RichText::new("谱是空的：这次模型没写出可用的小节，换种子重生成一首试试")
                .size(11.0)
                .color(TEXT_FAINT),
        );
        return None;
    }
    let avail = ui.available_width().max(360.0);
    let lead = 30.0 + key_sig(&sc.key).unsigned_abs() as f32 * 9.0 + 22.0;
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut used = lead;
    for (i, b) in sc.bars.iter().enumerate() {
        let w = bar_w(b, sc.unit);
        if !cur.is_empty() && used + w > avail - 16.0 {
            lines.push(std::mem::take(&mut cur));
            used = lead;
        }
        used += w;
        cur.push(i);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    let total_h = lines.len() as f32 * SYSTEM_H + 8.0;
    let (resp, p) = ui.allocate_painter(vec2(avail, total_h), Sense::hover());
    let r = resp.rect;
    // 白纸风格：整块铺一张白底，谱线和音符换成一整套深色墨水
    if paper {
        p.rect_filled(r, 6.0, Color32::from_rgb(251, 251, 248));
    }
    let head_col = if paper {
        Color32::from_rgb(38, 96, 200)
    } else {
        ACCENT
    };
    // 一个 L 单位多少秒：全音符 = 4 拍，一拍 = 60/Q（没写 Q 就当 120）
    let quarter = if sc.tempo > 0 { 60.0 / sc.tempo as f64 } else { 0.5 };
    let mut sec_per_unit = sc.unit * 4.0 * quarter;
    // 谱面时长和音频时长不一定严丝合缝（模型写谱是另一条采样路径）。
    // 有真实音频时长就按比例拉齐，跟随线才不会提前走完或迟迟不走完。
    let score_sec: f64 = sc.bars.iter().map(|b| b.beats).sum::<f64>() * sec_per_unit;
    if total > 0.0 && score_sec > 0.5 && (total - score_sec).abs() > 0.5 {
        sec_per_unit *= total / score_sec;
    }
    let mut clock = 0.0_f64;
    let mut head: Option<egui::Rect> = None;
    let mut y = r.top() + 4.0;
    for (li, line) in lines.iter().enumerate() {
        draw_system(
            &p, sc, line, r.left() + 6.0, y, avail - 12.0, li == 0, play, &mut clock, sec_per_unit,
            &mut head, paper, head_col,
        );
        y += SYSTEM_H;
    }
    // 放完了就把线钉在末尾：让人知道「谱也就这么长」
    if play >= 0.0 && play >= clock {
        let end = r.right() - 8.0;
        let rect = egui::Rect::from_min_max(
            pos(end - 7.0, r.bottom() - SYSTEM_H + HEADER),
            pos(end + 7.0, r.bottom() - 12.0),
        );
        p.line_segment(
            [pos(end, rect.top()), pos(end, rect.bottom())],
            Stroke::new(1.2, head_col.gamma_multiply(0.5)),
        );
        head = Some(rect);
    }
    head
}

#[allow(clippy::too_many_arguments)]
fn draw_system(
    p: &egui::Painter,
    sc: &Score,
    bars: &[usize],
    x0: f32,
    y0: f32,
    width: f32,
    _first: bool,
    play: f64,
    clock: &mut f64,
    sec_per_unit: f64,
    head: &mut Option<egui::Rect>,
    paper: bool,
    head_col: Color32,
) {
    let staff_top = y0 + HEADER;
    let yb = staff_top + SP * 4.0;
    // 深色主题：谱线中灰、音符浅灰；白纸：谱线深灰、音符近黑
    let line = if paper { Color32::from_gray(150) } else { Color32::from_gray(110) };
    let ink = if paper { Color32::from_gray(30) } else { Color32::from_gray(190) };
    for k in 0..5 {
        let yy = staff_top + SP * k as f32;
        p.line_segment([pos(x0, yy), pos(x0 + width, yy)], Stroke::new(1.0, line));
    }
    // 谱号
    treble(p, x0 + 9.0, staff_top, ink);
    // 调号
    let ks = key_sig(&sc.key);
    let mut kx = x0 + 26.0;
    if ks != 0 {
        let sharp_steps = [38, 35, 39, 36, 40, 37, 41];
        let flat_steps = [34, 37, 33, 36, 32, 35, 31];
        for i in 0..ks.unsigned_abs().min(7) as usize {
            let s = if ks > 0 { sharp_steps[i] } else { flat_steps[i] };
            let yy = yb - (s as f32 - 30.0) * SP / 2.0;
            if ks > 0 {
                sharp(p, kx, yy, ink);
            } else {
                flat(p, kx, yy, ink);
            }
            kx += 9.0;
        }
        kx += 3.0;
    }
    // 拍号：数字上下叠在中间两条线之间
    let (n, d) = sc.meter;
    p.text(
        pos(kx + 7.0, staff_top + SP * 1.0),
        Align2::CENTER_CENTER,
        n.to_string(),
        FontId::proportional(15.0),
        ink,
    );
    p.text(
        pos(kx + 7.0, staff_top + SP * 3.0),
        Align2::CENTER_CENTER,
        d.to_string(),
        FontId::proportional(15.0),
        ink,
    );
    let lead = 30.0 + ks.unsigned_abs() as f32 * 9.0 + 22.0;
    let mut cx = x0 + lead;
    p.line_segment([pos(cx, staff_top), pos(cx, yb)], Stroke::new(1.4, ink));
    for (bi, &idx) in bars.iter().enumerate() {
        let b = &sc.bars[idx];
        let w = bar_w(b, sc.unit);
        draw_bar(
            p, b, sc.unit, cx, w, staff_top, yb, ink, play, clock, sec_per_unit, head, paper,
            head_col,
        );
        cx += w;
        // clock 已由 draw_bar 推到小节末尾（按拍数），这里不再重复加
        let last = bi + 1 == bars.len() && idx + 1 == sc.bars.len();
        if last {
            // 终止线：细 + 粗
            p.line_segment([pos(cx - 2.0, staff_top), pos(cx - 2.0, yb)], Stroke::new(1.0, ink));
            p.line_segment([pos(cx, staff_top), pos(cx, yb)], Stroke::new(2.8, ink));
        } else {
            p.line_segment([pos(cx, staff_top), pos(cx, yb)], Stroke::new(1.0, ink));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bar(
    p: &egui::Painter,
    b: &Bar,
    unit: f64,
    x: f32,
    w: f32,
    staff_top: f32,
    yb: f32,
    ink: Color32,
    play: f64,
    clock: &mut f64,
    sec_per_unit: f64,
    head: &mut Option<egui::Rect>,
    paper: bool,
    head_col: Color32,
) {
    if !b.marks.is_empty() {
        p.text(
            pos(x + 2.0, staff_top - 5.0),
            Align2::LEFT_BOTTOM,
            b.marks.join(" · "),
            FontId::proportional(9.5),
            if paper { Color32::from_gray(90) } else { TEXT_DIM },
        );
    }
    // 横坐标按时间排：同样时长的小节看起来和以前一致，长短不一的音符也不会
    // 被均分格子挤变形（跟随线也才走得匀）
    let total_q: f64 = b
        .notes
        .iter()
        .map(|n| n.dur * if n.dot { 1.5 } else { 1.0 })
        .sum::<f64>()
        .max(1e-6);
    let mut cum = 0.0_f64;
    let mut prev: Option<(f32, f32)> = None;
    // 时间以「小节起点 + 小节内累计」算，别再让音符各自推进全局时钟：
    // 两边都推（音符一遍、小节拍数又一遍）会对不上，线走着走着就掉进空档里。
    let bar_start = *clock;
    let bar_len = b.beats * sec_per_unit;
    let mut drawn = false;
    for note in b.notes.iter() {
        let q_units = note.dur * if note.dot { 1.5 } else { 1.0 };
        let cx = x + w * ((cum + q_units * 0.5) / total_q) as f32;
        let x_end = x + w * ((cum + q_units) / total_q) as f32;
        let q = (q_units * unit * 4.0) as f32;
        let t0 = bar_start + cum * sec_per_unit;
        let dt = q_units * sec_per_unit;
        cum += q_units;
        // 跟随播放的小竖线：落在这一颗的时值里，就在它的格内按时间插值
        if play >= 0.0 && dt > 0.0 && play >= t0 && play < t0 + dt {
            let frac = ((play - t0) / dt).clamp(0.0, 1.0) as f32;
            let lx = (cx + (x_end - cx) * frac).min(x + w);
            playhead(p, lx, staff_top, yb, head, head_col);
            drawn = true;
        }
        if note.rest {
            draw_rest(p, cx, staff_top, q, ink);
            prev = None;
            continue;
        }
        let y = yb - (note.step as f32 - 30.0) * SP / 2.0;
        // 下加线 / 上加线
        if note.step < 28 {
            let mut s = 28;
            while s >= note.step {
                let yy = yb - (s as f32 - 30.0) * SP / 2.0;
                p.line_segment([pos(cx - 6.0, yy), pos(cx + 6.0, yy)], Stroke::new(1.0, ink));
                s -= 2;
            }
        } else if note.step > 38 {
            let mut s = 40;
            while s <= note.step {
                let yy = yb - (s as f32 - 30.0) * SP / 2.0;
                p.line_segment([pos(cx - 6.0, yy), pos(cx + 6.0, yy)], Stroke::new(1.0, ink));
                s += 2;
            }
        }
        // 符头
        let hollow = q >= 1.9;
        let pts = head_shape(cx, y, 5.0, 3.5, -0.32);
        if hollow {
            p.add(Shape::closed_line(pts, Stroke::new(1.15, ink)));
        } else {
            p.add(Shape::convex_polygon(pts, ink, Stroke::NONE));
        }
        if note.dot {
            p.circle_filled(pos(cx + 8.0, y - 1.0), 1.4, ink);
        }
        if note.acc != 0 {
            match note.acc {
                a if a > 0 => sharp(p, cx - 9.0, y, ink),
                _ => flat(p, cx - 9.0, y, ink),
            }
        }
        // 符杆 + 符尾（全音符没有）
        if q < 3.9 {
            let up = y > staff_top + SP * 2.0;
            let sx = if up { cx + 4.4 } else { cx - 4.4 };
            let tip = if up { y - 3.6 * SP } else { y + 3.6 * SP };
            p.line_segment([pos(sx, y), pos(sx, tip)], Stroke::new(1.2, ink));
            let flags = if q >= 1.0 {
                0
            } else if q >= 0.5 {
                1
            } else if q >= 0.25 {
                2
            } else {
                3
            };
            let dir = if up { 1.0 } else { -1.0 };
            for f in 0..flags {
                let fy = tip + dir * f as f32 * 5.0;
                let curve = vec![
                    pos(sx, fy),
                    pos(sx + 4.2, fy + dir * 3.2),
                    pos(sx + 5.2, fy + dir * 7.6),
                ];
                p.add(Shape::line(curve, Stroke::new(1.2, ink)));
            }
        }
        // 延音线（只画个浅弧，够识别）
        if note.tie {
            if let Some((px, py)) = prev {
                let mid = (px + cx) / 2.0;
                let arc = vec![pos(px + 3.0, py - 5.0), pos(mid, py - 8.0), pos(cx - 3.0, py - 5.0)];
                p.add(Shape::line(arc, Stroke::new(1.0, ACCENT)));
            }
        }
        prev = Some((cx, y));
    }
    // 小节尾巴的空档（音符总时值比拍号短）：线停在小节线上，别凭空消失
    if play >= 0.0 && !drawn && play >= bar_start && play < bar_start + bar_len {
        playhead(p, x + w - 1.0, staff_top, yb, head, head_col);
    }
    *clock = bar_start + bar_len;
}

/// 画跟随播放的那根竖线（整行谱高），顺手把它的矩形交给调用方用于滚动
fn playhead(
    p: &egui::Painter,
    lx: f32,
    staff_top: f32,
    yb: f32,
    head: &mut Option<egui::Rect>,
    col: Color32,
) {
    p.rect_filled(
        egui::Rect::from_min_max(pos(lx - 4.0, staff_top - 4.0), pos(lx + 4.0, yb + 6.0)),
        0.0,
        col.gamma_multiply(0.12),
    );
    p.line_segment(
        [pos(lx, staff_top - 3.0), pos(lx, yb + 5.0)],
        Stroke::new(2.6, col.gamma_multiply(0.92)),
    );
    *head = Some(egui::Rect::from_min_max(
        pos(lx - 8.0, staff_top - 10.0),
        pos(lx + 8.0, yb + 10.0),
    ));
}

fn head_shape(cx: f32, cy: f32, rx: f32, ry: f32, rot: f32) -> Vec<Pos2> {
    (0..16)
        .map(|k| {
            let a = k as f32 / 16.0 * std::f32::consts::TAU;
            let x = rx * a.cos();
            let y = ry * a.sin();
            pos(cx + x * rot.cos() - y * rot.sin(), cy + x * rot.sin() + y * rot.cos())
        })
        .collect()
}

fn sharp(p: &egui::Painter, x: f32, y: f32, col: Color32) {
    let h = SP * 1.9;
    p.line_segment([pos(x - 2.2, y - h / 2.0), pos(x - 2.2, y + h / 2.0)], Stroke::new(1.0, col));
    p.line_segment([pos(x + 2.2, y - h / 2.0), pos(x + 2.2, y + h / 2.0)], Stroke::new(1.0, col));
    p.line_segment([pos(x - 3.6, y - h * 0.20), pos(x + 3.6, y - h * 0.32)], Stroke::new(1.7, col));
    p.line_segment([pos(x - 3.6, y + h * 0.24), pos(x + 3.6, y + h * 0.12)], Stroke::new(1.7, col));
}

fn flat(p: &egui::Painter, x: f32, y: f32, col: Color32) {
    let h = SP * 2.1;
    let top = y - h * 0.55;
    p.line_segment([pos(x, top), pos(x, y + h * 0.5)], Stroke::new(1.1, col));
    // 小圆弧：圆心在竖线右下
    let cxx = x;
    let cyy = y - h * 0.02;
    let r = 3.0;
    let pts: Vec<Pos2> = (0..10)
        .map(|k| {
            let a = -std::f32::consts::FRAC_PI_2 + k as f32 / 9.0 * std::f32::consts::PI;
            pos(cxx + r * a.cos().abs(), cyy + r * a.sin())
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(1.1, col)));
}

fn treble(p: &egui::Painter, x: f32, staff_top: f32, col: Color32) {
    let g = staff_top + SP * 3.0;
    // 螺旋：从 G 线上那一点往外绕两圈半
    let turns = 2.5f32;
    let steps = 52;
    let mut pts: Vec<Pos2> = Vec::new();
    for k in 0..=steps {
        let t = k as f32 / steps as f32;
        let ang = -std::f32::consts::FRAC_PI_2 + t * turns * std::f32::consts::TAU;
        let r = 0.5 + 3.1 * t;
        pts.push(pos(x + r * ang.cos() * 0.62, g + r * ang.sin() * 0.55));
    }
    // 尾巴：绕完往上提，顶端一个小钩
    pts.push(pos(x + 1.2, staff_top - 2.4 * SP));
    let hook = vec![
        pos(x + 1.2, staff_top - 2.4 * SP),
        pos(x + 3.6, staff_top - 2.0 * SP),
        pos(x + 3.0, staff_top - 1.3 * SP),
        pos(x + 0.8, staff_top - 1.5 * SP),
    ];
    p.add(Shape::line(pts, Stroke::new(1.15, col)));
    p.add(Shape::line(hook, Stroke::new(1.15, col)));
}

fn draw_rest(p: &egui::Painter, cx: f32, staff_top: f32, q: f32, ink: Color32) {
    let mid = staff_top + SP * 2.0;
    if q >= 3.9 {
        // 全休止：挂在第四线下面
        p.rect_filled(
            egui::Rect::from_min_size(pos(cx - 5.0, staff_top + SP - 3.2), vec2(10.0, 3.2)),
            0.0,
            ink,
        );
    } else if q >= 1.9 {
        // 二分休止：坐在第三线上面
        p.rect_filled(
            egui::Rect::from_min_size(pos(cx - 5.0, mid - 0.4), vec2(10.0, 3.2)),
            0.0,
            ink,
        );
    } else if q >= 1.0 {
        let pts = vec![
            pos(cx + 2.2, staff_top + SP * 0.5),
            pos(cx - 2.2, staff_top + SP * 1.6),
            pos(cx + 1.8, staff_top + SP * 2.3),
            pos(cx - 2.6, staff_top + SP * 3.4),
        ];
        p.add(Shape::line(pts, Stroke::new(1.5, ink)));
    } else if q >= 0.5 {
        p.circle_filled(pos(cx + 1.6, staff_top + SP * 1.35), 1.8, ink);
        p.line_segment(
            [pos(cx + 3.2, staff_top + SP * 1.15), pos(cx - 2.6, staff_top + SP * 3.1)],
            Stroke::new(1.2, ink),
        );
    } else {
        for k in 0..2 {
            let dy = k as f32 * 5.6;
            p.circle_filled(pos(cx + 1.2, staff_top + SP * 1.2 + dy), 1.6, ink);
            p.line_segment(
                [pos(cx + 2.8, staff_top + SP * 1.05 + dy), pos(cx - 2.4, staff_top + SP * 2.3 + dy)],
                Stroke::new(1.1, ink),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_simple_tune() {
        let sc = parse(
            "X:1\nT:Test\nM:4/4\nL:1/8\nQ:1/4=120\nK:G\n\"G\" GABc d2 B2 | A/G/F/G/ A2 z2 :|\n",
        );
        assert_eq!(sc.title, "Test");
        assert_eq!(sc.meter, (4, 4));
        assert!((sc.unit - 0.125).abs() < 1e-9);
        assert_eq!(sc.tempo, 120);
        assert_eq!(key_sig(&sc.key), 1);
        assert!(sc.bars.len() >= 2);
        let first = &sc.bars[0];
        assert_eq!(first.marks, vec!["G".to_string()]);
        // G4 = 4*7+4 = 32，一线 E4 = 30
        assert_eq!(first.notes[0].step, 32);
        // d2 是高八度 D，时值 2L
        let d2 = first.notes.iter().find(|n| n.step == 36 && (n.dur - 2.0).abs() < 1e-9);
        assert!(d2.is_some());
    }

    #[test]
    fn reads_accidentals_octaves_and_dots() {
        let sc = parse("X:1\nL:1/4\nK:C\n^C B, =c d2. |\n");
        let n = &sc.bars[0].notes;
        assert_eq!(n[0].acc, 1);
        assert_eq!(n[0].step, 28);
        assert_eq!(n[1].step, 4 * 7 + 6 - 7);
        assert_eq!(n[2].acc, 0);
        assert_eq!(n[3].dot, true);
    }

    #[test]
    fn key_names() {
        assert_eq!(key_name("F#m"), "F# 小调");
        assert_eq!(key_name("Eb major"), "Eb 大调");
        assert_eq!(key_sig("Eb"), -3);
        assert_eq!(key_sig("Am"), 0);
    }

    /// 模型真实产出的多轨谱：人声轨全休止，主旋律在 Ins 轨，和弦标记在和弦轨
    #[test]
    fn picks_melody_voice_and_borrows_chords() {
        let sc = parse(
            "X:1\nT:\nM:4/4\nL:1/32\nQ:1/4=68\n\
             V: Vocal clef=treble name=\"Vocal Melody\"\n\
             V: Ins clef=treble name=\"Ins Melody\"\n\
             K:Bb\nV: Vocal\n\"Bb\"z4|\"Dm7\"z32|\n\
             V: Ins\nz16z6f2b2c'2d'2e'2|f'8z4f'2g'2f'4e'2d'6b4|\n",
        );
        assert_eq!(key_sig(&sc.key), -2);
        assert_eq!(sc.bars.len(), 2);
        let pitched = sc.bars.iter().flat_map(|b| b.notes.iter()).filter(|n| !n.rest).count();
        assert!(pitched >= 10, "应该挑到 Ins 轨的主旋律，实际 {pitched}");
        assert_eq!(sc.bars[0].marks, vec!["Bb".to_string()]);
    }

    /// 谱面真画一遍：几何算错（越界、零宽、除零）会在这里炸
    #[test]
    fn draws_without_panicking() {
        let sc = parse(
            "X:1\nT:Score\nM:4/4\nL:1/8\nQ:1/4=96\nK:Eb\n\"Eb\" z8 | c'4 b2 a2 | ^f2 =e2 d2 c2 | C,,8 |\n",
        );
        assert!(!sc.bars.is_empty());
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(900.0, 600.0),
        ));
        let mut out = ctx.run_ui(input, |ui| {
            draw(ui, &sc, 2.0, 0.0, false);
        });
        // 没接真渲染器，纹理增量没人消费；不清掉 epaint 会在 drop 时 panic
        out.textures_delta.clear();
    }
}

