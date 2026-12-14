//! Yao 应用宿主（app-host）客户端。
//!
//! 播放器不持有 Yao 身份，也不跑协议——它只做两件事：把「我是 SubPlayer、
//! 能干什么、需要什么」交给本机的 `yaoapp.exe`，然后读回「同类在线几台」。
//! 身份、打洞、会话、心跳全在 app-host 里（同仓的 `Yao-Core/cmd/yaoapp`）。
//!
//! 为什么走子进程而不是进程内：presence 是节点私钥签名的声明，进程内做就得
//! 把整条协议链编进播放器（+7MB 和一整套网络状态机），这正是要避免的冗余。
//!
//! 线程模型：一个 supervisor 线程每 3 秒跑一轮「确保宿主活着 → 声明 → 刷新」，
//! 结果放进 Arc<Mutex<Snapshot>>，UI 每帧只读快照，不做任何阻塞 IO。
//!
//! 失败策略：宿主起不来、端口不通、节点卡无效，全都只是把 chip 变灰并给出
//! 一行原因，绝不弹窗、不刷日志、不阻塞启动。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::appenv;
use crate::prefs;

/// 每次刷新后给 UI 看的快照。
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// 宿主已就绪（能应答 /health）
    pub ready: bool,
    /// 同类在线台数（含本机）
    pub online: u32,
    /// 其中从局域网自发现到的台数（不含本机）
    pub lan: u32,
    /// 是否接入了真实网络（false = 只有本机自己看得见）
    pub linked: bool,
    /// 一句话说明（chip 的 hover 文案用）
    pub note: String,
    /// 本机是否在替网络当中转（宿主以 `--relay` 起）
    pub relay_on: bool,
    /// 中转节点公布给别人的公网地址（`udp/ip:port`，空 = 没拿到，只能用局域网）
    pub relay_public: String,
    /// 中转表里已报到的节点数
    pub relay_entries: u32,
    /// 已替别人转发 / 丢弃的包数
    pub relay_fwd: u64,
    pub relay_dropped: u64,
}

impl Snapshot {
    /// 中转状态的界面文案（菜单右列用）。空串 = 没开。
    pub fn relay_status(&self) -> String {
        if !self.relay_on {
            return String::new();
        }
        if self.relay_public.is_empty() {
            return "仅局域网".to_string();
        }
        if self.relay_entries > 0 {
            return format!("中转 · {}", self.relay_entries);
        }
        "中转中".to_string()
    }
}

/// 中转设置：宿主参数只在拉起时生效，所以这里是「下一次拉起用什么」。
#[derive(Clone, Debug, Default)]
pub struct RelayCfg {
    pub on: bool,
    /// host:port（空 = 让宿主自己 STUN 探测）
    pub public: String,
}

/// 从偏好里读中转设置（播放器写、宿主读；中间隔了一次进程边界）。
///
/// 默认开：装完第一次启动就替网络当中转，用户主动关掉（prefs 写 `0`）才停。
pub fn relay_cfg() -> RelayCfg {
    let p = prefs::Prefs::open(prefs::default_path());
    RelayCfg {
        on: p.get_or("relay_on", "1") == "1",
        public: p.get_or("relay_public", "").to_string(),
    }
}

pub struct YaoApps {
    inner: Arc<Mutex<Snapshot>>,
    child: Arc<Mutex<Option<Child>>>,
    /// 打盹期间的唤醒牌：restart() 置位并叫醒，supervisor 立刻重拉，
    /// 不用等 3 秒一轮、也不用碰运气等「偶数轮」才 spawn。
    wake: Arc<(Mutex<bool>, Condvar)>,
}

