//! 字幕文件解析：只为两件事服务——
//! 1. 进度条上每句字幕的位置刻度
//! 2. 底部显示当前那一句的文本
//!
//! 支持 ASS 和 SRT。不做样式解析（渲染交给 mpv 的 libass），
//! 只取时间轴和纯文本。

use std::path::{Path, PathBuf};

/// 一句字幕
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    /// 起点（秒）
    pub start: f64,
    /// 终点（秒）
    pub end: f64,
    /// 文本（ASS 的 \N 已转成换行，样式标签已剥掉）
    pub text: String,
    /// 双语副文本（目前仅工作台导出的 `{\rSub}` 行使用）
    pub translation: String,
    /// 原文件中的对话行序号（ASS），保存时只替换对应行。
    pub source_line: Option<usize>,
}

/// 整份字幕
#[derive(Debug, Clone, Default)]
pub struct Subtitles {
    pub cues: Vec<Cue>,
}

/// 字幕文件解码。
///
/// 网上下的中文字幕大量是 GBK/GB18030：硬按 UTF-8 读会整份丢掉（srt 尤其常见），
/// 表现出来就是「字幕文件明明在，却一句都编辑不了」。顺序：
/// UTF-16 BOM → UTF-8（含 BOM）→ GB18030 → GBK。
pub fn decode_text(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let body = if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        &bytes[3..]
    } else {
        bytes
    };
    if let Ok(s) = std::str::from_utf8(body) {
        return s.to_string();
    }
    decode_gb(body)
}

#[cfg(windows)]
fn decode_gb(bytes: &[u8]) -> String {
    // GB18030 覆盖 GBK 全集；个别系统没装 54936 就退到 936。
    for cp in [54936u32, 936] {
        let n = unsafe {
            MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0)
        };
        if n <= 0 {
            continue;
        }
        let mut buf = vec![0u16; n as usize];
        let got = unsafe {
            MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, buf.as_mut_ptr(), n)
        };
        if got > 0 {
            buf.truncate(got as usize);
            return String::from_utf16_lossy(&buf);
        }
    }
    String::from_utf8_lossy(bytes).to_string()
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn MultiByteToWideChar(
        code_page: u32,
        flags: u32,
        bytes: *const u8,
        byte_count: i32,
        wide: *mut u16,
        wide_count: i32,
    ) -> i32;
}

#[cfg(not(windows))]
fn decode_gb(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

/// 给 mpv 用的 UTF-8 字幕副本。
///
/// libass 只按 UTF-8 解码外挂字幕，GBK/UTF-16 的源 `sub-add` 进去就是整屏乱码。
/// 这里把源解码后写一份**固定路径**的 UTF-8 副本（temp 里，按源路径哈希区分），
/// mpv 只认这一份；编辑表仍然指向原文件，保存后调用方重新生成副本再 `sub-reload`，
/// 路径不变，画面和表格始终同步。
pub fn utf8_view_path(path: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(path).ok()?;
    let text = decode_text(&bytes);
    let dir = std::env::temp_dir().join("subtrans").join("subs");
    std::fs::create_dir_all(&dir).ok()?;
    let stem = path.file_stem()?.to_string_lossy().to_string();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_string())
        .unwrap_or_else(|| "srt".to_string());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hasher::write(&mut hasher, path.to_string_lossy().as_bytes());
    let hash = std::hash::Hasher::finish(&hasher);
    let dst = dir.join(format!("{stem}-{hash:08x}.{ext}"));
    std::fs::write(&dst, text.as_bytes()).ok()?;
    Some(dst)
}

impl Subtitles {
    /// 从文件读；读不了就返回空表（播放器照常工作，只是没有刻度和文本）
    pub fn load(path: &Path) -> Subtitles {
        let Ok(bytes) = std::fs::read(path) else {
            return Subtitles::default();
        };
        let text = decode_text(&bytes);
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let mut subs = match ext.as_str() {
            "ass" | "ssa" => parse_ass(&text),
            "vtt" | "webvtt" => parse_vtt(&text),
            _ => parse_srt(&text),
        };
        subs.cues.sort_by(|a, b| a.start.total_cmp(&b.start));
        subs
    }

    /// 某一时刻正在显示的那句的序号（AI 想知道「现在是第几句」时用）
    pub fn cue_index_at(&self, t: f64) -> Option<usize> {
        let idx = self.cues.partition_point(|c| c.start <= t);
        if idx == 0 {
            return None;
        }
        let c = &self.cues[idx - 1];
        if t <= c.end {
            Some(idx - 1)
        } else {
            None
        }
    }

