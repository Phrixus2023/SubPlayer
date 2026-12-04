//! 工作台联动：让 Rust 播放器跟着本机的 subtrans 工作台跑。
//!
//! 场景：电脑上跑工作台（FastAPI），播放器连上去
//! - 视频：直接用 `http://…/api/media/{job_id}` 播（后端流式吐，带 Range）
//! - 字幕：轮询 `http://…/api/jobs/{job_id}/subtitles.ass`
//!   —— 转录中是**流式**的，字幕会边转边出，所以要能热重载
//!
//! 字幕落一个临时文件再喂给 mpv：`sub-reload` 命令要的是文件路径，
//! 直接喂 URL mpv 认不了。

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::http::{self, Endpoint};

/// 轮询间隔
const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// 播放位置上报间隔：足够让网页高亮跟上，又不会每帧打一次后端。
const REPORT_INTERVAL: Duration = Duration::from_millis(250);
/// 单次请求超时
const TIMEOUT: Duration = Duration::from_secs(5);
/// 跳句指令的有效期：超过这个时间的指令直接忽略
const SEEK_TTL: Duration = Duration::from_secs(30);

/// 现在的 Unix 时间（秒）
fn now_unix() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 跳句指令该不该执行。
///
/// 太老的指令不执行——别把播放器拽回十分钟前点的那一句。
/// （工作台和播放器跑在同一台机器上，时钟是同一个，随便比。）
fn seek_fresh(at: f64, now: f64) -> bool {
    at > 0.0 && (now - at) >= 0.0 && (now - at) <= SEEK_TTL.as_secs_f64()
}

/// 工作台任务的状态（后端 /api/jobs/{id}/state 返回的）
#[derive(Debug, Clone, Default)]
pub struct WorkbenchState {
    pub status: String,
    pub phase: String,
    pub segments: usize,
    pub sub_offset: f64,
    pub source_name: String,
    pub has_translation: bool,
    /// 进度 0.0 ~ 1.0（顶栏进度条用）
    pub progress: f64,
    /// 阶段文案（"转录中 12/128" 之类，直接显示给用户）
    pub stage: String,
    /// 跳句指令序号：比已确认的大就说明工作台又点了新的一句
    pub seek_seq: u64,
    /// 跳句目标（媒体时间轴的秒数）
    pub seek_time: f64,
    /// 指令下达时刻（Unix 秒）：太老的指令就别执行了
    pub seek_at: f64,
}

/// 轮询回来的结果
pub enum Update {
    /// 第一次拿到字幕：要用 sub-add 挂上
    SubtitleAdded(PathBuf),
    /// 字幕变了：sub-reload 热重载
    SubtitleReloaded(PathBuf),
    /// 状态变了（转录进度、句数等）
    StateChanged,
    /// 工作台点了某一句：跳过去（媒体时间轴的秒数）
    SeekRequested(f64),
}

/// 一次后台轮询的原始结果。合并状态、判断跳句和写临时字幕都留在
/// UI 线程，后台线程不碰 Workbench，也不会和播放位置上报抢状态。
pub struct PollResult {
    pub subtitle: Result<http::Response, String>,
    pub state: Option<http::Response>,
}

/// 播放位置上报的结果；只用于收敛失败日志。
pub struct ReportResult {
    pub result: Result<(), String>,
}

struct PollRequest {
    endpoint: Endpoint,
    subtitle_url: String,
    state_url: String,
    etag: Option<String>,
    tx: mpsc::Sender<PollResult>,
}

struct ReportRequest {
    endpoint: Endpoint,
    url: String,
    body: String,
    tx: mpsc::Sender<ReportResult>,
}

/// 工作台连接
pub struct Workbench {
    endpoint: Endpoint,
    job_id: String,
    /// 后端给的 ETag，内容没变就回 304
    etag: Option<String>,
    /// 字幕临时文件路径
    subtitle_path: PathBuf,
    /// 上一次的状态
    last_state: Option<WorkbenchState>,
    /// 上次轮询时间
    last_poll: Instant,
    /// 字幕还没拿到（后端可能还在转录）
    subtitle_ready: bool,
    /// 连续失败次数（用来决定要不要吭声）
    errors: u32,
    /// 已经确认（上报给后端）的跳句指令时刻
    ack_at: f64,
    /// 上报播放位置连续失败次数（第一次吭声，之后安静）
    report_errors: u32,
    /// 上一次发出位置上报的时刻。
    last_report: Instant,
    /// 同一时刻最多一个轮询请求，超时后也不会叠出一串线程。
    poll_in_flight: bool,
    poll_rx: mpsc::Receiver<PollResult>,
    poll_tx: mpsc::Sender<PollResult>,
    /// 播放位置上报同样串行，避免旧响应晚于新响应回来。
    report_in_flight: bool,
    report_rx: mpsc::Receiver<ReportResult>,
    report_tx: mpsc::Sender<ReportResult>,
}

