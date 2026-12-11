//! 独立播放器按需拉起本机 Python 后端。
//!
//! 从 Electron 启动时后端已经由工作台负责；直接双击播放器时，之前不会
//! 启动后端，导致直播解析、字幕样式和工作台接口全部不可用。这里只处理
//! 127.0.0.1/localhost，远程工作台绝不执行本机 Python。

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::http::{self, Endpoint};

const START_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(300);
const STATUS_TIMEOUT: Duration = Duration::from_secs(2);

/// 由播放器创建的后端。Drop 时结束整棵进程树；复用的已有后端不会进这里。
pub struct OwnedBackend {
    child: Child,
}

impl Drop for OwnedBackend {
    fn drop(&mut self) {
        match self.child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(_) => {}
        }
        kill_tree(self.child.id());
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
fn kill_tree(pid: u32) {
    use std::os::windows::process::CommandExt;

    // CREATE_NO_WINDOW：taskkill 自己也不要闪一个控制台窗口。
    let _ = Command::new("taskkill.exe")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

#[cfg(not(windows))]
fn kill_tree(pid: u32) {
    unsafe {
        libc_kill(pid as i32, 15);
    }
}

#[cfg(not(windows))]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(not(windows))]
unsafe fn libc_kill(pid: i32, sig: i32) {
    unsafe {
        kill(pid, sig);
    }
}

fn is_local_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("127.0.0.1")
        || host.eq_ignore_ascii_case("localhost")
        || host == "::1"
}

fn status_ok(ep: &Endpoint) -> bool {
    http::get(ep, "/api/status", None, STATUS_TIMEOUT)
        .map(|r| r.status == 200)
        .unwrap_or(false)
}

/// 从 exe 所在位置向上找源码根目录。
///
/// release: <root>/rust/player/target/release/player.exe
/// debug:   <root>/rust/player/target/debug/deps/player.exe
/// 最多向上 8 层，避免播放器被放到很深的目录时做无意义遍历。
pub(crate) fn find_project_root(exe: &Path) -> Option<PathBuf> {
    for dir in exe.ancestors().skip(1).take(8) {
        if dir.join("app").join("main.py").is_file() {
            return Some(dir.to_path_buf());
        }
    }
    None
}

fn python_exe(root: &Path) -> Option<PathBuf> {
    // 先找自带的完整解释器 `vendor\python`：发布包用它。
    // `.venv` 里那份的 python.exe 是 uv 的 trampoline，靠 pyvenv.cfg 里的绝对
    // home 去找基础解释器——那是打包机器的路径，换台电脑直接
    // 「uv trampoline failed to spawn Python child process」，后端根本起不来。
    let bundled_names: &[&str] = if cfg!(windows) {
        &["pythonw.exe", "python.exe"]
    } else {
        &["python"]
    };
    let bundled = root.join("vendor").join("python");
    for name in bundled_names {
        let p = bundled.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    let scripts = if cfg!(windows) { "Scripts" } else { "bin" };
    let names: &[&str] = if cfg!(windows) {
        &["pythonw.exe", "python.exe"]
    } else {
        &["python"]
    };
    for name in names {
        let p = root.join(".venv").join(scripts).join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

const LOG_LIMIT: u64 = 8 * 1024 * 1024;

fn open_log(root: &Path) -> Result<fs::File, String> {
    let dir = root.join("logs");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建 {}：{e}", dir.display()))?;
    let path = dir.join("player-backend.log");
    if fs::metadata(&path).map(|m| m.len() >= LOG_LIMIT).unwrap_or(false) {
        let backup = dir.join("player-backend.log.1");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&path, &backup);
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("无法打开 {}：{e}", path.display()))
}

/// 后端已可用时返回 None（表示不是自己启动的，不要在退出时杀掉）。
/// 非本机地址、找不到源码/虚拟环境时也返回 None：前者不允许执行本机命令，
/// 后者可能是打包后的播放器，不能因此阻止本地视频播放。
pub fn ensure(ep: &Endpoint) -> Result<Option<OwnedBackend>, String> {
    if !is_local_host(&ep.host) {
        return Ok(None);
    }
    if status_ok(ep) {
        return Ok(None);
    }

    let exe = std::env::current_exe().map_err(|e| format!("无法取得播放器路径：{e}"))?;
    let Some(root) = find_project_root(&exe) else {
        eprintln!("未找到 SubPlayer 源码目录，跳过本机后端自动启动");
        return Ok(None);
    };
    let Some(python) = python_exe(&root) else {
        eprintln!(
            "未找到 Python 运行时（{} 或 {}），跳过本机后端自动启动",
            root.join("vendor").join("python").display(),
            root.join(".venv").display()
        );
        return Ok(None);
    };

    let log = open_log(&root)?;
    let stderr = log
        .try_clone()
        .map_err(|e| format!("无法复制后端日志句柄：{e}"))?;
    let port = ep.port.to_string();
    eprintln!("启动本机后端：{} @ {}:{}", python.display(), ep.host, ep.port);

    let mut cmd = Command::new(python);
    cmd.args([
        "-m",
        "uvicorn",
        "app.main:app",
        "--host",
        &ep.host,
        "--port",
        &port,
    ])
    .current_dir(&root)
    .stdin(Stdio::null())
    .stdout(Stdio::from(log))
    .stderr(Stdio::from(stderr))
    .env("PYTHONUNBUFFERED", "1")
    .env("PYTHONIOENCODING", "utf-8");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("无法启动本机后端：{e}"))?;
    let mut owned = OwnedBackend { child };
    let started = Instant::now();

    loop {
        if status_ok(ep) {
            eprintln!("本机后端已就绪：{}:{}", ep.host, ep.port);
            return Ok(Some(owned));
        }
        if let Ok(Some(code)) = owned.child.try_wait() {
            // 可能是另一个播放器/Electron 同时拉起了后端，当前进程因端口
            // 占用退出；只要健康检查已通过，就复用那个实例。
            // 但占着端口的那个实例可能也正在启动（8765 上真见过 bind 10048
            // 后健康检查还没通），所以多等几秒再判死，别吓得用户以为坏了。
            let wait = Instant::now();
            while wait.elapsed() < Duration::from_secs(4) {
                if status_ok(ep) {
                    return Ok(None);
                }
                thread::sleep(POLL_INTERVAL);
            }
            return Err(format!(
                "本机后端启动后退出（{code}），请查看 logs/player-backend.log"
            ));
        }
        if started.elapsed() >= START_TIMEOUT {
            return Err(format!(
                "等待本机后端就绪超过 {} 秒，请查看 logs/player-backend.log",
                START_TIMEOUT.as_secs()
            ));
        }
        thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_may_spawn_python() {
        assert!(is_local_host("127.0.0.1"));
        assert!(is_local_host("LOCALHOST"));
        assert!(is_local_host("::1"));
        assert!(!is_local_host("192.168.1.8"));
        assert!(!is_local_host("example.com"));
    }

    #[test]
    fn oversized_log_is_rotated_before_open() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "subplayer-log-test-{}-{unique}",
            std::process::id()
        ));
        let logs = root.join("logs");
        fs::create_dir_all(&logs).unwrap();
        let path = logs.join("player-backend.log");
        fs::write(&path, vec![b'x'; LOG_LIMIT as usize]).unwrap();
        let file = open_log(&root).unwrap();
        drop(file);
        assert!(!path.exists() || fs::metadata(&path).unwrap().len() == 0);
        assert_eq!(fs::metadata(logs.join("player-backend.log.1")).unwrap().len(), LOG_LIMIT);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn finds_source_root_from_player_target() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let expected = manifest.ancestors().nth(2).unwrap();
        let exe = manifest.join("target/release/subplayer.exe");
        assert_eq!(find_project_root(&exe), Some(expected.to_path_buf()));
    }
}
