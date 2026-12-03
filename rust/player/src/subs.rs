//! 字幕文件解析：只为两件事服务——
//! 1. 进度条上每句字幕的位置刻度
//! 2. 底部显示当前那一句的文本
//!
//! 支持 ASS 和 SRT。不做样式解析（渲染交给 mpv 的 libass），
//! 只取时间轴和纯文本。

use std::path::Path;

/// 一句字幕
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    /// 起点（秒）
    pub start: f64,
    /// 终点（秒）
    pub end: f64,
    /// 文本（ASS 的 \N 已转成换行，样式标签已剥掉）
    pub text: String,
}

/// 整份字幕
#[derive(Debug, Clone, Default)]
pub struct Subtitles {
    pub cues: Vec<Cue>,
}

impl Subtitles {
    /// 从文件读；读不了就返回空表（播放器照常工作，只是没有刻度和文本）
    pub fn load(path: &Path) -> Subtitles {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Subtitles::default();
        };
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let mut subs = if ext == "ass" || ext == "ssa" {
            parse_ass(&text)
        } else {
            parse_srt(&text)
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
    pub fn cue_at(&self, t: f64) -> Option<&Cue> {
        // 二分找：cues 已按 start 排序
        let idx = self
            .cues
            .partition_point(|c| c.start <= t);
        if idx == 0 {
            return None;
        }
        let c = &self.cues[idx - 1];
        if t <= c.end {
            Some(c)
        } else {
            None
        }
    }
}

/// 解析 ASS：只取 Dialogue 行的时间和文本
pub fn parse_ass(text: &str) -> Subtitles {
    let mut cues = Vec::new();
    for line in text.lines() {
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
        let clean = strip_ass_tags(&raw_text);
        if clean.trim().is_empty() {
            continue;
        }
        cues.push(Cue {
            start,
            end,
            text: clean,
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
        });
    }
    Subtitles { cues }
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
}