    /// 某一时刻正在显示的句子
    ///
    /// 控制栏原来用它画一行「当前字幕」纯文本，那行已经删了（画面里 mpv
    /// 挂的 ASS 字幕才是真的，控制栏再印一遍是重复）。要文本就用
    /// `cue_index_at` 拿序号再取 `cues[i].text`——别为显示再留一份状态。
    #[allow(dead_code)]
    pub fn cue_at(&self, t: f64) -> Option<&Cue> {
        self.cue_index_at(t).map(|i| &self.cues[i])
    }
}

/// 解析 ASS：只取 Dialogue 行的时间和文本
pub fn parse_ass(text: &str) -> Subtitles {
    let mut cues = Vec::new();
    for (line_index, line) in text.lines().enumerate() {
        let line = line.trim_start_matches('\u{feff}').trim();
        let Some(rest) = line.strip_prefix("Dialogue:") else {
            continue;
        };
        let rest = rest.trim_start();
        // 字段顺序固定，共 10 段：
        //   Layer,Start,End,Style,Name,MarginL,MarginR,MarginV,Effect,Text
        // Text 是最后一段，而且文本里可能带逗号，所以按 10 段切，最后一段是剩余全部。
        let mut it = rest.splitn(10, ',');
        let mut fields = Vec::with_capacity(10);
        for _ in 0..10 {
            match it.next() {
                Some(f) => fields.push(f.trim()),
                None => break,
            }
        }
        if fields.len() < 10 {
            continue;
        }
        let start = parse_ass_time(fields[1]);
        let end = parse_ass_time(fields[2]);
        let (Some(start), Some(end)) = (start, end) else {
            continue;
        };
        // 文本里可能有逗号，把剩余部分重新拼回来
        let raw_text = fields[9..].join(",");
        // 工作台双语行：原文\N{\rSub}译文。拆成两列，避免把样式命令当正文。
        let (main_raw, sub_raw) = split_bilingual_ass(&raw_text);
        let main_clean = strip_ass_tags(main_raw);
        let sub_clean = sub_raw.map(strip_ass_tags);
        let (clean, translation) = match sub_clean {
            // 导出的双语 ASS：main=译文，Sub 样式=原文；表格则是原文/译文两列。
            Some(source) => (source, main_clean),
            None => (main_clean, String::new()),
        };
        if clean.trim().is_empty() && translation.trim().is_empty() {
            continue;
        }
        cues.push(Cue {
            start,
            end,
            text: clean,
            translation,
            source_line: Some(line_index),
        });
    }
    Subtitles { cues }
}

/// 解析 SRT：`序号 / 时间行 / 文本 / 空行`
pub fn parse_srt(text: &str) -> Subtitles {
    let mut cues = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if !line.contains("-->") {
            continue;
        }
        let Some((a, b)) = line.split_once("-->") else {
            continue;
        };
        let Some(start) = parse_srt_time(a.trim()) else {
            continue;
        };
        let Some(end) = parse_srt_time(b.trim()) else {
            continue;
        };
        // 时间行后面连续的文本行都属于这一句
        let mut body = String::new();
        while let Some(next) = lines.peek() {
            if next.trim().is_empty() {
                lines.next();
                break;
            }
            let next = next.trim();
            if next.contains("-->") {
                break;
            }
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(next);
            lines.next();
        }
        if body.trim().is_empty() {
            continue;
        }
        cues.push(Cue {
            start,
            end,
            text: body,
            translation: String::new(),
            source_line: None,
        });
    }
    Subtitles { cues }
}

