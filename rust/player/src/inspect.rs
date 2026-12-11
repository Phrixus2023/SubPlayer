//! 字幕自检：把「明显不对、机器一眼能看出来」的行标出来。
//!
//! 只做纯规则，不碰模型：这些毛病在导进播放器之前就该被看见，
//! 而不是等观众发现字幕两行叠在一起、或者一句话只有 0.2 秒。
//!
//! 每行最多报一个结论，按严重程度取第一个命中的：
//! 时间倒置 > 与上一行重叠 > 过短 > 过长 > 与上一行重复 > 字数过密。
//! 空文本不报——用户很可能正在输入，报了会不停闪。

use crate::table::SegRow;

/// 单句短于这个时长才真的算「一闪而过」。
/// 0.4 秒的「哇」「へえ」这类语气词是动画字幕的常态，不能算错。
pub const MIN_DUR: f64 = 0.3;
/// 单句长于这个时长通常是断句没切开，或者把两句合成了一句
pub const MAX_DUR: f64 = 8.0;
/// 允许的相邻重叠（秒）：0.05 以内是刻意的连读，不算问题
pub const OVERLAP_TOL: f64 = 0.05;
/// 每秒字符数上限。中文正常 4~6 字/秒，15 已经在「读不完」的范围
pub const MAX_CPS: f64 = 15.0;
/// 太短的句子算 CPS 会失真（0.2 秒两字就 10 字/秒），给它一个下限
pub const CPS_MIN_DUR: f64 = 0.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    /// end <= start：整行时间倒置
    BadTime,
    /// 和上一行在时间轴上压在一起
    Overlap,
    /// 时长过短
    TooShort,
    /// 时长过长
    TooLong,
    /// 与上一行文本一模一样
    Duplicate,
    /// 每秒字数过密
    Dense,
}

impl IssueKind {
    /// 界面上的短说明（悬停用），走 i18n
    pub fn label(self) -> &'static str {
        match self {
            IssueKind::BadTime => crate::i18n::tr("时间倒置"),
            IssueKind::Overlap => crate::i18n::tr("与上一句重叠"),
            IssueKind::TooShort => crate::i18n::tr("时长过短"),
            IssueKind::TooLong => crate::i18n::tr("时长过长"),
            IssueKind::Duplicate => crate::i18n::tr("与上一句重复"),
            IssueKind::Dense => crate::i18n::tr("每秒字数过多"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Issue {
    /// 行号（0 基，和 `SegTable::rows` 对齐）
    pub row: usize,
    pub kind: IssueKind,
}

/// 扫一遍全表，按行号升序返回问题（每行至多一条）。
pub fn inspect(rows: &[SegRow]) -> Vec<Issue> {
    let mut out: Vec<Issue> = Vec::new();
    let mut prev_end: Option<f64> = None;
    let mut prev_text = String::new();
    for (i, r) in rows.iter().enumerate() {
        let text = r.text.trim();
        let dur = r.end - r.start;
        let kind = if !(r.end > r.start + 1e-6) {
            Some(IssueKind::BadTime)
        } else if !text.is_empty()
            && prev_end.map(|e| r.start < e - OVERLAP_TOL).unwrap_or(false)
        {
            Some(IssueKind::Overlap)
        } else if text.is_empty() {
            // 正在输入的空行不打扰
            None
        } else if dur < MIN_DUR {
            Some(IssueKind::TooShort)
        } else if dur > MAX_DUR {
            Some(IssueKind::TooLong)
        } else if !prev_text.is_empty() && text == prev_text {
            Some(IssueKind::Duplicate)
        } else if dur >= CPS_MIN_DUR && chars(text) as f64 / dur > MAX_CPS {
            Some(IssueKind::Dense)
        } else {
            None
        };
        if let Some(k) = kind {
            out.push(Issue { row: i, kind: k });
        }
        // 重叠判定用「到目前为止的最大结束」：三句首尾相接压在一起时，
        // 拿上一行的结束去比会漏掉第三句
        prev_end = Some(prev_end.map(|e| e.max(r.end)).unwrap_or(r.end));
        prev_text.clear();
        prev_text.push_str(text);
    }
    out
}

/// 按字符数：中日文按字，拉丁按字母，同一套阈值下不会互相误伤
fn chars(s: &str) -> usize {
    s.chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(start: f64, end: f64, text: &str) -> SegRow {
        SegRow {
            start,
            end,
            text: text.to_string(),
            translation: String::new(),
        }
    }

    #[test]
    fn clean_table_has_no_issues() {
        let rows = vec![
            row(0.0, 2.0, "第一句"),
            row(2.0, 4.5, "第二句"),
            row(5.0, 7.0, "第三句"),
        ];
        assert!(inspect(&rows).is_empty());
    }

    #[test]
    fn flags_overlap_against_running_max() {
        // 三句互相压：第一句到 5.0，第二句 4.0，第三句 4.5
        let rows = vec![
            row(0.0, 5.0, "一"),
            row(4.0, 6.0, "二"),
            row(4.5, 7.0, "三"),
        ];
        let issues = inspect(&rows);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].kind, IssueKind::Overlap);
        assert_eq!(issues[1].row, 2);
        assert_eq!(issues[1].kind, IssueKind::Overlap);
    }

    #[test]
    fn small_overlap_is_tolerated() {
        let rows = vec![row(0.0, 2.0, "一"), row(1.97, 4.0, "二")];
        assert!(inspect(&rows).is_empty());
    }

    #[test]
    fn flags_bad_time_before_everything() {
        let rows = vec![row(3.0, 3.0, "同一时刻")];
        assert_eq!(inspect(&rows)[0].kind, IssueKind::BadTime);
    }

    #[test]
    fn flags_short_and_long() {
        let rows = vec![row(0.0, 0.2, "一闪"), row(1.0, 12.0, "停太久")];
        let issues = inspect(&rows);
        assert_eq!(issues[0].kind, IssueKind::TooShort);
        assert_eq!(issues[1].kind, IssueKind::TooLong);
        assert_eq!(issues[1].row, 1);
    }

    #[test]
    fn short_interjection_is_fine() {
        // 动画里 0.42 秒的「哇」是常态，不该标红
        let rows = vec![row(48.59, 49.01, "哇"), row(49.01, 51.53, "长官真是个浪漫主义者啊")];
        assert!(inspect(&rows).is_empty());
    }

    #[test]
    fn flags_duplicate_and_dense() {
        let rows = vec![
            row(0.0, 2.0, "同一句话"),
            row(2.4, 4.4, "同一句话"),
            // 0.8 秒塞 20 个字（过短优先于过密，所以给到 0.6 秒以上）
            row(5.0, 5.8, "这句话字数非常之多一秒里根本读不完的"),
        ];
        let issues = inspect(&rows);
        assert_eq!(issues[0].kind, IssueKind::Duplicate);
        assert_eq!(issues[0].row, 1);
        assert_eq!(issues[1].kind, IssueKind::Dense);
        assert_eq!(issues[1].row, 2);
    }

    #[test]
    fn empty_text_is_never_flagged() {
        let rows = vec![row(0.0, 0.2, "  ")];
        assert!(inspect(&rows).is_empty());
    }
}