impl Workbench {
    pub fn new(endpoint: Endpoint, job_id: &str) -> Workbench {
        let subtitle_path = std::env::temp_dir().join(format!("subtrans_wb_{job_id}.ass"));
        let (poll_tx, poll_rx) = mpsc::channel();
        let (report_tx, report_rx) = mpsc::channel();
        Workbench {
            endpoint,
            job_id: String::from(job_id),
            etag: None,
            subtitle_path,
            last_state: None,
            last_poll: Instant::now() - POLL_INTERVAL,
            subtitle_ready: false,
            errors: 0,
            ack_at: 0.0,
            report_errors: 0,
            last_report: Instant::now() - POLL_INTERVAL,
            poll_in_flight: false,
            poll_rx,
            poll_tx,
            report_in_flight: false,
            report_rx,
            report_tx,
        }
    }

    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    /// 视频地址：让 mpv 直接拉后端的流式媒体
    pub fn media_url(&self) -> String {
        format!(
            "http://{}:{}/api/media/{}",
            self.endpoint.host, self.endpoint.port, self.job_id
        )
    }

    /// 字幕地址
    fn subtitle_url(&self) -> String {
        format!(
            "http://{}:{}/api/jobs/{}/subtitles.ass",
            self.endpoint.host, self.endpoint.port, self.job_id
        )
    }

    fn state_url(&self) -> String {
        format!(
            "http://{}:{}/api/jobs/{}/state",
            self.endpoint.host, self.endpoint.port, self.job_id
        )
    }

    fn playback_url(&self) -> String {
        format!(
            "http://{}:{}/api/jobs/{}/playback",
            self.endpoint.host, self.endpoint.port, self.job_id
        )
    }

    /// 推进后台轮询并收取已完成的结果。没有结果时立即返回，绝不等待网络。
    pub fn poll(&mut self) -> Vec<Update> {
        let mut out = Vec::new();
        while let Ok(result) = self.poll_rx.try_recv() {
            self.poll_in_flight = false;
            self.merge_poll_result(result, &mut out);
        }

        if !self.poll_in_flight && self.last_poll.elapsed() >= POLL_INTERVAL {
            self.last_poll = Instant::now();
            self.poll_in_flight = true;
            let req = PollRequest {
                endpoint: self.endpoint.clone(),
                subtitle_url: self.subtitle_url(),
                state_url: self.state_url(),
                etag: self.etag.clone(),
                tx: self.poll_tx.clone(),
            };
            // 每次只发一轮，超时后才允许下一轮；请求线程随结果自行退出。
            std::thread::spawn(move || {
                let subtitle = http::get(
                    &req.endpoint,
                    &req.subtitle_url,
                    req.etag.as_deref(),
                    TIMEOUT,
                );
                // 字幕连接失败时仍试一次状态没有意义；保持原来的行为：
                // 只有字幕请求成功才请求状态。
                let state = match &subtitle {
                    Ok(_) => http::get(&req.endpoint, &req.state_url, None, TIMEOUT).ok(),
                    Err(_) => None,
                };
                let _ = req.tx.send(PollResult { subtitle, state });
            });
        }
        out
    }

