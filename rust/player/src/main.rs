//! subtrans 桌面播放器（M1：egui 自建界面）
//!
//! 这一版在 M0（能播片）之上加了一整套自建界面：
//! - 底部控制栏：播放/暂停、进度条（带字幕刻度）、时间码、音量、全屏
//! - 顶部信息条：当前文件名、字幕行数、引擎信息
//! - 拖放打开文件、播放列表
//! - 字幕由 mpv 挂 ASS 渲染在画面里（控制栏不再重复印一行文本）
//!
//! 画面怎么和 UI 共处一个窗口：
//! mpv 的 `wid` 会让它在目标窗口里自建一个铺满客户区的子窗口，
//! 那样 egui 画的 UI 全被挡住。所以我们**自己**建一个 WS_CHILD 容器窗口
//! （见 `host.rs`），把容器句柄交给 mpv，egui 算出视频区后再把容器挪过去/改大小。
//! 视频区归 mpv，其余归 egui。
//!
//! 渲染后端选 OpenGL 而不是 wgpu：wgpu 在 Windows 上走 DXGI flip-model，
//! 那种交换链和子 HWND 的合成会打架；OpenGL 走 GDI 合成路径，和子窗口共存是成熟方案。

mod caps;
mod control;
mod dialog;
mod engine;
mod find;
mod fonts;
mod host;
mod http;
mod json;
mod mpv;
mod playlist;
mod positions;
mod prefs;
mod style;
mod subs;
mod table;
mod theme;
mod ui;
mod ui_types;
mod video;
mod workbench;

use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use engine::{Engine, EngineEvent, MpvEngine};
use host::{HostRect, VideoHost};
use positions::Positions;
use prefs::Prefs;
use subs::Subtitles;
use ui_types::{Caption, UiAction, UiState, VideoImage};
use video::VideoSurface;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

/// glutin 的 WGL 显示对象
use glutin::api::wgl::display::Display as WglDisplay;
use glutin::display::GlDisplay;

fn usage() -> String {
    "用法：subtrans-player <视频文件> [--sub <字幕文件>]\n\
     \x20      subtrans-player --workbench <任务id> [--workbench-url 主机:端口]\n\
     \n\
     AI 接入：\n\
     \x20   --describe            打印能力清单（JSON）后退出\n\
     \x20   --control stdio       JSON 控制通道：一行一条命令\n\
     \x20   --mcp                 以 MCP 服务器方式启动（stdio）\n\
     \x20   --no-window           不开窗口（只做控制与查询，不出声）\n\
     \n\
     也可以直接把文件拖进窗口。\n\
     \x20 环境变量：\n\
     \x20   SUBT_MPV_DLL   指定 libmpv-2.dll 的路径（默认在 vendor/mpv/ 找）\n"
        .to_string()
}

/// 这个控制台是不是「双击新建、只有我自己」。
///
/// `GetConsoleProcessList` 返回 1 才是；从 cmd / PowerShell 启动时里面
/// 还有父进程（返回 ≥2），没有控制台时返回 0。后两种都不能动。
#[cfg(windows)]
fn console_is_own() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    }
    let mut pids = [0u32; 4];
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) == 1 }
}

#[cfg(not(windows))]
fn console_is_own() -> bool {
    false
}

/// 双击 exe 时 Windows 会给 console 子系统的程序单开一个黑窗口，很吵。
///
/// 用运行时隐藏而不是 `windows_subsystem = "windows"`：后者会让
/// `--control stdio` / `--mcp` / `--describe` 这些 AI 入口失去标准输出。
#[cfg(windows)]
fn hide_own_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
    }
    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
    }
    const SW_HIDE: i32 = 0;
    if !console_is_own() {
        return;
    }
    unsafe {
        let h = GetConsoleWindow();
        if !h.is_null() {
            ShowWindow(h, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
fn hide_own_console() {}

/// 启动失败时把原因告诉用户：控制台可能已经被藏起来，
/// 所以既要落文件（双击也能事后查），又要在双击场景弹个窗。
fn report_fatal(e: &anyhow::Error) {
    let msg = format!("{e:#}");
    eprintln!("启动失败：{msg}");
    if let Some(dir) = positions::default_path().parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(panic_log_path())
    {
        let _ = writeln!(f, "启动失败：{msg}");
    }
    #[cfg(windows)]
    if console_is_own() {
        extern "system" {
            fn MessageBoxW(
                hwnd: *mut std::ffi::c_void,
                text: *const u16,
                caption: *const u16,
                ty: u32,
            ) -> i32;
        }
        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }
        let body = wide(&format!("播放器没能启动：\n\n{msg}"));
        let cap = wide("subtrans 播放器");
        // MB_ICONERROR | MB_OK = 0x10
        unsafe {
            MessageBoxW(std::ptr::null_mut(), body.as_ptr(), cap.as_ptr(), 0x10);
        }
    }
}

/// 崩溃日志：双击时控制台是隐藏的，panic 必须落到文件里，
/// 否则用户看到的还是「闪一下就没了」。
fn panic_log_path() -> PathBuf {
    positions::default_path().with_file_name("player-error.log")
}

/// 上次用 `--workbench` 打开的任务，存成两行文本（任务 id、后端地址）。
///
/// 没有塞进 `positions.json`：那个文件记的是「看到第几秒」，
/// 格式和生命周期都不一样，混在一起以后改起来互相牵制。
fn last_job_path() -> PathBuf {
    positions::default_path().with_file_name("last_job.txt")
}

fn save_last_job(job_id: &str, url: &str) {
    let p = last_job_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&p, format!("{job_id}\n{url}\n"));
}

fn load_last_job() -> Option<(String, String)> {
    let text = std::fs::read_to_string(last_job_path()).ok()?;
    let mut lines = text.lines();
    let id = lines.next()?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let url = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:8765")
        .to_string();
    Some((id, url))
}

/// 从偏好里恢复速度；缺失、损坏、非有限值都回原速，越界值钳到边界。
fn preferred_speed(prefs: &Prefs) -> f64 {
    prefs
        .get("speed")
        .and_then(|s| s.parse::<f64>().ok())
        .map(ui::clamp_speed)
        .unwrap_or(ui::SPEED_DEFAULT)
}

/// 后端上这个任务还在吗——双击启动时用它决定要不要接着上次的任务。
/// 超时给得很短：后端没起的话不该让窗口干等。
fn job_alive(ep: &http::Endpoint, job_id: &str) -> bool {
    matches!(
        http::get(
            ep,
            &format!("/api/jobs/{job_id}/state"),
            None,
            Duration::from_millis(800)
        ),
        Ok(r) if r.status == 200
    )
}

struct Args {
    media: PathBuf,
    subtitle: Option<PathBuf>,
    mute: bool,
    start: Option<f64>,
    pause: bool,
    /// 工作台模式：跟本机的 subtrans 工作台联动
    workbench: Option<String>,
    /// 工作台后端地址
    workbench_url: String,
    /// 画面怎么显示
    video_mode: VideoMode,
    /// 只打印能力清单然后退出
    describe: bool,
    /// AI 接入通道（控制通道 / MCP）
    control: Option<control::Mode>,
    /// 不开窗口
    no_window: bool,
}

fn parse_args() -> Result<Option<Args>> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // 不带参数也要能开窗口：界面里的「新建转录…」就是入口，
    // 以前这里直接打用法退出，等于必须先有一个文件才能启动
    let mut media: Option<PathBuf> = None;
    let mut subtitle: Option<PathBuf> = None;
    let mut mute = false;
    let mut pause = false;
    let mut start: Option<f64> = None;
    let mut workbench: Option<String> = None;
    let mut workbench_url = "127.0.0.1:8765".to_string();
    // 默认使用 mpv 直接渲染：本机实测 d3d11va 零丢帧。
    // render-api 的 FBO 路径会回读/软解，持续丢帧，仅保留为兼容/实验选项。
    let mut video_mode = VideoMode::Legacy;
    let mut describe = false;
    let mut control: Option<control::Mode> = None;
    let mut no_window = false;
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "-h" | "--help" => return Ok(None),
            "--mute" => mute = true,
            "--pause" => pause = true,
            // 兼容旧参数：现在默认就是 Legacy；--render-api 显式选择实验路径。
            "--legacy-video" => video_mode = VideoMode::Legacy,
            "--render-api" => video_mode = VideoMode::RenderApi,
            "--describe" => describe = true,
            "--no-window" => no_window = true,
            "--mcp" => control = Some(control::Mode::Mcp),
            "--control" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--control 后面要跟通道名（目前支持 stdio）"))?;
                if v != "stdio" {
                    return Err(anyhow!("--control 只支持 stdio（收到的是 {v}）"));
                }
                control = Some(control::Mode::Control);
            }
            "--workbench" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--workbench 后面要跟任务 id"))?;
                workbench = Some(v.clone());
            }
            "--workbench-url" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--workbench-url 后面要跟地址"))?;
                workbench_url = v.clone();
            }
            "--start" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--start 后面要跟秒数"))?
                    .parse::<f64>()
                    .map_err(|_| anyhow!("--start 要一个数字（秒）"))?;
                start = Some(v);
            }
            "--sub" => {
                i += 1;
                let p = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--sub 后面要跟字幕文件路径"))?;
                subtitle = Some(PathBuf::from(p));
            }
            other => {
                if media.is_some() {
                    return Err(anyhow!("只能播一个文件（多余的参数：{other}）"));
                }
                media = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    // 工作台模式不需要给媒体文件：视频从后端拉
    let media = media.unwrap_or_else(|| PathBuf::from(""));
    Ok(Some(Args {
        media,
        subtitle,
        mute,
        start,
        pause,
        workbench,
        workbench_url,
        video_mode,
        describe,
        control,
        no_window,
    }))
}

/// 画面怎么显示
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VideoMode {
    /// 老路子：mpv 自己开子窗口（画面是独立 HWND，UI 只能在窗口上「分带」）
    Legacy,
    /// 新路子：render API，画面画进纹理，UI 可以直接叠在画面上
    RenderApi,
}

/// 后台样式请求的结果。
enum StyleResult {
    Loaded(Result<style::SubStyle, String>),
    Saved(Result<style::SubStyle, String>),
}

/// 整个应用状态
struct PlayerApp {
    window: Option<Window>,
    player: Option<MpvEngine>,
    /// 给 mpv 画面的子窗口容器
    video_host: Option<VideoHost>,
    dll: PathBuf,
    media: PathBuf,
    subtitle: Option<PathBuf>,
    mute: bool,
    /// 目标播放速度；引擎尚未初始化时也先记在这里
    speed: f64,
    pause: bool,
    title: String,
    last_print: Instant,
    last_line: String,
    /// --start 指定的起播位置：等文件加载完再 seek
    pending_seek: Option<f64>,
    /// 解析出来的字幕时间轴（用于进度条刻度和当前行显示）
    subtitles: Subtitles,
    /// 播放队列及当前项索引
    playlist: playlist::Playlist,
    /// egui 渲染器
    gui: Option<Gui>,
    /// 拖放进来的文件（等下一帧处理）
    pending_drop: Vec<PathBuf>,
    /// 界面消息（右下角浮层）
    toast: Option<(String, Instant)>,
    /// 窗口在全屏吗
    fullscreen: bool,
    /// 当前按着哪些修饰键（Ctrl/Alt 的组合不该触发单键快捷键）
    mods: winit::keyboard::ModifiersState,
    /// 播放列表面板展开
    show_playlist: bool,
    /// 引擎描述
    engine_desc: String,
    /// 等文件加载完再挂上的字幕
    pending_subtitle: Option<PathBuf>,
    /// 工作台联动（None = 独立播放）
    workbench: Option<workbench::Workbench>,
    /// 工作台后端地址（AI 接入时用来操作任务：不绑定任务也能用）
    backend: http::Endpoint,
    /// 工作台状态摘要，显示在顶栏
    wb_status: String,
    /// 工作台里的源文件名（顶栏显示用）
    wb_source: String,
    /// 字幕表（挂着工作台任务时才有）
    table: Option<table::SegTable>,
    /// 首次/切换任务的整表加载在后台进行；结果按 job_id 校验后才采用。
    table_load_rx: mpsc::Receiver<table::LoadResult>,
    table_load_tx: mpsc::Sender<table::LoadResult>,
    table_load_in_flight: Option<u64>,
    table_load_generation: u64,
    /// 字幕表展开着吗
    show_table: bool,
    /// 字幕样式（后端是唯一真源，这里只是缓存 + 面板上的当前值）
    sub_style: style::SubStyle,
    /// 样式面板展开着吗
    style_open: bool,
    /// 样式改过、还没推回后端（防抖用）
    style_edit_at: Option<Instant>,
    /// 已经从后端拉到过样式了吗（启动时后端可能还没起，见 fetch_style）
    style_loaded: bool,
    /// 上次尝试拉样式的时间（失败后隔 5 秒再试，别每帧打后端）
    last_style_try: Instant,
    /// 后台样式读取/保存结果；网络请求绝不能阻塞 UI 线程。
    style_rx: mpsc::Receiver<StyleResult>,
    style_tx: mpsc::Sender<StyleResult>,
    style_load_in_flight: bool,
    style_save_in_flight: bool,
    /// 媒体已经加载完成（sub-add 必须等这个）
    media_loaded: bool,
    /// 断点记忆：各片子的播放位置
    positions: Positions,
    /// 用户偏好（存盘格式/内容类型这些要跨次启动记住的）
    prefs: Prefs,
    /// 当前媒体的断点键（路径或 job:<id>）
    position_key: String,
    /// 上次存断点的时间
    last_position_save: Instant,
    /// 上次发出 seek 的时间（拖动时用来节流）
    last_seek_at: Option<Instant>,
    /// 最近一次已发出的目标，避免同一点击/重复事件反复 seek
    last_seek_target: Option<f64>,
    /// 节流期间最新的拖动目标，后续帧补上
    pending_seek_target: Option<f64>,
    /// seek / 切媒体后即使 mpv 尚未回调新帧，也强制往 FBO 画一次
    force_video_redraw: bool,
    /// 上一帧开始时间，用于把绘制耗时排除在定时间隔之外
    frame_started: Instant,
    /// 实际重绘间隔（由显示器刷新率决定，夹在 30–120Hz）
    frame_interval: Duration,
    /// 性能诊断：上一次输出统计的时间和帧数
    perf_stats_at: Instant,
    perf_frames: u32,
    /// 画面怎么显示
    video_mode: VideoMode,
    /// 当前媒体有没有视频轨（纯音频时视频区改成字幕舞台）
    has_video: bool,
    /// 连续几次探测都说「没有视频轨」——判成纯音频要两次，见 `note_video_stream`
    audio_misses: u8,
    /// AI 接入通道（None = 不接受外部命令）
    control: Option<control::Channel>,
    /// 通道类型
    control_mode: Option<control::Mode>,
    /// 外部命令要求退出
    exit_requested: bool,
    /// 不开窗口（无界面模式）
    no_window: bool,
}

