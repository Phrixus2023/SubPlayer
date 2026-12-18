#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! SubPlayer 桌面播放器（egui 自建界面）
//!
//! 发布构建走 GUI 子系统：console 子系统双击时，Windows 10/11 的「默认终端」
//! （Windows Terminal / ConPTY）会接管并弹一个终端窗口，运行时 ShowWindow
//! 藏不掉它（拿到的是 Pseudoconsole 句柄）。GUI 子系统从根上不会建控制台；
//! 从 cmd 里跑 `--describe` / `--control` 这类要 stdout 的入口再主动
//! AttachConsole 接回父窗口，两边都不吃亏。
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

mod backend;
mod appenv;
mod caps;
#[cfg(windows)]
mod caption_edit;
mod cli;
mod control;
mod dialog;
mod engine;
mod find;
mod fonts;
mod fullscreen_bar;
mod glossary;
mod help;
mod host;
mod http;
mod i18n;
mod inspect;
mod io_util;
mod jobs;
mod json;
mod logo;
mod live;
#[cfg(windows)]
mod live_add;
mod live_list;
mod live_rec_win;
mod live_status;
#[cfg(windows)]
mod model_win;
mod models;
mod mpv;
mod music;
mod ocr;
mod playlist;
mod positions;
mod prefs;
mod score;
mod settings_float;
#[cfg(windows)]
mod speed_menu;
mod timeline_menu;
mod style;
mod subs;
mod table;
mod theme;
mod ui;
mod ui_types;
mod video;
mod waveform;
#[cfg(windows)]
mod video_menu;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
mod win_resize;
mod win_util;
#[cfg(windows)]
mod winjob;
mod workbench;
mod yao_apps;

use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
#[cfg(windows)]
use std::cell::RefCell;
#[cfg(windows)]
use std::rc::Rc;
use std::time::{Duration, Instant};

use engine::{Engine, EngineEvent, MpvEngine};
use host::{HostRect, VideoHost};
use positions::Positions;
use prefs::Prefs;
use subs::Subtitles;
use ui_types::{Caption, MusicRepeat, SettingsPage, SubtitleEditMode, UiAction, UiState, VideoImage};
use video::VideoSurface;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

/// 任务栏 / Alt+Tab 图标：64×64 原始 RGBA（`assets/icon_64.rgba`，
/// 由 `assets/icon.png` 缩出来）。
///
/// 用原始像素而不是 PNG：为了这张图标去引 `image` 依赖（连带一串解码器）
/// 不值得，winit 正好只要 RGBA 数组。
const ICON_RGBA: &[u8] = include_bytes!("../assets/icon_64.rgba");

/// glutin 的 WGL 显示对象
use glutin::api::wgl::display::Display as WglDisplay;
use glutin::display::GlDisplay;

fn usage() -> String {
    "用法：subplayer <视频文件> [--sub <字幕文件>]\n\
     \x20      subplayer --workbench <任务id> [--workbench-url 主机:端口]\n\
     \n\
     AI 接入：\n\
     \x20   --describe            打印能力清单（JSON）后退出\n\
     \x20   --control stdio       JSON 控制通道：一行一条命令\n\
     \x20   --mcp                 以 MCP 服务器方式启动（stdio）\n\
     \x20   --no-window           不开窗口（只做控制与查询，不出声）\n\
     \n\
     命令行转录（不建窗口；进度走 stderr，成功时 stdout 只打字幕路径）：\n\
     \x20   --transcribe <媒体文件> [--lang ja] [--engine qwen3|whisper]\n\
     \x20       [--save-kind bilingual|source|target] [--save-fmt ass|srt|vtt|ttml|json|md]\n\
     \x20       [--no-save] [--backend-url 主机:端口]\n\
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
    let mut pids = [0u32; 4];
    unsafe {
        crate::win32::GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) == 1
    }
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
    const SW_HIDE: i32 = 0;
    if !console_is_own() {
        return;
    }
    unsafe {
        let h = crate::win32::GetConsoleWindow();
        if !h.is_null() {
            crate::win32::ShowWindow(h, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
fn hide_own_console() {}

/// GUI 子系统下 stdout 默认是空的。从终端跑 `--describe` / `--control`
/// 这类要输出的入口时，把父控制台接回来，并重绑 stdout/stderr。
/// 走管道（AI 调用方）时句柄本来就能继承，这里 attach 失败也不影响。
#[cfg(all(windows, not(debug_assertions)))]
fn attach_console_if_cli() {
    const ATTACH_PARENT: u32 = 0xFFFF_FFFF;
    const STD_OUTPUT: i32 = -11;
    const STD_ERROR: i32 = -12;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_RW: u32 = 0x0000_0003;
    const OPEN_EXISTING: u32 = 3;

    let cli = std::env::args().skip(1).any(|a| {
        matches!(
            a.as_str(),
            "--describe" | "--control" | "--mcp" | "--no-window" | "--version" | "--help"
        ) || a.starts_with("--print")
    });
    if !cli {
        return;
    }
    unsafe {
        // 管道 / 重定向进来的句柄直接可用，别拿 CONOUT$ 覆盖掉——
        // 覆盖了 `--describe > out.json` 就写进控制台、文件是空的。
        let inherited = crate::win32::GetStdHandle(STD_OUTPUT);
        if !inherited.is_null() && inherited as isize != -1 {
            return;
        }
        if crate::win32::AttachConsole(ATTACH_PARENT) == 0 {
            return; // 没有父控制台（Explorer 启动 / 已是唯一控制台）
        }
        let wide: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
        let h = crate::win32::CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_RW,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if !h.is_null() && h as isize != -1 {
            crate::win32::SetStdHandle(STD_OUTPUT, h);
            crate::win32::SetStdHandle(STD_ERROR, h);
        }
    }
}

#[cfg(not(all(windows, not(debug_assertions))))]
fn attach_console_if_cli() {}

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
        let body = crate::win_util::wide_cstr(&format!("播放器没能启动：\n\n{msg}"));
        let cap = crate::win_util::wide_cstr("SubPlayer");
        // MB_ICONERROR | MB_OK = 0x10
        unsafe {
            crate::win32::MessageBoxW(std::ptr::null_mut(), body.as_ptr(), cap.as_ptr(), 0x10);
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

/// 某条任务对应的入口被删掉时，顺手清掉「上次工作台」记忆；
/// 否则下次启动还会按 last_job.txt 把这条任务/源片自动恢复出来。
fn clear_last_job_if(job_id: &str) {
    if let Some((id, _)) = load_last_job() {
        if id == job_id {
            let _ = std::fs::remove_file(last_job_path());
        }
    }
}

/// 从偏好里恢复速度；缺失、损坏、非有限值都回原速，越界值钳到边界。
fn preferred_speed(prefs: &Prefs) -> f64 {
    prefs
        .get("speed")
        .and_then(|s| s.parse::<f64>().ok())
        .map(ui::clamp_speed)
        .unwrap_or(ui::SPEED_DEFAULT)
}

/// 一次任务详情探测的结果。
///
/// 完成的任务不续：它已经是「视频 + 字幕文件」了，自动跳回任务库里那份
/// 字幕，用户去视频目录反而找不到——字幕看着像凭空冒出来的。
struct JobPeek {
    /// 还没做完（在跑、中断、可续）
    unfinished: bool,
    /// 源片路径（后端给的绝对路径，可能已不存在）
    source: Option<PathBuf>,
    /// 保存到磁盘的那份字幕（同上，可能已被移走）
    saved: Option<PathBuf>,
}

/// 读一次任务详情（/api/jobs/{id}）。后端没起、任务已删都算 None。
/// 超时给得很短：后端没起的话不该让窗口干等。
fn job_state(ep: &http::Endpoint, job_id: &str) -> Option<JobPeek> {
    let r = http::get(
        ep,
        &format!("/api/jobs/{job_id}"),
        None,
        Duration::from_millis(800),
    )
    .ok()?;
    if r.status != 200 {
        return None;
    }
    let v = json::Value::parse(&r.text())?;
    let status = v.get("status").and_then(json::Value::as_str).unwrap_or("");
    let path = |key: &str| {
        v.get(key)
            .and_then(json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    Some(JobPeek {
        // 只有真正「还没产出成品」的状态才算未完：transcribed / done 都已落盘，
        // 一律按文件打开；transcribed 也算完成，否则转录完还得再开一套任务表。
        unfinished: matches!(
            status,
            "pending" | "running" | "transcribing" | "translating" | "interrupted" | "cancelled"
        ),
        source: path("source_path"),
        saved: path("saved_path"),
    })
}

/// 上次看过的本地视频的显式指针（`work/ui/last_played.txt`）。
/// 文件存在且为空 = 最近那条已被用户移出列表，不要退回去恢复更早的旧记录；
/// 文件不存在 = 老版本升级，沿用 positions.json 里最新的视频。
fn last_played_marker_path() -> PathBuf {
    positions::default_path().with_file_name("last_played.txt")
}

fn note_last_played(media: &Path) {
    if !positions::is_video(media) {
        return;
    }
    let p = last_played_marker_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = crate::io_util::write_atomic(&p, media.to_string_lossy().as_bytes());
}

fn clear_last_played_marker() {
    let p = last_played_marker_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = crate::io_util::write_atomic(&p, b"");
}

fn clear_last_played_if_matches(key: &str) {
    let p = last_played_marker_path();
    if let Ok(text) = std::fs::read_to_string(&p) {
        let text = text.trim();
        if !text.is_empty() && same_media_path(Path::new(text), Path::new(key)) {
            clear_last_played_marker();
        }
    }
}

/// 上次看过的那份片子。优先用显式指针，避免删掉最新视频后又把更早的旧记录翻出来。
fn last_played_media() -> Option<PathBuf> {
    let marker = last_played_marker_path();
    if marker.exists() {
        let text = std::fs::read_to_string(&marker).unwrap_or_default();
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let path = PathBuf::from(text);
        return (path.is_file() && positions::is_video(&path)).then_some(path);
    }
    positions::Positions::load_default().latest_file()
}

struct Args {
    media: PathBuf,
    subtitle: Option<PathBuf>,
    mute: bool,
    start: Option<f64>,
    pause: bool,
    /// 工作台模式：跟本机的 SubPlayer 工作台联动
    workbench: Option<String>,
    /// 工作台后端地址
    workbench_url: String,
    /// 用户是否显式传了 --workbench-url（优先于上次任务保存的地址）
    workbench_url_explicit: bool,
    /// 画面怎么显示
    video_mode: VideoMode,
    /// 只打印能力清单然后退出
    describe: bool,
    /// AI 接入通道（控制通道 / MCP）
    control: Option<control::Mode>,
    /// 不开窗口
    no_window: bool,
    /// --live：启动后直接开播这个直播间
    live: Option<String>,
    /// --transcribe：命令行转录，跑完就退出（不建窗口、不加载 mpv）
    transcribe: Option<cli::Transcribe>,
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
    let mut workbench_url_explicit = false;
    // 默认使用 mpv 直接渲染：本机实测 d3d11va 零丢帧。
    // render-api 的 FBO 路径会回读/软解，持续丢帧，仅保留为兼容/实验选项。
    let mut video_mode = VideoMode::Legacy;
    let mut describe = false;
    let mut control: Option<control::Mode> = None;
    let mut no_window = false;
    let mut live_arg: Option<String> = None;
    // 命令行转录：路径必填，其余选项可以出现在 --transcribe 前后
    let mut transcribe: Option<cli::Transcribe> = None;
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
            // 直接开播：给人手写快捷方式，也给测试一条不点鼠标的路径
            "--live" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--live 后面要跟直播间地址或房间号"))?;
                live_arg = Some(v.clone());
            }
            "--no-window" => no_window = true,
            "--transcribe" => {
                i += 1;
                let p = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--transcribe 后面要跟媒体文件路径"))?;
                transcribe.get_or_insert_with(cli::Transcribe::default).path = PathBuf::from(p);
            }
            "--lang" => {
                i += 1;
                let v = raw.get(i).ok_or_else(|| anyhow!("--lang 后面要跟语言代码"))?;
                transcribe.get_or_insert_with(cli::Transcribe::default).language = v.clone();
            }
            "--engine" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--engine 后面要跟 qwen3 或 whisper"))?;
                transcribe.get_or_insert_with(cli::Transcribe::default).engine = v.clone();
            }
            "--save-kind" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--save-kind 后面要跟 bilingual/source/target"))?;
                transcribe.get_or_insert_with(cli::Transcribe::default).save_kind = v.clone();
            }
            "--save-fmt" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--save-fmt 后面要跟 ass/srt/vtt/ttml/json/md"))?;
                transcribe.get_or_insert_with(cli::Transcribe::default).save_fmt = v.clone();
            }
            "--no-save" => {
                transcribe.get_or_insert_with(cli::Transcribe::default).auto_save = false;
            }
            "--backend-url" => {
                i += 1;
                let v = raw
                    .get(i)
                    .ok_or_else(|| anyhow!("--backend-url 后面要跟 主机:端口"))?;
                transcribe.get_or_insert_with(cli::Transcribe::default).backend_url = v.clone();
            }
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
                workbench_url_explicit = true;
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
        workbench_url_explicit,
        video_mode,
        describe,
        control,
        no_window,
        live: live_arg,
        transcribe,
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

/// CPU / 显卡名字里的 `(R)`、`(TM)`、多余空格：一行放得下才不挤
#[cfg(windows)]
fn tidy(name: &str) -> String {
    let cleaned = name.replace("(R)", "").replace("(TM)", "").replace(" CPU ", " ");
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 后台模型请求的结果。
///
/// 切换要等后端停侧车，可能磨几秒——必须走后台，不能卡 UI。
enum ModelsResult {
    Loaded(Result<models::Catalog, String>),
    /// 带上切的是哪一栏，提示里才能说清「下次转录/翻译」哪一个会用新权重
    Applied(models::Kind, Result<models::Catalog, String>),
    /// 模型库清单（本地在不在、缺的在下到哪一步了）
    Library(Result<models::Library, String>),
    /// 一次「开始下载」请求的受理结果
    Downloaded(Result<(), String>),
    /// 一次「删除权重」的结果：成功时带一句「删了几份、腾了多少」
    Deleted(Result<String, String>),
    /// 模型页「重新检测」：只回一档新算出来的硬件结论
    Hardware(Result<models::Plan, String>),
}

/// 直播地址解析结果（后台线程送回主线程）
enum LiveResult {
    Resolved(Result<live::Resolved, String>),
    /// 电视 / 广播的频道表：(1 电视 / 2 广播, 分组, 名称, 地址)
    Presets(Vec<(u8, String, String, String)>),
    /// 一场直播的实时拉流速度（字节/秒）
    Speed(f64),
    /// 广播的实时响度（0~1，后端用 ffmpeg 解音频算的 RMS）+ 最新一段真实波形
    Level(f32, Vec<f32>),
}
/// 直播列表的后台任务结果：一轮开播探测 / 一次录制请求
///
/// 两条共用一个通道：它们本来就都是「直播列表的事」，也都是后台线程写、
/// 主线程读，拆成两个通道只会多一份样板。
enum LiveScan {
    /// 一轮探测：(每个地址的状态, 录制任务表)
    Statuses(Result<(Vec<live_status::Status>, Vec<live_status::RecJob>), String>),
    /// 一次录制请求：地址、是不是 start、结果
    Rec(Result<live_status::RecJob, String>, bool),
}

/// 曲库轮询的后台结果。HTTP 一律在后台线程跑：这台机器上「连一个关着的
/// 本地端口」要等好几秒超时，放在界面线程里每轮询一次就卡一次。
enum MusicPoll {
    /// 曲库整份状态
    State(music::State),
    /// 某首的进度：(id, 状态, 已生成秒数, 阶段文案)
    Progress(String, String, f64, String),
    /// 成品已经取回本地，附带刷新后的曲库
    Saved(music::State),
    /// 选中那首的封面 PNG
    Cover(String, Vec<u8>),
    /// 起 / 停服务的结果：(是不是 start, 结果)
    Service(bool, Result<(), String>),
    /// 这一轮请求结束（主线程据此解锁下一次轮询）
    Done,
}

/// 开播检测的间隔。30 秒是折中：再密会把抖音页面刷太狠，再疏「开播了没」会明显滞后。
const LIVE_SCAN_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// 任务自己的保存设置优先；旧后端没有这些字段时才使用全局偏好。
fn job_save_choice(job: Option<&jobs::JobSummary>, prefs: &Prefs) -> (String, String) {
    let kind = job
        .filter(|j| !j.save_kind.is_empty())
        .map(|j| table::norm_kind(&j.save_kind))
        .unwrap_or_else(|| {
            table::norm_kind(prefs.get_or("save_kind", table::SAVE_KIND_DEFAULT))
        });
    let fmt = job
        .filter(|j| !j.save_fmt.is_empty())
        .map(|j| table::norm_fmt(&j.save_fmt))
        .unwrap_or_else(|| {
            table::norm_fmt(prefs.get_or("save_fmt", table::SAVE_FMT_DEFAULT))
        });
    (kind, fmt)
}

fn normalize_subtitle_offset(offset: f64) -> f64 {
    if !offset.is_finite() || offset.abs() < 0.0005 {
        0.0
    } else {
        offset.clamp(-10.0, 10.0)
    }
}

fn translate_request_body(job_id: &str, lang: &str, auto_save: bool, kind: &str, fmt: &str) -> json::Value {
    let mut args = json::Value::object();
    args.set("job_id", json::Value::from(job_id));
    args.set("target_lang", json::Value::from(lang));
    args.set("auto_save", json::Value::Bool(auto_save));
    args.set("save_kind", json::Value::from(kind));
    args.set("save_fmt", json::Value::from(fmt));
    args
}

struct JobMutationResult {
    kind: &'static str,
    result: Result<String, String>,
}

/// 等待字幕保存完成后要执行的一次性操作。
#[derive(Debug, Clone)]
enum PendingAfterSave {
    Translate { job_id: String, lang: String },
    ExportAs { job_id: String, kind: String, fmt: String, path: PathBuf },
}

/// 进音乐页之前正在播放器里的本地视频：离开音乐页回去时按原位置装回（暂停态）。
#[derive(Debug, Clone)]
struct PrevVideo {
    media: PathBuf,
    subtitle: Option<PathBuf>,
    pos: f64,
    item: Option<playlist::Item>,
}

/// 离开当前字幕表前，先确保旧表保存成功，再执行真正的切换。
/// 等待期间不阻塞 UI，也不提前改变播放列表或任务绑定。
#[derive(Debug, Clone)]
enum PendingSwitch {
    Media {
        media: PathBuf,
        subtitle: Option<PathBuf>,
        playlist_item: Option<playlist::Item>,
    },
    ExternalSubtitle(PathBuf),
    Live(live::Resolved),
    Workbench(String),
    CloseJob {
        source: Option<PathBuf>,
    },
}

impl PendingSwitch {
    fn label(&self) -> &'static str {
        match self {
            PendingSwitch::Media { .. } => "切换媒体",
            PendingSwitch::ExternalSubtitle(_) => "载入字幕",
            PendingSwitch::Live(_) => "进入直播",
            PendingSwitch::Workbench(_) => "切换任务",
            PendingSwitch::CloseJob { .. } => "关闭任务",
        }
    }
}

impl PendingAfterSave {
    fn job_id(&self) -> &str {
        match self {
            Self::Translate { job_id, .. } | Self::ExportAs { job_id, .. } => job_id,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Translate { .. } => "translate",
            Self::ExportAs { .. } => "export",
        }
    }
}

/// 本地翻译的一批结果：`start` 是这批在表里的起始行，`done/total` 供顶栏画进度。
struct LocalTranslateResult {
    request: u64,
    generation: u64,
    start: usize,
    done: usize,
    total: usize,
    result: Result<Vec<String>, String>,
}

/// 画面文字那一条的译文：`index` 是 `ocr_notes` 里的下标，`expect` 是送去翻译时
/// 那一条的原文。回来时只补还空着的译文；`expect` 对不上（那条已经被改过、
/// 删过，或换了一份字幕）就丢——旧译文套上去比不翻更糟。
struct OcrTranslateResult {
    generation: u64,
    index: usize,
    expect: String,
    result: Result<String, String>,
}

/// 字幕表某一行的重译结果。`expect` 是送去翻译时那一行的原文：回来时
/// 原文已经被改过（或者换了字幕）就丢掉，旧译文套新原文比不翻更糟。
struct CueTranslateResult {
    row: usize,
    expect: String,
    result: Result<String, String>,
}

/// 单句重译 / 多句批量重译共用的回话。
enum CueTranslateMsg {
    One(CueTranslateResult),
    Many(Vec<CueTranslateResult>),
}

/// 全片识图的一格：第 `t` 秒这一帧认出来的字，回到 UI 线程再决定要不要落成一条。
struct OcrScanStep {
    t: f64,
    lines: Vec<ocr::OcrLine>,
    size: (u32, u32),
}

/// 全片识图后台线程回话：一格结果、一次失败、或者收工。
enum OcrScanMsg {
    Step(OcrScanStep),
    Failed { t: f64, err: String },
    Done { cancelled: bool },
}

/// 全片识图：每 2 秒一格，从片头扫到片尾，扫出来的字落进「画面文字」轨。
///
/// 抽帧在后端做（`/api/ocr/at` 直接解片源），播放器不用 seek、不用截图，
/// 所以扫的时候该怎么看还怎么看，不打断播放。
struct OcrScan {
    /// 扫的哪份片子：换了片就作废
    path: String,
    /// 画面文字那份记录属于哪一代：换字幕也算换
    generation: u64,
    interval: f64,
    total: usize,
    done: usize,
    /// 这一轮往「画面文字」轨里新增了几条（重扫时已有条目不算）
    added: usize,
    /// 连续认错几格就停：整片都在报错说明后端或模型出了问题，别硬扫到底
    errors: u32,
    /// 同一处同样的字连续出现几格才算数（噪声通常只闪一下）
    tracks: Vec<ScanTrack>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: mpsc::Receiver<OcrScanMsg>,
}

/// 全片识图里的一句候选：位置 + 文本 + 已经连续出现的格数。
///
/// 一眼字卡、台标会跨很多格，噪声只出现在一格——按「连续出现」筛，
/// 比调置信度阈值靠谱，也不会把一闪而过的真实字幕全砍掉。
struct ScanTrack {
    text: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    start: f64,
    end: f64,
    hits: u32,
    /// 已经写进 `ocr_notes` 的下标；写成一条之后再来只是延长它的时间
    note: Option<usize>,
}

/// 后台启动本机后端的结果。上次任务是否存在也在后台探测，避免阻塞首窗。
struct BackendStartup {
    owned: Option<backend::OwnedBackend>,
    restore_job: Option<String>,
    /// 没有可续任务时，接着打开上次看过的那个片子（字幕只认同目录文件）
    restore_media: Option<PathBuf>,
    /// 那份字幕的文件（后端记的 saved_path，仍在磁盘上才算）
    restore_subtitle: Option<PathBuf>,
    error: Option<String>,
}

/// 整个应用状态
/// 画面文字图层显示什么：这条翻了就是译文，没翻先显示认出来的原文。
fn note_shown(n: &ocr::Note) -> &str {
    if n.translation.trim().is_empty() {
        n.text.as_str()
    } else {
        n.translation.as_str()
    }
}

/// 两个路径是不是同一个文件：先按规范化后的真路径比；目标还没落盘（另存为
/// 刚选好的名字）就按原样忽略大小写比。
fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
    }
}

/// 画面文字在 mpv OSD 里的固定图层 id（只我们一家用这个 id）
const OCR_OSD_ID: i64 = 1;
/// 模型设置里 ACE Music 那一行的 key（它不是识别/翻译权重，点了进音乐视图）
const MUSIC_KEY: &str = "ace-music-flash";
/// ASS 正文里会破坏语法的字符：大括号是描点、换行会断事件，一律换成空格
fn ass_escape(text: &str) -> String {
    text.replace(['{', '}', '\r', '\n'], " ")
}

struct PlayerApp {
    window: Option<Window>,
    /// 上一次处理的客户区尺寸（物理像素）。拖边框时 Windows 会连发 WM_SIZE，
    /// 手上有旧尺寸才能把画面子窗口按比例先挪过去，等不到下一帧 egui 布局。
    last_client: Option<(u32, u32)>,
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
    /// 窗口是否置顶（SetWindowPos 的 HWND_TOPMOST 状态）
    always_on_top: bool,
    /// 设置抽屉展开着吗（右下角齿轮）
    settings_open: bool,
    /// 刚刚因为「点了别处」把设置菜单收掉的时间点：
    /// 同一击里顺带点到的齿轮按钮不该再把它打开。
    settings_dismissed_at: Option<Instant>,
    /// 设置抽屉当前页：菜单 / 字幕 / 模型
    settings_page: SettingsPage,
    /// 播放列表侧栏当前标签页：0 视频 / 1 直播 / 2 音频
    playlist_tab: usize,
    /// 正在被拖动排序的播放列表项（完整下标）；没在拖是 None
    pl_drag: Option<usize>,
    /// 这一次按住真的挪过位置了吗（松手时用来压掉误报的「点了标题」）
    pl_moved: bool,
    /// 直播列表：地址 + 名字 + 自动录制；落盘在 session_dir()（work/ui）下的 live.txt
    live_list: live_list::LiveList,
    /// 直播列表右键菜单指向第几条（浮窗和时间轴菜单共用同一个原生窗口）
    live_menu_target: Option<usize>,
    /// 「录制」面板开着吗（面板本体在 live_rec_win.rs，是独立原生窗口）
    live_rec_open: bool,
    /// 「录制」面板正在编辑第几条直播
    live_rec_target: Option<usize>,
    /// 面板上刚点了开始/停录的时刻：按钮先显示「处理中…」，别让人连点
    live_rec_fired: Option<Instant>,
    /// 手动停过、这一轮开播别自动起的地址（下场开播 / 手动开录就清掉）
    live_auto_skip: Option<String>,
    /// 全屏时那枚「退出全屏」小条（原生浮窗，见 fullscreen_bar.rs）
    #[cfg(windows)]
    fs_bar: Option<fullscreen_bar::Bar>,
    /// 光标上一次的位置 / 移动时刻：全屏里靠它判断「手在动」和「停手了」
    fs_cursor: Option<(i32, i32)>,
    fs_move_at: Option<Instant>,
    /// 进全屏前的窗口位置与大小（退出时按它还原，别让 winit 自己按 DPI 偏出去）
    fs_restore: Option<(i32, i32, u32, u32)>,
    /// 播放列表右键菜单指向第几项；和直播、时间轴共用同一张原生浮窗，
    /// 所以这几个目标同一时刻只会有一个非空。
    playlist_menu_target: Option<usize>,
    /// 播放列表右键菜单此刻的项 → 动作映射（菜单项随卡片是否有任务而变，
    /// 所以开菜单时就把动作一起算好，点第几项就取第几个）。
    playlist_menu_actions: Vec<UiAction>,
    /// 开播检测后台线程的结果通道
    live_scan_tx: mpsc::Sender<LiveScan>,
    live_scan_rx: mpsc::Receiver<LiveScan>,
    /// 有一轮探测在飞（别叠起来）
    live_scan_in_flight: bool,
    /// 这一轮是什么时候发出的（线程意外死掉时靠它兜底解卡）
    live_scan_since: Instant,
    /// 下一轮探测的时间点（每 30 秒一次）
    live_scan_due: Instant,
    /// 最近一次拿到的录制任务表（「录制中」标记 + 自动录制去重都用它）
    live_recs: Vec<live_status::RecJob>,
    /// 正在飞的录制请求（地址 + 发出时间；同一时刻只发一个）
    live_rec_in_flight: Option<(String, Instant)>,
    /// 当前按着哪些修饰键（Ctrl/Alt 的组合不该触发单键快捷键）
    mods: winit::keyboard::ModifiersState,
    /// 播放列表面板展开
    show_playlist: bool,
    /// 空画面中央的 logo 纹理（启动时加载一次）
    logo: Option<egui::TextureHandle>,
    /// 引擎描述
    engine_desc: String,
    /// 等文件加载完再挂上的字幕
    pending_subtitle: Option<PathBuf>,
    /// 工作台联动（None = 独立播放）
    workbench: Option<workbench::Workbench>,
    /// 画面字幕显示哪种：bilingual / source / target。
    /// 只影响工作台任务拉下来的 ASS；本地外挂字幕文件是死的，切不了。
    sub_display: String,
    /// 界面语言偏好：`auto`（跟随系统）或某个 code，存 prefs 的 `ui_lang`
    lang_pref: String,
    /// 画面字幕总开关（prefs 里存 `sub_visible`）。关掉时 mpv 的
    /// `sub-visibility` 置 false，字幕表 / 编辑 / 导出一概照旧。
    sub_visible: bool,
    /// 工作台后端地址（AI 接入时用来操作任务：不绑定任务也能用）
    backend: http::Endpoint,
    /// 本进程按需拉起的后端；退出 PlayerApp 时结束它，复用的已有后端为 None。
    _owned_backend: Option<backend::OwnedBackend>,
    backend_ready_rx: mpsc::Receiver<BackendStartup>,
    #[allow(dead_code)] // 保持发送端存活，接收端断开时能明确结束轮询。
    backend_ready_tx: mpsc::Sender<BackendStartup>,
    startup_restore_job: Option<String>,
    /// 原生任务中心的列表、表单和异步操作。
    jobs: jobs::Center,
    /// 上一次已经 toast 过的任务列表错误（同一句不重复刷屏）
    last_jobs_error: Option<String>,
    /// 上次已落盘的新建任务偏好，避免每帧写文件。
    job_prefs_saved: jobs::NewJobPrefs,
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
    /// 画面识图：后台结果通道 + 是否在飞 + 抓帧那一刻的播放位置 +
    /// 多行结果等着用户点一行（单行不弹框，直接插）
    ocr_io: ocr::Io,
    ocr_in_flight: bool,
    ocr_at: f64,
    ocr_pick: Option<Vec<ocr::OcrLine>>,
    /// 全片识图（自动）在跑时的那份状态；None 就是没在扫
    ocr_scan: Option<OcrScan>,
    /// 上一帧截图的像素尺寸（识别框折算画面位置用）
    ocr_frame_size: (u32, u32),
    /// 画面文字的译文回填：认出来的原文只是中间产物，要的是译文，
    /// 所以记进画面文字轨之后顺手送一次翻译，回来按下标 + 原文校验后写进这条。
    ocr_translate_tx: mpsc::Sender<OcrTranslateResult>,
    ocr_translate_rx: mpsc::Receiver<OcrTranslateResult>,
    /// 字幕表单句重译（行右键「重新翻译这一句」）
    cue_translate_tx: mpsc::Sender<CueTranslateMsg>,
    cue_translate_rx: mpsc::Receiver<CueTranslateMsg>,
    /// 画面文字层：OCR 认出的字按自己的时间窗和位置挂在画面上，
    /// 与对白字幕完全分开（不进 ASS、不占对白轨、不写对白表）。
    ocr_notes: Vec<ocr::Note>,
    /// 上面那份记录的落盘文件（跟字幕文件同名 `.ocr.tsv`）
    ocr_notes_file: Option<std::path::PathBuf>,
    ocr_notes_dirty: bool,
    ocr_notes_at: Option<std::time::Instant>,
    /// 换字幕/换任务时 +1：还在路上的译文按它作废（那份画面文字已经换了）
    ocr_notes_generation: u64,
    /// 字幕表抽屉当前看的是「画面文字」轨（true）还是对白表（false）
    notes_tab: bool,
    /// 画面文字叠层：mpv OSD 的固定 id + 上一次内容的签名 + 现在是否挂着
    ocr_osd_sig: u64,
    ocr_osd_live: bool,
    /// 画面上的鼠标状态。画面区被 mpv 的独立子窗口盖着，那上面的鼠标事件
    /// 进不了 egui，拖动只能每帧问系统要光标位置和按键。
    ocr_drag: Option<usize>,
    /// 抓住时指针与文字中心的偏移：拖动时保持这个偏移，字不会跳到指针底下
    ocr_grab: Option<(f32, f32)>,
    ocr_hover: Option<usize>,
    ocr_lbtn: bool,
    ocr_rbtn: bool,
    /// 任务刚建好时置位：字幕表一载入就切「列表编辑字幕」，
    /// 不管偏好里上次选的是什么（用户要的是「转完直接看着表」）。
    force_table_mode: bool,
    /// 翻译/导出时若后台保存尚未结束，等保存成功后再执行，避免同步等待网络。
    pending_after_save: Option<PendingAfterSave>,
    /// 媒体/任务切换在旧表保存成功后继续；值为 (表代际, 切换)。
    pending_switch: Option<(u64, PendingSwitch)>,
    /// 原生另存为的后台 HTTP + 写文件结果。
    export_rx: mpsc::Receiver<Result<PathBuf, String>>,
    export_tx: mpsc::Sender<Result<PathBuf, String>>,
    /// 翻译/同目录保存的后台请求结果；不在 UI 线程等待 HTTP。
    job_mutation_rx: mpsc::Receiver<JobMutationResult>,
    job_mutation_tx: mpsc::Sender<JobMutationResult>,
    /// 防止重复提交翻译或同目录保存。
    job_mutation_in_flight: bool,
    /// 本地字幕翻译（没有任务，直接调 /api/translate）：后台线程 + 结果通道
    local_translate_rx: mpsc::Receiver<LocalTranslateResult>,
    local_translate_tx: mpsc::Sender<LocalTranslateResult>,
    /// 正在翻译的目标语言；None 表示空闲
    local_translate_lang: Option<String>,
    /// 本地媒体的波形拉取（路径 + 波形）；本地表没有任务 id，走 /api/waveform?path=
    wave_tx: mpsc::Sender<(PathBuf, Option<std::sync::Arc<waveform::Waveform>>)>,
    wave_rx: mpsc::Receiver<(PathBuf, Option<std::sync::Arc<waveform::Waveform>>)>,
    /// 多轨视图的波形缓存（按音频文件路径）与正在后台拉取的路径集合
    track_waves: std::collections::HashMap<String, std::sync::Arc<waveform::Waveform>>,
    track_wave_loading: std::collections::HashSet<String>,
    /// 多轨视图绑定的歌 id（这份工程的整曲 + 分轨）；None = 没开多轨视图
    music_tracks_id: Option<String>,
    /// 多选独奏选中的分轨 id（空 = 整曲）
    music_solo: Vec<String>,
    /// 当前播的是这份独奏组合叠出来的混音文件（后端 amix 的结果）；非混音播放时为 None
    music_mix_path: Option<String>,
    /// 选中的音乐已经播到结尾：底栏显示 ▶，按播放从头来
    music_ended: bool,
    /// 进音乐页之前播放器里的本地视频（切回视频页时还原成暂停在原位置的原片）
    music_prev_video: Option<PrevVideo>,
    /// 本地翻译的分批进度（已翻句数 / 总句数）；空闲时为 0
    local_translate_done: usize,
    local_translate_total: usize,
    /// 标识当前字幕表，防止切换任务/字幕后旧译文写进新表。
    table_generation: u64,
    local_translate_request: u64,
    /// 工作台绑定周期；解绑后，旧偏移响应不能结束新任务的请求。
    workbench_generation: u64,
    /// 最后一次本地偏移修改及待提交值；短时间内不让旧轮询快照覆盖拖动。
    offset_edit_at: Option<Instant>,
    offset_pending: Option<(String, f64)>,
    offset_in_flight: Option<(String, f64)>,
    offset_failures: u32,
    offset_tx: mpsc::Sender<(u64, String, f64, Result<(), String>)>,
    offset_rx: mpsc::Receiver<(u64, String, f64, Result<(), String>)>,
    /// 当前字幕编辑方案：右侧字幕表 / 时间线字幕 / 关闭
    edit_mode: SubtitleEditMode,
    /// 方案 2 当前编辑的第几句；输入框有焦点时冻结，不随播放跳句
    /// 方案 2：时间轴上选中的那一句
    timeline_row: Option<usize>,
    /// 方案 2 时间轴的可见窗口：(起点秒, 时长秒)。时长 0 = 全片。
    timeline_view_start: f64,
    timeline_view_span: f64,
    /// 方案 2 时间轴下方的音频波形（工作台任务才有；本地字幕为空）
    waveform: Option<std::sync::Arc<waveform::Waveform>>,
    /// 方案 2：画面里的字幕此刻是否处于「可以打字」的状态（双击进入）
    caption_editing: bool,
    /// 进入编辑时这一句的原文/译文快照，Esc 用它还原
    caption_snapshot: Option<(usize, String, String)>,
    /// 画面字幕编辑层与主线程之间的命令队列（Windows 子窗口无法直接回调 Rust）
    #[cfg(windows)]
    caption_commands: Rc<RefCell<Vec<caption_edit::EditorCommand>>>,
    #[cfg(windows)]
    caption_editor: Option<caption_edit::CaptionEditor>,
    /// 字幕样式（后端是唯一真源，这里只是缓存 + 设置里的当前值）
    sub_style: style::SubStyle,
    /// 画面左上角的悬浮设置按钮（原生 owner 浮窗，压得住 mpv 的子窗口）
    #[cfg(windows)]
    settings_float: Option<settings_float::FloatSettings>,
    /// 独立的模型设置窗口（原生浮窗，见 model_win.rs）
    #[cfg(windows)]
    model_win: Option<model_win::ModelWin>,
    /// 模型设置窗口开着吗（设置菜单里点「模型」时先收菜单再开它）
    model_open: bool,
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
    /// 最近一次拉到的权重清单（没拉过就是 None）
    models: Option<models::Catalog>,
    /// 模型库：本该有哪些权重、缺的在下到哪了（没拉过就是 None）
    model_lib: Option<models::Library>,
    models_rx: mpsc::Receiver<ModelsResult>,
    models_tx: mpsc::Sender<ModelsResult>,
    models_load_in_flight: bool,
    models_save_in_flight: bool,
    lib_in_flight: bool,
    /// 拉不到模型库时只抱怨一次（后端没起时会每 3 秒重试一次）
    lib_warned: bool,
    /// 模型库状态签名（`名字:状态` 拼起来）：只在「缺→有」这种变化时才重扫清单，
    /// 不然下载进度每跳 1% 都会触发一次目录扫描
    lib_state_sig: String,
    /// 刚下完的权重点行选中时清单还是旧快照，扫不到它：记下点的是哪个模型，
    /// 清单刷回来再替他点一次
    pending_pick: Option<String>,
    /// 点了「删除」还没确认的模型（模型名 + 点击时刻）：4 秒内再点同一行才真删
    pending_model_delete: Option<(String, Instant)>,
    /// 下次允许再拉模型库的时刻（下载中就是轮询节拍，失败就退避）
    lib_poll_at: Instant,
    /// 上次尝试拉权重清单的时间（启动时后端可能还没起，失败隔 5 秒再试）
    last_models_try: Instant,
    /// 硬件分档的提醒只弹一次，别每隔几秒唠叨一遍
    plan_warned: bool,
    /// 模型页「重新检测」在跑（按钮上显示「检测中…」）
    plan_checking: bool,
    /// 上次提示过的「自动回落 CPU」说明：变了才再弹一次
    plan_fallback: String,
    // ---- ACE Music：音乐生成 ----
    /// 旁挂引擎 + 曲库（后端 `/api/music/state` 的解析结果）
    music: music::State,
    /// 生成表单：描述 / 歌词 / 时长 / 种子 / 先写谱，跨帧留住
    music_form: music::Form,
    /// 曲库搜索框里的字
    music_search: String,
    /// 改名的输入缓冲
    music_rename: String,
    /// 改名输入框开着
    music_rename_on: bool,
    /// 选中那首的封面：(歌曲 id, 纹理)，id 变了才重新去后端取
    music_cover: Option<(String, egui::TextureHandle)>,
    /// 刚从后端拿回来的封面 PNG，等下一帧有 egui 上下文时再传成纹理
    music_cover_png: Option<(String, Vec<u8>)>,
    /// 主画面是不是音乐生成视图（视频子窗口要让位）
    music_view: bool,
    /// 生成视图里看的是哪首（存 id，曲库刷新换序也不会错位）
    music_sel: Option<String>,
    /// 当前这首的进度：(id, 已生成秒数, 阶段文案)
    music_progress: Option<(String, f64, String)>,
    /// 提交 / 取音频在跑（按钮先灰）
    music_busy: bool,
    /// 打开了的乐谱：(歌 id, ABC 文本)；歌不对或没打开是 None
    music_score: Option<(String, String)>,
    /// 乐谱视图看的是 ABC 源码（true）还是画好的谱面（false）
    music_score_tab: bool,
    /// 谱面用白纸（true）还是跟深色主题（false）
    music_score_paper: bool,
    /// 一首放完怎么接：顺序 / 单曲循环 / 列表循环
    music_repeat: MusicRepeat,
    /// 下次轮到拉曲库 / 进度的时刻
    music_poll_at: Instant,
    /// 曲库轮询后台线程：结果从这里回来，界面线程不去等 HTTP
    music_rx: std::sync::mpsc::Receiver<MusicPoll>,
    music_tx: std::sync::mpsc::Sender<MusicPoll>,
    /// 一轮曲库请求还在飞（防止每帧起线程）
    music_in_flight: bool,
    /// 媒体已经加载完成（sub-add 必须等这个）
    media_loaded: bool,
    /// 正在看的抖音直播（None = 普通媒体）
    live: Option<live::Resolved>,
    /// 正在看的那场直播在列表里的地址（直播列表高亮那一行用）；没在看直播是 None
    live_url: Option<String>,
    /// 「添加直播」弹窗开着吗（弹窗本体在 live_add.rs，是独立原生窗口）
    live_open: bool,
    /// 最近一次提交的地址（开始观看成功后用它进直播列表）
    live_input: String,
    /// 电视 / 广播的频道表，给「添加直播」弹窗里的两摊用：(1 电视 / 2 广播, 名称, 地址)
    /// 直播 / 电视 / 广播三个页签里停在哪一个：0 直播 / 1 电视 / 2 广播
    live_tab: u8,
    /// 电视 / 广播频道表：(1 电视 / 2 广播, 分组, 名称, 地址)
    live_channels: Vec<(u8, String, String, String)>,
    /// 电视/广播直链没有平台标题：解析回来后用这个补上
    live_want_title: Option<String>,
    /// 这次开播只「看」不进列表（电视 / 广播页签里点的频道）
    live_keep: bool,
    /// 现在听的是广播（音频频道）：画面区要换成收音机/频谱那块
    live_radio: bool,
    /// 正在等后端解析（后台请求中）
    live_busy: bool,
    /// 这一场直播当前的拉流速度（字节/秒），底栏左下角那行小字用
    live_bps: f64,
    /// 广播的实时响度（0~1）：频谱条按它长，不是拿时间凑的假动画
    live_level: f32,
    /// 最新一段真实波形（后端按 0.125 秒切出来的 64 列包络）
    live_wave: Vec<f32>,
    /// 频谱柱的跨帧平滑值（128 根）+ 每根的峰值帽，见 radio_meter_step
    radio_bars: Vec<f32>,
    radio_peaks: Vec<f32>,
    /// 上一次推进频谱平滑的时刻（算 dt）
    radio_meter_at: Instant,
    /// 下一次问响度的时间点（12 Hz）
    live_level_due: std::time::Instant,
    /// 上一问还没回来：别一帧起一个线程
    live_level_in_flight: bool,
    /// 下一次问速度的时间点（1 秒一次）
    live_speed_due: std::time::Instant,
    /// 弹窗标题右侧的提示：进度或失败原因
    live_msg: String,
    /// 「添加直播」弹窗（原生浮窗，见 live_add.rs）
    #[cfg(windows)]
    live_add: Option<live_add::LiveAdd>,
    /// 「录制」面板（原生浮窗，见 live_rec_win.rs）
    #[cfg(windows)]
    live_rec_win: Option<live_rec_win::LiveRecWin>,
    live_rx: mpsc::Receiver<LiveResult>,
    live_tx: mpsc::Sender<LiveResult>,
    /// 右键是否按着：跨帧判边沿用（和双击判定的做法一样）
    right_down: bool,
    /// 左键单击画面的状态：mpv 子窗口不转发鼠标消息，只能自己轮询
    video_click: video_menu::LeftClick,
    /// 设置卡片的锚点（屏幕坐标）。None = 顶栏按钮下面那处默认位置；
    /// Some = 画面右键点出来的位置（菜单就长在指针旁边）
    settings_anchor: Option<(i32, i32)>,
    /// 中转开关的乐观值（点了先按目标显示，宿主重起回来再以后端为准）
    relay_pending: Option<(bool, std::time::Instant)>,
    /// 顶栏品牌名（设置菜单入口）的左边缘（窗口内逻辑点）。
    /// 菜单从这一点向下展开；不再固定“窗口右边留 18 点”，品牌名一挪，
    /// 菜单就孤零零地飘着。
    settings_btn_x: Option<f32>,
    /// 控制栏的倍速菜单（同一套路的原生浮窗，见 speed_menu.rs）
    speed_menu: Option<speed_menu::SpeedMenu>,
    /// 倍速按钮的屏幕矩形（物理像素）：菜单开着时点这里算「点的是按钮」，
    /// 不算「点了外面」，否则第二次点击收不起来。
    speed_btn_rect: Option<(i32, i32, i32, i32)>,
    /// 时间轴右键菜单（同上，见 timeline_menu.rs）：新建 / 拆分 / 删除字幕块
    timeline_menu: Option<timeline_menu::TimelineMenu>,
    /// 时间轴菜单弹出时记下的「指针时间 + 指针下的行号」。
    /// 菜单是独立窗口，点了哪一项只能回一个序号，具体对哪一句得靠这里记着。
    timeline_menu_target: Option<(f64, Option<usize>)>,
    /// 上次有效单击的时刻：双击的第二下不再切换，否则会「暂停又播放」
    last_click_at: Option<Instant>,
    /// --live 给的开播地址，等播放器起来后再发请求
    startup_live: Option<String>,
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
    /// 主窗口当前处于最小化状态（用来识别「最小化 → 还原」这一下）
    window_minimized: bool,
    /// 刚从最小化恢复：下一帧布局完成后要把视频子窗口摆正并让 mpv 重画
    need_video_restore: bool,
    /// 上一帧开始时间，用于把绘制耗时排除在定时间隔之外
    frame_started: Instant,
    /// 实际重绘间隔（由显示器刷新率决定，夹在 30–60Hz）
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
    /// 外部命令/窗口要求退出；有未保存字幕时先保存，成功后才真正退出。
    exit_requested: bool,
    /// 已进入退出保存流程，避免重复发保存请求。
    exit_save_started: bool,
    /// 不开窗口（无界面模式）
    no_window: bool,
    /// Yao 应用宿主客户端：托管 yaoapp.exe、声明自己、读同类在线数
    yao: yao_apps::YaoApps,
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
    /// 空画面中央的 logo 纹理（启动时加载一次）
    logo: Option<egui::TextureHandle>,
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
        // 模型设置窗口开着时，Esc 先关它
        if self.model_open {
            if let Key::Named(NamedKey::Escape) = key {
                self.close_model_win();
                return;
            }
        }
        // 设置菜单开着时，Esc 先收菜单，不要顺手退全屏（用户想关的是菜单）
        if self.settings_open {
            if let Key::Named(NamedKey::Escape) = key {
                self.settings_open = false;
                self.settings_page = SettingsPage::Menu;
                return;
            }
        }
        // 画面右键菜单同理：Esc 只收菜单
        if let Key::Named(NamedKey::Escape) = key {
            // 识图结果选择框开着时，Esc 只关它
            if self.ocr_pick.is_some() {
                self.ocr_pick = None;
                return;
            }
            // 「添加直播」弹窗开着时，Esc 只关弹窗（焦点还在主窗口的那一下就落在这）
            if self.live_open {
                self.close_live_add();
                return;
            }
            // 时间轴右键菜单（原生浮窗）最先收
            if let Some(m) = self.timeline_menu.as_ref() {
                if m.is_open() {
                    m.close();
                    self.timeline_menu_target = None;
                    self.live_menu_target = None;
                    return;
                }
            }
            #[cfg(windows)]
            {
                if let Some(menu) = self.speed_menu.as_ref() {
                    if menu.is_open() {
                        menu.close();
                        return;
                    }
                }
            }
            // 菜单都收干净了，Esc 才退出全屏（浮层优先，别一键两用）
            if self.fullscreen {
                self.toggle_fullscreen();
                return;
            }
        }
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
                let _ = p.set_volume((p.volume() + 5.0).min(100.0));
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
                self.set_playlist_visible(!self.show_playlist);
            }
            Key::Character(c) if c.as_str() == "t" || c.as_str() == "T" => {
                if self.table.is_some() {
                    self.set_edit_mode(if self.edit_mode == SubtitleEditMode::Off {
                        SubtitleEditMode::Table
                    } else {
                        SubtitleEditMode::Off
                    });
                }
            }
            // O = 识图：认画面里烙着的字（不带修饰键才触发，避免和输入框冲突）
            Key::Character(c) if c.as_str() == "o" || c.as_str() == "O" => {
                self.ocr_frame();
            }
            // 方案 2 用键盘改当前句：和双击画面里的字幕等价，
            // 给「不想伸手去点、想一直用键盘校对」的场景留的后路。
            Key::Character(c) if c.as_str() == "e" || c.as_str() == "E" => {
                if self.edit_mode == SubtitleEditMode::Timeline && self.table.is_some() {
                    self.toggle_caption_edit();
                }
            }
            _ => {}
        }
    }

    /// 进入/退出方案 2 的画面就地编辑。
    ///
    /// 双击画面里的字幕走的是同一条逻辑（由 `BeginEdit` 命令进来），
    /// 这个入口只是键盘的等价物：没有选中句时按播放位置挑一句。
    /// 抓当前这一帧，交给后端认字（手动一次，不做抽帧）。
    ///
    /// 抓帧必须在 UI 线程（mpv 命令）；读文件 + HTTP + 推理（0.5~1 秒）
    /// 丢给后台线程，画面不能因此卡一帧。
    fn ocr_frame(&mut self) {
        if self.ocr_in_flight {
            self.toast("上一帧还在识别…");
            return;
        }
        let Some(p) = self.player.as_mut() else {
            self.toast("先打开一个视频");
            return;
        };
        if !self.table.as_ref().map(|t| t.editable()).unwrap_or(false) && self.subtitle.is_none() {
            self.toast("先打开一份字幕：画面文字要跟着字幕文件落盘");
            return;
        }
        let at = p.position();
        let path = appenv::session_dir().join("ocr-frame.png");
        if let Err(e) = p.screenshot(&path) {
            self.toast(format!("抓帧失败：{e}"));
            return;
        }
        self.ocr_in_flight = true;
        self.ocr_at = at;
        let ep = self.backend.clone();
        let tx = self.ocr_io.tx.clone();
        std::thread::spawn(move || {
            let result = ocr::read_png(&path).and_then(|png| ocr::request(&ep, &png));
            let _ = tx.send(result);
        });
    }

    /// 每帧收一次识图结果。后台线程同一时刻只飞一个，这里不会堆积。
    fn tick_ocr(&mut self) {
        // 画面文字那一条的译文也是后台回来的，顺手一起收
        self.poll_note_translate();
        // 字幕表的单句重译同一个机制
        self.poll_cue_translate();
        // 画面文字的拖动是每帧更新的，停手半秒再落盘，别把磁盘拖着走
        if self.ocr_notes_dirty
            && self
                .ocr_notes_at
                .map(|t| t.elapsed() >= std::time::Duration::from_millis(500))
                .unwrap_or(false)
        {
            self.save_ocr_notes();
        }
        while let Ok(result) = self.ocr_io.rx.try_recv() {
            self.ocr_in_flight = false;
            match result {
                Err(e) => {
                    eprintln!("画面识别失败：{e}");
                    self.toast(format!("识图失败：{e}"));
                }
                Ok(hit) if hit.lines.is_empty() => {
                    self.toast("这一帧没找到字（字幕太小、或压在亮画面上都可能认不出）");
                }
                Ok(hit) => {
                    // 这一帧的尺寸后面折算位置要用
                    self.ocr_frame_size = hit.size;
                    if hit.lines.len() == 1 {
                        let line = &hit.lines[0];
                        self.insert_ocr_line(&line.text, line.box_xy);
                    } else {
                        // 多行才是需要人挑的情况：上下两行通常就是双语字幕
                        self.ocr_pick = Some(hit.lines);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ 全片识图（自动）

    /// 一格多少秒。2 秒是折中：硬字幕通常停留 1~4 秒，一格 0.5 秒的算力
    /// 刚好跟得上，再密就是白烧 CPU。
    const OCR_SCAN_STEP: f64 = 2.0;
    /// 检测那一侧的长边。960 比手动单帧的 1600 快一倍多，字幕这种大字不丢。
    const OCR_SCAN_SIDE: u32 = 960;
    /// 认字的置信度下限。实测真字幕 0.88~0.98，台标噪点 0.53~0.59。
    const OCR_SCAN_MIN_SCORE: f32 = 0.75;
    /// 同一处同样的字连着这么多格还在，才算真的写在画面上
    const OCR_SCAN_PERSIST: u32 = 2;

    /// 从头到尾扫一遍：后台一格一格问后端，结果边收边落进「画面文字」轨。
    ///
    /// 抽帧在后端直接解片源，播放器不 seek、不截图，所以扫的时候
    /// 该看什么还看什么，不会被打断。
    fn ocr_scan_start(&mut self) {
        if self.ocr_scan.is_some() {
            self.toast("全片识图还在跑…");
            return;
        }
        let Some(path) = self.current_media_path() else {
            self.toast("全片识图要先打开本机视频文件（直播、网络流只能手动识图）");
            return;
        };
        if !self.table.as_ref().map(|t| t.editable()).unwrap_or(false) && self.subtitle.is_none() {
            self.toast("先打开一份字幕：画面文字要跟着字幕文件落盘");
            return;
        }
        let dur = self.player.as_ref().map(|p| p.duration()).unwrap_or(0.0);
        if dur < 4.0 {
            self.toast("片长还没读出来，稍等一下再试");
            return;
        }
        let interval = Self::OCR_SCAN_STEP;
        let total = ((dur / interval).ceil() as usize).max(1);
        let (tx, rx) = mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ep = self.backend.clone();
        let generation = self.ocr_notes_generation;
        let reading = path.clone();
        let flag = cancel.clone();
        std::thread::spawn(move || {
            for k in 0..total {
                if flag.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = tx.send(OcrScanMsg::Done { cancelled: true });
                    return;
                }
                let t = k as f64 * interval;
                match ocr::at(&ep, &reading, t, Self::OCR_SCAN_SIDE) {
                    Ok((lines, size, eof)) => {
                        // 片尾到了：剩下几格没画面，直接收工
                        if eof {
                            break;
                        }
                        if tx
                            .send(OcrScanMsg::Step(OcrScanStep { t, lines, size }))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(e) => {
                        if tx.send(OcrScanMsg::Failed { t, err: e }).is_err() {
                            return;
                        }
                    }
                }
            }
            let _ = tx.send(OcrScanMsg::Done { cancelled: false });
        });
        self.ocr_scan = Some(OcrScan {
            path,
            generation,
            interval,
            total,
            done: 0,
            added: 0,
            errors: 0,
            tracks: Vec::new(),
            cancel,
            rx,
        });
        // 抽屉切到「画面文字」，进度和边扫边冒出来的条目都在这一页上
        self.notes_tab = true;
        self.toast(format!(
            "全片识图开始：每 {:.0} 秒一格，共 {} 格，大约 {} 分钟（不打断播放，随时可停）",
            interval,
            total,
            ((total as f64 * 0.55) / 60.0).round().max(1.0) as i64
        ));
    }

    /// 停止全片识图：先举手，等后台那一格回来自然收工（进度不会闪一下消失）。
    fn ocr_scan_stop(&mut self) {
        if let Some(scan) = self.ocr_scan.as_ref() {
            scan.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
            self.toast("正在停止全片识图…");
        }
    }

    /// 每帧收一次全片识图的消息。
    fn tick_ocr_scan(&mut self) {
        let Some(scan) = self.ocr_scan.as_ref() else {
            return;
        };
        // 换片、换字幕：这一轮的结果已经不属于当前这份字幕，作废
        let stale = scan.path != self.current_media_path().unwrap_or_default()
            || scan.generation != self.ocr_notes_generation;
        if stale {
            scan.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let mut msgs = Vec::new();
        let mut closed = false;
        loop {
            match scan.rx.try_recv() {
                Ok(m) => msgs.push(m),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // 线程没了（崩溃/被清掉）却没发收工：当成结束，别让进度条挂在那儿
                    closed = true;
                    break;
                }
            }
        }
        if closed && !msgs.iter().any(|m| matches!(m, OcrScanMsg::Done { .. })) {
            self.ocr_scan_finish(false);
            return;
        }
        for m in msgs {
            match m {
                OcrScanMsg::Step(step) => self.ocr_scan_step(step),
                OcrScanMsg::Failed { t, err } => {
                    eprintln!("全片识图 {t:.1}s 失败：{err}");
                    if let Some(s) = self.ocr_scan.as_mut() {
                        s.done += 1;
                        s.errors += 1;
                        if s.errors >= 6 {
                            s.cancel
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
                OcrScanMsg::Done { cancelled } => {
                    self.ocr_scan_finish(cancelled || stale);
                    return;
                }
            }
        }
        if closed {
            self.ocr_scan_finish(false);
        }
    }

    /// 一格结果：先当候选攒着，连续出现两格才落进表里（噪声只闪一下）。
    fn ocr_scan_step(&mut self, step: OcrScanStep) {
        let Some(mut scan) = self.ocr_scan.take() else {
            return;
        };
        scan.done += 1;
        scan.errors = 0;
        if step.size.0 > 0 && step.size.1 > 0 {
            self.ocr_frame_size = step.size;
        }
        let end = step.t + scan.interval;
        // 延长既有条目、需要新增的条目，都先记下来，循环里不动 self 的另一半
        let mut extend: Vec<(usize, f64)> = Vec::new();
        let mut fresh: Vec<usize> = Vec::new();
        for line in step.lines.iter() {
            if line.score < Self::OCR_SCAN_MIN_SCORE {
                continue;
            }
            let text = line.text.trim();
            if text.chars().count() < 2 {
                continue;
            }
            // 纯数字/纯符号一律当残字扔掉。皮带扣、纽扣、肩章上的两块色块，
            // 识别器会当成「00」稳稳读出来，置信度还高得离谱（样例里 0.98）。
            if !text.chars().any(|c| c.is_alphabetic()) {
                continue;
            }
            let (x, y) = self.ocr_note_pos(line.box_xy);
            let (w, h) = self.ocr_box_size(line.box_xy);
            // 同一处、同样的字，接上一格继续
            let hit = scan
                .tracks
                .iter()
                .rposition(|tr| tr.text == text && (tr.y - y).abs() < 0.06 && tr.end >= step.t - 0.01);
            if let Some(ti) = hit {
                let tr = &mut scan.tracks[ti];
                // 时间只往后走：重扫/回跳时别把已有的时间窗缩回去
                tr.end = tr.end.max(end);
                tr.hits += 1;
                let until = tr.end;
                match tr.note {
                    Some(i) => extend.push((i, until)),
                    None if tr.hits >= Self::OCR_SCAN_PERSIST => fresh.push(ti),
                    None => {}
                }
                continue;
            }
            scan.tracks.push(ScanTrack {
                text: text.to_string(),
                x,
                y,
                w,
                h,
                start: step.t,
                end,
                hits: 1,
                note: None,
            });
            // 置信度很高的一闪也算：硬字幕偶尔只停一秒
            if line.score >= 0.9 {
                fresh.push(scan.tracks.len() - 1);
            }
        }
        for (i, e) in extend {
            if let Some(note) = self.ocr_notes.get_mut(i) {
                note.end = note.end.max(e);
                self.ocr_notes_dirty = true;
            }
        }
        for ti in fresh {
            if scan.tracks[ti].note.is_some() {
                continue;
            }
            let tr = &scan.tracks[ti];
            let (text, x, y, w, h, start) = (tr.text.clone(), tr.x, tr.y, tr.w, tr.h, tr.start);
            if let Some(i) = self.note_add(&text, x, y, w, h, start, end) {
                scan.tracks[ti].note = Some(i);
                scan.added += 1;
            }
        }
        self.ocr_scan = Some(scan);
    }

    /// 收工：落盘 + 报一句结果。
    fn ocr_scan_finish(&mut self, cancelled: bool) {
        let Some(scan) = self.ocr_scan.take() else {
            return;
        };
        scan.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if self.ocr_notes_dirty {
            self.save_ocr_notes();
        }
        self.toast(format!(
            "全片识图{}：认出 {} 条画面文字（共 {} 条，看一下第 {} 格）",
            if cancelled { "已停止" } else { "完成" },
            scan.added,
            self.ocr_notes.len(),
            scan.done.min(scan.total).saturating_sub(1)
        ));
    }

    /// 画面文字轨加一条：时间窗已经被同样的字占着就跳过（重扫不会重复堆）。
    fn note_add(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        start: f64,
        end: f64,
    ) -> Option<usize> {
        if self
            .ocr_notes
            .iter()
            .any(|n| n.text == text && n.start < end - 0.01 && n.end > start + 0.01)
        {
            return None;
        }
        let index = self.ocr_notes.len();
        self.ocr_notes.push(ocr::Note {
            start,
            end: end.max(start + 0.2),
            text: text.to_string(),
            translation: String::new(),
            x,
            y,
            w,
            h,
        });
        self.ocr_notes_dirty = true;
        self.ocr_notes_at = Some(std::time::Instant::now());
        Some(index)
    }

    /// 识别框在画面里的宽高比例（0~1），位置大小都按当前帧尺寸折算。
    fn ocr_box_size(&self, box_xy: Option<(f32, f32, f32, f32)>) -> (f32, f32) {
        let (fw, fh) = self.ocr_frame_size;
        match box_xy {
            Some((x0, y0, x1, y1)) if fw > 0 && fh > 0 => (
                ((x1 - x0).abs() / fw as f32).clamp(0.02, 1.0),
                ((y1 - y0).abs() / fh as f32).clamp(0.02, 1.0),
            ),
            _ => (0.22, 0.09),
        }
    }

    /// 把一句画面文字送一次翻译（走 `/api/translate`，和本地字幕翻译同一个口），
    /// 回来写进 `ocr_notes[index]` 的译文。
    ///
    /// 后台线程跑：本地模型翻一句要一两秒，不能卡住画面。
    fn spawn_note_translate(&mut self, index: usize, src: String) {
        if src.trim().is_empty() {
            return;
        }
        if cfg!(test) {
            // 测试里不真去连后端：译文由测试自己往通道里塞，结果才可预期
            return;
        }
        let lang = self
            .table
            .as_ref()
            .map(|t| t.target_lang.clone())
            .unwrap_or_else(|| "zh".to_string());
        let ep = self.backend.clone();
        let tx = self.ocr_translate_tx.clone();
        let generation = self.ocr_notes_generation;
        // 术语表跟着当前媒体走：同目录 <同名>.glossary.tsv 由后端就近读
        let src_path = self.current_media_path().unwrap_or_default();
        std::thread::spawn(move || {
            let mut body = json::Value::object();
            body.set("lines", json::Value::Arr(vec![json::Value::from(src.clone())]));
            body.set("target_lang", json::Value::from(lang));
            body.set("source_path", json::Value::from(src_path));
            let result = translate_local_text(&ep, &body.to_json())
                .map(|mut v| v.pop().unwrap_or_default());
            let _ = tx.send(OcrTranslateResult { generation, index, expect: src, result });
        });
    }

    /// 只重译字幕表里的这一句（行右键）。走和本地字幕翻译同一个 `/api/translate`，
    /// 回来只覆盖这一行的译文；原文已经被改过、或者换了字幕就丢掉。
    fn spawn_cue_translate(&mut self, row: usize) {
        if cfg!(test) {
            // 测试里不真去连后端
            return;
        }
        let (src, lang) = {
            let Some(t) = self.table.as_ref() else {
                return;
            };
            let Some(r) = t.rows.get(row) else {
                return;
            };
            (r.text.trim().to_string(), t.target_lang.clone())
        };
        if src.is_empty() {
            self.toast("这一句还没有原文，先写原文再翻");
            return;
        }
        let ep = self.backend.clone();
        let tx = self.cue_translate_tx.clone();
        let src_path = self.current_media_path().unwrap_or_default();
        self.toast(format!("正在重译第 {} 句…", row + 1));
        std::thread::spawn(move || {
            let mut body = json::Value::object();
            body.set(
                "lines",
                json::Value::Arr(vec![json::Value::from(src.clone())]),
            );
            body.set("target_lang", json::Value::from(lang));
            body.set("source_path", json::Value::from(src_path));
            let result =
                translate_local_text(&ep, &body.to_json()).map(|mut v| v.pop().unwrap_or_default());
            let _ = tx.send(CueTranslateMsg::One(CueTranslateResult {
                row,
                expect: src,
                result,
            }));
        });
    }

    /// 字幕表多选后右键「重新翻译所选 N 句」：一次请求把选中的原文都送过去，
    /// 回来按原顺序写回各自的译文；原文中途被改过的那些行照旧丢弃。
    fn spawn_cues_translate(&mut self, rows: Vec<usize>) {
        if cfg!(test) {
            return;
        }
        let (items, lang) = {
            let Some(t) = self.table.as_ref() else {
                return;
            };
            let mut selected: Vec<usize> = rows
                .into_iter()
                .filter(|&i| i < t.rows.len())
                .collect();
            selected.sort_unstable();
            selected.dedup();
            let items: Vec<(usize, String)> = selected
                .into_iter()
                .filter_map(|row| {
                    let text = t.rows.get(row)?.text.trim().to_string();
                    if text.is_empty() {
                        None
                    } else {
                        Some((row, text))
                    }
                })
                .collect();
            (items, t.target_lang.clone())
        };
        if items.is_empty() {
            self.toast("所选句子没有原文，先写原文再翻");
            return;
        }
        if items.len() == 1 {
            self.spawn_cue_translate(items[0].0);
            return;
        }
        let ep = self.backend.clone();
        let tx = self.cue_translate_tx.clone();
        let src_path = self.current_media_path().unwrap_or_default();
        let count = items.len();
        self.toast(format!("正在重译所选 {count} 句…"));
        std::thread::spawn(move || {
            let mut body = json::Value::object();
            body.set(
                "lines",
                json::Value::Arr(
                    items
                        .iter()
                        .map(|(_, s)| json::Value::from(s.clone()))
                        .collect(),
                ),
            );
            body.set("target_lang", json::Value::from(lang));
            body.set("source_path", json::Value::from(src_path));
            let msg = match translate_local_text(&ep, &body.to_json()) {
                Ok(texts) => {
                    let results = items
                        .into_iter()
                        .enumerate()
                        .map(|(k, (row, expect))| CueTranslateResult {
                            row,
                            expect,
                            result: texts.get(k).cloned().ok_or_else(|| {
                                "翻译服务返回的译文条数不对".to_string()
                            }),
                        })
                        .collect();
                    CueTranslateMsg::Many(results)
                }
                Err(e) => CueTranslateMsg::Many(
                    items
                        .into_iter()
                        .map(|(row, expect)| CueTranslateResult {
                            row,
                            expect,
                            result: Err(e.clone()),
                        })
                        .collect(),
                ),
            };
            let _ = tx.send(msg);
        });
    }

    /// 收单句 / 批量重译：原文没变才写回译文，然后照常落盘。
    fn poll_cue_translate(&mut self) {
        while let Ok(msg) = self.cue_translate_rx.try_recv() {
            let (results, batched) = match msg {
                CueTranslateMsg::One(r) => (vec![r], false),
                CueTranslateMsg::Many(rs) => (rs, true),
            };
            let mut ok_count = 0usize;
            let mut empty_count = 0usize;
            let mut stale_count = 0usize;
            let mut first_err: Option<String> = None;
            for r in results {
                match r.result {
                    Ok(text) => {
                        let text = text.trim().to_string();
                        if text.is_empty() {
                            if !batched {
                                self.toast("译文是空的，没写进去");
                            } else {
                                empty_count += 1;
                            }
                            continue;
                        }
                        let same = self
                            .table
                            .as_ref()
                            .and_then(|t| t.rows.get(r.row))
                            .map(|row| row.text.trim() == r.expect.trim())
                            .unwrap_or(false);
                        if !same {
                            if !batched {
                                self.toast("这一句已经改过，旧译文没写进去");
                            } else {
                                stale_count += 1;
                            }
                            continue;
                        }
                        if let Some(t) = self.table.as_mut() {
                            if let Some(row) = t.rows.get_mut(r.row) {
                                row.translation = text;
                            }
                            t.note_edit();
                        }
                        ok_count += 1;
                        if !batched {
                            self.toast(format!("第 {} 句重译完了", r.row + 1));
                        }
                    }
                    Err(e) => {
                        if !batched {
                            self.toast(format!("重译没成功：{e}"));
                        } else if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
            }
            if batched {
                if let Some(e) = first_err {
                    if ok_count > 0 {
                        self.toast(format!("重译完成 {ok_count} 句，其余失败：{e}"));
                    } else {
                        self.toast(format!("重译没成功：{e}"));
                    }
                } else if ok_count > 0 {
                    let mut msg = format!("已重译所选 {ok_count} 句");
                    if stale_count > 0 {
                        msg.push_str(&format!("（{stale_count} 句已经改过，旧译文没写进去）"));
                    }
                    if empty_count > 0 {
                        msg.push_str(&format!("（{empty_count} 句译文为空）"));
                    }
                    self.toast(msg);
                } else if stale_count > 0 {
                    self.toast("所选句子已经改过，旧译文没写进去");
                } else if empty_count > 0 {
                    self.toast("译文是空的，没写进去");
                }
            }
        }
    }

    /// 一次把这轨里还没译文的条目翻完。
    ///
    /// 顺序发，不并发：本地模型一次只吃得下一个请求，抢并发只会互相拖慢；
    /// 每条回来都走 `poll_note_translate` 那套「只在还空着时写入」的判定。
    fn spawn_notes_translate_all(&mut self) {
        let todo: Vec<(usize, String)> = self
            .ocr_notes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.translation.trim().is_empty() && !n.text.trim().is_empty())
            .map(|(i, n)| (i, n.text.clone()))
            .collect();
        if todo.is_empty() {
            self.toast("画面文字的译文本就齐了");
            return;
        }
        if cfg!(test) {
            // 测试里不真去连后端
            return;
        }
        let lang = self
            .table
            .as_ref()
            .map(|t| t.target_lang.clone())
            .unwrap_or_else(|| "zh".to_string());
        let ep = self.backend.clone();
        let tx = self.ocr_translate_tx.clone();
        let generation = self.ocr_notes_generation;
        let src_path = self.current_media_path().unwrap_or_default();
        self.toast(format!("正在翻 {} 条画面文字…", todo.len()));
        std::thread::spawn(move || {
            for (index, src) in todo {
                let mut body = json::Value::object();
                body.set("lines", json::Value::Arr(vec![json::Value::from(src.clone())]));
                body.set("target_lang", json::Value::from(lang.clone()));
                body.set("source_path", json::Value::from(src_path.clone()));
                let result = translate_local_text(&ep, &body.to_json())
                    .map(|mut v| v.pop().unwrap_or_default());
                let _ = tx.send(OcrTranslateResult { generation, index, expect: src, result });
            }
        });
    }

    /// 收画面文字的译文：只补还空着的那一条；那条被改过/删过/换过字幕就丢弃。
    fn poll_note_translate(&mut self) {
        while let Ok(r) = self.ocr_translate_rx.try_recv() {
            if r.generation != self.ocr_notes_generation {
                continue;
            }
            match r.result {
                Ok(t) => {
                    let t = t.trim().to_string();
                    if t.is_empty() {
                        self.toast("译文是空的，没写进去");
                        continue;
                    }
                    let wrote = self.ocr_notes.get_mut(r.index).map(|n| {
                        let ok = n.text == r.expect && n.translation.trim().is_empty();
                        if ok {
                            n.translation = t.clone();
                        }
                        ok
                    });
                    match wrote {
                        Some(true) => {
                            self.ocr_notes_dirty = true;
                            self.ocr_notes_at = Some(std::time::Instant::now());
                            self.toast(format!("译文补上了：{t}"));
                        }
                        Some(false) => self.toast("那条已经被改过，译文没写进去"),
                        None => {}
                    }
                }
                Err(e) => {
                    eprintln!("画面文字译文失败：{e}");
                    self.toast(format!("译文没拿到：{e}"));
                }
            }
        }
    }

    /// 识别框（帧内像素）→ 视频区内的比例位置。没有框就落在画面中部偏下。
    ///
    /// 画面文字和对白是两轨，各画各的：认出来的字要是正好落在底部对白带上，
    /// 图层就压在对白字幕上（原文被盖住，看着像被替换了）。所以新记一条时默认
    /// 把位置抬到对白带上方——只管新记的，手动拖到哪儿是用户的事，不再干预。
    fn ocr_note_pos(&self, box_xy: Option<(f32, f32, f32, f32)>) -> (f32, f32) {
        /// 框中心低于这个比例就算落在对白带里
        const BOTTOM: f32 = 0.78;
        /// 对白带上方那条线：落在带里的字抬到这儿
        const ABOVE: f32 = 0.70;
        /// 框中心离左右边缘至少这么远才算对白带（招牌、角标常贴边，不抬）
        const SIDE: f32 = 0.18;
        let (w, h) = self.ocr_frame_size;
        let (x, y) = match box_xy {
            Some((x0, y0, x1, y1)) if w > 0 && h > 0 => (
                (((x0 + x1) / 2.0) / w as f32).clamp(0.05, 0.95),
                (((y0 + y1) / 2.0) / h as f32).clamp(0.05, 0.95),
            ),
            _ => (0.5, ABOVE),
        };
        if y >= BOTTOM && (SIDE..=1.0 - SIDE).contains(&x) {
            (x, ABOVE)
        } else {
            (x, y)
        }
    }

    /// 画面文字的落盘位置。
    ///
    /// 工作台任务跟着任务走（`work/ocr/<job>.tsv`）：任务没有真实字幕文件，
    /// 拿 `%TEMP%` 里那份临时 wb 表当钥匙，重启就丢、也会被系统清理。
    /// 本地字幕跟着字幕文件走（同名 `.ocr.tsv`），换字幕就换一份。
    fn ocr_notes_key(&self) -> Option<std::path::PathBuf> {
        if let Some(w) = self.workbench.as_ref() {
            let dir = positions::default_path().with_file_name("ocr");
            let _ = std::fs::create_dir_all(&dir);
            return Some(dir.join(format!("{}.tsv", w.job_id())));
        }
        self.subtitle.as_ref().map(|p| ocr::notes_path(p))
    }

    /// 换字幕/换任务时重挂画面文字：旧的一份先落盘，再按新钥匙读。
    fn rebind_ocr_notes(&mut self) {
        if self.ocr_notes_dirty {
            self.save_ocr_notes();
        }
        let key = self.ocr_notes_key();
        self.ocr_notes = key.as_ref().map(|f| ocr::load_notes(f)).unwrap_or_default();
        self.ocr_notes_file = key;
        self.ocr_notes_dirty = false;
        self.ocr_notes_at = None;
        // 换了一份画面文字，还在路上那些译文就对不上号了
        self.ocr_notes_generation = self.ocr_notes_generation.wrapping_add(1);
    }

    fn save_ocr_notes(&mut self) {
        let Some(file) = self.ocr_notes_file.clone() else {
            return;
        };
        if let Err(e) = ocr::save_notes(&file, &self.ocr_notes) {
            eprintln!("画面文字保存失败：{e}");
            self.toast(e);
            return;
        }
        self.ocr_notes_dirty = false;
        self.ocr_notes_at = None;
    }

    /// 画面文字的落笔与交互：交给 mpv 的 `osd-overlay` 画在画面上。
    ///
    /// 走这条路是因为常规模式（Legacy）画面是 mpv 自己的独立子窗口，
    /// egui 画什么都盖不上去；换成 OSD 就由 mpv 自己叠，老路子也看得见。
    /// 代价是画面区的鼠标事件进不了 egui，所以拖动/右键只能轮询系统光标。
    /// 画面区在屏幕上的矩形（物理像素）：OSD 的 PlayRes 就是铺满整个播放窗口的，
    /// 所以命中/拖动直接按这块算。优先量真窗口的位置——egui 里的舞台矩形
    /// 和子窗口之间差着边框、标题栏和 DPI 三套偏移，算出来会偏几十像素。
    fn ocr_video_inner(&self, video: egui::Rect, ppp: f32) -> (f32, f32, f32, f32) {
        self.video_host
            .as_ref()
            .and_then(|h| crate::win_util::window_screen_rect(h.hwnd()))
            .filter(|(_, _, w, h)| *w > 32.0 && *h > 32.0)
            .unwrap_or_else(|| {
                (
                    video.left() * ppp,
                    video.top() * ppp,
                    video.width() * ppp,
                    video.height() * ppp,
                )
            })
    }

    fn tick_ocr_notes(&mut self, video: egui::Rect, ppp: f32) {
        let pos = self.player.as_ref().map(|p| p.position()).unwrap_or(0.0);
        let res = self
            .player
            .as_ref()
            .and_then(|p| p.video_size())
            .unwrap_or((1920, 1080));
        let staged = !self.media.as_os_str().is_empty()
            || self.workbench.is_some()
            || self.live.is_some();
        if self.ocr_notes.is_empty() || !staged || video.width() < 40.0 || ppp <= 0.0 {
            if self.ocr_osd_live {
                self.ocr_osd_live = false;
                self.ocr_osd_sig = 0;
                if let Some(p) = self.player.as_mut() {
                    let _ = p.osd_overlay(OCR_OSD_ID, None, res);
                }
            }
            self.ocr_hover = None;
            self.ocr_drag = None;
            return;
        }

        // 光标 -> 视频帧里的比例坐标（物理像素，和绘制用的那把尺子一致）
        let (ix, iy, iw, ih) = self.ocr_video_inner(video, ppp);
        let norm = crate::win_util::cursor_screen()
            .filter(|(x, y)| *x >= ix && *x <= ix + iw && *y >= iy && *y <= iy + ih)
            .map(|(x, y)| ((x - ix) / iw, (y - iy) / ih));

        // 命中：时刻显示着的那几条里，谁的框压住了指针
        let hit = norm.and_then(|(nx, ny)| {
            self.ocr_notes
                .iter()
                .enumerate()
                .find(|(_, n)| {
                    pos >= n.start
                        && pos < n.end
                        && (nx - n.x).abs() <= (n.w * 0.5).max(0.02) + 0.01
                        && (ny - n.y).abs() <= (n.h * 0.5).max(0.02) + 0.01
                })
                .map(|(i, _)| i)
        });

        let (lb, rb) = crate::win_util::mouse_buttons();
        // 按下：在字上就抓住它；记下指针与字心的差，拖起来字不会跳到指针底下
        if lb && !self.ocr_lbtn {
            self.ocr_drag = hit;
            self.ocr_grab = match (hit, norm) {
                (Some(i), Some((nx, ny))) => self
                    .ocr_notes
                    .get(i)
                    .map(|n| (n.x - nx, n.y - ny)),
                _ => None,
            };
        }
        if let (Some(i), Some((nx, ny))) = (self.ocr_drag, norm) {
            if lb {
                let off = self.ocr_grab.unwrap_or((0.0, 0.0));
                if let Some(n) = self.ocr_notes.get_mut(i) {
                    n.x = (nx + off.0).clamp(0.02, 0.98);
                    n.y = (ny + off.1).clamp(0.02, 0.98);
                    self.ocr_notes_dirty = true;
                    self.ocr_notes_at = Some(std::time::Instant::now());
                }
            }
        }
        // 松手：位置落盘（拖动过程每帧都发 OSD，磁盘等半秒再写）
        if !lb && self.ocr_drag.take().is_some() {
            self.ocr_grab = None;
            self.save_ocr_notes();
        }
        // 右键：删掉这一条
        if rb && !self.ocr_rbtn {
            if let Some(i) = hit {
                self.ocr_notes.remove(i);
                self.save_ocr_notes();
                self.toast("已删掉这条画面文字");
            }
        }
        self.ocr_hover = if lb { self.ocr_drag } else { hit };
        self.ocr_lbtn = lb;
        self.ocr_rbtn = rb;

        // 拼这一帧该显示的字：一条一个事件，悬停/拖动的那条再补一个框
        let mut data = String::new();
        let fs = (res.1 as f32 * 0.045).round().max(14.0);
        for (i, n) in self.ocr_notes.iter().enumerate() {
            if pos < n.start || pos >= n.end {
                continue;
            }
            let cx = n.x * res.0 as f32;
            let cy = n.y * res.1 as f32;
            // 认出来的原文只是中间产物：这条翻了就在原位显示译文
            let shown = note_shown(n);
            // 译文和原文长短不一，命中框跟着字数伸缩，不然拖不到字的边上
            let stretch = (shown.chars().count() as f32 / n.text.chars().count().max(1) as f32)
                .clamp(0.6, 2.5);
            if self.ocr_hover == Some(i) || self.ocr_drag == Some(i) {
                let bw = (n.w * res.0 as f32 * stretch).max(24.0);
                let bh = (n.h * res.1 as f32).max(18.0);
                let (x0, y0) = (cx - bw * 0.5, cy - bh * 0.5);
                // 注意：mpv 的 ass-events 是「一行只有 Text 部分」，
                // 前面那些 Dialogue 字段不用写，写上去会被当成字显示出来
                data.push_str(&format!(
                    "{{\\an7\\pos({x0:.0},{y0:.0})\\p1\\bord0\\shad0\\alpha&H40&\\c&H4FD2FF&}}m 0 0 l {bw:.0} 0 l {bw:.0} {bh:.0} l 0 {bh:.0}{{\\p0}}\n"
                ));
            }
            data.push_str(&format!(
                "{{\\an5\\pos({cx:.0},{cy:.0})\\fs{fs:.0}\\bord2.5\\shad0\\c&HFFFFFF&\\3c&H101010&}}{}\n",
                ass_escape(shown)
            ));
        }
        let sig = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            data.hash(&mut h);
            h.finish()
        };
        if sig != self.ocr_osd_sig || !self.ocr_osd_live {
            self.ocr_osd_sig = sig;
            self.ocr_osd_live = true;
            if let Some(p) = self.player.as_mut() {
                if let Err(e) = p.osd_overlay(OCR_OSD_ID, Some(&data), res) {
                    eprintln!("画面文字叠层失败：{e}");
                }
            }
        }
    }

    /// 把识别出来的文字记进「画面文字」轨——独立一轨，对白表一个字都不碰。
    ///
    /// `box_xy` 是这一行在原画面里的像素框：图层按原位挂，落在底部对白带上的
    /// 抬到对白带上方（见 `ocr_note_pos`）。时间窗优先跟着盖住播放头的那句对白
    /// 走——画面上那行字停多久，这条就该显示多久；没有对白就按 2 秒兜底。
    ///
    /// 认出来的原文只是中间产物：记下来就顺手送一次翻译，回来写进这条的译文，
    /// 图层优先显示译文。
    fn insert_ocr_line(&mut self, text: &str, box_xy: Option<(f32, f32, f32, f32)>) {
        const DUR: f64 = 2.0;
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let at = self.ocr_at;
        let span = self
            .table
            .as_ref()
            .and_then(|t| t.row_covering(at).and_then(|i| t.rows.get(i)))
            .map(|r| (r.start, r.end))
            .unwrap_or((at, at + DUR));
        let (x, y) = self.ocr_note_pos(box_xy);
        let (w, h) = self.ocr_box_size(box_xy);
        let index = self.ocr_notes.len();
        self.ocr_notes.push(ocr::Note {
            start: span.0,
            end: span.1.max(span.0 + 0.2),
            text: text.to_string(),
            translation: String::new(),
            x,
            y,
            w,
            h,
        });
        self.ocr_notes_dirty = true;
        self.ocr_notes_at = Some(std::time::Instant::now());
        self.ocr_pick = None;
        self.spawn_note_translate(index, text.to_string());
        let mut msg = format!("已记进「画面文字」轨 · 正在翻译：{text}");
        if self.ocr_notes_file.is_none() {
            msg.push_str("（没有字幕文件，这份关掉就不留了）");
        }
        self.toast(msg);
    }

    fn toggle_caption_edit(&mut self) {
        if self.caption_editing {
            self.caption_editing = false;
            self.caption_snapshot = None;
            return;
        }
        let editable = self.table.as_ref().map(|t| t.editable()).unwrap_or(false);
        if !editable {
            self.toast("任务正在执行，字幕暂不可改");
            return;
        }
        // 和双击同一条规矩：只在暂停时改
        if !self.player.as_ref().map(|p| p.is_paused()).unwrap_or(false) {
            self.toast("先暂停（空格）再改这一句");
            return;
        }
        let pos = self.player.as_mut().map(|p| p.position()).unwrap_or(0.0);
        if self.timeline_row.is_none() {
            self.timeline_row = self.table.as_ref().and_then(|t| t.row_covering(pos));
        }
        self.caption_snapshot = self.timeline_row.and_then(|i| {
            self.table
                .as_ref()
                .and_then(|t| t.rows.get(i).map(|r| (i, r.text.clone(), r.translation.clone())))
        });
        if self.caption_snapshot.is_some() {
            self.caption_editing = true;
        }
    }

    fn toggle_fullscreen(&mut self) {
        if self.window.is_none() {
            return;
        }
        let entering = !self.fullscreen;
        // 进全屏前先记下窗口的位置和大小。winit 在 Windows 上退出全屏时
        // 会自己按 DPI 缩放还原，实测每切一次窗口就往右下挪几十像素，
        // 切几次就跑到屏幕外了——所以这里按记下的几何自己摆回去。
        if entering {
            if let Some(w) = self.window.as_ref() {
                if let Ok(pos) = w.inner_position() {
                    let size = w.inner_size();
                    self.fs_restore = Some((pos.x, pos.y, size.width, size.height));
                }
            }
        }
        self.fullscreen = entering;
        if entering {
            // 进全屏先把所有浮层收掉：它们都是顶层窗口，会浮在画面上不走
            self.close_settings();
            self.close_live_add();
            self.close_live_rec();
            if let Some(m) = self.speed_menu.as_ref() {
                m.close();
            }
            if let Some(m) = self.timeline_menu.as_ref() {
                m.close();
            }
        }
        if let Some(w) = self.window.as_ref() {
            if entering {
                let _ = w.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
            } else {
                let _ = w.set_fullscreen(None);
            }
        }
        if !entering {
            if let Some((x, y, wd, ht)) = self.fs_restore.take() {
                if let Some(w) = self.window.as_ref() {
                    let _ = w.request_inner_size(winit::dpi::PhysicalSize::new(wd.max(1), ht.max(1)));
                    let _ = w.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
                }
            }
        }
        // 全屏不要圆角（四角露桌面），退出全屏再装回去
        set_window_corner(self.hwnd(), !self.fullscreen);
        // 刚切完不弹「退出全屏」条：等鼠标真动了再露，别一进全屏就糊在脸上
        self.fs_move_at = None;
        self.fs_cursor = None;
        if !self.fullscreen {
            self.sync_fullscreen_bar();
        }
    }

    /// 全屏里的「退出全屏」小条：鼠标一动就露，停手 2 秒收起。
    ///
    /// 画面是 mpv 的子窗口压在最上面，全屏时主界面上什么都画不出来，
    /// 所以这枚小条只能是自己的顶层浮窗（见 `fullscreen_bar.rs`）。
    #[cfg(windows)]
    fn sync_fullscreen_bar(&mut self) {
        let Some(bar) = self.fs_bar.as_ref() else {
            return;
        };
        if !self.fullscreen {
            bar.hide();
            return;
        }
        let cursor = crate::caption_edit::cursor_screen();
        if let Some(c) = cursor {
            if self.fs_cursor != Some(c) {
                self.fs_cursor = Some(c);
                self.fs_move_at = Some(Instant::now());
            }
        }
        // 光标还压在小条上就别收——正要点的东西不能自己溜走
        let hot = cursor.map(|c| bar.contains(c)).unwrap_or(false);
        let fresh = self
            .fs_move_at
            .map(|t| t.elapsed().as_millis() < 2200)
            .unwrap_or(false);
        bar.sync(hot || fresh);
    }

    #[cfg(not(windows))]
    fn sync_fullscreen_bar(&mut self) {}

    /// 小条被点了 → 退出全屏
    #[cfg(windows)]
    fn poll_fullscreen_bar(&mut self) {
        let Some(bar) = self.fs_bar.as_ref() else {
            return;
        };
        if bar.poll() {
            self.toggle_fullscreen();
        }
    }

    #[cfg(not(windows))]
    fn poll_fullscreen_bar(&mut self) {}

    /// 窗口置顶：SetWindowPos 在 HWND_TOPMOST / HWND_NOTOPMOST 之间切。
    ///
    /// winit 没有暴露这个能力（它只管普通层级），只能自己调 user32；
    /// 全屏时也照常生效，退出全屏后置顶状态还在——和 Windows 惯例一致。
    fn toggle_always_on_top(&mut self) {
        self.always_on_top = !self.always_on_top;
        #[cfg(windows)]
        {
            const HWND_TOPMOST: isize = -1;
            const HWND_NOTOPMOST: isize = -2;
            const SWP_NOSIZE: u32 = 0x0001;
            const SWP_NOMOVE: u32 = 0x0002;
            const SWP_NOACTIVATE: u32 = 0x0010;
            let h = self.hwnd();
            if h != 0 {
                unsafe {
                    let after = if self.always_on_top {
                        HWND_TOPMOST
                    } else {
                        HWND_NOTOPMOST
                    };
                    crate::win32::SetWindowPos(
                        h as *mut std::ffi::c_void,
                        after as *mut std::ffi::c_void,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }

    /// 网络中转开关：把偏好翻面、落盘，然后让宿主按新参数重启一次。
    ///
    /// 宿主（yaoapp.exe）的参数只在拉起时生效，所以这里改完偏好就 kill 掉
    /// 它，supervisor 下一轮会用 `--relay` 重新拉起（最多约 6s）。中转是
    /// 纯志愿行为：关掉只意味着少一台中转，不会掐断任何已有会话——对端
    /// 会退回打洞或换别家中转。
    fn toggle_relay(&mut self) {
        let mut p = crate::prefs::Prefs::load_default();
        // 默认开（和 `yao_apps::relay_cfg` 保持一致）：没有偏好记录时点一下是「关」。
        let on = p.get_or("relay_on", "1") != "1";
        // 宿主 exe 不在时，写偏好只会换来「显示开 → 几秒后自己关」的错觉。
        // 直接讲清楚缺什么，偏好一个字节都不动。
        if on && !self.yao.host_present() {
            self.toast("没找到 yaoapp.exe：把 yaoapp.exe 放到 SubPlayer 目录里才能当中转");
            return;
        }
        p.set("relay_on", if on { "1" } else { "0" });
        p.save();
        // 先让界面立刻按目标值显示（宿主重起回来要 3–6s，不能等它）。
        self.relay_pending = Some((on, std::time::Instant::now()));
        self.yao.restart();
        if on {
            // 没填公网地址时先别许诺「公网中转」：宿主会用 STUN 探测，探不到
            // 就只在局域网生效——这句话得让人看得见，而不是以为全网都在借道。
            let public = p.get_or("relay_public", "").to_string();
            if public.is_empty() {
                self.toast("本机已当中转（公网地址自动探测；探不到则只在局域网）");
            } else {
                self.toast(format!("本机已当中转（{public}）"));
            }
        } else {
            self.toast("已停止中转");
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
        let c = caption_at(self.table.as_ref(), &self.subtitles, pos)?;
        // 纯音频时这层是 egui 自绘的，得跟着「显示」设置走：
        // 只看原文 → 去掉副行；只看译文 → 主行换成译文（没译文就留原文）。
        Some(match self.sub_display.as_str() {
            "source" => Caption {
                sub: String::new(),
                ..c
            },
            "target" => Caption {
                main: if c.sub.trim().is_empty() {
                    c.main
                } else {
                    c.sub
                },
                sub: String::new(),
            },
            _ => c,
        })
    }

    /// 退出前检查：能立即保存就启动后台保存；正在保存就等待结果。
    /// 返回 true 表示可以退出，false 表示仍需等待或保存失败。
    fn prepare_exit(&mut self) -> bool {
        let Some(t) = self.table.as_mut() else {
            return true;
        };
        if t.saving {
            self.exit_save_started = true;
            return false; // 由 flush_table_edits 收到结果后再检查
        }
        if !t.dirty {
            return true;
        }
        if !t.editable() {
            let msg = "字幕任务正在运行，最后修改无法写回；请先取消任务或稍后重试保存".to_string();
            t.error = Some(msg.clone());
            self.toast(msg);
            self.exit_requested = false;
            self.exit_save_started = false;
            return false;
        }
        self.exit_save_started = true;
        let ep = self.backend.clone();
        t.request_save(&ep);
        if t.saving {
            self.toast("正在保存最后修改，保存完成后退出");
            false
        } else {
            self.exit_requested = false;
            self.exit_save_started = false;
            self.toast("最后修改没能保存，已取消退出；请重试保存");
            false
        }
    }

    /// 保存结果回来后决定是否继续退出。
    fn finish_exit_save(&mut self) {
        if !self.exit_requested || !self.exit_save_started {
            return;
        }
        let still_saving = self.table.as_ref().map(|t| t.saving).unwrap_or(false);
        let dirty = self.table.as_ref().map(|t| t.dirty).unwrap_or(false);
        if still_saving {
            return;
        }
        if dirty {
            self.exit_requested = false;
            self.exit_save_started = false;
            self.toast("最后修改保存失败，已取消退出；字幕仍保留在窗口中");
        } else {
            self.exit_save_started = false;
        }
    }

    /// 登记一次“旧表保存后再切换”。返回 true 表示现在就可以执行。
    /// 返回 false 表示已排队等待；不可保存时直接报错，不丢弃旧表。
    fn prepare_switch(&mut self, switch: PendingSwitch) -> Result<bool, String> {
        if self.pending_switch.is_some() {
            return Err("上一个切换还在等待字幕保存，请稍候".to_string());
        }
        let table_generation = self.table_generation;
        let Some(t) = self.table.as_mut() else {
            return Ok(true);
        };
        if !t.local && !t.editable() && (t.dirty || t.saving) {
            return Err("任务正在执行，字幕修改暂时无法保存；请先取消任务或稍后重试".to_string());
        }
        if t.saving || t.dirty {
            if !t.saving {
                let ep = self.backend.clone();
                t.request_save(&ep);
                if !t.saving {
                    return Err(t
                        .error
                        .clone()
                        .unwrap_or_else(|| "字幕保存请求未能启动".to_string()));
                }
            }
            self.pending_switch = Some((table_generation, switch.clone()));
            self.toast(format!("旧字幕保存后继续{}", switch.label()));
            return Ok(false);
        }
        Ok(true)
    }

    /// 后台保存事件到达后继续已登记的切换。失败时保留原媒体和编辑。
    fn resume_pending_switch(&mut self, ok: bool) {
        let Some((generation, switch)) = self.pending_switch.clone() else {
            return;
        };
        if self.table_generation != generation || self.table.is_none() {
            // 等待期间任务被删除或强制解绑：原来的保存事件已不可能到达。
            self.pending_switch = None;
            self.toast("字幕表已关闭，未完成的切换已取消；可以重新选择媒体或任务");
            return;
        }
        if !ok {
            self.pending_switch = None;
            self.toast("旧字幕保存失败，已取消切换；修改仍保留在字幕表中");
            return;
        }
        let still_saving = self.table.as_ref().map(|t| t.saving).unwrap_or(false);
        let dirty = self.table.as_ref().map(|t| t.dirty).unwrap_or(false);
        if still_saving || dirty {
            // 保存期间又有编辑时，SegTable 会自动发起下一轮；继续等那个干净快照。
            return;
        }
        self.pending_switch = None;
        match switch {
            PendingSwitch::Media { media, subtitle, playlist_item } => {
                match self.open_media_now(media.clone(), subtitle.clone()) {
                    Ok(()) => {
                        if let Some(item) = playlist_item {
                            // open_media_now 会先清掉高亮；按媒体身份重新定位，
                            // 不能使用排队时的下标（期间可能删除/移动了项目）。
                            self.playlist.set_current_item(&item);
                        }
                    }
                    Err(e) => self.toast(e),
                }
            }
            PendingSwitch::ExternalSubtitle(path) => {
                match self.load_external_subtitle_now(&path) {
                    Ok(n) => self.toast(format!("已载入字幕（{n} 句）")),
                    Err(e) => self.toast(e),
                }
            }
            PendingSwitch::Live(resolved) => self.start_live_now(resolved),
            PendingSwitch::Workbench(job_id) => {
                if let Err(e) = self.switch_workbench_now(&job_id) {
                    self.toast(e);
                }
            }
            PendingSwitch::CloseJob { source } => self.finish_close_job(source),
        }
    }

    /// 播放列表与字幕表在右侧互斥：右侧一次只容一栏宽度。
    fn set_playlist_visible(&mut self, on: bool) {
        self.show_playlist = on;
        if on {
            // 面板一打开就要最新的一份任务状态：卡片上的「已完成 / 已保存」
            // 只能是刚问过后端的，不能是几分钟前的快照。
            self.jobs.request_refresh(&self.backend, true);
            if self.edit_mode == SubtitleEditMode::Table {
                self.set_edit_mode(SubtitleEditMode::Off);
            }
        }
    }

    fn set_edit_mode(&mut self, mode: SubtitleEditMode) {
        let mode = if self.table.is_none() {
            // 没有表就没有可编辑的句子。以前这里静默降级成 Off，菜单点了
            // 看着像「点不动」；现在把原因说出来。
            if matches!(mode, SubtitleEditMode::Table | SubtitleEditMode::Timeline) {
                let msg = if self.media.is_file() {
                    "这个视频还没有字幕表：先「新建转录」，或「载入字幕」打开字幕文件"
                } else {
                    "现在没有字幕表：先打开带字幕的视频/字幕文件，或新建转录"
                };
                self.toast(msg);
            }
            SubtitleEditMode::Off
        } else {
            mode
        };
        let entering = mode == SubtitleEditMode::Timeline
            && self.edit_mode != SubtitleEditMode::Timeline;
        self.edit_mode = mode;
        // 右侧一次只容一栏：打开字幕表就把播放列表收起来
        if mode == SubtitleEditMode::Table {
            self.show_playlist = false;
        }
        // 进方案 2 不再自动弹编辑层：编辑由「双击画面里的字幕」触发
        self.caption_editing = false;
        self.caption_snapshot = None;
        if mode != SubtitleEditMode::Timeline {
            self.timeline_row = None;
        }
        if entering {
            // 进方案 2 直接停在当前播放位置附近约 90 秒：全片视图下 1242 句
            // 铺满 1280px，每块只有 1px，既点不中也拖不动，之前每次都要手动
            // 放大才用得上。上次的镜头未必对得上现在这张表，所以不沿用旧视图。
            let dur = self.player.as_ref().map(|p| p.duration()).unwrap_or(0.0);
            let pos = self.player.as_ref().map(|p| p.position()).unwrap_or(0.0);
            if dur > 90.0 {
                self.timeline_view_span = 90.0;
                self.timeline_view_start =
                    (pos - 90.0 * 0.35).clamp(0.0, (dur - 90.0).max(0.0));
            } else {
                self.timeline_view_start = 0.0;
                self.timeline_view_span = 0.0;
            }
        }
        let key = match mode {
            SubtitleEditMode::Off => "off",
            SubtitleEditMode::Table => "table",
            SubtitleEditMode::Timeline => "timeline",
        };
        self.prefs.set("edit_mode", key);
        self.prefs.save();
    }

    /// 更换当前编辑表时推进代际。旧的本地翻译结果只能属于发起时的那张表。
    fn replace_table(&mut self, table: Option<table::SegTable>) {
        self.table = table;
        self.table_generation = self.table_generation.wrapping_add(1);
        self.local_translate_lang = None;
        // 任何强制换表都会让旧表的保存事件失去接收者。不能让 pending
        // 一直占着唯一的切换队列；保存成功后的正常路径会先自行清空 pending。
        if self.pending_switch.take().is_some() {
            self.toast("字幕表已更换，等待中的切换已取消；请重新选择目标");
        }
    }

    /// 解除工作台绑定。旧任务的轮询、seek 指令和字幕表都必须一起撤掉，
    /// 否则它们会把旧字幕挂到新视频上、把播放位置报错任务。
    /// 调用前必须确认表里没有未落盘修改。
    fn clear_workbench_binding(&mut self) {
        // 退出任务前先把画面文字落盘，再把画面层清干净（别把任务的字带到下一个片子）
        if self.ocr_notes_dirty {
            self.save_ocr_notes();
        }
        self.ocr_notes.clear();
        self.ocr_notes_file = None;
        self.ocr_notes_dirty = false;
        self.ocr_notes_at = None;
        self.workbench = None;
        self.workbench_generation = self.workbench_generation.wrapping_add(1);
        self.offset_pending = None;
        self.offset_in_flight = None;
        self.offset_failures = 0;
        self.offset_edit_at = None;
        self.replace_table(None);
        // 让仍在途中的旧任务加载结果失效，防止写回已解除绑定的任务表。
        self.table_load_in_flight = None;
        self.edit_mode = SubtitleEditMode::Off;
        self.timeline_row = None;
        self.timeline_view_start = 0.0;
        self.timeline_view_span = 0.0;
        self.caption_editing = false;
        self.caption_snapshot = None;
        self.wb_status.clear();
        self.wb_source.clear();
        // 媒体自身的 subtitle/subtitles/pending_subtitle 由打开或载入成功的
        // 调用方替换；打开失败时不能先清掉原任务的字幕状态。
    }

    /// 任务被删、源文件也不在了：把「当前媒体」清干净。
    /// 否则新建转录表单会一直指向一条已经失效的任务流地址。
    fn reset_media_after_job_gone(&mut self) {
        self.media = PathBuf::new();
        self.subtitle = None;
        self.subtitles = Default::default();
        self.pending_subtitle = None;
        self.media_loaded = false;
        self.position_key.clear();
        self.playlist.clear_current();
    }

    /// 打开一个文件（并挂上同名字幕）。
    /// 工作台绑定会在确认旧字幕已保存、新媒体已打开后解除。
    fn open_media(&mut self, media: PathBuf, subtitle: Option<PathBuf>) -> Result<bool, String> {
        let switch = PendingSwitch::Media {
            media: media.clone(),
            subtitle: subtitle.clone(),
            playlist_item: None,
        };
        if !self.prepare_switch(switch)? {
            return Ok(false);
        }
        self.exit_music_view_for_media();
        self.open_media_now(media.clone(), subtitle.clone())?;
        // 播放列表必须能看见正在播的东西：从命令行、启动恢复、任务中心或
        // AI 命令打开的文件，也入队并标成当前项，否则「播放」页里是空的。
        self.sync_playlist_current(&media, subtitle.as_deref());
        Ok(true)
    }

    /// 找到某条媒体对应的任务：运行中的优先，其次按创建时间取最新。
    /// 播放列表卡片上的进度、状态就取自这条任务。
    fn playlist_task_for(&self, media: &Path) -> Option<ui_types::PlaylistTask> {
        let job = self
            .jobs
            .jobs
            .iter()
            .filter(|j| {
                !j.source_path.is_empty() && same_media_path(Path::new(&j.source_path), media)
            })
            .max_by(|a, b| {
                a.is_running()
                    .cmp(&b.is_running())
                    .then(a.created.total_cmp(&b.created))
            })?;
        let active = matches!(
            job.status.as_str(),
            "pending" | "running" | "transcribing" | "translating"
        );
        let status = crate::i18n::tr_dynamic(job.status_label())
            .unwrap_or(job.status_label())
            .to_string();
        let failed = matches!(job.status.as_str(), "error" | "failed");
        let saved_name = std::path::Path::new(&job.saved_path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| job.saved_path.clone());
        let created = job.created_label();
        // 卡面第二行只放用户看得懂的东西：句数、时长、建任务的时间。
        // 任务 id 是排查用的，占着宽度反倒把「40 句」挤没了。
        let mut meta = format!("{} {}", job.segments, crate::i18n::tr("句"));
        if job.duration > 0.5 {
            meta.push_str(&format!(" · {}", crate::hms(job.duration)));
        }
        if !created.is_empty() {
            meta.push_str(&format!(" · {created}"));
        }
        Some(ui_types::PlaylistTask {
            job_id: job.id.clone(),
            status: job.status.clone(),
            label: status,
            stage: job.stage.clone(),
            progress: job.progress.clamp(0.0, 1.0) as f32,
            active,
            failed,
            resumable: job.can_resume(),
            busy: self.jobs.action_job.as_deref() == Some(job.id.as_str()),
            error: job.error.clone(),
            saved_name,
            saved_path: job.saved_path.clone(),
            meta,
        })
    }

    /// 让列表和「正在播的媒体」对齐：已在队列里就只挪高亮，不在就追加一项。
    fn sync_playlist_current(&mut self, media: &Path, subtitle: Option<&Path>) -> usize {
        if let Some(index) = self
            .playlist
            .items()
            .iter()
            .position(|item| same_media_path(&item.media, media))
        {
            self.playlist.set_current(index);
            return index;
        }
        let index = self
            .playlist
            .push(playlist::Item::new(
                media.to_path_buf(),
                subtitle.map(Path::to_path_buf),
            ));
        self.playlist.set_current(index);
        index
    }

    /// 已确认旧表保存完成后的实际打开操作，不再做任何同步网络/磁盘等待。
    fn open_media_now(&mut self, media: PathBuf, subtitle: Option<PathBuf>) -> Result<(), String> {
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
        // 打开本地文件就等于离开直播：直播态不清掉，进度条会一直写「直播中」
        self.live = None;
        self.live_url = None;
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
        note_last_played(&media);
        // 注意：不要清 pending_seek —— 命令行的 --start 是在 open_media 之前设好的，
        // 清掉它就丢了起播位置。切换文件时由 open_media 的调用方决定要不要重置。
        // 字幕要等文件加载完再挂（见 about_to_wait 里的 FileLoaded）
        self.pending_subtitle = sub;
        // 标题
        if let Some(w) = self.window.as_ref() {
            let name = media.file_name().unwrap_or_default().to_string_lossy();
            let _ = w.set_title(&format!("SubPlayer — {name}"));
        }
        // 本地文件的波形：没有任务 id，按路径问后端要（后台线程，不阻塞打开）
        self.load_local_waveform(&media);
        Ok(())
    }

    /// 本地媒体的波形：先清掉上一片的，再后台拉 `/api/waveform?path=`。
    /// 解码可能要几十秒（长片），回来时若已经换了片子就丢掉。
    fn load_local_waveform(&mut self, media: &Path) {
        self.waveform = None;
        if media.as_os_str().is_empty() || !media.is_file() {
            return;
        }
        let ep = self.backend.clone();
        let tx = self.wave_tx.clone();
        let path = media.to_path_buf();
        std::thread::spawn(move || {
            let q = format!(
                "/api/waveform?path={}",
                percent_encode(&path.to_string_lossy())
            );
            let w = http::get(&ep, &q, None, Duration::from_secs(120))
                .ok()
                .filter(|r| r.status == 200)
                .and_then(|r| waveform::Waveform::parse(&r.body))
                .map(std::sync::Arc::new);
            let _ = tx.send((path, w));
        });
    }

    fn poll_local_waveform(&mut self) {
        while let Ok((path, w)) = self.wave_rx.try_recv() {
            let key = path.to_string_lossy().to_string();
            if let Some(w) = &w {
                // 曲库多轨视图也用这份缓存（整曲 / 各分轨按路径取）
                self.track_waves.insert(key.clone(), w.clone());
            }
            self.track_wave_loading.remove(&key);
            // 期间的片子已经换了：这份峰值只留在多轨缓存里，不上主时间轴
            if self.media != path {
                continue;
            }
            if let Some(w) = w {
                self.waveform = Some(w);
            }
        }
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
            self.title = format!("SubPlayer — 工作台 {}", wb.job_id());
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
            // 走统一入口，字幕会被安排上，这份媒体也会进播放列表
            let media = self.media.clone();
            let sub = self.subtitle.clone();
            if let Err(e) = self.open_media(media, sub) {
                eprintln!("初始媒体打开失败：{e}");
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

    /// 当前加载的媒体是不是这首歌的音频：整曲、某条分轨，或多选独奏叠出来的混音
    fn media_is_song_audio(&self, song: &music::Song) -> bool {
        (!song.file.is_empty() && same_media_path(&self.media, Path::new(&song.file)))
            || song
                .stems
                .iter()
                .any(|st| same_media_path(&self.media, Path::new(&st.file)))
            || self
                .music_mix_path
                .as_deref()
                .is_some_and(|m| same_media_path(&self.media, Path::new(m)))
    }

    /// 播放器里现在装的是不是曲库里的音乐（整曲 / 分轨 / 独奏混音）。
    fn media_is_library_music(&self) -> bool {
        if self.media.as_os_str().is_empty() {
            return false;
        }
        self.music.songs.iter().any(|s| self.media_is_song_audio(s))
    }

    /// 进音乐页（第一次装音乐文件）之前，把播放器里原来的本地视频记下来：
    /// 路径、字幕、当前进度和对应的列表项。音乐之间切换时不清掉这条记忆。
    fn remember_video_before_music(&mut self) {
        if self.media_is_library_music() {
            return;
        }
        let keep = self.live.is_none()
            && !self.media.as_os_str().is_empty()
            && self.media.is_file();
        if !keep {
            self.music_prev_video = None;
            return;
        }
        let pos = self.player.as_ref().map(|p| p.position()).unwrap_or(0.0);
        self.save_position_now();
        let item = self
            .playlist
            .items()
            .iter()
            .find(|it| same_media_path(&it.media, &self.media))
            .cloned();
        self.music_prev_video = Some(PrevVideo {
            media: self.media.clone(),
            subtitle: self.subtitle.clone(),
            pos,
            item,
        });
    }

    /// 要播本地视频 / 开任务时，先把音乐页收掉：画面还给视频这一摊，
/// 不留下「音乐视图 + 视频在底下播」的混搭状态。
    fn exit_music_view_for_media(&mut self) {
        self.music_view = false;
        self.music_ended = false;
        self.music_prev_video = None;
        if self.playlist_tab == 2 {
            self.playlist_tab = 0;
        }
    }

    /// 从音乐页回到视频页：把正在装的曲库音乐停下，再把进音乐页之前那部本地视频
    /// 按原进度以暂停态装回来（没有可还原的就清空，绝不让音乐留在视频栏里）。
    fn restore_video_after_music(&mut self) {
        if !self.media_is_library_music() {
            return;
        }
        self.music_ended = false;
        let Some(prev) = self.music_prev_video.take().filter(|p| p.media.is_file()) else {
            self.clear_loaded_media();
            return;
        };
        // 暂停态 + 原位置：FileLoaded 会消费 pending_seek
        if let Some(pl) = self.player.as_mut() {
            let _ = pl.set_pause(true);
        }
        self.pending_seek_target = None;
        self.pending_seek = if prev.pos > 0.05 { Some(prev.pos) } else { None };
        if let Err(e) = self.open_media_now(prev.media, prev.subtitle) {
            self.toast(e);
            self.clear_loaded_media();
            return;
        }
        if let Some(item) = prev.item.as_ref() {
            self.playlist.set_current_item(item);
        }
    }

    /// 按当前独奏选择算出该播哪个文件：整曲 / 单条分轨 / 多条叠加的混音。
    fn music_selection_file(&mut self, song: &music::Song) -> Option<String> {
        if self.music_solo.is_empty() {
            return Some(song.file.clone());
        }
        if self.music_solo.len() == 1 {
            return song
                .stems
                .iter()
                .find(|s| s.id == self.music_solo[0])
                .map(|s| s.file.clone());
        }
        match music::mix(&self.backend, &song.id, &self.music_solo) {
            Ok(p) => Some(p),
            Err(e) => {
                self.toast(format!("混音失败：{e}"));
                None
            }
        }
    }

    /// 选中的这首音乐是不是已经播到结尾（播完停住 / 位置贴到末尾）
    fn at_music_end(&self) -> bool {
        if self.music_ended {
            return true;
        }
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        p.duration() > 0.5 && p.position() >= p.duration() - 0.15
    }

    /// 打开一个音乐文件，从 `pos` 秒开始；`paused` 为 true 时载入后停在原地不响。
    /// 用于换歌、换独奏组合时无缝保持位置/播放状态。
    fn open_music_file_at(&mut self, p: PathBuf, pos: f64, paused: bool) {
        if !p.is_file() {
            self.toast("音频文件不在了，双击列表里的歌重新取一次");
            return;
        }
        self.remember_video_before_music();
        let switch = PendingSwitch::Media {
            media: p.clone(),
            subtitle: None,
            playlist_item: None,
        };
        match self.prepare_switch(switch) {
            Ok(true) => {
                // 切歌/切分轨不该继承上一首的暂停态
                if let Some(pl) = self.player.as_mut() {
                    let _ = pl.set_pause(paused);
                }
                self.pending_seek_target = None;
                self.pending_seek = if pos > 0.05 { Some(pos) } else { None };
                self.music_ended = false;
                if let Err(e) = self.open_media_now(p, None) {
                    self.toast(format!("播放失败：{e}"));
                }
                // 直接打开的音频不在队列里，列表不该高亮任何一项
                self.playlist.clear_current();
            }
            Ok(false) => {}
            Err(e) => self.toast(e),
        }
    }

    /// 把音乐曲库里的一首交给播放器本体播（mp3 走音频舞台）。
    ///
    /// 同一首再点一下就是播/暂停——按钮上写的“播放/暂停”要照这个来；
    /// 已经播到结尾时再点则是从头重新播放。
    fn play_music_file(&mut self, path: &str) {
        let p = PathBuf::from(path);
        if !p.is_file() {
            self.toast("音频文件不在了，双击列表里的歌重新取一次");
            return;
        }
        if same_media_path(&self.media, &p) {
            let ended = self.at_music_end();
            if let Some(pl) = self.player.as_mut() {
                if ended {
                    let _ = pl.seek(0.0);
                    let _ = pl.set_pause(false);
                } else {
                    let _ = pl.set_pause(!pl.is_paused());
                }
            }
            self.music_ended = false;
            return;
        }
        self.open_music_file_at(p, 0.0, false);
    }

    /// 播曲库里第 i 首整曲。
    ///
    /// `toggle_if_stem`：正在听这首歌（整曲 / 分轨 / 独奏混音）时，只做播/暂停
    /// （底栏播放键的口径）；点「整曲」独奏 / 「播放整曲」/ 双击卡片时传 false，
    /// 一定要切回整曲混音。
    fn start_music_song(&mut self, i: usize, toggle_if_stem: bool) {
        let Some(song) = self.music.songs.get(i).cloned() else {
            return;
        };
        if toggle_if_stem && self.media_is_song_audio(&song) {
            let ended = self.at_music_end();
            if let Some(pl) = self.player.as_mut() {
                if ended {
                    // 播完了再按播放：回到开头重新播
                    let _ = pl.seek(0.0);
                    let _ = pl.set_pause(false);
                } else {
                    let _ = pl.set_pause(!pl.is_paused());
                }
            }
            self.music_ended = false;
            return;
        }
        // 多轨视图里还留着独奏组合（比如刚从视频页切回音乐页）：底栏播放就播这个组合，
        // 而不是把它清掉改播整曲
        if toggle_if_stem
            && !self.music_solo.is_empty()
            && song
                .stems
                .iter()
                .any(|st| self.music_solo.iter().any(|id| id == &st.id))
        {
            let target = self.music_selection_file(&song).unwrap_or_default();
            if target.is_empty() {
                self.toast("这首歌还没有音频文件");
                return;
            }
            self.music_sel = Some(song.id.clone());
            self.music_view = true;
            self.music_progress = None;
            self.music_poll_at = Instant::now();
            self.music_mix_path = if self.music_solo.len() >= 2 {
                Some(target.clone())
            } else {
                None
            };
            self.open_music_file_at(PathBuf::from(target), 0.0, false);
            return;
        }
        // 播整曲：清掉独奏选择
        self.music_solo.clear();
        self.music_mix_path = None;
        // 点播放就该出声：本地没 mp3 就先悄悄取回来再放，别让人多按一次
        let mut path = song.file.clone();
        if path.is_empty() {
            if !matches!(song.status.as_str(), "complete" | "stopped" | "paused") {
                self.toast("还在生成，完成后会自动取回来");
                return;
            }
            self.music_busy = true;
            let ep = self.backend.clone();
            match music::save(&ep, &song.id) {
                Ok(p) => {
                    path = p;
                    if let Ok(st) = music::State::load(&ep) {
                        self.music = st;
                    }
                }
                Err(e) => {
                    self.music_busy = false;
                    self.toast(format!("取音频失败：{e}"));
                    return;
                }
            }
            self.music_busy = false;
        }
        self.play_music_file(&path);
    }

    /// 多选独奏：整曲 = 清空独奏；分轨 = 勾选/取消勾选，可多条叠加。
    ///
    /// 正在放这首歌时保持当前位置和播放/暂停状态换成新的组合；
    /// 没在放这首歌（视频/别的歌）就立刻从 0 开播选中的组合。
    fn toggle_music_solo(&mut self, i: usize, lane: &str) {
        let Some(song) = self.music.songs.get(i).cloned() else {
            return;
        };
        if lane == "master" {
            self.music_solo.clear();
        } else if song.stems.iter().any(|s| s.id == lane) {
            if let Some(k) = self.music_solo.iter().position(|x| x == lane) {
                self.music_solo.remove(k);
            } else {
                self.music_solo.push(lane.to_string());
            }
        } else {
            return;
        }
        // 分轨固定顺序：混音缓存文件名/命中都稳定
        let order = ["vocals", "drums", "bass", "guitar", "piano", "other"];
        self.music_solo
            .sort_by_key(|id| order.iter().position(|x| x == id).unwrap_or(99));

        let was_here =
            self.music_sel.as_deref() == Some(song.id.as_str()) && self.media_is_song_audio(&song);
        let ended = self.music_ended;
        let pos = if was_here && !ended {
            self.player.as_ref().map(|p| p.position()).unwrap_or(0.0)
        } else {
            0.0
        };
        let keep_paused =
            was_here && !ended && self.player.as_ref().is_some_and(|p| p.is_paused());

        let target = self.music_selection_file(&song).unwrap_or_default();
        if target.is_empty() {
            self.toast("这首歌还没有音频文件");
            return;
        }
        self.music_sel = Some(song.id.clone());
        self.music_view = true;
        self.music_progress = None;
        self.music_poll_at = Instant::now();
        self.music_mix_path = if self.music_solo.len() >= 2 {
            Some(target.clone())
        } else {
            None
        };
        if same_media_path(&self.media, Path::new(&target)) {
            // 选来选去还是同一个文件（比如整曲状态下再点整曲）：不打断播放
            return;
        }
        let p = PathBuf::from(target);
        if was_here {
            self.open_music_file_at(p, pos, keep_paused);
        } else {
            self.open_music_file_at(p, 0.0, false);
        }
    }

    /// 正在播的这首在曲库里的下标；播的是视频/别的文件时是 None。
    fn current_music_index(&self) -> Option<usize> {
        let id = self.music_sel.as_deref()?;
        self.music
            .songs
            .iter()
            .position(|s| s.id == id && self.media_is_song_audio(s))
    }

    /// 一首放完：顺序接下一首（到底就停），列表循环接回第一首。
    /// 本地还没 mp3 的歌直接跳过——别为了接一首歌去拉一次成品。
    fn advance_music(&mut self, from: usize, wrap: bool) {
        let n = self.music.songs.len();
        if n == 0 {
            return;
        }
        for k in 1..=n {
            let j = if wrap {
                (from + k) % n
            } else {
                if from + k >= n {
                    continue;
                }
                from + k
            };
            let (file, id) = {
                let s = &self.music.songs[j];
                (s.file.clone(), s.id.clone())
            };
            if file.is_empty() {
                continue;
            }
            self.music_sel = Some(id);
            self.music_solo.clear();
            self.music_mix_path = None;
            self.music_progress = None;
            self.music_poll_at = Instant::now();
            if j == from {
                // 列表循环但曲库只有这一首：原地从头再来
                if let Some(p) = self.player.as_mut() {
                    let _ = p.seek(0.0);
                    let _ = p.set_pause(false);
                }
                self.music_ended = false;
            } else {
                self.music_ended = false;
                self.play_music_file(&file);
            }
            return;
        }
    }

    /// 进音乐生成视图时把正在放的视频/音频停下：画面已经让给生成界面了，
    /// 只剩声音在响会让人以为程序没反应。位置保留，切回去接着放。
    ///
    /// 例外：正在放的就是曲库里的歌。那个声音本来就是音乐页要的，
    /// 在这儿停掉就成了「点一下音乐页就断歌」。
    fn pause_for_music(&mut self) {
        if self.current_music_index().is_some() {
            return;
        }
        // 正在放的是选中这首歌的分轨：同样是音乐页要的声音，别停
        let on_stem = self
            .music_sel
            .as_ref()
            .and_then(|id| self.music.songs.iter().find(|s| &s.id == id))
            .is_some_and(|s| {
                s.stems
                    .iter()
                    .any(|st| same_media_path(&self.media, Path::new(&st.file)))
            });
        if on_stem {
            return;
        }
        if let Some(p) = self.player.as_mut() {
            if !p.is_paused() {
                let _ = p.set_pause(true);
            }
        }
    }

    /// 曲库与进度轮询：音乐视图开着或停在「音乐」页签时每 1.5 秒一次。
    /// 只查一首的进度（生成视图里选中的那个）；生成完成后自动把 mp3 取回来，
    /// 列表里马上就能听，不用再去点一次「取回音频」。
    fn tick_music(&mut self) {
        // 先收上一轮的结果（后台线程已经把 HTTP 做完了）
        self.poll_music();
        // 模型设置开着也要刷：那一组里有一行是 ACE Music 的安装状态
        #[cfg(windows)]
        let model_open = self.model_win.is_some();
        #[cfg(not(windows))]
        let model_open = false;
        let want = self.music_view || self.playlist_tab == 2 || model_open;
        if !want || self.music_in_flight || Instant::now() < self.music_poll_at {
            return;
        }
        self.music_poll_at = Instant::now() + Duration::from_millis(1500);
        self.music_in_flight = true;
        let ep = self.backend.clone();
        let tx = self.music_tx.clone();
        let sel = self.music_sel.clone();
        // 封面：选中那首换了才去取一次（本地接口，PNG 几 KB）
        let cached = self.music_cover.as_ref().map(|(i, _)| i.clone());
        let pending = self.music_cover_png.as_ref().map(|(i, _)| i.clone());
        let need_cover = sel
            .as_ref()
            .map(|id| Some(id) != cached.as_ref() && Some(id) != pending.as_ref())
            .unwrap_or(false);
        if need_cover {
            self.music_cover = None;
            self.music_cover_png = None;
        }
        let needs_save = sel
            .as_ref()
            .map(|id| {
                self.music
                    .songs
                    .iter()
                    .any(|s| &s.id == id && s.file.is_empty() && s.status == "complete")
            })
            .unwrap_or(false);
        std::thread::spawn(move || {
            if let Ok(st) = music::State::load(&ep) {
                let _ = tx.send(MusicPoll::State(st));
            }
            let Some(id) = sel else {
                let _ = tx.send(MusicPoll::Done);
                return;
            };
            if need_cover {
                if let Ok(bytes) = music::cover(&ep, &id) {
                    let _ = tx.send(MusicPoll::Cover(id.clone(), bytes));
                }
            }
            if let Ok((status, secs, stage)) = music::progress(&ep, &id) {
                let _ = tx.send(MusicPoll::Progress(id.clone(), status.clone(), secs, stage));
                if status == "complete" && needs_save {
                    // 成品还没取回本地：这一步要转码，慢，绝不能放在界面线程
                    if let Ok(_file) = music::save(&ep, &id) {
                        if let Ok(st) = music::State::load(&ep) {
                            let _ = tx.send(MusicPoll::Saved(st));
                        }
                    }
                }
            }
            let _ = tx.send(MusicPoll::Done);
        });
    }

    /// 收曲库轮询结果，更新界面状态。不碰网络。
    fn poll_music(&mut self) {
        use std::sync::mpsc::TryRecvError;
        loop {
            match self.music_rx.try_recv() {
                Ok(MusicPoll::State(st)) => {
                    self.music = st;
                }
                Ok(MusicPoll::Progress(id, status, secs, stage)) => {
                    self.music_progress = Some((id.clone(), secs, stage.clone()));
                    if status == "failed" {
                        self.toast(if stage.is_empty() {
                            "生成失败".to_string()
                        } else {
                            format!("生成失败：{stage}")
                        });
                    }
                }
                Ok(MusicPoll::Saved(st)) => {
                    self.music = st;
                    self.toast("生成完成，音频已取回");
                }
                Ok(MusicPoll::Cover(id, bytes)) => {
                    if self.music_sel.as_deref() == Some(id.as_str()) {
                        self.music_cover_png = Some((id, bytes));
                    }
                }
                Ok(MusicPoll::Service(start, out)) => {
                    self.music_poll_at = Instant::now();
                    match out {
                        Ok(()) => self.toast(if start {
                            "正在启动 ACE Music…（加载 6.3 GB 权重）"
                        } else {
                            "已停止 ACE Music 服务"
                        }),
                        Err(e) => self.toast(format!("ACE Music：{e}")),
                    }
                }
                Ok(MusicPoll::Done) => {
                    self.music_in_flight = false;
                    break;
                }
                Err(TryRecvError::Empty) => {
                    // 一轮还没跑完：下一帧接着收
                    if self.music_in_flight
                        && self.music_poll_at.elapsed() > Duration::from_secs(20)
                    {
                        // 兜底：线程意外死了别让轮询永远停着
                        self.music_in_flight = false;
                    }
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    self.music_in_flight = false;
                    break;
                }
            }
        }
    }

    /// 切到播放列表里的第 i 项。
    /// 返回 false 表示索引无效、引擎打开失败，或旧工作台字幕保存失败。
    fn play_index(&mut self, i: usize) -> bool {
        let Some(item) = self.playlist.items().get(i).cloned() else {
            return false;
        };
        self.exit_music_view_for_media();
        let switch = PendingSwitch::Media {
            media: item.media.clone(),
            subtitle: item.subtitle.clone(),
            playlist_item: Some(item.clone()),
        };
        match self.prepare_switch(switch) {
            Ok(true) => {
                let Some(item) = self.playlist.items().get(i).cloned() else {
                    return false;
                };
                match self.open_media_now(item.media, item.subtitle) {
                    Ok(()) => {
                        self.playlist.set_current(i);
                        true
                    }
                    Err(_) => false,
                }
            }
            Ok(false) => false,
            Err(e) => {
                self.toast(e);
                false
            }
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
    ///
    /// 同时清掉这条媒体的断点记录：否则用户把它从列表删掉后，下次启动
    /// `last_played_media()` 还会按 positions.json 把片子恢复回来并自动播放。
    fn remove_playlist_item(&mut self, index: usize) -> bool {
        let Some(item) = self.playlist.items().get(index).cloned() else {
            return false;
        };
        let Some(was_current) = self.playlist.remove(index) else {
            return false;
        };
        let key = positions::media_key(&item.media);
        self.positions.forget(&key);
        self.positions.save();
        clear_last_played_if_matches(&key);
        // 正在播这条：继续播，但别再定时把断点写回去；否则下一次启动又会恢复。
        if !self.position_key.is_empty() && same_media_path(Path::new(&self.position_key), &item.media) {
            self.position_key.clear();
        }
        if was_current {
            self.toast("已从列表移除当前项（继续播放，不删除磁盘文件）");
        }
        true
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
            // 只有「还停在刚才跳到的地方」才算重复事件；
            // 播放已经走远了再点同一句，必须能跳回去
            let still_there = self
                .player
                .as_ref()
                .map(|p| (p.position() - target).abs() < 0.25)
                .unwrap_or(false);
            if (last - target).abs() < 0.05 && still_there {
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
        // 播完之后手动拖/点进度条：位置已经变了，不再是「停在结尾」状态
        self.music_ended = false;
    }

    /// 右下角弹个提示，3 秒后自动消失
    fn toast(&mut self, msg: impl Into<String>) {
        let m: String = msg.into();
        self.toast = Some((model_hint(&m), Instant::now()));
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

    /// 后台拉一次权重清单。扫目录 + 探侧车状态，别占 UI 线程。
    fn fetch_models(&mut self) {
        if self.models_load_in_flight {
            return;
        }
        self.models_load_in_flight = true;
        let ep = self.backend.clone();
        let tx = self.models_tx.clone();
        std::thread::spawn(move || {
            let result = models::Catalog::load(&ep);
            let _ = tx.send(ModelsResult::Loaded(result));
        });
    }

    /// 模型页「重新检测」：丢掉后端十分钟的硬件缓存，重探一次（走后台）
    fn recheck_plan(&mut self) {
        if self.plan_checking {
            self.toast("上一次检测还没回来，稍等");
            return;
        }
        self.plan_checking = true;
        let ep = self.backend.clone();
        let tx = self.models_tx.clone();
        std::thread::spawn(move || {
            let result = models::Plan::recheck(&ep);
            let _ = tx.send(ModelsResult::Hardware(result));
        });
    }

    /// 侧车在显卡上起不来、自动退回 CPU 时说一句（说明变了才弹，别唠叨）
    fn toast_plan_fallback(&mut self) {
        let note = self
            .models
            .as_ref()
            .and_then(|c| c.plan.as_ref())
            .map(|p| p.fallback.clone())
            .unwrap_or_default();
        if note == self.plan_fallback {
            return;
        }
        self.plan_fallback = note.clone();
        if !note.is_empty() {
            self.toast(note);
        }
    }

    /// 模型窗口里点了一行：把这个目录下第一份能用的权重设成当前。
    fn pick_model(&mut self, model: &str) {
        self.pick_model_with(model, true);
    }

    /// `retry=false` 表示清单刚重扫过还是没找到——这时只提示，不再重扫。
    fn pick_model_with(&mut self, model: &str, retry: bool) {
        let Some(lib) = self.model_lib.as_ref() else {
            return;
        };
        let Some((kind, dir)) = lib
            .models
            .iter()
            .find(|i| i.model == model)
            .map(|i| (i.kind, i.dir.clone()))
        else {
            return;
        };
        let key = self.models.as_ref().and_then(|cat| {
            let list = cat.list(kind);
            list.iter()
                .find(|c| c.dir == dir && c.usable)
                .or_else(|| list.iter().find(|c| c.dir == dir))
                .map(|c| c.key.clone())
        });
        if let Some(key) = key {
            self.pending_pick = None;
            self.apply_model(kind, key);
            return;
        }
        // 刚下完的权重磁盘上有、清单里还没有：清单是打开窗口那一刻拍的快照。
        // 重扫一次，结果回来再替他点这一下。
        if retry && !self.models_load_in_flight {
            self.pending_pick = Some(model.to_string());
            self.fetch_models();
            self.toast("这份刚下完，正在刷新清单…");
            return;
        }
        self.pending_pick = None;
        self.toast("这份模型还没到齐，先点「下载」");
    }

    /// 切一份权重。后端会停掉正在跑的侧车，所以慢一点也要走后台。
    fn apply_model(&mut self, kind: models::Kind, key: String) {
        if self.models_save_in_flight {
            self.toast("上一个切换还在处理，稍等");
            return;
        }
        self.models_save_in_flight = true;
        let ep = self.backend.clone();
        let tx = self.models_tx.clone();
        std::thread::spawn(move || {
            let result = models::Catalog::apply(&ep, kind, &key);
            let _ = tx.send(ModelsResult::Applied(kind, result));
        });
    }

    /// 收集后台模型请求的结果。
    fn poll_models_results(&mut self) {
        while let Ok(result) = self.models_rx.try_recv() {
            match result {
                ModelsResult::Loaded(Ok(cat)) => {
                    self.models_load_in_flight = false;
                    self.models = Some(cat);
                    self.warn_plan_once();
                    self.toast_plan_fallback();
                    // 用户点的是刚下完那一行：清单刚扫回来，替他补上这一下
                    if let Some(model) = self.pending_pick.take() {
                        self.pick_model_with(&model, false);
                    }
                }
                ModelsResult::Loaded(Err(e)) => {
                    self.models_load_in_flight = false;
                    self.toast(format!("取模型清单失败：{e}"));
                }
                ModelsResult::Applied(kind, Ok(cat)) => {
                    self.models_save_in_flight = false;
                    // 停掉了侧车就得说清楚：不然用户会以为「已经用上了」
                    let msg = if cat.stopped.is_empty() {
                        format!("已切换，{}用新权重", kind.stage())
                    } else {
                        format!(
                            "已切换；{}服务已停，{}会按新权重重启",
                            cat.stopped.join("、"),
                            kind.stage()
                        )
                    };
                    self.toast(msg);
                    self.models = Some(cat);
                    // 换成一份装不下的权重：档位会变（可能退回 CPU），值得再提醒一次
                    self.plan_warned = false;
                    self.warn_plan_once();
                    self.toast_plan_fallback();
                }
                ModelsResult::Applied(_, Err(e)) => {
                    self.models_save_in_flight = false;
                    self.toast(format!("切换模型失败：{e}"));
                }
                ModelsResult::Library(Ok(lib)) => {
                    self.lib_in_flight = false;
                    self.lib_warned = false;
                    // 状态签名只在「缺 → 有」这类台阶上变（下载进度不带进来），
                    // 变了说明目录里多了/少了权重，清单得重扫一遍
                    let sig = lib.state_sig();
                    if sig != self.lib_state_sig {
                        self.lib_state_sig = sig;
                        self.fetch_models();
                    }
                    // 还在下就继续踩着节拍问进度；下完了就停手
                    if lib.busy() {
                        self.lib_poll_at = Instant::now() + Duration::from_millis(700);
                    }
                    self.model_lib = Some(lib);
                }
                ModelsResult::Library(Err(e)) => {
                    self.lib_in_flight = false;
                    // 后端没起 / 接口没上：退避 3 秒，且只在第一次说一声
                    self.lib_poll_at = Instant::now() + Duration::from_secs(3);
                    if !self.lib_warned {
                        self.lib_warned = true;
                        self.toast(format!("取模型库失败：{e}"));
                    }
                }
                ModelsResult::Downloaded(Ok(())) => {
                    self.toast("已开始下载，进度会显示在后面");
                    self.fetch_model_lib();
                }
                ModelsResult::Downloaded(Err(e)) => {
                    self.toast(format!("开始下载失败：{e}"));
                    self.fetch_model_lib();
                }
                ModelsResult::Deleted(Ok(msg)) => {
                    self.toast(msg);
                    // 磁盘变了：库清单和可用权重都得重扫，否则行还挂在「已就绪」
                    self.fetch_model_lib();
                    self.fetch_models();
                }
                ModelsResult::Deleted(Err(e)) => {
                    self.toast(format!("删除失败：{e}"));
                    self.fetch_model_lib();
                }
                ModelsResult::Hardware(Ok(plan)) => {
                    self.plan_checking = false;
                    let label = plan.label.clone();
                    if let Some(cat) = self.models.as_mut() {
                        cat.plan = Some(plan);
                    }
                    // 硬件可能变了（插卡 / 换驱动 / 腾出显存）：档位提醒允许重新弹
                    self.plan_warned = false;
                    self.toast(format!("已重新检测：{label}"));
                    self.toast_plan_fallback();
                }
                ModelsResult::Hardware(Err(e)) => {
                    self.plan_checking = false;
                    self.toast(format!("重新检测失败：{e}"));
                }
            }
        }
    }

    /// 拉一次模型库（补齐「本该有哪些」）。和 `fetch_models` 分开：那个是扫描
    /// 目录，这个是核对清单，缺的权重只在这边看得见。
    fn fetch_model_lib(&mut self) {
        if self.lib_in_flight {
            return;
        }
        self.lib_in_flight = true;
        self.lib_poll_at = Instant::now() + Duration::from_millis(800);
        let ep = self.backend.clone();
        let tx = self.models_tx.clone();
        std::thread::spawn(move || {
            let result = models::Library::load(&ep);
            let _ = tx.send(ModelsResult::Library(result));
        });
    }

    /// 下一个模型（整组文件一起补）：探测源在后台做，这里只把这一行先改成「探测通路…」。
    fn download_model(&mut self, model: String) {
        if let Some(lib) = self.model_lib.as_mut() {
            if let Some(item) = lib.models.iter_mut().find(|i| i.model == model) {
                item.state = "probing".to_string();
                item.error.clear();
            }
        }
        let ep = self.backend.clone();
        let tx = self.models_tx.clone();
        std::thread::spawn(move || {
            let result = models::Library::download(&ep, &model);
            let _ = tx.send(ModelsResult::Downloaded(result));
        });
        self.lib_poll_at = Instant::now() + Duration::from_millis(700);
    }

    /// 模型设置里点「删除」：第一下只把按钮变成「确认删除」，4 秒内再点一下才真删。
    ///
    /// 权重删了就没了（只能重下），但这张卡片是原生浮窗、没有现成的模态框，
    /// 所以用两段式按钮代替确认对话框：不想删就不点第二下。
    fn request_model_delete(&mut self, model: String) {
        let now = Instant::now();
        let confirmed = matches!(
            &self.pending_model_delete,
            Some((k, at)) if *k == model && now.duration_since(*at) < Duration::from_secs(4)
        );
        if !confirmed {
            self.pending_model_delete = Some((model, now));
            self.toast("再点一次「确认删除」才会删掉这份权重");
            return;
        }
        self.pending_model_delete = None;
        let ep = self.backend.clone();
        let tx = self.models_tx.clone();
        std::thread::spawn(move || {
            let result = models::Library::delete(&ep, &model);
            let _ = tx.send(ModelsResult::Deleted(result));
        });
    }

    /// 模型设置里点音乐权重的名字：没下载就去下，下好了就切成它。
    fn pick_music_lib(&mut self, model: String) {
        let Some(item) = self
            .model_lib
            .as_ref()
            .and_then(|l| l.models.iter().find(|m| m.model == model).cloned())
        else {
            self.toast("找不到这份音乐权重".to_string());
            return;
        };
        if !item.exists {
            if item.can_download() {
                self.download_model(model);
            } else {
                self.toast(item.status());
            }
            return;
        }
        if item.file == self.music.active {
            self.toast(format!("已经在用 {}", item.file));
            return;
        }
        self.change_music_weight(item.file);
    }

    /// 切 ACE Music 的量化包：只管写偏好，服务要重开才会加载新权重。
    fn change_music_weight(&mut self, file: String) {
        match music::set_weight(&self.backend, &file) {
            Ok(msg) => {
                self.toast(msg);
                self.music = music::State::default();
                self.music_poll_at = Instant::now();
            }
            Err(e) => self.toast(format!("切换权重失败：{e}")),
        }
    }

    /// 删单份量化包：两步确认，和整目录删除一致。
    fn request_music_file_delete(&mut self, file: String) {
        let key = format!("music:{file}");
        let now = Instant::now();
        let confirmed = matches!(
            &self.pending_model_delete,
            Some((k, at)) if *k == key && now.duration_since(*at) < Duration::from_secs(4)
        );
        if !confirmed {
            self.pending_model_delete = Some((key, now));
            self.toast(format!("再点一次「确认删除」才会删掉 {file}"));
            return;
        }
        self.pending_model_delete = None;
        let ep = self.backend.clone();
        let tx = self.models_tx.clone();
        std::thread::spawn(move || {
            let result = music::remove_weight_file(&ep, &file);
            let _ = tx.send(ModelsResult::Deleted(result));
        });
    }

    /// ACE Music 的权重删除：同样两步，但它删的是整个权重目录，
    /// 走 `/api/music/weights/delete`（服务在跑时后端会拒绝）。
    fn request_music_weights_delete(&mut self) {
        let now = Instant::now();
        let confirmed = matches!(
            &self.pending_model_delete,
            Some((k, at)) if k == MUSIC_KEY && now.duration_since(*at) < Duration::from_secs(4)
        );
        if !confirmed {
            self.pending_model_delete = Some((MUSIC_KEY.to_string(), now));
            let size = self.music.size_text();
            self.toast(if size.is_empty() {
                "再点一次「确认删除」才会删掉 ACE Music 的权重".to_string()
            } else {
                format!("再点一次「确认删除」才会删掉这 {size} 权重")
            });
            return;
        }
        self.pending_model_delete = None;
        let ep = self.backend.clone();
        let tx = self.models_tx.clone();
        std::thread::spawn(move || {
            let result = music::remove_weights(&ep);
            let _ = tx.send(ModelsResult::Deleted(result));
        });
    }

    /// 模型页开着才轮询：下载中就踩着节拍问进度，没开就一声不吭。
    fn tick_model_lib(&mut self) {
        if !self.model_open {
            return;
        }
        let due = Instant::now() >= self.lib_poll_at;
        let need = self.model_lib.is_none()
            || self
                .model_lib
                .as_ref()
                .map(|l| l.busy())
                .unwrap_or(false);
        if need && due && !self.lib_in_flight {
            self.fetch_model_lib();
        }
    }

    // ---- 抖音直播 ----
    //
    // 右键菜单「观看直播…」→ 地址条 → 本机后端解析 → mpv 直接拉 FLV。
    // 拿 ttwid、过风控都在后端（app/live.py），播放器不直接碰公网。
    // 直播没有时长、不能 seek、也没有字幕表，所以一开播就要把工作台绑定解掉，
    // 否则右侧字幕表会挂着一个和画面无关的任务。

    // ---- 直播列表：持久化 + 开播检测 + 开播自动录制 ----
    //
    // 列表本身在 `self.live_list`（落盘 `live.txt`）；探测和录制都在后台线程，
    // 主线程每帧只做两件事：收结果、按结果更新一屏状态。

    /// 起一轮探测（后台线程）。列表为空就不发请求，只把下次时间推后。
    fn request_live_scan(&mut self) {
        if self.live_scan_in_flight {
            return;
        }
        let urls = self.live_list.urls();
        if urls.is_empty() {
            self.live_scan_due = Instant::now() + LIVE_SCAN_EVERY;
            return;
        }
        self.live_scan_in_flight = true;
        self.live_scan_since = Instant::now();
        let ep = self.backend.clone();
        let tx = self.live_scan_tx.clone();
        std::thread::spawn(move || {
            // 状态和录制任务一起拿：两者都是列表要显示的东西，分两次请求纯属浪费
            let out = live_status::statuses(&ep, &urls)
                .and_then(|s| live_status::records(&ep).map(|r| (s, r)));
            let _ = tx.send(LiveScan::Statuses(out));
        });
    }

    /// 发一次录制开始/停止。
    ///
    /// 同一时刻只飞一个：start 会先解析再连 CDN，并发几个只会互相抢带宽。
    /// 剩下的等下一轮探测（30 秒）自然会轮上。
    fn send_live_record(&mut self, url: String, start: bool, name: String) {
        if self.live_rec_in_flight.is_some() {
            return;
        }
        self.live_rec_in_flight = Some((url.clone(), Instant::now()));
        let ep = self.backend.clone();
        let tx = self.live_scan_tx.clone();
        // 录制目录 / 格式来自设置页「录制」：自动录制和手动录制走同一份
        let dir = self.prefs.get_or("live_dir", "").to_string();
        let fmt = self.prefs.get_or("live_fmt", "flv").to_string();
        std::thread::spawn(move || {
            let out = live_status::record(&ep, &url, start, &name, &dir, &fmt);
            let _ = tx.send(LiveScan::Rec(out, start));
        });
    }

    fn poll_live_scan(&mut self) {
        while let Ok(msg) = self.live_scan_rx.try_recv() {
            match msg {
                LiveScan::Statuses(Ok((items, recs))) => {
                    self.live_scan_in_flight = false;
                    self.live_scan_due = Instant::now() + LIVE_SCAN_EVERY;
                    self.apply_live_status(&items, &recs);
                }
                LiveScan::Statuses(Err(e)) => {
                    // 后端没起 / 断网：标黄，但别 toast——每 30 秒弹一次太吵
                    self.live_scan_in_flight = false;
                    self.live_scan_due = Instant::now() + LIVE_SCAN_EVERY;
                    for entry in self.live_list.entries.iter_mut() {
                        entry.note = e.clone();
                        entry.live = None;
                    }
                }
                LiveScan::Rec(Ok(job), start) => {
                    self.live_rec_in_flight = None;
                    // 立刻打上/摘掉「录制中」标记：下一次状态轮询还要 30 秒，
                    // 不顺手改的话用户点完录制会觉得没反应
                    for entry in self.live_list.entries.iter_mut() {
                        if entry.url == job.url {
                            entry.recording = job.recording;
                        }
                    }
                    self.toast(if start {
                        format!("开始录制：{}", job.path)
                    } else {
                        format!("已停止录制（{} MB）", job.bytes / 1_048_576)
                    });
                }
                LiveScan::Rec(Err(e), start) => {
                    self.live_rec_in_flight = None;
                    self.toast(if start {
                        format!("开始录制失败：{e}")
                    } else {
                        format!("停止录制失败：{e}")
                    });
                }
            }
        }
    }

    /// 把一轮探测结果摊到列表上；名字空着的顺手回填（只在真回填时落盘）
    fn apply_live_status(&mut self, items: &[live_status::Status], recs: &[live_status::RecJob]) {
        self.live_recs = recs.to_vec();
        let mut changed = false;
        for entry in self.live_list.entries.iter_mut() {
            entry.recording = recs.iter().any(|r| r.url == entry.url && r.recording);
            entry.live = None;
            entry.note.clear();
            if let Some(s) = items.iter().find(|s| s.url == entry.url) {
                entry.live = match s.state {
                    live_status::LiveState::Live => Some(true),
                    live_status::LiveState::Offline => Some(false),
                    _ => None,
                };
                entry.note = s.note.clone();
                if entry.name.is_empty() {
                    let label = s.label();
                    if !label.is_empty() {
                        entry.name = label;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.live_list.save();
        }
        // 开播 + 开了自动录制 + 还没在录 → 起录（一次一个，剩下的下一轮）
        // 手动停过的那一场先跳过：不然停了半分钟又自己录起来。
        let skip = self.live_auto_skip.clone();
        // 下场（不播了）就把这份压制松开，下次开播照常自动录
        if let Some(s) = skip.as_deref() {
            let off = self
                .live_list
                .entries
                .iter()
                .any(|e| e.url == s && e.live == Some(false));
            if off {
                self.live_auto_skip = None;
            }
        }
        let skip = self.live_auto_skip.clone();
        let todo = self
            .live_list
            .entries
            .iter()
            .find(|e| {
                e.auto_record
                    && e.live == Some(true)
                    && !e.recording
                    && skip.as_deref() != Some(e.url.as_str())
            })
            .map(|e| (e.url.clone(), e.name.clone()));
        if let Some((url, name)) = todo {
            self.send_live_record(url, true, name);
        }
    }

    /// 每帧：收结果 + 到点探测
    fn live_tick(&mut self) {
        self.poll_live_scan();
        let now = Instant::now();
        // 直播开着的时候顺手量一下拉流速度（每秒一次，串行、不排队）
        self.live_speed_tick(now);
        // 广播还开着的话再量响度（12 Hz，频谱条拿它当幅度）
        self.live_level_tick(now);
        // 兜底：探测线程要是意外死了（panic），别让列表永远停在「检测中」
        if self.live_scan_in_flight
            && now.duration_since(self.live_scan_since) > std::time::Duration::from_secs(90)
        {
            self.live_scan_in_flight = false;
            self.live_scan_due = now;
        }
        // 兜底：录制请求线程要是意外死了，别让列表永远等不到「录制中」
        if let Some((_, since)) = self.live_rec_in_flight.as_ref() {
            if now.duration_since(*since) > std::time::Duration::from_secs(150) {
                self.live_rec_in_flight = None;
            }
        }
        if self.live_scan_in_flight {
            return;
        }
        if now >= self.live_scan_due {
            self.request_live_scan();
            return;
        }
        // 纯等待时 egui 会睡过去：按到期时间叫醒它，否则「开播了」要等到下次鼠标动
        if !self.live_list.entries.is_empty() {
            if let Some(g) = self.gui.as_ref() {
                g.ctx
                    .request_repaint_after(self.live_scan_due.saturating_duration_since(now));
            }
        }
    }

    /// 每秒问一次「这场直播现在拉流多快」，给底栏左下角那行小字用。
    ///
    /// 数字来自后端 `/api/live/speed/<room>`：它统计本机中转从 CDN 真正搬回来
    /// 的字节（4 秒滑动窗口）。播放器这边不自己算——mpv 的缓存字节字段在
    /// 这个绑定里拿不到，而中转的吞吐就是这条流的实际下载速率。
    /// 广播响度表：每 80 ms 问一次后端「现在多大声」，频谱条按它长。
    ///
    /// 只在广播在播的时候问——后端那边第一次被问才拉 ffmpeg，
    /// 没人问 20 秒自己收，所以停播不用专门去杀。
    fn live_level_tick(&mut self, now: Instant) {
        if !(self.live_radio && self.live.is_some()) {
            self.live_level = 0.0;
            self.live_level_in_flight = false;
            return;
        }
        // 暂停了就定住：后端还在按原速喂数据，不该让画面继续动
        if self.player.as_ref().map(|p| p.is_paused()).unwrap_or(false) {
            if let Some(g) = self.gui.as_ref() {
                g.ctx
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            return;
        }
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let room = live.play.rsplit('/').next().unwrap_or("").to_string();
        if room.is_empty() {
            return;
        }
        // 上一个请求卡住了就当它丢了，别把这一栏彻底停掉
        if self.live_level_in_flight && now >= self.live_level_due {
            self.live_level_in_flight = false;
        }
        if now < self.live_level_due {
            if let Some(g) = self.gui.as_ref() {
                g.ctx
                    .request_repaint_after(self.live_level_due.saturating_duration_since(now));
            }
            return;
        }
        if self.live_level_in_flight {
            return;
        }
        self.live_level_due = now + std::time::Duration::from_millis(80);
        self.live_level_in_flight = true;
        let ep = self.backend.clone();
        let tx = self.live_tx.clone();
        std::thread::spawn(move || {
            let path = format!("/api/live/level/{room}");
            let Ok(resp) = http::get(&ep, &path, None, std::time::Duration::from_millis(600))
            else {
                let _ = tx.send(LiveResult::Level(-1.0, Vec::new()));
                return;
            };
            let Some(v) = json::Value::parse(&resp.text()) else {
                let _ = tx.send(LiveResult::Level(-1.0, Vec::new()));
                return;
            };
            let level = v.get("level").and_then(json::Value::as_f64).unwrap_or(0.0) as f32;
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(true);
            let wave = v
                .get("wave")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_f64())
                        .map(|s| s as f32)
                        .collect::<Vec<f32>>()
                })
                .unwrap_or_default();
            let _ = tx.send(LiveResult::Level(if ok { level } else { -1.0 }, wave));
        });
    }

    /// 频谱柱的跨帧平滑：后端每 0.125 秒才给一段 64 列包络，直接换到画面上
    /// 是一跳一跳的（8 Hz 的台阶）。这里把 64 列余弦插值成 46 根柱子，
    /// 再按 dt 做「起音快、落音慢」的指数逼近，并维护每根柱子的峰值帽
    /// （跟不上就慢慢往下掉，像真电平表的 peak hold）。
    ///
    /// 数据仍然完全来自后端解出来的真实波形——这里只补帧间的过渡，不造数据：
    /// 声音停了，柱子最终还是会落到 0。
    fn radio_meter_step(&mut self) {
        const BARS: usize = 46;
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.radio_meter_at)
            .as_secs_f32()
            .clamp(0.0, 0.2);
        self.radio_meter_at = now;
        if self.radio_bars.len() != BARS {
            self.radio_bars = vec![0.0; BARS];
            self.radio_peaks = vec![0.0; BARS];
        }
        // 没在听广播：直接归零，下次进来不会带着上一次的残留
        if !(self.live_radio && self.live.is_some()) {
            for v in self.radio_bars.iter_mut() {
                *v = 0.0;
            }
            for v in self.radio_peaks.iter_mut() {
                *v = 0.0;
            }
            return;
        }
        // 暂停时定住画面（和后端数据那层保持一致）
        if self.player.as_ref().map(|p| p.is_paused()).unwrap_or(false) {
            return;
        }
        let src = self.live_wave.len();
        // 起音 ~45ms、落音 ~220ms：按 dt 做指数逼近，帧率变了手感也不变
        let ka = 1.0 - (-dt / 0.045).exp();
        let kr = 1.0 - (-dt / 0.22).exp();
        for i in 0..BARS {
            let target = if src >= 2 {
                let pos = i as f32 / (BARS - 1) as f32 * (src - 1) as f32;
                let i0 = pos.floor() as usize;
                let i1 = (i0 + 1).min(src - 1);
                let w = pos - i0 as f32;
                let ww = (1.0 - (w * std::f32::consts::PI).cos()) * 0.5;
                self.live_wave[i0] * (1.0 - ww) + self.live_wave[i1] * ww
            } else {
                0.0
            };
            let cur = self.radio_bars[i];
            let k = if target > cur { ka } else { kr };
            let next = (cur + (target - cur) * k).clamp(0.0, 1.0);
            self.radio_bars[i] = next;
            // 峰值帽：跟不上就落，每秒掉 0.85（约 1.2 秒从顶到底），
            // 比柱子落得慢一截、但不会长时间飘在低柱子头顶太远
            let peak = self.radio_peaks[i];
            let np = if next >= peak {
                next
            } else {
                (peak - dt * 0.85).max(next)
            };
            self.radio_peaks[i] = np.clamp(0.0, 1.0);
        }
    }

    fn live_speed_tick(&mut self, now: Instant) {
        let Some(live) = self.live.as_ref() else {
            self.live_bps = 0.0;
            return;
        };
        // 会话 token 就是中转地址 /api/live/stream/<room> 的尾巴
        let room = live.play.rsplit('/').next().unwrap_or("").to_string();
        if room.is_empty() {
            return;
        }
        if now < self.live_speed_due {
            if let Some(g) = self.gui.as_ref() {
                g.ctx.request_repaint_after(self.live_speed_due.saturating_duration_since(now));
            }
            return;
        }
        self.live_speed_due = now + std::time::Duration::from_secs(1);
        let ep = self.backend.clone();
        let tx = self.live_tx.clone();
        std::thread::spawn(move || {
            let path = format!("/api/live/speed/{room}");
            let Ok(resp) = http::get(&ep, &path, None, std::time::Duration::from_secs(5)) else {
                return;
            };
            if !resp.is_ok() {
                return;
            }
            let Some(v) = json::Value::parse(&resp.text()) else {
                return;
            };
            if let Some(bps) = v.get("bps").and_then(json::Value::as_f64) {
                let _ = tx.send(LiveResult::Speed(bps));
            }
        });
        // 没别的输入事件时 egui 会睡过去，按 1.1 秒叫醒它继续量
        if let Some(g) = self.gui.as_ref() {
            g.ctx.request_repaint_after(std::time::Duration::from_millis(1100));
        }
    }

    /// 直播列表右键菜单：跟时间轴菜单共用同一个原生浮窗。
    ///
    /// 同一时刻只该有一张菜单，所以开新的先把旧的目标清掉；菜单往上弹，
    /// 从侧栏伸出来也不会被画面的 mpv 子窗口吞掉。
    #[cfg(windows)]
    fn open_live_menu(&mut self, index: usize, at: egui::Pos2) {
        let Some((_recording, _auto)) = self
            .live_list
            .entries
            .get(index)
            .map(|e| (e.recording, e.auto_record))
        else {
            return;
        };
        let ppp = self
            .gui
            .as_ref()
            .map(|g| g.ctx.pixels_per_point())
            .unwrap_or(1.0);
        let owner = self.hwnd() as *mut std::ffi::c_void;
        let at_screen = crate::caption_edit::client_to_screen(
            owner,
            ((at.x * ppp).round() as i32, (at.y * ppp).round() as i32),
        );
        self.close_settings();
        if let Some(m) = self.speed_menu.as_ref() {
            m.close();
        }
        self.timeline_menu_target = None;
        self.playlist_menu_target = None;
        self.live_menu_target = Some(index);
        if let Some(menu) = self.timeline_menu.as_ref() {
            // 菜单只管「这一场」的入口：录制设置（自动录制开关、格式、目录、
            // 开始/停止）、录制信息（在不在录、文件在哪、多大）、
            // 打开录制目录、复制地址，以及删除。顺序固定，`tick_timeline_menu`
            // 按下标分发。
            menu.open(
                at_screen,
                vec![
                    ("打开录制目录".to_string(), true),
                    ("录制设置".to_string(), true),
                    ("录制信息".to_string(), true),
                    ("复制直播地址".to_string(), true),
                    ("删除这个直播".to_string(), true),
                ],
            );
        }
    }

    /// 播放列表右键菜单：「新建转录… / 从列表移除」。
    ///
    /// 新建转录的唯一入口就在这里，所以菜单项顺序固定，`tick_timeline_menu`
    /// 按下标分发。和时间轴、任务、直播共用同一张原生浮窗（它压在 mpv 画面之上）。
    #[cfg(windows)]
    fn open_playlist_menu(&mut self, index: usize, at: egui::Pos2) {
        if index >= self.playlist.len() {
            return;
        }
        let ppp = self
            .gui
            .as_ref()
            .map(|g| g.ctx.pixels_per_point())
            .unwrap_or(1.0);
        let owner = self.hwnd() as *mut std::ffi::c_void;
        let at_screen = crate::caption_edit::client_to_screen(
            owner,
            ((at.x * ppp).round() as i32, (at.y * ppp).round() as i32),
        );
        self.close_settings();
        if let Some(m) = self.speed_menu.as_ref() {
            m.close();
        }
        self.timeline_menu_target = None;
        self.live_menu_target = None;
        self.playlist_menu_target = Some(index);
        // 卡片有没有任务决定菜单项：所以这里把「项 + 动作」一起算好，
        // 点第几项就取第几个，不用在 tick 里按索引猜。
        let media = self.playlist.items().get(index).map(|it| it.media.clone());
        let task = media
            .as_deref()
            .and_then(|m| self.playlist_task_for(m));
        let current = self
            .workbench
            .as_ref()
            .map(|w| w.job_id().to_string());
        let mut items: Vec<(String, bool)> = Vec::new();
        let mut acts: Vec<UiAction> = Vec::new();
        if let Some(m) = media.clone() {
            items.push(("转录".to_string(), true));
            acts.push(UiAction::NewJobFor(m.display().to_string()));
        }
        if let Some(t) = task.as_ref() {
            // 已经绑着这条任务就不用再「打开」了
            if current.as_deref() != Some(t.job_id.as_str()) {
                items.push(("打开任务".to_string(), true));
                acts.push(UiAction::OpenJob(t.job_id.clone()));
            }
            if t.active {
                items.push(("取消任务".to_string(), true));
                acts.push(UiAction::JobAction {
                    job_id: t.job_id.clone(),
                    action: "cancel".to_string(),
                });
            } else if t.resumable {
                items.push(("继续转录".to_string(), true));
                acts.push(UiAction::JobAction {
                    job_id: t.job_id.clone(),
                    action: "resume".to_string(),
                });
            }
        }
        // 「移除」连任务一起清（见 RemovePlaylist 的处理）：不再单列「删除任务」
        // 排序改成列表里直接拖动卡片，菜单不再放上移/下移。
        items.push(("从列表移除".to_string(), true));
        acts.push(UiAction::RemovePlaylist(index));
        if self.workbench.is_some() {
            items.push(("关闭当前任务".to_string(), true));
            acts.push(UiAction::CloseJob);
        }
        self.playlist_menu_actions = acts;
        if let Some(menu) = self.timeline_menu.as_ref() {
            menu.open(at_screen, items);
        }
    }

    /// 打开「添加直播」弹窗（`live_add.rs`），把光标放在输入框里
    fn open_live_bar(&mut self) {
        self.live_open = true;
        self.live_msg.clear();
        self.live_busy = false;
        self.close_live_rec();
        // 电视 / 广播的频道表顺手先拉一次，切到那两个页签就不用等
        if self.live_channels.is_empty() {
            self.fetch_live_channels();
        }
    }

    /// 提交解析：请求走后台线程，解析期间画面照常播
    fn submit_live(&mut self, text: String) {
        if self.live_busy {
            return;
        }
        let text = text.trim().to_string();
        if text.is_empty() {
            self.live_msg = "先粘贴直播间地址或房间号".to_string();
            return;
        }
        self.live_input = text.clone();
        self.live_busy = true;
        self.live_msg = "正在解析直播地址…".to_string();
        let ep = self.backend.clone();
        let tx = self.live_tx.clone();
        std::thread::spawn(move || {
            let out = live::Resolved::request(&ep, &text);
            let _ = tx.send(LiveResult::Resolved(out));
        });
    }

    fn poll_live_results(&mut self) {
        while let Ok(ev) = self.live_rx.try_recv() {
            match ev {
                LiveResult::Presets(items) => {
                    if items.is_empty() {
                        self.toast("频道列表没取到，检查后端是否在跑");
                    }
                    self.live_channels = items;
                }
                LiveResult::Speed(bps) => {
                    // 只有还在直播时才采纳：刚停播那一秒飞回来的旧数字不该再显示
                    if self.live.is_some() {
                        self.live_bps = bps.max(0.0);
                    }
                }
                LiveResult::Level(level, wave) => {
                    self.live_level_in_flight = false;
                    // -1 = 这一问失败了：保持原样，别让频谱条突然塌下去
                    if level < 0.0 || !self.live_radio || self.live.is_none() {
                        continue;
                    }
                    // 暂停时定住画面：暂停那一秒飞回来的旧数据也不要它
                    if self.player.as_ref().map(|p| p.is_paused()).unwrap_or(false) {
                        continue;
                    }
                    // 起音快、落音慢：和真电平表一个手感
                    let cur = self.live_level;
                    self.live_level = if level > cur {
                        cur + (level - cur) * 0.55
                    } else {
                        cur + (level - cur) * 0.22
                    };
                    // 波形是后端的真实包络，直接换掉——画面里不做任何自己的动画
                    if !wave.is_empty() {
                        self.live_wave = wave;
                    }
                }
                LiveResult::Resolved(out) => {                    self.live_busy = false;
                    match out {
                        Ok(mut r) => {
                            // 电视/广播：后端只知道地址，标题用界面带过来的频道名
                            if r.title.trim().is_empty() {
                                if let Some(t) = self.live_want_title.take() {
                                    r.title = t;
                                }
                            } else {
                                self.live_want_title = None;
                            }
                            self.start_live(r)
                        }
                        Err(e) => {
                            self.live_want_title = None;
                            // 弹窗留着，让人改一位再试，别逼着重打整条
                            self.live_msg = e;
                        }
                    }
                }
            }
        }
    }

    /// 电视 / 广播的频道清单：后端给两段 M3U（各两行一组：#EXTINF, 地址），
    /// 拉回来攒成页签里用的 `(kind, 分组, 名称, 地址)`。
    fn fetch_live_channels(&mut self) {
        let ep = self.backend.clone();
        let tx = self.live_tx.clone();
        std::thread::spawn(move || {
            let mut out: Vec<(u8, String, String, String)> = Vec::new();
            for (kind, name) in [(1u8, "tv"), (2u8, "radio")] {
                let path = format!("/api/live/presets?kind={name}");
                let Ok(resp) = http::get(&ep, &path, None, std::time::Duration::from_secs(10))
                else {
                    continue;
                };
                if !resp.is_ok() {
                    continue;
                }
                // #EXTINF 一行里同时带 group="…" 和末尾的名字，地址在下一行
                let mut meta: Option<(String, String)> = None;
                for raw in resp.text().lines() {
                    let line = raw.trim();
                    if line.is_empty() {
                        continue;
                    }
                    if let Some(rest) = line.strip_prefix("#EXTINF:") {
                        let title = rest
                            .split_once(',')
                            .map(|(_, n)| n.trim().to_string())
                            .unwrap_or_default();
                        let group = rest
                            .split_once("group=\"")
                            .and_then(|(_, t)| t.split_once('"').map(|(g, _)| g.to_string()))
                            .unwrap_or_default();
                        meta = Some((group, title));
                    } else if line.starts_with('#') {
                        continue;
                    } else if let Some((group, title)) = meta.take() {
                        if !title.is_empty() {
                            out.push((kind, group, title, line.to_string()));
                        }
                    }
                }
            }
            let _ = tx.send(LiveResult::Presets(out));
        });
    }

    /// 每帧把「开没开 / 解析中 / 失败原因」推给弹窗。
    ///
    /// 弹窗自己不做业务判断，只照着这份数据画；开/关由 `live_open` 决定，
    /// 所以取消、成功、Esc、点外面最终都落到「把 live_open 置 false」。
    #[cfg(windows)]
    fn sync_live_add(&mut self) {
        let Some(menu) = self.live_add.as_ref() else {
            return;
        };
        let center = self
            .window
            .as_ref()
            .map(|w| {
                let pos = w.inner_position().unwrap_or_default();
                let size = w.inner_size();
                (
                    pos.x + (size.width / 2) as i32,
                    pos.y + (size.height / 2) as i32,
                )
            })
            .unwrap_or((800, 500));
        menu.sync(self.live_open, self.live_busy, &self.live_msg, center);
    }

    #[cfg(not(windows))]
    fn sync_live_add(&mut self) {}

    /// 收弹窗上的操作：开始观看 / 加入列表 / 取消
    #[cfg(windows)]
    fn poll_live_add(&mut self) {
        let (cmd, away) = {
            let Some(menu) = self.live_add.as_ref() else {
                return;
            };
            let cmd = menu.poll();
            let away = cmd.is_none() && menu.is_open() && menu.away_click();
            (cmd, away)
        };
        if let Some(cmd) = cmd {
            match cmd {
                live_add::Cmd::Play(url) => {
                    self.live_input = url.clone();
                    self.submit_live(url);
                }
                live_add::Cmd::Add(url) => {
                    if self.live_list.add(&url, "").is_some() {
                        self.toast("已加入直播列表");
                        self.live_scan_due = Instant::now();
                        self.close_live_add();
                    }
                }
                live_add::Cmd::Cancel => self.close_live_add(),
            }
            return;
        }
        if away {
            self.close_live_add();
        }
    }

    /// 关掉「添加直播」弹窗：状态和窗口一起收。
    ///
    /// 不能只把 `live_open` 置 false 等下一帧 `sync` 去藏——主循环是事件驱动的，
    /// 关掉后往往就没有下一帧了，窗口会留在屏幕上、而 `i.open` 还是 true，
    /// 于是下次再点「＋」时 sync 认为「本来就开着」，弹窗再也弹不出来。
    fn close_live_add(&mut self) {
        self.live_open = false;
        self.live_msg.clear();
        #[cfg(windows)]
        if let Some(menu) = self.live_add.as_ref() {
            menu.close();
        }
    }

    #[cfg(not(windows))]
    fn poll_live_add(&mut self) {}

    /// 打开第 `index` 条的「录制」面板（直播列表右键第一项）。
    ///
    /// 面板是独立原生窗口：格式 chip、目录选择、自动录制开关都在里面，
    /// 主窗口这边只记住「正在编辑第几条」，每帧把状态推过去。
    #[cfg(windows)]
    fn open_live_rec_panel(&mut self, index: usize) {
        if self.live_list.entries.get(index).is_none() {
            return;
        }
        if self.live_rec_win.is_none() {
            let parent = self.hwnd() as *mut std::ffi::c_void;
            self.live_rec_win = live_rec_win::LiveRecWin::new(parent);
            if self.live_rec_win.is_none() {
                self.toast("无法打开录制面板");
                return;
            }
        }
        // 一次只留一张浮层
        self.close_settings();
        if let Some(m) = self.speed_menu.as_ref() {
            m.close();
        }
        if let Some(m) = self.timeline_menu.as_ref() {
            m.close();
        }
        self.live_rec_target = Some(index);
        self.live_rec_fired = None;
        self.live_rec_open = true;
        // 主循环是事件驱动的：不在这里立刻推一帧，面板就要等下一次重绘才出现
        self.sync_live_rec();
    }

    #[cfg(not(windows))]
    fn open_live_rec_panel(&mut self, _index: usize) {}

    /// 录制落到哪个目录：跟设置里的「录制路径」走，留空用默认目录
    /// （和后端、录制面板显示的是同一份）。
    fn live_record_dir(&self) -> PathBuf {
        let set = self.prefs.get_or("live_dir", "").trim().to_string();
        if set.is_empty() {
            crate::appenv::default_record_dir()
        } else {
            PathBuf::from(set)
        }
    }

    /// 直播右键「打开录制目录」。
    #[cfg(windows)]
    fn open_live_record_dir(&mut self) {
        let dir = self.live_record_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.toast(format!("打不开录制目录：{e}"));
            return;
        }
        if let Err(e) = std::process::Command::new("explorer.exe").arg(&dir).spawn() {
            self.toast(format!("打不开录制目录：{e}"));
        }
    }

    #[cfg(not(windows))]
    fn open_live_record_dir(&mut self) {}

    /// 直播右键「录制信息」：这一场在不在录、文件落在哪、多大、录了多久。
    ///
    /// 数据来自后台在轮询的 `/api/live/records`（`live_recs`），不额外发请求；
    /// 用原生提示框，和录制面板、菜单不抢焦点。
    #[cfg(windows)]
    fn show_live_record_info(&mut self, index: usize) {
        let Some(e) = self.live_list.entries.get(index) else {
            return;
        };
        let job = self.live_recs.iter().find(|j| j.url == e.url);
        let fmt = self.prefs.get_or("live_fmt", "flv").to_uppercase();
        let mut lines: Vec<String> = Vec::new();
        lines.push(format!(
            "主播：{}",
            if e.name.trim().is_empty() {
                "（未命名）"
            } else {
                e.name.trim()
            }
        ));
        lines.push(format!("地址：{}", e.url));
        lines.push(format!("格式：{fmt}"));
        lines.push(format!("目录：{}", self.live_record_dir().display()));
        match job {
            None => lines.push("状态：这一场还没有录制记录".to_string()),
            Some(j) => {
                let state = if j.recording {
                    "录制中"
                } else if j.finalizing {
                    "正在转封装"
                } else {
                    "已停止"
                };
                lines.push(format!("状态：{state}"));
                lines.push(format!(
                    "文件：{}",
                    if j.path.trim().is_empty() {
                        "（还没生成）".to_string()
                    } else {
                        j.path.clone()
                    }
                ));
                if j.bytes > 0 {
                    lines.push(format!("大小：{}", human_size(j.bytes)));
                }
                if j.recording && j.started > 0.0 {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0);
                    let secs = (now - j.started).max(0.0) as u64;
                    lines.push(format!(
                        "已录：{:02}:{:02}:{:02}",
                        secs / 3600,
                        (secs % 3600) / 60,
                        secs % 60
                    ));
                }
                if !j.error.trim().is_empty() {
                    lines.push(format!("提示：{}", j.error.trim()));
                }
            }
        }
        crate::dialog::message(self.hwnd() as isize, "录制信息", &lines.join("\n"));
    }

    #[cfg(not(windows))]
    fn show_live_record_info(&mut self, _index: usize) {}

    /// 直播右键「复制直播地址」：放进系统剪贴板，方便贴给别人或存到别处。
    ///
    /// 走 egui 的 `copy_text`：`egui-winit` 每帧末尾把输出命令交给系统剪贴板，
    /// 比自己再写一套 Win32 `OpenClipboard` 少一堆句柄和内存归属问题。
    fn copy_live_url(&mut self, index: usize) {
        let Some(e) = self.live_list.entries.get(index) else {
            return;
        };
        let url = e.url.clone();
        if let Some(g) = self.gui.as_ref() {
            g.ctx.copy_text(url);
            self.toast("已复制直播地址");
        }
    }

    /// 每帧把这一场的状态推给面板（开 / 关 / 名字 / 是否在录 / 格式 / 目录）
    #[cfg(windows)]
    fn sync_live_rec(&mut self) {
        let Some(win) = self.live_rec_win.as_ref() else {
            return;
        };
        let view = match (self.live_rec_open, self.live_rec_target) {
            (true, Some(i)) => {
                let fmt = match self.prefs.get_or("live_fmt", "flv") {
                    "mp4" => 1,
                    "mkv" => 2,
                    "ts" => 3,
                    _ => 0,
                };
                match self.live_list.entries.get(i) {
                    Some(e) => live_rec_win::View {
                        open: true,
                        name: e.name.clone(),
                        auto: e.auto_record,
                        recording: e.recording,
                        busy: self
                            .live_rec_fired
                            .map(|t| t.elapsed().as_millis() < 1600)
                            .unwrap_or(false),
                        fmt,
                        dir: self.prefs.get_or("live_dir", "").to_string(),
                    },
                    // 面板开着但这一条被删了：跟着收掉
                    None => live_rec_win::View::default(),
                }
            }
            _ => live_rec_win::View::default(),
        };
        let center = self
            .window
            .as_ref()
            .map(|w| {
                let pos = w.inner_position().unwrap_or_default();
                let size = w.inner_size();
                (
                    pos.x + (size.width / 2) as i32,
                    pos.y + (size.height / 2) as i32,
                )
            })
            .unwrap_or((800, 500));
        win.sync(view, center);
    }

    #[cfg(not(windows))]
    fn sync_live_rec(&mut self) {}

    /// 收面板上的操作：开始 / 停止 / 自动录制开关 / 格式 / 选目录 / 关闭
    #[cfg(windows)]
    fn poll_live_rec(&mut self) {
        let (cmd, away) = {
            let Some(win) = self.live_rec_win.as_ref() else {
                return;
            };
            let cmd = win.poll();
            let away = cmd.is_none() && win.is_open() && win.away_click();
            (cmd, away)
        };
        let Some(cmd) = cmd else {
            if away {
                self.close_live_rec();
            }
            return;
        };
        match cmd {
            live_rec_win::Cmd::Close => self.close_live_rec(),
            live_rec_win::Cmd::ToggleAuto => {
                if let Some(i) = self.live_rec_target {
                    if let Some(e) = self.live_list.entries.get(i) {
                        let on = !e.auto_record;
                        self.live_list.set_auto(i, on);
                        // 刚打开开关就别再压着这一场
                        if on {
                            self.live_auto_skip = None;
                        }
                        self.toast(if on {
                            "开播时会自动录制"
                        } else {
                            "已关闭自动录制"
                        });
                        // 下一轮立刻探：刚打开就该马上判断要不要起录
                        self.live_scan_due = Instant::now();
                    }
                }
            }
            live_rec_win::Cmd::SetFormat(k) => {
                let fmt = match k {
                    1 => "mp4",
                    2 => "mkv",
                    3 => "ts",
                    _ => "flv",
                };
                self.prefs.set("live_fmt", fmt);
                self.prefs.save();
            }
            live_rec_win::Cmd::PickDir => {
                let owner = self.hwnd() as isize;
                // 原生目录框是模态阻塞调用，关掉才回来；画面照常播
                if let Some(dir) = crate::dialog::pick_folder(owner, "选择录制保存位置") {
                    self.prefs.set("live_dir", &dir.to_string_lossy());
                    self.prefs.save();
                    self.toast("录制目录已更新");
                }
            }
            live_rec_win::Cmd::Start | live_rec_win::Cmd::Stop => {
                let start = cmd == live_rec_win::Cmd::Start;
                if let Some(i) = self.live_rec_target {
                    if let Some(e) = self.live_list.entries.get(i) {
                        if start && e.live == Some(false) {
                            self.toast("这场现在没开播，开播后再录");
                        } else {
                            self.live_rec_fired = Some(Instant::now());
                            let (url, name) = (e.url.clone(), e.name.clone());
                            if start {
                                // 人明确要录，就不再压着这一场
                                self.live_auto_skip = None;
                            } else {
                                // 手动停 = 这一场别再自动起（下场开播或手动开录再恢复）
                                self.live_auto_skip = Some(url.clone());
                            }
                            self.send_live_record(url, start, name);
                            if !start {
                                self.toast("正在停止录制…");
                            }
                        }
                    }
                }
            }
        }
        // 点完立刻重绘：开关、按钮、chip 都要当场变
        self.sync_live_rec();
    }

    #[cfg(not(windows))]
    fn poll_live_rec(&mut self) {}

    /// 关掉录制面板：状态和窗口一起收（原因同 `close_live_add`）
    fn close_live_rec(&mut self) {
        self.live_rec_open = false;
        self.live_rec_target = None;
        self.live_rec_fired = None;
        #[cfg(windows)]
        if let Some(win) = self.live_rec_win.as_ref() {
            win.close();
        }
    }

    /// 真正开播；旧表有未保存修改时先异步保存。
    fn start_live(&mut self, r: live::Resolved) {
        match self.prepare_switch(PendingSwitch::Live(r.clone())) {
            Ok(true) => self.start_live_now(r),
            Ok(false) => {}
            Err(e) => {
                self.live_msg = format!("字幕还没保存，已取消进入直播：{e}");
                self.toast(self.live_msg.clone());
            }
        }
    }

    fn start_live_now(&mut self, r: live::Resolved) {
        // 进直播这一摊：音乐视图/音乐状态都收掉，别让音乐界面盖着直播
        self.music_view = false;
        self.music_ended = false;
        self.music_prev_video = None;
        if self.table.is_some() {
            self.clear_workbench_binding();
        }
        let Some(p) = self.player.as_mut() else {
            self.live_msg = "播放器还没准备好".to_string();
            return;
        };
        // 放后端中转地址而不是 CDN 直链（直链给 mpv 会被抖音 CDN 403）
        if let Err(e) = p.open_url(r.target()) {
            self.live_msg = format!("打开直播流失败：{e:#}");
            return;
        }
        // 直播是流：没有时长、不能 seek、没有断点可续、也没有字幕
        self.media = PathBuf::new();
        self.subtitle = None;
        self.pending_subtitle = None;
        self.subtitles = Subtitles::default();
        self.media_loaded = false;
        self.has_video = true;
        self.audio_misses = 0;
        self.position_key.clear();
        self.pending_seek = None;
        self.timeline_row = None;
        self.close_live_add();
        self.live_msg.clear();
        self.toast(format!("正在看直播：{}", r.label()));
        self.title = format!("SubPlayer — 直播 · {}", r.label());
        if let Some(w) = self.window.as_ref() {
            let _ = w.set_title(&self.title);
        }
        // 进列表：地址优先用用户输入，没输入就用房间号拼网页地址。
        // 电视 / 广播是「打开就能看」的频道，不往短视频直播列表里塞。
        let addr = if self.live_input.trim().is_empty() {
            if r.room_id.is_empty() {
                String::new()
            } else {
                format!("https://live.douyin.com/{}", r.room_id)
            }
        } else {
            self.live_input.trim().to_string()
        };
        let name = r.label();
        self.live = Some(r);
        // 列表里高亮「正在看的这一场」用；和 live_list.add 用的是同一个地址
        self.live_url = if addr.is_empty() {
            None
        } else {
            Some(addr.clone())
        };
        let keep = self.live_keep;
        self.live_keep = false;
        if !addr.is_empty() && !keep {
            self.live_list.add(&addr, &name);
            // 看过的这一场立刻探一次，列表上的状态点不用等满 30 秒
            self.live_scan_due = Instant::now();
        }
        // 直播从「现在」开始，别继承上一份媒体的暂停态
        if let Some(p) = self.player.as_mut() {
            let _ = p.set_pause(false);
        }
        // 新开一场：速度从零开始，第一秒就去问
        self.live_bps = 0.0;
        self.live_speed_due = Instant::now();
    }

    /// 切到直播页签时把正在放的本地片子收掉。
    ///
    /// 「播放」和「直播」是两条独立的线：进了直播页，画面区不该还挂着上一部片子
    /// 的最后一帧（那帧会一直停在那儿，像直播页在放视频）。断点已按 position_key
    /// 存过，下次从播放列表点回来还能接着看。
    fn stop_video_for_live_tab(&mut self) {
        if self.live.is_some() || self.media.as_os_str().is_empty() {
            return;
        }
        self.clear_loaded_media();
    }

    /// 把播放器里当前加载的媒体停掉并清干净（不碰播放列表 / 曲库）。
    /// 离开「视频 / 直播 / 音乐」某一条线时用：别让下一条线的底栏按钮去控制上一条线的媒体。
    fn clear_loaded_media(&mut self) {
        if let Some(p) = self.player.as_mut() {
            let _ = p.stop();
        }
        self.media = PathBuf::new();
        self.subtitle = None;
        self.pending_subtitle = None;
        self.subtitles = Subtitles::default();
        self.media_loaded = false;
        self.has_video = false;
        self.audio_misses = 0;
        self.pending_seek = None;
        self.timeline_row = None;
        self.close_settings();
        self.title = "SubPlayer".to_string();
        if let Some(w) = self.window.as_ref() {
            let _ = w.set_title(&self.title);
        }
    }

    /// 停止直播，回到「没有媒体」
    fn stop_live(&mut self) {
        if self.live.take().is_none() {
            return;
        }
        self.live_url = None;
        self.live_bps = 0.0;
        if let Some(p) = self.player.as_mut() {
            let _ = p.stop();
        }
        self.media = PathBuf::new();
        self.subtitle = None;
        self.pending_subtitle = None;
        self.subtitles = Subtitles::default();
        self.replace_table(None);
        self.edit_mode = SubtitleEditMode::Off;
        self.timeline_row = None;
        self.timeline_view_start = 0.0;
        self.timeline_view_span = 0.0;
        self.caption_editing = false;
        self.caption_snapshot = None;
        self.media_loaded = false;
        self.position_key.clear();
        self.pending_seek = None;
        self.title = "SubPlayer".to_string();
        if let Some(w) = self.window.as_ref() {
            let _ = w.set_title(&self.title);
        }
        self.toast("直播已停止");
    }

    /// 画面单击：播放中暂停，暂停中继续播放。
    ///
    /// 走的是和右键菜单同一套轮询——画面区被 mpv 的子窗口盖着，鼠标消息进不了
    /// winit。只在有媒体、且没在改字时响应；双击的第二下会被 260ms 窗口吞掉，
    /// 免得「双击进编辑」被拆成暂停 + 播放。
    #[cfg(windows)]
    /// 客户区坐标是否落在悬浮设置浮窗上（浮窗是屏幕坐标，先减客户区原点）。
    #[cfg(windows)]
    fn point_in_settings_float(&self, x: i32, y: i32) -> bool {
        let Some(float) = self.settings_float.as_ref() else {
            return false;
        };
        let Some((fl, ft, fw, fh)) = float.screen_rect() else {
            return false;
        };
        let Some(window) = self.window.as_ref() else {
            return false;
        };
        let Ok(origin) = window.inner_position() else {
            return false;
        };
        let (x0, y0) = (fl - origin.x, ft - origin.y);
        x >= x0 && x < x0 + fw && y >= y0 && y < y0 + fh
    }

    #[cfg(not(windows))]
    fn point_in_settings_float(&self, _x: i32, _y: i32) -> bool {
        false
    }

    /// 客户区坐标是否落在模型设置窗口上（同理：点它不该被当成点画面）
    #[cfg(windows)]
    fn point_in_model_win(&self, x: i32, y: i32) -> bool {
        let Some(win) = self.model_win.as_ref() else {
            return false;
        };
        let Some((fl, ft, fw, fh)) = win.screen_rect() else {
            return false;
        };
        let Some(window) = self.window.as_ref() else {
            return false;
        };
        let Ok(origin) = window.inner_position() else {
            return false;
        };
        let (x0, y0) = (fl - origin.x, ft - origin.y);
        x >= x0 && x < x0 + fw && y >= y0 && y < y0 + fh
    }

    #[cfg(not(windows))]
    fn point_in_model_win(&self, _x: i32, _y: i32) -> bool {
        false
    }

    /// 收起悬浮设置菜单（点开别处面板时顺手收掉，别挡画面）。
    fn close_settings(&mut self) {
        if self.settings_open {
            self.settings_open = false;
            self.settings_page = SettingsPage::Menu;
        }
        // 收起同时丢掉右键给的锚点，下次点顶栏按钮回到默认位置
        self.settings_anchor = None;
    }

    /// 鼠标在主窗口里按下时：设置菜单 / 模型窗口这类浮层挂着的话，点哪儿都收掉——
    /// 顶栏、任务中心侧栏、底部控制栏都算，不再只认画面。
    /// 画面中央那一下留给 `poll_video_click`，那边要区分「只收菜单、别顺手暂停」。
    #[cfg(windows)]
    fn dismiss_floats_on_press(&mut self) {
        if !self.settings_open && !self.model_open {
            return;
        }
        let ppp = self
            .window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0);
        let vr = self
            .gui
            .as_ref()
            .map(|g| g.video_rect_pts)
            .unwrap_or(egui::Rect::NOTHING);
        let in_video = crate::caption_edit::cursor_screen()
            .and_then(|s| {
                crate::caption_edit::screen_to_client(self.hwnd() as *mut std::ffi::c_void, s)
            })
            .map(|(x, y)| {
                (x as f32) >= vr.min.x * ppp
                    && (x as f32) <= vr.max.x * ppp
                    && (y as f32) >= vr.min.y * ppp
                    && (y as f32) <= vr.max.y * ppp
            })
            .unwrap_or(false);
        if in_video {
            return;
        }
        if self.settings_open {
            self.close_settings();
            // 记住这一下是「关菜单」：同一击里顺带点到的齿轮别又把它打开
            self.settings_dismissed_at = Some(Instant::now());
        }
        if self.model_open {
            self.close_model_win();
        }
    }

    fn poll_video_click(&mut self, video_rect: egui::Rect, ppp: f32) {
        // 音乐生成视图占着整个中央区，mpv 那个子窗口是藏起来的：
        // 这儿的点击属于界面，不能再按「点画面 = 播放/暂停」处理，
        // 否则在音乐页点任何地方都会把正在放的歌停一下。
        if self.music_view {
            return;
        }
        let owner = self.hwnd() as *mut std::ffi::c_void;
        let Some((x, y)) = video_menu::poll_left_click(owner, &mut self.video_click) else {
            return;
        };
        // 悬浮设置浮窗盖在画面上：这块区域的点击归浮窗自己处理，
        // 主线程既不暂停、也不收菜单（否则点齿轮会顺手把视频停了）。
        if self.point_in_settings_float(x, y) {
            return;
        }
        if self.point_in_model_win(x, y) {
            return;
        }
        // 只认画面里的点：侧栏、底栏上的点击留给 egui 的按钮
        let inside = (x as f32) >= video_rect.min.x * ppp
            && (x as f32) <= video_rect.max.x * ppp
            && (y as f32) >= video_rect.min.y * ppp
            && (y as f32) <= video_rect.max.y * ppp;
        // 只认画面里的点：顶栏、侧栏、字幕表上的点击按原样交给 egui，
        // 免得「刚点齿轮打开菜单」的那一下又被这里关回去
        // （那些区域的「点别处收菜单」在按下时已经由 dismiss_floats_on_press 做掉了）。
        if !inside || self.caption_editing {
            return;
        }
        // 设置菜单开着时，画面里的这一下先用来收菜单，不顺手暂停视频
        if self.settings_open {
            self.close_settings();
            self.last_click_at = Some(Instant::now());
            return;
        }
        // 模型窗口同理：点画面先收窗口，别顺手把视频停了
        if self.model_open {
            self.close_model_win();
            self.last_click_at = Some(Instant::now());
            return;
        }
        if self.player.is_none() || !(self.media_loaded || self.live.is_some()) {
            return;
        }
        let now = Instant::now();
        if let Some(prev) = self.last_click_at {
            if now.duration_since(prev) < std::time::Duration::from_millis(260) {
                self.last_click_at = Some(now);
                return;
            }
        }
        self.last_click_at = Some(now);
        if let Some(p) = self.player.as_mut() {
            let paused = p.is_paused();
            let _ = p.set_pause(!paused);
        }
    }

    /// 倍速菜单：收选中项、处理「点外面关掉」。
    #[cfg(windows)]
    /// 时间轴右键菜单：原生浮窗从指针往上长（见 timeline_menu.rs）。
    ///
    /// 不能像倍速卡片那样常开常收——它挂在一次右键上，指针换了位置就得重新弹。
    #[cfg(windows)]
    fn open_timeline_menu(&mut self, at: egui::Pos2, time: f64, row: Option<usize>) {
        let ppp = self
            .gui
            .as_ref()
            .map(|g| g.ctx.pixels_per_point())
            .unwrap_or(1.0);
        let owner = self.hwnd() as *mut std::ffi::c_void;
        let at_screen = crate::caption_edit::client_to_screen(
            owner,
            ((at.x * ppp).round() as i32, (at.y * ppp).round() as i32),
        );
        // 一次只留一张浮层
        self.close_settings();
        if let Some(m) = self.speed_menu.as_ref() {
            m.close();
        }
        self.timeline_menu_target = Some((time, row));
        // 同一个浮窗：时间轴菜单弹出来，直播列表那张就不该还挂着目标
        self.live_menu_target = None;
        self.playlist_menu_target = None;
        self.playlist_menu_actions.clear();
        if let Some(menu) = self.timeline_menu.as_ref() {
            menu.open(
                at_screen,
                vec![
                    ("新建字幕块".to_string(), true),
                    // 指针不在任何块上时这两项变灰：没有目标，点了也没意义
                    ("拆分这一句".to_string(), row.is_some()),
                    ("删除字幕块".to_string(), row.is_some()),
                ],
            );
        }
    }

    /// 每帧问一次浮窗：点了哪一项 / 是不是点了外面。
    fn tick_timeline_menu(&mut self, actions: &mut Vec<UiAction>) {
        let (picked, away) = {
            let Some(menu) = self.timeline_menu.as_ref() else {
                return;
            };
            let picked = menu.poll();
            let away = picked.is_none() && menu.is_open() && menu.away_click();
            (picked, away)
        };
        if let Some(i) = picked {
            // 同一个浮窗承载三种菜单：播放列表最优先，其次直播，最后时间轴
            if self.playlist_menu_target.take().is_some() {
                if let Some(a) = self.playlist_menu_actions.get(i).cloned() {
                    actions.push(a);
                }
                self.playlist_menu_actions.clear();
                return;
            }
            if let Some(index) = self.live_menu_target.take() {
                match i {
                    0 => self.open_live_record_dir(),
                    1 => actions.push(UiAction::LiveRecordPanel(index)),
                    2 => self.show_live_record_info(index),
                    3 => self.copy_live_url(index),
                    4 => actions.push(UiAction::LiveDelete(index)),
                    _ => {}
                }
                return;
            }
            if let Some((time, row)) = self.timeline_menu_target.take() {
                match i {
                    0 => actions.push(UiAction::NewCueAt(time)),
                    1 => {
                        if let Some(r) = row {
                            actions.push(UiAction::SplitCue(r));
                        }
                    }
                    2 => {
                        if let Some(r) = row {
                            actions.push(UiAction::DeleteCue(r));
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        if away {
            if let Some(m) = self.timeline_menu.as_ref() {
                m.close();
            }
            self.timeline_menu_target = None;
            self.live_menu_target = None;
            self.playlist_menu_target = None;
            self.playlist_menu_actions.clear();
        }
    }

    fn tick_speed_menu(&mut self, actions: &mut Vec<UiAction>) {
        let Some(menu) = self.speed_menu.as_ref() else {
            return;
        };
        // 先收结果再看开没开：选中一项时原生窗口会立刻把自己藏起来（emit 里
        // ShowWindow 0），如果先判 is_open 就直接 return，picked 永远没人取，
        // 表现就是「点菜单里的 1.25× 什么都没发生」
        if let Some(i) = menu.poll() {
            if let Some(v) = ui::SPEED_STEPS.get(i) {
                actions.push(UiAction::SetSpeed(*v));
            }
            return;
        }
        if !menu.is_open() {
            return;
        }
        // 这一帧点的是倍速按钮本身：由 ToggleSpeedMenu 去收，别在这儿先关一次。
        // 否则顺序会变成「先当成点了外面关掉 → 再当成没开过又打开」，
        // 于是第二次点击永远收不起来。
        let toggling = actions
            .iter()
            .any(|a| matches!(a, UiAction::ToggleSpeedMenu { .. }));
        if !toggling && menu.away_click(self.speed_btn_rect) {
            menu.close();
        }
    }

    /// 点控制栏的倍速按钮：开 / 收那张卡片。
    ///
    /// 卡片是原生 owner 浮窗（speed_menu.rs），从按钮右上角往上长，
    /// 所以能盖住画面；egui 的 ComboBox 下拉层做不到这一点——它的
    /// 绘制内容落在画面矩形里，会被 mpv 的子窗口整块吞掉。
    #[cfg(windows)]
    fn toggle_speed_menu(&mut self, at: egui::Pos2, btn: egui::Rect) {
        let ppp = self
            .gui
            .as_ref()
            .map(|g| g.ctx.pixels_per_point())
            .unwrap_or(1.0);
        let already = self
            .speed_menu
            .as_ref()
            .map(|m| m.is_open())
            .unwrap_or(false);
        if already {
            // 再点一下同一个按钮 = 收起
            if let Some(m) = self.speed_menu.as_ref() {
                m.close();
            }
            return;
        }
        // 一次只留一张卡片：别的浮层先收掉
        self.close_settings();
        let owner = self.hwnd() as *mut std::ffi::c_void;
        let at_screen = crate::caption_edit::client_to_screen(
            owner,
            ((at.x * ppp).round() as i32, (at.y * ppp).round() as i32),
        );
        // 记下按钮在屏幕上的位置：菜单开着时点这里要算「点的是按钮」，
        // 由 toggle 去收，不能当成点了外面
        let (l, t) = crate::caption_edit::client_to_screen(
            owner,
            ((btn.left() * ppp).round() as i32, (btn.top() * ppp).round() as i32),
        );
        let (r, b) = crate::caption_edit::client_to_screen(
            owner,
            ((btn.right() * ppp).round() as i32, (btn.bottom() * ppp).round() as i32),
        );
        self.speed_btn_rect = Some((l, t, r, b));
        let items: Vec<String> = ui::SPEED_STEPS
            .iter()
            .map(|v| format!("{}×", ui::format_speed(*v)))
            .collect();
        let cur = ui::SPEED_STEPS
            .iter()
            .position(|v| (*v - self.speed).abs() < 1e-9);
        if let Some(menu) = self.speed_menu.as_ref() {
            menu.open(at_screen, items, cur);
        }
        if let Some(g) = self.gui.as_ref() {
            g.ctx
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    }

    /// 画面右键：弹出设置卡片，直接长在指针旁边。
    ///
    /// 原来是画面专属的菜单（播放 / 暂停 / 倍速 / 直播），和设置里的入口重复；
    /// 现在右键就是设置：置顶、字幕、模型、任务中心。
    #[cfg(windows)]
    fn poll_video_menu(&mut self, video_rect: egui::Rect, ppp: f32) {
        // 音乐视图里没有画面可点：右键留给界面自己（曲库卡片的右键菜单）
        if self.music_view {
            return;
        }
        let owner = self.hwnd() as *mut std::ffi::c_void;
        let Some((x, y)) = video_menu::poll_right_click(owner, &mut self.right_down) else {
            return;
        };
        // 只在画面里响应：侧栏、底栏上的右键留给 egui 自己处理
        let inside = (x as f32) >= video_rect.min.x * ppp
            && (x as f32) <= video_rect.max.x * ppp
            && (y as f32) >= video_rect.min.y * ppp
            && (y as f32) <= video_rect.max.y * ppp;
        if !inside {
            return;
        }
        // 正在改字时别抢：光标在 EDIT 里，弹菜单会打断输入
        if self.caption_editing {
            return;
        }
        // 已经开着：这一下右键当「收掉」，和点外面一致
        if self.settings_open || self.model_open {
            self.close_settings();
            self.close_model_win();
            return;
        }
        let at = crate::caption_edit::client_to_screen(owner, (x, y));
        self.settings_anchor = Some(at);
        self.settings_open = true;
        self.settings_page = SettingsPage::Menu;
        // 一次只留一张浮层：录制面板让位
        self.close_live_rec();
        // 卡片靠主线程轮询，暂停时 winit 会睡下去；先要一帧，之后
        // keep_float_menus_alive 会接着续。
        if let Some(g) = self.gui.as_ref() {
            g.ctx
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    }

    /// 配置跑不动模型时提醒一次（没有可用显卡 / 内存不够）。
    ///
    /// 串行档不算警告——只是「一次跑一个」，正常机器都这样，不打断人；
    /// 只有「退回 CPU」和「不建议跑」才弹，文案直接用后端分档里的那一句。
    fn warn_plan_once(&mut self) {
        if self.plan_warned {
            return;
        }
        let Some(plan) = self.models.as_ref().and_then(|c| c.plan.clone()) else {
            return;
        };
        self.plan_warned = true;
        if plan.tier.is_warning() {
            self.toast(format!("{}（详见「模型」面板）", plan.label));
        }
    }

    /// 整句平移 ±0.1 秒（键盘和表格里的按钮都走这儿）
    fn nudge_cue(&mut self, row: usize, delta: f64) {
        // 多选时点任意一句的 ± 或按 Alt+←/→：选中的句子一起平移同样的量
        let selected = self
            .table
            .as_ref()
            .map(|t| t.sel_rows.clone())
            .unwrap_or_default();
        if selected.len() > 1 && selected.contains(&row) {
            let ok = self
                .table
                .as_mut()
                .map(|t| t.nudge_many(&selected, delta))
                .unwrap_or(false);
            if !ok {
                self.toast("所选句子挪不动了（会跑到 0 秒前，或撞到未选中的相邻句）");
                return;
            }
            self.toast(format!(
                "所选 {} 句{} 0.1 秒（未保存）",
                selected.len(),
                if delta < 0.0 { "提前" } else { "推后" }
            ));
            return;
        }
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
                        // 这份是任务自己的成品，只能挂显示，不能建本地表
                        self.attach_subtitle(&path, true);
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
                        // 重载会重新选中字幕轨，把「不显示」压回来
                        self.apply_sub_visible();
                        self.subtitles = Subtitles::load(&path);
                    }
                    // 字幕内容变了 = 后端那一份变了（识别新增、译文落批、
                    // 网页端改了字）：字幕表跟着重拉。
                    //
                    // 这是翻译阶段唯一靠得住的信号——那会儿句数不变、状态不变，
                    // 只有正文在变；靠句数比的话表会停在开始翻译那一刻。
                    // 有未落盘的编辑时先让路，等保存合并完再说。
                    let job_matches = self
                        .table
                        .as_ref()
                        .map(|t| t.job_id == wb.job_id())
                        .unwrap_or(false);
                    if job_matches {
                        if let Some(t) = self.table.as_mut() {
                            if !t.dirty && !t.saving {
                                t.request_refresh(&self.backend);
                            }
                        }
                    }
                }
                workbench::Update::StateChanged => {
                    // 具体内容在循环结束后统一刷新（状态字符串在下面格式化）
                }
                workbench::Update::Waveform(w) => {
                    // 时间轴下方那条波形带：拿到就存下，界面每帧从这儿取
                    self.waveform = Some(w);
                }
            }
        }

        // 状态摘要统一刷新：即使这一轮状态没变，句数等显示也要是最新的
        if let Some(st) = wb.state() {
            self.wb_source = st.source_name.clone();
            self.wb_status = format!(
                "{} · {} {}{}",
                match st.status.as_str() {
                    "running" => crate::i18n::tr("转录中"),
                    "transcribed" => crate::i18n::tr("待翻译"),
                    "translating" => crate::i18n::tr("翻译中"),
                    "done" => crate::i18n::tr("已完成"),
                    "cancelled" => crate::i18n::tr("已取消"),
                    "interrupted" => crate::i18n::tr("已中断"),
                    other => other,
                },
                st.segments,
                crate::i18n::tr("句"),
                if st.has_translation {
                    format!(" · {}", crate::i18n::tr("已翻译"))
                } else {
                    String::new()
                }
            );
        }
        // 字幕表：句数或状态变了就重拉一次。
        // 转录中字幕后半段会陆续出现，不重拉的话表一直只有开头那几句；
        // 有未落盘的改动时 SegTable::apply 自己会保住用户改过的行。
        if let Some(st) = wb.state() {
            let mut need = false;
            if let Some(t) = self.table.as_mut() {
                if t.job_id == wb.job_id() {
                    // 本地正在拖动偏移时，旧 state 快照不能把值弹回去。
                    let editing_offset = self.offset_edit_at
                        .map(|at| at.elapsed() < Duration::from_millis(1200))
                        .unwrap_or(false)
                        && self.offset_pending.as_ref().map(|(id, _)| id) == Some(&t.job_id);
                    if !editing_offset {
                        t.sub_offset = st.sub_offset;
                    }
                    // 有编辑/保存在途时不请求整表详情；等合并安全后再拉。
                    // 三个维度都要比：转录时句数在长，翻译时只有已翻条数在长。
                    need = !t.dirty
                        && !t.saving
                        && t.differs(st.segments, &st.status, st.translated);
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

        // 兜底自愈：任务还挂着，表却是本地表（历史版本把任务字幕当本地字幕装过表），
        // 这种情况下翻译会一直提示「本地字幕没有工作台任务」。任务表是唯一编辑来源，
        // 重拉一份回来。本地表和任务不可能合法共存：拖本地字幕后会先解绑任务。
        let stale_local_table = self.table.as_ref().map(|t| t.local).unwrap_or(false);
        if stale_local_table && self.table_load_in_flight.is_none() {
            eprintln!(
                "工作台任务 {} 上挂着本地表，重新载入任务字幕",
                wb.job_id()
            );
            self.load_table(wb.job_id());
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
        // 本地字幕被外部改过（最典型：任务刚把成品 ass 写下来，表还停在转录中途
        // 那几行）且自己没有任何未保存改动时，直接跟磁盘同步。
        if let Some(t) = self.table.as_mut() {
            if t.sync_local_from_disk() {
                eprintln!("本地字幕文件已更新，表已重新载入（{} 句）", t.rows.len());
            }
        }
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
        self.finish_exit_save();
        for event in events {
            // 错误在表头一直显示；只在第一次失败时弹一下，别每轮重试都弹。
            match event {
                table::TableEvent::Saved { job_id } => {
                    self.resume_after_save(&job_id, true);
                    self.resume_pending_switch(true);
                }
                table::TableEvent::SaveFailed { job_id, message, notify } => {
                    self.resume_after_save(&job_id, false);
                    self.resume_pending_switch(false);
                    if notify {
                        self.toast(format!("字幕保存失败：{message}"));
                    }
                }
                table::TableEvent::SavedLocal { path } => {
                    // 磁盘内容已更新：让 mpv 重新加载，画面立刻显示校对后的文字。
                    if let Some(p) = self.player.as_mut() {
                        if let Err(e) = p.reload_subtitle(&path) {
                            eprintln!("本地字幕已保存，但热重载失败：{e:#}");
                        }
                    }
                    // 保存后文件里的行序可能变了（增删过）：按磁盘对一遍映射，
                    // 否则下一轮保存还按旧行号写，会错行。
                    if let Some(t) = self.table.as_mut() {
                        t.reload_local_after_save();
                    }
                    self.apply_sub_visible();
                    self.subtitles = Subtitles::load(&path);
                    self.subtitle = Some(path);
                    // 字幕文件换了/重写了，画面文字的钥匙跟着走
                    self.rebind_ocr_notes();
                }
            }
        }
    }

    /// 把当前字幕带的字号/边距换算成物理像素，交给编辑层。
    ///
    /// ASS 用 1080p 基准（PlayResY=1080），播放器按视频区实际高度等比缩放，
    /// 所以这里也用同一个比例：边距和字号都乘 `video_h / 1080`。
    fn caption_band(&self, host: HostRect, two_lines: bool) -> caption_edit::BandStyle {
        let scale = (host.h as f64 / 1080.0).max(0.05);
        let px = |v: f64| ((v * scale).round() as i32).max(8);
        caption_edit::BandStyle {
            main_px: px(self.sub_style.fs_main),
            sub_px: px(self.sub_style.fs_sub),
            margin_v: px(self.sub_style.margin_v),
            margin_lr: px(self.sub_style.margin_lr),
            two_lines,
        }
    }

    /// 顶栏「设置」按钮点开的菜单卡片：推状态、收点击。
    ///
    /// 菜单是原生 owner 窗口（见 settings_float.rs），摆在设置按钮下方、
    /// 右边缘跟窗口右端对齐。位置每帧按窗口当前客户区重算，
    /// `WindowEvent::Moved` 里还会立刻重摆一次，所以拖窗口时它不会掉队。
    #[cfg(windows)]
    fn settings_float_view(&self) -> settings_float::View {
        let (relay_on, relay_status) = self.relay_view();
        settings_float::View {
            open: self.settings_open,
            page: match self.settings_page {
                SettingsPage::Menu => 0,
                SettingsPage::SubtitleMenu => 2,
                SettingsPage::Subtitle => 1,
                SettingsPage::Language => 3,
                SettingsPage::About => 4,
            },
            has_table: self.table.is_some(),
            edit_mode: match self.edit_mode {
                _ if self.table.is_none() => 2,
                SubtitleEditMode::Off => 2,
                SubtitleEditMode::Table => 0,
                SubtitleEditMode::Timeline => 1,
            },
            style: [
                self.sub_style.fs_main,
                self.sub_style.fs_sub,
                self.sub_style.outline_main,
                self.sub_style.margin_v,
            ],
            always_on_top: self.always_on_top,
            sub_display: match self.sub_display.as_str() {
                "source" => 1,
                "target" => 2,
                _ => 0,
            },
            sub_visible: self.sub_visible,
            ui_lang: crate::i18n::current().to_string(),
            lang_pref: self.lang_pref.clone(),
            sub_side: 1,
            relay_on,
            relay_status,
            about: self.about_rows(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    /// 中转开关的「点了立刻变」视图：点击瞬间先按目标值显示，等宿主按新
    /// 参数重起回来（现在有唤醒通道，约 2s）再以后端为准。6s 兜底。
    ///
    /// 为什么需要：宿主参数只在拉起时生效，改一次开关要经历「杀进程 →
    /// supervisor 立刻重拉 → /api/apps 回报」三步，图上状态不抢先一步
    /// 用户就会觉得"点了没反应"。
    fn relay_view(&self) -> (bool, String) {
        let ys = self.yao.snapshot();
        if let Some((want, at)) = self.relay_pending {
            if at.elapsed() < std::time::Duration::from_secs(6) && ys.relay_on != want {
                let status = if want {
                    crate::i18n::tr("中转中").to_string()
                } else {
                    String::new()
                };
                return (want, status);
            }
        }
        (ys.relay_on, ys.relay_status())
    }
    /// 模型设置窗口的内容：库清单先铺（缺的才看得见），再补目录里扫到的额外权重。
    #[cfg(windows)]
    fn model_win_view(&self) -> model_win::View {
        let mut rows = Vec::new();
        if let Some(cat) = self.models.as_ref() {
            let empty = models::Library::default();
            let lib = self.model_lib.as_ref().unwrap_or(&empty);
            for kind in [models::Kind::Asr, models::Kind::Mt] {
                let mut first = true;
                for item in lib.of_kind(kind) {
                    // 当前选中的文件落在这个模型目录里就算选中（一个模型可能有多份文件）
                    let selected = cat
                        .list(kind)
                        .iter()
                        .any(|c| c.key == cat.current(kind) && c.dir == item.dir);
                    // 硬件归属：模型本身只有 CPU 侧车（Fun-ASR）就写 CPU；
                    // 选中的那几行以后端算出来的实际档位为准——大模型同跑时
                    // 显存不够会把识别压回 CPU，这里必须跟着变，不能骗人
                    let live = if selected {
                        match (kind, cat.plan.as_ref()) {
                            (models::Kind::Asr, Some(p)) => Some(p.asr.on_gpu()),
                            (models::Kind::Mt, Some(p)) => Some(p.mt.on_gpu()),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let dev = match live {
                        Some(true) => "GPU",
                        Some(false) => "CPU",
                        None => item.device.as_str(),
                    };
                    // 名字后面挂容量（多文件按总和）、格式、走显卡还是 CPU
                    let mut label = item.name.clone();
                    if !item.size.is_empty() {
                        label = format!("{} · {}", label, item.size);
                    }
                    if !item.format.is_empty() {
                        label = format!("{} · {}", label, item.format);
                    }
                    if !dev.is_empty() {
                        label = format!("{} · {}", label, dev);
                    }
                    // 删除按钮：磁盘上确实有、且没在下载才给（下载线程还在写文件）
                    let can_delete = item.exists
                        && item.state != "downloading"
                        && item.state != "probing";
                    let confirm_delete = can_delete
                        && self
                            .pending_model_delete
                            .as_ref()
                            .map(|(k, at)| {
                                *k == item.model && at.elapsed() < std::time::Duration::from_secs(4)
                            })
                            .unwrap_or(false);
                    rows.push(model_win::Row {
                        group: if first {
                            kind.title().to_string()
                        } else {
                            String::new()
                        },
                        label,
                        selected,
                        key: item.model.clone(),
                        status: item.status(),
                        can_download: item.can_download(),
                        can_delete,
                        confirm_delete,
                    });
                    first = false;
                }
                for c in cat.list(kind) {
                    if lib.of_kind(kind).any(|i| i.dir == c.dir) {
                        continue;
                    }
                    // 库清单里没有、但从目录扫出来的权重：照样标格式，
                    // 后缀取 key 的最后一段（.gguf → GGUF）
                    let ext = c
                        .key
                        .rsplit('.')
                        .next()
                        .filter(|e| *e != c.key.as_str())
                        .map(|e| e.to_uppercase())
                        .unwrap_or_default();
                    rows.push(model_win::Row {
                        group: if first {
                            kind.title().to_string()
                        } else {
                            String::new()
                        },
                        label: if ext.is_empty() {
                            c.short()
                        } else {
                            format!("{} · {}", c.short(), ext)
                        },
                        selected: c.key == cat.current(kind),
                        key: c.key.clone(),
                        status: if c.usable {
                            "已就绪".to_string()
                        } else {
                            "不可用".to_string()
                        },
                        can_download: false,
                        // 目录里多出来的权重不归模型库管：不知道它由哪几份文件组成，
                        // 删错就是删别人的模型，这里不给按钮
                        can_delete: false,
                        confirm_delete: false,
                    });
                    first = false;
                }
            }
        }
        // ACE Music v1 Flash：不参与识别/翻译二选一，单独一组。
        // 引擎（audiocpp_server）不放这里——它显示在音乐生成页标题旁；
        // 模型设置里只列两份官方量化包，容量、格式、走显卡都写在名字后面。
        {
            // 官方给了两个量化包（Q8_0 6.3 GB 歌词最准 / Q4_0 4.6 GB 省显存）：
            // 一行一份，缺的给「下载」，下了的点一下就切过去（服务需重启才生效）。
            let active = self.music.active.clone();
            let lib_music: Vec<models::LibModel> = self
                .model_lib
                .as_ref()
                .map(|l| l.of_kind(models::Kind::Music).cloned().collect())
                .unwrap_or_default();
            let mut covered = Vec::new();
            for item in lib_music {
                covered.push(item.file.clone());
                let in_use = item.exists && !item.file.is_empty() && item.file == active;
                let mut label = item.name.clone();
                for part in [&item.size, &item.format, &item.device] {
                    if !part.is_empty() {
                        label = format!("{label} · {part}");
                    }
                }
                let key = format!("mllib:{}", item.model);
                let confirm_delete = self
                    .pending_model_delete
                    .as_ref()
                    .map(|(k, at)| *k == key && at.elapsed() < std::time::Duration::from_secs(4))
                    .unwrap_or(false);
                rows.push(model_win::Row {
                    // 组名挂在第一份权重上（清单空的时候留给下面的目录扫描补）
                    group: if covered.len() == 1 {
                        "音乐生成".to_string()
                    } else {
                        String::new()
                    },
                    label,
                    selected: in_use,
                    key,
                    status: if in_use {
                        "使用中".to_string()
                    } else {
                        // 和识别/翻译那几行同一套说法：文件到齐就叫「已就绪」，
                        // 缺的叫「未下载」，下载中带百分比
                        item.status()
                    },
                    can_download: item.can_download(),
                    // 在用的那份不给删：先切到别的再删
                    can_delete: item.exists
                        && !in_use
                        && item.state != "downloading"
                        && item.state != "probing",
                    confirm_delete,
                });
            }
            // 目录里清单之外的文件：只列量化版，能切、能删。
            // f16 / bf16 / f32 是转换用的母版（10 GB 上下），8 GB 卡根本装不进显存，
            // 列出来只会让人以为「还有个更好的能选」——直接不显示。
            let variants = self.music.variants.clone();
            let mut shown = 0usize;
            for v in variants {
                if covered.iter().any(|f| *f == v.file) {
                    continue;
                }
                let tag = v.tag().to_ascii_lowercase();
                if tag.contains("f16") || tag.contains("bf16") || tag.contains("f32") {
                    continue;
                }
                let key = format!("music:{}", v.file);
                let in_use = v.file == active;
                let mut label = format!("    ace-music-v1-flash-{tag}");
                if !v.size_text().is_empty() {
                    label = format!("{} · {}", label, v.size_text());
                }
                label = format!("{label} · GGUF");
                let confirm_delete = self
                    .pending_model_delete
                    .as_ref()
                    .map(|(k, at)| *k == key && at.elapsed() < std::time::Duration::from_secs(4))
                    .unwrap_or(false);
                rows.push(model_win::Row {
                    // 模型库清单没加载出来时，组名由这一行走
                    group: if covered.is_empty() && shown == 0 {
                        "音乐生成".to_string()
                    } else {
                        String::new()
                    },
                    label,
                    selected: in_use,
                    key,
                    status: if in_use {
                        "使用中".to_string()
                    } else {
                        "已就绪".to_string()
                    },
                    can_download: false,
                    // 在用的那份不给删：切到别的再删
                    can_delete: !in_use && v.mb > 0,
                    confirm_delete,
                });
                shown += 1;
            }
        }
        // 分轨分离：BS-RoFormer-SW（约 180 MB，按需下载，不随安装包）。只管下载/删除，
        // 入口在音乐列表右键「分离分轨」。
        {
            let lib_sep: Vec<models::LibModel> = self
                .model_lib
                .as_ref()
                .map(|l| l.of_kind(models::Kind::Sep).cloned().collect())
                .unwrap_or_default();
            let mut first = true;
            for item in lib_sep {
                let mut label = item.name.clone();
                for part in [&item.size, &item.format, &item.device] {
                    if !part.is_empty() {
                        label = format!("{label} · {part}");
                    }
                }
                let key = format!("mllib:{}", item.model);
                let confirm_delete = self
                    .pending_model_delete
                    .as_ref()
                    .map(|(k, at)| *k == item.model && at.elapsed() < std::time::Duration::from_secs(4))
                    .unwrap_or(false);
                rows.push(model_win::Row {
                    group: if first {
                        "分轨分离".to_string()
                    } else {
                        String::new()
                    },
                    label,
                    selected: false,
                    key,
                    status: item.status(),
                    can_download: item.can_download(),
                    can_delete: item.exists
                        && item.state != "downloading"
                        && item.state != "probing",
                    confirm_delete,
                });
                first = false;
            }
        }
        let hint = match self.models.as_ref() {
            Some(cat) => {
                let short = |kind: models::Kind| {
                    cat.list(kind)
                        .iter()
                        .find(|c| c.key == cat.current(kind))
                        .map(|c| c.short())
                        .unwrap_or_else(|| "未选".to_string())
                };
                format!(
                    "当前：识别 {}；翻译 {}",
                    short(models::Kind::Asr),
                    short(models::Kind::Mt)
                )
            }
            None => String::new(),
        };
        model_win::View {
            rows,
            loading: self.models.is_none(),
            hint,
            env: self.model_env(),
        }
    }

    /// 模型页顶部的「运行环境」文案。
    ///
    /// 数据全部来自后端那一档（`plan`），这里只负责排版：识别/翻译各自跑在
    /// 显卡还是 CPU、`-ngl` 和线程数是多少、这份权重吃多少显存，一目了然。
    #[cfg(windows)]
    fn model_env(&self) -> Option<model_win::Env> {
        let plan = self.models.as_ref()?.plan.as_ref()?.clone();
        let gb = |mb: i64| format!("{:.1} GB", mb as f64 / 1024.0);
        let stage = |st: &models::Stage, need_mb: i64| {
            let where_ = if st.on_gpu() { "显卡" } else { "CPU" };
            let mut s = format!("{where_} · {} 层", st.ngl);
            if st.threads > 0 {
                s.push_str(&format!(" · {} 线程", st.threads));
            }
            if need_mb > 0 {
                s.push_str(&format!(" · 约 {}", gb(need_mb)));
            }
            s
        };

        let mut lines = Vec::new();
        if plan.hw.vram_mb > 0 {
            lines.push(format!("显卡 {} · {}", tidy(&plan.hw.gpu), gb(plan.hw.vram_mb)));
        } else {
            lines.push("显卡 没检测到可用的 NVIDIA 显卡（按 CPU 跑）".to_string());
        }
        let cpu = tidy(&plan.hw.cpu);
        let mut sys = format!("处理器 {}", if cpu.is_empty() { "未识别".to_string() } else { cpu });
        if plan.hw.cores > 0 {
            sys.push_str(&format!(" · {} 线程", plan.hw.cores));
        }
        if plan.hw.ram_mb > 0 {
            sys.push_str(&format!(" · 内存 {}", gb(plan.hw.ram_mb)));
        }
        lines.push(sys);
        lines.push(format!(
            "识别 {}",
            stage(&plan.asr, plan.need_asr_mb)
        ));
        lines.push(format!(
            "翻译 {}",
            stage(&plan.mt, plan.need_mt_mb)
        ));
        lines.push(format!("档位 {}", plan.label));

        Some(model_win::Env {
            lines,
            note: plan.fallback.clone(),
            checking: self.plan_checking,
        })
    }

    /// 打开模型设置窗口：先收设置菜单，再把窗口摆到主窗口中央。
    fn open_model_win(&mut self) {
        self.settings_open = false;
        self.settings_page = SettingsPage::Menu;
        self.model_open = true;
        // 进来就拉一次：扫描清单 + 库清单（缺的才知道要下哪个）
        self.fetch_models();
        self.fetch_model_lib();
    }

    fn close_model_win(&mut self) {
        self.model_open = false;
    }

    /// 模型窗口的位置：主窗口客户区正中（尺寸按行数自动，跟 view_size 一致）
    #[cfg(windows)]
    fn model_win_origin(&self) -> Option<(i32, i32)> {
        let window = self.window.as_ref()?;
        let pos = window.inner_position().ok()?;
        let sz = window.inner_size();
        let (w, h) = model_win::view_size(&self.model_win_view());
        Some((
            pos.x + (sz.width as i32 - w) / 2,
            pos.y + (sz.height as i32 - h) / 2,
        ))
    }

    /// 模型窗口每帧推状态 + 收动作（和设置菜单同一套做法）
    #[cfg(windows)]
    fn sync_model_win(&mut self) {
        let Some(win) = self.model_win.as_ref() else {
            return;
        };
        if !self.model_open {
            win.hide();
            return;
        }
        let view = self.model_win_view();
        win.sync(view);
        if let Some((x, y)) = self.model_win_origin() {
            win.set_origin(x, y);
        }
        win.show();
        let cmds = win.take_commands();
        for cmd in cmds {
            match cmd {
                model_win::Cmd::Close => self.close_model_win(),
                model_win::Cmd::Rescan => {
                    self.fetch_models();
                    self.fetch_model_lib();
                }
                model_win::Cmd::Recheck => self.recheck_plan(),
                model_win::Cmd::Pick(model) => {
                    if model == MUSIC_KEY {
                        // 这不是识别/翻译权重，点了就进音乐生成视图：
                        // 落下的视频先停住，侧栏也切到「音乐」页跟着走
                        self.pause_for_music();
                        self.playlist_tab = 2;
                        self.music_view = true;
                        self.music_sel = None;
                        self.music_progress = None;
                        self.music_poll_at = Instant::now();
                    } else if let Some(file) = model.strip_prefix("music:") {
                        self.change_music_weight(file.to_string());
                    } else if let Some(name) = model.strip_prefix("mllib:") {
                        let item = self
                            .model_lib
                            .as_ref()
                            .and_then(|l| l.models.iter().find(|m| m.model == name))
                            .cloned();
                        if item.as_ref().is_some_and(|m| m.kind == models::Kind::Sep) {
                            match item {
                                Some(it) if it.exists => self.toast(
                                    "分轨分离权重已就绪：在音乐列表右键一首歌选「分离分轨」"
                                        .to_string(),
                                ),
                                Some(it) if it.can_download() => {
                                    self.download_model(name.to_string())
                                }
                                Some(it) => self.toast(it.status()),
                                None => {}
                            }
                        } else {
                            self.pick_music_lib(name.to_string());
                        }
                    } else {
                        self.pick_model(&model);
                    }
                }
                model_win::Cmd::Download(key) => {
                    match key.strip_prefix("mllib:") {
                        Some(name) => self.download_model(name.to_string()),
                        None => self.download_model(key),
                    }
                }
                model_win::Cmd::Delete(key) => {
                    if key == MUSIC_KEY {
                        self.request_music_weights_delete();
                    } else if let Some(file) = key.strip_prefix("music:") {
                        self.request_music_file_delete(file.to_string());
                    } else if let Some(name) = key.strip_prefix("mllib:") {
                        let item = self
                            .model_lib
                            .as_ref()
                            .and_then(|l| l.models.iter().find(|m| m.model == name))
                            .cloned();
                        // 分轨分离权重归模型库管（models/ 下独立目录），走通用删除
                        if item.as_ref().is_some_and(|m| m.kind == models::Kind::Sep) {
                            self.request_model_delete(name.to_string());
                        } else {
                            let file = item.map(|m| m.file).unwrap_or_default();
                            if file.is_empty() {
                                self.toast("这个权重没有可删的文件".to_string());
                            } else {
                                self.request_music_file_delete(file);
                            }
                        }
                    } else {
                        self.request_model_delete(key);
                    }
                }
            }
        }
    }

    /// 浮窗里点了什么 → 翻译成既有的 UiAction，走同一套处理分支。
    #[cfg(windows)]
    fn settings_float_action(&self, cmd: settings_float::Cmd) -> Option<UiAction> {
        use settings_float::Cmd;
        Some(match cmd {
            Cmd::Page(p) => UiAction::SetSettingsPage(match p {
                1 => SettingsPage::Subtitle,
                2 => SettingsPage::SubtitleMenu,
                3 => SettingsPage::Language,
                4 => SettingsPage::About,
                _ => SettingsPage::Menu,
            }),
            Cmd::EditMode(m) => UiAction::SetEditMode(match m {
                0 => SubtitleEditMode::Table,
                1 => SubtitleEditMode::Timeline,
                _ => SubtitleEditMode::Off,
            }),
            Cmd::SubVisible(v) => UiAction::SetSubVisible(v),
            Cmd::SubDisplay(k) => UiAction::SetSubDisplay(
                match k {
                    1 => "source",
                    2 => "target",
                    _ => "bilingual",
                }
                .to_string(),
            ),
            Cmd::Style(v) => {
                let mut s = self.sub_style.clone();
                s.fs_main = v[0];
                s.fs_sub = v[1];
                s.outline_main = v[2];
                s.margin_v = v[3];
                UiAction::SetSubStyle(Box::new(s))
            }
            Cmd::ResetStyle => UiAction::SetSubStyle(Box::new(style::SubStyle::default())),
            Cmd::LoadSub => UiAction::LoadLocalSubtitle,
            Cmd::ToggleRelay => UiAction::ToggleRelay,
            Cmd::Models => UiAction::OpenModels,
            Cmd::SetLang(code) => UiAction::SetUiLang(code),
            Cmd::OpenHelp => UiAction::OpenHelp,
            // 复制在 poll_settings_float 里就地处理（直接写剪贴板 + 轻提示），不到这一步
            Cmd::Copy(_) => return None,
        })
    }
    /// 菜单该摆在哪（屏幕坐标，物理像素）。
    ///
    /// 浮窗尺寸恒定（见 `settings_float::layout`），页与页之间窗口不移动、
    /// 不改变大小，只换裁剪区。所以这里只做一件事：把「主菜单左缘」钉在
    /// 齿轮（或右键锚点）下面，再保证当前页那张卡片完整落在窗口里。
    #[cfg(windows)]
    fn settings_menu_origin(&self) -> Option<(i32, i32)> {
        let window = self.window.as_ref()?;
        let pos = window.inner_position().ok()?;
        let sz = window.inner_size();
        let scale = window.scale_factor();
        let page = match self.settings_page {
            SettingsPage::Menu => 0,
            SettingsPage::SubtitleMenu => 2,
            SettingsPage::Subtitle => 1,
            SettingsPage::Language => 3,
            SettingsPage::About => 4,
        };
        let lay = settings_float::layout_for(page, self.sub_side());
        let (vw, vh) = (sz.width as i32, sz.height as i32);
        // 主菜单左边缘（并排页里就是「钉住」的那一列）
        let base_left = match self.settings_anchor {
            Some((ax, _)) => ax,
            None => match self.settings_btn_x {
                Some(x) => pos.x + (x as f64 * scale) as i32,
                None => pos.x + (18.0 * scale) as i32,
            },
        };
        // 主菜单在窗口内的固定列 = lay.menu_dx
        let want_x = base_left - lay.menu_dx;
        // 只有「卡片」必须完整可见；窗口两侧留的空区伸出屏幕也无所谓（裁掉了）
        let min_x = pos.x + 8 - lay.card.0;
        let max_x = pos.x + vw - 8 - (lay.card.0 + lay.card.2);
        let x = if max_x < min_x {
            min_x
        } else {
            want_x.clamp(min_x, max_x)
        };
        let want_y = match self.settings_anchor {
            Some((_, ay)) => ay,
            None => pos.y + crate::ui::TOPBAR_H as i32 + (6.0 * scale) as i32,
        };
        let min_y = pos.y + 8 - lay.card.1;
        let max_y = pos.y + vh - 8 - (lay.card.1 + lay.card.3);
        let y = if max_y < min_y {
            min_y
        } else {
            want_y.clamp(min_y, max_y)
        };
        Some((x, y))
    }

    /// 并排页的二级面板放哪边：1 = 右侧（默认），0 = 左侧。
    ///
    /// 判据是「主菜单右缘到窗口右边」还剩多少。翻边只换卡片往哪边长，
    /// 窗口位置不动，所以这里可以随便翻。
    fn sub_side(&self) -> u8 {
        #[cfg(windows)]
        {
            let Some(window) = self.window.as_ref() else {
                return 1;
            };
            let Ok(pos) = window.inner_position() else {
                return 1;
            };
            let sz = window.inner_size();
            let scale = window.scale_factor();
            let w_menu = settings_float::menu_base_width();
            let need = match self.settings_page {
                SettingsPage::SubtitleMenu => settings_float::sub_extra(),
                SettingsPage::Language => settings_float::lang_extra(),
                _ => return 1,
            };
            let base_left = match self.settings_anchor {
                Some((ax, _)) => ax,
                None => match self.settings_btn_x {
                    Some(x) => pos.x + (x as f64 * scale) as i32,
                    None => pos.x + (18.0 * scale) as i32,
                },
            };
            let right_limit = pos.x + sz.width as i32 - 8;
            let left_limit = pos.x + 8;
            // 右边排得下就右边，否则看左边；两边都挤就保持右边（宁可压边）
            if base_left + w_menu + need <= right_limit {
                1
            } else if base_left - need >= left_limit {
                0
            } else {
                1
            }
        }
        #[cfg(not(windows))]
        {
            1
        }
    }

    /// 窗口被系统拖动 / 缩放时立刻把菜单重摆一次（不等下一帧）。
    #[cfg(windows)]
    fn nudge_settings_float(&self) {
        if !self.settings_open || self.fullscreen {
            return;
        }
        // 右键叫出来的那张钉在屏幕坐标上，窗口挪动不跟着跑（再点一下画面就收了）
        if self.settings_anchor.is_some() {
            return;
        }
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if window.is_minimized().unwrap_or(false) {
            return;
        }
        let Some(float) = self.settings_float.as_ref() else {
            return;
        };
        if let Some((x, y)) = self.settings_menu_origin() {
            float.set_origin(x, y);
        }
    }

    /// 浮窗菜单开着时要求持续重绘。
    ///
    /// 主线程只在出帧时轮询浮窗（取选中项、查「点外面」）。暂停且没输入时
    /// winit 会睡下去，菜单就变成点不动的图；用 `request_repaint_after`
    /// 让它每 33ms 醒一次，菜单才跟得上手。
    #[cfg(windows)]
    fn keep_float_menus_alive(&self) {
        let speed_open = self
            .speed_menu
            .as_ref()
            .map(|m| m.is_open())
            .unwrap_or(false);
        let timeline_open = self
            .timeline_menu
            .as_ref()
            .map(|m| m.is_open())
            .unwrap_or(false);
        // 「添加直播」弹窗也是浮层：开着时要保证主循环继续出帧，
        // 否则输入框能打字、按钮却画不出来（和倍速卡片同一条规矩）
        let live_add_open = self.live_add.as_ref().map(|m| m.is_open()).unwrap_or(false);
        // 全屏时没有面板可藏，但「退出全屏」小条要看鼠标动没动，
        // 暂停在全屏里更是没人催帧——这里得自己续上。
        if !self.settings_open
            && !self.model_open
            && !speed_open
            && !timeline_open
            && !live_add_open
            && !self.live_rec_open
            && !self.fullscreen
        {
            return;
        }
        if let Some(g) = self.gui.as_ref() {
            g.ctx
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    }

    #[cfg(windows)]
    fn poll_settings_float(&mut self, actions: &mut Vec<UiAction>) {
        if self.no_window {
            return;
        }
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let view = self.settings_float_view();
        // 主窗口最小化时把浮窗收起来（否则它会孤零零浮在桌面上）；
        // 恢复后自动回来。这里按窗口状态决定，不能无脑 show()，
        // 那样会把「最小化按钮」刚藏起来的浮窗立刻又叫出来。
        let minimized = window.is_minimized().unwrap_or(false);
        let floating = self.settings_open && !minimized && !self.fullscreen;
        let Some(float) = self.settings_float.as_ref() else {
            return;
        };
        if !floating {
            float.hide();
            return;
        }
        let Some((x, y)) = self.settings_menu_origin() else {
            return;
        };
        float.sync(view);
        float.set_origin(x, y);
        float.show();
        for cmd in float.take_commands() {
            // 复制类命令不走 UiAction：直接交给 egui 的剪贴板通道，并弹一句轻提示
            if let settings_float::Cmd::Copy(text) = &cmd {
                if let Some(g) = self.gui.as_ref() {
                    let ctx = g.ctx.clone();
                    ctx.copy_text(text.clone());
                    self.toast(crate::i18n::tr("已复制"));
                }
                continue;
            }
            if let Some(act) = self.settings_float_action(cmd) {
                actions.push(act);
            }
        }
    }

    /// 同步方案 2 的画面字幕层，并处理它回传的命令（双击 / 输入 / 退出）。
    ///
    /// 这一层**平时完全不显示**：只在主循环里轮询左键判双击，命中字幕带之后
    /// 才把无边框输入框摆上去，而且**只在暂停时**才允许进编辑。早先的
    /// 「隐形叠层」方案在本机不成立（分层样式写不进去，窗口按不透明画），
    /// 把画面里的字幕整条盖没了。
    #[cfg(windows)]
    fn sync_caption_editor(&mut self, rect: egui::Rect, ppp: f32) {
        let active = self.edit_mode == SubtitleEditMode::Timeline
            && self.table.is_some()
            && rect.width() > 40.0
            && rect.height() > 40.0;
        if !active {
            if let Some(editor) = self.caption_editor.as_mut() {
                editor.set_visible(false);
            }
            self.caption_editing = false;
            return;
        }
        if self.caption_editor.is_none() {
            let parent = self.hwnd() as *mut std::ffi::c_void;
            self.caption_editor =
                caption_edit::CaptionEditor::new(parent, self.caption_commands.clone());
            if self.caption_editor.is_none() {
                self.toast("无法创建画面字幕层");
                return;
            }
        }

        // 播起来就收工：编辑只看暂停画面。不管是用空格、还是点了播放按钮，
        // 都在这里统一兜住，不然会「一边播一边改」然后被下一句顶掉。
        if self.caption_editing && !self.player.as_ref().map(|p| p.is_paused()).unwrap_or(false) {
            self.caption_editing = false;
            self.caption_snapshot = None;
        }

        // ---- 先处理上一层回传的命令 ----
        let commands: Vec<_> = self
            .caption_editor
            .as_ref()
            .map(|e| e.take_commands())
            .unwrap_or_default();
        for command in commands {
            match command {
                // 双击画面里的字幕：进编辑，并记下这一句的原样供 Esc 还原
                caption_edit::EditorCommand::BeginEdit => {
                    // 只在暂停时改：播放中画面里的字一秒换一句，
                    // 边播边改既看不清改的是哪句，也容易被下一句顶掉。
                    //
                    // 不弹「先暂停」了：画面单击现在也是播放/暂停，双击字幕的第一下
                    // 可能刚好把暂停变回播放；双击本就是「我要改这一句」，直接暂停更顺。
                    if !self.player.as_ref().map(|p| p.is_paused()).unwrap_or(false) {
                        if let Some(p) = self.player.as_mut() {
                            let _ = p.set_pause(true);
                        }
                    }
                    let editable = self.table.as_ref().map(|t| t.editable()).unwrap_or(false);
                    if !editable {
                        self.toast("任务正在执行，字幕暂不可改");
                        continue;
                    }
                    // 改的是**画面上正显示的那句**，不是表格里选中的行：
                    // 播放推进之后两者会分家，跟着画面走才对得上眼睛看到的字。
                    let pos = self.player.as_mut().map(|p| p.position()).unwrap_or(0.0);
                    let hit = self.table.as_ref().and_then(|t| t.row_covering(pos));
                    match hit {
                        Some(row) => {
                            if let Some(t) = self.table.as_ref() {
                                if let Some(r) = t.rows.get(row) {
                                    self.caption_snapshot =
                                        Some((row, r.text.clone(), r.translation.clone()));
                                    // 顺带让表格的高亮跟到这一句
                                    self.timeline_row = Some(row);
                                    self.caption_editing = true;
                                }
                            }
                        }
                        None => self.toast("这一时刻画面上没有字幕"),
                    }
                }
                caption_edit::EditorCommand::SetText {
                    row,
                    translation,
                    value,
                } => {
                    if let Some(t) = self.table.as_mut() {
                        if t.editable() {
                            if let Some(r) = t.rows.get_mut(row) {
                                let field = if translation {
                                    &mut r.translation
                                } else {
                                    &mut r.text
                                };
                                if *field != value {
                                    *field = value;
                                    t.note_edit();
                                }
                            }
                        }
                    }
                }
                caption_edit::EditorCommand::Finish => {
                    self.caption_editing = false;
                    self.caption_snapshot = None;
                }
                // 拆分：把这句从中间切成两半。
                //
                // 编辑框仍钉在前半段（`caption_snapshot` 的行号不变），后半段是
                // 原样复制出来的新行——两半文本一样，等人工把不要的那半改掉。
                caption_edit::EditorCommand::Split => {
                    let row = self
                        .caption_snapshot
                        .as_ref()
                        .map(|(i, _, _)| *i)
                        .or(self.timeline_row);
                    let Some(row) = row else {
                        self.toast("没有正在编辑的句子");
                        continue;
                    };
                    let mut ok = false;
                    if let Some(t) = self.table.as_mut() {
                        ok = t.split(row).is_some();
                    }
                    if ok {
                        self.timeline_row = Some(row);
                        self.toast("已拆成两句：前半段在编辑框里，后半段在时间轴上");
                    } else {
                        self.toast("这句拆不开：太短，或者是 ASS 字幕（请转成 SRT）");
                    }
                }
                // Esc：还原成双击进来时的样子
                caption_edit::EditorCommand::Cancel => {
                    if let Some((row, text, translation)) = self.caption_snapshot.take() {
                        if let Some(t) = self.table.as_mut() {
                            if t.editable() {
                                if let Some(r) = t.rows.get_mut(row) {
                                    if r.text != text || r.translation != translation {
                                        r.text = text;
                                        r.translation = translation;
                                        t.note_edit();
                                    }
                                }
                            }
                        }
                    }
                    self.caption_editing = false;
                }
            }
        }

        let host = HostRect {
            x: (rect.min.x * ppp).round() as i32,
            y: (rect.min.y * ppp).round() as i32,
            w: (rect.width() * ppp).round() as i32,
            h: (rect.height() * ppp).round() as i32,
        };
        // 这一层平时是隐藏的，但**字幕带矩形每帧都得算准**：双击靠它判落点，
        // 位置偏了就会出现「明明点在字上却没反应」。
        //
        // - 编辑期间钉住进来时那一句：播放继续往前跑时行号会跟着变，
        //   若这里跟着走，正在打的字会被下一句的原文覆盖掉。
        // - 平时取**画面上正显示的那句**，而不是表格当前选中的行：
        //   有没有译文决定了这条带子是两行还是一行高，跟着选中行算会算错形状。
        let edit_row = if self.caption_editing {
            self.caption_snapshot
                .as_ref()
                .map(|(i, _, _)| *i)
                .or(self.timeline_row)
        } else {
            let pos = self.player.as_mut().map(|p| p.position()).unwrap_or(0.0);
            self.table
                .as_ref()
                .and_then(|t| t.row_covering(pos))
                .or(self.timeline_row)
        };
        let row = edit_row.and_then(|i| self.table.as_ref().and_then(|t| t.rows.get(i)));
        let two_lines = row
            .map(|r| !r.translation.trim().is_empty())
            .unwrap_or(false);
        let style = self.caption_band(host, two_lines);
        let editable = self.table.as_ref().map(|t| t.editable()).unwrap_or(false);
        let font = self.sub_style.font.clone();
        let row_pair = row.map(|r| (edit_row.unwrap_or(0), r));
        if let Some(editor) = self.caption_editor.as_mut() {
            editor.sync(host, style, &font, row_pair, editable, self.caption_editing);
            // 点别处就收工：焦点走了说明用户已经不看这一句了，
            // 改动本来就实时进表，这里只是把「编辑态」关掉。
            if self.caption_editing && editor.lost_focus() {
                self.caption_editing = false;
                self.caption_snapshot = None;
            }
        }
    }

    /// 用户或 AI 主动载入本地字幕。
    /// 成功后退出旧任务绑定，避免后台轮询立刻把任务字幕又重载回来。
    fn load_external_subtitle(&mut self, path: &Path) -> Result<Option<usize>, String> {
        let switch = PendingSwitch::ExternalSubtitle(path.to_path_buf());
        if !self.prepare_switch(switch)? {
            return Ok(None);
        }
        self.load_external_subtitle_now(path).map(Some)
    }

    fn load_external_subtitle_now(&mut self, path: &Path) -> Result<usize, String> {
        let Some(p) = self.player.as_mut() else {
            return Err("播放器还没准备好".to_string());
        };
        // 空窗口（还没开视频）时 mpv 的 sub-add 会报 "no file loaded"。
        // 这不是错——用户就是想单独拖一份字幕进来改；表照样建，
        // 以后播上视频再自动挂回去（`attach_subtitle` 走同一条）。
        let no_media = self.media.as_os_str().is_empty();
        if let Err(e) = p.load_subtitle(path) {
            if !no_media {
                return Err(format!("字幕加载失败：{e:#}"));
            }
            eprintln!("暂无媒体，字幕只进编辑表：{e:#}");
        }
        if self.workbench.is_some() {
            self.clear_workbench_binding();
        }
        self.pending_subtitle = None;
        self.subtitle = Some(path.to_path_buf());
        self.subtitles = Subtitles::load(path);
        self.install_local_table(path);
        self.rebind_ocr_notes();
        self.set_edit_mode(SubtitleEditMode::Table);
        self.apply_sub_visible();
        Ok(self.subtitles.cues.len())
    }

    /// 为独立播放的字幕建立可直接编辑、保存回原文件的表。
    fn install_local_table(&mut self, path: &Path) {
        match table::read_local_source(path) {
            Ok((original, modified)) => {
                let table = table::SegTable::from_local_cues(
                    path.to_path_buf(),
                    original,
                    modified,
                    &self.subtitles.cues,
                );
                self.replace_table(Some(table));
                self.table_load_in_flight = None;
                self.timeline_row = None;
                self.caption_editing = false;
                self.caption_snapshot = None;
            }
            Err(e) => {
                self.replace_table(None);
                self.edit_mode = SubtitleEditMode::Off;
                eprintln!("本地字幕无法编辑：{e}");
                self.toast(format!("字幕已载入，但无法建立编辑表：{e}"));
            }
        }
    }

    /// 把字幕挂到当前播放的媒体上。
    /// 工作台生成的临时 ASS 只更新显示与刻度，任务表仍是唯一编辑来源。
    ///
    /// `from_workbench` 必须由调用方明确给出：工作台轮询时 `self.workbench` 被
    /// 临时 take 出去，这时候判 `workbench.is_none()` 会误判成「独立播放」，
    /// 把任务字幕当本地字幕建表——任务表被顶掉后就没有 job_id 了，
    /// 翻译按钮会一直提示「本地字幕没有工作台任务」。
    fn attach_subtitle(&mut self, path: &Path, from_workbench: bool) {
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
        // 画面文字跟着这份字幕走（本地字幕用同名 `.ocr.tsv`）
        self.rebind_ocr_notes();
        // 注意：函数要的是「当前有没有工作台任务」，不是 is_none()
        let has_wb = self.workbench.is_some();
        let install = should_install_local_table(from_workbench, has_wb);
        eprintln!(
            "挂字幕：from_workbench={from_workbench} workbench_some={has_wb} install_table={install} cues={}",
            self.subtitles.cues.len()
        );
        if install {
            self.install_local_table(path);
            // 模式由打开流程决定：切换新媒体会先收起，启动时则尊重上次偏好；
            // 不在这里强制关闭，避免把用户选择的时间线编辑模式冲掉。
            //
            // 但表建成了、模式还停在「关闭字幕编辑模式」的话，用户会以为字幕没挂上
            // （只有画面在显示字幕，编辑区一片空白）。带字幕打开就进列表编辑，
            // 真想关的人自然会再去设置里关。
            if self.edit_mode == SubtitleEditMode::Off && self.table.is_some() {
                self.set_edit_mode(SubtitleEditMode::Table);
            }
        }
        // sub-add 会自己选中新轨 = 把画面字幕又打开了，这里按总开关压一遍
        self.apply_sub_visible();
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

    /// 主窗口是不是真的最小化了。
    ///
    /// Windows 上以 `IsIconic` 为准：winit 的 `is_minimized()` 在
    /// WM_SIZE 刚到的过渡帧里可能还没同步，而最小化时的客户区尺寸又
    /// 不是 0×0（常见 160×28），不能靠尺寸猜。
    fn window_is_minimized(&self) -> bool {
        #[cfg(windows)]
        {
            let h = self.hwnd();
            if h != 0 {
                return unsafe { crate::win32::IsIconic(h as *mut std::ffi::c_void) };
            }
        }
        self.window
            .as_ref()
            .and_then(|w| w.is_minimized())
            .unwrap_or(false)
    }

    /// 已做完的任务按「文件」打开：源片 + 它保存到磁盘的那份字幕。
    ///
    /// 命中（包括源片或字幕已经不在磁盘上）都返回 true，调用方不再进任务库。
    /// 任务库只给没做完的过程兜底——已完成还从库里生成字幕，用户去文件夹里
    /// 找不到文件，就成了「字幕凭空出现」。
    pub(crate) fn try_open_done_job_as_files(&mut self, job_id: &str) -> bool {
        let (name, source, saved) = if let Some(j) = self.jobs.jobs.iter().find(|j| j.id == job_id) {
            // 只要字幕已经落在磁盘上、任务也不再自己写文件了，就按文件打开：
            // 转录完成后它就是那张同目录字幕表，不再另开一套「任务表」。
            // 仍在跑（pending/running/transcribing/translating）的才留在任务表里。
            let settled = !matches!(
                j.status.as_str(),
                "pending" | "running" | "transcribing" | "translating"
            );
            if !settled || j.source_path.is_empty() || j.saved_path.is_empty() {
                return false;
            }
            (
                j.source_name.clone(),
                PathBuf::from(&j.source_path),
                j.saved_path.clone(),
            )
        } else {
            // 列表还没刷新过：直接问后端这一条
            let Some(p) = job_state(&self.backend, job_id) else {
                return false;
            };
            if p.unfinished {
                return false;
            }
            // 没有落盘字幕的任务不该按文件打开：那就是「任务表」还该管的事
            if p.saved.is_none() {
                return false;
            }
            let Some(src) = p.source else {
                return false;
            };
            let name = src
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let saved = p
                .saved
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            (name, src, saved)
        };
        let sub = (!saved.is_empty() && Path::new(&saved).is_file()).then(|| PathBuf::from(&saved));
        if sub.is_none() && !saved.is_empty() {
            self.toast(format!(
                "字幕文件已不在 {saved}；任务库里还有这份字幕，可重新导出"
            ));
        }
        if !source.is_file() {
            self.toast(format!("源视频不在：{}", source.display()));
            return true;
        }
        let label = if name.is_empty() {
            source.display().to_string()
        } else {
            name
        };
        match self.open_media(source, sub) {
            Ok(true) => {
                self.jobs.show_new = false;
                self.jobs.notice = Some(format!("已打开 {label}"));
                self.jobs.request_refresh(&self.backend, true);
            }
            Ok(false) => {}
            Err(e) => self.toast(format!("打开失败：{e}")),
        }
        true
    }

    /// 在任务中心打开一个历史/运行中的任务。
    fn open_job_by_id(&mut self, job_id: &str) {
        if self.try_open_done_job_as_files(job_id) {
            return;
        }
        let mut args = json::Value::object();
        args.set("job_id", json::Value::from(job_id));
        match caps::run(self, "set_workbench_job", &args) {
            Ok(_) => {
                self.jobs.show_new = false;
                self.jobs.notice = Some(format!("已打开任务 {job_id}"));
                self.jobs.request_refresh(&self.backend, true);
            }
            Err(e) => {
                self.jobs.error = Some(e.clone());
                self.toast(format!("打开任务失败：{e}"));
            }
        }
    }

    /// 解除任务绑定但不删除历史；优先播放该任务的本地源文件。
    fn close_current_job(&mut self) {
        let source = self
            .jobs
            .jobs
            .iter()
            .find(|j| Some(j.id.as_str()) == self.workbench.as_ref().map(|w| w.job_id()))
            .and_then(|j| {
                if !j.source_path.is_empty() && Path::new(&j.source_path).is_file() {
                    Some(PathBuf::from(&j.source_path))
                } else {
                    None
                }
            });
        if source.is_some() {
            match self.open_media(
                source.clone().unwrap_or_default(),
                None,
            ) {
                Ok(true) => {
                    self.jobs.notice = Some("已关闭当前任务；历史记录仍保留".to_string());
                }
                Ok(false) => {}
                Err(e) => self.jobs.error = Some(e),
            }
            return;
        }
        match self.prepare_switch(PendingSwitch::CloseJob { source: None }) {
            Ok(true) => self.finish_close_job(None),
            Ok(false) => {}
            Err(e) => self.jobs.error = Some(format!("字幕尚未保存：{e}")),
        }
    }

    fn finish_close_job(&mut self, source: Option<PathBuf>) {
        if let Some(path) = source {
            if let Err(e) = self.open_media_now(path.clone(), None) {
                self.jobs.error = Some(e);
                return;
            }
            self.sync_playlist_current(&path, None);
        } else {
            self.clear_workbench_binding();
            self.media = PathBuf::new();
            self.position_key = String::new();
            self.player.as_mut().map(|p| p.pause());
        }
        self.jobs.notice = Some("已关闭当前任务；历史记录仍保留".to_string());
    }

    /// 切换工作台任务。返回 true 表示正在等待旧表保存，false 表示已立即执行。
    fn switch_workbench(&mut self, job_id: &str) -> Result<bool, String> {
        if !self.prepare_switch(PendingSwitch::Workbench(job_id.to_string()))? {
            return Ok(true);
        }
        self.switch_workbench_now(job_id)?;
        Ok(false)
    }

    fn switch_workbench_now(&mut self, job_id: &str) -> Result<(), String> {
        // 屏幕上的片子若是本地文件，它那份本地表属于别的媒体：
        // 带进任务里会跟任务表打架，后面 load_table 会换成任务自己的一份。
        if self.table.as_ref().map(|t| t.local).unwrap_or(false) {
            self.replace_table(None);
            self.table_load_in_flight = None;
        }
        self.exit_music_view_for_media();
        let ep = self.backend.clone();
        let mut wb = workbench::Workbench::new(ep, job_id);
        wb.set_mode(&self.sub_display);
        let url = wb.media_url();
        let p = self
            .player
            .as_mut()
            .ok_or_else(|| "播放器还没准备好".to_string())?;
        p.open_url(&url)
            .map_err(|e| format!("切换任务失败：{e:#}"))?;
        self.workbench = Some(wb);
        self.workbench_generation = self.workbench_generation.wrapping_add(1);
        self.offset_pending = None;
        self.offset_in_flight = None;
        self.offset_failures = 0;
        self.offset_edit_at = None;
        crate::save_last_job(
            job_id,
            &format!("{}:{}", self.backend.host, self.backend.port),
        );
        self.media = PathBuf::from(url);
        self.position_key = positions::job_key(job_id);
        self.playlist.clear_current();
        self.media_loaded = false;
        self.pending_subtitle = None;
        self.subtitle = None;
        self.subtitles = Subtitles::default();
        // 画面文字换到这份任务自己的（任务没有字幕文件，钥匙是 task id）
        self.rebind_ocr_notes();
        self.has_video = true;
        self.audio_misses = 0;
        self.title = format!("SubPlayer — 工作台 {job_id}");
        if let Some(w) = self.window.as_ref() {
            let _ = w.set_title(&self.title);
        }
        self.load_table(job_id);
        Ok(())
    }

    /// 接收任务中心后台结果，并把新创建的第一个任务挂到播放器。
    fn poll_jobs(&mut self) {
        let events = self.jobs.poll();
        for event in events {
            match event {
                jobs::Event::Refreshed => {}
                jobs::Event::Created { ids, failures } => {
                    self.jobs.show_new = false;
                    self.jobs.form.paths.clear();
                    if !failures.is_empty() {
                        // 保留失败路径，便于用户修正后重试；成功项已从表单移除。
                        self.jobs.form.paths = failures.into_iter().map(|(path, _)| path).collect();
                    }
                    self.jobs.request_refresh(&self.backend, true);
                    if let Some(job_id) = ids.first() {
                        // 建好就进编辑：右栏让给字幕列表，
                        // 转录一跑起来就能看到逐句生成、随手改。
                        self.force_table_mode = true;
                        self.open_job_by_id(job_id);
                    }
                }
                jobs::Event::ActionDone { job_id, action, result } => {
                    match result {
                        Ok(_) => {
                            if action == "delete" {
                                // 删掉的正是正在编辑的任务：先解绑，
                                // 否则工作台轮询会一直打 404、表还挂着已删的 id
                                let was_current = self.workbench.as_ref().map(|w| w.job_id())
                                    == Some(job_id.as_str());
                                // 解绑前记下这个任务的源文件：删完得把播放器切回本地文件，
                                // 否则媒体还停在任务流 URL 上，「当前播放文件」就没了，
                                // 新建转录会提示「没有在播放的本地文件」。
                                let source = if was_current {
                                    self.jobs
                                        .jobs
                                        .iter()
                                        .find(|j| j.id == job_id)
                                        .map(|j| j.source_path.clone())
                                        .filter(|p| !p.is_empty() && Path::new(p).is_file())
                                } else {
                                    None
                                };
                                if was_current {
                                    self.clear_workbench_binding();
                                    match source {
                                        Some(path) => {
                                            match self.open_media(PathBuf::from(&path), None) {
                                                Ok(_) => {}
                                                Err(e) => {
                                                    eprintln!("删除任务后切回本地文件失败：{e}");
                                                    self.reset_media_after_job_gone();
                                                }
                                            }
                                        }
                                        None => self.reset_media_after_job_gone(),
                                    }
                                }
                                self.jobs.notice = Some(format!("任务 {job_id} 已删除"));
                                self.toast(format!("任务 {job_id} 已删除"));
                            } else {
                                self.jobs.notice = Some(format!("任务 {job_id} 的{action}请求已处理"));
                            }
                        }
                        Err(e) => {
                            self.jobs.error = Some(e.clone());
                            self.toast(format!("任务操作失败：{e}"));
                        }
                    }
                    if action == "resume" && self.workbench.as_ref().map(|w| w.job_id()) == Some(job_id.as_str()) {
                        self.wb_status.clear();
                    }
                    self.jobs.request_refresh(&self.backend, true);
                }
            }
        }
    }

    /// 后台载入一个任务的字幕表（切换任务/启动时调用）。
    /// 不在 UI 线程等待后端；迟到的旧任务响应会被丢弃。
    fn load_table(&mut self, job_id: &str) {
        // 旧表已由调用方确认保存；任何“保存后翻译/导出”都不能跨任务触发。
        if self.pending_after_save.as_ref().is_some_and(|p| p.job_id() != job_id) {
            self.pending_after_save = None;
        }
        self.replace_table(None);
        self.edit_mode = SubtitleEditMode::Off;
        self.timeline_row = None;
        self.timeline_view_start = 0.0;
        self.timeline_view_span = 0.0;
        self.caption_editing = false;
        self.caption_snapshot = None;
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
                    // 每个任务保留自己的保存选择，不能用后来改过的全局偏好覆盖。
                    // 旧后端/旧任务缺字段时才回落全局默认。
                    let listed = self.jobs.jobs.iter().find(|j| j.id == t.job_id);
                    let (save_kind, save_fmt) = job_save_choice(listed, &self.prefs);
                    t.save_kind = save_kind;
                    t.save_fmt = save_fmt;
                    eprintln!("字幕表已载入：{} 句（{}）", t.rows.len(), t.status);
                    self.replace_table(Some(t));
                    let preferred = self.prefs.get_or("edit_mode", "table");
                    let mode = if self.force_table_mode {
                        // 刚建好的任务：直接进「列表编辑字幕」，右侧就是那张表
                        self.force_table_mode = false;
                        SubtitleEditMode::Table
                    } else {
                        match preferred {
                            "timeline" => SubtitleEditMode::Timeline,
                            "off" => SubtitleEditMode::Off,
                            _ => SubtitleEditMode::Table,
                        }
                    };
                    // 走统一入口：右栏「一次只容一栏」的互斥在这里面。
                    // 以前是直接改字段，从播放列表右键「转录」把任务表载进来之后，
                    // 播放列表还开着，两栏就并排挤在一起了。
                    self.set_edit_mode(mode);
                    self.caption_editing = false;
                }
                Err(e) => {
                    // 载不到表不该影响播放：下一轮状态变化会允许重试。
                    eprintln!("载入字幕表失败：{e}");
                    self.replace_table(None);
                    self.edit_mode = SubtitleEditMode::Off;
        self.timeline_row = None;
        self.timeline_view_start = 0.0;
        self.timeline_view_span = 0.0;
        self.caption_editing = false;
        self.caption_snapshot = None;
                }
            }
        }
    }

    /// 确保最新编辑已进入后台保存；返回 false 表示需等保存结果或不能保存。
    fn ensure_saved_then(&mut self, pending: PendingAfterSave) -> bool {
        let Some(t) = self.table.as_mut() else { return false };
        if t.local || t.job_id != pending.job_id() {
            self.toast("字幕任务已切换，取消这次保存后操作");
            return false;
        }
        if let Some(existing) = self.pending_after_save.as_ref() {
            if existing.job_id() != pending.job_id() {
                self.pending_after_save = None;
            } else if existing.kind() != pending.kind() {
                self.toast("已有一个“保存后继续”操作在等待，请先完成它");
                return false;
            }
        }
        if t.saving {
            self.pending_after_save = Some(pending);
            self.toast("字幕保存完成后继续");
            return false;
        }
        if !t.dirty {
            return true;
        }
        if !t.editable() {
            self.toast("任务正在运行，字幕修改暂时无法写回");
            return false;
        }
        let ep = self.backend.clone();
        t.request_save(&ep);
        if t.saving {
            self.pending_after_save = Some(pending);
            self.toast("字幕保存完成后继续");
            false
        } else {
            self.pending_after_save = None;
            self.toast("改动没存上，操作未提交；请点“重试保存”");
            false
        }
    }

    /// 提交翻译：先确保改动已保存；保存仍在途中时等后台结果，不阻塞 UI。
    fn submit_translate(&mut self, lang: String) {
        let Some((job_id, local, editable, empty)) = self
            .table
            .as_ref()
            .map(|t| (t.job_id.clone(), t.local, t.editable(), t.rows.is_empty()))
        else {
            return;
        };
        if local {
            // 本地字幕没有任务 id，走 /api/translate 直接翻原文
            self.start_local_translate(lang);
            return;
        }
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
        let pending = PendingAfterSave::Translate { job_id: job_id.clone(), lang: lang.clone() };
        if self.ensure_saved_then(pending) {
            self.run_translate_now(&job_id, &lang);
        }
    }

    /// 本地字幕翻译：没有任务 id，把原文直接发给 /api/translate，
    /// 后台线程等结果（长片要翻几分钟），回来再写进表、自动落盘。
    fn start_local_translate(&mut self, lang: String) {
        if self.local_translate_lang.is_some() {
            self.toast("本地字幕正在翻译，等这一轮跑完");
            return;
        }
        let Some(t) = self.table.as_ref() else {
            return;
        };
        if !t.editable() {
            self.toast("字幕正被别的流程占用，稍后再试");
            return;
        }
        let lines: Vec<String> = t.rows.iter().map(|r| r.text.clone()).collect();
        if lines.is_empty() {
            self.toast("还没有字幕，没法翻译");
            return;
        }
        if lines.iter().all(|l| l.trim().is_empty()) {
            self.toast("表里没有原文，没法翻译");
            return;
        }
        if let Some(t) = self.table.as_mut() {
            t.target_lang = lang.clone();
        }
        let total = lines.len();
        let ep = self.backend.clone();
        let tx = self.local_translate_tx.clone();
        let generation = self.table_generation;
        self.local_translate_request = self.local_translate_request.wrapping_add(1);
        let request = self.local_translate_request;
        self.local_translate_lang = Some(lang.clone());
        self.local_translate_done = 0;
        self.local_translate_total = total;
        self.toast(format!("正在翻译本地字幕（{lang}）：0/{total}"));
        // 术语表跟着当前媒体走：同目录 <同名>.glossary.tsv 由后端就近读
        let src_path = self.current_media_path().unwrap_or_default();
        // 分批送翻译：后端 /api/translate 是整批同步的，一次送 39 句要等几十秒
        // 才有一点反馈。按 8 句一批，译一批就写回一批，顶栏能看到 8/39 往前走。
        std::thread::spawn(move || {
            const CHUNK: usize = 8;
            let mut done = 0usize;
            for (i, part) in lines.chunks(CHUNK).enumerate() {
                let start = i * CHUNK;
                let mut body = json::Value::object();
                body.set(
                    "lines",
                    json::Value::Arr(part.iter().cloned().map(json::Value::from).collect()),
                );
                body.set("target_lang", json::Value::from(lang.clone()));
                body.set("source_path", json::Value::from(src_path.clone()));
                match translate_local_text(&ep, &body.to_json()) {
                    Ok(mut v) => {
                        v.truncate(part.len());
                        done += part.len();
                        let _ = tx.send(LocalTranslateResult {
                            request,
                            generation,
                            start,
                            done,
                            total,
                            result: Ok(v),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(LocalTranslateResult {
                            request,
                            generation,
                            start,
                            done,
                            total,
                            result: Err(e),
                        });
                        return;
                    }
                }
            }
        });
    }

    /// 收本地字幕的翻译结果：句数必须一一对应，对不上整批丢弃。
    fn poll_backend_startup(&mut self) {
        while let Ok(startup) = self.backend_ready_rx.try_recv() {
            match (startup.owned, self._owned_backend.take()) {
                // 已经握着一个后端句柄，又来一个：千万别让旧句柄在这里析构——
                // OwnedBackend 的 Drop 会 taskkill 整棵进程树，等于把刚起来的
                // 后端又杀掉（真发生过：连着两条启动消息，后端活不过第一帧）。
                (Some(new), Some(old)) => {
                    std::mem::forget(old);
                    self._owned_backend = Some(new);
                }
                (Some(new), None) => self._owned_backend = Some(new),
                (None, old) => self._owned_backend = old,
            }
            if let Some(error) = startup.error {
                // 开窗前的同步启动已兜住常见情况；走到这里说明重试也没成，
                // 只在状态区留一句弱提示，不再弹一个红叉样的 toast。
                self.toast(backend_hint(&error));
                self.jobs.error = Some(backend_hint(&error));
                continue;
            }
            self.startup_restore_job = None;
            if let Some(job_id) = startup.restore_job {
                if self.workbench.is_none() && self.media.as_os_str().is_empty() {
                    if let Err(e) = self.switch_workbench_now(&job_id) {
                        self.toast(format!("恢复上次任务失败：{e}"));
                    }
                }
            } else if let Some(media) = startup.restore_media {
                // 上次的任务已经干完了：回到那份片子本身，字幕只认磁盘上的文件。
                if self.workbench.is_none()
                    && self.media.as_os_str().is_empty()
                    && media.is_file()
                {
                    if let Err(e) = self.open_media(media, startup.restore_subtitle) {
                        self.toast(format!("打开上次的片子失败：{e}"));
                    }
                }
            }
            self.jobs.request_refresh(&self.backend, true);
        }
    }

    fn poll_local_translate(&mut self) {
        while let Ok(result) = self.local_translate_rx.try_recv() {
            if result.request != self.local_translate_request
                || result.generation != self.table_generation
            {
                // 用户已经切换任务、媒体或字幕表。旧译文即使句数相同，
                // 也绝不能写进当前表；它也不应结束新一轮翻译的等待状态。
                continue;
            }
            match result.result {
                Ok(texts) => {
                    let rows = self.table.as_ref().map(|t| t.rows.len()).unwrap_or(0);
                    if rows == 0 {
                        self.local_translate_lang = None;
                        self.toast("字幕表已经关了，译文丢弃");
                        continue;
                    }
                    if result.start + texts.len() > rows {
                        self.local_translate_lang = None;
                        self.local_translate_done = 0;
                        self.local_translate_total = 0;
                        self.toast("译文句数和表对不上，整批丢弃；请重试");
                        continue;
                    }
                    if let Some(t) = self.table.as_mut() {
                        t.apply_translations_at(result.start, &texts);
                    }
                    self.local_translate_done = result.done;
                    self.local_translate_total = result.total;
                    if result.done >= result.total {
                        self.local_translate_lang = None;
                        self.toast(format!(
                            "本地字幕翻译完成（{} 句），已写回文件",
                            result.total
                        ));
                    } else {
                        self.toast(format!(
                            "正在翻译本地字幕：{}/{}",
                            result.done, result.total
                        ));
                    }
                }
                Err(e) => {
                    self.local_translate_lang = None;
                    self.local_translate_done = 0;
                    self.local_translate_total = 0;
                    self.toast(format!("本地字幕翻译失败：{e}"));
                }
            }
        }
    }

    fn run_translate_now(&mut self, job_id: &str, lang: &str) {
        if self.workbench.as_ref().map(|w| w.job_id()) != Some(job_id) {
            self.toast("任务已切换，已取消这次翻译提交");
            return;
        }
        let listed = self.jobs.jobs.iter().find(|j| j.id == job_id);
        let auto_save = listed.map(|j| j.auto_save).unwrap_or(true);
        // 工具栏里本次选择优先于列表中的旧值。
        let (save_kind, save_fmt) = self
            .table
            .as_ref()
            .filter(|t| t.job_id == job_id)
            .map(|t| (t.save_kind.clone(), t.save_fmt.clone()))
            .or_else(|| listed.map(|j| (j.save_kind.clone(), j.save_fmt.clone())))
            .unwrap_or(("bilingual".into(), "ass".into()));
        if self.job_mutation_in_flight {
            self.toast("上一个翻译/保存请求还在进行，请稍候");
            return;
        }
        let args = translate_request_body(job_id, lang, auto_save, &save_kind, &save_fmt);
        let ep = self.backend.clone();
        let tx = self.job_mutation_tx.clone();
        let id = job_id.to_string();
        self.job_mutation_in_flight = true;
        std::thread::spawn(move || {
            let body = args.to_json();
            let result = http::post_json(&ep, &format!("/api/jobs/{id}/translate"), &body, Duration::from_secs(30))
                .map_err(|e| format!("请求失败：{e}"))
                .and_then(|r| if r.is_ok() { Ok(String::new()) } else { Err(jobs::api_error(&r)) });
            let _ = tx.send(JobMutationResult { kind: "translate", result });
        });
        self.toast("正在提交翻译…");
    }

    fn poll_job_mutations(&mut self) {
        while let Ok(msg) = self.job_mutation_rx.try_recv() {
            if matches!(msg.kind, "translate") {
                self.job_mutation_in_flight = false;
            }
            match (msg.kind, msg.result) {
                ("translate", Ok(_)) => self.toast("已提交翻译，进度看顶栏"),
                ("translate", Err(e)) => self.toast(format!("提交翻译失败：{e}")),
                _ => {}
            }
        }
    }

    /// 后台保存成功后续跑翻译/导出；失败时保留待操作提示，不丢弃 dirty 表。
    fn resume_after_save(&mut self, saved_job: &str, ok: bool) {
        let Some(pending) = self.pending_after_save.clone() else { return };
        let matches = match &pending {
            PendingAfterSave::Translate { job_id, .. } => job_id == saved_job,
            PendingAfterSave::ExportAs { job_id, .. } => job_id == saved_job,
        };
        if !matches {
            return;
        }
        if !ok {
            self.pending_after_save = None;
            self.toast("字幕尚未保存成功，请重试保存后再操作");
            return;
        }
        self.pending_after_save = None;
        match pending {
            PendingAfterSave::Translate { job_id, lang } => self.run_translate_now(&job_id, &lang),
            PendingAfterSave::ExportAs { job_id, kind, fmt, path } => {
                self.spawn_export(job_id, kind, fmt, path);
            }
        }
    }

    /// 把「画面字幕显示」推到 mpv。`sub-add` / `sub-reload` 之后 mpv 会自动选中
    /// 新字幕轨（相当于把 visibility 又打开），所以每次挂/换字幕都得再压一遍。
    fn apply_sub_visible(&mut self) {
        if let Some(p) = self.player.as_mut() {
            let _ = p.set_sub_visible(self.sub_visible);
        }
    }

    fn set_subtitle_offset(&mut self, offset: f64) {
        let offset = normalize_subtitle_offset(offset);
        // 本地字幕也走同一个偏移控件，但语义是「真平移」：
        // 直接把每一句的时间改了、写回字幕文件，可撤销。
        // 任务表则是行不动、偏移动到后端 job 上（换算时生效）。
        if let Some(t) = self.table.as_mut().filter(|t| t.local) {
            let delta = offset - t.sub_offset;
            if t.shift_all(delta) {
                t.sub_offset = offset;
                t.note_time_edit();
            }
            return;
        }
        let Some(job_id) = self.table.as_ref().filter(|t| !t.local).map(|t| t.job_id.clone()) else {
            return;
        };
        if let Some(t) = self.table.as_mut() {
            if t.job_id == job_id {
                t.sub_offset = offset;
            }
        }
        self.offset_edit_at = Some(Instant::now());
        self.offset_pending = Some((job_id, offset));
    }

    fn poll_offset_save(&mut self) {
        while let Ok((generation, job_id, offset, result)) = self.offset_rx.try_recv() {
            if generation != self.workbench_generation
                || self.workbench.as_ref().map(|w| w.job_id()) != Some(job_id.as_str())
                || self.offset_in_flight.as_ref() != Some(&(job_id.clone(), offset))
            {
                continue;
            }
            self.offset_in_flight = None;
            match result {
                Ok(()) => {
                    self.offset_failures = 0;
                    // 若请求期间用户又拖动了，pending 会保留新值并继续提交。
                    if self.offset_pending.as_ref() == Some(&(job_id, offset)) {
                        self.offset_pending = None;
                        self.offset_edit_at = None;
                    }
                    if let Some(wb) = self.workbench.as_mut() {
                        wb.force_poll();
                    }
                }
                Err(e) => {
                    self.offset_failures += 1;
                    if self.offset_failures <= 3 {
                        self.offset_edit_at = Some(Instant::now());
                        self.toast(format!("字幕偏移保存失败，将重试：{e}"));
                    } else {
                        self.offset_pending = None;
                        self.offset_edit_at = None;
                        self.toast(format!("字幕偏移保存失败，已停止重试：{e}"));
                    }
                }
            }
        }
        if self.offset_in_flight.is_some() {
            return;
        }
        let Some((job_id, offset)) = self.offset_pending.clone() else { return };
        let stable = self.offset_edit_at.map(|t| t.elapsed() >= Duration::from_millis(350)).unwrap_or(false);
        if !stable {
            return;
        }
        let ep = self.backend.clone();
        let tx = self.offset_tx.clone();
        let generation = self.workbench_generation;
        self.offset_in_flight = Some((job_id.clone(), offset));
        std::thread::spawn(move || {
            let mut body = json::Value::object();
            body.set("offset", json::Value::from(offset));
            let result = http::post_json(
                &ep,
                &format!("/api/jobs/{job_id}/offset"),
                &body.to_json(),
                Duration::from_secs(15),
            );
            let result = match result {
                Ok(resp) if resp.is_ok() => Ok(()),
                Ok(resp) => Err(jobs::api_error(&resp)),
                Err(e) => Err(e),
            };
            let _ = tx.send((generation, job_id, offset, result));
        });
    }

    /// 导出当前字幕到用户选择的本机路径。
    ///
    /// 两种表共用这一个入口：任务表让后端按格式生成，本地表直接在内存里
    /// 按目标扩展名写一份副本。都是「导出」，不改原文件。
    fn export_subtitle_as(&mut self) {
        let Some((job_id, local, empty, fmt, kind, source_name)) = self.table.as_ref().map(|t| {
            (
                t.job_id.clone(),
                t.local,
                t.rows.is_empty(),
                t.save_fmt.clone(),
                t.save_kind.clone(),
                self.wb_source.clone(),
            )
        }) else { return };
        if empty {
            self.toast("还没有字幕，没东西可导出");
            return;
        }
        if local {
            let stem = self
                .table
                .as_ref()
                .and_then(|t| t.local_path.as_ref())
                .and_then(|p| p.file_stem())
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "字幕".to_string());
            let ext = table::fmt_ext(&fmt);
            let default_name = format!("{stem}.{ext}");
            let Some(path) = dialog::save_subtitle_as(self.hwnd(), "导出字幕", &default_name, &fmt)
            else {
                return;
            };
            let Some(file_fmt) =
                path.extension().and_then(|e| e.to_str()).and_then(table::fmt_from_extension)
            else {
                self.toast("不支持这个字幕扩展名；请使用 ass / srt / vtt / ttml / json / md");
                return;
            };
            if !matches!(file_fmt, "ass" | "ssa" | "srt" | "vtt") {
                self.toast("本地字幕导出暂支持 ass / srt / vtt");
                return;
            }
            self.prefs.set("save_fmt", file_fmt);
            self.prefs.save();
            // 画面文字轨并进导出的同一个文件。导出的要是当前这份字幕本身就不并：
            // mpv 正渲染着它，播放器里再叠一层会同一句显示两遍。
            let same_as_loaded = self
                .table
                .as_ref()
                .and_then(|t| t.local_path.as_ref())
                .map(|p| same_path(p, &path))
                .unwrap_or(false);
            let notes: &[ocr::Note] = if same_as_loaded { &[] } else { &self.ocr_notes };
            match self.table.as_ref().map(|t| t.export_to(&path, notes)) {
                Some(Ok(wrote)) => {
                    let total = self.ocr_notes.len();
                    let mut msg = format!("已导出到 {}", path.display());
                    if total > 0 {
                        if same_as_loaded {
                            msg.push_str(" · 导出的就是当前字幕文件，画面文字轨没并进去（会显示两遍）");
                        } else if wrote == 0 && !matches!(file_fmt, "ass" | "ssa") {
                            msg.push_str(&format!(
                                " · {file_fmt} 带不了位置，画面文字轨 {total} 条没写进去"
                            ));
                        } else if wrote < total {
                            msg.push_str(&format!(
                                " · 画面文字轨并进去 {wrote} 条（{} 条还没译文）",
                                total - wrote
                            ));
                        } else {
                            msg.push_str(&format!(" · 画面文字轨 {wrote} 条并进同一个文件"));
                        }
                    }
                    self.toast(msg);
                }
                Some(Err(e)) => self.toast(format!("导出失败：{e}")),
                None => {}
            }
            return;
        }
        let stem = Path::new(&source_name).file_stem().unwrap_or_default().to_string_lossy().to_string();
        let stem = if stem.is_empty() { job_id.clone() } else { stem };
        let suffix = match kind.as_str() { "source" => ".src", "target" => ".tgt", _ => ".zh" };
        let ext = table::fmt_ext(&fmt);
        let default_name = format!("{stem}{suffix}.{ext}");
        let Some(path) = dialog::save_subtitle_as(self.hwnd(), "导出字幕", &default_name, &fmt) else { return };
        // 用户可能在系统对话框里直接改扩展名：以最终文件名为准。
        let Some(file_fmt) = path.extension().and_then(|e| e.to_str()).and_then(table::fmt_from_extension) else {
            self.toast("不支持这个字幕扩展名；请使用 ass / srt / vtt / ttml / json / md");
            return;
        };
        let fmt = file_fmt.to_string();
        if self.table.as_mut().filter(|t| t.job_id == job_id).is_some() {
            self.table.as_mut().unwrap().save_fmt = fmt.clone();
        }
        self.prefs.set("save_fmt", &fmt);
        self.prefs.set("save_kind", &kind);
        self.prefs.save();
        let pending = PendingAfterSave::ExportAs { job_id: job_id.clone(), kind: kind.clone(), fmt: fmt.clone(), path: path.clone() };
        if self.ensure_saved_then(pending) {
            self.spawn_export(job_id, kind, fmt, path);
        }
    }

    fn spawn_export(&mut self, job_id: String, kind: String, fmt: String, path: PathBuf) {
        let ep = self.backend.clone();
        let tx = self.export_tx.clone();
        // 画面文字轨跟着一起走：后端只管对白，这一轨由播放器并进同一个文件
        let notes = self.ocr_notes.clone();
        let req = {
            let mut v = json::Value::object();
            v.set("kind", json::Value::from(kind));
            v.set("fmt", json::Value::from(fmt));
            v.to_json()
        };
        std::thread::spawn(move || {
            let result = http::post_json(
                &ep,
                &format!("/api/jobs/{job_id}/export"),
                &req,
                Duration::from_secs(30),
            );
            let outcome = match result {
                Ok(resp) if resp.is_ok() => {
                    if let Err(e) = std::fs::write(&path, &resp.body) {
                        Err(format!("写入 {} 失败：{e}", path.display()))
                    } else {
                        // 只有 ASS 带得了位置；SRT/VTT 这一轨写不进去
                        let ext = path
                            .extension()
                            .map(|e| e.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default();
                        if matches!(ext.as_str(), "ass" | "ssa") {
                            if let Ok(text) = std::fs::read_to_string(&path) {
                                let (out, _) = table::merge_notes_into_ass(&text, &notes);
                                let _ = std::fs::write(&path, out);
                            }
                        }
                        Ok(path)
                    }
                }
                Ok(resp) => Err(jobs::api_error(&resp)),
                Err(e) => Err(format!("导出失败：{e}")),
            };
            let _ = tx.send(outcome);
        });
        self.toast("正在导出字幕…");
    }

    fn poll_exports(&mut self) {
        while let Ok(result) = self.export_rx.try_recv() {
            match result {
                Ok(path) => {
                    self.toast(format!("已导出到 {}", path.display()));
                }
                Err(e) => self.toast(e),
            }
        }
    }

    /// 打开帮助：把内置的说明书写成 HTML，再用系统默认浏览器打开。
    ///
    /// 文档跟着语言走：中文系统给中文版，其它一律英文版（帮助里提到的菜单项
    /// 名字要和界面对得上，混着语言更看不懂）。
    fn open_help(&mut self) {
        let (name, raw) = if crate::i18n::current() == "zh" {
            ("SubPlayer-帮助.html", crate::help::HELP_ZH)
        } else {
            ("SubPlayer-help.html", crate::help::HELP_EN)
        };
        // 帮助里的版本号和「关于」页同源：都用编译时刻，别写死成 0.1.0
        let body = raw.replace("{{VERSION}}", env!("SUBPLAYER_BUILD"));
        let dir = crate::appenv::config_dir().join("help");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.toast(format!("无法创建帮助目录：{e}"));
            return;
        }
        let path = dir.join(name);
        if let Err(e) = std::fs::write(&path, body) {
            self.toast(format!("无法写入帮助文档：{e}"));
            return;
        }
        let arg = path.to_string_lossy().to_string();
        let result = std::process::Command::new("cmd")
            .args(["/C", "start", "", &arg])
            .spawn();
        match result {
            Ok(_) => self.toast(crate::i18n::tr("已打开帮助文档")),
            Err(e) => self.toast(format!("无法打开浏览器：{e}")),
        }
    }

    /// 关于页的信息行（标签都走 i18n，值保持官方写法）
    ///
    /// 分组：0 应用（版本 / 构建时间 / 作者 / 电子邮件 / QQ群）、
    /// 1 技术栈（内核 / 界面 / 转录 / 翻译 / 后端 / 代码库）、
    /// 2 服务（在线播放器；「网络中转」开关行由浮窗单独画在服务组末尾）。
    fn about_rows(&self) -> Vec<settings_float::AboutRow> {
        use settings_float::AboutRow;
        let t = crate::i18n::tr;
        // 在线数放在这里而不是顶栏：首发阶段人还少，天天看着一个 1 没意义，
        // 想查的时候在关于页看一眼就够。未接网时把话说明白，别让人以为"就我一个"。
        let ys = self.yao.snapshot();
        let online = if !ys.ready {
            "—".to_string()
        } else if ys.lan > 0 {
            // 同网段发现的台数单独标出来：只写总数的话，"2 · 未接入网络"
            // 看着像统计出错，用户不知道多出来的那台是从局域网来的
            format!("{}（{} {}）", ys.online, t("局域网"), ys.lan)
        } else if ys.linked {
            ys.online.to_string()
        } else {
            format!("{} · {}", ys.online, t("未接入网络"))
        };
        // 版本按 Cargo.toml 走，构建时间单独一行（编译时刻，精确到分钟就够）
        let version = env!("CARGO_PKG_VERSION").to_string();
        let build = env!("SUBPLAYER_BUILD");
        let build_short = if build.len() >= 16 {
            build[..16].to_string()
        } else {
            build.to_string()
        };
        let row = |group: u8, label: &str, value: String, copy: bool| AboutRow {
            group,
            label: label.to_string(),
            value,
            copy,
        };
        // 中转状态（2026-12-08）：不再当关于页的普通信息行——它是个开关，
        // 由 settings_float 的关于页画成可点行（实验项，没有公网落点前
        // 只在本网段有实际作用），这里只留在线数这类纯读信息。
        vec![
            row(0, t("版本"), version, true),
            row(0, t("构建时间"), build_short, false),
            row(0, t("作者"), "Phrixus".to_string(), false),
            row(0, t("电子邮件"), "hatm1860f@163.com".to_string(), true),
            row(0, t("QQ群"), "779839319".to_string(), true),
            row(1, t("内核"), "libmpv (mpv)".to_string(), false),
            row(1, t("界面"), "egui 0.38 · winit · glutin".to_string(), false),
            row(1, t("转录"), "Qwen3-ASR / Whisper".to_string(), false),
            // 翻译权重是可切的，别写死成一个型号——切到 9B 还显示 Hy-MT3 会让人以为没生效
            row(
                1,
                t("翻译"),
                self.models
                    .as_ref()
                    .and_then(|c| {
                        let cur = c.current(models::Kind::Mt);
                        c.list(models::Kind::Mt)
                            .iter()
                            .find(|x| x.key == cur)
                            .map(|x| x.dir.rsplit('/').next().unwrap_or("").to_string())
                    })
                    .filter(|d| !d.is_empty())
                    .map(|d| format!("{d} GGUF (llama.cpp)"))
                    .unwrap_or_else(|| "GGUF (llama.cpp)".to_string()),
                false,
            ),
            row(1, t("后端"), "FastAPI + uvicorn".to_string(), false),
            row(1, t("代码库"), "Rust · egui · libmpv".to_string(), false),
            row(2, t("在线播放器"), online, false),
        ]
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
        if self.video_mode == VideoMode::RenderApi {
            self.need_video_restore = false;
        }
        self.force_video_redraw = false;

        let Some(texture_id) = gui.video.texture_id() else {
            return None;
        };

        Some(VideoImage { texture_id })
    }

    /// 拖放进来的文件：视频/音频进播放列表，字幕跟着媒体走
    /// 「当前在播的文件」本地路径。新建转录就转录它，不再单独挑文件。
    ///
    /// 直播（m3u8 流）和工作台任务（媒体来自后端 URL）都没有可转录的本地
    /// 文件，一律返回 None——这时候「开始转录」按钮是灰的。
    fn current_media_path(&self) -> Option<String> {
        if self.live.is_some() || self.workbench.is_some() {
            return None;
        }
        let p = self.media.clone();
        if p.as_os_str().is_empty() || !p.is_file() {
            return None;
        }
        Some(p.to_string_lossy().into_owned())
    }

    fn handle_dropped(&mut self, files: &[PathBuf]) {
        let mut media = Vec::new();
        for f in files {
            // 文件夹：展开一层的音视频。不递归——拖一个盘符进来把整机扫一遍
            // 不是用户想要的结果，也会让 UI 卡住好几秒
            if f.is_dir() {
                match collect_folder_media(f, DROP_FOLDER_LIMIT) {
                    Ok((list, extra)) => {
                        if list.is_empty() {
                            self.toast("这个文件夹里没有可播放的音视频");
                        } else if extra > 0 {
                            self.toast(format!(
                                "文件夹里共 {} 个媒体，先加入前 {} 个",
                                list.len() + extra,
                                list.len()
                            ));
                        }
                        media.extend(list);
                    }
                    Err(e) => self.toast(e),
                }
                continue;
            }
            match classify_media(f) {
                MediaKind::Video | MediaKind::Audio => media.push(f.clone()),
                MediaKind::Subtitle => match self.load_external_subtitle(f) {
                    Ok(Some(n)) => self.toast(format!("已载入字幕（{n} 句）")),
                    Ok(None) => {}
                    Err(e) => self.toast(e),
                },
                MediaKind::Other => {}
            }
        }
        if !media.is_empty() && self.jobs.form.drag_creates_job {
            self.jobs.show_new = false;
            self.jobs.form.paths = media
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            if self.jobs.start_create(&self.backend) {
                self.toast(format!("已创建 {} 个转录任务", media.len()));
            }
            return;
        }
        if !media.is_empty() {
            let first_new = self.playlist.len();
            let added = self.enqueue_media(media.clone());
            // 已经在列表里也要切到它：否则会停在旧媒体（比如上一个工作台任务流），
            // 「新建转录」表单就会报「没有在播放的本地文件」——
            // 用户眼里明明是同一条片子正在播。
            let target = if added > 0 {
                Some(first_new)
            } else {
                self.playlist
                    .items()
                    .iter()
                    .position(|it| media.iter().any(|m| same_media_path(&it.media, m)))
            };
            match target {
                Some(i) if self.play_index(i) => {
                    if added > 0 {
                        self.toast(format!("已加入 {added} 个文件"));
                    }
                }
                Some(_) => {}
                None => self.toast("这些媒体已经在播放列表里"),
            }
        }
    }

    /// 画一帧 UI，并处理交互
    fn draw_ui(&mut self) {
        if self.gui.is_none() || self.window.is_none() {
            return;
        }
        // 「新建转录」表单只在没有路径时补当前播放的文件：右键指定的那一项
        // 不能被每帧覆盖成"正在播的这片子"。
        if self.jobs.show_new && self.jobs.form.paths.is_empty() {
            self.jobs.form.paths = self.current_media_path().into_iter().collect();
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
        let t_state = Instant::now();
        // 工作台模式显示源文件名；独立模式显示本地文件名
        let media_name = if let Some(live) = self.live.as_ref() {
            format!("直播 · {}", live.label())
        } else if self.workbench.is_some() {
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
        // 每条媒体对应哪条任务：卡片上的转录进度就来自这里。
        let playlist_tasks: Vec<Option<ui_types::PlaylistTask>> = self
            .playlist
            .items()
            .iter()
            .map(|it| self.playlist_task_for(&it.media))
            .collect();
        let cue_spans: Vec<(f64, f64)> = match self.table.as_ref() {
            // 表里是 ASR 原始时间；进度条和 mpv 一样使用媒体时间轴。
            Some(t) => t
                .rows
                .iter()
                .map(|r| (t.media_time(r.start), t.media_time(r.end)))
                .collect(),
            None => self
                .subtitles
                .cues
                .iter()
                .map(|c| (c.start, c.end))
                .collect(),
        };

        // 原文跟着区间一起给界面：时间轴上的块够宽就直接把句子画在块里。
        let cue_texts: Vec<String> = match self.table.as_ref() {
            Some(t) => t.rows.iter().map(|r| r.text.clone()).collect(),
            None => self.subtitles.cues.iter().map(|c| c.text.clone()).collect(),
        };

        // ---- render API 模式：先把画面画进纹理，再让 egui 贴上去 ----
        // 顺序很重要：egui 采样的是纹理，纹理里得已经有画面。
        let video_img = self.prepare_video();

        // 频谱柱：把上一帧到这一帧之间的起音/落音过渡算出来，再交给界面画
        self.radio_meter_step();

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

        if self.edit_mode == SubtitleEditMode::Timeline {
            #[cfg(windows)]
            let typing = self
                .caption_editor
                .as_ref()
                .map(|e| e.has_focus())
                .unwrap_or(false);
            #[cfg(not(windows))]
            let typing = false;
            if !typing {
                if let Some(t) = self.table.as_ref() {
                    let next = t.row_covering(position).or_else(|| t.row_at(position));
                    if next.is_some() {
                        self.timeline_row = next;
                    }
                }
            }
        }

        // 时间轴放大后，播放头会跑出可视窗口：像剪辑软件那样自动跟着滚，
        // 免得放大以后只能看见「开头那一段」，播到后面全靠猜。
        if self.edit_mode == SubtitleEditMode::Timeline && self.timeline_view_span <= 0.0 {
            // 还没设过视图（刚进方案 2、或者从上次的任务恢复回来）：默认给
            // 一个 90 秒的窗口。全片视图下 1242 句在 1280px 里每块只有 1px，
            // 既点不中也拖不动，一进来就放大到能干活的程度。
            if duration > 90.0 {
                self.timeline_view_span = 90.0;
                self.timeline_view_start =
                    (position - 90.0 * 0.35).clamp(0.0, (duration - 90.0).max(0.0));
            }
        }
        if self.edit_mode == SubtitleEditMode::Timeline && self.timeline_view_span > 0.0 {
            let span = self.timeline_view_span.min(duration.max(2.0));
            if duration > 0.0 && span < duration * 0.999 {
                let start = self.timeline_view_start;
                if position > start + span * 0.92 {
                    self.timeline_view_start = (position - span * 0.2).clamp(0.0, duration - span);
                } else if position < start {
                    self.timeline_view_start = (position - span * 0.5).clamp(0.0, duration - span);
                }
            }
        }

        let timeline_cue = if self.edit_mode == SubtitleEditMode::Timeline {
            self.timeline_row
                .and_then(|i| self.table.as_ref()?.rows.get(i))
                .map(|r| {
                    let t = self.table.as_ref().expect("table exists");
                    (t.media_time(r.start), t.media_time(r.end))
                })
        } else {
            None
        };

        // ---- 曲库多轨视图（生成的歌 = 一个工程：整曲 + 分轨） ----
        let music_sel_song = self
            .music_sel
            .as_ref()
            .and_then(|id| self.music.songs.iter().find(|s| &s.id == id));
        let music_tracks_ready = music_sel_song.is_some_and(|s| !s.stems.is_empty());
        let music_tracks = music_tracks_ready
            && self.music_tracks_id.is_some()
            && self.music_tracks_id.as_deref() == music_sel_song.map(|s| s.id.as_str());
        let music_active_track: String = music_sel_song
            .map(|s| {
                if !s.file.is_empty() && same_media_path(&self.media, Path::new(&s.file)) {
                    "master".to_string()
                } else if let Some(st) = s
                    .stems
                    .iter()
                    .find(|st| same_media_path(&self.media, Path::new(&st.file)))
                {
                    st.id.clone()
                } else if self
                    .music_mix_path
                    .as_deref()
                    .is_some_and(|m| same_media_path(&self.media, Path::new(m)))
                {
                    // 多选独奏叠出来的混音文件：具体是哪几条看 music_solo
                    "__mix".to_string()
                } else {
                    String::new()
                }
            })
            .unwrap_or_default();
        let mut music_track_waves: Vec<(String, Option<std::sync::Arc<waveform::Waveform>>)> =
            Vec::new();
        if music_tracks {
            if let Some(s) = music_sel_song {
                let mut files: Vec<String> = Vec::new();
                if !s.file.is_empty() {
                    files.push(s.file.clone());
                }
                for st in &s.stems {
                    files.push(st.file.clone());
                }
                for f in files {
                    let w = self.track_waves.get(&f).cloned();
                    if w.is_none()
                        && !self.track_wave_loading.contains(&f)
                        && Path::new(&f).is_file()
                    {
                        self.track_wave_loading.insert(f.clone());
                        let ep = self.backend.clone();
                        let tx = self.wave_tx.clone();
                        let fp = f.clone();
                        std::thread::spawn(move || {
                            let q = format!("/api/waveform?path={}", percent_encode(&fp));
                            let w = http::get(&ep, &q, None, Duration::from_secs(120))
                                .ok()
                                .filter(|r| r.status == 200)
                                .and_then(|r| waveform::Waveform::parse(&r.body))
                                .map(std::sync::Arc::new);
                            let _ = tx.send((PathBuf::from(fp), w));
                        });
                    }
                    music_track_waves.push((f, w));
                }
            }
        }

        let st = UiState {
            media_name,
            has_media: !self.media.as_os_str().is_empty(),
            logo: self.logo.as_ref().map(|t| t.id()),
            // 工作台模式的句子在字幕表里，独立播放才看外挂字幕——
            // 音频舞台的空状态要按它判断
            subtitle_cues: self
                .table
                .as_ref()
                .map(|t| t.rows.len())
                .filter(|n| *n > 0)
                .unwrap_or(self.subtitles.cues.len()),
            position,
            duration,            volume,
            muted,
            speed: self.speed,
            paused,
            fullscreen: self.fullscreen,
            always_on_top: self.always_on_top,
            playlist_tab: self.playlist_tab,
            live_entries: self.live_list.entries.clone(),
            show_playlist: self.show_playlist,
            playlist,
            playlist_subs,
            playlist_tasks,
            playlist_drag: self.pl_drag,
            // 转录设置框：右键「转录」/设置菜单入口都会置 show_new，UI 据此画模态
            transcribe_open: self.jobs.show_new,
            cue_spans,
            cue_texts,
            timeline_view: (self.timeline_view_start, self.timeline_view_span),
            waveform: self.waveform.clone(),
            toast,
            // 翻译目标语言以后端下发的清单为准（Hy-MT3 支持的全量），
            // 界面里那些硬编码的三五种只是后端没连上时的兜底。
            languages: self.jobs.status.languages.clone(),
            workbench_status: if self.workbench.is_some() {
                Some(self.wb_status.clone())
            } else if let Some(t) = self.table.as_ref().filter(|t| t.local) {
                // 本地文件表没有后端任务可显示，只在「保存中 / 未保存 / 已保存」时
                // 报一句；空闲就不报——文件名右边已经写了「字幕」，
                // 再挂一条「字幕 · N 句」是重复。
                let n = t.rows.len();
                if t.saving {
                    Some(format!("保存中… · {n} 句"))
                } else if t.dirty {
                    Some(format!("未保存 · {n} 句"))
                } else if t.saved_at.is_some() {
                    Some(format!("已保存 · {n} 句"))
                } else {
                    None
                }
            } else {
                None
            },
            workbench_progress: if wb_running {
                wb_state.map(|s| s.progress as f32)
            } else {
                None
            },
            translate_progress: if self.local_translate_lang.is_some()
                && self.local_translate_total > 0
            {
                Some((self.local_translate_done, self.local_translate_total))
            } else {
                None
            },
            workbench_stage: wb_state.map(|s| s.stage.clone()).unwrap_or_default(),
            has_table: self.table.is_some(),
            local_table: self.table.as_ref().map(|t| t.local).unwrap_or(false),
            edit_mode: if self.table.is_some() {
                self.edit_mode
            } else {
                SubtitleEditMode::Off
            },
            timeline_cue,
            caption_editing: self.caption_editing,
            sub_style: self.sub_style.clone(),
            video: video_img,
            audio_only: !self.has_video,
            video_aspect: self
                .player
                .as_ref()
                .and_then(|p| p.video_size())
                .map(|(w, h)| w as f32 / h as f32),
            // 纯音频时字幕由界面自己画；有画面就交给 mpv 的 libass。
            // 总开关关着时哪边都不画。
            caption: if self.has_video || !self.sub_visible {
                None
            } else {
                self.current_caption(position)
            },
            live_title: self.live.as_ref().map(|l| l.label()),
            live_radio: self.live.is_some() && self.live_radio,
            live_level: self.live_level,
            live_wave: self.live_wave.clone(),
            radio_bars: self.radio_bars.clone(),
            radio_peaks: self.radio_peaks.clone(),
            live_current: self.live_url.clone(),
            live_tab: self.live_tab,
            // 只有电视 / 广播页签要频道表；「直播」页签只放自己的直播
            live_presets: if self.live_tab == 0 {
                Vec::new()
            } else {
                self.live_channels
                    .iter()
                    .filter(|c| c.0 == self.live_tab)
                    .map(|c| (c.1.clone(), c.2.clone(), c.3.clone()))
                    .collect()
            },
            live_bps: self.live_bps,
            ocr_busy: self.ocr_in_flight,
            ocr_scan: self.ocr_scan.as_ref().map(|s| (s.done, s.total)),
            ocr_lines: self
                .ocr_pick
                .as_ref()
                .map(|lines| lines.iter().map(|l| (l.text.clone(), l.score)).collect()),
            // 画面文字轨：整轨交给界面（时间窗 / 原文 / 译文），它自己挑要不要显示
            ocr_notes: self
                .ocr_notes
                .iter()
                .map(|n| (n.start, n.end, n.text.clone(), n.translation.clone()))
                .collect(),
            notes_tab: self.notes_tab,
            music_view: self.music_view,
            music_installed: self.music.installed,
            music_running: self.music.running,
            music_weights: self.music.weights,
            music_line: self.music.line(),
            music_songs: self.music.songs.clone(),
            music_sel: self.music_sel.as_ref().and_then(|id| {
                self.music.songs.iter().position(|s| &s.id == id)
            }),
            music_stage: self
                .music_progress
                .as_ref()
                .map(|(_, secs, stage)| {
                    if stage.is_empty() {
                        format!("已生成 {}", music::clock(*secs))
                    } else {
                        format!("{} · {}", stage, music::clock(*secs))
                    }
                })
                .unwrap_or_default(),
            music_progress: self.music_progress.as_ref().map(|(id, secs, _)| {
                let total = self
                    .music
                    .songs
                    .iter()
                    .find(|s| &s.id == id)
                    .map(|s| {
                        if s.duration > 0.5 {
                            s.duration
                        } else {
                            s.seconds.max(1.0)
                        }
                    })
                    .unwrap_or(1.0);
                (*secs / total).clamp(0.0, 1.0) as f32
            }),
            music_secs: self.music_progress.as_ref().map(|(_, s, _)| *s).unwrap_or(0.0),
            music_busy: self.music_busy,
            music_hint: self.music.hint.clone(),
            music_rename_on: self.music_rename_on,
            music_cover: self.music_cover.as_ref().map(|(_, t)| t.clone()),
            music_score: self.music_score.clone(),
            music_score_tab: self.music_score_tab,
            music_score_paper: self.music_score_paper,
            music_playing: music_sel_song.is_some_and(|s| self.media_is_song_audio(s)),
            music_stem: music_sel_song
                .map(|s| {
                    if !self.media_is_song_audio(s) {
                        return String::new();
                    }
                    // 正在播单条分轨：显示轨名
                    if let Some(st) = s
                        .stems
                        .iter()
                        .find(|st| same_media_path(&self.media, Path::new(&st.file)))
                    {
                        return st.label().to_string();
                    }
                    // 多选独奏（混音）：显示「钢琴 + 吉他」
                    if !self.music_solo.is_empty() {
                        let order = ["vocals", "drums", "bass", "guitar", "piano", "other"];
                        let mut ids: Vec<&String> = self.music_solo.iter().collect();
                        ids.sort_by_key(|id| {
                            order.iter().position(|x| *x == id.as_str()).unwrap_or(99)
                        });
                        let names: Vec<&str> = ids
                            .iter()
                            .filter_map(|id| s.stems.iter().find(|st| &st.id == *id))
                            .map(|st| st.label())
                            .collect();
                        return names.join(" + ");
                    }
                    String::new()
                })
                .unwrap_or_default(),
            music_active_track,
            music_solo: self.music_solo.clone(),
            music_ended: self.music_ended,
            music_tracks_ready,
            music_tracks,
            music_track_waves,
            music_repeat: self.music_repeat,
        };

        // 术语表跟着当前媒体走；媒体没在播（直接开字幕文件）就跟着字幕文件。
        // 只有目标变了才重读，不会覆盖正在编辑的内容。
        let media = self.current_media_path();
        if let Some(t) = self.table.as_mut() {
            let target = media.or_else(|| t.local_path.as_ref().map(|p| p.to_string_lossy().into_owned()));
            t.glossary.sync(target.as_deref());
        }

        // 画 UI，拿到交互动作和视频区矩形
        // egui_glow.run 负责：取原始输入 -> 跑 UI -> 收集绘制指令
        perf_phase("ui_state", t_state, 10);
        let t = Instant::now();
        let mut actions: Vec<UiAction> = Vec::new();
        let mut video_rect_pts = egui::Rect::NOTHING;
        {
            let window = self.window.as_ref().unwrap();
            let gui = self.gui.as_mut().unwrap();
            let st = &st;
            let mut table = self.table.as_mut();
            let jobs = &mut self.jobs;
            let mut form = self.music_form.clone();
            let search = &mut self.music_search;
            let rename = &mut self.music_rename;
            let cover = &mut self.music_cover;
            let cover_png = self.music_cover_png.clone();
            gui.egui_glow.run(window, |ui| {
                // 封面 PNG 到手了就在这一帧传成纹理（同一张只传一次）
                if let Some((id, bytes)) = &cover_png {
                    if cover.as_ref().map(|(i, _)| i != id).unwrap_or(true) {
                        if let Some(tex) = cover_texture(ui.ctx(), id, bytes) {
                            *cover = Some((id.clone(), tex));
                        }
                    }
                }
                let (acts, rect) = ui::draw_with_jobs(
                    ui,
                    st,
                    table.as_deref_mut(),
                    jobs,
                    Some(&mut form),
                    search,
                    rename,
                );
                actions.extend(acts);
                video_rect_pts = rect;
            });
            // 表单缓冲要留回 main：egui 只拿到了副本，用户打的字在这里
            self.music_form = form;
        }

        perf_phase("egui_layout", t, 12);
        let t_ticks = Instant::now();

        // 悬浮齿轮：推状态 + 收它那边的点击（菜单/滑杆/换模型），
        // 翻译成 UiAction 后和 egui 的动作一起处理。
        #[cfg(windows)]
        self.poll_settings_float(&mut actions);
        // 倍速卡片开着时每帧收一下选中项（和右键菜单同一个套路）
        #[cfg(windows)]
        self.tick_speed_menu(&mut actions);
        self.tick_timeline_menu(&mut actions);
        // 直播列表：收探测结果、到点探测、开播自动录制（后台线程，不阻塞一帧）
        self.live_tick();
        perf_phase("live_tick", t_ticks, 8);
        let t_music = Instant::now();
        // ACE Music：曲库 + 生成进度（只在音乐视图/音乐页签时轮询）
        self.tick_music();
        perf_phase("music_tick", t_music, 8);
        let t_alive = Instant::now();
        #[cfg(windows)]
        self.keep_float_menus_alive();
        perf_phase("float_alive", t_alive, 8);

        // 新建任务偏好即时保存；路径和临时状态不写入偏好文件。
        let job_prefs_now = self.jobs.prefs();
        if job_prefs_now != self.job_prefs_saved {
            self.prefs.set("new_job_language", &job_prefs_now.language);
            self.prefs.set("new_job_engine", &job_prefs_now.asr_engine);
            self.prefs.set("new_job_auto_save", if job_prefs_now.auto_save { "true" } else { "false" });
            self.prefs.set("new_job_save_kind", &job_prefs_now.save_kind);
            self.prefs.set("new_job_save_fmt", &job_prefs_now.save_fmt);
            self.prefs.set("drag_creates_job", if job_prefs_now.drag_creates_job { "true" } else { "false" });
            self.prefs.save();
            self.job_prefs_saved = job_prefs_now;
        }

        // 处理交互
        perf_phase("ticks", t_ticks, 10);
        let t = Instant::now();
        for act in actions {
            match act {
                UiAction::TogglePlay => {
                    // 选中的音乐已经播完：空格/播放键从头重播，而不是在结尾空 toggle 暂停
                    let on_song = self
                        .music_sel
                        .as_ref()
                        .and_then(|id| self.music.songs.iter().find(|s| &s.id == id))
                        .is_some_and(|s| self.media_is_song_audio(s));
                    let ended = on_song && self.at_music_end();
                    if let Some(p) = self.player.as_mut() {
                        if ended {
                            let _ = p.seek(0.0);
                            let _ = p.set_pause(false);
                        } else {
                            let _ = p.set_pause(!p.is_paused());
                        }
                    }
                    if ended {
                        self.music_ended = false;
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
                UiAction::ToggleSpeedMenu { at, btn } => {
                    #[cfg(windows)]
                    self.toggle_speed_menu(at, btn);
                    #[cfg(not(windows))]
                    let _ = (at, btn);
                }
                UiAction::ToggleFullscreen => self.toggle_fullscreen(),
                // 自绘标题栏的三个窗口按钮：走 winit 的窗口命令，
                // 关闭复用 prepare_exit 流程（先保存，失败会取消退出）。
                UiAction::Minimize => {
                    if let Some(w) = self.window.as_ref() {
                        w.set_minimized(true);
                    }
                    self.window_minimized = true;
                    // 浮窗是独立顶层窗口，主窗口最小化后它会留在桌面上，
                    // 跟着一起收起来。
                    #[cfg(windows)]
                    if let Some(f) = self.settings_float.as_ref() {
                        f.hide();
                    }
                }
                UiAction::ToggleMaximize => {
                    if let Some(w) = self.window.as_ref() {
                        let maxed = w.is_maximized();
                        w.set_maximized(!maxed);
                        self.fullscreen = false;
                    }
                }
                UiAction::RequestExit => self.exit_requested = true,
                UiAction::ToggleAlwaysOnTop => self.toggle_always_on_top(),
                UiAction::ToggleRelay => self.toggle_relay(),
                UiAction::SettingsAnchor(right) => {
                    self.settings_btn_x = Some(right);
                }
                UiAction::SetUiLang(pref) => {
                    crate::i18n::set_current(crate::i18n::resolve(&pref));
                    self.lang_pref = pref;
                    self.prefs.set("ui_lang", &self.lang_pref);
                    self.prefs.save();
                }
                UiAction::OpenHelp => self.open_help(),
                UiAction::ToggleSettings => {
                    // 同一击里「点别处先收菜单」，紧接着齿轮这一下不该再把它打开
                    let just_dismissed = self
                        .settings_dismissed_at
                        .map(|t| t.elapsed() < std::time::Duration::from_millis(200))
                        .unwrap_or(false);
                    self.settings_dismissed_at = None;
                    if just_dismissed && !self.settings_open {
                        continue;
                    }
                    self.settings_open = !self.settings_open;
                    // 顶栏按钮叫出来的卡片固定贴右上角，不沿用右键留下的锚点
                    self.settings_anchor = None;
                    if !self.settings_open {
                        // 收起时回到菜单页：下次点开就是那排入口
                        self.settings_page = SettingsPage::Menu;
                    }
                }
                UiAction::SetSettingsPage(page) => {
                    self.settings_page = page;
                    // 字幕页要用样式：进来时按需补拉一次
                    if page == SettingsPage::Subtitle && !self.style_loaded {
                        self.fetch_style();
                    }
                }
                UiAction::OpenModels => self.open_model_win(),
                UiAction::SetPlaylistTab(tab) => {
                    self.playlist_tab = tab.min(2);
                    // 视频 / 直播 / 音乐是三条独立的线：切走时把上一条线的声音收干净，
                    // 底栏按钮只控制当前这一条的媒体。
                    if tab != 2 && self.music_view {
                        self.music_view = false;
                    }
                    if tab == 0 {
                        // 从音乐页回视频：停下音乐，把进音乐页之前的视频按原位置装回来（暂停态）；
                        // 正在直播的话则把直播收掉（和原来一致）
                        self.restore_video_after_music();
                        if self.live.is_some() {
                            self.stop_live();
                        }
                    } else if tab == 1 {
                        // 去直播页：音乐声音不能留着；没有直播在放时把本地媒体一并收掉
                        if self.media_is_library_music() {
                            self.clear_loaded_media();
                            self.music_ended = false;
                            self.music_prev_video = None;
                        }
                        if self.live.is_none() {
                            self.stop_video_for_live_tab();
                        }
                    }
                    // 切到音乐页就把曲库刷一遍：那边可能刚生成完
                    if tab == 2 {
                        self.pause_for_music();
                        self.music_poll_at = Instant::now();
                    }
                }
                // ---- ACE Music 音乐生成 ----
                UiAction::OpenMusicView => {
                    // 进音乐视图就是把画面让给生成界面：正在放的视频/音频先停下，
                    // 不然看不见画面却还在出声
                    self.pause_for_music();
                    self.music_view = true;
                    // 还没选歌就先选上第一首：底栏别空着，播放键也有个明确的对象
                    if self.music_sel.is_none() {
                        if let Some(s) = self.music.songs.first() {
                            self.music_sel = Some(s.id.clone());
                        }
                    }
                    self.music_poll_at = Instant::now();
                }
                UiAction::OpenMusic(i) => {
                    // 单击只是「选中/展开这首」：不碰播放器。
                    // 这里以前会顺手 play_music_file，同一首歌再点一下就成了暂停，
                    // 表现就是「点界面任何地方歌都断」。
                    if let Some(song) = self.music.songs.get(i) {
                        // 换了一首歌就回到生成表单；点的是同一首就别把人从多轨视图里踢出去
                        if self.music_sel.as_deref() != Some(song.id.as_str()) {
                            self.music_tracks_id = None;
                            // 独奏选择是跟着歌走的，换歌清零
                            self.music_solo.clear();
                            self.music_mix_path = None;
                        }
                        self.music_sel = Some(song.id.clone());
                        self.music_view = true;
                        self.music_progress = None;
                        self.music_poll_at = Instant::now();
                    }
                }
                UiAction::NewMusic => {
                    self.music_sel = None;
                    self.music_tracks_id = None;
                    self.music_score = None;
                    self.music_solo.clear();
                    self.music_mix_path = None;
                    self.music_ended = false;
                    self.music_view = true;
                    self.music_progress = None;
                    self.music_poll_at = Instant::now();
                }
                UiAction::MusicService(start) => {
                    // 起停都要等后端干活（停要卸载 6 GB 权重），绝不能卡在这条线程上
                    let ep = self.backend.clone();
                    let tx = self.music_tx.clone();
                    std::thread::spawn(move || {
                        let out = music::service(&ep, start);
                        let _ = tx.send(MusicPoll::Service(start, out));
                    });
                }
                UiAction::MusicGenerate => {
                    if self.music_busy {
                        continue;
                    }
                    if !self.music_form.ready() {
                        self.toast("先写一句描述");
                        continue;
                    }
                    self.music_busy = true;
                    let ep = self.backend.clone();
                    match music::create(&ep, &self.music_form) {
                        Ok(id) => {
                            self.music_sel = Some(id);
                            self.music_progress = None;
                            self.music_poll_at = Instant::now();
                            self.toast("已提交，正在生成…");
                            if let Ok(st) = music::State::load(&ep) {
                                self.music = st;
                            }
                        }
                        Err(e) => self.toast(format!("提交失败：{e}")),
                    }
                    self.music_busy = false;
                }
                UiAction::MusicRepeatCycle => {
                    self.music_repeat = match self.music_repeat {
                        MusicRepeat::Off => MusicRepeat::One,
                        MusicRepeat::One => MusicRepeat::All,
                        MusicRepeat::All => MusicRepeat::Off,
                    };
                }
                UiAction::MusicPlay(i) => self.start_music_song(i, true),
                UiAction::MusicPlayMaster(i) => self.start_music_song(i, false),
                UiAction::MusicSoloToggle(i, lane) => self.toggle_music_solo(i, &lane),
                UiAction::MusicSeparate(i) => {
                    let Some(song) = self.music.songs.get(i).cloned() else {
                        continue;
                    };
                    let ep = self.backend.clone();
                    match music::separate(&ep, &song.id) {
                        Ok(()) => {
                            self.toast("开始分离分轨（BS-RoFormer-SW 六轨 GGUF，Vulkan 显卡加速），完成后列在这首歌下面");
                            if let Ok(st) = music::State::load(&ep) {
                                self.music = st;
                            }
                            self.music_poll_at = Instant::now();
                        }
                        Err(e) => self.toast(format!("分轨失败：{e}")),
                    }
                }
                UiAction::MusicDelete(i) => {
                    let Some(song) = self.music.songs.get(i).cloned() else {
                        continue;
                    };
                    let ep = self.backend.clone();
                    match music::remove(&ep, &song.id) {
                        Ok(()) => {
                            if self.music_sel.as_deref() == Some(song.id.as_str()) {
                                self.music_sel = None;
                                self.music_progress = None;
                                self.music_solo.clear();
                                self.music_mix_path = None;
                                self.music_ended = false;
                            }
                            if self.music_tracks_id.as_deref() == Some(song.id.as_str()) {
                                self.music_tracks_id = None;
                            }
                            self.toast("已从曲库删除");
                            if let Ok(st) = music::State::load(&ep) {
                                self.music = st;
                            }
                        }
                        Err(e) => self.toast(format!("删除失败：{e}")),
                    }
                }
                UiAction::MusicExport(i, fmt) => {
                    let Some(song) = self.music.songs.get(i).cloned() else {
                        continue;
                    };
                    if song.file.is_empty() {
                        self.toast("这首的音频还没到本地，先双击播放一次");
                        continue;
                    }
                    self.music_busy = true;
                    let ep = self.backend.clone();
                    match music::export(&ep, &song.id, &fmt) {
                        Ok(path) => self.toast(format!(
                            "已导出 {}：{}",
                            fmt.to_uppercase(),
                            std::path::Path::new(&path)
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or(path)
                        )),
                        Err(e) => self.toast(format!("导出失败：{e}")),
                    }
                    self.music_busy = false;
                }
                UiAction::MusicReveal(i) => {
                    if let Some(song) = self.music.songs.get(i) {
                        if song.file.is_empty() {
                            self.toast("这首的音频还没到本地");
                        } else {
                            reveal_in_explorer(&song.file);
                        }
                    }
                }
                UiAction::MusicRenameStart(i) => {
                    if let Some(song) = self.music.songs.get(i) {
                        self.music_rename = song.title.clone();
                        self.music_rename_on = true;
                    }
                }
                UiAction::MusicRenameCommit => {
                    let Some(id) = self.music_sel.clone() else {
                        self.music_rename_on = false;
                        continue;
                    };
                    let title = self.music_rename.trim().to_string();
                    if title.is_empty() {
                        self.toast("名字不能是空的");
                        continue;
                    }
                    let ep = self.backend.clone();
                    match music::rename(&ep, &id, &title) {
                        Ok(()) => {
                            self.music_rename_on = false;
                            if let Ok(st) = music::State::load(&ep) {
                                self.music = st;
                            }
                        }
                        Err(e) => self.toast(format!("改名失败：{e}")),
                    }
                }
                UiAction::MusicRenameCancel => self.music_rename_on = false,
                UiAction::MusicTracksOpen(i) => {
                    let Some(song) = self.music.songs.get(i).cloned() else {
                        continue;
                    };
                    if song.stems.is_empty() {
                        self.toast("这首歌还没有分轨：先右键「分离分轨」");
                        continue;
                    }
                    // 多轨视图是音乐页里的另一个视图：进来就把视频声音停掉
                    if self.music_sel.as_deref() != Some(song.id.as_str()) {
                        self.music_solo.clear();
                        self.music_mix_path = None;
                    }
                    self.music_sel = Some(song.id.clone());
                    self.music_view = true;
                    self.music_tracks_id = Some(song.id);
                    self.music_score = None;
                    self.music_rename_on = false;
                    self.music_progress = None;
                    self.music_poll_at = Instant::now();
                    self.pause_for_music();
                }
                UiAction::MusicTracksClose => self.music_tracks_id = None,
                UiAction::MusicScoreOpen(i) => {
                    let Some(song) = self.music.songs.get(i).cloned() else {
                        continue;
                    };
                    self.music_tracks_id = None;
                    let ep = self.backend.clone();
                    match music::score(&ep, &song.id) {
                        Ok(text) if !text.trim().is_empty() => {
                            self.music_score = Some((song.id.clone(), text));
                            self.music_score_tab = false;
                        }
                        Ok(_) => self.toast(
                            "这首歌没有谱：生成时要勾上「先写谱再出音乐」，重生成一首才有",
                        ),
                        Err(e) => self.toast(format!("取谱失败：{e}")),
                    }
                }
                UiAction::MusicScoreClose => self.music_score = None,
                UiAction::MusicScoreTab(src) => self.music_score_tab = src,
                UiAction::MusicScorePaper(paper) => self.music_score_paper = paper,
                UiAction::MusicScoreSave(i) => {
                    let Some(song) = self.music.songs.get(i).cloned() else {
                        continue;
                    };
                    let ep = self.backend.clone();
                    match music::save_score(&ep, &song.id) {
                        Ok(path) => self.toast(format!(
                            "乐谱已存：{}",
                            std::path::Path::new(&path)
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or(path)
                        )),
                        Err(e) => self.toast(format!("存谱失败：{e}")),
                    }
                }
                UiAction::PlayLive(url) => {
                    self.live_keep = false;
                    self.live_radio = false;
                    self.submit_live(url)
                }
                UiAction::PlayLiveNamed(url, name) => {
                    // 电视 / 广播页签里的频道：开着看就行，不进短视频直播列表
                    self.live_keep = true;
                    // 广播页签点的那一栏是纯音频：画面区换成频谱/调频那块
                    self.live_radio = self.live_tab == 2;
                    // 电台流常报「无视频轨」晚一拍，先把画面让出来，
                    // 免得起播那一两秒铺一块黑，看着像没生效
                    if self.live_radio {
                        self.has_video = false;
                        self.audio_misses = 0;
                    }
                    self.live_want_title = Some(name);
                    self.submit_live(url);
                }
                UiAction::LiveTab(m) => {
                    self.live_tab = m.min(2);
                    // 进「电视 / 广播」也算离开播放：同一条规矩，画面不要留着
                    if self.live_tab != 0 && self.live.is_none() {
                        self.stop_video_for_live_tab();
                    }
                    if self.live_tab != 0 && self.live_channels.is_empty() {
                        self.fetch_live_channels();
                    }
                }
                UiAction::LiveOpen => {
                    self.open_live_bar();
                    // 直播地址条是右侧面板，菜单没必要继续挂着
                    self.close_settings();
                }
                UiAction::TogglePlaylist => {
                    self.set_playlist_visible(!self.show_playlist);
                    self.close_settings();
                }
                UiAction::PlayIndex(i) => {
                    // 拖动排序松手时可能误报一次「点了标题」：真的挪过位置的这一下不当作播放
                    if !self.pl_moved {
                        self.play_index(i);
                    }
                }
                UiAction::RemovePlaylist(i) => {
                    // 合并语义：移除这一条时，把它名下的转录任务一起删掉。
                    // 删的只是后端任务记录和 work 缓存；视频文件、已保存的字幕都不动。
                    if let Some(task) = self
                        .playlist
                        .items()
                        .get(i)
                        .and_then(|it| self.playlist_task_for(&it.media))
                    {
                        if task.active {
                            // 跑着的任务删不了（后端会 409，工作目录还在写）：
                            // 先取消，等它停下再移除，别把可视入口带走留个孤儿任务。
                            self.toast("这条还在转录：先点卡片上的「取消任务」，停下后再移除");
                            continue;
                        }
                        clear_last_job_if(&task.job_id);
                        self.jobs.request_action(&self.backend, &task.job_id, "delete");
                    }
                    self.remove_playlist_item(i);
                }
                UiAction::MovePlaylist { from, to } => {
                    self.playlist.move_to(from, to);
                }
                UiAction::PlaylistGrab(i) => {
                    if i < self.playlist.len() {
                        self.pl_drag = Some(i);
                    }
                }
                UiAction::PlaylistDrop { from, to } => {
                    // 拖动中每落到一张新卡就真换一次位（列表跟着动，所见即所得）。
                    // 换完记新下标，继续拖还是从这一项开始算。
                    if let Some(now) = self.playlist.move_to(from, to) {
                        self.pl_drag = Some(now);
                        self.pl_moved = true;
                    }
                }
                UiAction::PlaylistDragEnd => {
                    self.pl_drag = None;
                    self.pl_moved = false;
                }
                UiAction::SubmitNewJobs => {
                    // 只兜底：右键指定的文件不能被「当前播放」顶掉
                    if self.jobs.form.paths.is_empty() {
                        if let Some(p) = self.current_media_path() {
                            self.jobs.form.paths = vec![p];
                        }
                    }
                    if self.jobs.start_create(&self.backend) {
                        // 提交成功后立刻收掉设置框
                        self.jobs.show_new = false;
                        self.jobs.notice = Some("正在创建转录任务…".to_string());
                    }
                }
                UiAction::CloseNewJob => {
                    self.jobs.show_new = false;
                }
                UiAction::OpenJob(job_id) => self.open_job_by_id(&job_id),
                UiAction::CloseJob => self.close_current_job(),
                UiAction::JobAction { job_id, action } => {
                    if action == "delete" {
                        // 运行中不让删：后台线程还拿着 work 目录在写
                        if self.jobs.jobs.iter().any(|j| j.id == job_id && j.is_running()) {
                            self.toast("任务还在运行，先取消再删除");
                        } else if self.jobs.request_action(&self.backend, &job_id, &action) {
                            self.jobs.notice = Some(format!("正在删除任务 {job_id}…"));
                        }
                    } else if self.jobs.request_action(&self.backend, &job_id, &action) {
                        self.jobs.notice = Some(format!("正在处理任务 {job_id}…"));
                    }
                }
                // ---- 直播添加 / 列表 ----
                // 「添加直播」弹窗上的动作由 poll_live_add 直接处理（那是原生窗口的
                // 命令队列，不经过 egui）；这里只剩 egui 侧发出的列表动作。
                UiAction::PlaylistMenu { index, at } => {
                    #[cfg(windows)]
                    self.open_playlist_menu(index, at);
                    #[cfg(not(windows))]
                    let _ = (index, at);
                }
                UiAction::NewJobFor(path) => {
                    // 右键入口只填表单、不直接建任务：语言和引擎还得让人看一眼。
                    if !Path::new(&path).is_absolute() || !Path::new(&path).is_file() {
                        self.toast("只能为列表里的本机媒体新建转录");
                    } else if self.jobs.creating {
                        self.toast("已有一批任务正在创建，请稍候");
                    } else {
                        self.jobs.form.paths = vec![path];
                        self.jobs.show_new = true;
                        self.jobs.request_refresh(&self.backend, true);
                        self.close_settings();
                    }
                }
                UiAction::LiveMenu { index, at } => {
                    #[cfg(windows)]
                    self.open_live_menu(index, at);
                    #[cfg(not(windows))]
                    let _ = (index, at);
                }
                UiAction::LiveRecordPanel(index) => {
                    #[cfg(windows)]
                    self.open_live_rec_panel(index);
                    #[cfg(not(windows))]
                    let _ = index;
                }
                UiAction::LiveDelete(index) => {
                    if let Some(e) = self.live_list.remove(index) {
                        // 正在录就一起停：从列表删了，后台不该继续往磁盘写这一场
                        if e.recording {
                            self.send_live_record(e.url.clone(), false, String::new());
                        }
                        self.live_menu_target = None;
                        self.toast("已从直播列表删除");
                    }
                }
                UiAction::LiveStop => self.stop_live(),
                // 识图：抓当前帧认一次，结果落成一句字幕
                UiAction::OcrFrame => self.ocr_frame(),
                // 全片识图：自动从头扫到尾，或者停掉正在跑的那一轮
                UiAction::OcrScan => self.ocr_scan_start(),
                UiAction::OcrScanStop => self.ocr_scan_stop(),
                UiAction::OcrUse(i) => {
                    let pick = self
                        .ocr_pick
                        .as_ref()
                        .and_then(|lines| lines.get(i))
                        .map(|l| (l.text.clone(), l.box_xy));
                    match pick {
                        // 位置带着走：这条记进画面文字轨，贴回它原来那块地方
                        Some((t, xy)) => self.insert_ocr_line(&t, xy),
                        None => self.ocr_pick = None,
                    }
                }
                UiAction::OcrClose => self.ocr_pick = None,
                // 画面文字：拖动只改位置（不做别的），松手落盘
                UiAction::OcrNoteMove { index, x, y } => {
                    if let Some(n) = self.ocr_notes.get_mut(index) {
                        n.x = x;
                        n.y = y;
                        self.ocr_notes_dirty = true;
                        self.ocr_notes_at = Some(std::time::Instant::now());
                    }
                }
                UiAction::OcrNotePlace => self.save_ocr_notes(),
                UiAction::OcrNoteRemove(index) => {
                    if index < self.ocr_notes.len() {
                        self.ocr_notes.remove(index);
                        self.ocr_notes_dirty = true;
                        self.save_ocr_notes();
                        self.toast("已删掉这条画面文字");
                    }
                }
                // 画面文字轨：改译文（表里直接编辑）、跳过去看一眼
                UiAction::OcrNoteTranslation { index, text } => {
                    if let Some(n) = self.ocr_notes.get_mut(index) {
                        if n.translation != text {
                            n.translation = text;
                            self.ocr_notes_dirty = true;
                            self.ocr_notes_at = Some(std::time::Instant::now());
                        }
                    }
                }
                // 改原文：画面上显示的是译文，但翻译和导出都用原文，
                // OCR 认错的字得能改回来（译文不动，别把人工改的译文冲掉）
                UiAction::OcrNoteSource { index, text } => {
                    if let Some(n) = self.ocr_notes.get_mut(index) {
                        if n.text != text {
                            n.text = text;
                            self.ocr_notes_dirty = true;
                            self.ocr_notes_at = Some(std::time::Instant::now());
                        }
                    }
                }
                UiAction::TranslateOcrNotes => self.spawn_notes_translate_all(),
                UiAction::OcrNoteSeek(index) => {
                    if let Some(n) = self.ocr_notes.get(index) {
                        let target = n.start.max(0.0);
                        self.seek_to(target, false, false);
                    }
                }
                UiAction::OcrNoteSeekEnd(index) => {
                    if let Some(n) = self.ocr_notes.get(index) {
                        // 直接跳到 end 会正好看到这条消失，提前 0.3 秒
                        let target = (n.end - 0.3).max(n.start).max(0.0);
                        self.seek_to(target, false, false);
                    }
                }
                // 拖时间把手：改这一条的起止。夹在 start < end（至少留 0.2 秒），
                // 起点不早于 0；改完和拖动位置一样走防抖落盘。
                UiAction::OcrNoteTime { index, start, end } => {
                    if let Some(n) = self.ocr_notes.get_mut(index) {
                        let s = start.max(0.0);
                        let e = end.max(s + 0.2);
                        if (n.start - s).abs() > 1e-9 || (n.end - e).abs() > 1e-9 {
                            n.start = s;
                            n.end = e;
                            self.ocr_notes_dirty = true;
                            self.ocr_notes_at = Some(std::time::Instant::now());
                        }
                    }
                }
                UiAction::ToggleNotesTab => self.notes_tab = !self.notes_tab,
                UiAction::SetEditMode(mode) => self.set_edit_mode(mode),
                UiAction::SetSubVisible(on) => {
                    // 总开关：只碰 mpv 的 sub-visibility。字幕表、编辑、导出都不动。
                    if self.sub_visible != on {
                        self.sub_visible = on;
                        self.prefs
                            .set("sub_visible", if on { "true" } else { "false" });
                        self.prefs.save();
                        self.apply_sub_visible();
                    }
                }
                UiAction::SetSubDisplay(mode) => {
                    // 画面字幕只显示一种语言：换 URL 里的 mode，让后端只排那一种。
                    // 字幕表 / 存盘偏好一概不动——表里永远两列，导出仍按 save_kind。
                    if self.sub_display != mode {
                        self.sub_display = mode;
                        self.prefs.set("sub_display", &self.sub_display);
                        self.prefs.save();
                        if let Some(wb) = self.workbench.as_mut() {
                            if wb.set_mode(&self.sub_display) {
                                self.wb_status = "切换字幕语言…".to_string();
                            }
                        } else if self.subtitle.is_some() {
                            // 外挂字幕是一份写死的文件，里面既有什么就显示什么
                            self.toast("本地字幕文件切不了语言，工作台任务才行");
                        }
                    }
                }
                // 表头 ⇄：整表原文/译文互换。保存走同一条自动落盘链路，
                // 本地字幕写回文件、任务表写回后端，画面上下行随内容一起翻过来。
                UiAction::SwapCueColumns => {
                    let swapped = self
                        .table
                        .as_mut()
                        .map(|t| t.swap_source_and_translation())
                        .unwrap_or(false);
                    if swapped {
                        self.toast("原文与译文已对调");
                    } else {
                        self.toast("没有译文可以换，先翻译一句再来");
                    }
                }
                UiAction::LoadLocalSubtitle => {
                    if let Some(path) = dialog::pick_subtitle(self.hwnd(), "选择字幕文件") {
                        match self.load_external_subtitle(&path) {
                            Ok(Some(n)) => self.toast(format!("已载入字幕（{n} 句）")),
                            Ok(None) => {}
                            Err(e) => self.toast(e),
                        }
                    }
                }
                UiAction::TimelineView { start, span } => {
                    // UI 只报「想看哪一段」，夹紧在这里做：越界会让色块歪到轨外。
                    //
                    // 缩放的两个极限也在 `ui::clamp_timeline_span` 里：最放大 1 秒窗口、
                    // 最缩小就是全片。缩到全片要用 `duration` 而不是 0——0 是「视图还
                    // 没设过」的哨兵，tick 见到 0 会自动给 90 秒窗口，缩到底会立刻弹回来。
                    let s = if duration > 0.0 {
                        ui::clamp_timeline_span(span.max(0.0), duration)
                    } else {
                        0.0
                    };
                    self.timeline_view_span = s;
                    self.timeline_view_start = if s <= 0.0 {
                        0.0
                    } else {
                        start.clamp(0.0, (duration - s).max(0.0))
                    };
                }
                UiAction::EditCue(row) => {
                    // 点时间轴上的色块 = 选中这句并跳过去，但不自动进编辑
                    self.timeline_row = Some(row);
                    if let Some(t) = self.table.as_ref() {
                        if let Some(r) = t.rows.get(row) {
                            let target = t.media_time(r.start);
                            self.seek_to(target, false, false);
                        }
                    }
                }
                UiAction::TranslateJob(lang) => self.submit_translate(lang),
                UiAction::TranslateCue(row) => self.spawn_cue_translate(row),
                UiAction::TranslateCues(rows) => self.spawn_cues_translate(rows),
                UiAction::RetrySave => {
                    let ep = self.backend.clone();
                    if let Some(t) = self.table.as_mut() {
                        if t.request_save(&ep) {
                            self.toast("正在重试保存字幕");
                        } else if !t.editable() {
                            self.toast("任务正在运行，暂时不能写回字幕");
                        }
                    }
                }
                UiAction::ExportAs => self.export_subtitle_as(),
                UiAction::Undo => {
                    if self.table.as_mut().map(|t| t.undo()).unwrap_or(false) {
                        self.toast("已撤销上一步改动");
                    } else {
                        self.toast("没有可撤销的改动");
                    }
                }
                UiAction::SetSubtitleOffset(offset) => self.set_subtitle_offset(offset),
                UiAction::Toast(msg) => self.toast(msg),
                UiAction::ReloadGlossary => {
                    if let Some(t) = self.table.as_mut() {
                        t.glossary.reload();
                    }
                }
                UiAction::SetSubStyle(s) => {
                    self.sub_style = *s;
                    self.style_edit_at = Some(Instant::now());
                }
                UiAction::NudgeCue(row, delta) => self.nudge_cue(row, delta),
                // 时间轴上拖块：绝对时间进来，夹紧在 table 里做
                UiAction::SetCueSpan { index, start, end } => {
                    if let Some(t) = self.table.as_mut() {
                        // 时间轴用的是媒体时间，表里存的是字幕时间
                        let s = t.subtitle_time(start);
                        let e = t.subtitle_time(end);
                        if t.set_span(index, s, e) {
                            // 没松手也先记一笔：800ms 防抖之后才真落盘
                            t.note_time_edit();
                            self.timeline_row = Some(index);
                        }
                    }
                }
                // 时间轴右键菜单：只记位置和内容，浮层由 ui 侧自绘
                // 时间轴右键：弹出原生浮窗（不是 egui 画的，见 timeline_menu.rs）
                UiAction::OpenTimelineMenu { at, time, row } => {
                    self.open_timeline_menu(at, time, row);
                }
                // 右键「新建字幕块」：在指针时间点补一句空字幕，然后直接把光标放进去
                UiAction::NewCueAt(at) => {
                    self.timeline_menu_target = None;
                    let mut added: Option<(usize, f64)> = None;
                    if let Some(t) = self.table.as_mut() {
                        if let Some(row) = t.insert_at(t.subtitle_time(at)) {
                            let start = t.rows.get(row).map(|r| r.start).unwrap_or(at);
                            added = Some((row, t.media_time(start + 0.05)));
                        }
                    }
                    match added {
                        Some((row, mt)) => {
                            // 画面里的字幕带跟着播放位置走：不先把播放位置挪进这一块，
                            // 画面显示的还是别的那一句，新块就"找不到地方输入"。
                            if let Some(p) = self.player.as_mut() {
                                let _ = p.set_pause(true);
                            }
                            self.seek_to(mt, false, true);
                            self.timeline_row = Some(row);
                            // 直接进编辑态：不用再双击，光标就落在原文框里
                            self.caption_snapshot = Some((row, String::new(), String::new()));
                            self.caption_editing = true;
                            self.toast("新字幕块已建好，直接在画面字幕框里输入；不要就右键删掉");
                        }
                        None => self.toast("这里放不下：空档不足 0.05 秒，或者是 ASS 字幕"),
                    }
                }
                // 右键「拆分这一句」：把指针下那块从中间切成两半
                UiAction::SplitCue(row) => {
                    self.timeline_menu_target = None;
                    let mut ok = false;
                    if let Some(t) = self.table.as_mut() {
                        ok = t.split(row).is_some();
                        if ok {
                            self.timeline_row = Some(row);
                        }
                    }
                    if ok {
                        self.toast("已拆成两句：两半文本相同，改掉不要的那一半就行");
                    } else {
                        self.toast("这句拆不开：太短，或者是 ASS 字幕（请转成 SRT）");
                    }
                }
                // 右键「删除字幕块」：删掉指针下那句，后面的行号整体前移
                UiAction::DeleteCue(row) => {
                    self.timeline_menu_target = None;
                    let mut ok = false;
                    if let Some(t) = self.table.as_mut() {
                        ok = t.delete_row(row);
                    }
                    if !ok {
                        self.toast("这句删不掉：只剩一句，或者是 ASS 字幕（请转成 SRT）");
                        continue;
                    }
                    // 表格编辑态跟着行号一起挪（删的是前面那行时前移一位）
                    if let Some(t) = self.table.as_mut() {
                        t.editing_row = match t.editing_row {
                            Some(i) if i == row => None,
                            Some(i) if i > row => Some(i - 1),
                            other => other,
                        };
                        t.sel = None;
                        t.sel_rows.clear();
                    }
                    // 正在编辑的那句被删了就退出编辑；删的是前面的句子则行号前移，
                    // 否则输入框会突然套到下一句的文字上
                    if let Some((i, a, b)) = self.caption_snapshot.take() {
                        if i == row {
                            self.caption_editing = false;
                        } else {
                            let j = if i > row { i - 1 } else { i };
                            self.caption_snapshot = Some((j, a, b));
                        }
                    }
                    self.timeline_row = match self.timeline_row {
                        Some(i) if i == row => None,
                        Some(i) if i > row => Some(i - 1),
                        other => other,
                    };
                    self.toast("已删除这一句");
                }
                // 字幕表多选后一次删除：删掉选中的所有行，并同步所有行号状态
                UiAction::DeleteCues(rows) => {
                    self.timeline_menu_target = None;
                    let table_len = self.table.as_ref().map(|t| t.rows.len()).unwrap_or(0);
                    let mut removed: Vec<usize> = rows
                        .into_iter()
                        .filter(|&i| i < table_len)
                        .collect();
                    removed.sort_unstable();
                    removed.dedup();
                    let deleted = self
                        .table
                        .as_mut()
                        .map(|t| t.delete_rows(&removed))
                        .unwrap_or(false);
                    if !deleted {
                        self.toast("所选句子删不掉：至少要留一句，或者是 ASS 字幕（请转成 SRT）");
                        continue;
                    }
                    let shift = |i: usize| -> Option<usize> {
                        if removed.binary_search(&i).is_ok() {
                            None
                        } else {
                            let before = removed.partition_point(|&x| x < i);
                            Some(i - before)
                        }
                    };
                    if let Some(t) = self.table.as_mut() {
                        t.editing_row = t.editing_row.and_then(shift);
                        t.sel = None;
                        t.sel_rows.clear();
                    }
                    if let Some((i, a, b)) = self.caption_snapshot.take() {
                        match shift(i) {
                            Some(j) => self.caption_snapshot = Some((j, a, b)),
                            None => self.caption_editing = false,
                        }
                    }
                    self.timeline_row = self.timeline_row.and_then(shift);
                    self.toast(format!("已删除所选 {} 句", removed.len()));
                }
            }
        }

        perf_phase("actions", t, 12);
        let t_floats = Instant::now();

        // 「添加直播」弹窗：推状态 + 收按钮。放在动作处理之后，
        // 这样点「＋」的那一帧就能把窗口摆出来，不用等下一次重绘。
        self.sync_live_add();
        self.poll_live_add();
        // 「录制」面板走同一条路子（原生浮窗，状态每帧现推）
        self.sync_live_rec();
        self.poll_live_rec();
        // 全屏的「退出全屏」小条：同样每帧看一眼鼠标
        self.sync_fullscreen_bar();
        self.poll_fullscreen_bar();

        // 模型设置窗口：同样放在动作处理之后——点「模型」那一帧就把窗口摆出来
        #[cfg(windows)]
        self.sync_model_win();

        // 视频区矩形换算成客户区物理像素，挪 mpv 的子窗口（老路子）
        perf_phase("floats", t_floats, 10);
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
            // 最小化时 mpv 的 D3D 子窗口会停掉，还原后必须重新显示并重画，
            // 否则子窗口虽然还在原位置，里面却一直是黑的。
            if self.need_video_restore {
                self.need_video_restore = false;
                if std::env::var_os("SUBT_RESTORE_TRACE").is_some() {
                    eprintln!(
                        "[restore] legacy restore rect=({},{} {}x{})",
                        rect.x, rect.y, rect.w, rect.h
                    );
                }
                if let Some(host) = self.video_host.as_mut() {
                    host.restore(rect);
                }
                if let Some(gui) = self.gui.as_mut() {
                    gui.video_rect = rect;
                }
                if let Some(p) = self.player.as_mut() {
                    p.refresh_video();
                }
            }
            if let Some(host) = self.video_host.as_mut() {
                if rect != self.gui.as_ref().unwrap().video_rect {
                    if std::env::var_os("SUBT_RESTORE_TRACE").is_some() {
                        eprintln!(
                            "[restore] host.set_rect ({},{} {}x{})",
                            rect.x, rect.y, rect.w, rect.h
                        );
                    }
                    host.set_rect(rect);
                    self.gui.as_mut().unwrap().video_rect = rect;
                }
                // 纯音频时这个子窗口里什么都画不出来，但它照样盖着主窗口一块：
                // 藏起来，让下面 egui 画的字幕舞台露出来。
                // 空窗口（没开任何媒体）更得藏着——否则 mpv 那块黑底会盖住
                // 中央的 logo 和提示卡，egui 画什么都是白画。
                // 转录设置框是 egui 模态，画面子窗口必须让位，不然它会盖住卡片。
                let staged = !self.media.as_os_str().is_empty()
                    || self.workbench.is_some()
                    || self.live.is_some();
                // 广播（纯音频频道）也是一样：这台子窗口只会铺一块黑，
                // 盖住下面 egui 画的频谱/调频盘，所以一起藏起来。
                let radio = self.live_radio && self.live.is_some();
                host.show(
                    self.has_video && staged && !self.jobs.show_new && !self.music_view && !radio,
                );
            }
        }
        // 画面文字层（mpv OSD）：位置摆好、拖着走、右键删都在这个函数里
        self.tick_ocr_notes(video_rect_pts, ppp);

        // 记下这一帧的视频区：下一帧的 FBO 按它开多大
        if let Some(gui) = self.gui.as_mut() {
            gui.video_rect_pts = video_rect_pts;
        }

        // 方案 2 的编辑层必须排在 mpv 子窗口之上；视频矩形变化后立即同步位置。
        #[cfg(windows)]
        self.sync_caption_editor(video_rect_pts, ppp);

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

        // 画面单击：播放/暂停；右键弹设置卡片。同一套轮询，先判单击再判右键，
        // 顺序无所谓——两者互斥。
        #[cfg(windows)]
        {
            self.poll_video_click(video_rect_pts, ppp);
            self.poll_video_menu(video_rect_pts, ppp);
        }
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

/// 在资源管理器里选中某个文件（音乐曲库「目录」按钮）。
#[cfg(windows)]
fn reveal_in_explorer(path: &str) {
    let _ = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{path}"))
        .spawn();
}

#[cfg(not(windows))]
fn reveal_in_explorer(_path: &str) {}

/// 把后端给的封面 PNG 变成一张 egui 纹理。
fn cover_texture(
    ctx: &egui::Context,
    name: &str,
    png: &[u8],
) -> Option<egui::TextureHandle> {
    let mut decoder = png::Decoder::new(png);
    // 调色板 / 16 位都规整成 8 位，后面按通道数拼 RGBA
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => raw
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => raw.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => raw
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => return None,
    };
    let size = [info.width as usize, info.height as usize];
    if size[0] == 0 || size[1] == 0 || rgba.len() < size[0] * size[1] * 4 {
        return None;
    }
    let img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
    Some(ctx.load_texture(
        format!("music-cover-{name}"),
        img,
        egui::TextureOptions::LINEAR,
    ))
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

/// 1280×800 是首选尺寸，但不能在 1366×768 或高 DPI 小屏上超出工作区。
fn clamp_window_size(preferred: (f32, f32), work_area: Option<(f32, f32)>) -> (f32, f32) {
    let Some((width, height)) = work_area else {
        return preferred;
    };
    (
        preferred.0.min((width - 32.0).max(720.0)),
        preferred.1.min((height - 32.0).max(480.0)),
    )
}

#[cfg(windows)]
fn initial_window_size() -> (f32, f32) {
    // SPI_GETWORKAREA = 0x0030：主显示器工作区，不含任务栏。
    let mut work = crate::win_util::RECT::default();
    let ok = unsafe { crate::win32::SystemParametersInfoW(0x0030, 0, &mut work, 0) != 0 };
    let area = if ok {
        // winit 的 LogicalSize 会按窗口所在显示器的 scale factor 解释；
        // 系统工作区是物理像素，主显示器 DPI 可通过下面的 API 换算。
        let dpi = unsafe { crate::win32::GetDpiForSystem() }.max(96) as f32;
        Some((
            (work.right - work.left) as f32 * 96.0 / dpi,
            (work.bottom - work.top) as f32 * 96.0 / dpi,
        ))
    } else {
        None
    };
    clamp_window_size((1280.0, 800.0), area)
}


#[cfg(not(windows))]
fn initial_window_size() -> (f32, f32) {
    (1280.0, 800.0)
}

/// 按扩展名判断文件类型。
/// 音频名单与原生文件选择框、后端 `/api/media` 保持一致。
/// 窗口四角的圆角（Win11 走 DWM，老系统退到区域裁剪）。
///
/// DWM 只有两档：`ROUND`（系统标准，100% DPI 下 8px）和 `ROUNDSMALL`
/// （4px）。4px 在深色无边框窗口上几乎看不出来，所以用标准档；
/// 再想更大只能自己拿 `SetWindowRgn` 裁，但 GDI 区域是 1-bit 掩码，
/// 圆弧会有锯齿，不值得。
/// 全屏必须清掉——否则整屏播放时四个角会露出桌面。
#[cfg(windows)]
fn set_window_corner(hwnd: isize, round: bool) {
    use crate::win_util::RECT;
    // DWMWA_WINDOW_CORNER_PREFERENCE = 33
    const DWMWA_CORNER: u32 = 33;
    const DO_NOT_ROUND: i32 = 1;
    const ROUND: i32 = 2;
    // Win10 兜底：CreateRoundRectRgn 收的是椭圆直径，所以乘 2
    const FALLBACK_R: i32 = 8;

    let h = hwnd as *mut std::ffi::c_void;
    if h.is_null() {
        return;
    }
    unsafe {
        let pref = if round { ROUND } else { DO_NOT_ROUND };
        let dwm_ok = crate::win32::DwmSetWindowAttribute(
            h,
            DWMWA_CORNER,
            &pref as *const i32 as *const _,
            4,
        ) >= 0;
        if dwm_ok {
            // DWM 接管了；清掉可能残留的区域，别叠两层裁剪
            crate::win32::SetWindowRgn(h, std::ptr::null_mut(), true);
            return;
        }
        if round {
            let mut rc = RECT::default();
            if crate::win32::GetClientRect(h, &mut rc) {
                let (w, hgt) = (rc.right - rc.left, rc.bottom - rc.top);
                let rgn = crate::win32::CreateRoundRectRgn(
                    0,
                    0,
                    w + 1,
                    hgt + 1,
                    FALLBACK_R * 2,
                    FALLBACK_R * 2,
                );
                crate::win32::SetWindowRgn(h, rgn, true);
            }
        } else {
            crate::win32::SetWindowRgn(h, std::ptr::null_mut(), true);
        }
    }
}

#[cfg(not(windows))]
fn set_window_corner(_hwnd: isize, _round: bool) {}

/// 拖入文件夹时最多收多少个媒体：一季番剧加花絮绰绰有余。
/// 再多就不是「拖进来看看」，而是批处理——那该走任务队列慢慢排
const DROP_FOLDER_LIMIT: usize = 200;

/// 展开文件夹里的音视频（只一层），按文件名排序，返回 (列表, 超出上限的个数)。
fn collect_folder_media(dir: &Path, limit: usize) -> Result<(Vec<PathBuf>, usize), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("读不了这个文件夹：{e}"))?;
    let mut all: Vec<PathBuf> = Vec::new();
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_file() {
            continue;
        }
        if matches!(classify_media(&p), MediaKind::Video | MediaKind::Audio) {
            all.push(p);
        }
    }
    // 资源管理器按名字排，read_dir 的顺序随文件系统走；先排序再截断，
    // 否则「前 200 个」是随机的 200 个，用户会以为漏文件
    all.sort_by(|a, b| name_key(a).cmp(&name_key(b)));
    let extra = all.len().saturating_sub(limit);
    all.truncate(limit);
    Ok((all, extra))
}

fn name_key(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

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

/// 查询串里放 Windows 路径：`\`、`:`、空格都要转义，否则后端收到的路径是断的
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 调后端 `/api/translate`：本地字幕没有任务，直接把原文送过去翻。
/// 返回逐条译文；句数由调用方核对，后端保证一一对应。
fn translate_local_text(ep: &http::Endpoint, body: &str) -> Result<Vec<String>, String> {
    // 模型在本地推理，慢在算力不在网络：超时给足，别让长片断在半路
    let resp = http::post_json(ep, "/api/translate", body, Duration::from_secs(1800))
        .map_err(|e| format!("连接后端失败：{e}"))?;
    if !resp.is_ok() {
        return Err(format!("后端返回 HTTP {}", resp.status));
    }
    let v =
        json::Value::parse(&resp.text()).ok_or_else(|| "翻译结果不是有效 JSON".to_string())?;
    let arr = v
        .get("translations")
        .and_then(|x| x.as_array())
        .ok_or_else(|| "翻译结果缺少 translations".to_string())?;
    Ok(arr
        .iter()
        .map(|x| x.as_str().unwrap_or("").to_string())
        .collect())
}

/// 挂字幕时要不要顺手建本地编辑表：只有「独立播放、没有任务」才建。
/// 任务字幕（`from_workbench`）永远只更新画面显示，编辑来源依旧是任务表。
fn should_install_local_table(from_workbench: bool, has_workbench: bool) -> bool {
    !from_workbench && !has_workbench
}

/// 同目录找同名字幕（.ass/.srt）
fn find_sibling_subtitle(media: &Path) -> Option<PathBuf> {
    let stem = media.file_stem()?.to_string_lossy().to_string();
    let dir = media.parent()?;
    // ASS 优先（港片双语样式在那儿）
    const EXTS: [&str; 4] = ["ass", "srt", "ssa", "vtt"];
    // 1) 完全同名：片子.ass
    for ext in EXTS {
        let p = dir.join(format!("{stem}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    // 2) 带语言/来源后缀：片子.chs.srt、片子.zh-CN.ass、片子.简体.ass……
    //    下载站的字幕几乎都长这样，只认完全同名会一份都配不上。
    let prefix = format!("{stem}.");
    let rd = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(u8, u8, String, PathBuf)> = None;
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        // 前缀必须一模一样，且后面还要有「中间段.扩展」
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let Some(ext_rank) = EXTS.iter().position(|e| *e == ext) else {
            continue;
        };
        let mid_len = rest.len().saturating_sub(ext.len() + 1);
        let mid = rest[..mid_len].to_ascii_lowercase();
        // 简中优先，繁中次之，其余（eng/jpn 之类）最后
        let lang_rank = if ["chs", "zh", "chi", "zh-cn", "zh-hans", "sc", "简", "中文"]
            .iter()
            .any(|k| mid.contains(k))
        {
            0
        } else if ["cht", "tc", "zh-tw", "zh-hk", "zh-hant", "繁"]
            .iter()
            .any(|k| mid.contains(k))
        {
            1
        } else {
            2
        };
        let key = (lang_rank, ext_rank as u8, name.clone(), path);
        if best
            .as_ref()
            .map(|b| (key.0, key.1, &key.2) < (b.0, b.1, &b.2))
            .unwrap_or(true)
        {
            best = Some(key);
        }
    }
    best.map(|b| b.3)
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
        let initial_size = initial_window_size();
        let mut attrs = Window::default_attributes()
            .with_title(self.title.clone())
            // 无系统装饰：顶栏就是标题栏，窗口按钮画在顶栏右端
            // （置顶 / 最小化 / 最大化 / 全屏 / 关闭）。
            // 拖动由顶层开始拖、改大小由 ui.rs 的 8 条拖边区接管。
            .with_decorations(false)
            // 起手给一个宽松的下限；真正的下限由 ui.rs 按「右侧那栏开没开」
            // 动态下发（关栏 420×260，开栏 720×480），竖屏视频才能缩到手机比例。
            .with_min_inner_size(winit::dpi::LogicalSize::new(420.0, 260.0))
            .with_inner_size(winit::dpi::LogicalSize::new(initial_size.0, initial_size.1));
        // 任务栏 / Alt+Tab 的图标：无边框窗口没有系统标题栏，只能从这里给
        match winit::window::Icon::from_rgba(ICON_RGBA.to_vec(), 64, 64) {
            Ok(icon) => attrs = attrs.with_window_icon(Some(icon)),
            Err(e) => eprintln!("窗口图标没装上：{e}"),
        }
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

        // 顶栏设置按钮的下拉菜单：独立 owner 浮窗，压在 mpv 画面子窗口之上。
        // 建失败不致命——只是没有那个按钮，设置仍可从任务中心等入口到达。
        #[cfg(windows)]
        {
            self.settings_float = settings_float::FloatSettings::new(hwnd);
            self.speed_menu = speed_menu::SpeedMenu::new(hwnd);
            self.timeline_menu = timeline_menu::TimelineMenu::new(hwnd);
            self.live_add = live_add::LiveAdd::new(hwnd);
            self.live_rec_win = live_rec_win::LiveRecWin::new(hwnd);
            self.fs_bar = fullscreen_bar::Bar::new(hwnd);
            self.model_win = model_win::ModelWin::create(hwnd);
        }

        // 四角小圆角：Win11 交给 DWM（缩放、DPI、最大化都自动跟）
        set_window_corner(hwnd as isize, true);

        // 拖边改大小的自定义循环（win_resize.rs）要知道操作的是哪个窗口
        #[cfg(windows)]
        win_resize::attach(hwnd as isize);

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
        // 记下起手尺寸：第一次拖边框时才有「旧尺寸」可算缩放比
        if let Some(w) = self.window.as_ref() {
            let s = w.inner_size();
            self.last_client = Some((s.width, s.height));
        }
        self.gui = Some(gui);
        // 空画面的 logo 纹理：gui 建好之后才有 egui 上下文可挂
        self.logo = self.gui.as_ref().and_then(|g| g.logo.clone());

        if self.load_initial_media().is_err() {
            elwt.exit();
            return;
        }

        // --live：不用点右键菜单也能直接开播（快捷方式 / 测试都走这条）
        if let Some(text) = self.startup_live.take() {
            self.submit_live(text);
        }

        self.sync_speed_to_engine();
        self.update_frame_pacing();
        // 上次关掉「字幕显示」的话，开局就别把字幕亮出来
        self.apply_sub_visible();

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
        // 拖窗口 / 拖边缩放时主循环可能还没到出帧，菜单得马上跟着挪，
        // 否则它会停在原地、看起来和窗口脱开。
        #[cfg(windows)]
        if matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
            self.nudge_settings_float();
            // 倍速卡片挂着的是「按钮在哪」这个绝对位置，窗口一动就过时了：
            // 直接收掉，别留一张飘在原处的卡片。
            if let Some(m) = self.speed_menu.as_ref() {
                m.close();
            }
            // 时间轴菜单挂在「指针在哪」上，窗口一动就错位，同样直接收掉。
            if let Some(m) = self.timeline_menu.as_ref() {
                m.close();
            }
            self.timeline_menu_target = None;
            self.live_menu_target = None;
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
            // 鼠标在窗口里按下：设置菜单/模型窗口这类浮层，点别处就收。
            #[cfg(windows)]
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.dismiss_floats_on_press(),
            WindowEvent::CloseRequested => {
                self.exit_requested = true;
                if self.prepare_exit() {
                    elwt.exit();
                }
            }
            WindowEvent::Resized(size) => {
                // Windows 最小化时客户区不一定变 0×0，常见的是一个极小的
                // 「图标尺寸」（如 160×28）。只看 0×0 会把它当成一次普通缩放，
                // 把视频子窗口按比例放大到离谱的尺寸；所以用系统真实的最小化状态判断。
                let iconic = self.window_is_minimized();
                if std::env::var_os("SUBT_RESTORE_TRACE").is_some() {
                    eprintln!(
                        "[restore] Resized {}x{} iconic={} minimized={} need={}",
                        size.width,
                        size.height,
                        iconic,
                        self.window_minimized,
                        self.need_video_restore
                    );
                }
                if iconic || size.width == 0 || size.height == 0 {
                    self.window_minimized = true;
                    // 最小化时不做按比例预估，也不把 last_client 写成图标尺寸；
                    // 等真正还原后的真实尺寸到来时再走恢复流程。
                    if let Some(g) = self.gui.as_mut() {
                        use glutin::surface::GlSurface;
                        let w = std::num::NonZeroU32::new(size.width.max(1)).unwrap();
                        let h = std::num::NonZeroU32::new(size.height.max(1)).unwrap();
                        g.surface.resize(&g.context, w, h);
                    }
                    return;
                }
                if self.window_minimized {
                    self.window_minimized = false;
                    self.force_video_redraw = true;
                    self.need_video_restore = true;
                }
                // 尺寸变了，GL surface 要跟上
                if let Some(g) = self.gui.as_mut() {
                    use glutin::surface::GlSurface;
                    let w = std::num::NonZeroU32::new(size.width.max(1)).unwrap();
                    let h = std::num::NonZeroU32::new(size.height.max(1)).unwrap();
                    g.surface.resize(&g.context, w, h);
                }
                // 拖边框时 Windows 连发 WM_SIZE，中间等不到下一帧 egui 布局：
                // 画面子窗口还停在旧尺寸，露出来的那一圈就是黑边。
                // 这里按新旧客户区的比例先把子窗口挪过去（下一帧再被精确布局覆盖），
                // 顺带立刻请求一帧，整条界面跟着一起动。
                let old = self.last_client.replace((size.width, size.height));
                if let (Some((ow, oh)), Some(g)) = (old, self.gui.as_ref()) {
                    if ow > 0 && oh > 0 && (ow, oh) != (size.width, size.height) {
                        let r = g.video_rect;
                        let sx = size.width as f32 / ow as f32;
                        let sy = size.height as f32 / oh as f32;
                        let scaled = HostRect {
                            x: (r.x as f32 * sx).round() as i32,
                            y: (r.y as f32 * sy).round() as i32,
                            w: (r.w as f32 * sx).round() as i32,
                            h: (r.h as f32 * sy).round() as i32,
                        };
                        if scaled.w >= 16 && scaled.h >= 16 {
                            if let Some(host) = self.video_host.as_mut() {
                                host.set_rect(scaled);
                            }
                        }
                    }
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
                // Win10 的兜底圆角是区域裁剪，尺寸一变就得按新客户区重设；
                // Win11 走 DWM，这次调用里面直接返回，几乎没有开销。
                set_window_corner(self.hwnd(), !self.fullscreen);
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
        // 最小化期间有些系统路径不发 0×0 的 Resized，这里按窗口真实状态兜底：
        // 一旦从未最小化变成已最小化，或反过来，就记下状态转换。
        let minimized = self.window_is_minimized();
        if minimized {
            self.window_minimized = true;
        } else if self.window_minimized {
            self.window_minimized = false;
            self.force_video_redraw = true;
            self.need_video_restore = true;
            if std::env::var_os("SUBT_RESTORE_TRACE").is_some() {
                eprintln!("[restore] about_to_wait detected restore");
            }
        }
        // 拖边改大小：按这一帧的鼠标位置把窗口摆过去（见 win_resize.rs）。
        // 必须排在画 UI 之前——这一帧的排版、GL 绘制和 mpv 子窗口就都直接
        // 按新尺寸走，不会出现「窗口已经变大、内容还停在旧尺寸」的黑边。
        #[cfg(windows)]
        {
            // 全屏 / 最大化时不挂拖边（egui 那边也是同样条件）
            let resizable = !self.fullscreen
                && !self
                    .window
                    .as_ref()
                    .is_some_and(|w| w.is_maximized());
            // 先收「刚按在窗口边带上」的按下（视频子窗口盖住的左右两边
            // egui 收不到，只能全局判），再按这一帧的鼠标位置摆窗口
            let ppp = self
                .gui
                .as_ref()
                .map(|g| g.ctx.pixels_per_point())
                .unwrap_or(1.0);
            let m = ui::min_inner_size(self.show_playlist, self.edit_mode);
            win_resize::poll_press((m.x * ppp, m.y * ppp), ppp, resizable);
            if win_resize::tick() {
                // 窗口已经挪好：客户区尺寸当场同步给 last_client，下一轮补发的
                // Resized 事件看到新旧尺寸相同，就会跳过「按比例预估子窗口」那一支
                // （那一支是给系统拖边时没帧可画准备的，自己拖边时每帧都在重排）。
                if let Some(w) = self.window.as_ref() {
                    let s = w.inner_size();
                    self.last_client = Some((s.width, s.height));
                    if let Some(g) = self.gui.as_mut() {
                        use glutin::surface::GlSurface;
                        if let (Some(nw), Some(nh)) = (
                            std::num::NonZeroU32::new(s.width.max(1)),
                            std::num::NonZeroU32::new(s.height.max(1)),
                        ) {
                            g.surface.resize(&g.context, nw, nh);
                        }
                    }
                }
                set_window_corner(self.hwnd(), !self.fullscreen);
            }
        }
        self.poll_style_results();
        self.poll_models_results();
        self.tick_model_lib();
        self.poll_live_results();
        self.poll_table_load();
        self.poll_backend_startup();
        self.poll_local_translate();
        self.poll_local_waveform();
        self.poll_offset_save();
        self.poll_exports();
        self.poll_job_mutations();
        self.poll_jobs();
        // 卡片上的任务状态、阶段、进度全来自这份列表，它不刷新卡片就是死的：
        // 只看「语言还没拿到」时拉一次，等于启动那一刻的快照定终身——
        // 转录跑完、字幕存好，卡片还停在旧状态（或者干脆一片空白）。
        // 现在只要有人可能在看就周期性拉（request_refresh 自带 3 秒节流）。
        let watching = self.show_playlist
            || self.jobs.creating
            || self.jobs.jobs.iter().any(|j| j.is_running());
        if self.jobs.status.languages.is_empty() || watching {
            // 语言清单只有 /api/status 有：字幕表和转录表单都要用，
            // 拿不到就退回内置的几种语言。
            self.jobs.request_refresh(&self.backend, false);
        }
        // 任务中心面板撤掉后，它的全局提示改走顶栏 toast：
        // 列表读取失败只报一次（同一句不重复刷），操作进度照报。
        if let Some(err) = self.jobs.error.clone() {
            if self.last_jobs_error.as_deref() != Some(err.as_str()) {
                self.toast(format!("任务列表：{err}"));
                self.last_jobs_error = Some(err);
            }
        } else {
            self.last_jobs_error = None;
        }
        if let Some(notice) = self.jobs.notice.take() {
            self.toast(notice);
        }

        // ---- 外部命令（AI 接入）----
        self.drain_control();
        if self.exit_requested && self.prepare_exit() {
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
                    // 转录设置框开着、而且还没指定文件时，把刚加载的这个填进去；
                    // 右键指定的那一条不能被覆盖。
                    if self.jobs.show_new && self.jobs.form.paths.is_empty() {
                        self.jobs.form.paths = self.current_media_path().into_iter().collect();
                    }
                    // 某些 mpv 版本/配置会在换文件后重置 speed，重新写一次。
                    self.sync_speed_to_engine();
                    // 这时候 track-list 才可靠：顺便定一下有没有画面
                    let probe = self.player.as_ref().and_then(|p| p.video_stream());
                    self.note_video_stream(probe);
                    // 字幕和跳转都得等文件真正加载完再做
                    if let Some(sub) = self.pending_subtitle.take() {
                        eprintln!("外挂字幕：{}", sub.display());
                        self.attach_subtitle(&sub, false);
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
                EngineEvent::EndFile(reason) => {
                    // 只有 EOF / ERROR 是「真的结束了」。我们发现过一个大坑：
                    // loadfile 换片时旧文件会发一条 STOP/REDIRECT 的 END_FILE，
                    // 原来一律当结束处理，结果刚打开的直播立刻被 stop_live 停掉，
                    // 画面停在 00:00:00 —— 看起来像「直播播不了」。
                    let real_end = reason == crate::mpv::ffi::MPV_END_FILE_REASON_EOF
                        || reason == crate::mpv::ffi::MPV_END_FILE_REASON_ERROR;
                    if real_end {
                        eprintln!("播放结束");
                        // 直播断了（CDN 掉线、主播下播）也要说清楚，
                        // 否则界面一直写「直播中」，画面却是黑的
                        if self.live.is_some() {
                            self.stop_live();
                            self.toast("直播断开了（主播下播或网络中断）");
                        }
                        // 看完了就把断点删掉，下次从头开始
                        if !self.position_key.is_empty() {
                            let key = self.position_key.clone();
                            self.positions.forget(&key);
                            self.positions.save();
                            clear_last_played_if_matches(&key);
                        }
                        // 放完的是一首歌：按音乐栏选的方式接着来
                        if reason == crate::mpv::ffi::MPV_END_FILE_REASON_EOF {
                            // 正在放的是选中这首歌的音频（整曲/分轨/独奏混音）：先记「已播完」，
                            // 若后面真的重播或接了下一首，会把标记清掉；没清掉就停在结尾等再按播放
                            let song_here = self
                                .music_sel
                                .as_ref()
                                .and_then(|id| self.music.songs.iter().find(|s| &s.id == id))
                                .is_some_and(|s| self.media_is_song_audio(s));
                            if song_here {
                                self.music_ended = true;
                            }
                            // 放完的是一条分轨：单曲循环才重播，顺序/列表都不接下一首整歌
                            let on_stem = self.music.songs.iter().any(|s| {
                                s.stems
                                    .iter()
                                    .any(|st| same_media_path(&self.media, Path::new(&st.file)))
                            });
                            if on_stem {
                                if self.music_repeat == MusicRepeat::One {
                                    if let Some(p) = self.player.as_mut() {
                                        let _ = p.seek(0.0);
                                        let _ = p.set_pause(false);
                                    }
                                    self.music_ended = false;
                                }
                            } else if let Some(i) = self.current_music_index() {
                                match self.music_repeat {
                                    MusicRepeat::One => {
                                        if let Some(p) = self.player.as_mut() {
                                            let _ = p.seek(0.0);
                                            let _ = p.set_pause(false);
                                        }
                                        self.music_ended = false;
                                    }
                                    MusicRepeat::Off => self.advance_music(i, false),
                                    MusicRepeat::All => self.advance_music(i, true),
                                }
                            }
                        }
                    }
                }
                EngineEvent::Idle => {}
                EngineEvent::Error(msg) => eprintln!("引擎错误：{msg}"),
            }
        }

        // 无窗口 AI 模式没有 draw_ui，但仍要持续推进 mpv 事件循环，
        // 否则属性缓存和 FileLoaded 处理都不会更新。
        if self.no_window {
            // 无窗口模式也要收割保存线程；EOF/quit 的退出请求可能正在等它。
            self.flush_table_edits();
            if self.exit_requested && self.prepare_exit() {
                elwt.exit();
                return;
            }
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
        // 识图结果（后台线程 → 通道）：单行直接插，多行弹选择框
        self.tick_ocr();
        // 全片识图：一格一格收结果，扫完自己收工
        self.tick_ocr_scan();
        if self.exit_requested && !self.no_window && self.prepare_exit() {
            // 退出前把托管起来的 app-host 带走：否则播放器关掉了，名册上
            // 还挂着"这个人在线"在慢慢跑心跳。
            self.yao.stop();
            elwt.exit();
            return;
        }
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

        // ---- 模型清单 / 硬件分档：启动时也拉一次 ----
        // 分档说的是「这台机器能不能同时跑识别和翻译」。不开面板也该知道：
        // 配置不够时这里会弹一次提醒（见 warn_plan_once），串行档则不打扰。
        if self.models.is_none() && self.last_models_try.elapsed() >= Duration::from_secs(5) {
            self.last_models_try = Instant::now();
            self.fetch_models();
        }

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
                // 逐秒位置日志在长时间播放时没有用途；由 SUBT_PLAYER_PERF 打开。
                if perf_logging_enabled() && line != self.last_line {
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
        // 正常关闭路径会在 prepare_exit 中先保存；这里不再用一次可能阻塞或
        // 失败后仍退出的同步请求覆盖状态。无界面模式在 about_to_wait 同样保护。
        if self.table.as_ref().map(|t| t.dirty || t.saving).unwrap_or(false) {
            eprintln!("警告：退出时仍有未确认的字幕修改（正常关闭路径应已拦截）");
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
    // 空画面中央的 logo：编译期嵌进 exe 的 PNG
    let logo = logo::install(&ctx);
    if logo.is_none() {
        eprintln!("警告：logo 解码失败，空画面只显示提示卡");
    }
    // 配色 / 圆角 / 间距 / 字阶：默认视觉太像调试工具，见 theme.rs
    theme::apply(&ctx);

    Ok(Gui {
        ctx,
        egui_glow,
        logo,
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

/// 按显示器刷新率安排 UI 帧。取 30–60Hz：
/// 低于 30Hz 会让进度/字幕高亮明显发涩；高于 60Hz 对校对界面收益很小，
/// 却会显著增加 CPU、输入法/表格和 OpenGL 绘制负担（长时间直播更明显）。
fn frame_interval_for_refresh(millihertz: Option<u32>) -> Duration {
    let mhz = millihertz.unwrap_or(60_000).clamp(30_000, 60_000);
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
    // GUI 子系统下从终端调用时要自己把控制台接回来（管道调用不受影响）
    attach_console_if_cli();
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

/// 「没有模型」类错误统一改成一句能照着做的话。
/// 后端会回「模型缺失（models/ocr）」「找不到翻译模型: xxx」「模型库里没有这个模型」
/// 这类只对开发者有意义的原文，直接弹给用户只会像 bug；这里换成去设置面板下载。
fn model_hint(msg: &str) -> String {
    const TIP: &str = "还没有可用模型：请到「设置 → 模型」面板里下载（下载后自动生效）";
    if msg.contains(TIP) {
        return msg.to_string();
    }
    let lower = msg.to_ascii_lowercase();
    let mentions = msg.contains("模型") || lower.contains("model") || lower.contains(".onnx");
    let missing = [
        "缺失", "找不到", "没有", "不存在", "未设置", "未下载", "未就绪", "到齐", "not found",
        "missing",
    ]
    .iter()
    .any(|k| msg.contains(k) || lower.contains(k));
    if mentions && missing {
        TIP.to_string()
    } else {
        msg.to_string()
    }
}

/// 录制大小：1 GB 以下给 MB，再大给 GB（一位小数）。
fn human_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let n = bytes as f64;
    if n >= 1024.0 * MB {
        format!("{:.2} GB", n / 1024.0 / MB)
    } else {
        format!("{:.1} MB", n / MB)
    }
}

/// 启动失败时给用户看的一句话：能照着做的，不要「错误码 + 日志路径」。
fn backend_hint(err: &str) -> String {
    let missing = err.contains("源码目录") || err.contains("运行时");
    if missing {
        "这台机器上没找到后端文件（app/ 与 Python 运行时），直播、识图、翻译先不可用；放本地视频不受影响".into()
    } else if err.contains("超过") || err.contains("退出") {
        "后端启动比平时慢，正在后台重试；字幕和翻译稍后会自动可用".into()
    } else {
        "后端暂时没起来，正在后台重试；本地播放不受影响".into()
    }
}

/// 上次任务恢复用：没做完就接着打开任务，做完了就打开它那份片子。
fn restore_targets(
    ep: &http::Endpoint,
    restore: Option<String>,
) -> (Option<String>, Option<PathBuf>, Option<PathBuf>) {
    match restore {
        Some(id) => match job_state(ep, &id) {
            Some(p) if p.unfinished => (Some(id), None, None),
            Some(p) => {
                let sub = p.saved.filter(|s| s.is_file());
                let media = p.source.filter(|p| p.is_file()).or_else(last_played_media);
                (None, media, sub)
            }
            None => (None, last_played_media(), None),
        },
        None => (None, last_played_media(), None),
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

    if args.describe {
        // 能力清单：一份机器可读的自述，打完就走，不启动后端或加载 mpv。
        println!("{}", caps::manifest("").to_json());
        return Ok(());
    }
    // 命令行转录：整条链路走 HTTP，不碰 mpv，也不建窗口
    if let Some(t) = args.transcribe.clone() {
        return cli::run(&t);
    }
    // AI 接入模式、工作台模式、或者干脆没给文件（开空窗口等用户点「新建转录」）
    if args.workbench.is_none()
        && args.control.is_none()
        && !args.media.as_os_str().is_empty()
        && !args.media.exists()
    {
        return Err(anyhow!("文件不存在：{}", args.media.display()));
    }

    // 双击 exe（一个参数都没有）时接着上次的工作台任务。显式传入的
    // --workbench-url 优先，不能被上次任务的旧地址覆盖。
    let restore_last_job = args.workbench.is_none()
        && args.control.is_none()
        && !args.describe
        && !args.no_window
        && args.media.as_os_str().is_empty()
        && args.subtitle.is_none()
        && args.live.is_none();
    let last_job = if restore_last_job { load_last_job() } else { None };
    if !args.workbench_url_explicit {
        if let Some((_, url)) = last_job.as_ref() {
            args.workbench_url = url.clone();
        }
    }

    // 工作台后端地址：AI 接入时也用它（不绑定任务也能列任务、翻字幕）
    let mut backend_ep = http::Endpoint::parse(&args.workbench_url)
        .map_err(|e| anyhow!("工作台地址不对：{e}"))?;

    // 先把本机后端拉起来再开窗：窗口先出来、后端后起来的话，用户第一眼
    // 就是「连不上」，像播放器坏了。后端实测 <2s 就绪，等一下比先报错划算；
    // 万一起不来，开窗时只给一句能照着做的话，后台继续重试。
    let mut owned_backend: Option<backend::OwnedBackend> = None;
    let mut startup_hint: Option<String> = None;
    if args.control.is_none() && !args.no_window {
        match backend::ensure(&mut backend_ep) {
            Ok(owned) => owned_backend = owned,
            Err(e) => {
                eprintln!("本机后端不可用：{e}");
                startup_hint = Some(backend_hint(&e));
            }
        }
    }

    let (backend_ready_tx, backend_ready_rx) = mpsc::channel();
    let startup_restore_job = if restore_last_job {
        last_job.as_ref().and_then(|(id, url)| {
            (args.workbench_url == *url || args.workbench_url_explicit).then(|| id.clone())
        })
    } else {
        None
    };
    // 上次任务/上次片子：后端已就绪的这一路现在就查，仍然走后台不挡首帧。
    if args.control.is_none() && !args.no_window && startup_hint.is_none() {
        let ep = backend_ep.clone();
        let tx = backend_ready_tx.clone();
        let restore = startup_restore_job.clone();
        std::thread::spawn(move || {
            let (restore_job, restore_media, restore_subtitle) = restore_targets(&ep, restore);
            let _ = tx.send(BackendStartup {
                owned: None,
                restore_job,
                restore_media,
                restore_subtitle,
                error: None,
            });
        });
    }
    // 第一波没起来：每 5 秒再试一次，成功后才补上「恢复上次任务」，
    // 免得用户一直看到「后端不可用」，也免得重试成功却回不到原来的片子。
    if args.control.is_none() && !args.no_window && startup_hint.is_some() {
        let mut ep = backend_ep.clone();
        let tx = backend_ready_tx.clone();
        let restore = startup_restore_job.clone();
        std::thread::spawn(move || {
            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_secs(5));
                if let Ok(owned) = backend::ensure(&mut ep) {
                    let (restore_job, restore_media, restore_subtitle) =
                        restore_targets(&ep, restore.clone());
                    let _ = tx.send(BackendStartup {
                        owned,
                        restore_job,
                        restore_media,
                        restore_subtitle,
                        error: None,
                    });
                    return;
                }
            }
        });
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
    let new_job_prefs = jobs::NewJobPrefs {
        language: prefs.get_or("new_job_language", "auto").to_string(),
        asr_engine: prefs.get_or("new_job_engine", "qwen3").to_string(),
        auto_save: prefs.get_or("new_job_auto_save", "true") != "false",
        save_kind: prefs.get_or("new_job_save_kind", "bilingual").to_string(),
        save_fmt: table::norm_fmt(prefs.get_or("new_job_save_fmt", "ass")).to_string(),
        drag_creates_job: prefs.get_or("drag_creates_job", "false") == "true",
    };
    // 上次记下的「只看原文 / 只看译文」接着用：先于第一次轮询设好，
    // 免得开局先拉一份双语再换一次。
    let workbench = workbench.map(|mut wb| {
        wb.set_mode(prefs.get_or("sub_display", "bilingual"));
        wb
    });
    let sub_display = prefs.get_or("sub_display", "bilingual").to_string();
    // 界面语言：默认跟随系统，用户选过就记住。先设好，第一帧就是对的。
    let lang_pref = prefs.get_or("ui_lang", "auto").to_string();
    crate::i18n::set_current(crate::i18n::resolve(&lang_pref));
    let (style_tx, style_rx) = mpsc::channel();
    let (models_tx, models_rx) = mpsc::channel();
    let (live_tx, live_rx) = mpsc::channel();
    let (live_scan_tx, live_scan_rx) = mpsc::channel();
    let (table_load_tx, table_load_rx) = mpsc::channel();
    let (export_tx, export_rx) = mpsc::channel();
    let (job_mutation_tx, job_mutation_rx) = mpsc::channel();
    let (offset_tx, offset_rx) = mpsc::channel();
    let (local_translate_tx, local_translate_rx) = mpsc::channel();
    let (ocr_translate_tx, ocr_translate_rx) = mpsc::channel();
    let (cue_translate_tx, cue_translate_rx) = mpsc::channel();
    let (wave_tx, wave_rx) = mpsc::channel();
    let (music_tx, music_rx) = mpsc::channel();
    let mut app = PlayerApp {
        window: None,
        player: None,
        video_host: None,
        last_client: None,
        dll,
        media: args.media.clone(),
        subtitle: args.subtitle.clone(),
        mute: args.mute,
        speed,
        pause: args.pause,
        title: if args.media.as_os_str().is_empty() {
            "SubPlayer".to_string()
        } else {
            format!(
                "SubPlayer — {}",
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
        always_on_top: false,
        settings_open: false,
        settings_dismissed_at: None,
        settings_page: SettingsPage::Menu,
        settings_btn_x: None,
        playlist_tab: 0,
        pl_drag: None,
        pl_moved: false,
        live_list: live_list::LiveList::load_default(),
        live_menu_target: None,
        live_rec_open: false,
        live_rec_target: None,
        live_rec_fired: None,
        live_auto_skip: None,
        fs_bar: None,
        fs_cursor: None,
        fs_move_at: None,
        fs_restore: None,
        playlist_menu_target: None,
        playlist_menu_actions: Vec::new(),
        live_scan_tx,
        live_scan_rx,
        live_scan_in_flight: false,
        live_scan_since: Instant::now(),
        live_scan_due: Instant::now() + LIVE_SCAN_EVERY,
        live_recs: Vec::new(),
        live_rec_in_flight: None,
        mods: winit::keyboard::ModifiersState::empty(),
        show_playlist: false,
        logo: None,
        engine_desc: String::new(),
        pending_subtitle: None,
        workbench,
        sub_display,
        lang_pref,
        sub_visible: prefs.get_or("sub_visible", "true") != "false",
        backend: backend_ep,
        _owned_backend: owned_backend,
        backend_ready_rx,
        backend_ready_tx: backend_ready_tx.clone(),
        startup_restore_job,
        jobs: {
            let mut center = jobs::Center::new();
            center.apply_prefs(new_job_prefs.clone());
            center
        },
        job_prefs_saved: new_job_prefs,
        last_jobs_error: None,
        wb_status,
        wb_source: String::new(),
        table: None,
        table_load_rx,
        table_load_tx,
        table_load_in_flight: None,
        table_load_generation: 0,
        ocr_io: ocr::Io::default(),
        ocr_in_flight: false,
        ocr_at: 0.0,
        ocr_pick: None,
        ocr_scan: None,
        ocr_frame_size: (0, 0),
        ocr_translate_tx,
        ocr_translate_rx,
        cue_translate_tx,
        cue_translate_rx,
        ocr_notes: Vec::new(),
        ocr_notes_file: None,
        ocr_notes_dirty: false,
        ocr_notes_at: None,
        ocr_notes_generation: 0,
        notes_tab: false,
        ocr_osd_sig: 0,
        ocr_osd_live: false,
        ocr_drag: None,
        ocr_grab: None,
        ocr_hover: None,
        ocr_lbtn: false,
        ocr_rbtn: false,
        force_table_mode: false,
        pending_after_save: None,
        pending_switch: None,
        export_rx,
        export_tx,
        job_mutation_rx,
        job_mutation_tx,
        job_mutation_in_flight: false,
        local_translate_rx,
        local_translate_tx,
        local_translate_lang: None,
        wave_tx,
        wave_rx,
        track_waves: std::collections::HashMap::new(),
        track_wave_loading: std::collections::HashSet::new(),
        music_tracks_id: None,
        music_solo: Vec::new(),
        music_mix_path: None,
        music_ended: false,
        music_prev_video: None,
        local_translate_done: 0,
        local_translate_total: 0,
        table_generation: 0,
        local_translate_request: 0,
        workbench_generation: 0,
        offset_edit_at: None,
        offset_pending: None,
        offset_in_flight: None,
        offset_failures: 0,
        offset_tx,
        offset_rx,
        edit_mode: SubtitleEditMode::Off,
        timeline_row: None,
        timeline_view_start: 0.0,
        timeline_view_span: 0.0,
        waveform: None,
        timeline_menu: None,
        timeline_menu_target: None,
        caption_editing: false,
        caption_snapshot: None,
        #[cfg(windows)]
        caption_commands: Rc::new(RefCell::new(Vec::new())),
        #[cfg(windows)]
        caption_editor: None,
        sub_style: style::SubStyle::default(),
        settings_float: None,
        #[cfg(windows)]
        model_win: None,
        model_open: false,
        style_edit_at: None,
        style_loaded: false,
        last_style_try: Instant::now() - Duration::from_secs(10),
        style_rx,
        style_tx,
        style_load_in_flight: false,
        style_save_in_flight: false,
        models: None,
        model_lib: None,
        models_rx,
        models_tx,
        models_load_in_flight: false,
        models_save_in_flight: false,
        lib_in_flight: false,
        lib_warned: false,
        lib_state_sig: String::new(),
        pending_pick: None,
        pending_model_delete: None,
        lib_poll_at: Instant::now(),
        last_models_try: Instant::now() - Duration::from_secs(10),
        plan_warned: false,
        plan_checking: false,
        plan_fallback: String::new(),
        music: music::State::default(),
        music_form: music::Form::default(),
        music_search: String::new(),
        music_rename: String::new(),
        music_rename_on: false,
        music_cover: None,
        music_cover_png: None,
        music_view: false,
        music_sel: None,
        music_progress: None,
        music_busy: false,
        music_score: None,
        music_score_tab: false,
        music_score_paper: true,
        music_repeat: MusicRepeat::Off,
        music_poll_at: Instant::now(),
        music_rx: music_rx,
        music_tx: music_tx,
        music_in_flight: false,
        media_loaded: false,
        live: None,
        live_url: None,
        live_open: false,
        live_input: String::new(),
        live_tab: 0,
        live_channels: Vec::new(),
        live_keep: false,
        live_radio: false,
        live_want_title: None,
        live_busy: false,
        live_bps: 0.0,
        live_level: 0.0,
        live_wave: Vec::new(),
        radio_bars: Vec::new(),
        radio_peaks: Vec::new(),
        radio_meter_at: Instant::now(),
        live_level_due: Instant::now(),
        live_level_in_flight: false,
        live_speed_due: Instant::now(),
        live_msg: String::new(),
        live_add: None,
        live_rec_win: None,
        live_rx,
        live_tx,
        right_down: false,
        video_click: video_menu::LeftClick::default(),
        settings_anchor: None,
            relay_pending: None,
        speed_menu: None,
        speed_btn_rect: None,
        last_click_at: None,
        positions: Positions::load_default(),
        prefs,
        position_key: String::new(),
        last_position_save: Instant::now(),
        last_seek_at: None,
        last_seek_target: None,
        pending_seek_target: None,
        force_video_redraw: true,
        window_minimized: false,
        need_video_restore: false,
        frame_started: Instant::now(),
        frame_interval: Duration::from_millis(16),
        perf_stats_at: Instant::now(),
        perf_frames: 0,
        video_mode: args.video_mode,
        startup_live: args.live.clone(),
        has_video: true,
        audio_misses: 0,
        control: channel,
        control_mode: args.control,
        exit_requested: false,
        exit_save_started: false,
        no_window: args.no_window,
        // MCP/CLI 服务模式每条命令都会起一次进程，跟着拉起联网宿主既浪费
        // 也会把"在线的台数"弄脏；有窗口才托管。
        yao: if args.no_window {
            yao_apps::YaoApps::idle()
        } else {
            yao_apps::YaoApps::start()
        },
    };
    if let Some(hint) = startup_hint {
        app.toast(hint);
    }
    // 启动时先把「画面文字」挂上：工作台任务按 task id 找，本地字幕按字幕文件找。
    // 这一步以前漏了，导致重启后识图摆好的字全不见了。
    app.rebind_ocr_notes();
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
        let (models_tx, models_rx) = mpsc::channel();
        let (live_tx, live_rx) = mpsc::channel();
        let (live_scan_tx, live_scan_rx) = mpsc::channel();
        let (table_load_tx, table_load_rx) = mpsc::channel();
        let (export_tx, export_rx) = mpsc::channel();
        let (job_mutation_tx, job_mutation_rx) = mpsc::channel();
        let (local_translate_tx, local_translate_rx) = mpsc::channel();
        let (ocr_translate_tx, ocr_translate_rx) = mpsc::channel();
        let (cue_translate_tx, cue_translate_rx) = mpsc::channel();
        let (wave_tx, wave_rx) = mpsc::channel();
        let (music_tx, music_rx) = mpsc::channel();
        let (offset_tx, offset_rx) = mpsc::channel();
        let (backend_ready_tx, backend_ready_rx) = mpsc::channel();
        PlayerApp {
            window: None,
            player: None,
            video_host: None,
        last_client: None,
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
            always_on_top: false,
            settings_open: false,
            settings_dismissed_at: None,
            settings_page: SettingsPage::Menu,
            playlist_tab: 0,
            pl_drag: None,
            pl_moved: false,
            live_list: live_list::LiveList::load_default(),
            live_menu_target: None,
            live_rec_open: false,
            live_rec_target: None,
            live_rec_fired: None,
            live_auto_skip: None,
            fs_bar: None,
            fs_cursor: None,
            fs_move_at: None,
            fs_restore: None,
            playlist_menu_target: None,
            playlist_menu_actions: Vec::new(),
            live_scan_tx,
            live_scan_rx,
            live_scan_in_flight: false,
            live_scan_since: Instant::now(),
            live_scan_due: Instant::now() + LIVE_SCAN_EVERY,
            live_recs: Vec::new(),
            live_rec_in_flight: None,
            mods: winit::keyboard::ModifiersState::empty(),
            show_playlist: false,
            logo: None,
            engine_desc: String::new(),
            pending_subtitle: None,
            workbench: None,
            sub_display: String::from("bilingual"),
            lang_pref: String::from("auto"),
            sub_visible: true,
            backend: http::Endpoint::default(),
            _owned_backend: None,
            backend_ready_rx,
            backend_ready_tx,
            startup_restore_job: None,
            jobs: jobs::Center::new(),
        last_jobs_error: None,
            job_prefs_saved: jobs::NewJobPrefs::default(),
            wb_status: String::new(),
            wb_source: String::new(),
            table: None,
            table_load_rx,
            table_load_tx,
            table_load_in_flight: None,
            table_load_generation: 0,
            ocr_io: ocr::Io::default(),
            ocr_in_flight: false,
            ocr_at: 0.0,
            ocr_pick: None,
            ocr_scan: None,
            ocr_frame_size: (0, 0),
            ocr_translate_tx,
            ocr_translate_rx,
            cue_translate_tx,
            cue_translate_rx,
            ocr_notes: Vec::new(),
            ocr_notes_file: None,
            ocr_notes_dirty: false,
            ocr_notes_at: None,
            ocr_notes_generation: 0,
            notes_tab: false,
            ocr_osd_sig: 0,
            ocr_osd_live: false,
            ocr_drag: None,
        ocr_grab: None,
            ocr_hover: None,
            ocr_lbtn: false,
            ocr_rbtn: false,
            force_table_mode: false,
            pending_after_save: None,
            pending_switch: None,
            export_rx,
            export_tx,
            job_mutation_rx,
            job_mutation_tx,
            job_mutation_in_flight: false,
            local_translate_rx,
            local_translate_tx,
            local_translate_lang: None,
            wave_tx,
            wave_rx,
            track_waves: std::collections::HashMap::new(),
            track_wave_loading: std::collections::HashSet::new(),
            music_tracks_id: None,
            music_solo: Vec::new(),
            music_mix_path: None,
            music_ended: false,
            music_prev_video: None,
            local_translate_done: 0,
            local_translate_total: 0,
            table_generation: 0,
            local_translate_request: 0,
            workbench_generation: 0,
            offset_edit_at: None,
            offset_pending: None,
            offset_in_flight: None,
            offset_failures: 0,
            offset_tx,
            offset_rx,
            edit_mode: SubtitleEditMode::Off,
        timeline_row: None,
        timeline_view_start: 0.0,
        timeline_view_span: 0.0,
        waveform: None,
        timeline_menu: None,
        timeline_menu_target: None,
        caption_editing: false,
        caption_snapshot: None,
        #[cfg(windows)]
        caption_commands: Rc::new(RefCell::new(Vec::new())),
        #[cfg(windows)]
        caption_editor: None,
            sub_style: style::SubStyle::default(),
            settings_float: None,
            #[cfg(windows)]
            model_win: None,
            model_open: false,
            style_edit_at: None,
            style_loaded: false,
            last_style_try: Instant::now() - Duration::from_secs(10),
            style_rx,
            style_tx,
            style_load_in_flight: false,
            style_save_in_flight: false,
            models: None,
            model_lib: None,
            models_rx,
            models_tx,
            models_load_in_flight: false,
            models_save_in_flight: false,
            lib_in_flight: false,
            lib_warned: false,
            lib_state_sig: String::new(),
            pending_pick: None,
            pending_model_delete: None,
            lib_poll_at: Instant::now(),
            last_models_try: Instant::now() - Duration::from_secs(10),
            plan_warned: false,
            plan_checking: false,
            plan_fallback: String::new(),
            music: music::State::default(),
            music_form: music::Form::default(),
            music_search: String::new(),
            music_rename: String::new(),
            music_rename_on: false,
            music_cover: None,
            music_cover_png: None,
            music_view: false,
            music_sel: None,
            music_progress: None,
            music_busy: false,
            music_score: None,
            music_score_tab: false,
            music_score_paper: true,
            music_repeat: MusicRepeat::Off,
            music_poll_at: Instant::now(),
            music_rx,
            music_tx,
            music_in_flight: false,
            media_loaded: false,
            live: None,
            live_url: None,
            live_open: false,
            live_input: String::new(),
        live_tab: 0,
        live_channels: Vec::new(),
            live_keep: false,
            live_radio: false,
            live_want_title: None,
            live_busy: false,
            live_bps: 0.0,
            live_level: 0.0,
            live_wave: Vec::new(),
            radio_bars: Vec::new(),
            radio_peaks: Vec::new(),
            radio_meter_at: Instant::now(),
            live_level_due: Instant::now(),
            live_level_in_flight: false,
            live_speed_due: Instant::now(),
            live_msg: String::new(),
            live_add: None,
            live_rec_win: None,
            live_rx,
            live_tx,
            right_down: false,
        video_click: video_menu::LeftClick::default(),
        settings_anchor: None,
            relay_pending: None,
        settings_btn_x: None,
        speed_menu: None,
        speed_btn_rect: None,
        last_click_at: None,
            startup_live: None,
            positions: Positions::default(),
            prefs: Prefs::default(),
            position_key: String::new(),
            last_position_save: Instant::now(),
            last_seek_at: None,
            last_seek_target: None,
            pending_seek_target: None,
            force_video_redraw: true,
            window_minimized: false,
            need_video_restore: false,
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
            exit_save_started: false,
            no_window: false,
            yao: yao_apps::YaoApps::idle(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Endpoint;
    use crate::subs::Cue;

    /// 「没模型」不能只把后端的原文丢给用户，得换成去设置面板下载。
    #[test]
    fn model_errors_point_to_settings_panel() {
        for msg in [
            "识图失败：OCR 模型缺失（models/ocr）",
            "翻译失败：找不到翻译模型: （未设置）",
            "切换失败：模型库里没有这个模型：x",
            "这份模型还没到齐，先点「下载」",
        ] {
            let got = model_hint(msg);
            assert!(got.contains("设置 → 模型"), "没换成引导：{msg} → {got}");
        }
        // 和模型无关的错误原样保留，别把正常信息也改掉
        assert_eq!(model_hint("打开任务失败：任务不存在"), "打开任务失败：任务不存在");
    }

    /// 画面识图的结果只进「画面文字」轨：对白表一个字都不动——不新开块、
    /// 不改原文、不改译文、也不把表标脏。时间窗跟着盖住播放头的那句对白走。
    #[test]
    fn ocr_line_goes_into_its_own_track_without_touching_dialogue() {
        let mut app = PlayerApp::test_app();
        app.table = Some(test_table("j"));
        app.ocr_at = 1.5;
        app.insert_ocr_line("画面上的字", None);
        let t = app.table.as_ref().unwrap();
        assert_eq!(t.rows.len(), 1, "对白表不该多出块");
        assert_eq!(t.rows[0].text, "表里的原文", "原文不能被覆盖");
        assert_eq!(t.rows[0].translation, "表里的译文", "译文也不能被覆盖");
        assert!(!t.dirty, "对白表不该被标脏");
        assert_eq!(app.ocr_notes.len(), 1, "要记进画面文字轨");
        let n = &app.ocr_notes[0];
        assert_eq!(n.text, "画面上的字");
        assert!(n.translation.is_empty(), "译文要等后台回来");
        // 盖住播放头的那句是 1.0~2.0：画面上那行字停多久，这条就显示多久
        assert!((n.start - 1.0).abs() < 1e-6);
        assert!((n.end - 2.0).abs() < 1e-6);
        assert!(app.ocr_notes_dirty);
    }

    /// 播放头落在对白空档里（没有句子盖住）：没有句子可跟，按 2 秒兜底。
    #[test]
    fn ocr_note_in_a_gap_gets_a_two_second_window() {
        let mut app = PlayerApp::test_app();
        app.table = Some(test_table("j"));
        app.ocr_at = 5.0;
        app.insert_ocr_line("补一句", None);
        assert_eq!(app.ocr_notes.len(), 1);
        let n = &app.ocr_notes[0];
        assert!((n.start - 5.0).abs() < 1e-6);
        assert!((n.end - 7.0).abs() < 1e-6);
    }

    /// 认出来的字落在底部对白带里：新记的这条要抬到对白带上方——不然图层会压在
    /// 全片识图只收「连着两格还在」的字：闪一下的噪声、单字符、低分都不进表，
    /// 同一处同样的字连着出现时延长那一条，而不是每格加一条。
    #[test]
    fn full_scan_keeps_only_persistent_text() {
        let mut app = PlayerApp::test_app();
        app.table = Some(test_table("j"));
        app.ocr_frame_size = (1920, 1080);
        let (_tx, rx) = mpsc::channel();
        app.ocr_scan = Some(OcrScan {
            path: "x.mkv".into(),
            generation: 0,
            interval: 2.0,
            total: 6,
            done: 0,
            added: 0,
            errors: 0,
            tracks: Vec::new(),
            cancel: Default::default(),
            rx,
        });
        let line = |t: &str, score: f32| ocr::OcrLine {
            text: t.into(),
            score,
            box_xy: Some((700.0, 900.0, 1200.0, 960.0)),
        };
        let step = |t: f64, lines: Vec<ocr::OcrLine>| OcrScanStep {
            t,
            lines,
            size: (1920, 1080),
        };

        // 第一格：0.8 分、只出现一次 → 先当候选，不落表
        app.ocr_scan_step(step(0.0, vec![line("招牌上的字", 0.8)]));
        assert!(app.ocr_notes.is_empty(), "只闪一格的先不认");

        // 第二格同样位置同样的字 → 成一条，时间从第一格算起
        app.ocr_scan_step(step(2.0, vec![line("招牌上的字", 0.8)]));
        assert_eq!(app.ocr_notes.len(), 1);
        assert_eq!(app.ocr_notes[0].text, "招牌上的字");
        assert_eq!((app.ocr_notes[0].start, app.ocr_notes[0].end), (0.0, 4.0));

        // 第三格还在：延长同一条，不新增
        app.ocr_scan_step(step(4.0, vec![line("招牌上的字", 0.8)]));
        assert_eq!(app.ocr_notes.len(), 1);
        assert_eq!(app.ocr_notes[0].end, 6.0);

        // 噪声：分数不到 0.75、单字符，都不进表
        app.ocr_scan_step(step(6.0, vec![line("HA", 0.59), line("1", 0.95)]));
        app.ocr_scan_step(step(8.0, vec![line("HA", 0.59), line("1", 0.95)]));
        assert_eq!(app.ocr_notes.len(), 1);

        // 纯数字、纯符号不算字：皮带扣上的两块色块会被认成「00」，分数还很高。
        // 出现两格也不该落表。
        app.ocr_scan_step(step(10.0, vec![line("00", 0.98), line("---", 0.97)]));
        app.ocr_scan_step(step(12.0, vec![line("00", 0.98), line("---", 0.97)]));
        assert_eq!(app.ocr_notes.len(), 1, "纯数字/符号是残字，不该进表");
        // 混了汉字的数字照样收（第12話、2024年这种要能认）
        app.ocr_scan_step(step(14.0, vec![line("第12話", 0.96)]));
        assert_eq!(app.ocr_notes.len(), 2);

        // 重扫同一段：候选清空重新来，那句已经在表里 → 不重复堆
        if let Some(s) = app.ocr_scan.as_mut() {
            s.tracks.clear();
        }
        app.ocr_scan_step(step(0.0, vec![line("招牌上的字", 0.95)]));
        assert_eq!(app.ocr_notes.len(), 2);
    }

    /// 对白字幕上，看着像把原文替换了。画面中间的招牌、贴边的角标原位不动。
    #[test]
    fn ocr_note_position_avoids_the_dialogue_band() {
        let mut app = PlayerApp::test_app();
        app.table = Some(test_table("j"));
        app.ocr_frame_size = (1920, 1080);
        // 底部居中：落在对白带里 → 抬到对白带上方
        assert_eq!(app.ocr_note_pos(Some((700.0, 900.0, 1200.0, 960.0))).1, 0.70);
        // 画面中间：原位不动
        assert!((app.ocr_note_pos(Some((700.0, 300.0, 1200.0, 360.0))).1 - 0.3056).abs() < 1e-3);
        // 贴边的角标：不算对白带，原位不动
        assert!(app.ocr_note_pos(Some((10.0, 1000.0, 200.0, 1040.0))).1 > 0.9);
        // 没有识别框：默认落在对白带上方
        assert_eq!(app.ocr_note_pos(None).1, 0.70);
    }

    /// 画面文字的译文回来：写进那一条；那条被改过、或换了一份字幕，就不写。
    #[test]
    fn ocr_translation_lands_in_the_note() {
        let mut app = PlayerApp::test_app();
        app.table = Some(test_table("j"));
        app.ocr_at = 1.5;
        app.insert_ocr_line("画面上的字", None);
        app.ocr_translate_tx
            .send(OcrTranslateResult {
                generation: app.ocr_notes_generation,
                index: 0,
                expect: "画面上的字".into(),
                result: Ok("  译出来的字  ".into()),
            })
            .unwrap();
        app.poll_note_translate();
        assert_eq!(app.ocr_notes[0].translation, "译出来的字");

        // 原文被改过：旧译文不套上去
        app.ocr_notes[0].text = "已经改过了".into();
        app.ocr_translate_tx
            .send(OcrTranslateResult {
                generation: app.ocr_notes_generation,
                index: 0,
                expect: "画面上的字".into(),
                result: Ok("旧译文".into()),
            })
            .unwrap();
        app.poll_note_translate();
        assert_eq!(app.ocr_notes[0].translation, "译出来的字");

        // 换了一份字幕（generation 对不上）：还在路上的译文直接作废
        app.ocr_translate_tx
            .send(OcrTranslateResult {
                generation: app.ocr_notes_generation + 1,
                index: 0,
                expect: "已经改过了".into(),
                result: Ok("别的字幕的译文".into()),
            })
            .unwrap();
        app.poll_note_translate();
        assert_eq!(app.ocr_notes[0].translation, "译出来的字");
    }

    /// 画面文字图层：这条翻了显示译文，没翻显示认出来的原文。
    #[test]
    fn ocr_note_shows_translation_when_there_is_one() {
        let mut n = ocr::Note {
            start: 1.0,
            end: 3.0,
            text: "画面上的字".into(),
            translation: String::new(),
            x: 0.5,
            y: 0.5,
            w: 0.2,
            h: 0.1,
        };
        assert_eq!(note_shown(&n), "画面上的字");
        n.translation = "翻译好的字".into();
        assert_eq!(note_shown(&n), "翻译好的字");
        n.translation = "   ".into();
        assert_eq!(note_shown(&n), "画面上的字", "空译文当没翻");
    }

    /// 字幕表和播放列表在右侧互斥：不管从哪个入口进字幕表，播放列表都得让开。
    ///
    /// 这条守的是「任务表载入后自动进字幕表」那条路——它以前直接改 edit_mode 字段，
    /// 从播放列表右键「转录」回来时两栏会并排；现在统一走 set_edit_mode。
    #[test]
    fn table_mode_closes_the_playlist_drawer() {
        let mut app = PlayerApp::test_app();
        app.table = Some(test_table("job-1"));
        app.show_playlist = true;
        app.set_edit_mode(SubtitleEditMode::Table);
        assert!(!app.show_playlist, "进字幕表时播放列表必须收起");
        assert_eq!(app.edit_mode, SubtitleEditMode::Table);
        // 反过来：退出字幕表不该顺手把播放列表也关了
        app.show_playlist = true;
        app.set_edit_mode(SubtitleEditMode::Off);
        assert!(app.show_playlist, "退出字幕表不该关掉播放列表");
    }

    fn test_table(job_id: &str) -> table::SegTable {
        table::SegTable {
            job_id: job_id.into(),
            local: false,
            local_path: None,
            local_modified: None,
            local_source_lines: Vec::new(),
            new_rows: Vec::new(),
            local_original: String::new(),
            width: 480.0,
            rows: vec![table::SegRow {
                start: 1.0,
                end: 2.0,
                text: "表里的原文".into(),
                translation: "表里的译文".into(),
            }],
            total: 1,
            translated: 1,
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
            sel_rows: Vec::new(),
            target_lang: "zh".into(),
            save_fmt: table::SAVE_FMT_DEFAULT.into(),
            save_kind: table::SAVE_KIND_DEFAULT.into(),
            find: Default::default(),
            glossary: Default::default(),
            cue_menu: None,
            editing_row: None,
            focus_row: None,
            io: Default::default(),
            baseline: Default::default(),
            undo: Vec::new(),
            undo_gate: None,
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
    fn sync_playlist_current_appends_once_and_follows_identity() {
        // 外部打开（启动恢复、命令行、AI 命令）的媒体也必须出现在「播放」页，
        // 并且列表高亮跟着它走，而不是留下空列表。
        let mut app = PlayerApp::test_app();
        let a = PathBuf::from("a.mkv");
        let b = PathBuf::from("b.mkv");

        assert_eq!(app.sync_playlist_current(&a, None), 0);
        assert_eq!(app.playlist.len(), 1);
        assert_eq!(app.playlist.current(), Some(0));

        assert_eq!(app.sync_playlist_current(&b, None), 1);
        assert_eq!(app.playlist.current(), Some(1));

        assert_eq!(app.sync_playlist_current(&a, None), 0, "已在队列里只挪高亮");
        assert_eq!(app.playlist.len(), 2);
        assert_eq!(app.playlist.items()[0].media, a);
    }

    #[test]
    fn sibling_subtitle_matches_language_suffix() {
        let dir = std::env::temp_dir().join(format!(
            "subtrans_sibling_lang_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let media = dir.join("movie.mkv");
        std::fs::write(&media, b"x").unwrap();

        // 下载站的常见形态：片子.chs.srt，不是完全同名
        let chs = dir.join("movie.chs.srt");
        std::fs::write(&chs, b"1\n").unwrap();
        let eng = dir.join("movie.eng.srt");
        std::fs::write(&eng, b"1\n").unwrap();
        assert_eq!(find_sibling_subtitle(&media).as_deref(), Some(chs.as_path()));

        // 完全同名压过所有带后缀的
        let exact = dir.join("movie.ass");
        std::fs::write(&exact, b"[Script Info]\n").unwrap();
        assert_eq!(find_sibling_subtitle(&media).as_deref(), Some(exact.as_path()));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn job_stream_url_is_not_a_local_media_path() {
        let mut app = PlayerApp::test_app();
        app.media = PathBuf::from("http://127.0.0.1:8765/api/jobs/abc/media");
        // 任务流地址不是本地文件，新建转录不能拿它当源
        assert!(app.current_media_path().is_none());
        app.reset_media_after_job_gone();
        assert!(app.media.as_os_str().is_empty());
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
    fn folder_drop_collects_media_one_level() {
        let dir = std::env::temp_dir().join(format!("subtrans_drop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("B.mkv"), b"").unwrap();
        std::fs::write(dir.join("a.mp3"), b"").unwrap();
        std::fs::write(dir.join("note.txt"), b"").unwrap();
        // 子目录里的文件不进来：只展开一层
        std::fs::write(dir.join("sub").join("c.mp4"), b"").unwrap();

        let (list, extra) = collect_folder_media(&dir, 10).unwrap();
        assert_eq!(list.len(), 2, "只收本层的音视频");
        assert_eq!(extra, 0);
        // 名字排序、大小写不敏感
        assert_eq!(list[0].file_name().unwrap(), "a.mp3");
        assert_eq!(list[1].file_name().unwrap(), "B.mkv");

        // 上限生效，并且超出个数要报出来
        let (capped, extra) = collect_folder_media(&dir, 1).unwrap();
        assert_eq!(capped.len(), 1);
        assert_eq!(extra, 1);
        assert_eq!(capped[0].file_name().unwrap(), "a.mp3", "截断发生在排序之后");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_pacing_tracks_display_refresh_with_bounds() {
        let at = |mhz| frame_interval_for_refresh(Some(mhz)).as_nanos();
        assert!((at(60_000) as i128 - 16_666_666).abs() <= 1);
        assert_eq!(at(90_000), at(60_000), "高刷屏也限制到 60Hz");
        assert_eq!(at(144_000), at(60_000), "上限 60Hz");
        assert_eq!(at(240_000), at(60_000), "上限 60Hz");
        assert_eq!(at(15_000), at(30_000), "下限 30Hz");
        assert_eq!(
            frame_interval_for_refresh(None),
            frame_interval_for_refresh(Some(60_000))
        );
    }

    #[test]
    fn translate_body_preserves_save_choices() {
        let body = translate_request_body("job-1", "zh-tw", false, "target", "srt");
        assert_eq!(body.get("job_id").and_then(|v| v.as_str()), Some("job-1"));
        assert_eq!(body.get("target_lang").and_then(|v| v.as_str()), Some("zh-tw"));
        assert_eq!(body.get("auto_save").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(body.get("save_kind").and_then(|v| v.as_str()), Some("target"));
        assert_eq!(body.get("save_fmt").and_then(|v| v.as_str()), Some("srt"));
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

    fn exit_test_table(dirty: bool) -> table::SegTable {
        // 纯内存构造，不发网络请求；改成任务表后走 segments 保存通道。
        let mut t = table::SegTable::from_local_cues(
            std::env::temp_dir().join("unused.srt"),
            String::new(),
            None,
            &[],
        );
        t.job_id = "j".into();
        t.local = false;
        t.dirty = dirty;
        t.status = "done".into();
        t
    }

    #[test]
    fn workbench_subtitle_never_builds_local_table() {
        // 任务字幕：即使 workbench 被轮询临时 take 出去（第二个参数为 false），
        // 也不能把任务字幕建成「本地字幕」——那会让表丢掉 job_id、翻译按钮变灰。
        assert!(!should_install_local_table(true, false));
        assert!(!should_install_local_table(true, true));
        // 独立播放、确实没有任务时才建本地表
        assert!(should_install_local_table(false, false));
        assert!(!should_install_local_table(false, true));
    }

    #[test]
    fn exit_save_failure_cancels_exit_and_keeps_edits() {
        let mut app = PlayerApp::test_app();
        app.backend = Endpoint { host: "127.0.0.1".into(), port: 1 };
        app.table = Some(exit_test_table(true));
        app.exit_requested = true;
        assert!(!app.prepare_exit(), "应先启动后台保存而不是直接退出");
        assert!(app.exit_requested);
        assert!(app.table.as_ref().unwrap().saving);

        // 等待拒绝连接的保存响应，再走与主循环相同的合并路径。
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.table.as_ref().unwrap().saving && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            let events = app.table.as_mut().unwrap().poll_saves();
            app.finish_exit_save();
            for event in events {
                if let table::TableEvent::SaveFailed { message, .. } = event {
                    app.toast(message);
                }
            }
        }
        assert!(!app.table.as_ref().unwrap().saving);
        assert!(!app.exit_requested, "保存失败必须取消退出");
        assert!(app.table.as_ref().unwrap().dirty);
        assert!(app.table.as_ref().unwrap().error.is_some());
    }

    #[test]
    fn unknown_result_does_not_release_job_mutation_lock() {
        let mut app = PlayerApp::test_app();
        app.job_mutation_in_flight = true;
        app.job_mutation_tx
            .send(JobMutationResult { kind: "other", result: Ok(String::new()) })
            .unwrap();
        app.poll_job_mutations();
        assert!(app.job_mutation_in_flight);

        app.job_mutation_tx
            .send(JobMutationResult { kind: "translate", result: Ok(String::new()) })
            .unwrap();
        app.poll_job_mutations();
        assert!(!app.job_mutation_in_flight);
    }

    #[test]
    fn pending_after_save_is_bound_to_job_and_not_overwritten() {
        let mut app = PlayerApp::test_app();
        app.backend = Endpoint { host: "127.0.0.1".into(), port: 1 };
        app.table = Some(exit_test_table(true));
        let translate = PendingAfterSave::Translate { job_id: "j".into(), lang: "zh".into() };
        assert!(!app.ensure_saved_then(translate));
        assert_eq!(app.pending_after_save.as_ref().map(PendingAfterSave::kind), Some("translate"));

        let export = PendingAfterSave::ExportAs {
            job_id: "j".into(),
            kind: "bilingual".into(),
            fmt: "srt".into(),
            path: std::env::temp_dir().join("x.srt"),
        };
        assert!(!app.ensure_saved_then(export));
        assert_eq!(app.pending_after_save.as_ref().map(PendingAfterSave::kind), Some("translate"),
            "不同类型的等待操作不能互相覆盖");

        let other = PendingAfterSave::ExportAs {
            job_id: "other".into(),
            kind: "source".into(),
            fmt: "srt".into(),
            path: std::env::temp_dir().join("y.srt"),
        };
        assert!(!app.ensure_saved_then(other));
        assert_eq!(app.pending_after_save.as_ref().map(PendingAfterSave::job_id), Some("j"),
            "其他任务的操作不能挂到当前保存上");

        app.load_table("next");
        assert!(app.pending_after_save.is_none(), "切换任务必须丢弃旧待办");
    }

    #[test]
    fn clean_table_allows_exit_without_network() {
        let mut app = PlayerApp::test_app();
        app.table = Some(exit_test_table(false));
        app.exit_requested = true;
        assert!(app.prepare_exit());
        assert!(app.exit_requested);
    }

    #[test]
    fn job_save_choice_prefers_task_then_legacy_default() {
        let mut prefs = Prefs::default();
        prefs.set("save_kind", "source");
        prefs.set("save_fmt", "md");
        assert_eq!(job_save_choice(None, &prefs), ("source".into(), "md".into()));

        let mut job = jobs::JobSummary::from_json(&json::Value::Obj(vec![
            ("id".into(), json::Value::from("j")),
            ("save_kind".into(), json::Value::from("target")),
            ("save_fmt".into(), json::Value::from("srt")),
        ]))
        .unwrap();
        assert_eq!(job_save_choice(Some(&job), &prefs), ("target".into(), "srt".into()));
        job.save_kind.clear();
        job.save_fmt.clear();
        assert_eq!(job_save_choice(Some(&job), &prefs), ("source".into(), "md".into()));
        job.save_fmt = "bad".into();
        assert_eq!(job_save_choice(Some(&job), &prefs), ("source".into(), "ass".into()));
    }

    #[test]
    fn subtitle_offset_matches_backend_bounds() {
        assert_eq!(normalize_subtitle_offset(600.0), 10.0);
        assert_eq!(normalize_subtitle_offset(-600.0), -10.0);
        assert_eq!(normalize_subtitle_offset(0.0001), 0.0);
        assert_eq!(normalize_subtitle_offset(f64::NAN), 0.0);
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
                    translation: String::new(),
                    source_line: None,
                },
                Cue {
                    start: 3.0,
                    end: 4.0,
                    text: "またね".into(),
                    translation: String::new(),
                    source_line: None,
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
    fn stale_local_translate_cannot_write_new_table_or_finish_new_request() {
        let mut app = PlayerApp::test_app();
        app.replace_table(Some(test_table("old-local")));
        let old_generation = app.table_generation;
        app.local_translate_request = 10;

        app.replace_table(Some(test_table("new-local")));
        app.local_translate_request = 11;
        app.local_translate_lang = Some("en".into());
        app.local_translate_tx
            .send(LocalTranslateResult {
                request: 10,
                generation: old_generation,
                start: 0,
                done: 1,
                total: 1,
                result: Ok(vec!["旧译文".into()]),
            })
            .unwrap();

        app.poll_local_translate();
        let table = app.table.as_ref().unwrap();
        assert_eq!(table.rows[0].text, "表里的原文");
        assert_eq!(table.rows[0].translation, "表里的译文");
        assert_eq!(app.local_translate_lang.as_deref(), Some("en"));

        let generation = app.table_generation;
        app.local_translate_tx
            .send(LocalTranslateResult {
                request: 11,
                generation,
                start: 0,
                done: 1,
                total: 1,
                result: Ok(vec!["新译文".into()]),
            })
            .unwrap();
        app.poll_local_translate();
        assert_eq!(app.table.as_ref().unwrap().rows[0].translation, "新译文");
        assert!(app.local_translate_lang.is_none());
    }

    #[test]
    fn stale_offset_response_cannot_finish_new_binding_request() {
        let mut app = PlayerApp::test_app();
        app.workbench = Some(workbench::Workbench::new(app.backend.clone(), "old-job"));
        let old_generation = app.workbench_generation;
        app.offset_in_flight = Some(("old-job".into(), 1.5));
        app.workbench_generation += 1;
        app.workbench = Some(workbench::Workbench::new(app.backend.clone(), "new-job"));
        app.offset_in_flight = Some(("new-job".into(), 2.0));

        app.offset_tx
            .send((old_generation, "old-job".into(), 1.5, Ok(())))
            .unwrap();
        app.poll_offset_save();
        assert_eq!(
            app.offset_in_flight.as_ref().map(|(_, offset)| *offset),
            Some(2.0)
        );
    }

    #[test]
    fn initial_window_size_never_exceeds_small_work_area() {
        assert_eq!(
            clamp_window_size((1280.0, 800.0), Some((1366.0, 728.0))),
            (1280.0, 696.0)
        );
        let (w, h) = clamp_window_size((1280.0, 800.0), Some((1024.0, 700.0)));
        assert!(w <= 992.0 && h <= 668.0);
        assert_eq!(clamp_window_size((1280.0, 800.0), None), (1280.0, 800.0));
    }

    #[test]
    fn failed_saved_switch_is_cancelled_without_leaving_wait_state() {
        let mut app = PlayerApp::test_app();
        app.backend = Endpoint { host: "127.0.0.1".into(), port: 1 };
        let original_media = PathBuf::from("original.mp4");
        app.media = original_media.clone();
        app.workbench = Some(workbench::Workbench::new(app.backend.clone(), "old-job"));
        app.table = Some(exit_test_table(true));

        let switch = PendingSwitch::Media {
            media: PathBuf::from("next.mp4"),
            subtitle: None,
            playlist_item: None,
        };
        let expected_generation = app.table_generation;
        assert!(!app.prepare_switch(switch).expect("prepare switch"), "dirty 表应先异步保存");
        assert_eq!(app.pending_switch.as_ref().map(|(g, _)| *g), Some(expected_generation));
        assert!(app.pending_switch.is_some());
        assert!(app.table.as_ref().unwrap().saving);

        // 不经过网络回包，直接验证失败事件的状态迁移：取消排队并保留原任务。
        app.resume_pending_switch(false);
        assert!(app.pending_switch.is_none());
        assert_eq!(app.media, original_media);
        assert_eq!(app.workbench.as_ref().unwrap().job_id(), "old-job");
        assert_eq!(app.table.as_ref().unwrap().job_id, "j");
        assert!(app.table.as_ref().unwrap().dirty);

        // 保存失败后用户仍可重试，不能被上一轮 pending 永久挡住。
        let retry = PendingSwitch::CloseJob { source: None };
        assert!(!app.prepare_switch(retry).expect("retry switch"));
        assert!(app.pending_switch.is_some());
    }

    #[test]
    fn removing_table_releases_pending_switch_and_allows_retry() {
        let mut app = PlayerApp::test_app();
        app.backend = Endpoint { host: "127.0.0.1".into(), port: 1 };
        app.table = Some(exit_test_table(true));
        let switch = PendingSwitch::CloseJob { source: None };
        assert!(!app.prepare_switch(switch).expect("prepare switch"));
        assert!(app.pending_switch.is_some());

        // 模拟任务删除路径：解绑会 replace_table(None)，旧保存回包不再有接收者。
        app.clear_workbench_binding();
        assert!(app.pending_switch.is_none(), "强制移除 table 必须释放等待队列");

        // 新状态没有脏表，后续切换应立即被接受，而不是报“上一个还在等待”。
        let retry = PendingSwitch::CloseJob { source: None };
        assert!(app.prepare_switch(retry).expect("new switch after removal"));
        assert!(app.pending_switch.is_none());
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
        app.edit_mode = SubtitleEditMode::Table;
        app.wb_status = "转录中".into();
        app.wb_source = "old.mp4".into();
        app.subtitle = Some(PathBuf::from("current.ass"));

        app.clear_workbench_binding();
        assert!(app.workbench.is_none());
        assert!(app.table.is_none());
        assert_eq!(app.edit_mode, SubtitleEditMode::Off);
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