    fn merge_poll_result(&mut self, result: PollResult, out: &mut Vec<Update>) {
        // ---- 字幕 ----
        match result.subtitle {
            Ok(resp) => {
                // 连上了：把之前的错误状态清掉
                if self.errors > 0 {
                    eprintln!("工作台恢复连接");
                    self.errors = 0;
                }
                if resp.not_modified() {
                    // 内容没变
                } else if resp.is_ok() {
                    if let Some(tag) = &resp.etag {
                        self.etag = Some(tag.clone());
                    }
                    let text = resp.text();
                    if !text.trim().is_empty() {
                        if let Err(e) = std::fs::write(&self.subtitle_path, text.as_bytes()) {
                            eprintln!("写字幕临时文件失败：{e}");
                        } else if self.subtitle_ready {
                            out.push(Update::SubtitleReloaded(self.subtitle_path.clone()));
                        } else {
                            self.subtitle_ready = true;
                            out.push(Update::SubtitleAdded(self.subtitle_path.clone()));
                        }
                    }
                } else if resp.status != 409 {
                    // 409：还没字幕内容；其它状态码先不打扰用户
                    eprintln!("取字幕失败：HTTP {}", resp.status);
                }
            }
            Err(e) => {
                // 后端没起的时候不该每 2 秒刷一次屏：第一次吭声，之后安静
                if self.errors == 0 {
                    eprintln!("连工作台失败：{e}");
                }
                self.errors += 1;
            }
        }

        // ---- 状态 ----
        if let Some(resp) = result.state {
            if resp.is_ok() {
                if let Some(st) = parse_state(&resp.text()) {
                    let changed = self
                        .last_state
                        .as_ref()
                        .map(|old| {
                            old.status != st.status
                                || old.segments != st.segments
                                || old.has_translation != st.has_translation
                        })
                        .unwrap_or(true);
                    if changed {
                        out.push(Update::StateChanged);
                    }
                    // 跳句指令：时间戳比上次执行的新 = 工作台点了新的一句。
                    // 用时间戳而不是序号：后端重启后序号会归零，
                    // 用序号的话播放器会以为「这条已经执行过了」而永远不跳。
                    if st.seek_at > self.ack_at {
                        self.ack_at = st.seek_at;
                        if seek_fresh(st.seek_at, now_unix()) {
                            out.push(Update::SeekRequested(st.seek_time));
                        } else {
                            eprintln!("跳句指令过期，忽略");
                        }
                    }
                    self.last_state = Some(st);
                }
            }
        }
    }

    /// 把自己的播放位置报给工作台（联动的「反向」通道）。
    ///
    /// 网页端拿到这个位置就会把表格高亮跟着挪过来，
    /// 「用外部播放器看、用工作台审校字幕」就能对上行。
    ///
    /// `ack_at` 顺手把已执行的跳句指令时刻报回去——后端据此销掉指令，
    /// 不然每轮询一次就会重复跳同一条。
    pub fn report_playback(&mut self, position: f64, paused: bool, duration: f64) {
        while let Ok(result) = self.report_rx.try_recv() {
            self.report_in_flight = false;
            match result.result {
                Ok(()) => self.report_errors = 0,
                Err(e) => {
                    // 上报失败不用打扰用户：后端可能正忙，下一轮再报就是了
                    if self.report_errors == 0 {
                        eprintln!("上报播放位置失败：{e}");
                    }
                    self.report_errors += 1;
                }
            }
        }
        if self.report_in_flight || self.last_report.elapsed() < REPORT_INTERVAL {
            return;
        }
        self.last_report = Instant::now();
        self.report_in_flight = true;
        let body = format!(
            "{{\"source\":\"player\",\"position\":{:.3},\"paused\":{},\"duration\":{:.3},\"ack_at\":{:.3}}}",
            position.max(0.0),
            if paused { "true" } else { "false" },
            duration.max(0.0),
            self.ack_at
        );
        let req = ReportRequest {
            endpoint: self.endpoint.clone(),
            url: self.playback_url(),
            body,
            tx: self.report_tx.clone(),
        };
        std::thread::spawn(move || {
            let result = http::post_json(&req.endpoint, &req.url, &req.body, TIMEOUT)
                .map(|resp| {
                    if resp.is_ok() {
                        Ok(())
                    } else {
                        Err(format!("HTTP {}", resp.status))
                    }
                })
                .and_then(|r| r);
            let _ = req.tx.send(ReportResult { result });
        });
    }

    /// 状态摘要（显示在界面上）
    pub fn state(&self) -> Option<&WorkbenchState> {
        self.last_state.as_ref()
    }
}

/// 解析 /state 返回的 JSON。
///
/// 不想引 serde_json——这个接口字段固定，手写个极简取值就够。
fn parse_state(json: &str) -> Option<WorkbenchState> {
    let mut st = WorkbenchState::default();
    st.status = json_string(json, "status").unwrap_or_default();
    st.phase = json_string(json, "phase").unwrap_or_default();
    st.source_name = json_string(json, "source_name").unwrap_or_default();
    st.segments = json_number(json, "segments").unwrap_or(0.0) as usize;
    st.sub_offset = json_number(json, "sub_offset").unwrap_or(0.0);
    st.has_translation = json_bool(json, "has_translation").unwrap_or(false);
    st.progress = json_number(json, "progress").unwrap_or(0.0).clamp(0.0, 1.0);
    st.stage = json_string(json, "stage").unwrap_or_default();
    st.seek_seq = json_number(json, "seek_seq").unwrap_or(0.0).max(0.0) as u64;
    st.seek_time = json_number(json, "seek_time").unwrap_or(-1.0);
    st.seek_at = json_number(json, "seek_at").unwrap_or(0.0);
    Some(st)
}