impl YaoApps {
    /// 启动托管线程。立即返回，不阻塞 UI 首帧。
    pub fn start() -> Self {
        let inner = Arc::new(Mutex::new(Snapshot {
            note: "正在连接…".to_string(),
            ..Default::default()
        }));
        let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let wake = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let inner = inner.clone();
            let child = child.clone();
            let wake = wake.clone();
            std::thread::Builder::new()
                .name("yao-apps".to_string())
                .spawn(move || supervise(inner, child, wake))
                .ok();
        }
        Self { inner, child, wake }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.inner.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// 不启托管线程的空壳：无窗口/MCP 模式和单测用它。
    ///
    /// CLI 服务模式每条命令都可能被拉起一次，跟着起一个联网的子进程既是浪费
    /// 也会让"报到的台数"莫名其妙变多。
    pub fn idle() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Snapshot {
                note: "未启用".to_string(),
                ..Default::default()
            })),
            child: Arc::new(Mutex::new(None)),
            wake: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    /// 宿主 exe 在不在（`yaoapp.exe` 与 subplayer.exe 同目录）。安装包漏带
    /// 这个文件时，中转开关怎么点都起不来——得先说清楚，别假装在工作。
    pub fn host_present(&self) -> bool {
        host_exe().is_some()
    }

    /// 播放器退出时把托管起来的宿主一起带走。
    ///
    /// 不杀的话，用户关掉播放器后名册上还挂着"这个人在线"，心跳继续跑——
    /// 对别人来说是幽灵节点，对自己是没关掉的联网进程。
    pub fn stop(&self) {
        if let Ok(mut g) = self.child.lock() {
            if let Some(c) = g.as_mut() {
                let _ = c.kill();
                let _ = c.wait();
            }
            *g = None;
        }
    }

    /// 改完中转设置要让新参数生效：只杀子进程，supervisor 下一轮探活失败
    /// 就会按 prefs 里的新值重新拉起（3s 探测 + 1.6s 启动，最多约 6s）。
    ///
    /// 不在这里同步等新宿主：那是 UI 线程，等 6 秒等于界面卡死一回。
    ///
    /// 2026-12-08 补孤儿分支：播放器自己重启过之后，宿主是上一只进程留下的
    /// 孤儿（child=None），只杀 `child` 等于什么都没做——偏好改了、宿主仍按
    /// 旧参数跑，开关看起来"点了没反应，永远显示中转中"。所以杀子进程之外，
    /// 再按 runtime.json 里的 pid 收一次（先核对进程名，防 pid 复用误杀）。
    pub fn restart(&self) {
        if let Ok(mut g) = self.child.lock() {
            if let Some(mut c) = g.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        kill_orphan_host();
        // 叫醒打盹的 supervisor：它会立刻丢掉旧地址、按新参数重拉，
        // 而不是等 3 秒一轮、还要碰「偶数轮」才 spawn（那是 3–6 秒的迟钝感）。
        if let Ok(mut flag) = self.wake.0.lock() {
            *flag = true;
        }
        self.wake.1.notify_all();
    }
}

impl Drop for YaoApps {
    fn drop(&mut self) {
        self.stop();
    }
}

// —— supervisor —— //

fn supervise(
    inner: Arc<Mutex<Snapshot>>,
    child: Arc<Mutex<Option<Child>>>,
    wake: Arc<(Mutex<bool>, Condvar)>,
) {
    let dir = appenv::config_dir().join("yao");
    let _ = std::fs::create_dir_all(&dir);
    let mut addr: Option<String> = None;
    let mut declared = false;
    let mut last_reason = String::new();

    for round in 0u32.. {
        // 0. 用户刚点过开关（或刚重启过播放器）：旧地址、旧声明一律作废，
        //    这一轮不睡觉，直接按新参数把宿主拉起来。
        let woke = take_wake(&wake);
        if woke {
            addr = None;
            declared = false;
            last_reason.clear();
        }
        // 1. 还没有可用地址：先看已有 runtime.json（可能上次的宿主流还在），
        //    再决定要不要拉起一个新的。只有「没被叫醒」时才隔轮拉，
        //    免得反复拽一个起不来的宿主；被叫醒就立刻拉。
        if addr.is_none() {
            if let Some(a) = runtime_http(&dir) {
                if probe(&a) {
                    addr = Some(a);
                }
            }
            if addr.is_none() && (woke || round % 2 == 0) {
                // 拉起后等它写 runtime.json 并应答 /health（实测 <1s，给到 2.5s）。
                // 旧 runtime.json 里的地址这时还指向上一个已死的宿主，所以要
                // 反复 probe，而不是读一次文件就下结论。
                spawn_host(&dir, &child);
                for _ in 0..10 {
                    std::thread::sleep(Duration::from_millis(250));
                    if let Some(a) = runtime_http(&dir) {
                        if probe(&a) {
                            addr = Some(a);
                            break;
                        }
                    }
                }
            }
        }

        // 2. 有地址就跑一轮：探活 → 声明（一次）→ 刷新计数。
        if let Some(a) = addr.clone() {
            if !probe(&a) {
                // 宿主死了（崩溃 / 被外部关掉）：下一轮重新拉起。
                addr = None;
                declared = false;
                set_note(&inner, false, 0, false, "宿主未响应，正在重连…");
                std::thread::sleep(Duration::from_millis(600));
                continue;
            }
            if !declared {
                declared = declare(&a);
            }
            refresh(&a, &inner);
        } else {
            let reason = if host_exe().is_none() {
                "没找到 yaoapp.exe（放在 subplayer.exe 同目录即可）".to_string()
            } else if tracker_card(&dir).is_none() {
                "未接入网络（仅本机）".to_string()
            } else {
                "宿主正在启动…".to_string()
            };
            if reason != last_reason {
                last_reason = reason.clone();
                set_note(&inner, false, 0, false, &reason);
            }
        }

        // 打盹也要能被叫醒：点开关后最多 1 个事件循环的延迟就重拉。
        sleep_wake(&wake, Duration::from_secs(3));
    }
}

