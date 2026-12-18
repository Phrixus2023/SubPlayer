//! 播放引擎抽象。
//!
//! 把「播放器」和具体内核隔开：现在只有 libmpv 一个实现，
//! 以后要换 libVLC / FFmpeg，只需再加一个实现，上层 UI 一行不用改。
//!
//! trait 的方法比 M0 用到的多，是给 M1 的界面（拖放、播放列表、进度条）预留的。
#![allow(dead_code)]

use anyhow::{anyhow, Result};
use std::ffi::{c_int, CStr};
use std::path::Path;

use crate::mpv::{self, Mpv};

/// 画面往哪儿显示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoTarget {
    /// 老路子：mpv 自己开一个子窗口（`wid`），画面是独立 HWND
    ChildWindow(*mut std::ffi::c_void),
    /// 新路子：render API，画面画进我们给的 FBO，UI 可以叠在画面上
    RenderApi,
}

/// 引擎向上层汇报的事件。
#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// 文件已加载（可以开始显示了）
    FileLoaded,
    /// 播放结束。带原因码（见 ffi 的 `MPV_END_FILE_REASON_*`）：
    /// 只有 EOF / ERROR 才算真的结束，STOP / REDIRECT / QUIT 是我们自己
    /// 换片或停机造成的，上层不能当「放完了」处理。
    EndFile(c_int),
    /// 空闲（没在播）
    Idle,
    /// 出错了
    Error(String),
}

pub trait Engine {
    fn open(&mut self, path: &Path) -> Result<()>;
    /// 打开一个网络地址（http://…）——工作台模式用
    fn open_url(&mut self, url: &str) -> Result<()>;
    fn play(&mut self) -> Result<()>;
    fn pause(&mut self) -> Result<()>;
    fn set_pause(&mut self, paused: bool) -> Result<()>;
    fn is_paused(&self) -> bool;
    /// 停掉当前媒体（直播断开、回到「没有媒体」的状态）
    fn stop(&mut self) -> Result<()>;
    fn seek(&mut self, secs: f64) -> Result<()>;
    /// 拖动预览时可用关键帧快速定位；默认实现与普通 seek 相同。
    fn seek_with_mode(&mut self, secs: f64, preview: bool) -> Result<()> {
        let _ = preview;
        self.seek(secs)
    }
    /// 当前位置（秒）
    fn position(&self) -> f64;
    /// 总时长（秒）
    fn duration(&self) -> f64;
    fn set_volume(&mut self, v: f64) -> Result<()>;
    fn volume(&self) -> f64;
    fn set_mute(&mut self, muted: bool) -> Result<()>;
    fn is_muted(&self) -> bool;
    /// 播放速度：1.0 为原速，会同时影响音频和媒体时钟
    fn set_speed(&mut self, speed: f64) -> Result<()>;
    fn speed(&self) -> f64;
    /// 加载外挂字幕（ASS/SRT）
    fn load_subtitle(&mut self, path: &Path) -> Result<()>;
    /// 抓当前帧存成 PNG（画面文字识别用）。
    ///
    /// 用的是 `screenshot-to-file … video`：**不含**我们自己叠上去的字幕和
    /// OSD——要认的是片源自带的硬字幕，把外挂字幕也截进去只会认错。
    /// 落盘在 mpv 的播放线程里，调用方要靠文件出现来判断完成。
    fn screenshot(&mut self, path: &Path) -> Result<()>;
    /// 画面字幕显示 / 隐藏（mpv 的 `sub-visibility`）
    fn set_sub_visible(&mut self, on: bool) -> Result<()>;
    /// 热重载外挂字幕：字幕内容变了就地替换，不打断播放
    fn reload_subtitle(&mut self, path: &Path) -> Result<()>;
    /// 在画面上叠「画面文字」（mpv 的 `osd-overlay`，ASS 事件）。
    ///
    /// 落笔的是 mpv 自己，所以老路子（独立子窗口）也能显示在画面上；
    /// `None` 表示清掉这块。坐标以 `res` 为基准（一般给视频原始像素）。
    fn osd_overlay(&mut self, _id: i64, _data: Option<&str>, _res: (u32, u32)) -> Result<()> {
        Ok(())
    }
    /// 窗口从最小化恢复后让画面重新显示一次。
    ///
    /// 老路子（独立子窗口）在最小化期间可能丢失 D3D 输出，光重绘 HWND 不会
    /// 重新出帧；对本地媒体做一次原位精确 seek，让 mpv 重解当前帧并刷新画面。
    /// 直播/未知时长不能 seek（会重新缓冲），交给子窗口重绘兜底。
    fn refresh_video(&mut self);