/// 从 JSON 里取一个字符串字段
fn json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)? + needle.len();
    let rest = &json[start..];
    let colon = rest.find(':')? + 1;
    let rest = &rest[colon..];
    let rest = rest.trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let rest = &rest[1..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// 从 JSON 里取一个数字字段
fn json_number(json: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)? + needle.len();
    let rest = &json[start..];
    let colon = rest.find(':')? + 1;
    let rest = rest[colon..].trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.' || c == 'e' || c == '+'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// 从 JSON 里取一个布尔字段
fn json_bool(json: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)? + needle.len();
    let rest = &json[start..];
    let colon = rest.find(':')? + 1;
    let rest = rest[colon..].trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_state_json() {
        let json = r#"{"id":"abc","status":"running","phase":"transcribe",
                       "segments":42,"sub_offset":1.25,"source_name":"a.mp4",
                       "has_translation":false,"progress":0.625,"stage":"转录中 80/128"}"#;
        let st = parse_state(json).unwrap();
        assert_eq!(st.status, "running");
        assert_eq!(st.phase, "transcribe");
        assert_eq!(st.segments, 42);
        assert_eq!(st.sub_offset, 1.25);
        assert_eq!(st.source_name, "a.mp4");
        assert!(!st.has_translation);
        assert!((st.progress - 0.625).abs() < 1e-9);
        assert_eq!(st.stage, "转录中 80/128");
    }

    #[test]
    fn progress_is_clamped_and_optional() {
        // 后端偶尔会给出略超 100% 的估算值：进度条吃不下超过 1.0 的数
        assert_eq!(parse_state(r#"{"progress":1.8}"#).unwrap().progress, 1.0);
        assert_eq!(parse_state(r#"{"progress":-0.5}"#).unwrap().progress, 0.0);
        // 老版本后端没有这两个字段：不能当成解析失败
        let st = parse_state(r#"{"status":"running"}"#).unwrap();
        assert_eq!(st.progress, 0.0);
        assert_eq!(st.stage, "");
    }

    #[test]
    fn parses_state_with_seek_command() {
        let json = r#"{"id":"abc","status":"done","phase":"translate","segments":10,
                       "sub_offset":0.0,"source_name":"a.mp4","has_translation":true,
                       "seek_seq":7,"seek_time":123.5,"seek_at":1700000000.0}"#;
        let st = parse_state(json).unwrap();
        assert_eq!(st.seek_seq, 7);
        assert_eq!(st.seek_time, 123.5);
        assert_eq!(st.seek_at, 1700000000.0);
    }

    #[test]
    fn seek_command_must_be_fresh() {
        let now = 1_000_000.0;
        // 刚下达的指令要执行
        assert!(seek_fresh(now - 2.0, now));
        // 超过有效期的指令不执行：别把播放器拽回十分钟前
        assert!(!seek_fresh(now - 120.0, now));
        // 还没下达过指令
        assert!(!seek_fresh(0.0, now));
        // 时钟倒挂（后端重启之类）时保守起见不执行
        assert!(!seek_fresh(now + 60.0, now));
    }

    #[test]
    fn repeated_seek_command_is_applied_only_once() {
        let mut wb = Workbench::new(Endpoint::default(), "job7");
        let at = now_unix() - 1.0;
        let state = format!(
            r#"{{"status":"done","segments":3,"seek_time":12.5,"seek_at":{at:.3}}}"#
        );
        let result = || PollResult {
            subtitle: Ok(http::Response {
                status: 304,
                body: Vec::new(),
                etag: None,
            }),
            state: Some(http::Response {
                status: 200,
                body: state.clone().into_bytes(),
                etag: None,
            }),
        };

        let mut first = Vec::new();
        wb.merge_poll_result(result(), &mut first);
        assert!(first
            .iter()
            .any(|u| matches!(u, Update::SeekRequested(t) if (*t - 12.5).abs() < 1e-9)));

        let mut second = Vec::new();
        wb.merge_poll_result(result(), &mut second);
        assert!(
            !second
                .iter()
                .any(|u| matches!(u, Update::SeekRequested(_))),
            "同一条指令在 ack 前可能被多轮轮询读到，不能反复跳转"
        );
    }

    #[test]
    fn media_and_subtitle_urls() {
        let wb = Workbench::new(Endpoint::default(), "job7");
        assert_eq!(wb.media_url(), "http://127.0.0.1:8765/api/media/job7");
        assert!(wb.subtitle_url().ends_with("/api/jobs/job7/subtitles.ass"));
        assert!(wb.playback_url().ends_with("/api/jobs/job7/playback"));
    }
}
