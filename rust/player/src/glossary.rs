//! 术语表（界面侧）：一份全局表 + 一份本片表。
//!
//! 真正把术语注入提示词的是后端（`app/glossary.py`），读取顺序和这里一致：
//! 先全局（`%APPDATA%\SubPlayer\glossary.tsv`），再本片（和媒体同目录的
//! `<同名>.glossary.tsv`，其次该目录的 `subplayer.glossary.tsv`），
//! 出现同一个原词时本片那份说了算。
//!
//! 全局表让「人名、作品名」这类跨片通用的写法只维护一份；本片表放这部片子
//! 独有的叫法。两边都在界面里按表格改，改完立刻写盘——翻译侧下一批就读得到。

use std::path::{Path, PathBuf};

/// 整个目录共用的术语表文件名（和后端 `DIR_NAME` 一致）
pub const DIR_NAME: &str = "subplayer.glossary.tsv";
/// 全局表所在目录与文件名（和后端 `APP_DIR` / `GLOBAL_NAME` 一致）
pub const APP_DIR: &str = "SubPlayer";
pub const GLOBAL_NAME: &str = "glossary.tsv";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub src: String,
    pub dst: String,
}

/// 全局表路径：Windows 落在 `%APPDATA%\SubPlayer\glossary.tsv`，
/// 其它平台落到 `~/.config/SubPlayer/glossary.tsv`（后端同一条规则）。
pub fn global_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    base.join(APP_DIR).join(GLOBAL_NAME)
}

/// 本片候选文件：同名（去扩展名）→ 带扩展名全名 → 目录级。顺序同后端。
pub fn candidates(media: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Some(dir) = media.parent() else {
        return out;
    };
    if let Some(stem) = media.file_stem() {
        out.push(dir.join(format!("{}.glossary.tsv", stem.to_string_lossy())));
    }
    if let Some(name) = media.file_name() {
        out.push(dir.join(format!("{}.glossary.tsv", name.to_string_lossy())));
    }
    out.push(dir.join(DIR_NAME));
    out
}

/// 新建时写哪个：和片子同名那个，用户对着视频能找到
pub fn default_path(media: &Path) -> Option<PathBuf> {
    candidates(media).into_iter().next()
}

/// 拆一行，规则与 Python 侧 `_split_line` 一致
fn split_line(line: &str) -> Option<(String, String)> {
    let text = line.trim();
    if text.is_empty() || text.starts_with('#') {
        return None;
    }
    for sep in ['\t', '=', '，', ','] {
        if let Some(i) = text.find(sep) {
            let src = text[..i].trim().to_string();
            let dst = text[i + sep.len_utf8()..].trim().to_string();
            if src.is_empty() || dst.is_empty() {
                return None;
            }
            return Some((src, dst));
        }
    }
    // 只有一列：没有译法，等同注释
    None
}

/// 解析正文：原词重复时后写的覆盖先写的，顺序按首次出现
pub fn parse(text: &str) -> Vec<Entry> {
    let mut order: Vec<String> = Vec::new();
    let mut map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for line in text.lines() {
        let Some((src, dst)) = split_line(line) else {
            continue;
        };
        if !map.contains_key(&src) {
            order.push(src.clone());
        }
        map.insert(src, dst);
    }
    order
        .into_iter()
        .map(|src| {
            let dst = map.get(&src).cloned().unwrap_or_default();
            Entry { src, dst }
        })
        .collect()
}

/// 写回文件的内容：一行一条，Tab 分隔，用不到的注释不写
pub fn render(entries: &[Entry]) -> String {
    let mut out = String::new();
    for e in entries {
        if e.src.trim().is_empty() {
            continue;
        }
        out.push_str(e.src.trim());
        out.push('\t');
        out.push_str(e.dst.trim());
        out.push('\n');
    }
    out
}

/// 当前在编哪一份
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Scope {
    #[default]
    Local,
    Global,
}

