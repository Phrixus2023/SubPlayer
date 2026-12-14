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
use crate::json;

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

/// 一个安装最多向后试几个端口：开发版 + 安装版 + 没退干净的旧进程，8 个够。
const PORT_TRIES: u16 = 8;

/// 端口上那个后端属于哪份安装（`/api/status` 里的 `root`）。
/// 没起来、或者是还没有这个字段的旧版本，都返回 None。
fn backend_root(ep: &Endpoint) -> Option<String> {
    let resp = http::get(ep, "/api/status", None, STATUS_TIMEOUT).ok()?;
    if resp.status != 200 {
        return None;
    }
    let value = json::Value::parse(&resp.text())?;
    let root = value.get("root")?.as_str()?.trim().to_string();
    (!root.is_empty()).then_some(root)
}

/// 两条路径是否指向同一个安装目录（Windows 路径大小写不敏感）。
fn same_root(a: &str, b: &Path) -> bool {
    let norm = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (ca, cb) = (norm(Path::new(a)), norm(b));
    if cfg!(windows) {
        ca.to_string_lossy().eq_ignore_ascii_case(&cb.to_string_lossy())
    } else {
        ca == cb
    }
}

/// 端口能不能 bind。用来区分「端口空着」和「有个老版本后端占着但拿不到
/// root」——后者不能起子进程，否则子进程 bind 失败，而探测又会看到老后端
/// 的 200，误判成自己起好了。
fn port_free(ep: &Endpoint) -> bool {
    std::net::TcpListener::bind((ep.host.as_str(), ep.port)).is_ok()
}

enum Spawned {
    Ready(OwnedBackend),
    /// 进程在就绪前退出：多半是端口被占了（bind 10048），换下一个端口。
    Exited(String),
}

fn spawn_on(ep: &Endpoint, root: &Path, python: &Path) -> Result<Spawned, String> {
    let log = open_log(root)?;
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
    .current_dir(root)
    .stdin(Stdio::null())
    .stdout(Stdio::from(log))
    .stderr(Stdio::from(stderr))
    .env("PYTHONUNBUFFERED", "1")
    .env("PYTHONIOENCODING", "utf-8")
    // 端口自治：后端里所有「自己请求自己」的地方（广播频谱的 ffmpeg、录制回读、
    // 拼给 mpv 的本机地址）只认这个真实 origin。8765 被别的安装占着时这里是
    // 8766/8767……；写死默认端口就会让 ffmpeg 去读别人家的后端，token 对不上直接 404。
    .env("SUBTRANS_LOCAL_BASE", format!("http://{}:{}", ep.host, ep.port))
    .env("SUBT_PORT", port.clone())
    // 后端拿这个 pid 盯着：播放器一没（关窗口、崩溃、被安装程序关掉），
    // 它自己收掉音乐服务和 ffmpeg 再退，别赖在安装目录里锁文件。
    .env("SUBT_PARENT_PID", std::process::id().to_string());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("无法启动本机后端：{e}"))?;
    #[cfg(windows)]
    crate::winjob::attach(child.id());
    let mut owned = OwnedBackend { child };
    let started = Instant::now();

    loop {
        if status_ok(ep) {
            eprintln!("本机后端已就绪：{}:{}", ep.host, ep.port);
            return Ok(Spawned::Ready(owned));
        }
        if let Ok(Some(code)) = owned.child.try_wait() {
            return Ok(Spawned::Exited(format!(
                "本机后端启动后退出（{code}），请查看 logs/player-backend.log"
            )));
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

/// 就绪后返回 None 表示「端口上已经有一个**同一份安装**的后端，直接用它」。
/// 非本机地址、找不到源码/虚拟环境时也返回 None：前者不允许执行本机命令，
/// 后者可能是打包后的播放器，不能因此阻止本地视频播放。
///
/// 端口（默认 8765）被别的安装占着时**不静默复用**：那个后端的根目录决定了
/// 录像落在哪里，开发版和安装版撞在一起时，文件会悄悄写进对方的目录。
/// 所以先认 `/api/status` 的 `root`，不是自己这份就往后再找一个空端口自己起。
pub fn ensure(ep: &mut Endpoint) -> Result<Option<OwnedBackend>, String> {
    if !is_local_host(&ep.host) {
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

    let mut last = String::new();
    for offset in 0..PORT_TRIES {
        let port = ep.port.saturating_add(offset);
        let mut cand = ep.clone();
        cand.port = port;

        if let Some(other) = backend_root(&cand) {
            if same_root(&other, &root) {
                eprintln!(
                    "本机后端已就绪：{}:{}（复用，根目录 {}）",
                    cand.host, port, other
                );
                ep.port = port;
                return Ok(None);
            }
            eprintln!(
                "{}:{} 上的后端属于另一个安装（{}），不共用，换端口",
                cand.host, port, other
            );
            continue;
        }
        if !port_free(&cand) {
            // 端口被占但拿不到身份：可能是老版本后端还在跑，也可能正在启动。
            // 等一会确认它是不是我们这份，否则换下一个端口。
            let wait = Instant::now();
            while wait.elapsed() < Duration::from_secs(4) {
                if let Some(other) = backend_root(&cand) {
                    if same_root(&other, &root) {
                        eprintln!(
                            "本机后端已就绪：{}:{}（复用，根目录 {}）",
                            cand.host, port, other
                        );
                        ep.port = port;
                        return Ok(None);
                    }
                    break;
                }
                thread::sleep(POLL_INTERVAL);
            }
            eprintln!(
                "{}:{} 被占用且不是这份安装的后端（老版本？），换端口",
                cand.host, port
            );
            continue;
        }

        match spawn_on(&cand, &root, &python)? {
            Spawned::Ready(owned) => {
                ep.port = port;
                return Ok(Some(owned));
            }
            Spawned::Exited(msg) => {
                // 端口可能被一个**正在启动**的实例占着：先给它几秒，确认是不是
                // 我们这份再决定换端口，免得同一份安装白起两个后端。
                let wait = Instant::now();
                while wait.elapsed() < Duration::from_secs(4) {
                    if let Some(other) = backend_root(&cand) {
                        if same_root(&other, &root) {
                            eprintln!(
                                "本机后端已就绪：{}:{}（复用，根目录 {}）",
                                cand.host, port, other
                            );
                            ep.port = port;
                            return Ok(None);
                        }
                        break;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
                last = msg;
            }
        }
    }

    Err(if last.is_empty() {
        format!(
            "端口 {}–{} 都被占用，且都不是这份安装的后端；请关掉多余的播放器再试",
            ep.port,
            ep.port.saturating_add(PORT_TRIES - 1)
        )
    } else {
        last
    })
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
