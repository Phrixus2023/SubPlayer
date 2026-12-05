//! 查找与批量替换：纯逻辑，不碰界面、不发请求。
//!
//! 网页版那套（`web/index.html` 里的 `findCompile` / `findCount` /
//! `findReplace`）用正则，这里刻意只有字面量匹配——本项目不引第三方
//! crate，自己写个正则引擎属于「为了一个可选功能引入一堆边界 bug」。
//! 校对字幕的实际需求是清语气词、统一写法、删重复标点，字面量够用；
//! 真要正则，等有明确用例再说。
//!
//! 大小写不敏感是按 Unicode 小写折叠做的：`İ` 这类一个字符折成多个的
//! 情况会记录每个折叠字符对应的**原文字节区间**，替换时按字节切，不会
//! 切坏多字节字符。

use crate::table::SegRow;

/// 命中在哪一列
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Source,
    Target,
}

/// 查找范围
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Source,
    Target,
    Both,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Scope::Source => "原文",
            Scope::Target => "译文",
            Scope::Both => "两者",
        }
    }

    pub fn includes(self, f: Field) -> bool {
        match (self, f) {
            (Scope::Both, _) => true,
            (Scope::Source, Field::Source) => true,
            (Scope::Target, Field::Target) => true,
            _ => false,
        }
    }

    /// 下拉框里按顺序切
    pub const ALL: [Scope; 3] = [Scope::Source, Scope::Target, Scope::Both];
}

/// 批量去除标点的档位。刻意不包含英文句点 `.`，避免误伤小数和缩写。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Punctuation {
    /// 仅中文句号 `。`（含全角点 `．`）
    Period,
    /// 句末标点：。．！？!?
    SentenceEnd,
    /// 常用标点：，,。．！？!?；;：:
    Common,
}

impl Punctuation {
    pub fn label(self) -> &'static str {
        match self {
            Punctuation::Period => "仅句号",
            Punctuation::SentenceEnd => "句末标点",
            Punctuation::Common => "常用标点",
        }
    }

    fn matches(self, c: char) -> bool {
        match self {
            Punctuation::Period => matches!(c, '。' | '．'),
            Punctuation::SentenceEnd => matches!(c, '。' | '．' | '！' | '？' | '!' | '?'),
            Punctuation::Common => matches!(
                c,
                '，' | ',' | '。' | '．' | '！' | '？' | '!' | '?' | '；' | ';' | '：' | ':'
            ),
        }
    }
}

/// 按范围批量去除标点，返回删掉的字符数。英文句点始终保留。
pub fn strip_punctuation(rows: &mut [SegRow], scope: Scope, mode: Punctuation) -> usize {
    fn strip(text: &mut String, mode: Punctuation) -> usize {
        let mut removed = 0;
        text.retain(|c| {
            if mode.matches(c) {
                removed += 1;
                false
            } else {
                true
            }
        });
        removed
    }

    let mut removed = 0;
    for r in rows {
        if scope.includes(Field::Source) {
            removed += strip(&mut r.text, mode);
        }
        if scope.includes(Field::Target) {
            removed += strip(&mut r.translation, mode);
        }
    }
    removed
}

/// 一处命中（字节区间，行号从 0 起）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub row: usize,
    pub field: Field,
    pub start: usize,
    pub end: usize,
}

/// 一次查找的条件
pub struct Query<'a> {
    pub text: &'a str,
    pub scope: Scope,
    pub case_sensitive: bool,
}