    /// 把当前帧画进 FBO（render API 模式用）。
    /// `force` 用于首帧和目标尺寸变化；否则仅在 mpv 有新帧时渲染。
    fn render_into(&mut self, fbo: &mpv::render::MpvOpenGlFbo, force: bool) -> bool;
    /// 有没有视频轨。
    ///
    /// `None` = 还看不出来（文件没加载完、`track-list` 还没出来），
    /// 别拿它当「没有视频」用——刚打开文件那一瞬会误判成纯音频。
    fn video_stream(&self) -> Option<bool>;
    /// 取走积压的事件
    fn poll(&mut self) -> Vec<EngineEvent>;
    /// 引擎的描述信息（版本等），给界面显示用
    fn describe(&self) -> String;
    /// 可选的性能诊断摘要（丢帧、音画同步等）
    fn performance_stats(&self) -> String {
        String::new()
    }
    /// 原始视频尺寸；尚未探测到时为 None。
    fn video_size(&self) -> Option<(u32, u32)> {
        None
    }
}

/// libmpv 实现。
///
/// 字段声明顺序有讲究：Rust 按声明顺序析构字段，
/// 而 mpv 要求 `mpv_render_context_free()` 先于 `mpv_terminate_destroy()`，
/// 后者又先于 libmpv.dll 被卸载。所以 render context 必须声明在 mpv 核心前面。
/// （另外还有一道 `Drop` 兜底，见文件末尾。）
pub struct MpvEngine {
    /// render API 模式的渲染上下文（先于 mpv 核心销毁）
    render: Option<mpv::render::RenderContext>,
    mpv: Mpv,
    events: Vec<EngineEvent>,
    /// 由 mpv 属性事件维护的缓存。UI 每帧只读这些值，
    /// 避免 seek/解码繁忙时同步 get_property 卡住主线程近一秒。
    position: f64,
    duration: f64,
    volume: f64,
    muted: bool,
    paused: bool,
    speed: f64,
    /// 当前视频的原始像素尺寸，由 mpv 属性事件维护，不做同步查询。
    video_size: (u32, u32),
}