/// glutin 的窗口 surface（类型别名太长，藏起来）
type GlSurface = <WglDisplay as glutin::display::GlDisplay>::WindowSurface;
/// glutin 的 GL 上下文
type GlContext = <WglDisplay as glutin::display::GlDisplay>::NotCurrentContext;
/// 当前（已绑定）的上下文
type GlCurrent = <GlContext as glutin::context::NotCurrentGlContext>::PossiblyCurrentContext;

/// GUI 相关的东西放一起，方便整体 drop
struct Gui {
    ctx: egui::Context,
    egui_glow: egui_glow::EguiGlow,
    /// GL 上下文本身。必须留着：它一掉，egui 的 painter 就没东西可画了
    _gl: Arc<glow::Context>,
    /// glutin 的窗口 surface
    surface: GlSurface,
    /// 当前上下文
    context: GlCurrent,
    /// 视频区（客户区坐标，物理像素）——老路子用来挪 mpv 的子窗口
    video_rect: HostRect,
    /// 画面落点（render API 模式）
    video: VideoSurface,
    /// 上一帧的视频区（点坐标）——用来算 FBO 该开多大
    video_rect_pts: egui::Rect,
    /// OpenGL 函数查找器：mpv 的 render API 要用，
    /// 它必须活到 render context 销毁为止，所以放这儿不丢
    gl_loader: Arc<GlLoader>,
}

/// OpenGL 函数指针的来源。
///
/// mpv 的 render API 需要一个 get_proc_address 回调，
/// 我们把 glutin 的 WglDisplay 借出去。
struct GlLoader {
    display: WglDisplay,
}

impl GlLoader {
    fn get_proc(&self, name: &str) -> *const std::ffi::c_void {
        let c = std::ffi::CString::new(name).unwrap_or_default();
        self.display.get_proc_address(&c)
    }
}

/// mpv 通过它拿 OpenGL 函数指针
unsafe extern "C" fn gl_get_proc_address(
    ctx: *mut std::ffi::c_void,
    name: *const std::ffi::c_char,
) -> *mut std::ffi::c_void {
    if ctx.is_null() || name.is_null() {
        return std::ptr::null_mut();
    }
    let loader = &*(ctx as *const GlLoader);
    let name = std::ffi::CStr::from_ptr(name);
    loader.get_proc(name.to_str().unwrap_or("")) as *mut std::ffi::c_void
}

impl PlayerApp {
    /// 改播放速度并可跨次启动记住。引擎没初始化时只更新目标值，
    /// resumed / FileLoaded 会再同步给 mpv。
    fn set_speed(&mut self, speed: f64, remember: bool) -> Result<f64, String> {
        let speed = ui::clamp_speed(speed);
        if let Some(p) = self.player.as_mut() {
            p.set_speed(speed)
                .map_err(|e| format!("设置播放速度失败：{e:#}"))?;
        }
        self.speed = speed;
        if remember {
            self.prefs.set("speed", &ui::format_speed(speed));
            self.prefs.save();
        }
        Ok(speed)
    }

    fn nudge_speed(&mut self, direction: i32) {
        let target = if direction == 0 {
            ui::SPEED_DEFAULT
        } else {
            ui::step_speed(self.speed, direction)
        };
        match self.set_speed(target, true) {
            Ok(v) => self.toast(format!("播放速度 {}×", ui::format_speed(v))),
            Err(e) => self.toast(e),
        }
    }

    /// 把目标速度重新写给引擎：mpv 切文件后以这一设置为准。
    fn sync_speed_to_engine(&mut self) {
        if let Some(p) = self.player.as_mut() {
            if let Err(e) = p.set_speed(self.speed) {
                eprintln!("同步播放速度失败：{e:#}");
            }
        }
    }

    fn update_frame_pacing(&mut self) {
        let mhz = self
            .window
            .as_ref()
            .and_then(|w| w.current_monitor())
            .and_then(|m| m.refresh_rate_millihertz());
        self.frame_interval = frame_interval_for_refresh(mhz);
    }

    fn handle_key(&mut self, key: Key) {
        // 速度快捷键不需要先拿到引擎：无窗口/延迟初始化时也能先记目标值。
        match key {
            Key::Character(c) if c.as_str() == "[" => {
                self.nudge_speed(-1);
                return;
            }
            Key::Character(c) if c.as_str() == "]" => {
                self.nudge_speed(1);
                return;
            }
            Key::Character(c) if c.as_str() == "0" => {
                self.nudge_speed(0);
                return;
            }
            _ => {}
        }
        let Some(p) = self.player.as_mut() else {
            return;
        };
        match key {
            Key::Named(NamedKey::Space) => {
                let paused = p.is_paused();
                let _ = p.set_pause(!paused);
            }
            Key::Named(NamedKey::ArrowLeft) => {
                let _ = p.seek(p.position() - 5.0);
            }
            Key::Named(NamedKey::ArrowRight) => {
                let _ = p.seek(p.position() + 5.0);
            }
            Key::Named(NamedKey::ArrowUp) => {
                let _ = p.set_volume((p.volume() + 5.0).min(130.0));
            }
            Key::Named(NamedKey::ArrowDown) => {
                let _ = p.set_volume((p.volume() - 5.0).max(0.0));
            }
            Key::Character(c) if c.as_str() == "m" || c.as_str() == "M" => {
                let muted = p.is_muted();
                let _ = p.set_mute(!muted);
            }
            Key::Character(c) if c.as_str() == "f" || c.as_str() == "F" => {
                self.toggle_fullscreen();
            }
            Key::Character(c) if c.as_str() == "l" || c.as_str() == "L" => {
                self.show_playlist = !self.show_playlist;
            }
            Key::Character(c) if c.as_str() == "t" || c.as_str() == "T" => {
                if self.table.is_some() {
                    self.show_table = !self.show_table;
                }
            }
            _ => {}
        }
    }

    fn toggle_fullscreen(&mut self) {
        let Some(w) = self.window.as_ref() else {
            return;
        };
        self.fullscreen = !self.fullscreen;
        if self.fullscreen {
            let _ = w.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        } else {
            let _ = w.set_fullscreen(None);
        }
    }

    /// 收一次「有没有视频轨」的探测结果。
    ///
    /// 判成纯音频要连着两次看到「没有视频」：文件刚加载完那一瞬
    /// `track-list` 可能还是空的，一次就信会让画面闪一下字幕舞台。
    fn note_video_stream(&mut self, probe: Option<bool>) {
        match probe {
            Some(true) => {
                if !self.has_video {
                    eprintln!("检测到视频轨：恢复画面");
                }
                self.has_video = true;
                self.audio_misses = 0;
            }
            Some(false) => {
                self.audio_misses = self.audio_misses.saturating_add(1);
                if self.audio_misses >= 2 && self.has_video {
                    self.has_video = false;
                    eprintln!("没有视频轨：按纯音频显示（字幕画在画面中央）");
                }
            }
            // 还读不出来（没加载完）：保持原样，别拿「不知道」当「没有」
            None => {}
        }
    }

    /// 这一刻该显示的那一句：主行 + 译文。
    ///
    /// 工作台任务用字幕表（正文和译文都在那儿，改完立刻反映到画面）；
    /// 独立播放只有外挂字幕的原文，译文留空。
    fn current_caption(&self, pos: f64) -> Option<Caption> {
        caption_at(self.table.as_ref(), &self.subtitles, pos)
    }

    /// 把字幕表里还没落盘的修改写回当前任务。
    /// 切换任务/本地媒体前调用，不能直接把旧表覆盖掉。
    fn save_pending_table(&mut self) -> Result<(), String> {
        let Some(t) = self.table.as_mut() else {
            return Ok(());
        };
        if !t.editable() && (t.dirty || t.saving) {
            return Err("任务正在执行，字幕修改暂时无法保存".to_string());
        }
        // 等正在进行的后台请求收尾，避免紧接着发出第二个写请求。
        t.wait_for_save()?;
        if !t.dirty {
            return Ok(());
        }
        let ep = self.backend.clone();
        t.save(&ep)
    }

    /// 解除工作台绑定。旧任务的轮询、seek 指令和字幕表都必须一起撤掉，
    /// 否则它们会把旧字幕挂到新视频上、把播放位置报错任务。
    /// 调用前必须确认表里没有未落盘修改。
    fn clear_workbench_binding(&mut self) {
        self.workbench = None;
        self.table = None;
        // 让仍在途中的旧任务加载结果失效，防止写回已解除绑定的任务表。
        self.table_load_in_flight = None;
        self.show_table = false;
        self.wb_status.clear();
        self.wb_source.clear();
        // 媒体自身的 subtitle/subtitles/pending_subtitle 由打开或载入成功的
        // 调用方替换；打开失败时不能先清掉原任务的字幕状态。
    }

    /// 打开一个文件（并挂上同名字幕）。
    /// 工作台绑定会在确认旧字幕已保存、新媒体已打开后解除。
    fn open_media(&mut self, media: PathBuf, subtitle: Option<PathBuf>) -> Result<(), String> {
        if self.workbench.is_some() {
            if let Err(e) = self.save_pending_table() {
                let msg = format!("旧任务字幕还没保存，已取消切换：{e}");
                self.toast(msg.clone());
                return Err(msg);
            }
        }
        let Some(p) = self.player.as_mut() else {
            return Err("播放器还没准备好".to_string());
        };
        // 先下发打开命令；命令本身失败时保留原工作台状态。
        // 文件不存在、解码失败等异步错误要等 FileLoaded/EndFile，不在这一步判断。
        if let Err(e) = p.open(&media) {
            let msg = format!("打开失败：{e:#}");
            self.toast(msg.clone());
            return Err(msg);
        }
        self.clear_workbench_binding();
        // 直接打开的文件不再由列表当前项代表；play_index 成功后会重新设置。
        self.playlist.clear_current();
        // FileLoaded 可能晚于切换才到，先作废旧任务的待挂载字幕。
        self.pending_subtitle = None;
        // 同目录同名同扩展的字幕自动带上
        let sub = subtitle.or_else(|| find_sibling_subtitle(&media));
        self.media = media.clone();
        self.subtitle = sub.clone();
        self.subtitles = sub
            .as_ref()
            .map(|s| Subtitles::load(s))
            .unwrap_or_default();
        // 新文件还没加载完：sub-add 要等 FileLoaded
        self.media_loaded = false;
        // 换片子先按「有画面」算：视频文件不该在探到轨道之前闪一下字幕舞台
        self.has_video = true;
        self.audio_misses = 0;
        // 断点键换成这个片子的
        self.position_key = positions::media_key(&media);
        // 注意：不要清 pending_seek —— 命令行的 --start 是在 open_media 之前设好的，
        // 清掉它就丢了起播位置。切换文件时由 open_media 的调用方决定要不要重置。
        // 字幕要等文件加载完再挂（见 about_to_wait 里的 FileLoaded）
        self.pending_subtitle = sub;
        // 标题
        if let Some(w) = self.window.as_ref() {
            let name = media.file_name().unwrap_or_default().to_string_lossy();
            let _ = w.set_title(&format!("subtrans 播放器 — {name}"));
        }
        Ok(())
    }

