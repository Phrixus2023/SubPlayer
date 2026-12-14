//! 运行数据目录。
//!
//! 播放器改名叫 SubPlayer 之后，数据落到 `%APPDATA%\SubPlayer`。
//! 老版本（subtrans）目录里还有 prefs / 直播列表 / 上次播放位置，
//! 第一次启动时原样复制一份过去，旧目录保留不删（用户自己确认过再清理）。

use std::path::{Path, PathBuf};

/// `%APPDATA%\SubPlayer`（没有 APPDATA 就退回 HOME，再退到临时目录）
///
/// 只放「跨版本该留」的东西：直播列表、帮助页、yao 卡片。
pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    let new = base.join("SubPlayer");
    migrate_once(&base.join("subtrans"), &new);
    new
}

/// 会话态目录：`<程序根>\work\ui`。
///
/// 播到第几秒、偏好、上次任务都落这里——装在哪就在哪，卸载即清，
/// 重装后就是全新用户状态。找不到程序根（exe 被单独拷走）时才退回 config_dir。
pub fn session_dir() -> PathBuf {
    install_root()
        .map(|root| root.join("work").join("ui"))
        .unwrap_or_else(config_dir)
}

/// 从当前 exe 往上找含 `app\main.py` 的目录（和后端起后端时同一套判定）。
pub fn install_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    crate::backend::find_project_root(&exe)
}

/// 录像的默认目录：和后端 `app/live_rec.py` 的 `OUT_DIR` 同构，
/// 就是安装根目录下的 `work/recordings`。
pub fn default_record_dir() -> PathBuf {
    install_root()
        .map(|root| root.join("work").join("recordings"))
        .unwrap_or_else(|| PathBuf::from("work").join("recordings"))
}

/// 老目录有、新目录还没有时，把小文件搬一份过去。
/// 失败就当没迁移（还能继续用旧数据，不至于让播放器起不来）。
fn migrate_once(old: &Path, new: &Path) {
    if new.exists() || !old.is_dir() {
        return;
    }
    if std::fs::create_dir_all(new).is_err() {
        return;
    }
    let Ok(entries) = old.read_dir() else { return; };
    for entry in entries.flatten() {
        let from = entry.path();
        if from.is_file() {
            let _ = std::fs::copy(&from, new.join(entry.file_name()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_flat_files_once() {
        let dir = std::env::temp_dir();
        let old = dir.join(format!("subplayer_migrate_old_{}", std::process::id()));
        let new = dir.join(format!("subplayer_migrate_new_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&new);
        let _ = std::fs::remove_dir_all(&old);
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("prefs.txt"), b"speed=1.25\n").unwrap();
        migrate_once(&old, &new);
        assert_eq!(
            std::fs::read_to_string(new.join("prefs.txt")).unwrap(),
            "speed=1.25\n"
        );
        // 再跑一次不会覆盖已有文件
        std::fs::write(new.join("prefs.txt"), b"speed=1.5\n").unwrap();
        migrate_once(&old, &new);
        assert_eq!(
            std::fs::read_to_string(new.join("prefs.txt")).unwrap(),
            "speed=1.5\n"
        );
        let _ = std::fs::remove_dir_all(&old);
        let _ = std::fs::remove_dir_all(&new);
    }
}
