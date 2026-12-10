//! 直播列表：地址、名字、开播状态、是否开播时自动录制。
//!
//! 存在 session_dir()（<程序根>\work\ui）下的 `live.txt`，一行一条，制表符分隔：
//!
//! ```text
//! # SubPlayer 直播列表（一行一条：地址 \t 自动录制 0/1 \t 名字）
//! https://live.douyin.com/123456	1	某某的直播
//! ```
//!
//! 为什么不用 prefs 的 `key=value`：这是「一组可变长的条目」，塞进单键值里
//! 要么转义要么压成一行，读出错很难看出来。单独一个文件反而好手工改。
//! `live: Option<bool>` 只是本次运行的探测结果，不落盘——开播状态每 30 秒就会
//! 变一次，写进文件只会让文件在磁盘上无谓地抖动。

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveEntry {
    pub url: String,
    /// 房间标题（解析到过就有；探测时顺带更新）
    pub name: String,
    /// 开播时自动录制
    pub auto_record: bool,
    /// 最近一次探测：`None` 还没探过，`Some(true)` 在播，`Some(false)` 没播
    pub live: Option<bool>,
    /// 探测失败的原因（网络、房间不存在等）；空串表示没有异常
    pub note: String,
    /// 后端正在录这一场
    pub recording: bool,
}

pub struct LiveList {
    pub entries: Vec<LiveEntry>,
    path: PathBuf,
}

/// 默认位置：`<程序根>\work\ui\live.txt`
///
/// 跟会话态同一个目录：装在哪就在哪，卸载即清。装完是全新状态
/// （用户确认过：重装后直播地址要重新加）。
pub fn default_path() -> PathBuf {
    crate::appenv::session_dir().join("live.txt")
}

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

impl LiveList {
    pub fn load_default() -> Self {
        LiveList::open(default_path())
    }

    pub fn open(path: PathBuf) -> Self {
        let mut list = LiveList {
            entries: Vec::new(),
            path,
        };
        list.read();
        list
    }

    fn read(&mut self) {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        for line in text.lines() {
            let line = line.trim_end();
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let url = parts.next().unwrap_or("").trim().to_string();
            if url.is_empty() {
                continue;
            }
            let auto = parts
                .next()
                .map(|v| v.trim() == "1" || v.trim() == "true")
                .unwrap_or(false);
            let name = parts.next().unwrap_or("").trim().to_string();
            if self.entries.iter().any(|e| e.url == url) {
                continue; // 手工改文件撞了重复地址：留第一条
            }
            self.entries.push(LiveEntry {
                url,
                name,
                auto_record: auto,
                ..LiveEntry::default()
            });
        }
    }

    /// 落盘（先写临时文件再改名，写到一半断电不会留下半个文件）
    pub fn save(&self) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        let mut out = String::from("# SubPlayer 直播列表（一行一条：地址 \t 自动录制 0/1 \t 名字）\n");
        for e in &self.entries {
            out.push_str(&format!(
                "{}\t{}\t{}\n",
                clean(&e.url),
                if e.auto_record { 1 } else { 0 },
                clean(&e.name)
            ));
        }
        let _ = crate::io_util::write_atomic(&self.path, out.as_bytes());
    }

    /// 加一条（已存在就置顶并更新名字），返回它的下标
    pub fn add(&mut self, url: &str, name: &str) -> Option<usize> {
        let url = clean(url).trim().to_string();
        if url.is_empty() {
            return None;
        }
        let name = clean(name).trim().to_string();
        let idx = match self.entries.iter().position(|e| e.url == url) {
            Some(i) => {
                let mut e = self.entries.remove(i);
                if !name.is_empty() {
                    e.name = name;
                }
                self.entries.insert(0, e);
                0
            }
            None => {
                self.entries.insert(
                    0,
                    LiveEntry {
                        url,
                        name,
                        ..LiveEntry::default()
                    },
                );
                0
            }
        };
        self.save();
        Some(idx)
    }

    pub fn remove(&mut self, index: usize) -> Option<LiveEntry> {
        if index >= self.entries.len() {
            return None;
        }
        let e = self.entries.remove(index);
        self.save();
        Some(e)
    }

    pub fn set_auto(&mut self, index: usize, on: bool) {
        if let Some(e) = self.entries.get_mut(index) {
            e.auto_record = on;
            self.save();
        }
    }

    pub fn urls(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.url.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "subtrans_live_test_{tag}_{}.txt",
            std::process::id()
        ));
        p
    }

    #[test]
    fn add_saves_and_reads_back() {
        let path = tmp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        let mut l = LiveList::open(path.clone());
        assert_eq!(l.add("https://live.douyin.com/1", "阿甲"), Some(0));
        l.set_auto(0, true);
        l.add("https://live.douyin.com/2", "阿乙");

        let again = LiveList::open(path.clone());
        assert_eq!(again.entries.len(), 2);
        assert_eq!(again.entries[0].url, "https://live.douyin.com/2");
        assert_eq!(again.entries[1].name, "阿甲");
        assert!(again.entries[1].auto_record);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn adding_an_existing_url_moves_it_to_the_top() {
        let path = tmp_path("dedup");
        let _ = std::fs::remove_file(&path);
        let mut l = LiveList::open(path.clone());
        l.add("a", "");
        l.add("b", "");
        assert_eq!(l.add("a", "新名字"), Some(0));
        assert_eq!(l.entries.len(), 2);
        assert_eq!(l.entries[0].name, "新名字");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn junk_lines_are_ignored() {
        let path = tmp_path("junk");
        std::fs::write(
            &path,
            b"# comment\n\n\t1\tno url\nhttps://live.douyin.com/9\t0\t\n",
        )
        .unwrap();
        let l = LiveList::open(path.clone());
        assert_eq!(l.entries.len(), 1);
        assert_eq!(l.entries[0].url, "https://live.douyin.com/9");
        assert!(!l.entries[0].auto_record);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn remove_and_auto_flag_persist() {
        let path = tmp_path("remove");
        let _ = std::fs::remove_file(&path);
        let mut l = LiveList::open(path.clone());
        l.add("u1", "一");
        l.add("u2", "二");
        assert_eq!(l.remove(0).unwrap().url, "u2");
        l.set_auto(0, true);
        let again = LiveList::open(path.clone());
        assert_eq!(again.entries.len(), 1);
        assert_eq!(again.entries[0].url, "u1");
        assert!(again.entries[0].auto_record);
        let _ = std::fs::remove_file(&path);
    }
}