/// 取一次唤醒牌（取走即清零）。
fn take_wake(wake: &Arc<(Mutex<bool>, Condvar)>) -> bool {
    match wake.0.lock() {
        Ok(mut f) => std::mem::take(&mut *f),
        Err(_) => false,
    }
}

/// 睡眠，但有人 notify 就提前醒（返回后由调用方自己 take_wake）。
fn sleep_wake(wake: &Arc<(Mutex<bool>, Condvar)>, dur: Duration) {
    let Ok(guard) = wake.0.lock() else {
        std::thread::sleep(dur);
        return;
    };
    let _ = wake.1.wait_timeout(guard, dur);
}

fn set_note(inner: &Arc<Mutex<Snapshot>>, ready: bool, online: u32, linked: bool, note: &str) {
    if let Ok(mut g) = inner.lock() {
        g.ready = ready;
        g.online = online;
        g.lan = 0;
        g.linked = linked;
        g.note = note.to_string();
        // 宿主不可用（还没起来 / 挂了）时中转状态一律清零：留着上一次的
        // "中转 · 12"是在骗人——那 12 个节点此刻已经没人替它们转发了。
        g.relay_on = false;
        g.relay_public.clear();
        g.relay_entries = 0;
        g.relay_fwd = 0;
        g.relay_dropped = 0;
    }
}

/// 声明本机播放器：能力用短码（不是命令名——31 条命令塞不进 1KB 的 note），
/// 需求只写"要什么"，不写"要多少"。
fn declare(addr: &str) -> bool {
    let body = format!(
        r#"{{"id":"subplayer","ver":"{}","name":"SubPlayer","tags":["player","subtitle","translate","record","live","audio"],"needs":["gpu","bandwidth"]}}"#,
        env!("CARGO_PKG_VERSION")
    );
    match http_req(addr, "POST", "/api/apps/declare", Some(&body)) {
        Some(resp) => resp.contains("\"ok\":true"),
        None => false,
    }
}

fn refresh(addr: &str, inner: &Arc<Mutex<Snapshot>>) {
    // 先报"我还活着"：宿主靠这条租约判断托管方是否还在（30s 无 ping 自退）。
    // 顺序放在前面，是为了让刷新失败的轮次也已经续上租约——网络抖一下不该
    // 让宿主把自己的主人判死。
    let _ = http_req(addr, "POST", "/api/host/ping", Some("{}"));
    // 只问自己这一条应用：宿主回顶层 online / lan_online 两个标量，
    // 不用解析 peers 数组（这个极简 HTTP 客户端只认标量）。
    let Some(resp) = http_req(addr, "GET", "/api/apps?id=subplayer", None) else {
        return;
    };
    let online = json_u32(&resp, "online").unwrap_or(0);
    let lan = json_u32(&resp, "lan_online").unwrap_or(0);
    let linked = json_bool(&resp, "tracker").unwrap_or(false);
    // 措辞按"看得见谁"分三层：同网段邻居 > 接入了网络 > 只有自己
    let note = if lan > 0 {
        format!("同类播放器在线 {online} 台（局域网 {lan} 台）")
    } else if linked {
        format!("同类播放器在线 {online} 台（含你）")
    } else {
        format!("{online} 台（仅局域网可见：同网段自动发现，跨网段要 tracker 卡）")
    };
    // 中转状态：宿主没开 relay 时这几个字段是 false / 0 / 空串，UI 据此不显示。
    let relay_on = json_bool(&resp, "relay_on").unwrap_or(false);
    let relay_public = json_str(&resp, "relay_public").unwrap_or_default();
    let relay_entries = json_u32(&resp, "relay_entries").unwrap_or(0);
    let relay_fwd = json_u64(&resp, "relay_forwarded").unwrap_or(0);
    let relay_dropped = json_u64(&resp, "relay_dropped").unwrap_or(0);
    if let Ok(mut g) = inner.lock() {
        g.ready = true;
        g.online = online;
        g.lan = lan;
        g.linked = linked;
        g.note = note;
        g.relay_on = relay_on;
        g.relay_public = relay_public;
        g.relay_entries = relay_entries;
        g.relay_fwd = relay_fwd;
        g.relay_dropped = relay_dropped;
    }
}