    /// 加载最开始那份媒体（工作台模式拉后端流，独立模式用命令行给的文件）
    fn load_initial_media(&mut self) -> Result<(), String> {
        // ---- 工作台模式：视频直接拉后端的流式媒体，字幕靠轮询 ----
        if let Some(wb) = self.workbench.as_ref() {
            let url = wb.media_url();
            eprintln!("工作台模式：视频 {url}");
            if let Some(p) = self.player.as_mut() {
                p.open_url(&url)
                    .map_err(|e| format!("加载工作台视频失败：{e:#}"))?;
            }
            self.media = PathBuf::from(url);
            self.title = format!("subtrans 播放器 — 工作台 {}", wb.job_id());
            // 工作台任务的音频任务也要走纯音频逻辑：先按有画面算，探到再说
            self.has_video = true;
            self.audio_misses = 0;
            // 工作台任务的断点按任务 id 记
            self.position_key = positions::job_key(wb.job_id());
            if let Some(w) = self.window.as_ref() {
                let _ = w.set_title(&self.title);
            }
        } else if self.media.as_os_str().is_empty() {
            // 没有媒体：AI 接入模式下常见的开局，等命令来开文件
            eprintln!("没有媒体文件，等命令");
        } else {
            // 走统一入口，字幕才会被安排上
            // 命令行给的文件也进播放列表，这样列表里能看到它、能切回去
            let media = self.media.clone();
            let sub = self.subtitle.clone();
            self.playlist.push(playlist::Item::new(media.clone(), sub.clone()));
            match self.open_media(media, sub) {
                Ok(()) => {
                    self.playlist.set_current(0);
                }
                Err(e) => eprintln!("初始媒体打开失败：{e}"),
            }
        }
        Ok(())
    }

    /// 处理外部（AI）发来的命令：取出来、执行、写回应答
    fn drain_control(&mut self) {
        let Some(ch) = self.control.take() else {
            return;
        };
        let Some(mode) = self.control_mode else {
            self.control = Some(ch);
            return;
        };
        for inc in ch.take() {
            if matches!(&inc, control::Incoming::Eof) {
                // 对端把 stdin 关了：没得聊了，退出
                self.exit_requested = true;
                continue;
            }
            if let Some(line) = control::respond(mode, self, inc) {
                ch.write_line(&line);
            }
        }
        self.control = Some(ch);
    }

    /// 切到播放列表里的第 i 项。
    /// 返回 false 表示索引无效、引擎打开失败，或旧工作台字幕保存失败。
    fn play_index(&mut self, i: usize) -> bool {
        let Some(item) = self.playlist.items().get(i).cloned() else {
            return false;
        };
        match self.open_media(item.media, item.subtitle) {
            Ok(()) => {
                self.playlist.set_current(i);
                true
            }
            Err(_) => false,
        }
    }

    /// 把音视频加入队列；返回新增数量。重复路径不重复添加。
    fn enqueue_media(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let existing: Vec<PathBuf> = self
            .playlist
            .items()
            .iter()
            .map(|it| it.media.clone())
            .collect();
        let mut existing = existing;
        let mut added = 0;
        for media in paths {
            if existing.iter().any(|p| same_media_path(p, &media)) {
                continue;
            }
            let sub = find_sibling_subtitle(&media);
            self.playlist
                .push(playlist::Item::new(media.clone(), sub));
            existing.push(media);
            added += 1;
        }
        added
    }

    /// 从队列移除一项。只删列表记录，不删文件、不停止当前播放。
    fn remove_playlist_item(&mut self, index: usize) -> bool {
        let Some(was_current) = self.playlist.remove(index) else {
            return false;
        };
        if was_current {
            self.toast("已从列表移除当前项（继续播放，不删除磁盘文件）");
        }
        true
    }

    fn move_playlist_item(&mut self, index: usize, direction: i32) -> bool {
        self.playlist.move_by(index, direction).is_some()
    }

    /// 统一的进度跳转入口。
    ///
    /// - 普通点击/字幕定位：精确跳转，但同位置重复事件不重发；
    /// - 拖动预览：120ms 节流，被跳过的最新目标留到后面补；
    /// - 拖动结束：无视冷却，精确落到最终位置。
    fn seek_to(&mut self, target: f64, preview: bool, final_seek: bool) {
        if !target.is_finite() || target < 0.0 {
            return;
        }
        if final_seek {
            self.pending_seek_target = None;
        } else if let Some(last) = self.last_seek_target {
            if (last - target).abs() < 0.05 {
                self.pending_seek_target = None;
                return;
            }
        }

        let now = Instant::now();
        if preview && !final_seek {
            let throttled = self
                .last_seek_at
                .map(|at| now.duration_since(at) < Duration::from_millis(120))
                .unwrap_or(false);
            if throttled {
                self.pending_seek_target = Some(target);
                return;
            }
        }

        let Some(p) = self.player.as_mut() else {
            return;
        };
        if !preview && !final_seek && (p.position() - target).abs() < 0.25 {
            return;
        }
        if perf_logging_enabled() {
            eprintln!(
                "[perf] seek target={target:.3}s preview={preview} final={final_seek}"
            );
        }
        let started = Instant::now();
        let result = p.seek_with_mode(target, preview && !final_seek);
        perf_phase(if final_seek { "seek_final" } else { "seek" }, started, 4);
        if let Err(e) = result {
            eprintln!("seek 失败：{e:#}");
            return;
        }
        self.last_seek_at = Some(now);
        self.last_seek_target = Some(target);
        self.pending_seek_target = None;
    }

    /// 右下角弹个提示，3 秒后自动消失
    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    /// 后台拉取字幕样式。连接失败可能等待两秒多，绝不能占用 UI 线程。
    fn fetch_style(&mut self) {
        if self.style_load_in_flight {
            return;
        }
        self.style_load_in_flight = true;
        let ep = self.backend.clone();
        let tx = self.style_tx.clone();
        std::thread::spawn(move || {
            let result = style::SubStyle::load(&ep);
            let _ = tx.send(StyleResult::Loaded(result));
        });
    }

    /// 收集后台样式结果。读取结果若遇到用户正在编辑，直接丢弃，避免旧值覆盖。
    fn poll_style_results(&mut self) {
        while let Ok(result) = self.style_rx.try_recv() {
            match result {
                StyleResult::Loaded(Ok(s)) => {
                    self.style_load_in_flight = false;
                    if self.style_edit_at.is_none() && !self.style_save_in_flight {
                        self.sub_style = s;
                        self.style_loaded = true;
                    }
                }
                StyleResult::Loaded(Err(e)) => {
                    self.style_load_in_flight = false;
                    if self.style_loaded {
                        eprintln!("取字幕样式失败：{e}");
                    }
                }
                StyleResult::Saved(Ok(s)) => {
                    self.style_save_in_flight = false;
                    // 保存期间又改了：不能用旧响应覆盖界面上的新值，
                    // 下一轮 flush_style 会把最新值再存一次。
                    if self.style_edit_at.is_none() {
                        self.sub_style = s;
                    }
                    self.style_loaded = true;
                }
                StyleResult::Saved(Err(e)) => {
                    self.style_save_in_flight = false;
                    self.toast(format!("字幕样式保存失败：{e}"));
                }
            }
        }
    }

    /// 样式改完停手 400ms 后在后台推回后端；保存中不再并发发第二份。
    fn flush_style(&mut self) {
        if self.style_save_in_flight {
            return;
        }
        let Some(t) = self.style_edit_at else {
            return;
        };
        if t.elapsed() < Duration::from_millis(400) {
            return;
        }
        self.style_edit_at = None;
        self.style_save_in_flight = true;
        let ep = self.backend.clone();
        let style = self.sub_style.clone();
        let tx = self.style_tx.clone();
        std::thread::spawn(move || {
            let result = style::SubStyle::save(&ep, &style);
            let _ = tx.send(StyleResult::Saved(result));
        });
    }

    /// 整句平移 ±0.1 秒（键盘和表格里的按钮都走这儿）
    fn nudge_cue(&mut self, row: usize, delta: f64) {
        let Some(t) = self.table.as_mut() else {
            return;
        };
        if t.nudge(row, delta).is_none() {
            self.toast("这句挪不动了（到头了，或会盖到下一句开头）");
            return;
        }
        self.toast(format!(
            "第 {} 句{} 0.1 秒（未保存）",
            row + 1,
            if delta < 0.0 { "提前" } else { "推后" }
        ));
    }

    /// Alt+←/→ 的目标：手动选中行 → 正在输入的行 → 当前播放句
    fn nudge_selected(&mut self, delta: f64) {
        let row = self
            .table
            .as_ref()
            .and_then(|t| t.sel.or(t.focus_row).or(t.current));
        match row {
            Some(i) => self.nudge_cue(i, delta),
            None => self.toast("先点一行（或播到某句），再用 Alt+←/→ 微调"),
        }
    }

    /// 工作台轮询：字幕变了就热重载，状态变了就更新顶栏
    fn poll_workbench(&mut self) {
        // 先把工作台对象拿出来：轮询过程中要改 self 的别的字段，
        // 拿着 &mut self.workbench 的借用不放会撞车
        let Some(mut wb) = self.workbench.take() else {
            return;
        };
        // poll 只收取后台结果并在到期时发起请求，不会等待网络。
        let updates = wb.poll();
        for u in updates {
            match u {
                workbench::Update::SubtitleAdded(path) => {
                    if self.media_loaded {
                        eprintln!("工作台字幕已就绪，挂载：{}", path.display());
                        self.attach_subtitle(&path);
                    } else {
                        // 文件还没加载完，sub-add 会失败——等 FileLoaded 再挂
                        eprintln!("工作台字幕已就绪，等文件加载完再挂");
                        self.pending_subtitle = Some(path);
                    }
                }
                workbench::Update::SubtitleReloaded(path) => {
                    // 只有之前真的挂上去了才能重载
                    if self.media_loaded && self.subtitle.is_some() {
                        eprintln!("工作台字幕有更新，热重载");
                        if let Some(p) = self.player.as_mut() {
                            if let Err(e) = p.reload_subtitle(&path) {
                                eprintln!("热重载失败：{e:#}");
                            }
                        }
                        self.subtitles = Subtitles::load(&path);
                    }
                }
                workbench::Update::StateChanged => {
                    // 具体内容在循环结束后统一刷新（状态字符串在下面格式化）
                }
                workbench::Update::SeekRequested(t) => {
                    // 工作台点了某一句：跳过去
                    if self.media_loaded {
                        if let Some(p) = self.player.as_mut() {
                            let _ = p.seek(t);
                        }
                        eprintln!("工作台跳转到 {t:.1}s");
                        self.toast(format!("工作台跳转到 {}", hms(t)));
                    }
                }
            }
        }

        // 状态摘要统一刷新：即使这一轮状态没变，句数等显示也要是最新的
        if let Some(st) = wb.state() {
            self.wb_source = st.source_name.clone();
            self.wb_status = format!(
                "{} · {} 句{}",
                match st.status.as_str() {
                    "running" => "转录中",
                    "transcribed" => "待翻译",
                    "translating" => "翻译中",
                    "done" => "已完成",
                    "cancelled" => "已取消",
                    "interrupted" => "已中断",
                    other => other,
                },
                st.segments,
                if st.has_translation { " · 已翻译" } else { "" }
            );
        }
        // 字幕表：句数或状态变了就重拉一次。
        // 转录中字幕后半段会陆续出现，不重拉的话表一直只有开头那几句；
        // 有未落盘的改动时 SegTable::apply 自己会保住用户改过的行。
        if let Some(st) = wb.state() {
            let mut need = false;
            if let Some(t) = self.table.as_mut() {
                if t.job_id == wb.job_id() {
                    // 网页端可能随时调整整体偏移；不必等句数/状态变化才同步。
                    t.sub_offset = st.sub_offset;
                    // 有编辑/保存在途时不请求整表详情；等合并安全后再拉。
                    need = !t.dirty
                        && !t.saving
                        && (t.total != st.segments || t.status != st.status);
                }
            } else if self.table_load_in_flight.is_none() {
                // 启动时的首次加载失败后，状态轮询仍可触发重试。
                need = true;
            }
            if need {
                if let Some(t) = self.table.as_mut() {
                    t.request_refresh(&self.backend);
                } else if self.table_load_in_flight.is_none() {
                    self.load_table(wb.job_id());
                }
            }
        }

        // 把播放位置报回工作台（联动的反向通道）：
        // 网页端拿到这个位置就会把表格高亮跟着挪过来
        if let Some(p) = self.player.as_mut() {
            let (pos, dur, paused) = (p.position(), p.duration(), p.is_paused());
            wb.report_playback(pos, paused, dur);
        }
        self.workbench = Some(wb);
    }