/// 一份表：条目 + 它会落地到哪
#[derive(Default)]
pub struct Sheet {
    /// 实际读到的文件（按候选顺序命中的那个）；还没建时为 None
    pub path: Option<PathBuf>,
    /// 写入目标（编辑后写这里）
    pub want: Option<PathBuf>,
    pub entries: Vec<Entry>,
    pub error: Option<String>,
}

impl Sheet {
    /// 按候选读：命中第一个存在的文件；都没建就记下要新建谁
    fn read(candidates: Vec<PathBuf>) -> Sheet {
        for p in candidates {
            if !p.is_file() {
                continue;
            }
            match std::fs::read(&p) {
                Ok(bytes) => {
                    // 后端还能吃 GBK；这里只认 UTF-8，认不出就明说，别显示 0 条骗人
                    match String::from_utf8(bytes) {
                        Ok(t) => {
                            let text = t.trim_start_matches('\u{feff}').to_string();
                            let entries = parse(&text);
                            return Sheet {
                                want: Some(p.clone()),
                                path: Some(p),
                                entries,
                                error: None,
                            };
                        }
                        Err(_) => {
                            return Sheet {
                                want: Some(p.clone()),
                                path: Some(p),
                                entries: Vec::new(),
                                error: Some("这个文件不是 UTF-8 编码，另存为 UTF-8 再打开".into()),
                            }
                        }
                    }
                }
                Err(e) => {
                    return Sheet {
                        want: Some(p.clone()),
                        path: Some(p),
                        entries: Vec::new(),
                        error: Some(format!("读不出来：{e}")),
                    }
                }
            }
        }
        Sheet {
            want: None,
            path: None,
            entries: Vec::new(),
            error: None,
        }
    }

    /// 整份写回；目录不存在就建。返回错误信息
    fn write(&mut self) -> Option<String> {
        let Some(path) = self.want.clone().or_else(|| self.path.clone()) else {
            let msg = "没有可写入的位置".to_string();
            self.error = Some(msg.clone());
            return Some(msg);
        };
        if let Some(dir) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                let msg = format!("建不了目录：{e}");
                self.error = Some(msg.clone());
                return Some(msg);
            }
        }
        match std::fs::write(&path, render(&self.entries).as_bytes()) {
            Ok(()) => {
                self.path = Some(path);
                self.error = None;
                None
            }
            Err(e) => {
                let msg = format!("写不进去：{e}");
                self.error = Some(msg.clone());
                Some(msg)
            }
        }
    }

    /// 面板上显示的名字
    pub fn label(&self) -> String {
        let p = self.path.clone().or_else(|| self.want.clone());
        p.and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_default()
    }

    /// 还没建（第一次编辑才落盘）
    pub fn missing(&self) -> bool {
        self.path.is_none()
    }
}

/// 面板状态：跟随当前媒体，另加一份与媒体无关的全局表
#[derive(Default)]
pub struct Panel {
    pub open: bool,
    /// 这份状态照着谁读的：媒体或字幕路径，变了才重读本片表
    pub target: String,
    pub scope: Scope,
    pub local: Sheet,
    pub global: Sheet,
    /// 正在编辑的格子：(行, 0=原词 1=译法)。单击只选中，双击才进来
    pub editing: Option<(usize, u8)>,
    /// 开始编辑的时刻（egui 时间轴秒）：刚进来的那几帧不判「点走别处」，
    /// 否则开启编辑的那一下鼠标抬起就能把编辑态当场关掉
    pub edit_at: Option<f64>,
    pub sel: Option<usize>,
    /// 同一行 0.45 秒内第二次单击当成双击（和字幕表同一套手感）
    pub last_click: Option<(usize, f64)>,
    /// 全局表是否已经读过一次。全局表不能每帧重读——界面上刚加的行
    /// 会在一帧之后被磁盘上的旧内容冲掉，表现成「点了加一行没反应」
    pub synced: bool,
}