/// 在 `text` 里找 `needle` 的全部不重叠出现，返回字节区间。
///
/// 重叠不算（"aa" 在 "aaa" 里只算一处），跟网页版的 `indexOf` 循环一致：
/// 用户说「全部替换」时，重叠匹配会把同一段文字替换两遍。
pub fn find_in(text: &str, needle: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    if needle.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let hay = fold(text, case_sensitive);
    let pat = fold(needle, case_sensitive);
    let (n, m) = (hay.len(), pat.len());
    if m == 0 || m > n {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut i = 0;
    while i + m <= n {
        if hay[i..i + m].iter().zip(pat.iter()).all(|(a, b)| a.2 == b.2) {
            // 区间取首字符的起点到末字符的终点，多字节字符也不会切坏
            out.push((hay[i].0, hay[i + m - 1].1));
            i += m;
        } else {
            i += 1;
        }
    }
    out
}

/// 把字符串折成「逐字符可直接比较」的形式，同时记住每个折叠字符的原文区间。
///
/// `case_sensitive` 时是恒等折叠；否则对每个字符取小写——
/// 一个字符可能折成多个（`İ` → `i̇`），所以不能直接用 `to_lowercase()` 拼字符串。
fn fold(text: &str, case_sensitive: bool) -> Vec<(usize, usize, char)> {
    let mut out = Vec::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        if case_sensitive {
            out.push((i, end, c));
        } else {
            for lc in c.to_lowercase() {
                out.push((i, end, lc));
            }
        }
    }
    out
}

/// 扫全表，按行、按列顺序收集命中
pub fn scan(rows: &[SegRow], q: &Query) -> Vec<Hit> {
    let mut hits = Vec::new();
    if q.text.is_empty() {
        return hits;
    }
    for (i, r) in rows.iter().enumerate() {
        if q.scope.includes(Field::Source) {
            for (start, end) in find_in(&r.text, q.text, q.case_sensitive) {
                hits.push(Hit {
                    row: i,
                    field: Field::Source,
                    start,
                    end,
                });
            }
        }
        if q.scope.includes(Field::Target) {
            for (start, end) in find_in(&r.translation, q.text, q.case_sensitive) {
                hits.push(Hit {
                    row: i,
                    field: Field::Target,
                    start,
                    end,
                });
            }
        }
    }
    hits
}

/// 全部替换，返回替换了几处
pub fn replace_all(rows: &mut [SegRow], q: &Query, rep: &str) -> usize {
    let mut n = 0;
    for r in rows.iter_mut() {
        if q.scope.includes(Field::Source) {
            let (s, c) = replace_in(&r.text, q, rep);
            if c > 0 {
                r.text = s;
                n += c;
            }
        }
        if q.scope.includes(Field::Target) {
            let (s, c) = replace_in(&r.translation, q, rep);
            if c > 0 {
                r.translation = s;
                n += c;
            }
        }
    }
    n
}