/// 解析 WebVTT（`.vtt`）
///
/// 和 SRT 的三处差别：
/// - 时间用**点**分隔毫秒（`00:00:04.940`），小时可以省略（`01:02.500`）
/// - 时间行后面可以跟 cue 设置（`align:start position:10%`），忽略
/// - 块前面可能有一行标识（编号或名字），还有 NOTE/STYLE/REGION 块要跳过
///
/// cue 文本里的 VTT 标签（`<v Name>`、`<b>` 之类）剥掉。
pub fn parse_vtt(text: &str) -> Subtitles {
    let mut cues = Vec::new();
    let mut lines = text.lines().peekable();
    // 当前正在收集的那句
    let mut cur: Option<(f64, f64, Vec<String>)> = None;

    while let Some(raw) = lines.next() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            // 空行 = 一个 cue 结束
            if let Some((start, end, body)) = cur.take() {
                let text = body.join("\n");
                if !text.trim().is_empty() {
                    cues.push(Cue {
                        start,
                        end,
                        text: strip_vtt_tags(&text),
                        translation: String::new(),
                        source_line: None,
                    });
                }
            }
            continue;
        }
        // 头部与元数据块：整段跳过
        if line.starts_with("WEBVTT")
            || line.starts_with("NOTE")
            || line.starts_with("STYLE")
            || line.starts_with("REGION")
        {
            // NOTE/STYLE/REGION 的正文要一直跳到空行
            if !line.starts_with("WEBVTT") {
                while let Some(next) = lines.peek() {
                    if next.trim().is_empty() {
                        break;
                    }
                    lines.next();
                }
            }
            continue;
        }
        // 时间行
        if let Some((start, end)) = line.split_once("-->") {
            // 结束时间后面可能还挂着 cue 设置，取第一段
            let end_part = end.split_whitespace().next().unwrap_or("");
            let (Some(start), Some(end)) = (parse_vtt_time(start), parse_vtt_time(end_part)) else {
                continue;
            };
            // 上一个 cue 没被空行收尾（少见的写法），先落袋
            if let Some((s, e, body)) = cur.take() {
                let text = body.join("\n");
                if !text.trim().is_empty() {
                    cues.push(Cue {
                        start: s,
                        end: e,
                        text: strip_vtt_tags(&text),
                        translation: String::new(),
                        source_line: None,
                    });
                }
            }
            cur = Some((start, end, Vec::new()));
            continue;
        }
        // 其余行：cue 文本
        if let Some((_, _, body)) = cur.as_mut() {
            body.push(line.to_string());
        }
    }
    // 文件末尾可能没有空行收尾
    if let Some((start, end, body)) = cur.take() {
        let text = body.join("\n");
        if !text.trim().is_empty() {
            cues.push(Cue {
                start,
                end,
                text: strip_vtt_tags(&text),
                translation: String::new(),
                source_line: None,
            });
        }
    }

    Subtitles { cues }
}

/// 供原位保存 ASS 的模块使用：返回主文本原文和 Sub 样式文本原文。
pub fn split_bilingual_for_save(raw: &str) -> (&str, Option<&str>) {
    split_bilingual_ass(raw)
}

/// 保存前比较文本时使用：去掉 ASS 标签并还原换行。
pub fn plain_ass_text(raw: &str) -> String {
    strip_ass_tags(raw)
}

/// 找到 ASS 双语副文本的分隔点。
///
/// 只识别 `{\rSub}` / `{\r Sub}` 这类回到 Sub 样式的标记，不能把普通
/// `{\an8}` 或同行内的其它花括号误当成双语分隔。
fn split_bilingual_ass(raw: &str) -> (&str, Option<&str>) {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        if let Some(rel_end) = raw[i..].find('}') {
            let end = i + rel_end;
            let tag = raw[i + 1..end].trim();
            if tag.starts_with("\\r") && tag[2..].trim().eq_ignore_ascii_case("sub") {
                let before = &raw[..i];
                let after = &raw[end + 1..];
                // 分隔前通常有一个 \N；它属于换行，不属于译文。
                let before = before
                    .strip_suffix("\\N")
                    .or_else(|| before.strip_suffix("\\n"))
                    .unwrap_or(before);
                return (before, Some(after));
            }
            i = end + 1;
        } else {
            break;
        }
    }
    (raw, None)
}

/// VTT 时间 `HH:MM:SS.mmm` 或 `MM:SS.mmm`（点或逗号分隔都行）
fn parse_vtt_time(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let parts: Vec<&str> = s.split(':').collect();
    match parts.len() {
        2 => {
            let m: f64 = parts[0].trim().parse().ok()?;
            let sec: f64 = parts[1].trim().parse().ok()?;
            Some(m * 60.0 + sec)
        }
        3 => {
            let h: f64 = parts[0].trim().parse().ok()?;
            let m: f64 = parts[1].trim().parse().ok()?;
            let sec: f64 = parts[2].trim().parse().ok()?;
            Some(h * 3600.0 + m * 60.0 + sec)
        }
        _ => None,
    }
}