/// 网络媒体统一带浏览器 UA + Referer。
///
/// 抖音的 FLV CDN 用 mpv 自己的 UA 会直接回 403（同一个地址用 Python 拉却 200），
/// 换成浏览器 UA 并带上直播间 Referer 才认。本地文件/局域网地址用不到这些头，
/// 带上也无害。
fn net_headers(mpv: &Mpv) {
    let _ = mpv.set_option(
        "user-agent",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
         (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    );
    let _ = mpv.set_option(
        "http-header-fields",
        "Referer: https://live.douyin.com/,Accept: */*,Accept-Language: zh-CN,zh;q=0.9",
    );
    // 断流自动重连。直播走到一半网络抖一下就会 EOF，没有这几个选项的话
    // mpv 会老老实实报「播放结束」，界面就把直播停了 —— 而 StreamCap 给
    // ffmpeg 一直带着 `-reconnect_streamed -reconnect_at_eof`，直播录制才
    // 能连着一小时不断。我们播的又是本机中转，重连会顺带重新解析一次直链，
    // 签名过期也一起治了。
    let _ = mpv.set_option(
        "stream-lavf-o",
        "reconnect=1,reconnect_streamed=1,reconnect_at_eof=1,reconnect_delay_max=5",
    );
    let _ = mpv.set_option("network-timeout", "30");
}

impl MpvEngine {
    /// `hwnd` 是窗口句柄：mpv 用它把画面画到我们的窗口里。
    pub fn new(dll: &Path, hwnd: *mut std::ffi::c_void) -> Result<MpvEngine> {
        let mpv = Mpv::load(dll)?;
        // 这些选项必须在 mpv_initialize 之前设
        mpv.set_option("wid", &format!("{}", hwnd as usize))?;
        mpv.set_option("force-window", "yes")?; // 用 wid 时必须显式开窗
        mpv.set_option("config", "no")?; // M0 先用固定配置，不读用户 mpv.conf
        net_headers(&mpv);
        mpv.set_option("hwdec", "auto-safe")?;
        mpv.set_option("keep-open", "yes")?;
        // OSD 关掉：时间/进度由我们自己的 egui 界面显示，
        // mpv 的 OSD 会叠在画面左上角，和我们的 UI 打架
        mpv.set_option("osd-level", "1")?;
        // OSD 只用来画我们自己的「画面文字」：默认的进度条/跳转提示/title 全关掉
        mpv.set_option("osd-bar", "no")?;
        mpv.set_option("osd-on-seek", "no")?;
        mpv.set_option("osd-playing-msg", "")?;
        // 始终保持视频的显示宽高比。容器由 egui 布局缩小到真实视频矩形；
        // 元数据尚未到达时，mpv 也只能在容器内留黑，不能把竖屏拉成横屏。
        mpv.set_option("keepaspect", "yes")?;
        mpv.set_option("panscan", "0")?;
        mpv.set_option("audio-display", "no")?;
        mpv.set_option("input-default-bindings", "no")?; // 按键我们自己处理
        // 调试日志：SUBT_MPV_LOG=路径
        if let Ok(p) = std::env::var("SUBT_MPV_LOG") {
            let _ = mpv.set_option("log-file", &p);
        }
        mpv.initialize()?;
        Self::with_observers(mpv, None)
    }

    fn with_observers(
        mpv: Mpv,
        render: Option<mpv::render::RenderContext>,
    ) -> Result<MpvEngine> {
        // 初始通知会填充缓存；即使个别属性暂不可用，也有安全默认值。
        mpv.observe_double("time-pos")?;
        mpv.observe_double("duration")?;
        mpv.observe_double("volume")?;
        mpv.observe_flag("mute")?;
        mpv.observe_flag("pause")?;
        mpv.observe_double("speed")?;
        // dwidth/dheight 是实际显示尺寸，包含旋转和显示宽高比修正；
        // width/height 是未应用旋转的原始解码尺寸，竖拍视频可能正好相反。
        mpv.observe_i64("dwidth")?;
        mpv.observe_i64("dheight")?;
        Ok(MpvEngine {
            mpv,
            events: Vec::new(),
            render,
            position: 0.0,
            duration: 0.0,
            volume: 100.0,
            muted: false,
            paused: true,
            speed: 1.0,
            video_size: (0, 0),
        })
    }

    /// render API 模式：不设 `wid`，画面由我们自己画。
    ///
    /// `get_proc_address` 把 OpenGL 函数指针交给 mpv——mpv 不自己加载 GL 库，
    /// 用的是我们这个上下文（这样画面和 egui 能在同一个 GL 上下文里画）。
    pub fn new_render_api(
        dll: &Path,
        get_proc_address: unsafe extern "C" fn(
            *mut std::ffi::c_void,
            *const std::ffi::c_char,
        ) -> *mut std::ffi::c_void,
        proc_ctx: *mut std::ffi::c_void,
    ) -> Result<MpvEngine> {
        let mpv = Mpv::load(dll)?;
        mpv.set_option("config", "no")?;
        // 实验性 FBO 路径继续用 auto-safe；默认直接渲染路径在 new() 里
        // 使用 auto-safe，本机可正常选择 d3d11va。
        mpv.set_option("hwdec", "auto-safe")?;
        mpv.set_option("keep-open", "yes")?;
        mpv.set_option("keepaspect", "yes")?;
        mpv.set_option("panscan", "0")?;
        mpv.set_option("osd-level", "1")?;
        // OSD 只用来画我们自己的「画面文字」：默认的进度条/跳转提示/title 全关掉
        mpv.set_option("osd-bar", "no")?;
        mpv.set_option("osd-on-seek", "no")?;
        mpv.set_option("osd-playing-msg", "")?;
        mpv.set_option("audio-display", "no")?;
        mpv.set_option("input-default-bindings", "no")?;
        // render API 只能用 libmpv 这个视频输出
        mpv.set_option("vo", "libmpv")?;
        if let Ok(p) = std::env::var("SUBT_MPV_LOG") {
            let _ = mpv.set_option("log-file", &p);
        }
        mpv.initialize()?;

        // render context 必须在开始播放之前建好，
        // 否则 mpv 会退回到「自己开窗口」的老路子
        let api = mpv.render_api();
        let render = mpv::render::RenderContext::new(
            api.render_context_create,
            api.render_context_set_update_callback,
            api.render_context_update,
            api.render_context_free,
            mpv.handle(),
            get_proc_address,
            proc_ctx,
        )?;

        Self::with_observers(mpv, Some(render))
    }

    /// 无界面模式：不开窗口，也不出声。
    ///
    /// 给 AI 驱动的场景用：只做「播、跳、查状态」这些事，
    /// 不占屏幕也不出声。画面和声音都交给 mpv 的 null 输出。
    pub fn new_null(dll: &Path) -> Result<MpvEngine> {
        let mpv = Mpv::load(dll)?;
        mpv.set_option("config", "no")?;
        mpv.set_option("vo", "null")?;
        mpv.set_option("ao", "null")?;
        mpv.set_option("keep-open", "yes")?;
        mpv.set_option("osd-level", "1")?;
        // OSD 只用来画我们自己的「画面文字」：默认的进度条/跳转提示/title 全关掉
        mpv.set_option("osd-bar", "no")?;
        mpv.set_option("osd-on-seek", "no")?;
        mpv.set_option("osd-playing-msg", "")?;
        mpv.set_option("input-default-bindings", "no")?;
        if let Ok(p) = std::env::var("SUBT_MPV_LOG") {
            let _ = mpv.set_option("log-file", &p);
        }
        mpv.initialize()?;
        Self::with_observers(mpv, None)
    }

    /// 释放 render context（必须在 mpv 核心销毁之前）。
    ///
    /// mpv 的硬性要求：`mpv_render_context_free()` 要先于 `mpv_terminate_destroy()`。
    /// 更要命的是它是通过裸函数指针调 DLL 的——DLL 一旦先被卸载，
    /// 这个调用就是跳进已经释放的内存，进程当场崩掉
    /// （实测退出时崩在 ucrtbase.dll，异常码 0xC0000409）。
    pub fn shutdown_render(&mut self) {
        if let Some(r) = self.render.take() {
            drop(r);
        }
    }
}

/// 析构顺序的兜底：render context 必须先于 mpv 核心销毁。
///
/// `Drop::drop` 在字段析构之前跑，所以这里释放 render context 时，
/// mpv 核心和 libmpv.dll 都还活着——顺序是对的。
impl Drop for MpvEngine {
    fn drop(&mut self) {
        self.shutdown_render();
    }
}

impl Engine for MpvEngine {
    fn open(&mut self, path: &Path) -> Result<()> {
        let p = path.to_string_lossy().to_string();
        self.video_size = (0, 0);
        self.mpv.command(&["loadfile", &p, "replace"])?;
        if let Some(render) = &self.render {
            render.mark_pending();
        }
        Ok(())
    }

    fn open_url(&mut self, url: &str) -> Result<()> {
        // mpv 自己会发 HTTP Range 请求，后端 FileResponse 支持 206，
        // 所以拖进度条精确跳转也没问题。
        self.video_size = (0, 0);
        self.mpv.command(&["loadfile", url, "replace"])?;
        if let Some(render) = &self.render {
            render.mark_pending();
        }
        Ok(())
    }

    fn play(&mut self) -> Result<()> {
        self.mpv.set_flag("pause", false)
    }

    fn pause(&mut self) -> Result<()> {
        self.mpv.set_flag("pause", true)
    }

    fn set_pause(&mut self, paused: bool) -> Result<()> {
        self.mpv.set_flag("pause", paused)?;
        self.paused = paused;
        Ok(())
    }

    fn is_paused(&self) -> bool {
        self.paused
    }

    fn stop(&mut self) -> Result<()> {
        // 直播断了要回到「没有媒体」：stop 之后 position/duration 都归零，
        // 界面上那条直播进度就不至于停在半截
        self.mpv.command(&["stop"])?;
        self.position = 0.0;
        self.duration = 0.0;
        Ok(())
    }

    fn seek(&mut self, secs: f64) -> Result<()> {
        self.seek_with_mode(secs, false)
    }

    fn seek_with_mode(&mut self, secs: f64, preview: bool) -> Result<()> {
        // 拖动预览用关键帧，避免每 120ms 都从最近关键帧精确解码整个 GOP；
        // 松手/普通点击仍用 exact，保证字幕时间和画面定位准确。
        let flags = if preview {
            "absolute+keyframes"
        } else {
            "absolute+exact"
        };
        self.mpv
            .command(&["seek", &format!("{secs}"), flags])?;
        // 新位置的帧可能还没触发 update；强制画一次，避免拖动后纹理停在旧画面。
        if let Some(render) = &self.render {
            render.mark_pending();
        }
        Ok(())
    }

    fn position(&self) -> f64 {
        self.position
    }

    fn duration(&self) -> f64 {
        self.duration
    }

    fn set_volume(&mut self, v: f64) -> Result<()> {
        self.mpv.set_double("volume", v)?;
        self.volume = v;
        Ok(())
    }

    fn volume(&self) -> f64 {
        self.volume
    }

    fn set_mute(&mut self, muted: bool) -> Result<()> {
        self.mpv.set_flag("mute", muted)?;
        self.muted = muted;
        Ok(())
    }

    fn is_muted(&self) -> bool {
        self.muted
    }

    fn set_speed(&mut self, speed: f64) -> Result<()> {
        self.mpv.set_double("speed", speed)?;
        self.speed = speed;
        Ok(())
    }

    fn speed(&self) -> f64 {
        self.speed
    }

    fn load_subtitle(&mut self, path: &Path) -> Result<()> {
        // GBK/UTF-16 字幕直接交给 mpv 会整屏乱码：统一换一份 UTF-8 副本
        let view = crate::subs::utf8_view_path(path);
        let target = view.as_deref().unwrap_or(path);
        let p = target.to_string_lossy().to_string();
        // sub-add：外挂字幕；track 为 no 表示不自动选中
        self.mpv.command(&["sub-add", &p, "select"])?;
        Ok(())
    }

    fn set_sub_visible(&mut self, on: bool) -> Result<()> {
        self.mpv.set_flag("sub-visibility", on)
    }

    fn screenshot(&mut self, path: &Path) -> Result<()> {
        let p = path.to_string_lossy().to_string();
        // 先删旧文件：mpv 的同名文件不会覆盖占位的问题不存在，但调用方是
        // 「看到文件出现才算写完」，残留的上一帧会让它立刻读到旧内容。
        let _ = std::fs::remove_file(path);
        // 第二个参数 video = 不要字幕/OSD（mpv manual: screenshot-to-file <file> [flags]）
        self.mpv
            .command(&["screenshot-to-file", p.as_str(), "video"])?;
        Ok(())
    }

    fn reload_subtitle(&mut self, path: &Path) -> Result<()> {
        // 副本路径固定，先按最新磁盘内容重写一遍，再让 mpv 重读
        let view = crate::subs::utf8_view_path(path);
        let target = view.as_deref().unwrap_or(path);
        let p = target.to_string_lossy().to_string();
        // mpv 的 sub-reload 带路径时，要求路径和当初 sub-add 的那个**完全一致**，
        // 对不上就回 invalid parameter（Windows 上 mpv 存的是规范化过的路径，
        // 原始的 C:\... 往往对不上）。所以依次试三种写法：
        //   ① 原路径  ② file:// URL  ③ 不带参数
        // 不带参数时 mpv 的语义是「重载第一条外挂字幕轨」——工作台模式下就那一条。
        let url = path_to_file_url(target);
        let mut last: Option<anyhow::Error> = None;
        for args in [
            vec!["sub-reload", p.as_str()],
            vec!["sub-reload", url.as_str()],
            vec!["sub-reload"],
        ] {
            match self.mpv.command(&args) {
                Ok(()) => return Ok(()),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("sub-reload 失败")))
    }

    fn osd_overlay(&mut self, id: i64, data: Option<&str>, res: (u32, u32)) -> Result<()> {
        let id_s = id.to_string();
        match data {
            Some(d) if !d.trim().is_empty() => {
                let rx = res.0.max(16).to_string();
                let ry = res.1.max(16).to_string();
                self.mpv
                    .command(&["osd-overlay", id_s.as_str(), "ass-events", d, rx.as_str(), ry.as_str()])
            }
            // 空 = 把这层撤掉（format=none）
            _ => self.mpv.command(&["osd-overlay", id_s.as_str(), "none", "", "0", "0"]),
        }
    }

    fn refresh_video(&mut self) {
        if let Some(render) = self.render.as_ref() {
            render.mark_pending();
            return;
        }
        if self.duration > 0.0 && self.position.is_finite() && self.position >= 0.0 {
            let pos = format!("{:.3}", self.position);
            let _ = self.mpv.command(&["seek", pos.as_str(), "absolute+exact"]);
        }
    }

    /// 把当前帧画进 FBO。
    ///
    /// 只有 render API 模式才有画面可画；老路子画面在 mpv 自己的窗口里。
    /// 返回本次是否真的执行了 GPU 渲染。
    fn render_into(&mut self, fbo: &mpv::render::MpvOpenGlFbo, force: bool) -> bool {
        let Some(render) = self.render.as_ref() else {
            return false;
        };
        // mpv 文档要求：每次更新回调之后都要调一次 update。
        // 即使这次没有新帧也要调用，否则回调状态会一直积着。
        render.update();
        if force {
            render.mark_pending();
        }
        if !render.take_pending() {
            return false;
        }
        let api = self.mpv.render_api();
        // 不让 mpv 在 render() 里阻塞等待目标显示时刻。
        // 我们的 UI 随后还要 egui paint + swap_buffers（可能再等一次 vsync）；
        // 两段等待串起来会让 24fps 视频的实际循环变成约 15–17fps，
        // mpv 因 render 调用不及时而连续丢帧。画面节奏交给窗口的垂直同步。
        // 不用 mpv 的 flip_y：实测 mpv 画进 FBO 时 v=0 就是图像顶端，
        // 正好和 egui 的贴图方向一致；再翻一次反而倒了
        render.render(api.render_context_render, *fbo, false, false);
        true
    }

    /// 扫一遍 `track-list` 看有没有视频轨。
    ///
    /// 为什么不用 `vid` 属性：它的值是**选项**（`auto` / `no` / 轨号），
    /// 用户没动过就一直是 `auto`，跟这份文件到底有没有画面无关。
    /// `track-list` 才是解出来的真实轨道。
    ///
    /// 封面图那种「视频轨」要排除：`audio-display=no` 已经不让 mpv 把它当画面播，
    /// 但某些容器里它仍会留在轨道列表里（`albumart=yes`），当成视频就会白等画面。
    fn video_stream(&self) -> Option<bool> {
        let n: usize = self
            .mpv
            .get_string("track-list/count")?
            .trim()
            .parse()
            .ok()?;
        // 一条轨都没有：要么还没加载完，要么文件是空的，都还不够下结论
        if n == 0 {
            return None;
        }
        Some((0..n).any(|i| {
            if self.mpv.get_string(&format!("track-list/{i}/type")).as_deref() != Some("video") {
                return false;
            }
            // 没这个键（老版本 mpv）就当普通视频轨
            self.mpv
                .get_string(&format!("track-list/{i}/albumart"))
                .as_deref()
                != Some("yes")
        }))
    }

    fn poll(&mut self) -> Vec<EngineEvent> {
        use mpv::ffi::*;
        while let Some(ev) = self.mpv.poll_event() {
            match ev.event_id {
                MPV_EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                    let prop = unsafe { &*(ev.data as *const MpvEventProperty) };
                    if prop.name.is_null() {
                        continue;
                    }
                    let name = unsafe { CStr::from_ptr(prop.name) }.to_string_lossy();
                    unsafe {
                        match name.as_ref() {
                            "time-pos" if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                self.position = *(prop.data as *const f64);
                            }
                            "duration" if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                self.duration = *(prop.data as *const f64);
                            }
                            "volume" if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                self.volume = *(prop.data as *const f64);
                            }
                            "speed" if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                self.speed = *(prop.data as *const f64);
                            }
                            "mute" if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                self.muted = *(prop.data as *const c_int) != 0;
                            }
                            "pause" if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                self.paused = *(prop.data as *const c_int) != 0;
                            }
                            "dwidth" | "dheight"
                                if prop.format == MPV_FORMAT_INT64 && !prop.data.is_null() =>
                            {
                                let value = (*(prop.data as *const i64)).max(0) as u32;
                                if name == "dwidth" {
                                    self.video_size.0 = value;
                                } else {
                                    self.video_size.1 = value;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                MPV_EVENT_FILE_LOADED => {
                    self.position = 0.0;
                    self.duration = 0.0;
                    self.events.push(EngineEvent::FileLoaded);
                }
                MPV_EVENT_END_FILE => {
                    let reason = if ev.data.is_null() {
                        MPV_END_FILE_REASON_EOF
                    } else {
                        unsafe { (*(ev.data as *const MpvEventEndFile)).reason }
                    };
                    self.events.push(EngineEvent::EndFile(reason));
                }
                MPV_EVENT_IDLE => self.events.push(EngineEvent::Idle),
                MPV_EVENT_LOG_MESSAGE => {
                    // 调试用：mpv 的日志级别默认较高，只在出错时打
                    if ev.error < 0 {
                        self.events.push(EngineEvent::Error(format!(
                            "mpv 错误 {}",
                            self.mpv.error_string(ev.error)
                        )));
                    }
                }
                _ => {}
            }
        }
        std::mem::take(&mut self.events)
    }

    fn video_size(&self) -> Option<(u32, u32)> {
        let (w, h) = self.video_size;
        (w > 0 && h > 0).then_some((w, h))
    }

    fn performance_stats(&self) -> String {
        let get = |name: &str| {
            self.mpv
                .get_string(name)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "-".to_string())
        };
        format!(
            " | mpv drop={} vo-drop={} mistimed={} avdiff={} decoding={} hwdec={}",
            get("frame-drop-count"),
            get("vo-delayed-frame-count"),
            get("mistimed-frame-count"),
            get("avsync"),
            get("video-speed-correction"),
            get("hwdec-current")
        )
    }

    fn describe(&self) -> String {
        // mpv 的 client name 默认是 "main"，顶栏显示「客户端 main」对用户没意义，
        // 换成 mpv 自己报的用户代理串（形如 "mpv 0.42.0"）。
        // 注意：我们给网络媒体统一设了浏览器 UA（见 net_headers），
        // 所以只有看起来像 mpv 自己的 UA 才拿来显示，否则会变成一长串
        // Chrome 字符串，日志和按钮上都难看。
        if let Some(ua) = self.mpv.get_string("user-agent") {
            let ua = ua.trim();
            if ua.starts_with("mpv") {
                return ua.to_string();
            }
        }
        format!("libmpv · 客户端 {}", self.mpv.client_name())
    }
}

/// 把本地路径转成 file:// URL。
///
/// mpv 内部存外挂字幕路径时用的是规范化过的形式（Windows 上是
/// `file:///C:/...`），拿原始的 `C:\...` 去 sub-reload 对不上。
fn path_to_file_url(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_path_to_file_url() {
        assert_eq!(
            path_to_file_url(Path::new(r"C:\Users\me\a.ass")),
            "file:///C:/Users/me/a.ass"
        );
    }

    #[test]
    fn unix_path_to_file_url() {
        assert_eq!(
            path_to_file_url(Path::new("/tmp/a.ass")),
            "file:///tmp/a.ass"
        );
    }
}