impl Panel {
    /// 换片子/换字幕时重读本片表；全局表只在第一次进来时读一次，
    /// 之后靠「重新载入」按钮或切媒体时再同步。
    pub fn sync(&mut self, target: Option<&str>) {
        if !self.synced {
            self.synced = true;
            self.reload_global();
        }
        let want = target.unwrap_or("");
        if want == self.target {
            return;
        }
        self.target = want.to_string();
        self.reset_local();
        self.scope = Scope::Local;
        self.editing = None;
        self.edit_at = None;
        self.sel = None;
    }

    fn reload_global(&mut self) {
        let path = global_path();
        let mut sheet = Sheet::read(vec![path.clone()]);
        if sheet.want.is_none() {
            sheet.want = Some(path);
        }
        self.global = sheet;
    }

    fn reset_local(&mut self) {
        if self.target.is_empty() {
            self.local = Sheet::default();
            return;
        }
        let mut sheet = Sheet::read(candidates(Path::new(&self.target)));
        if sheet.want.is_none() {
            sheet.want = default_path(Path::new(&self.target));
        }
        self.local = sheet;
    }

    /// 重新读当前这一份（丢掉界面改动）
    pub fn reload(&mut self) {
        match self.scope {
            Scope::Global => self.reload_global(),
            Scope::Local => self.reset_local(),
        }
    }

    pub fn sheet(&self) -> &Sheet {
        match self.scope {
            Scope::Global => &self.global,
            Scope::Local => &self.local,
        }
    }

    pub fn sheet_mut(&mut self) -> &mut Sheet {
        match self.scope {
            Scope::Global => &mut self.global,
            Scope::Local => &mut self.local,
        }
    }

    /// 两份表合起来实际生效多少条（同名算一条）
    pub fn merged_len(&self) -> usize {
        let mut seen: Vec<&str> = Vec::new();
        for e in self.global.entries.iter().chain(self.local.entries.iter()) {
            if e.src.trim().is_empty() || seen.contains(&e.src.as_str()) {
                continue;
            }
            seen.push(&e.src);
        }
        seen.len()
    }

    /// 当前这份表的条数（测试和工具栏 chip 共用）
    #[allow(dead_code)]
    pub fn entries_len(&self) -> usize {
        self.sheet().entries.len()
    }

    /// 末尾加一条空行并保存
    pub fn add_row(&mut self) {
        self.sheet_mut().entries.push(Entry {
            src: String::new(),
            dst: String::new(),
        });
        self.save();
    }

    /// 删掉第 i 条并保存
    pub fn delete_row(&mut self, i: usize) {
        let len = {
            let sheet = self.sheet_mut();
            if i >= sheet.entries.len() {
                return;
            }
            sheet.entries.remove(i);
            sheet.entries.len()
        };
        if self.sel.is_some_and(|s| s >= len) {
            self.sel = len.checked_sub(1);
        }
        self.editing = None;
        self.save();
    }

    /// 改动即写盘：TSV 就几十行，不值得再点一次保存
    pub fn save(&mut self) {
        self.sheet_mut().write();
    }

