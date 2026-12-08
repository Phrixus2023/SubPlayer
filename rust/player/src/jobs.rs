//! 原生任务中心：历史列表、新建转录和生命周期操作。
//!
//! 当前任务的播放/字幕轮询仍由 `workbench.rs` 和 `table.rs` 负责；本模块
//! 只管理列表快照、表单和一次性操作，避免复制第二套任务状态机。

use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::http::{self, Endpoint};
use crate::json::Value;

const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct JobSummary {
    pub id: String,
    pub source_name: String,
    pub source_path: String,
    pub status: String,
    pub stage: String,
    pub phase: String,
    pub resumable: bool,
    pub progress: f64,
    pub duration: f64,
    pub target_lang: String,
    pub language: String,
    pub asr_engine: String,
    pub auto_save: bool,
    pub save_kind: String,
    pub save_fmt: String,
    pub error: String,
    pub saved_path: String,
    pub created: f64,
    pub sub_offset: f64,
    pub segments: usize,
}

impl JobSummary {
    pub fn from_json(v: &Value) -> Option<Self> {
        let id = v.get("id").and_then(Value::as_str)?.to_string();
        if id.is_empty() {
            return None;
        }
        let status = text(v, "status");
        let phase = text(v, "phase");
        let resumable = v
            .get("resumable")
            .and_then(Value::as_bool)
            .unwrap_or(phase == "transcribe" && matches!(status.as_str(), "interrupted" | "cancelled"));
        Some(Self {
            id,
            source_name: text(v, "source_name"),
            source_path: text(v, "source_path"),
            status,
            stage: text(v, "stage"),
            phase,
            resumable,
            progress: number(v, "progress").clamp(0.0, 1.0),
            duration: number(v, "duration").max(0.0),
            target_lang: text(v, "target_lang"),
            language: {
                let lang = text(v, "language");
                if lang.is_empty() { "auto".to_string() } else { lang }
            },
            asr_engine: {
                let e = text(v, "asr_engine");
                if e.is_empty() { "qwen3".to_string() } else { e }
            },
            auto_save: v.get("auto_save").and_then(Value::as_bool).unwrap_or(true),
            // 缺失与空串都表示旧后端没有任务级选择，由主程序回落全局偏好。
            save_kind: text(v, "save_kind"),
            save_fmt: text(v, "save_fmt"),
            error: text(v, "error"),
            saved_path: text(v, "saved_path"),
            created: number(v, "created"),
            sub_offset: number(v, "sub_offset"),
            segments: v
                .get("segment_count")
                .and_then(Value::as_f64)
                .map(|n| n.max(0.0) as usize)
                .or_else(|| v.get("segments").and_then(Value::as_array).map(|s| s.len()))
                .unwrap_or(0),
        })
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "running" | "translating")
    }

    pub fn can_resume(&self) -> bool {
        self.resumable
    }

    pub fn status_label(&self) -> &str {
        let zh = match self.status.as_str() {
            "pending" => "等待中",
            "running" => "转录中",
            "transcribed" => "待翻译",
            "translating" => "翻译中",
            "done" => "已完成",
            "cancelled" => "已取消",
            "interrupted" => "已中断",
            "error" | "failed" => "失败",
            _ => {
                return if self.status.is_empty() {
                    crate::i18n::tr("未知")
                } else {
                    self.status.as_str()
                };
            }
        };
        zh
    }

    pub fn progress_percent(&self) -> i32 {
        (self.progress * 100.0).round().clamp(0.0, 100.0) as i32
    }

    /// 创建时间只用于列表定位；使用本机时区的月日时分。
    #[cfg(windows)]
    pub fn created_label(&self) -> String {
        if self.created <= 0.0 {
            return String::new();
        }
        #[repr(C)]
        struct SystemTime {
            year: u16, month: u16, day_of_week: u16, day: u16,
            hour: u16, minute: u16, second: u16, milliseconds: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn FileTimeToLocalFileTime(lp_file_time: &u64, lp_local_file_time: &mut u64) -> i32;
            fn FileTimeToSystemTime(lp_file_time: &u64, lp_system_time: &mut SystemTime) -> i32;
        }
        // Unix epoch (1970-01-01) 与 Windows FILETIME (1601-01-01) 的 100ns 差。
        let filetime = ((self.created.max(0.0) as u64) * 10_000_000) + 116_444_736_000_000_000;
        let mut local = 0u64;
        let mut st = unsafe { std::mem::zeroed::<SystemTime>() };
        let ok = unsafe { FileTimeToLocalFileTime(&filetime, &mut local) } != 0
            && unsafe { FileTimeToSystemTime(&local, &mut st) } != 0;
        if ok {
            format!("{:02}-{:02} {:02}:{:02}", st.month, st.day, st.hour, st.minute)
        } else {
            String::new()
        }
    }

    #[cfg(not(windows))]
    pub fn created_label(&self) -> String {
        if self.created <= 0.0 { String::new() } else { format!("{:.0}s", self.created) }
    }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn number(v: &Value, key: &str) -> f64 {
    match v.get(key) {
        Some(Value::Num(n)) => *n,
        _ => 0.0,
    }
}