fn replace_in(text: &str, q: &Query, rep: &str) -> (String, usize) {
    let hits = find_in(text, q.text, q.case_sensitive);
    if hits.is_empty() {
        return (String::new(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (s, e) in &hits {
        out.push_str(&text[last..*s]);
        out.push_str(rep);
        last = *e;
    }
    out.push_str(&text[last..]);
    (out, hits.len())
}

/// 替换一处（按字节区间），越界或区间不合法就返回 false 不动
pub fn replace_at(rows: &mut [SegRow], hit: &Hit, rep: &str) -> bool {
    let Some(r) = rows.get_mut(hit.row) else {
        return false;
    };
    let s = match hit.field {
        Field::Source => &mut r.text,
        Field::Target => &mut r.translation,
    };
    if hit.start > hit.end || hit.end > s.len() || !s.is_char_boundary(hit.start) {
        return false;
    }
    s.replace_range(hit.start..hit.end, rep);
    true
}

/// 查找栏的状态（输入框内容、当前命中、是否只看匹配）
pub struct FindState {
    pub open: bool,
    pub query: String,
    pub replace: String,
    pub scope: Scope,
    pub case_sensitive: bool,
    pub only_matching: bool,
    pub hits: Vec<Hit>,
    /// 当前命中在 `hits` 里的下标
    pub idx: usize,
    /// 下一步要滚到哪一行（界面消费后清掉）
    pub scroll_to: Option<usize>,
    /// 结果过期了（行改过 / 条件改过）
    stale: bool,
    last_sig: (String, Scope, bool),
}

impl Default for FindState {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            replace: String::new(),
            scope: Scope::Both,
            case_sensitive: false,
            only_matching: false,
            hits: Vec::new(),
            idx: 0,
            scroll_to: None,
            stale: true,
            last_sig: (String::new(), Scope::Both, false),
        }
    }
}

impl FindState {
    /// 条件或内容变了才重扫。每帧调一次，代价可以忽略。
    pub fn ensure(&mut self, rows: &[SegRow]) {
        let sig = (self.query.clone(), self.scope, self.case_sensitive);
        if !self.stale && sig == self.last_sig {
            return;
        }
        let query_changed = sig != self.last_sig;
        self.rescan(rows, query_changed);
        // 输入新关键词后直接定位第一处，不必再按 Enter。
        if query_changed && !self.hits.is_empty() {
            self.scroll_to = Some(self.hits[0].row);
        }
    }

    /// 内容改了（编辑、替换、重载）：下一帧重扫
    pub fn mark_stale(&mut self) {
        self.stale = true;
    }

    fn rescan(&mut self, rows: &[SegRow], reset: bool) {
        let q = Query {
            text: &self.query,
            scope: self.scope,
            case_sensitive: self.case_sensitive,
        };
        self.hits = scan(rows, &q);
        self.last_sig = (self.query.clone(), self.scope, self.case_sensitive);
        self.stale = false;
        if self.hits.is_empty() {
            self.idx = 0;
        } else if reset {
            self.idx = 0;
        } else {
            // 改内容不该让光标跳走：留在原来那一行的最近命中上
            self.idx = self.idx.min(self.hits.len() - 1);
        }
    }

    pub fn current(&self) -> Option<&Hit> {
        self.hits.get(self.idx)
    }

    /// 上/下一处，返回要滚到的行号
    pub fn step(&mut self, delta: i32) -> Option<usize> {
        let n = self.hits.len();
        if n == 0 {
            return None;
        }
        if delta >= 0 {
            self.idx = if self.idx + 1 >= n { 0 } else { self.idx + 1 };
        } else {
            self.idx = if self.idx == 0 { n - 1 } else { self.idx - 1 };
        }
        let row = self.hits[self.idx].row;
        self.scroll_to = Some(row);
        Some(row)
    }

    /// 计数文案：`3/12 · 5 句`
    pub fn count_text(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        if self.hits.is_empty() {
            return "无匹配".to_string();
        }
        // 行号去重：同一行里出现三次，算一句里的三处
        let mut last = usize::MAX;
        let mut rows = 0;
        for h in &self.hits {
            if h.row != last {
                rows += 1;
                last = h.row;
            }
        }
        format!("{}/{} · {} 句", self.idx + 1, self.hits.len(), rows)
    }

    /// 只看匹配时要显示哪些行（None = 不过滤）。
    ///
    /// `keep` 是当前有输入焦点的行：它必须留在列表里，否则「只看匹配」下
    /// 边打字边把正在改的那一行变没，会让人瞬间失去焦点。
    pub fn visible(&self, total: usize, keep: Option<usize>) -> Option<Vec<usize>> {
        if !self.only_matching || self.hits.is_empty() {
            return None;
        }
        let mut v: Vec<usize> = Vec::with_capacity(self.hits.len() + 1);
        let mut last = usize::MAX;
        for h in &self.hits {
            if h.row != last {
                v.push(h.row);
                last = h.row;
            }
        }
        if let Some(k) = keep {
            if k < total && v.binary_search(&k).is_err() {
                let at = v.partition_point(|x| *x < k);
                v.insert(at, k);
            }
        }
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str, tr: &str) -> SegRow {
        SegRow {
            start: 0.0,
            end: 1.0,
            text: text.to_string(),
            translation: tr.to_string(),
        }
    }

    fn q<'a>(text: &'a str, scope: Scope, case_sensitive: bool) -> Query<'a> {
        Query {
            text,
            scope,
            case_sensitive,
        }
    }

    #[test]
    fn literal_chars_are_not_metacharacters() {
        // 网页版用正则，`.` 会当通配符；这里必须按字面量
        assert_eq!(find_in("a.b", ".", false).len(), 1);
        assert_eq!(find_in("aXb", ".", false).len(), 0);
        assert_eq!(find_in("f(x)", "(", false).len(), 1);
    }

    #[test]
    fn case_folding_can_be_turned_off() {
        assert_eq!(find_in("Hello hello", "hello", false).len(), 2);
        assert_eq!(find_in("Hello hello", "hello", true).len(), 1);
    }

    #[test]
    fn multibyte_offsets_are_char_safe() {
        let text = "嗯，你好";
        let hits = find_in(text, "嗯，", false);
        assert_eq!(hits, vec![(0, 6)]); // 两个三字节字符
        let mut rows = vec![row(text, "")];
        assert!(replace_at(&mut rows, &Hit {
            row: 0,
            field: Field::Source,
            start: hits[0].0,
            end: hits[0].1
        }, ""));
        assert_eq!(rows[0].text, "你好");
    }

    #[test]
    fn matches_do_not_overlap() {
        // 重叠算两处的话「全部替换」会把同一段替换两遍
        assert_eq!(find_in("aaa", "aa", false).len(), 1);
        assert_eq!(find_in("aaaa", "aa", false).len(), 2);
    }

    #[test]
    fn scope_limits_which_column_is_touched() {
        let mut rows = vec![row("猫", "cat"), row("狗", "dog")];
        let n = replace_all(&mut rows, &q("cat", Scope::Source, false), "X");
        assert_eq!(n, 0, "原文范围不该动译文");
        assert_eq!(rows[0].translation, "cat");
        let n = replace_all(&mut rows, &q("cat", Scope::Target, false), "X");
        assert_eq!(n, 1);
        assert_eq!(rows[0].translation, "X");
        assert_eq!(rows[0].text, "猫");
    }

    #[test]
    fn both_scope_counts_each_occurrence() {
        let rows = vec![row("猫", "猫"), row("猫", "")];
        let hits = scan(&rows, &q("猫", Scope::Both, false));
        assert_eq!(hits.len(), 3);
        // 同一行两列各一处，行号去重后是 2 句
        let st = FindState {
            query: "猫".into(),
            scope: Scope::Both,
            hits,
            ..Default::default()
        };
        assert!(st.count_text().ends_with("2 句"), "{}", st.count_text());
    }

    #[test]
    fn replace_all_returns_count_and_keeps_rest() {
        let mut rows = vec![row("嗯，你好", ""), row("嗯，再见", "")];
        let n = replace_all(&mut rows, &q("嗯，", Scope::Source, false), "");
        assert_eq!(n, 2);
        assert_eq!(rows[0].text, "你好");
        assert_eq!(rows[1].text, "再见");
    }

    #[test]
    fn empty_query_matches_nothing() {
        let rows = vec![row("abc", "")];
        assert!(scan(&rows, &q("", Scope::Both, false)).is_empty());
        // 空查询时也不会把空串插得满屏
        let mut rows2 = rows.clone();
        assert_eq!(replace_all(&mut rows2, &q("", Scope::Both, false), "x"), 0);
        assert_eq!(rows2[0].text, "abc");
    }

    #[test]
    fn stale_scan_follows_content_changes() {
        let mut rows = vec![row("a", ""), row("a", "")];
        let mut st = FindState {
            query: "a".into(),
            ..Default::default()
        };
        st.ensure(&rows);
        assert_eq!(st.hits.len(), 2);
        // 内容变了但没标脏：不该重扫（每帧都扫几百行没必要）
        rows[1].text = "b".into();
        st.ensure(&rows);
        assert_eq!(st.hits.len(), 2);
        st.mark_stale();
        st.ensure(&rows);
        assert_eq!(st.hits.len(), 1);
    }

    #[test]
    fn changing_query_resets_cursor_but_editing_does_not() {
        let rows = vec![row("a", ""), row("a", "")];
        let mut st = FindState {
            query: "a".into(),
            ..Default::default()
        };
        st.ensure(&rows);
        st.step(1);
        assert_eq!(st.idx, 1);
        st.mark_stale();
        st.ensure(&rows);
        assert_eq!(st.idx, 1, "改内容不该让当前命中跳回第一处");
        st.query = "b".into();
        st.ensure(&rows);
        assert_eq!(st.idx, 0);
        assert!(st.hits.is_empty());
    }

    #[test]
    fn punctuation_modes_preserve_decimal_points_and_respect_scope() {
        let mut rows = vec![row("3.14，你好。！", "3.14, Hi!?")];
        assert_eq!(strip_punctuation(&mut rows, Scope::Source, Punctuation::Period), 1);
        assert_eq!(rows[0].text, "3.14，你好！");
        assert_eq!(rows[0].translation, "3.14, Hi!?");

        assert_eq!(strip_punctuation(&mut rows, Scope::Both, Punctuation::Common), 5);
        assert_eq!(rows[0].text, "3.14你好");
        assert_eq!(rows[0].translation, "3.14 Hi");
    }

    #[test]
    fn new_query_locations_first_hit_without_pressing_enter() {
        let rows = vec![row("first", ""), row("target", "")];
        let mut st = FindState::default();
        st.query = "target".into();
        st.ensure(&rows);
        assert_eq!(st.current().unwrap().row, 1);
        assert_eq!(st.scroll_to, Some(1));
    }

    #[test]
    fn step_wraps_around() {
        let rows = vec![row("a", ""), row("a", ""), row("a", "")];
        let mut st = FindState {
            query: "a".into(),
            ..Default::default()
        };
        st.ensure(&rows);
        st.step(1);
        st.step(1);
        assert_eq!(st.current().unwrap().row, 2);
        st.step(1);
        assert_eq!(st.current().unwrap().row, 0, "到底了绕回第一处");
        st.step(-1);
        assert_eq!(st.current().unwrap().row, 2, "往上也一样");
        assert_eq!(st.scroll_to, Some(2));
    }

    #[test]
    fn only_matching_keeps_the_row_being_edited() {
        let rows = vec![row("a", ""), row("b", ""), row("c", "")];
        let st = FindState {
            query: "b".into(),
            only_matching: true,
            hits: scan(&rows, &q("b", Scope::Source, false)),
            ..Default::default()
        };
        assert_eq!(st.visible(3, None), Some(vec![1]));
        // 正在第 0 行敲字，虽然它不匹配，也得留着——不然光标底下那行会消失
        assert_eq!(st.visible(3, Some(0)), Some(vec![0, 1]));
        // 关掉过滤就返回 None（表示不过滤，调用方按原下标画）
        let off = FindState {
            only_matching: false,
            ..Default::default()
        };
        assert_eq!(off.visible(3, None), None);
    }

    #[test]
    fn folding_quirks_do_not_panic_or_lie() {
        // 折叠不是「规范化」：ß 折不成 ss，İ 折成 i + 组合点。
        // 这两条是事实，写下来免得以后有人以为查不到是 bug。
        assert_eq!(find_in("Straße", "STRASSE", false).len(), 0);
        assert_eq!(find_in("İstanbul", "istanbul", false).len(), 0);
        // 同一段文字两边用同样规则折叠，仍然查得到
        assert_eq!(find_in("İstanbul", "İstanbul", false).len(), 1);
        // 折叠后长度会变（1 → 2），最容易在这里越界
        assert_eq!(find_in("a", "abcdef", false).len(), 0);
        assert_eq!(find_in("", "a", false).len(), 0);
    }
}