    /// 当前这份的说明文字（未建时是「还没有这个文件」）
    pub fn hint(&self) -> String {
        let sheet = self.sheet();
        if let Some(e) = sheet.error.clone() {
            return e;
        }
        if sheet.missing() {
            return "还没有文件；第一次编辑就会建出来".to_string();
        }
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tab_and_other_separators() {
        let text = "アニメ\t动画片\n# 注释\nミカ = 米卡\n空行下面\n\n直人，直人\nLuffy,lufy\n只有一列\n";
        let got = parse(text);
        assert_eq!(
            got,
            vec![
                Entry { src: "アニメ".into(), dst: "动画片".into() },
                Entry { src: "ミカ".into(), dst: "米卡".into() },
                Entry { src: "直人".into(), dst: "直人".into() },
                Entry { src: "Luffy".into(), dst: "lufy".into() },
            ]
        );
    }

    #[test]
    fn later_entry_overrides_but_keeps_position() {
        let got = parse("A\t1\nB\t2\nA\t3\n");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], Entry { src: "A".into(), dst: "3".into() });
        assert_eq!(got[1], Entry { src: "B".into(), dst: "2".into() });
    }

    #[test]
    fn render_round_trips_through_parse() {
        let entries = vec![
            Entry { src: "ミカ".into(), dst: "米卡".into() },
            Entry { src: "アニメ".into(), dst: "动画片".into() },
        ];
        assert_eq!(parse(&render(&entries)), entries);
    }

    #[test]
    fn candidates_put_video_name_first() {
        let c = candidates(Path::new(r"D:\片\ja.mkv"));
        assert_eq!(c.len(), 3);
        assert!(c[0].ends_with("ja.glossary.tsv"));
        assert!(c[1].ends_with("ja.mkv.glossary.tsv"));
        assert!(c[2].ends_with("subplayer.glossary.tsv"));
    }

    #[test]
    fn global_path_sits_under_app_dir() {
        let p = global_path();
        assert!(p.ends_with(Path::new(APP_DIR).join(GLOBAL_NAME)));
    }

    #[test]
    fn edit_and_save_local_table() {
        let dir = std::env::temp_dir().join(format!("sub_glossary_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let media = dir.join("clip.mkv");
        std::fs::write(&media, b"x").unwrap();

        let mut panel = Panel::default();
        panel.sync(Some(media.to_string_lossy().as_ref()));
        assert!(panel.local.entries.is_empty());
        assert_eq!(panel.local.label(), "clip.glossary.tsv");

        panel.add_row();
        panel.local.entries[0] = Entry { src: "アニメ".into(), dst: "动画片".into() };
        panel.save();
        assert!(panel.local.error.is_none(), "{:?}", panel.local.error);
        assert!(dir.join("clip.glossary.tsv").is_file());

        // 重新 sync 一份新面板，能从磁盘读回来
        let mut again = Panel::default();
        again.sync(Some(media.to_string_lossy().as_ref()));
        assert_eq!(again.local.entries, panel.local.entries);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn delete_row_saves_and_clamps_selection() {
        let dir = std::env::temp_dir().join(format!("sub_glossary_del_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let media = dir.join("a.mkv");
        std::fs::write(&media, b"x").unwrap();
        std::fs::write(dir.join("a.glossary.tsv"), "A\t1\nB\t2\n").unwrap();

        let mut panel = Panel::default();
        panel.sync(Some(media.to_string_lossy().as_ref()));
        assert_eq!(panel.entries_len(), 2);
        panel.sel = Some(1);
        panel.delete_row(1);
        assert_eq!(panel.sheet().entries, vec![Entry { src: "A".into(), dst: "1".into() }]);
        assert_eq!(panel.sel, Some(0), "选中行要跟着收回来");
        let text = std::fs::read_to_string(dir.join("a.glossary.tsv")).unwrap();
        assert_eq!(text, "A\t1\n");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn merged_len_counts_each_source_once() {
        let mut panel = Panel::default();
        panel.global.entries = vec![
            Entry { src: "ミカ".into(), dst: "米卡".into() },
            Entry { src: "アニメ".into(), dst: "动画片".into() },
        ];
        panel.local.entries = vec![
            Entry { src: "アニメ".into(), dst: "动画".into() },
            Entry { src: "直人".into(), dst: "直人".into() },
        ];
        assert_eq!(panel.merged_len(), 3);
    }

    #[test]
    fn switching_target_reloads_and_empty_target_clears() {
        let dir = std::env::temp_dir().join(format!("sub_glossary_sw_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.mkv");
        let b = dir.join("b.mkv");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        std::fs::write(dir.join("a.glossary.tsv"), "X\t1\n").unwrap();

        let mut panel = Panel::default();
        panel.sync(Some(a.to_string_lossy().as_ref()));
        assert_eq!(panel.local.entries.len(), 1);
        panel.sync(Some(b.to_string_lossy().as_ref()));
        assert!(panel.local.entries.is_empty());
        panel.sync(None);
        assert!(panel.target.is_empty() && panel.local.entries.is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }
}