/// 剥掉 VTT 的行内标签：`<v Name>`、`<b>`、`<00:00:01.000>` 这类
fn strip_vtt_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            for c2 in chars.by_ref() {
                if c2 == '>' {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// ASS 时间 `H:MM:SS.cc`
fn parse_ass_time(s: &str) -> Option<f64> {
    let mut it = s.trim().split(':');
    let h: f64 = it.next()?.trim().parse().ok()?;
    let m: f64 = it.next()?.trim().parse().ok()?;
    let sec: f64 = it.next()?.trim().parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// SRT 时间 `HH:MM:SS,mmm`（也容忍 `.` 分隔）
fn parse_srt_time(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let mut it = s.split(':');
    let h: f64 = it.next()?.trim().parse().ok()?;
    let m: f64 = it.next()?.trim().parse().ok()?;
    let sec: f64 = it.next()?.trim().parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// 剥掉 ASS 的样式标签 `{\...}`，把 `\N` `\n` 转成真换行
fn strip_ass_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            // 跳过到配对的 '}'
            for c2 in chars.by_ref() {
                if c2 == '}' {
                    break;
                }
            }
            continue;
        }
        if c == '\\' {
            match chars.peek() {
                Some('N') | Some('n') => {
                    chars.next();
                    out.push('\n');
                    continue;
                }
                Some('h') => {
                    // 硬换行
                    chars.next();
                    out.push('\n');
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ass_parses_dialogue() {
        let s = "\
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.20,0:00:03.40,Default,,0,0,0,,{\\pos(10,20)}早上好
Dialogue: 0,0:00:05.00,0:00:07.00,Default,,0,0,0,,第二句
";
        let subs = parse_ass(s);
        assert_eq!(subs.cues.len(), 2);
        assert!((subs.cues[0].start - 1.2).abs() < 0.001);
        assert!((subs.cues[0].end - 3.4).abs() < 0.001);
        assert_eq!(subs.cues[0].text, "早上好");
        assert_eq!(subs.cues[1].text, "第二句");
    }

    #[test]
    fn srt_parses_blocks() {
        let s = "1\n00:00:01,000 --> 00:00:03,000\nhello\nworld\n\n2\n00:00:04,500 --> 00:00:06,000\nsecond\n";
        let subs = parse_srt(s);
        assert_eq!(subs.cues.len(), 2);
        assert_eq!(subs.cues[0].text, "hello\nworld");
        assert!((subs.cues[1].start - 4.5).abs() < 0.001);
    }

    #[test]
    fn cue_at_finds_current() {
        let subs = parse_ass("Dialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,A\nDialogue: 0,0:00:05.00,0:00:07.00,Default,,0,0,0,,B\n");
        assert_eq!(subs.cue_at(0.5), None);
        assert_eq!(subs.cue_at(2.0).unwrap().text, "A");
        assert_eq!(subs.cue_at(4.0), None);
        assert_eq!(subs.cue_at(6.0).unwrap().text, "B");
    }

    #[test]
    fn strips_tags_and_newlines() {
        let out = strip_ass_tags(r"{\an8}第一行\N第二行");
        assert_eq!(out, "第一行\n第二行");
    }

    #[test]
    fn vtt_parses_cues() {
        let s = "\
WEBVTT

1
00:00:04.940 --> 00:00:11.830
越来越越。

2
00:01:00.010 --> 00:01:03.990
我在学呢。
";
        let subs = parse_vtt(s);
        assert_eq!(subs.cues.len(), 2);
        assert!((subs.cues[0].start - 4.94).abs() < 0.001);
        assert!((subs.cues[0].end - 11.83).abs() < 0.001);
        assert_eq!(subs.cues[0].text, "越来越越。");
        assert!((subs.cues[1].start - 60.01).abs() < 0.001);
        assert_eq!(subs.cues[1].text, "我在学呢。");
    }

    #[test]
    fn vtt_skips_notes_and_settings() {
        let s = "\
WEBVTT - 这行是备注

NOTE
这段是注释，不该变成字幕
里面还提到了 00:00:01.000 --> 00:00:02.000

STYLE
::cue { color: red }

cue-1
00:00:05.000 --> 00:00:07.000 align:start position:10%
<v 柯南>台词
";
        let subs = parse_vtt(s);
        assert_eq!(subs.cues.len(), 1);
        assert!((subs.cues[0].start - 5.0).abs() < 0.001);
        // 行内标签剥掉，只留文本
        assert_eq!(subs.cues[0].text, "台词");
    }

    #[cfg(windows)]
    #[test]
    fn decodes_gbk_subtitle() {
        // 「测试字幕」的 GBK 字节
        let bytes = [0xB2, 0xE2, 0xCA, 0xD4, 0xD7, 0xD6, 0xC4, 0xBB];
        assert_eq!(decode_text(&bytes), "测试字幕");
    }

    #[test]
    fn utf8_with_bom_loses_bom() {
        let bytes = [0xEF, 0xBB, 0xBF, b'a', b'b'];
        assert_eq!(decode_text(&bytes), "ab");
    }

    #[cfg(windows)]
    #[test]
    fn utf8_view_path_transcodes_gbk() {
        let src = std::env::temp_dir().join(format!("subtrans_view_{}.srt", std::process::id()));
        std::fs::write(&src, [0xB2, 0xE2, 0xCA, 0xD4]).unwrap();
        let view = utf8_view_path(&src).unwrap();
        assert_eq!(std::fs::read_to_string(&view).unwrap(), "测试");
        let _ = std::fs::remove_file(&src);
    }

    #[test]
    fn plain_utf8_passes_through() {
        let bytes = "早上好".as_bytes();
        assert_eq!(decode_text(bytes), "早上好");
    }
}