// —— 宿主进程 —— //

fn host_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let p = dir.join("yaoapp.exe");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

fn tracker_card(dir: &Path) -> Option<PathBuf> {
    let p = dir.join("tracker.card");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

/// 收掉上一只播放器留下的孤儿宿主（child 已经不在手里，只剩 runtime.json 的 pid）。
///
/// 只在 restart() 里用：宿主是唯一会写 runtime.json 的进程，pid 因此基本可信；
/// 但 pid 会被系统复用，所以杀之前核对一次进程名（见 kill_host_pid）。
fn kill_orphan_host() {
    let dir = appenv::config_dir().join("yao");
    let Ok(text) = std::fs::read_to_string(dir.join("runtime.json")) else {
        return;
    };
    if let Some(pid) = json_u64(&text, "pid") {
        kill_host_pid(pid);
    }
}

#[cfg(windows)]
fn kill_host_pid(pid: u64) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // 先核对：这个 pid 现在真的是 yaoapp 吗？不是就别动（防 pid 复用误杀）。
    let listed = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let is_host = listed
        .map(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("yaoapp"))
        .unwrap_or(false);
    if !is_host {
        return;
    }
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

#[cfg(not(windows))]
fn kill_host_pid(_pid: u64) {}

fn spawn_host(dir: &Path, child: &Arc<Mutex<Option<Child>>>) {
    let Some(exe) = host_exe() else { return };
    let mut cmd = Command::new(exe);
    cmd.arg("--home")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(card) = tracker_card(dir) {
        cmd.arg("--tracker").arg(format!("@{}", card.display()));
    }
    // 中转：每轮拉起都重新读偏好——开关一改，只要宿主重启就生效，不用
    // 让用户重开播放器。role 一起报成 relay，名册上别人能看出这台能中转。
    let relay = relay_cfg();
    if relay.on {
        cmd.arg("--relay").arg("--role").arg("relay");
        if !relay.public.trim().is_empty() {
            cmd.arg("--public-addr").arg(relay.public.trim());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if let Ok(mut g) = child.lock() {
        // 上一只如果没有被回收先收掉，避免句柄泄漏
        if let Some(mut old) = g.take() {
            let _ = old.kill();
            let _ = old.wait();
        }
        if let Ok(c) = cmd.spawn() {
            #[cfg(windows)]
            crate::winjob::attach(c.id());
            *g = Some(c);
        }
    }
}

fn runtime_http(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("runtime.json")).ok()?;
    let key = "\"http\":\"";
    let i = text.find(key)? + key.len();
    let rest = &text[i..];
    let end = rest.find('"')?;
    let addr = &rest[..end];
    if addr.contains(':') {
        Some(addr.to_string())
    } else {
        None
    }
}

// —— 极简 HTTP（只连本机回环，明文，短 body）—— //

fn http_req(addr: &str, method: &str, path: &str, body: Option<&str>) -> Option<String> {
    let mut s = TcpStream::connect(addr).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    let req = match body {
        Some(b) => format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
            b.len()
        ),
        None => format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    };
    s.write_all(req.as_bytes()).ok()?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).ok()?;
    let text = String::from_utf8_lossy(&raw).to_string();
    let head_end = text.find("\r\n\r\n")?;
    let head = &text[..head_end];
    let body = &text[head_end + 4..];
    // Go 的 http 在没设 Content-Length 时会分块；不处理 chunked 的话
    // 解析到的 body 会带着 "1f\r\n{...}" 这样的前缀。
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        Some(dechunk(body))
    } else {
        Some(body.to_string())
    }
}

fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut s = body;
    loop {
        let Some(nl) = s.find("\r\n") else { break };
        let Ok(size) = usize::from_str_radix(s[..nl].trim(), 16) else { break };
        if size == 0 {
            break;
        }
        let start = nl + 2;
        let end = (start + size).min(s.len());
        out.push_str(&s[start..end]);
        s = s.get(end..).unwrap_or("");
        if let Some(rest) = s.strip_prefix("\r\n") {
            s = rest;
        }
    }
    out
}

fn probe(addr: &str) -> bool {
    http_req(addr, "GET", "/health", None)
        .map(|r| r.contains("\"ok\":true"))
        .unwrap_or(false)
}

// —— JSON 里取两个标量（不引 serde：只为两处读数字不值一个依赖）—— //

fn json_u32(s: &str, key: &str) -> Option<u32> {
    let pat = format!("\"{key}\":");
    let i = s.find(&pat)? + pat.len();
    let rest = &s[i..];
    let digits: String = rest
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn json_bool(s: &str, key: &str) -> Option<bool> {
    let pat = format!("\"{key}\":");
    let i = s.find(&pat)? + pat.len();
    let rest = s[i..].trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// 取一个字符串标量（只支持无转义的短值：地址、角色这类，够用）。
fn json_str(s: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":");
    let i = s.find(&pat)? + pat.len();
    let rest = s[i..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn json_u64(s: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\":");
    let i = s.find(&pat)? + pat.len();
    let rest = &s[i..];
    let digits: String = rest
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_online_and_tracker() {
        let body = r#"{"apps":[{"id":"subplayer","name":"SubPlayer","online":3,"vers":["1.0.2"]}],"ok":true,"self":{},"tracker":true}"#;
        assert_eq!(json_u32(body, "online"), Some(3));
        assert_eq!(json_bool(body, "tracker"), Some(true));
    }

    #[test]
    fn parses_lan_count() {
        let body = r#"{"ok":true,"apps":[],"tracker":false,"online":2,"lan_online":1}"#;
        assert_eq!(json_u32(body, "online"), Some(2));
        assert_eq!(json_u32(body, "lan_online"), Some(1));
    }

    #[test]
    fn empty_apps_means_zero() {
        let body = r#"{"apps":[],"ok":true,"self":{},"tracker":false}"#;
        assert_eq!(json_u32(body, "online"), None);
        assert_eq!(json_bool(body, "tracker"), Some(false));
    }

    #[test]
    fn dechunks_guard_against_double_encoding() {
        // "{\"ok\":true,\"online\":2}" 是 22 字节，十六进制分块长度 = 0x16
        let raw = "16\r\n{\"ok\":true,\"online\":2}\r\n0\r\n\r\n";
        assert_eq!(dechunk(raw), "{\"ok\":true,\"online\":2}");
    }

    #[test]
    fn parses_relay_fields() {
        let body = r#"{"ok":true,"apps":[],"self":{},"tracker":true,"online":2,"relay_on":true,"relay_entries":7,"relay_forwarded":12345,"relay_dropped":9,"relay_public":"udp/1.2.3.4:8866"}"#;
        assert_eq!(json_bool(body, "relay_on"), Some(true));
        assert_eq!(json_u32(body, "relay_entries"), Some(7));
        assert_eq!(json_u64(body, "relay_forwarded"), Some(12345));
        assert_eq!(json_u64(body, "relay_dropped"), Some(9));
        assert_eq!(
            json_str(body, "relay_public").as_deref(),
            Some("udp/1.2.3.4:8866")
        );
        let off = r#"{"relay_on":false,"relay_public":""}"#;
        assert_eq!(json_bool(off, "relay_on"), Some(false));
        assert_eq!(json_str(off, "relay_public").as_deref(), Some(""));
    }

    #[test]
    fn runtime_json_addr_extraction() {
        let dir = std::env::temp_dir().join(format!("yao_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            br#"{"ok":true,"node_id":"ab","http":"127.0.0.1:18091"}"#,
        )
        .unwrap();
        assert_eq!(runtime_http(&dir).as_deref(), Some("127.0.0.1:18091"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
