//! 用户偏好：跨次启动要记住的几项选择（存盘格式、内容类型……）。
//!
//! 存在 session_dir()（<程序根>\work\ui）下的 prefs.txt，一行一个 `key=value`。
//! 不写成 JSON：这里只有几个短字符串，人眼一看就懂、坏行跳过就行，
//! 为几百字节去引序列化库不划算（和 `positions.rs` 的取舍一致）。
//!
//! 读文件失败、行格式不对，都当「没设置过」——一个偏好文件不该让播放器起不来。
use std::collections::BTreeMap;
use std::path::PathBuf;

/// 偏好存储
#[derive(Debug, Default)]
pub struct Prefs {
    path: PathBuf,
    map: BTreeMap<String, String>,
}

impl Prefs {
    /// 打开默认位置的偏好（session_dir() 下的 prefs.txt）
    pub fn load_default() -> Prefs {
        Prefs::open(default_path())
    }

    /// 打开指定路径
    pub fn open(path: PathBuf) -> Prefs {
        let mut p = Prefs {
            path,
            map: BTreeMap::new(),
        };
        p.read();
        p
    }

    fn read(&mut self) {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        for line in text.lines() {
            let line = line.trim();
            // 注释和空行放过
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let (k, v) = (k.trim(), v.trim());
                if !k.is_empty() {
                    self.map.insert(k.to_string(), v.to_string());
                }
            }
        }
    }

    /// 取一项（没设置过就是 None）
    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(|s| s.as_str())
    }

    /// 取一项，没设置过时返回 `fallback`
    pub fn get_or<'a>(&'a self, key: &str, fallback: &'a str) -> &'a str {
        self.get(key).unwrap_or(fallback)
    }

    /// 记一项（不落盘，别处改动一起攒着写）
    pub fn set(&mut self, key: &str, value: &str) {
        if key.is_empty() || key.contains('=') {
            return;
        }
        // 值里的换行会把一行拆成两行，读回来就全乱了：压成空格
        let clean: String = value
            .chars()
            .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
            .collect();
        self.map.insert(key.to_string(), clean.trim().to_string());
    }

    /// 落盘
    pub fn save(&self) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        let mut out = String::from("# SubPlayer偏好（一行一项，可手工改）\n");
        for (k, v) in &self.map {
            out.push_str(&format!("{k}={v}\n"));
        }
        let _ = crate::io_util::write_atomic(&self.path, out.as_bytes());
    }
}

/// 默认位置：`<程序根>\work\ui\prefs.txt`
///
/// 会话态跟着安装目录（卸载即清）；直播列表这类跨版本要留的仍在 `%APPDATA%`。
pub fn default_path() -> PathBuf {
    crate::appenv::session_dir().join("prefs.txt")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("subtrans_prefs_test_{tag}_{}.txt", std::process::id()));
        p
    }

    #[test]
    fn saves_and_reads_back() {
        let path = tmp_path("basic");
        let _ = std::fs::remove_file(&path);
        let mut p = Prefs::open(path.clone());
        p.set("save_fmt", "vtt");
        p.set("save_kind", "target");
        p.save();

        let q = Prefs::open(path.clone());
        assert_eq!(q.get("save_fmt"), Some("vtt"));
        assert_eq!(q.get_or("save_kind", "bilingual"), "target");
        assert_eq!(q.get_or("missing", "ass"), "ass");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_is_empty() {
        let p = Prefs::open(tmp_path("missing"));
        assert!(p.get("save_fmt").is_none());
    }

    #[test]
    fn skips_junk_lines_and_comments() {
        let path = tmp_path("junk");
        std::fs::write(&path, b"# comment\nno-equals-here\n\n=novalue\nsave_fmt = srt \n").unwrap();
        let p = Prefs::open(path.clone());
        assert_eq!(p.get("save_fmt"), Some("srt"), "等号两边空白要吃掉");
        assert_eq!(p.get(""), None);
        assert_eq!(p.get("no-equals-here"), None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn newline_in_value_cannot_break_the_file() {
        // 写进去换行的话，读回来会多出一行假条目；必须压平
        let path = tmp_path("newline");
        let mut p = Prefs::open(path.clone());
        p.set("save_fmt", "ass\nsave_kind=source");
        p.save();
        let q = Prefs::open(path.clone());
        assert_eq!(q.get("save_fmt"), Some("ass save_kind=source"));
        assert!(q.get("save_kind").is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn keys_are_sorted_so_the_file_is_stable() {
        // 内容稳定才好用 git diff / 手工对比
        let path = tmp_path("sorted");
        let mut p = Prefs::open(path.clone());
        p.set("z", "1");
        p.set("a", "2");
        p.save();
        let text = std::fs::read_to_string(&path).unwrap();
        let keys: Vec<&str> = text
            .lines()
            .filter(|l| l.contains('='))
            .map(|l| l.split('=').next().unwrap())
            .collect();
        assert_eq!(keys, vec!["a", "z"]);
        let _ = std::fs::remove_file(&path);
    }
}