    /// 该落盘就落盘（每帧调，`due_save` 自己判断停手够不够久）
    fn flush_table_edits(&mut self) {
        let ep = self.backend.clone();
        let mut events = Vec::new();
        {
            let Some(t) = self.table.as_mut() else {
                return;
            };
            // 先收后台结果，再判断是否该发下一轮；全程不等待网络。
            events.extend(t.poll_saves());
            if t.due_save() {
                t.request_save(&ep);
            }
            if let Some(e) = t.poll_refresh() {
                eprintln!("刷新字幕表失败：{e}");
            }
        }
        for event in events {
            // 错误在表头一直显示；只在第一次失败时弹一下，别每轮重试都弹。
            if let table::TableEvent::SaveFailed { message, notify: true } = event {
                self.toast(format!("字幕保存失败：{message}"));
            }
        }
    }

    /// 用户或 AI 主动载入本地字幕。
    /// 成功后退出旧任务绑定，避免后台轮询立刻把任务字幕又重载回来。
    fn load_external_subtitle(&mut self, path: &Path) -> Result<usize, String> {
        if self.workbench.is_some() {
            if let Err(e) = self.save_pending_table() {
                let msg = format!("旧任务字幕还没保存，已取消载入：{e}");
                self.toast(msg.clone());
                return Err(msg);
            }
        }
        let Some(p) = self.player.as_mut() else {
            return Err("播放器还没准备好".to_string());
        };
        if let Err(e) = p.load_subtitle(path) {
            return Err(format!("字幕加载失败：{e:#}"));
        }
        if self.workbench.is_some() {
            self.clear_workbench_binding();
        }
        self.pending_subtitle = None;
        self.subtitle = Some(path.to_path_buf());
        self.subtitles = Subtitles::load(path);
        Ok(self.subtitles.cues.len())
    }

    /// 把字幕挂到当前播放的媒体上
    fn attach_subtitle(&mut self, path: &Path) {
        let Some(p) = self.player.as_mut() else {
            return;
        };
        if let Err(e) = p.load_subtitle(path) {
            eprintln!("挂字幕失败：{e:#}");
            return;
        }
        // 本地字幕时间轴也更新一份，好让进度条有刻度
        self.subtitles = Subtitles::load(path);
        self.subtitle = Some(path.to_path_buf());
    }

    /// 主窗口的 HWND：文件对话框拿它当 owner，框才会跟着窗口、不被盖在后面
    #[cfg(windows)]
    fn hwnd(&self) -> isize {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(w) = self.window.as_ref() else {
            return 0;
        };
        match w.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        }
    }

    #[cfg(not(windows))]
    fn hwnd(&self) -> isize {
        0
    }

    /// 新建转录：选文件 → 起任务 → 把这个任务挂到播放器上。
    ///
    /// 走 `POST /api/local`，后端直接读原路径，不复制文件。
    /// 拖放保留原来的语义（只当本地播放），建任务只走这个入口。
    fn new_job(&mut self) {
        let Some(path) = dialog::pick_media(self.hwnd(), "选择要转录的视频 / 音频") else {
            return;   // 用户取消
        };
        let mut args = json::Value::object();
        args.set("path", json::Value::from(path.display().to_string()));
        let job_id = match caps::run(self, "job_start", &args) {
            Ok(v) => v
                .get("job_id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            Err(e) => {
                self.toast(format!("新建任务失败：{e}"));
                return;
            }
        };
        if job_id.is_empty() {
            self.toast("后端没有返回任务 id");
            return;
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let mut a2 = json::Value::object();
        a2.set("job_id", json::Value::from(job_id));
        match caps::run(self, "set_workbench_job", &a2) {
            Ok(_) => self.toast(format!("已开始转录：{name}")),
            // 任务已经建好了，只是没挂上播放器——别让用户以为白干了
            Err(e) => self.toast(format!("任务已创建，但没挂上播放器：{e}")),
        }
    }

    /// 后台载入一个任务的字幕表（切换任务/启动时调用）。
    /// 不在 UI 线程等待后端；迟到的旧任务响应会被丢弃。
    fn load_table(&mut self, job_id: &str) {
        self.table = None;
        self.show_table = false;
        self.table_load_generation = self.table_load_generation.wrapping_add(1);
        let generation = self.table_load_generation;
        self.table_load_in_flight = Some(generation);
        let ep = self.backend.clone();
        let tx = self.table_load_tx.clone();
        let job = job_id.to_string();
        std::thread::spawn(move || {
            let result = table::load_detail(&ep, &job);
            let _ = tx.send(table::LoadResult {
                job_id: job,
                generation,
                result,
            });
        });
    }

    fn poll_table_load(&mut self) {
        while let Ok(result) = self.table_load_rx.try_recv() {
            if self.table_load_in_flight != Some(result.generation) {
                continue;
            }
            self.table_load_in_flight = None;
            // 用户可能在请求期间已经切到别的任务；只接受当前绑定的这一份。
            if self
                .workbench
                .as_ref()
                .map(|w| w.job_id())
                != Some(result.job_id.as_str())
            {
                continue;
            }
            match result.result {
                Ok(mut t) => {
                    t.save_fmt =
                        table::norm_fmt(self.prefs.get_or("save_fmt", table::SAVE_FMT_DEFAULT));
                    t.save_kind = table::norm_kind(
                        self.prefs.get_or("save_kind", table::SAVE_KIND_DEFAULT),
                    );
                    eprintln!("字幕表已载入：{} 句（{}）", t.rows.len(), t.status);
                    self.table = Some(t);
                    self.show_table = true;
                }
                Err(e) => {
                    // 载不到表不该影响播放：下一轮状态变化会允许重试。
                    eprintln!("载入字幕表失败：{e}");
                    self.table = None;
                    self.show_table = false;
                }
            }
        }
    }

    /// 从后端重拉整表（丢掉本地改动）
    fn reload_table(&mut self) {
        let Some(job_id) = self.table.as_ref().map(|t| t.job_id.clone()) else {
            return;
        };
        if let Some(t) = self.table.as_ref() {
            if t.dirty {
                self.toast("还有改动没存上，先别重载");
                return;
            }
            if t.saving {
                self.toast("字幕正在保存，等完成后再重载");
                return;
            }
        }
        self.load_table(&job_id);
        self.toast("正在重新载入字幕…");
    }

    /// 把表里的改动落盘（失败时返回原因，成功返回 None）
    ///
    /// 编辑写回和「提交翻译/存文件」共用它：后两者必须先落盘，
    /// 否则后端用的是上一版文本。
    fn persist_table(&mut self) -> Option<String> {
        let ep = self.backend.clone();
        let Some(t) = self.table.as_mut() else {
            return None;
        };
        // 用户点击翻译/导出时必须等上一轮自动保存结束，再保存最新文本。
        if t.saving {
            if let Err(e) = t.wait_for_save() {
                return Some(e);
            }
        }
        if !t.dirty {
            return None;
        }
        t.save(&ep).err()
    }

    /// 提交翻译：先存改动，再让后端开跑
    fn submit_translate(&mut self, lang: String) {
        // 先把要用的值取出来：下面要 &mut self 调命令，不能挂着 &self.table
        let Some((job_id, editable, empty)) = self
            .table
            .as_ref()
            .map(|t| (t.job_id.clone(), t.editable(), t.rows.is_empty()))
        else {
            return;
        };
        if !editable {
            self.toast("任务正在执行，等这一段跑完再提交翻译");
            return;
        }
        if empty {
            self.toast("还没有字幕，没法翻译");
            return;
        }
        if let Some(t) = self.table.as_mut() {
            t.target_lang = lang.clone();
        }
        if let Some(e) = self.persist_table() {
            self.toast(format!("改动没存上，翻译没提交：{e}"));
            return;
        }
        let mut args = json::Value::object();
        args.set("job_id", json::Value::from(job_id));
        args.set("target_lang", json::Value::from(lang));
        match caps::run(self, "job_translate", &args) {
            Ok(_) => self.toast("已提交翻译，进度看顶栏"),
            Err(e) => self.toast(format!("提交翻译失败：{e}")),
        }
    }

    /// 存到源文件同目录
    ///
    /// 格式和内容都由表格头部的两个下拉决定（ASS/SRT/VTT/TTML/JSON/Markdown ×
    /// 双语/译文/原文）。后端 `save_subtitle` 是同一条路，所以「播完后顺手存一份
    /// 给别处用」不用再开网页。
    fn save_subtitle(&mut self) {
        let Some((job_id, empty, fmt, kind)) = self.table.as_ref().map(|t| {
            (
                t.job_id.clone(),
                t.rows.is_empty(),
                t.save_fmt.clone(),
                t.save_kind.clone(),
            )
        }) else {
            return;
        };
        if empty {
            self.toast("还没有字幕，没东西可存");
            return;
        }
        if let Some(e) = self.persist_table() {
            self.toast(format!("改动没存上，没写文件：{e}"));
            return;
        }
        // 顺手记一下这次的选择：用户选过 VTT，下次开播放器还是 VTT
        self.prefs.set("save_fmt", &fmt);
        self.prefs.set("save_kind", &kind);
        self.prefs.save();

        let mut args = json::Value::object();
        args.set("job_id", json::Value::from(job_id));
        args.set("kind", json::Value::from(kind.clone()));
        args.set("fmt", json::Value::from(fmt.clone()));
        match caps::run(self, "job_save", &args) {
            Ok(v) => {
                let path = v
                    .get("path")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                self.toast(format!("已存到 {path}"));
            }
            Err(e) => self.toast(format!("保存失败：{e}")),
        }
    }

    /// 该从哪儿续播（没有记录就 None）
    fn resume_position(&self) -> Option<f64> {        if self.position_key.is_empty() {
            return None;
        }
        self.positions.get(&self.position_key).map(|e| e.pos)
    }

    /// 定期把当前位置写进断点表
    fn save_position(&mut self) {
        if self.last_position_save.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.save_position_now();
    }

    /// 立刻把当前位置写进断点表（退出时用）
    fn save_position_now(&mut self) {
        self.last_position_save = Instant::now();
        if self.position_key.is_empty() {
            return;
        }
        let Some(p) = self.player.as_mut() else {
            return;
        };
        let pos = p.position();
        let dur = p.duration();
        if pos <= 0.0 || dur <= 0.0 {
            return;
        }
        let key = self.position_key.clone();
        self.positions.set(&key, pos, dur);
        self.positions.save();
    }

    /// render API 模式：把当前帧画进纹理。
    ///
    /// 返回给界面的是「纹理 id」。
    fn prepare_video(&mut self) -> Option<VideoImage> {
        if self.video_mode != VideoMode::RenderApi {
            return None;
        }
        let Some(gui) = self.gui.as_mut() else {
            return None;
        };

        // 画面区大小：上一帧的中央面板（差一帧，肉眼看不出来）
        let rect = if gui.video_rect_pts == egui::Rect::NOTHING {
            // 第一帧还没有布局结果，先拿整个窗口顶着
            let size = self
                .window
                .as_ref()
                .map(|w| w.inner_size())
                .unwrap_or_default();
            egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(size.width as f32, size.height as f32),
            )
        } else {
            gui.video_rect_pts
        };

        let ppp = gui.ctx.pixels_per_point();
        let w = (rect.width() * ppp).round() as u32;
        let h = (rect.height() * ppp).round() as u32;
        if w < 16 || h < 16 {
            return None;
        }

        // 尺寸变了要重建 FBO（纹理 id 保持不变，egui 那边不用改）。
        // 重建后的 FBO 内容是未定义的，必须强制 mpv 重画一次。
        let size_before = gui.video.size();
        if gui
            .video
            .ensure_size(&gui._gl, &mut gui.egui_glow.painter, w, h)
            .is_err()
        {
            return None;
        }
        let force = size_before != (w, h) || self.force_video_redraw;

        // 让 mpv 只在有新帧时把画面画进 FBO；暂停/静止时不重复做 GPU 转换。
        let fbo = gui.video.fbo();
        if let Some(p) = self.player.as_mut() {
            p.render_into(&fbo, force);
        }
        self.force_video_redraw = false;

        let Some(texture_id) = gui.video.texture_id() else {
            return None;
        };

        Some(VideoImage { texture_id })
    }

    /// 拖放进来的文件：视频/音频进播放列表，字幕跟着媒体走
    fn handle_dropped(&mut self, files: &[PathBuf]) {
        let mut media = Vec::new();
        for f in files {
            match classify_media(f) {
                MediaKind::Video | MediaKind::Audio => media.push(f.clone()),
                MediaKind::Subtitle => match self.load_external_subtitle(f) {
                    Ok(n) => self.toast(format!("已载入字幕（{n} 句）")),
                    Err(e) => self.toast(e),
                },
                MediaKind::Other => {}
            }
        }
        if !media.is_empty() {
            let first_new = self.playlist.len();
            let added = self.enqueue_media(media);
            if added > 0 {
                // 拖进来的第一个新文件直接播；切换被旧任务的未保存修改拦下时，
                // 文件仍留在列表里，用户保存后可以再点。
                if self.play_index(first_new) {
                    self.toast(format!("已加入 {added} 个文件"));
                }
            } else {
                self.toast("这些媒体已经在播放列表里");
            }
        }
    }

    /// 从系统文件框多选并加入队列；不自动切换、不打断当前播放。
    fn add_playlist_files(&mut self) {
        let paths = dialog::pick_media_files(self.hwnd(), "添加视频 / 音频到播放列表");
        let media: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| matches!(classify_media(p), MediaKind::Video | MediaKind::Audio))
            .collect();
        if media.is_empty() {
            return;
        }
        let added = self.enqueue_media(media);
        if added == 0 {
            self.toast("所选文件都已在播放列表里");
        } else {
            self.toast(format!("已加入 {added} 个文件；点击列表中的标题播放"));
        }
    }

    /// 画一帧 UI，并处理交互
    fn draw_ui(&mut self) {
        if self.gui.is_none() || self.window.is_none() {
            return;
        }

        // 收集状态
        let t = Instant::now();
        let (position, duration, volume, muted, paused) = match self.player.as_mut() {
            Some(p) => (
                p.position(),
                p.duration(),
                p.volume(),
                p.is_muted(),
                p.is_paused(),
            ),
            None => (0.0, 0.0, 100.0, false, true),
        };
        perf_phase("props", t, 8);
        // 工作台模式显示源文件名；独立模式显示本地文件名
        let media_name = if self.workbench.is_some() {
            if self.wb_source.is_empty() {
                "工作台".to_string()
            } else {
                self.wb_source.clone()
            }
        } else if self.media.as_os_str().is_empty() {
            // 空窗口开局：别在顶栏留一片空白
            "未打开文件".to_string()
        } else {
            self.media
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        };
        let toast = self
            .toast
            .as_ref()
            .filter(|(_, t)| t.elapsed() < Duration::from_secs(3))
            .map(|(m, _)| m.clone());
        let playlist: Vec<(String, bool)> = self
            .playlist
            .items()
            .iter()
            .enumerate()
            .map(|(i, it)| {
                (
                    it.media
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    self.playlist.current() == Some(i),
                )
            })
            .collect();
        let playlist_subs: Vec<Option<String>> = self
            .playlist
            .items()
            .iter()
            .map(|it| {
                it.subtitle
                    .as_ref()
                    .map(|s| s.display().to_string())
            })
            .collect();
        let tick_positions: Vec<f64> = match self.table.as_ref() {
            // 表里是 ASR 原始时间；进度条和 mpv 一样使用媒体时间轴。
            Some(t) => t
                .rows
                .iter()
                .map(|r| t.media_time(r.start))
                .collect(),
            None => self.subtitles.cues.iter().map(|c| c.start).collect(),
        };

        // ---- render API 模式：先把画面画进纹理，再让 egui 贴上去 ----
        // 顺序很重要：egui 采样的是纹理，纹理里得已经有画面。
        let video_img = self.prepare_video();

        let wb_state = self.workbench.as_ref().and_then(|w| w.state());
        // 只有真正在跑的阶段才显示进度条：转录完/翻译完停在 100% 没意义
        let wb_running = matches!(
            wb_state.map(|s| s.status.as_str()),
            Some("running") | Some("translating")
        );

        // 字幕表跟着播放位置挪高亮。正在输入时不让它跟着滚：
        // 否则播放往前走一句，正在改的那一行就被卷出视野。
        if let Some(t) = self.table.as_mut() {
            let typing = self
                .gui
                .as_ref()
                .map(|g| g.ctx.egui_wants_keyboard_input())
                .unwrap_or(false);
            if typing {
                t.current = t.row_at(position);
            } else {
                t.set_position(position);
            }
        }

        let st = UiState {
            media_name,
            engine_desc: self.engine_desc.clone(),
            // 工作台模式的句子在字幕表里，独立播放才看外挂字幕——
            // 顶栏那个「N 句」和音频舞台的空状态都要靠它
            subtitle_cues: self
                .table
                .as_ref()
                .map(|t| t.rows.len())
                .filter(|n| *n > 0)
                .unwrap_or(self.subtitles.cues.len()),
            position,
            duration,
            volume,
            muted,
            speed: self.speed,
            paused,
            fullscreen: self.fullscreen,
            show_playlist: self.show_playlist,
            playlist,
            playlist_subs,
            tick_positions,
            toast,
            workbench_status: if self.workbench.is_some() {
                Some(self.wb_status.clone())
            } else {
                None
            },
            workbench_progress: if wb_running {
                wb_state.map(|s| s.progress as f32)
            } else {
                None
            },
            workbench_stage: wb_state.map(|s| s.stage.clone()).unwrap_or_default(),
            has_table: self.table.is_some(),
            show_table: self.show_table && self.table.is_some(),
            sub_style: self.sub_style.clone(),
            style_open: self.style_open,
            video: video_img,
            audio_only: !self.has_video,
            // 纯音频时字幕由界面自己画；有画面就交给 mpv 的 libass
            caption: if self.has_video {
                None
            } else {
                self.current_caption(position)
            },
        };

        // 画 UI，拿到交互动作和视频区矩形
        // egui_glow.run 负责：取原始输入 -> 跑 UI -> 收集绘制指令
        let t = Instant::now();
        let mut actions: Vec<UiAction> = Vec::new();
        let mut video_rect_pts = egui::Rect::NOTHING;
        {
            let window = self.window.as_ref().unwrap();
            let gui = self.gui.as_mut().unwrap();
            let st = &st;
            let mut table = self.table.as_mut();
            gui.egui_glow.run(window, |ui| {
                let (acts, rect) = ui::draw(ui, st, table.as_deref_mut());
                actions.extend(acts);
                video_rect_pts = rect;
            });
        }

        perf_phase("egui_layout", t, 12);

        // 处理交互
        let t = Instant::now();
        for act in actions {
            match act {
                UiAction::TogglePlay => {
                    if let Some(p) = self.player.as_mut() {
                        let _ = p.set_pause(!p.is_paused());
                    }
                }
                UiAction::Seek(t) => self.seek_to(t, false, false),
                UiAction::SeekPreview(t) => self.seek_to(t, true, false),
                UiAction::SeekFinal(t) => self.seek_to(t, true, true),
                UiAction::SetVolume(v) => {
                    if let Some(p) = self.player.as_mut() {
                        let _ = p.set_volume(v);
                        if v > 0.0 && p.is_muted() {
                            let _ = p.set_mute(false);
                        }
                    }
                }
                UiAction::ToggleMute => {
                    if let Some(p) = self.player.as_mut() {
                        let _ = p.set_mute(!p.is_muted());
                    }
                }
                UiAction::SetSpeed(speed) => {
                    if let Err(e) = self.set_speed(speed, true) {
                        self.toast(e);
                    }
                }
                UiAction::ToggleFullscreen => self.toggle_fullscreen(),
                UiAction::TogglePlaylist => self.show_playlist = !self.show_playlist,
                UiAction::PlayIndex(i) => {
                    self.play_index(i);
                }
                UiAction::AddPlaylist => self.add_playlist_files(),
                UiAction::RemovePlaylist(i) => {
                    self.remove_playlist_item(i);
                }
                UiAction::MovePlaylist { index, direction } => {
                    self.move_playlist_item(index, direction);
                }
                UiAction::NewJob => self.new_job(),
                UiAction::ToggleTable => self.show_table = !self.show_table,
                UiAction::TranslateJob(lang) => self.submit_translate(lang),
                UiAction::SaveToMedia => self.save_subtitle(),
                // 下拉改了就落盘：不落的话下次启动又回到 ASS，用户会以为没记住
                UiAction::ExportChoice { fmt, kind } => {
                    self.prefs.set("save_fmt", &fmt);
                    self.prefs.set("save_kind", &kind);
                    self.prefs.save();
                }
                UiAction::ReloadTable => self.reload_table(),
                UiAction::Toast(msg) => self.toast(msg),
                UiAction::ToggleStyle => {
                    self.style_open = !self.style_open;
                    // 打开面板时顺手对齐一次后端（别的窗口可能改过）
                    if self.style_open && !self.style_loaded {
                        self.fetch_style();
                    }
                }
                UiAction::SetSubStyle(s) => {
                    self.sub_style = *s;
                    self.style_edit_at = Some(Instant::now());
                }
                UiAction::NudgeCue(row, delta) => self.nudge_cue(row, delta),
            }
        }

        perf_phase("actions", t, 12);

        // 视频区矩形换算成客户区物理像素，挪 mpv 的子窗口（老路子）
        let t = Instant::now();
        let ppp = self
            .gui
            .as_ref()
            .map(|g| g.ctx.pixels_per_point())
            .unwrap_or(1.0);
        let rect = HostRect {
            x: (video_rect_pts.min.x * ppp).round() as i32,
            y: (video_rect_pts.min.y * ppp).round() as i32,
            w: (video_rect_pts.width() * ppp).round() as i32,
            h: (video_rect_pts.height() * ppp).round() as i32,
        };
        // 下限保护：尺寸非法时别去动 mpv 的子窗口。
        // （展开/收起播放列表时矩形会瞬间变小，mpv 拿到 0 或负尺寸会出问题）
        if self.video_mode == VideoMode::Legacy && rect.w >= 16 && rect.h >= 16 {
            if let Some(host) = self.video_host.as_mut() {
                if rect != self.gui.as_ref().unwrap().video_rect {
                    host.set_rect(rect);
                    self.gui.as_mut().unwrap().video_rect = rect;
                }
                // 纯音频时这个子窗口里什么都画不出来，但它照样盖着主窗口一块：
                // 藏起来，让下面 egui 画的字幕舞台露出来
                host.show(self.has_video);
            }
        }

        // 记下这一帧的视频区：下一帧的 FBO 按它开多大
        if let Some(gui) = self.gui.as_mut() {
            gui.video_rect_pts = video_rect_pts;
        }

        perf_phase("host_rect", t, 12);

        // 画到屏幕上
        let window = self.window.as_ref().unwrap();
        let gui = self.gui.as_mut().unwrap();
        let t = Instant::now();
        gui.egui_glow.paint(window);
        perf_phase("egui_paint", t, 12);
        let t = Instant::now();
        {
            use glutin::surface::GlSurface;
            let _ = gui.surface.swap_buffers(&gui.context);
        }
        perf_phase("swap_buffers", t, 12);
    }
}

