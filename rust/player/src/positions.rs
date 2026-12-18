//! 断点记忆：记住每个片子看到哪儿了，下次打开直接续播。
//!
//! 存在 session_dir()（<程序根>\work\ui）下的 `positions.json`，
//! 不写进项目里——播放器是给别人也能用的工具，播放记录属于用户。
//!
//! 键怎么定：
//! - 独立播放：媒体的绝对路径（同一个片子永远认得）
//! - 工作台模式：`job:<任务id>`
//!
//! 记不准的两件事要躲开：
//! - 快进到片尾（剩不到 10 秒）就别记了，否则下次一打开就「播完了」
//! - 才看了几秒就别记了，否则总跳回开头更烦人
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 至少看够这么多秒才值得记
const MIN_POS: f64 = 5.0;
/// 距离片尾不足这么多秒就不记（视为看完了）
const TAIL_GUARD: f64 = 10.0;
/// 存多久算过期（秒）——30 天
const MAX_AGE: f64 = 30.0 * 24.0 * 3600.0;

/// 一条记录
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    /// 播放位置（秒）
    pub pos: f64,
    /// 总时长（秒），用来判断是不是看到片尾了
    pub duration: f64,
    /// 记录时刻（Unix 秒）
    pub at: f64,
}

/// 断点存储
#[derive(Debug, Default)]
pub struct Positions {
    path: PathBuf,
    entries: HashMap<String, Entry>,
}

impl Positions {
    /// 打开（并读取）存储。文件不存在或坏了都当空的，不报错。
    pub fn load_default() -> Positions {
        Positions::open(default_path())
    }

    /// 打开指定路径的存储
    pub fn open(path: PathBuf) -> Positions {
        let mut p = Positions {
            path,
            entries: HashMap::new(),
        };
        p.read();
        p
    }

    fn read(&mut self) {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        // 自己写的 JSON，格式坏了就当没有——不该因为一个存档文件不让播放器启动
        for (k, v) in serde_json_lite::parse(&text) {
            if let Some(e) = v.as_entry() {
                self.entries.insert(k, e);
            }
        }
    }

    /// 取某个键的记录（过期的不给）
    pub fn get(&self, key: &str) -> Option<Entry> {
        let e = *self.entries.get(key)?;
        let age = now() - e.at;
        // age 为负只可能是时钟/取整的小抖动，不当成过期
        if age > MAX_AGE {
            return None;
        }
        Some(e)
    }

    /// 记一条
    pub fn set(&mut self, key: &str, pos: f64, duration: f64) {
        if !pos.is_finite() || pos < MIN_POS {
            return;
        }
        // 看到片尾了就别记了
        if duration > 0.0 && pos > duration - TAIL_GUARD {
            self.entries.remove(key);
            return;
        }
        self.entries.insert(
            key.to_string(),
            Entry {
                pos,
                duration,
                at: now(),
            },
        );
    }

    /// 忘掉一个键（比如用户手动从头开始看）
    pub fn forget(&mut self, key: &str) {
        self.entries.remove(key);
    }

    /// 最近一次播放的本地视频（跳过 `job:` 任务键、过期项、非视频、
    /// 以及已经不在磁盘上的文件）。启动时「接着看上次那个片子」用它。
    pub fn latest_file(&self) -> Option<PathBuf> {
        let now = now();
        self.entries
            .iter()
            .filter(|(k, e)| !k.starts_with("job:") && now - e.at <= MAX_AGE)
            .filter(|(k, _)| is_video(Path::new(k.as_str())))
            .max_by(|a, b| a.1.at.total_cmp(&b.1.at))
            .map(|(k, _)| PathBuf::from(k))
            .filter(|p| p.is_file())
    }

    /// 落盘
    pub fn save(&self) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        let mut out = String::from("{\n");
        let mut first = true;
        // 按键排序，文件内容稳定，方便手工查看/对比
        let mut keys: Vec<&String> = self.entries.keys().collect();
        keys.sort();
        for k in keys {
            let e = self.entries[k];
            if !first {
                out.push_str(",\n");
            }
            first = false;
            out.push_str(&format!(
                "  {}: {{\"pos\": {:.2}, \"duration\": {:.2}, \"at\": {:.3}}}",
                serde_json_lite::quote(k),
                e.pos,
                e.duration,
                e.at
            ));
        }
        out.push_str("\n}\n");
        let _ = crate::io_util::write_atomic(&self.path, out.as_bytes());
    }

    /// 是否为空（给测试用）
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// 独立播放的键：媒体的绝对路径
pub fn media_key(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

/// 启动恢复时只认视频：转写中断留下的 wav 也是断点记录，却不是"上次看的片子"。
pub fn is_video(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "mp4" | "mkv" | "avi" | "mov" | "flv" | "ts" | "webm" | "wmv" | "m4v" | "mpg" | "mpeg" | "rmvb" | "3gp"
    )
}

/// 工作台模式的键：任务 id
pub fn job_key(job_id: &str) -> String {
    format!("job:{job_id}")
}

/// 存储文件的位置：`<程序根>\work\ui\positions.json`
///
/// 跟着安装目录走（卸载即清），不再放 `%APPDATA%`：装完应该是全新状态。
pub fn default_path() -> PathBuf {
    crate::appenv::session_dir().join("positions.json")
}