#[derive(Debug, Clone, Default)]
pub struct StatusInfo {
    pub asr_ready: bool,
    pub languages: Vec<(String, String)>,
    pub asr_languages: Vec<(String, String)>,
    pub engines: Vec<(String, String, bool)>,
}

impl StatusInfo {
    pub fn from_json(v: &Value) -> Self {
        let parse_lang = |key: &str| {
            v.get(key)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|x| {
                            Some((
                                x.get("code")?.as_str()?.to_string(),
                                x.get("label")?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        // /api/status 的 languages 是 {code: label}，asr_languages 是数组。
        let languages = v
            .get("languages")
            .and_then(Value::as_object)
            .map(|m| {
                // 顺序由后端决定（常用语言在前），这里不能再排序，
                // 否则中文/English/日本語 会被排到字母表的后面去。
                m.iter()
                    .map(|(code, label)| {
                        (code.clone(), label.as_str().unwrap_or(code).to_string())
                    })
                    .collect()
            })
            .unwrap_or_else(|| parse_lang("languages"));
        let engines = v
            .get("engines")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|x| {
                        Some((
                            x.get("key")?.as_str()?.to_string(),
                            x.get("label")?.as_str().unwrap_or("识别引擎").to_string(),
                            x.get("available").and_then(Value::as_bool).unwrap_or(true),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            asr_ready: v.get("asr_ready").and_then(Value::as_bool).unwrap_or(false),
            languages,
            asr_languages: parse_lang("asr_languages"),
            engines,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Active,
    Done,
    Problem,
}

impl Filter {
    pub const ALL: [Filter; 4] = [Filter::All, Filter::Active, Filter::Done, Filter::Problem];
    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "全部",
            Filter::Active => "进行中",
            Filter::Done => "已完成",
            Filter::Problem => "需处理",
        }
    }
    pub fn matches(self, job: &JobSummary) -> bool {
        match self {
            Filter::All => true,
            Filter::Active => job.is_running() || job.status == "transcribed",
            Filter::Done => job.status == "done",
            Filter::Problem => {
                job.can_resume() || matches!(job.status.as_str(), "error" | "failed" | "interrupted")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewJobForm {
    pub paths: Vec<String>,
    pub language: String,
    pub asr_engine: String,
    pub auto_save: bool,
    pub save_kind: String,
    pub save_fmt: String,
    pub drag_creates_job: bool,
}

impl Default for NewJobForm {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            language: "auto".into(),
            asr_engine: "qwen3".into(),
            auto_save: true,
            save_kind: "bilingual".into(),
            save_fmt: "ass".into(),
            drag_creates_job: false,
        }
    }
}

impl NewJobForm {
    pub fn body(&self, path: &str) -> String {
        let lang = if self.language == "auto" { "auto" } else { &self.language };
        let mut body = Value::object();
        body.set("path", Value::Str(path.to_string()));
        body.set("language", Value::Str(lang.to_string()));
        body.set("asr_engine", Value::Str(self.asr_engine.clone()));
        body.set("auto_save", Value::Bool(self.auto_save));
        body.set("save_kind", Value::Str(self.save_kind.clone()));
        body.set("save_fmt", Value::Str(self.save_fmt.clone()));
        body.to_json()
    }
}

pub struct Center {
    pub open: bool,
    pub jobs: Vec<JobSummary>,
    pub status: StatusInfo,
    pub search: String,
    pub filter: Filter,
    pub loading: bool,
    pub loaded_once: bool,
    pub error: Option<String>,
    pub last_refresh: Option<Instant>,
    pub form: NewJobForm,
    pub show_new: bool,
    pub creating: bool,
    create_total: usize,
    create_finished: usize,
    created_ids: Vec<String>,
    create_failures: Vec<(String, String)>,
    pub action_job: Option<String>,
    pub notice: Option<String>,
    refresh_generation: u64,
    refresh_in_flight: Option<u64>,
    refresh_tx: mpsc::Sender<RefreshResult>,
    refresh_rx: mpsc::Receiver<RefreshResult>,
    action_tx: mpsc::Sender<ActionResult>,
    action_rx: mpsc::Receiver<ActionResult>,
    create_tx: mpsc::Sender<CreateResult>,
    create_rx: mpsc::Receiver<CreateResult>,
}

#[derive(Debug)]
pub struct RefreshResult {
    pub generation: u64,
    pub result: Result<(Vec<JobSummary>, StatusInfo), String>,
}

#[derive(Debug)]
pub enum Event {
    Refreshed,
    Created { ids: Vec<String>, failures: Vec<(String, String)> },
    ActionDone { job_id: String, action: String, result: Result<String, String> },
}

#[derive(Debug, Clone)]
pub struct ActionResult {
    pub job_id: String,
    pub action: String,
    pub result: Result<String, String>,
}

#[derive(Debug, Clone)]
pub struct CreateResult {
    pub index: usize,
    pub total: usize,
    pub path: String,
    pub result: Result<String, String>,
}

impl Center {
    pub fn new() -> Self {
        let (refresh_tx, refresh_rx) = mpsc::channel();
        let (action_tx, action_rx) = mpsc::channel();
        let (create_tx, create_rx) = mpsc::channel();
        Self {
            open: false,
            jobs: Vec::new(),
            status: StatusInfo::default(),
            search: String::new(),
            filter: Filter::All,
            loading: false,
            loaded_once: false,
            error: None,
            last_refresh: None,
            form: NewJobForm::default(),
            show_new: false,
            creating: false,
            create_total: 0,
            create_finished: 0,
            created_ids: Vec::new(),
            create_failures: Vec::new(),
            action_job: None,
            notice: None,
            refresh_generation: 0,
            refresh_in_flight: None,
            refresh_tx,
            refresh_rx,
            action_tx,
            action_rx,
            create_tx,
            create_rx,
        }
    }

    pub fn visible_jobs(&self) -> impl Iterator<Item = &JobSummary> {
        let q = self.search.trim().to_lowercase();
        self.jobs.iter().filter(move |j| {
            self.filter.matches(j)
                && (q.is_empty()
                    || j.source_name.to_lowercase().contains(&q)
                    || j.id.to_lowercase().contains(&q)
                    || j.stage.to_lowercase().contains(&q)
                    || j.error.to_lowercase().contains(&q))
        })
    }

    pub fn request_refresh(&mut self, ep: &Endpoint, force: bool) {
        if self.refresh_in_flight.is_some() {
            return;
        }
        if !force
            && self
                .last_refresh
                .map(|t| t.elapsed() < Duration::from_secs(3))
                .unwrap_or(false)
        {
            return;
        }
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        let generation = self.refresh_generation;
        self.refresh_in_flight = Some(generation);
        self.loading = true;
        let ep = ep.clone();
        let tx = self.refresh_tx.clone();
        std::thread::spawn(move || {
            let result = fetch_snapshot(&ep);
            let _ = tx.send(RefreshResult { generation, result });
        });
    }

    pub fn poll_refresh(&mut self) -> Vec<RefreshResult> {
        let mut accepted = Vec::new();
        while let Ok(msg) = self.refresh_rx.try_recv() {
            // 旧代际结果不能覆盖刷新后的列表；同一时刻只会有一个请求，
            // 但测试或未来的取消/重启可能制造迟到消息。
            if self.refresh_in_flight != Some(msg.generation) {
                continue;
            }
            self.refresh_in_flight = None;
            self.loading = false;
            match &msg.result {
                Ok((jobs, status)) => {
                    self.jobs = jobs.clone();
                    self.status = status.clone();
                    self.loaded_once = true;
                    self.error = None;
                    self.last_refresh = Some(Instant::now());
                }
                Err(e) => {
                    self.error = Some(e.clone());
                }
            }
            accepted.push(msg);
        }
        accepted
    }

    /// 测试/宿主注入已完成响应，走与真实通道相同的代际检查。
    #[cfg(test)]
    pub fn accept_refresh_for_test(&mut self, msg: RefreshResult) -> bool {
        if self.refresh_in_flight != Some(msg.generation) {
            return false;
        }
        self.refresh_in_flight = None;
        self.loading = false;
        match msg.result {
            Ok((jobs, status)) => {
                self.jobs = jobs;
                self.status = status;
                self.loaded_once = true;
                self.error = None;
                self.last_refresh = Some(Instant::now());
            }
            Err(e) => self.error = Some(e),
        }
        true
    }

    pub fn request_action(&mut self, ep: &Endpoint, job_id: &str, action: &str) -> bool {
        if self.action_job.is_some() {
            return false;
        }
        // 删除是唯一的 DELETE；显式写出来，免得以后有人照着 POST 分支
        // 往里加动作时把方法用错。
        let path = match action {
            "cancel" => format!("/api/jobs/{job_id}/cancel"),
            "resume" => format!("/api/jobs/{job_id}/resume"),
            "retry" => format!("/api/jobs/{job_id}/resume"),
            "delete" => format!("/api/jobs/{job_id}"),
            _ => return false,
        };
        self.action_job = Some(job_id.to_string());
        let ep = ep.clone();
        let tx = self.action_tx.clone();
        let id = job_id.to_string();
        let act = action.to_string();
        std::thread::spawn(move || {
            let resp = if act == "delete" {
                http::delete(&ep, &path, TIMEOUT)
            } else {
                http::post_json(&ep, &path, "{}", TIMEOUT)
            };
            let result = resp
                .map_err(|e| format!("请求失败：{e}"))
                .and_then(|r| {
                    if r.is_ok() {
                        Ok(id.clone())
                    } else {
                        Err(api_error(&r))
                    }
                });
            let _ = tx.send(ActionResult {
                job_id: id,
                action: act,
                result,
            });
        });
        true
    }

    pub fn poll_action(&mut self) -> Vec<ActionResult> {
        let mut out = Vec::new();
        while let Ok(msg) = self.action_rx.try_recv() {
            if self.action_job.as_deref() == Some(msg.job_id.as_str()) {
                self.action_job = None;
            }
            out.push(msg);
        }
        out
    }

    fn begin_create_batch(&mut self) -> Option<Vec<(String, String)>> {
        if self.creating || self.form.paths.is_empty() {
            return None;
        }
        let batch: Vec<_> = self.form.paths.iter().map(|p| (p.clone(), self.form.body(p))).collect();
        self.creating = true;
        self.create_total = batch.len();
        self.create_finished = 0;
        self.created_ids.clear();
        self.create_failures.clear();
        Some(batch)
    }

    pub fn start_create(&mut self, ep: &Endpoint) -> bool {
        let Some(batch) = self.begin_create_batch() else { return false; };
        let total = batch.len();
        let ep = ep.clone();
        let tx = self.create_tx.clone();
        std::thread::spawn(move || {
            for (index, (path, body)) in batch.into_iter().enumerate() {
                let result = http::post_json(&ep, "/api/local", &body, TIMEOUT)
                    .map_err(|e| format!("连接后端失败：{e}"))
                    .and_then(|r| {
                        if !r.is_ok() {
                            return Err(api_error(&r));
                        }
                        let text = r.text();
                        let v = Value::parse(&text)
                            .ok_or_else(|| "后端返回的任务信息无法解析".to_string())?;
                        v.get("id")
                            .or_else(|| v.get("job_id"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .filter(|id| !id.is_empty())
                            .ok_or_else(|| "后端没有返回任务 id".to_string())
                    });
                let send = tx.send(CreateResult {
                    index,
                    total,
                    path: path.clone(),
                    result,
                });
                if send.is_err() {
                    break;
                }
            }
        });
        true
    }

    pub fn poll_create(&mut self) -> Vec<CreateResult> {
        let mut out = Vec::new();
        while let Ok(msg) = self.create_rx.try_recv() {
            if msg.index + 1 >= msg.total {
                self.creating = false;
            }
            out.push(msg);
        }
        out
    }

    /// 汇总后台消息。创建批次只在整批结束时产生一次 `Created`。
    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if !self.poll_refresh().is_empty() {
            events.push(Event::Refreshed);
        }
        for msg in self.poll_action() {
            match &msg.result {
                Ok(_) => self.error = None,
                Err(e) => self.error = Some(e.clone()),
            }
            events.push(Event::ActionDone {
                job_id: msg.job_id,
                action: msg.action,
                result: msg.result,
            });
        }
        let creates = self.poll_create();
        if !creates.is_empty() {
            let total = self.create_total;
            for msg in creates {
                self.create_finished += 1;
                match msg.result {
                    Ok(id) => self.created_ids.push(id),
                    Err(e) => self.create_failures.push((msg.path, e)),
                }
            }
            if self.create_finished >= total {
                self.creating = false;
                if !self.create_failures.is_empty() {
                    self.error = Some(
                        self.create_failures
                            .iter()
                            .map(|(path, error)| format!("{path}：{error}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
                self.notice = Some(format!(
                    "批次完成：{} 个成功，{} 个失败（共 {total} 个）",
                    self.created_ids.len(),
                    self.create_failures.len()
                ));
                // 仅整批结束时通知宿主，避免中途清空表单或反复打开任务。
                events.push(Event::Created {
                    ids: std::mem::take(&mut self.created_ids),
                    failures: std::mem::take(&mut self.create_failures),
                });
            }
        }
        events
    }

    pub fn prefs(&self) -> NewJobPrefs {
        NewJobPrefs {
            language: self.form.language.clone(),
            asr_engine: self.form.asr_engine.clone(),
            auto_save: self.form.auto_save,
            save_kind: self.form.save_kind.clone(),
            save_fmt: self.form.save_fmt.clone(),
            drag_creates_job: self.form.drag_creates_job,
        }
    }

    pub fn apply_prefs(&mut self, p: NewJobPrefs) {
        self.form.language = p.language;
        self.form.asr_engine = p.asr_engine;
        self.form.auto_save = p.auto_save;
        self.form.save_kind = p.save_kind;
        self.form.save_fmt = p.save_fmt;
        self.form.drag_creates_job = p.drag_creates_job;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewJobPrefs {
    pub language: String,
    pub asr_engine: String,
    pub auto_save: bool,
    pub save_kind: String,
    pub save_fmt: String,
    pub drag_creates_job: bool,
}

impl Default for NewJobPrefs {
    fn default() -> Self {
        let f = NewJobForm::default();
        Self {
            language: f.language,
            asr_engine: f.asr_engine,
            auto_save: f.auto_save,
            save_kind: f.save_kind,
            save_fmt: f.save_fmt,
            drag_creates_job: f.drag_creates_job,
        }
    }
}

fn fetch_snapshot(ep: &Endpoint) -> Result<(Vec<JobSummary>, StatusInfo), String> {
    let jobs_resp = http::get(ep, "/api/jobs", None, TIMEOUT).map_err(|e| format!("连接后端失败：{e}"))?;
    if !jobs_resp.is_ok() {
        return Err(api_error(&jobs_resp));
    }
    let jobs_json = Value::parse(&jobs_resp.text()).ok_or_else(|| "任务列表不是有效 JSON".to_string())?;
    let items = jobs_json.as_array().ok_or_else(|| "任务列表格式不对".to_string())?;
    let jobs = items.iter().filter_map(JobSummary::from_json).collect();
    // 状态接口只用于语言/引擎；旧后端失败不应让整个历史列表不可用。
    let status = http::get(ep, "/api/status", None, TIMEOUT)
        .ok()
        .filter(|r| r.is_ok())
        .and_then(|r| Value::parse(&r.text()))
        .map(|v| StatusInfo::from_json(&v))
        .unwrap_or_default();
    Ok((jobs, status))
}

pub fn api_error(resp: &http::Response) -> String {
    let text = resp.text();
    if let Some(v) = Value::parse(&text) {
        if let Some(detail) = v.get("detail").and_then(Value::as_str) {
            return format!("HTTP {}：{detail}", resp.status);
        }
    }
    let brief: String = text.chars().take(240).collect();
    if brief.trim().is_empty() {
        format!("HTTP {}", resp.status)
    } else {
        format!("HTTP {}：{}", resp.status, brief.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_order_follows_backend() {
        // 后端按「常用语言在前」给顺序，客户端不能自作主张排序。
        let v = Value::parse(
            r#"{"languages":{"zh":"中文","en":"English","ja":"日本語","ru":"Русский"}}"#,
        )
        .unwrap();
        let st = StatusInfo::from_json(&v);
        let codes: Vec<&str> = st.languages.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(codes, ["zh", "en", "ja", "ru"]);
    }

    #[test]
    fn parses_full_and_partial_job_summaries() {
        let full = Value::parse(r#"{"id":"abc","source_name":"a.mp4","status":"running","phase":"transcribe","stage":"识别中","progress":0.426,"resumable":false,"error":"","created":12.5,"auto_save":true,"save_fmt":"srt"}"#).unwrap();
        let j = JobSummary::from_json(&full).unwrap();
        assert_eq!(j.id, "abc");
        assert_eq!(j.progress_percent(), 43);
        assert!(j.is_running());
        assert!(!j.can_resume());
        assert_eq!(j.status_label(), "转录中");
        assert_eq!(j.save_fmt, "srt");

        let partial = Value::parse(r#"{"id":"old","status":"cancelled","phase":"transcribe"}"#).unwrap();
        let old = JobSummary::from_json(&partial).unwrap();
        assert!(old.resumable, "旧后端缺 resumable 时应按状态推导");
        assert_eq!(old.language, "auto");
        assert_eq!(old.asr_engine, "qwen3");
        assert!(old.save_kind.is_empty(), "缺字段必须留给主程序回落全局偏好");
        assert!(old.save_fmt.is_empty());
        assert!(old.can_resume());
        assert!(JobSummary::from_json(&Value::parse(r#"{"source_name":"no-id"}"#).unwrap()).is_none());
    }

    #[test]
    fn parses_language_maps_and_engine_list() {
        let v = Value::parse(r#"{"asr_languages":[{"code":"auto","label":"自动检测"}],"languages":{"zh":"简体中文","en":"English"},"engines":[{"key":"qwen3","label":"Qwen","available":false}]}"#).unwrap();
        let s = StatusInfo::from_json(&v);
        assert_eq!(s.asr_languages[0].0, "auto");
        assert_eq!(s.languages.len(), 2);
        assert_eq!(s.engines[0].0, "qwen3");
        assert!(!s.engines[0].2);
    }

    #[test]
    fn filters_and_search_match_job_metadata() {
        let v = Value::parse(r#"{"id":"x","source_name":"访谈.mp4","status":"interrupted","phase":"transcribe","resumable":true}"#).unwrap();
        let j = JobSummary::from_json(&v).unwrap();
        assert!(Filter::Problem.matches(&j));
        assert!(!Filter::Done.matches(&j));

        let mut c = Center::new();
        c.jobs = vec![j];
        c.search = "访谈".into();
        assert_eq!(c.visible_jobs().count(), 1);
        c.search = "不存在".into();
        assert_eq!(c.visible_jobs().count(), 0);
        c.search.clear();
        c.filter = Filter::Done;
        assert_eq!(c.visible_jobs().count(), 0);
    }

    #[test]
    fn new_job_body_matches_backend_defaults() {
        let form = NewJobForm::default();
        let body = form.body("D:\\media\\a.mp4");
        let v = Value::parse(&body).unwrap();
        assert_eq!(v.get("path").and_then(Value::as_str), Some("D:\\media\\a.mp4"));
        assert_eq!(v.get("language").and_then(Value::as_str), Some("auto"));
        assert_eq!(v.get("asr_engine").and_then(Value::as_str), Some("qwen3"));
        assert_eq!(v.get("auto_save").and_then(Value::as_bool), Some(true));
        assert_eq!(v.get("save_kind").and_then(Value::as_str), Some("bilingual"));
        assert_eq!(v.get("save_fmt").and_then(Value::as_str), Some("ass"));
    }

    #[test]
    fn create_is_serialized_until_batch_finishes() {
        let mut c = Center::new();
        assert!(c.begin_create_batch().is_none(), "空批次不能启动");
        c.form.paths = vec!["a".into(), "b".into()];
        let batch = c.begin_create_batch().unwrap();
        assert_eq!(batch.len(), 2);
        assert!(c.creating);
        assert!(c.begin_create_batch().is_none(), "批次进行中不能重复提交");
    }

    #[test]
    fn stale_refresh_generation_cannot_replace_latest_snapshot() {
        let mut c = Center::new();
        c.refresh_generation = 1;
        c.refresh_in_flight = Some(1);
        c.loading = true;
        let stale = RefreshResult {
            generation: 1,
            result: Ok((vec![JobSummary { id: "stale".into(), ..Default::default() }], StatusInfo::default())),
        };
        // 模拟用户强制刷新产生第二代；旧响应晚到。
        c.refresh_generation = 2;
        c.refresh_in_flight = Some(2);
        assert!(!c.accept_refresh_for_test(stale));
        assert!(c.jobs.is_empty());
        assert_eq!(c.refresh_in_flight, Some(2));
        let latest = RefreshResult {
            generation: 2,
            result: Ok((vec![JobSummary { id: "latest".into(), ..Default::default() }], StatusInfo::default())),
        };
        assert!(c.accept_refresh_for_test(latest));
        assert_eq!(c.jobs[0].id, "latest");
        assert!(!c.loading);
    }
}