/// 拖进来的文件属于哪一类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Video,
    Audio,
    Subtitle,
    Other,
}

/// 列表去重：能规范化就按真实路径比，否则按平台的路径字符串比。
fn same_media_path(a: &Path, b: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return a == b;
    }
    #[cfg(windows)]
    {
        let a = a.to_string_lossy().replace('/', "\\").to_lowercase();
        let b = b.to_string_lossy().replace('/', "\\").to_lowercase();
        a == b
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// 按扩展名判断文件类型。
/// 音频名单与原生文件选择框、后端 `/api/media` 保持一致。
fn classify_media(path: &Path) -> MediaKind {
    match ext_of(path).as_str() {
        "mp4" | "mkv" | "avi" | "mov" | "flv" | "webm" | "m4v" | "wmv" | "ts" | "mpg" | "mpeg"
        | "m2ts" | "rmvb" | "3gp" => MediaKind::Video,
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" | "wma" | "aiff" => {
            MediaKind::Audio
        }
        "ass" | "ssa" | "srt" | "vtt" => MediaKind::Subtitle,
        _ => MediaKind::Other,
    }
}

/// 同目录找同名字幕（.ass/.srt）
fn find_sibling_subtitle(media: &Path) -> Option<PathBuf> {
    let stem = media.file_stem()?;
    let dir = media.parent()?;
    // ASS 优先（港片双语样式在那儿）
    for ext in ["ass", "srt", "ssa", "vtt"] {
        let p = dir.join(format!("{}.{}", stem.to_string_lossy(), ext));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// 这一刻该显示的那一句（纯音频时画在画面中央）。
///
/// 优先用字幕表：工作台任务的正文和译文都在那儿，而且是**当前**的一份
/// （表里改完字，画面立刻跟着变）；独立播放没有表，就用外挂字幕的原文。
fn caption_at(
    table: Option<&table::SegTable>,
    subs: &Subtitles,
    pos: f64,
) -> Option<Caption> {
    if let Some(t) = table {
        // row_covering 接收媒体时间，内部会减去整体字幕偏移。
        if let Some(i) = t.row_covering(pos) {
            let r = &t.rows[i];
            return Some(Caption {
                main: r.text.clone(),
                sub: r.translation.clone(),
            });
        }
    }
    let i = subs.cue_index_at(pos)?;
    Some(Caption {
        main: subs.cues[i].text.clone(),
        sub: String::new(),
    })
}

impl ApplicationHandler for PlayerApp {
    fn resumed(&mut self, elwt: &ActiveEventLoop) {
        if self.player.is_some() {
            return;
        }
        // 无界面模式：只建引擎，不开窗口。给 AI 驱动的场景用，
        // 不占屏幕也不出声。
        if self.no_window {
            let player = match MpvEngine::new_null(&self.dll) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("初始化 mpv 失败：{e:#}");
                    elwt.exit();
                    return;
                }
            };
            self.engine_desc = player.describe();
            eprintln!("{}", self.engine_desc);
            self.player = Some(player);
            self.sync_speed_to_engine();
            if self.load_initial_media().is_err() {
                elwt.exit();
            }
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0));
        // 注：winit 0.30 的文件拖放是默认开启的，没有 with_drag_and_drop 这个选项
        let window = match elwt.create_window(attrs) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("创建窗口失败：{e}");
                elwt.exit();
                return;
            }
        };

        // 窗口句柄：取 Win32 的 HWND
        let handle = match window.window_handle() {
            Ok(h) => h,
            Err(e) => {
                eprintln!("拿不到窗口句柄：{e:?}");
                elwt.exit();
                return;
            }
        };
        let hwnd = match handle.as_ref() {
            RawWindowHandle::Win32(h) => h.hwnd.get() as *mut std::ffi::c_void,
            _ => {
                eprintln!("这个版本只支持 Windows");
                elwt.exit();
                return;
            }
        };

        // ---- 建 OpenGL 上下文（egui 用）----
        let gui = match create_gui(elwt, &window) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("初始化 OpenGL 失败：{e:#}");
                elwt.exit();
                return;
            }
        };

        // ---- 建 mpv 引擎 ----
        // 两种画面方案：
        // - render API：画面画进我们自己的纹理，UI 能叠在画面上（悬浮 HUD）
        // - 老路子：mpv 自己开子窗口，UI 只能在窗口上分带
        let player = match self.video_mode {
            VideoMode::RenderApi => {
                let loader_ptr = Arc::as_ptr(&gui.gl_loader) as *mut std::ffi::c_void;
                match MpvEngine::new_render_api(&self.dll, gl_get_proc_address, loader_ptr) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("初始化 mpv render API 失败：{e:#}");
                        elwt.exit();
                        return;
                    }
                }
            }
            VideoMode::Legacy => {
                // ---- 建 mpv 的画面容器（子窗口）----
                let video_host = match VideoHost::new(hwnd) {
                    Some(v) => v,
                    None => {
                        eprintln!("创建视频容器窗口失败");
                        elwt.exit();
                        return;
                    }
                };
                let p = match MpvEngine::new(&self.dll, video_host.hwnd()) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("初始化 mpv 失败：{e:#}");
                        elwt.exit();
                        return;
                    }
                };
                self.video_host = Some(video_host);
                p
            }
        };
        self.engine_desc = player.describe();
        // stdout 上只能有协议内容，日志一律走 stderr
        eprintln!("{}", self.engine_desc);
        eprintln!(
            "视频输出：{}",
            match self.video_mode {
                VideoMode::Legacy => "mpv 直接渲染（低丢帧）",
                VideoMode::RenderApi => "OpenGL FBO（实验）",
            }
        );

        // 先加载一次命令行给的媒体
        self.player = Some(player);
        self.window = Some(window);
        self.gui = Some(gui);

        if self.load_initial_media().is_err() {
            elwt.exit();
            return;
        }

        self.sync_speed_to_engine();
        self.update_frame_pacing();

        if self.mute {
            if let Some(p) = self.player.as_mut() {
                let _ = p.set_mute(true);
            }
        }
        if self.pause {
            if let Some(p) = self.player.as_mut() {
                let _ = p.set_pause(true);
            }
        }
    }

    fn window_event(&mut self, elwt: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
            self.update_frame_pacing();
        }
        // egui 的输入先吃一遍；它说需要重绘就记下来
        let mut needs_repaint = false;
        if let Some(g) = self.gui.as_mut() {
            if let Some(w) = self.window.as_ref() {
                needs_repaint = g.egui_glow.on_window_event(w, &event).repaint;
            }
        }
        if needs_repaint {
            if let Some(g) = self.gui.as_ref() {
                g.ctx.request_repaint();
            }
        }
        match event {
            WindowEvent::CloseRequested => {
                self.player.take();
                elwt.exit();
            }
            WindowEvent::Resized(size) => {
                // 尺寸变了，GL surface 要跟上
                if let Some(g) = self.gui.as_mut() {
                    use glutin::surface::GlSurface;
                    let w = std::num::NonZeroU32::new(size.width.max(1)).unwrap();
                    let h = std::num::NonZeroU32::new(size.height.max(1)).unwrap();
                    g.surface.resize(&g.context, w, h);
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed || event.repeat {
                    return;
                }
                // Alt+←/→：把选中那一句整体挪 0.1 秒。
                // 正在输入框里打字时不抢（egui 那边 Alt+方向是词间跳）
                if self.mods.alt_key() && !self.mods.control_key() {
                    if let Some(g) = self.gui.as_ref() {
                        if g.ctx.egui_wants_keyboard_input() {
                            return;
                        }
                    }
                    match event.logical_key {
                        Key::Named(NamedKey::ArrowLeft) => self.nudge_selected(-0.1),
                        Key::Named(NamedKey::ArrowRight) => self.nudge_selected(0.1),
                        _ => {}
                    }
                    return;
                }
                // 带 Ctrl 的组合留给界面（Ctrl+F 查找等）：
                // 不然 Ctrl+F 会顺手把全屏也切了
                if self.mods.control_key() || self.mods.alt_key() {
                    return;
                }
                // egui 想要焦点时不抢快捷键（比如正在输入框里打字）
                if let Some(g) = self.gui.as_ref() {
                    if g.ctx.egui_wants_keyboard_input() {
                        return;
                    }
                }
                self.handle_key(event.logical_key);
            }
            WindowEvent::DroppedFile(path) => {
                self.pending_drop.push(path);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, elwt: &ActiveEventLoop) {
        // 上一帧从开始到这次回调的实际间隔，能抓住被平均 fps 掩盖的单次卡顿。
        let previous_frame = self.frame_started.elapsed();
        if perf_logging_enabled() && previous_frame >= Duration::from_millis(50) {
            eprintln!("[perf] slow frame interval: {}ms", previous_frame.as_millis());
        }
        // 从这里到下一次 about_to_wait 是一整帧。先记开始时间，
        // 末尾按「开始时间 + 一个显示间隔」调度，避免把绘制/垂直同步耗时
        // 额外加到固定 sleep 上（否则 60Hz + 33ms 会变成约 50ms 一帧）。
        self.frame_started = Instant::now();
        self.poll_style_results();
        self.poll_table_load();

        // ---- 外部命令（AI 接入）----
        self.drain_control();
        if self.exit_requested {
            elwt.exit();
            return;
        }

        // ---- 处理拖放 ----
        if !self.pending_drop.is_empty() {
            let files: Vec<PathBuf> = std::mem::take(&mut self.pending_drop);
            self.handle_dropped(&files);
        }

        // 补上拖动节流期间保留的最新目标；松手事件会走 final 分支直接定位。
        if let Some(target) = self.pending_seek_target {
            let due = self
                .last_seek_at
                .map(|at| at.elapsed() >= Duration::from_millis(120))
                .unwrap_or(true);
            if due {
                self.pending_seek_target = None;
                self.seek_to(target, true, false);
            }
        }

        // ---- 工作台轮询：字幕热重载 + 状态更新 ----
        let t = Instant::now();
        self.poll_workbench();
        perf_phase("workbench", t, 8);

        // ---- 断点记忆：定期存一下当前位置 ----
        let t = Instant::now();
        self.save_position();
        perf_phase("position", t, 8);

        // ---- 取 mpv 事件 ----
        let t = Instant::now();
        let events = match self.player.as_mut() {
            Some(p) => p.poll(),
            None => Vec::new(),
        };
        perf_phase("mpv_events", t, 8);
        for ev in events {
            match ev {
                EngineEvent::FileLoaded => {
                    eprintln!("文件已加载，开始播放");
                    self.media_loaded = true;
                    // 某些 mpv 版本/配置会在换文件后重置 speed，重新写一次。
                    self.sync_speed_to_engine();
                    // 这时候 track-list 才可靠：顺便定一下有没有画面
                    let probe = self.player.as_ref().and_then(|p| p.video_stream());
                    self.note_video_stream(probe);
                    // 字幕和跳转都得等文件真正加载完再做
                    if let Some(sub) = self.pending_subtitle.take() {
                        eprintln!("外挂字幕：{}", sub.display());
                        self.attach_subtitle(&sub);
                        let n = self.subtitles.cues.len();
                        self.toast(format!("已载入字幕（{n} 句）"));
                    }
                    if let Some(t) = self.pending_seek.take() {
                        if let Some(p) = self.player.as_mut() {
                            let _ = p.seek(t);
                            eprintln!("跳到 {t:.1}s");
                        }
                    } else if let Some(e) = self.resume_position() {
                        // 断点续播：上次看到哪儿，这次接着看
                        if let Some(p) = self.player.as_mut() {
                            let _ = p.seek(e);
                        }
                        eprintln!("断点续播：{:.1}s", e);
                        self.toast(format!("已续播到 {}", hms(e)));
                    }
                }
                EngineEvent::EndFile => {
                    eprintln!("播放结束");
                    // 看完了就把断点删掉，下次从头开始
                    if !self.position_key.is_empty() {
                        let key = self.position_key.clone();
                        self.positions.forget(&key);
                        self.positions.save();
                    }
                }
                EngineEvent::Idle => {}
                EngineEvent::Error(msg) => eprintln!("引擎错误：{msg}"),
            }
        }

        // 无窗口 AI 模式没有 draw_ui，但仍要持续推进 mpv 事件循环，
        // 否则属性缓存和 FileLoaded 处理都不会更新。
        if self.no_window {
            elwt.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(20),
            ));
            return;
        }

        // ---- 画 UI ----
        let t = Instant::now();
        self.draw_ui();
        perf_phase("draw_ui", t, 12);

        // ---- 字幕表：停手 800ms 后落盘 ----
        let t = Instant::now();
        self.flush_table_edits();
        perf_phase("table_save", t, 12);

        // ---- 字幕样式：停手 400ms 后推回后端 ----
        // 顺便补一次懒加载：启动时后端可能还没起来
        if !self.style_loaded && self.last_style_try.elapsed() >= Duration::from_secs(5) {
            self.last_style_try = Instant::now();
            self.fetch_style();
        }
        let t = Instant::now();
        self.flush_style();
        perf_phase("style_http", t, 12);

        // ---- 状态行 ----
        // 顺便一秒探一次「有没有画面」：纯音频可能在 FileLoaded 之后才
        // 被 demuxer 报出来（网络流尤其），只在加载那一刻看一次容易看漏。
        let mut probe = None;
        if let Some(p) = self.player.as_mut() {
            if self.last_print.elapsed() >= Duration::from_secs(1) {
                self.last_print = Instant::now();
                let line = format!(
                    "  {} / {}  vol {:.0}  {}",
                    hms(p.position()),
                    hms(p.duration()),
                    p.volume(),
                    if p.is_paused() { "暂停" } else { "播放中" }
                );
                if line != self.last_line {
                    self.last_line = line.clone();
                    eprintln!("{line}");
                }
                // 已确认有画面后不必每秒读 track-list；切媒体时会重置状态并重新探测。
                if !self.has_video {
                    probe = p.video_stream();
                }
            }
        }
        self.note_video_stream(probe);

        self.perf_frames = self.perf_frames.saturating_add(1);
        if perf_logging_enabled() && self.perf_stats_at.elapsed() >= Duration::from_secs(5) {
            let secs = self.perf_stats_at.elapsed().as_secs_f64().max(0.001);
            let ui_fps = self.perf_frames as f64 / secs;
            let mpv_stats = self
                .player
                .as_ref()
                .map(|p| p.performance_stats())
                .unwrap_or_default();
            eprintln!("[perf] UI {ui_fps:.1} fps, target {:?}{mpv_stats}", self.frame_interval);
            self.perf_stats_at = Instant::now();
            self.perf_frames = 0;
        }

        // 绘制本身可能花掉数毫秒，垂直同步还可能等一个刷新周期；
        // 截止时间从帧首算，而不是从交换缓冲之后再 sleep。
        let next = self.frame_started + self.frame_interval;
        let now = Instant::now();
        let next = if next <= now {
            // 这一帧已经超时：让出至少 1ms，避免在慢机器上完全独占事件循环。
            now + Duration::from_millis(1)
        } else {
            next
        };
        elwt.set_control_flow(ControlFlow::WaitUntil(next));
    }

    fn exiting(&mut self, _elwt: &ActiveEventLoop) {
        // 退出前把还没落盘的字幕改动写掉：防抖那 800ms 里关窗口不该丢东西
        if self.persist_table().is_some() {
            eprintln!("退出时字幕改动没存上");
        }
        // 退出前把当前位置存下来（下次好续播）
        self.save_position_now();
        self.teardown();
    }
}