/// 当前 Unix 时间（秒）
fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 极简 JSON：只认我们自己写出来的那种格式。
///
/// 不引 serde——这是个几百字节的存档文件，为此拖一个序列化库不划算。
mod serde_json_lite {
    /// 顶层：对象，值是对象
    pub fn parse(text: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        let mut rest = text.trim();
        if !rest.starts_with('{') {
            return out;
        }
        rest = &rest[1..];
        loop {
            rest = rest.trim_start();
            if rest.starts_with('}') || rest.is_empty() {
                break;
            }
            if !rest.starts_with('"') {
                break;
            }
            let Some((key, r)) = read_string(rest) else {
                break;
            };
            rest = r.trim_start();
            if !rest.starts_with(':') {
                break;
            }
            rest = rest[1..].trim_start();
            let Some((val, r)) = read_object(rest) else {
                break;
            };
            rest = r.trim_start();
            if rest.starts_with(',') {
                rest = &rest[1..];
            }
            out.push((key, Value(val)));
        }
        out
    }

    /// 读一个对象字面量，返回里面的字段
    fn read_object(s: &str) -> Option<(Vec<(String, f64)>, &str)> {
        if !s.starts_with('{') {
            return None;
        }
        let mut rest = &s[1..];
        let mut fields = Vec::new();
        loop {
            rest = rest.trim_start();
            if rest.starts_with('}') {
                return Some((fields, &rest[1..]));
            }
            if rest.is_empty() {
                return None;
            }
            if !rest.starts_with('"') {
                return None;
            }
            let (key, r) = read_string(rest)?;
            rest = r.trim_start();
            if !rest.starts_with(':') {
                return None;
            }
            rest = rest[1..].trim_start();
            let num_end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.' || c == 'e' || c == '+'))
                .unwrap_or(rest.len());
            let num: f64 = rest[..num_end].parse().ok()?;
            rest = &rest[num_end..];
            rest = rest.trim_start();
            if rest.starts_with(',') {
                rest = &rest[1..];
            }
            fields.push((key, num));
        }
    }

    /// 读一个字符串字面量
    fn read_string(s: &str) -> Option<(String, &str)> {
        let mut out = String::new();
        let mut chars = s.char_indices();
        // 跳过开头的引号
        chars.next();
        let mut escaped = false;
        for (i, c) in chars {
            if escaped {
                out.push(match c {
                    'n' => '\n',
                    't' => '\t',
                    other => other,
                });
                escaped = false;
                continue;
            }
            match c {
                '\\' => escaped = true,
                '"' => return Some((out, &s[i + 1..])),
                other => out.push(other),
            }
        }
        None
    }

    /// 一个顶层条目的值
    pub struct Value(Vec<(String, f64)>);

    impl Value {
        pub fn as_entry(&self) -> Option<super::Entry> {
            let get = |k: &str| self.0.iter().find(|(n, _)| n == k).map(|(_, v)| *v);
            Some(super::Entry {
                pos: get("pos")?,
                duration: get("duration").unwrap_or(0.0),
                at: get("at").unwrap_or(0.0),
            })
        }
    }

    /// 给键加引号转义
    pub fn quote(s: &str) -> String {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                other => out.push(other),
            }
        }
        out.push('"');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("subtrans_pos_test_{tag}_{}.json", std::process::id()));
        p
    }

    #[test]
    fn saves_and_reads_back() {
        let path = tmp_path("basic");
        let _ = std::fs::remove_file(&path);
        let mut p = Positions::open(path.clone());
        p.set("D:\\a.mp4", 123.5, 3600.0);
        p.save();

        let q = Positions::open(path.clone());
        let e = q.get("D:\\a.mp4").expect("应该有记录");
        assert!((e.pos - 123.5).abs() < 0.01, "{e:?}");
        assert!((e.duration - 3600.0).abs() < 0.01, "{e:?}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn ignores_too_early_and_too_late() {
        let mut p = Positions::open(tmp_path("guard"));
        p.set("k", 2.0, 3600.0); // 才看 2 秒
        assert!(p.get("k").is_none());
        p.set("k", 3595.0, 3600.0); // 快进到片尾
        assert!(p.get("k").is_none());
        p.set("k", 100.0, 3600.0);
        assert!(p.get("k").is_some());
    }

    #[test]
    fn survives_corrupt_file() {
        let path = tmp_path("corrupt");
        std::fs::write(&path, b"{ this is not json at all").unwrap();
        let p = Positions::open(path.clone());
        assert!(p.is_empty(), "坏文件应该当空的");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn expired_entries_are_dropped() {
        let path = tmp_path("expired");
        let mut p = Positions::open(path.clone());
        p.set("k", 100.0, 3600.0);
        // 手动把时间戳改成很久以前
        if let Some(e) = p.entries.get_mut("k") {
            e.at = 0.0;
        }
        assert!(p.get("k").is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn future_timestamp_is_not_treated_as_expired() {
        // 时间戳取整会略微往前取整，age 变成负数——不能因此把记录判成过期
        let path = tmp_path("future");
        let mut p = Positions::open(path.clone());
        p.set("k", 100.0, 3600.0);
        if let Some(e) = p.entries.get_mut("k") {
            e.at += 1.0;
        }
        assert!(p.get("k").is_some(), "时间戳略偏后不该算过期");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn keys_differ_by_mode() {
        assert_eq!(media_key(Path::new("D:\\a.mp4")), "D:\\a.mp4");
        assert_eq!(job_key("abc123"), "job:abc123");
    }

    #[test]
    fn handles_paths_with_quotes() {
        let path = tmp_path("quotes");
        let mut p = Positions::open(path.clone());
        let key = "D:\\weird \"name\".mp4";
        p.set(key, 50.0, 100.0);
        p.save();
        let q = Positions::open(path.clone());
        assert!(q.get(key).is_some(), "带引号的路径要能存取");
        let _ = std::fs::remove_file(&path);
    }
}