/// 按顺序把资源拆干净。
///
/// 顺序是硬要求，不能随便调换：
/// 1. mpv 的 render context —— mpv 文档要求它先于 mpv 核心销毁；
///    它又是拿裸函数指针调 DLL 的，DLL 一旦先被卸载，
///    这个调用就是跳进已经释放的内存，进程当场崩掉。
/// 2. 我们自己的 GL 对象（FBO）—— 要趁 GL 上下文还 current 的时候删。
/// 3. mpv 核心 —— 之后 libmpv.dll 才被卸载。
/// 4. glutin 的 surface 和 GL 上下文 —— 都要在窗口还活着的时候销毁。
/// 5. 窗口 —— 最后。
///
/// 调多少次都安全：每一步都是 take，第二次就是空转。
impl PlayerApp {
    fn teardown(&mut self) {
        if self.window.is_none() && self.player.is_none() && self.gui.is_none() {
            return;
        }
        eprintln!("退出清理：开始");

        // 1. mpv 的 render context（GL 上下文还 current，DLL 还加载着）
        if let Some(p) = self.player.as_mut() {
            p.shutdown_render();
        }

        // 2. 我们自己的 GL 对象
        if let Some(g) = self.gui.as_mut() {
            g.video.destroy(&g._gl, &mut g.egui_glow.painter);
            g.egui_glow.destroy();
        }

        // 3. mpv 核心（render context 已经释放，这时候销毁才安全）
        self.player.take();

        // 4. surface 和 GL 上下文（窗口还在）
        drop(self.gui.take());
        self.video_host.take();

        // 5. 窗口
        self.window.take();
        eprintln!("退出清理：完成");
    }
}

/// 兜底：不管怎么退出（正常关窗、事件循环报错、被外部 kill），
/// 资源都按正确的顺序拆一遍。
impl Drop for PlayerApp {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// 建 OpenGL 上下文 + egui 渲染器
fn create_gui(elwt: &ActiveEventLoop, window: &Window) -> Result<Gui> {
    use glutin::config::ConfigTemplateBuilder;
    use glutin::context::NotCurrentGlContext;
    use glutin::display::GlDisplay;
    use glutin::surface::{SurfaceAttributesBuilder, WindowSurface};

    // glutin 0.32 全部走 trait：Display -> Config -> Context -> Surface
    let raw_display = elwt
        .display_handle()
        .map_err(|e| anyhow!("拿不到 display handle：{e:?}"))?
        .as_raw();
    let raw_window = window.window_handle()?.as_raw();
    // 安全：两个 handle 都由 winit 持有，生命周期覆盖整个事件循环
    let display = unsafe { WglDisplay::new(raw_display, Some(raw_window)) }?;
    // display 要活到 render context 销毁（mpv 的 get_proc_address 回调要用它），
    // 所以放进 Arc 里，后面交给 Gui 持有
    let loader = Arc::new(GlLoader { display });

    // 找 OpenGL 配置。
    // 关键：必须带上 compatible_with_native_window，
    // 否则 glutin 拿到的像素格式和这个窗口对不上，SetPixelFormat 会失败
    // （报 ERROR_INVALID_PIXEL_FORMAT）。
    let mut configs: Vec<_> = {
        let template = ConfigTemplateBuilder::new()
            .with_alpha_size(8)
            .with_depth_size(24)
            .compatible_with_native_window(raw_window)
            .build();
        unsafe { loader.display.find_configs(template)? }
            .collect()
    };
    if configs.is_empty() {
        // 退一步：不要 alpha 也不要 depth
        let template = ConfigTemplateBuilder::new()
            .compatible_with_native_window(raw_window)
            .build();
        configs = unsafe { loader.display.find_configs(template)? }.collect();
    }
    let config = configs
        .first()
        .ok_or_else(|| anyhow!("找不到可用的 OpenGL 配置"))?;

    // 上下文属性里带上窗口句柄：让 glutin 用窗口自己的 HDC 建上下文
    // （不传的话会用 config 的临时 HDC，后面再设像素格式就会失败）
    let attrs = glutin::context::ContextAttributesBuilder::new()
        .build(Some(raw_window));
    let not_current = unsafe { loader.display.create_context(&config, &attrs)? };
    eprintln!("GL: 上下文已创建");

    let size = window.inner_size();
    let w = std::num::NonZeroU32::new(size.width.max(1)).unwrap();
    let h = std::num::NonZeroU32::new(size.height.max(1)).unwrap();
    let surface_attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(raw_window, w, h);
    let surface = unsafe { loader.display.create_window_surface(&config, &surface_attrs)? };
    eprintln!("GL: surface 已创建");
    let current = not_current.make_current(&surface)?;
    // 垂直同步：避免 UI/mpv 在显示器刷新之间重复交换缓冲造成撕裂和排队。
    // 驱动若强制关闭，不影响程序运行。
    use glutin::surface::{GlSurface, SwapInterval};
    if let Err(e) = surface.set_swap_interval(&current, SwapInterval::Wait(std::num::NonZeroU32::MIN)) {
        eprintln!("警告：无法启用垂直同步：{e}");
    }
    eprintln!("GL: 上下文已绑定");

    // 安全：函数指针来自 glutin 加载的 opengl32.dll，进程存活期间一直有效
    let loader_for_gl = loader.clone();
    let gl = Arc::new(unsafe {
        glow::Context::from_loader_function(move |s| loader_for_gl.get_proc(s))
    });

    let native_pixels_per_point = window.scale_factor() as f32;
    let egui_glow = egui_glow::EguiGlow::new(
        elwt,
        gl.clone(),
        None,
        Some(native_pixels_per_point),
        true,
    );

    // 中文字体：egui 自带的没有中文
    let ctx = egui_glow.egui_ctx.clone();
    match fonts::install_cjk(&ctx) {
        Some(p) => eprintln!("界面字体：{p}"),
        None => eprintln!("警告：没找到系统中文字体，界面中文可能显示为方框"),
    }
    // 配色 / 圆角 / 间距 / 字阶：默认视觉太像调试工具，见 theme.rs
    theme::apply(&ctx);

    Ok(Gui {
        ctx,
        egui_glow,
        _gl: gl,
        surface,
        context: current,
        video_rect: HostRect {
            x: 0,
            y: 0,
            w: 16,
            h: 16,
        },
        video: VideoSurface::new(),
        video_rect_pts: egui::Rect::NOTHING,
        gl_loader: loader,
    })
}

/// 按显示器刷新率安排 UI 帧。取 30–120Hz：
/// 低于 30Hz 会让进度/字幕高亮明显发涩；高于 120Hz 对校对界面收益很小，
/// 却会增加 CPU 和输入法/表格的负担。
fn frame_interval_for_refresh(millihertz: Option<u32>) -> Duration {
    let mhz = millihertz.unwrap_or(60_000).clamp(30_000, 120_000);
    Duration::from_nanos(1_000_000_000_000 / u64::from(mhz))
}

fn perf_logging_enabled() -> bool {
    std::env::var("SUBT_PLAYER_PERF").as_deref() == Ok("1")
}

/// 慢路径诊断：只在开启 SUBT_PLAYER_PERF 且单阶段超过阈值时输出。
fn perf_phase(name: &str, started: Instant, threshold_ms: u128) {
    if perf_logging_enabled() {
        let ms = started.elapsed().as_millis();
        if ms >= threshold_ms {
            eprintln!("[perf] slow {name}: {ms}ms");
        }
    }
}

/// 把秒数格式化成 时:分:秒
fn hms(sec: f64) -> String {
    if !sec.is_finite() || sec < 0.0 {
        return "00:00".to_string();
    }
    let s = sec as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// 文件后缀（小写）
pub fn ext_of(p: &Path) -> String {
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn main() {
    // 双击启动就别带黑窗口了（从终端启动时这里什么都不做）
    hide_own_console();

    // 崩溃时把位置打出来，别只留一个静默退出
    std::panic::set_hook(Box::new(|info| {
        let msg = format!(
            "panic: {info}\n位置: {}",
            std::backtrace::Backtrace::force_capture()
        );
        eprintln!("{msg}");
        // 控制台可能已经藏起来了，所以还要落一份文件
        if let Some(dir) = positions::default_path().parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(panic_log_path())
        {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(f, "[{ts}] {msg}");
        }
    }));

    if let Err(e) = run() {
        report_fatal(&e);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => {
            print!("{}", usage());
            return Ok(());
        }
        Err(e) => {
            eprintln!("参数错误：{e}\n\n{}", usage());
            std::process::exit(2);
        }
    };

    // 双击 exe（一个参数都没有）时接着上次的工作台任务。
    // 不然想用工作台就得开终端敲一条带任务 id 的命令，双击只能得到空窗口。
    if args.workbench.is_none()
        && args.control.is_none()
        && !args.describe
        && !args.no_window
        && args.media.as_os_str().is_empty()
        && args.subtitle.is_none()
    {
        if let Some((id, url)) = load_last_job() {
            if let Ok(ep) = http::Endpoint::parse(&url) {
                if job_alive(&ep, &id) {
                    eprintln!("接着上次的任务：{id} @ {url}");
                    args.workbench = Some(id);
                    args.workbench_url = url;
                } else {
                    eprintln!("上次的任务 {id} 不在了（后端没起或任务已删），开空窗口");
                }
            }
        }
    }

    if args.describe {
        // 能力清单：一份机器可读的自述，打完就走
        println!("{}", caps::manifest("").to_json());
        return Ok(());
    }
    // AI 接入模式、工作台模式、或者干脆没给文件（开空窗口等用户点「新建转录」）
    if args.workbench.is_none()
        && args.control.is_none()
        && !args.media.as_os_str().is_empty()
        && !args.media.exists()
    {
        return Err(anyhow!("文件不存在：{}", args.media.display()));
    }

    let dll = mpv::find_dll()?;
    eprintln!("libmpv: {}", dll.display());
    let media_desc = if args.media.as_os_str().is_empty() {
        "（无）".to_string()
    } else {
        args.media.display().to_string()
    };
    eprintln!(
        "参数：媒体={} 字幕={:?} 静音={} 起播={:?}",
        media_desc,
        args.subtitle.as_ref().map(|p| p.display().to_string()),
        args.mute,
        args.start
    );

    // 工作台后端地址：AI 接入时也用它（不绑定任务也能列任务、翻字幕）
    let backend_ep = http::Endpoint::parse(&args.workbench_url)
        .map_err(|e| anyhow!("工作台地址不对：{e}"))?;

    // 工作台模式：连上本机后端，后面靠轮询跟着转录进度跑
    let (workbench, wb_status) = match args.workbench.as_deref() {
        Some(job_id) => {
            let ep = backend_ep.clone();
            eprintln!("工作台：{} @ {}:{}", job_id, ep.host, ep.port);
            // 记下来，双击启动时直接回到这个任务
            save_last_job(job_id, &args.workbench_url);
            (
                Some(workbench::Workbench::new(ep, job_id)),
                "等待工作台…".to_string(),
            )
        }
        None => (None, String::new()),
    };

    // 字幕先解析好，进度条刻度和当前行显示都要用
    let subtitles = args
        .subtitle
        .as_ref()
        .map(|s| Subtitles::load(s))
        .unwrap_or_default();

    // AI 接入通道：先起好，后台线程就开始收命令了
    let channel = args.control.map(|mode| {
        eprintln!("通道：{}", match mode {
            control::Mode::Control => "JSON 控制通道（stdio）",
            control::Mode::Mcp => "MCP 服务器（stdio）",
        });
        control::Channel::start()
    });

    let event_loop = EventLoop::new()?;
    let prefs = Prefs::load_default();
    let speed = preferred_speed(&prefs);
    let (style_tx, style_rx) = mpsc::channel();
    let (table_load_tx, table_load_rx) = mpsc::channel();
    let mut app = PlayerApp {
        window: None,
        player: None,
        video_host: None,
        dll,
        media: args.media.clone(),
        subtitle: args.subtitle.clone(),
        mute: args.mute,
        speed,
        pause: args.pause,
        title: if args.media.as_os_str().is_empty() {
            "subtrans 播放器".to_string()
        } else {
            format!(
                "subtrans 播放器 — {}",
                args.media.file_name().unwrap_or_default().to_string_lossy()
            )
        },
        last_print: Instant::now(),
        last_line: String::new(),
        pending_seek: args.start,
        subtitles,
        playlist: playlist::Playlist::new(),
        gui: None,
        pending_drop: Vec::new(),
        toast: None,
        fullscreen: false,
        mods: winit::keyboard::ModifiersState::empty(),
        show_playlist: false,
        engine_desc: String::new(),
        pending_subtitle: None,
        workbench,
        backend: backend_ep,
        wb_status,
        wb_source: String::new(),
        table: None,
        table_load_rx,
        table_load_tx,
        table_load_in_flight: None,
        table_load_generation: 0,
        show_table: false,
        sub_style: style::SubStyle::default(),
        style_open: false,
        style_edit_at: None,
        style_loaded: false,
        last_style_try: Instant::now() - Duration::from_secs(10),
        style_rx,
        style_tx,
        style_load_in_flight: false,
        style_save_in_flight: false,
        media_loaded: false,
        positions: Positions::load_default(),
        prefs,
        position_key: String::new(),
        last_position_save: Instant::now(),
        last_seek_at: None,
        last_seek_target: None,
        pending_seek_target: None,
        force_video_redraw: true,
        frame_started: Instant::now(),
        frame_interval: Duration::from_millis(16),
        perf_stats_at: Instant::now(),
        perf_frames: 0,
        video_mode: args.video_mode,
        has_video: true,
        audio_misses: 0,
        control: channel,
        control_mode: args.control,
        exit_requested: false,
        no_window: args.no_window,
    };
    // 带 --workbench 启动时把字幕表也载进来：
    // 不然「打开播放器就看着一个任务」这条路只能看不能改，得再点一次按钮
    if let Some(job_id) = app.workbench.as_ref().map(|w| w.job_id().to_string()) {
        app.load_table(&job_id);
    }
    event_loop.run_app(&mut app).map_err(|e| anyhow!("事件循环退出：{e}"))?;
    Ok(())
}

#[cfg(test)]
impl PlayerApp {
    /// 造一个不带引擎的播放器：测命令分发用，不碰 mpv
    fn test_app() -> PlayerApp {
        let (style_tx, style_rx) = mpsc::channel();
        let (table_load_tx, table_load_rx) = mpsc::channel();
        PlayerApp {
            window: None,
            player: None,
            video_host: None,
            dll: PathBuf::new(),
            media: PathBuf::new(),
            subtitle: None,
            mute: false,
            speed: ui::SPEED_DEFAULT,
            pause: false,
            title: String::new(),
            last_print: Instant::now(),
            last_line: String::new(),
            pending_seek: None,
            subtitles: Subtitles::default(),
            playlist: playlist::Playlist::new(),
            gui: None,
            pending_drop: Vec::new(),
            toast: None,
            fullscreen: false,
            mods: winit::keyboard::ModifiersState::empty(),
            show_playlist: false,
            engine_desc: String::new(),
            pending_subtitle: None,
            workbench: None,
            backend: http::Endpoint::default(),
            wb_status: String::new(),
            wb_source: String::new(),
            table: None,
            table_load_rx,
            table_load_tx,
            table_load_in_flight: None,
            table_load_generation: 0,
            show_table: false,
            sub_style: style::SubStyle::default(),
            style_open: false,
            style_edit_at: None,
            style_loaded: false,
            last_style_try: Instant::now() - Duration::from_secs(10),
            style_rx,
            style_tx,
            style_load_in_flight: false,
            style_save_in_flight: false,
            media_loaded: false,
            positions: Positions::default(),
            prefs: Prefs::default(),
            position_key: String::new(),
            last_position_save: Instant::now(),
            last_seek_at: None,
            last_seek_target: None,
            pending_seek_target: None,
            force_video_redraw: true,
            frame_started: Instant::now(),
            frame_interval: Duration::from_millis(16),
            perf_stats_at: Instant::now(),
            perf_frames: 0,
            video_mode: VideoMode::RenderApi,
            has_video: true,
            audio_misses: 0,
            control: None,
            control_mode: None,
            exit_requested: false,
            no_window: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subs::Cue;

    fn test_table(job_id: &str) -> table::SegTable {
        table::SegTable {
            job_id: job_id.into(),
            rows: vec![table::SegRow {
                start: 1.0,
                end: 2.0,
                text: "表里的原文".into(),
                translation: "表里的译文".into(),
            }],
            total: 1,
            status: "transcribed".into(),
            sub_offset: 0.0,
            dirty: false,
            last_edit: None,
            saving: false,
            saved_at: None,
            error: None,
            follow: true,
            scroll_to: None,
            current: None,
            sel: None,
            target_lang: "zh".into(),
            save_fmt: table::SAVE_FMT_DEFAULT.into(),
            save_kind: table::SAVE_KIND_DEFAULT.into(),
            find: Default::default(),
            focus_row: None,
            io: Default::default(),
        }
    }

    #[test]
    fn enqueue_deduplicates_and_finds_sibling_subtitles() {
        let dir = std::env::temp_dir().join(format!(
            "subtrans_playlist_enqueue_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let media = dir.join("episode.mp4");
        let sub = dir.join("episode.ass");
        std::fs::write(&media, b"not-a-real-video").unwrap();
        std::fs::write(&sub, b"[Script Info]").unwrap();

        let mut app = PlayerApp::test_app();
        let added = app.enqueue_media(vec![media.clone(), media.clone()]);
        assert_eq!(added, 1, "同一批里的重复路径也要去掉");
        assert_eq!(app.playlist.len(), 1);
        assert_eq!(app.playlist.items()[0].subtitle, Some(sub));

        let added = app.enqueue_media(vec![media]);
        assert_eq!(added, 0);
        assert_eq!(app.playlist.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn speed_preference_recovers_from_bad_values() {
        let mut prefs = Prefs::open(std::env::temp_dir().join("subtrans_missing_speed_pref"));
        prefs.set("speed", "not-a-number");
        assert_eq!(preferred_speed(&prefs), 1.0);
        prefs.set("speed", "0.1");
        assert_eq!(preferred_speed(&prefs), 0.5);
        prefs.set("speed", "1.75");
        assert_eq!(preferred_speed(&prefs), 1.75);
    }

    #[test]
    fn classifies_dropped_files() {
        assert_eq!(classify_media(Path::new("a.mp4")), MediaKind::Video);
        assert_eq!(classify_media(Path::new("a.MKV")), MediaKind::Video);
        for ext in ["mp3", "wav", "flac", "m4a", "aac", "ogg", "opus", "wma", "aiff"] {
            assert_eq!(
                classify_media(Path::new(&format!("a.{ext}"))),
                MediaKind::Audio,
                "音频扩展名 {ext} 应该能拖入播放列表"
            );
        }
        assert_eq!(classify_media(Path::new("a.MP3")), MediaKind::Audio);
        assert_eq!(classify_media(Path::new("a.ass")), MediaKind::Subtitle);
        assert_eq!(classify_media(Path::new("a.srt")), MediaKind::Subtitle);
        assert_eq!(classify_media(Path::new("a.txt")), MediaKind::Other);
        assert_eq!(classify_media(Path::new("noext")), MediaKind::Other);
    }

    #[test]
    fn frame_pacing_tracks_display_refresh_with_bounds() {
        let at = |mhz| frame_interval_for_refresh(Some(mhz)).as_nanos();
        assert!((at(60_000) as i128 - 16_666_666).abs() <= 1);
        assert!((at(90_000) as i128 - 11_111_111).abs() <= 1);
        assert_eq!(at(144_000), at(120_000), "上限 120Hz");
        assert_eq!(at(240_000), at(120_000), "上限 120Hz");
        assert_eq!(at(15_000), at(30_000), "下限 30Hz");
        assert_eq!(
            frame_interval_for_refresh(None),
            frame_interval_for_refresh(Some(60_000))
        );
    }

    #[test]
    fn hms_formats_time() {
        assert_eq!(hms(0.0), "00:00:00");
        assert_eq!(hms(378.0), "00:06:18");
        assert_eq!(hms(8268.0), "02:17:48");
        assert_eq!(hms(-1.0), "00:00");
    }

    #[test]
    fn caps_state_reports_position() {
        let mut app = PlayerApp::test_app();
        let v = caps::run(&mut app, "state", &json::Value::object()).unwrap();
        assert_eq!(v.get("position").unwrap().as_f64(), Some(0.0));
        assert!(v.get("workbench").is_some());
    }

    #[test]
    fn caps_rejects_unknown_command() {
        let mut app = PlayerApp::test_app();
        let e = caps::run(&mut app, "没有这个", &json::Value::object()).unwrap_err();
        assert!(e.contains("没有这个命令"));
    }

    #[test]
    fn caps_seek_needs_a_target() {
        let mut app = PlayerApp::test_app();
        let e = caps::run(&mut app, "seek", &json::Value::object()).unwrap_err();
        assert!(e.contains("time"));
    }

    #[test]
    fn caps_quit_raises_exit_flag() {
        let mut app = PlayerApp::test_app();
        caps::run(&mut app, "quit", &json::Value::object()).unwrap();
        assert!(app.exit_requested);
    }

    /// 纯音频判定要「连着两次」：文件刚加载完那一瞬 track-list 可能还是空的，
    /// 一次就信会让画面闪一下字幕舞台再跳回来。
    #[test]
    fn audio_only_needs_two_misses() {
        let mut app = PlayerApp::test_app();
        assert!(app.has_video, "默认按有画面算，别在没探之前就改界面");

        app.note_video_stream(None);
        assert!(app.has_video, "读不出来不是「没有」");

        app.note_video_stream(Some(false));
        assert!(app.has_video, "第一次说没有，先别信");

        app.note_video_stream(Some(false));
        assert!(!app.has_video, "连着两次没有才判纯音频");

        // 换到有画面的文件：一次就恢复，不用等第二次
        app.note_video_stream(Some(true));
        assert!(app.has_video);
        assert_eq!(app.audio_misses, 0, "恢复后计数要清零");
    }

    /// 纯音频时画面中央那句从哪儿来：优先字幕表（带译文），
    /// 没有表就看外挂字幕（只有原文），两句之间要空着。
    #[test]
    fn caption_prefers_table_then_subtitles() {
        let subs = Subtitles {
            cues: vec![
                Cue {
                    start: 1.0,
                    end: 2.0,
                    text: "おはよう".into(),
                },
                Cue {
                    start: 3.0,
                    end: 4.0,
                    text: "またね".into(),
                },
            ],
        };
        // 没有字幕表：用外挂字幕的原文，译文留空
        let c = caption_at(None, &subs, 1.5).expect("这一句该显示");
        assert_eq!(c.main, "おはよう");
        assert_eq!(c.sub, "");
        // 空隙里什么都不显示（不然上一句会一直挂在画面上）
        assert!(caption_at(None, &subs, 2.5).is_none());
        // 第一句之前、最后一句之后也空着
        assert!(caption_at(None, &subs, 0.5).is_none());
        assert!(caption_at(None, &subs, 9.0).is_none());

        // 有字幕表时以表为准：译文跟着上，而且表里的时间和外挂字幕不一致
        // 时也该听表的（表的才是用户正在校对的那一份）
        let tb = test_table("j");
        let c = caption_at(Some(&tb), &subs, 1.5).expect("表里这一句该显示");
        assert_eq!(c.main, "表里的原文", "有字幕表时不能被外挂字幕顶掉");
        assert_eq!(c.sub, "表里的译文");
        // 表里没覆盖到的时候仍然可以回落到外挂字幕
        assert_eq!(caption_at(Some(&tb), &subs, 3.5).unwrap().main, "またね");
    }

    #[test]
    fn busy_workbench_blocks_local_open_and_keeps_binding() {
        let mut app = PlayerApp::test_app();
        app.workbench = Some(workbench::Workbench::new(app.backend.clone(), "old-job"));
        let mut t = test_table("old-job");
        t.status = "running".into();
        t.dirty = true;
        app.table = Some(t);

        let err = app
            .open_media(PathBuf::from("local.mp3"), None)
            .expect_err("执行中的任务不能在未保存编辑时切走");
        assert!(err.contains("正在执行"), "实际错误：{err}");
        assert_eq!(app.workbench.as_ref().unwrap().job_id(), "old-job");
        assert_eq!(app.table.as_ref().unwrap().job_id, "old-job");
        assert!(app.table.as_ref().unwrap().dirty);
    }

    #[test]
    fn same_workbench_job_is_idempotent() {
        let mut app = PlayerApp::test_app();
        app.workbench = Some(workbench::Workbench::new(app.backend.clone(), "old-job"));
        let mut t = test_table("old-job");
        t.dirty = true;
        t.rows[0].text = "尚未落盘的修改".into();
        app.table = Some(t);

        let mut args = json::Value::object();
        args.set("job_id", json::Value::from("old-job"));
        caps::run(&mut app, "set_workbench_job", &args)
            .expect("同一任务重复挂载不应访问引擎或网络");
        let t = app.table.as_ref().unwrap();
        assert!(t.dirty);
        assert_eq!(t.rows[0].text, "尚未落盘的修改");
    }

    #[test]
    fn clearing_binding_drops_job_state_but_not_media_subtitle() {
        let mut app = PlayerApp::test_app();
        app.workbench = Some(workbench::Workbench::new(app.backend.clone(), "old-job"));
        app.table = Some(test_table("old-job"));
        app.show_table = true;
        app.wb_status = "转录中".into();
        app.wb_source = "old.mp4".into();
        app.subtitle = Some(PathBuf::from("current.ass"));

        app.clear_workbench_binding();
        assert!(app.workbench.is_none());
        assert!(app.table.is_none());
        assert!(!app.show_table);
        assert!(app.wb_status.is_empty());
        assert!(app.wb_source.is_empty());
        assert_eq!(app.subtitle, Some(PathBuf::from("current.ass")));
    }

    #[test]
    fn teardown_is_idempotent() {

        // 退出流程会被调两次（exiting() 一次、析构一次），
        // 而且必须能在没有引擎、没有窗口的空壳上跑——
        // 这里崩过一次，症状是退出时段的 0xC0000409。
        let mut app = PlayerApp::test_app();
        app.teardown();
        app.teardown();
        assert!(app.window.is_none());
        assert!(app.player.is_none());
        assert!(app.gui.is_none());
    }
}
