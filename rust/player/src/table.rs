//! 字幕表：把工作台任务的字幕段拉下来，在原生界面里校对。
//!
//! 这是「替换网页工作台」的核心那一块。数据流：
//!
//! ```text
//! GET  /api/jobs/{id}            → 全部字幕段（原文 + 译文）
//! POST /api/jobs/{id}/segments   ← 校对后的整表（防抖落盘，800ms）
//! ```
//!
//! 网页版的编辑只活在 JS 内存里，跟着翻译/导出请求捎带出去，刷新即失。
//! 原生界面得真存，所以加了写回接口——两条守卫在后端（执行中拒绝、
//! 句数对不上拒绝），这里只负责别把用户的改动搞丢。
//!
//! 时间轴可以动，但只有两种动法：
//! - `nudge`：整句平移，保时长（「这句早了 0.1 秒」）；
//! - `drag_edge`：只拉一头，改时长（「开头晚了」/「结尾被切了」）。
//!
//! 两者都要维持 `rows` 按 `start` 升序——`row_at` 的二分定位靠它。

use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::find::{self, FindState, Query};
use crate::http::{self, Endpoint};
use crate::json::Value;

/// 请求超时：整表可能上千行（几十 KB），比轮询的 5 秒宽一点
const TIMEOUT: Duration = Duration::from_secs(10);

/// 一句最短能缩到多长（秒）。拖到头也留这么一点：`start >= end` 会让
/// ASS/SRT 导出出空行，`row_covering` 也就永远命中不了。
const MIN_DUR: f64 = 0.05;

/// 后台保存结果。`revision` 对应发出请求时的编辑版本；响应回来时若又有
/// 新编辑，只结束“正在保存”状态，不能清掉新改动的 dirty 标记。
pub struct SaveResult {
    pub revision: u64,
    pub result: Result<(), String>,
}

/// 后台刷新结果；任务详情在 UI 线程合并，避免覆盖正在编辑的行。
pub struct RefreshResult {
    pub result: Result<Value, String>,
}

/// 首次/切换任务时的整表加载结果。
pub struct LoadResult {
    pub job_id: String,
    pub generation: u64,
    pub result: Result<SegTable, String>,
}

/// 后台请求在 UI 线程合并后产生的提示。
pub enum TableEvent {
    /// 自动保存失败；`notify` 只在这是该错误第一次出现时为真。
    SaveFailed { message: String, notify: bool },
}

struct SaveRequest {
    endpoint: Endpoint,
    job_id: String,
    body: String,
    revision: u64,
    tx: mpsc::Sender<SaveResult>,
}

struct RefreshRequest {
    endpoint: Endpoint,
    job_id: String,
    tx: mpsc::Sender<RefreshResult>,
}

/// 后台请求状态集中放置；测试构造表时用 `Default` 就能得到独立通道。
pub(crate) struct TableIo {
    /// 每次实际编辑或开始保存都会递增，用于丢弃保存前发出的旧刷新快照。
    edit_revision: u64,
    save_revision: Option<u64>,
    save_rx: mpsc::Receiver<SaveResult>,
    save_tx: mpsc::Sender<SaveResult>,
    refresh_in_flight: bool,
    /// 发出刷新时的编辑版本；响应回来时版本不同说明它可能是保存前的旧快照。
    refresh_revision: Option<u64>,
    refresh_rx: mpsc::Receiver<RefreshResult>,
    refresh_tx: mpsc::Sender<RefreshResult>,
}

impl Default for TableIo {
    fn default() -> Self {
        let (save_tx, save_rx) = mpsc::channel();
        let (refresh_tx, refresh_rx) = mpsc::channel();
        Self {
            edit_revision: 0,
            save_revision: None,
            save_rx,
            save_tx,
            refresh_in_flight: false,
            refresh_revision: None,
            refresh_rx,
            refresh_tx,
        }
    }
}

/// 能存到视频同目录的格式：`(给后端的值, 界面上的字)`。
///
/// 值必须和 `app/subtitles.py` 的 `FORMAT_META` 键一致——那边是唯一真源，
/// 这里只是下拉框要显示的东西。写错后端会 422，播放器界面上直接弹错。
pub const SAVE_FMTS: &[(&str, &str)] = &[
    ("ass", "ASS"),
    ("srt", "SRT"),
    ("vtt", "VTT"),
    ("ttml", "TTML"),
    ("json", "JSON"),
    ("md", "Markdown"),
];

/// 存盘内容：`(给后端的值, 界面上的字)`
pub const SAVE_KINDS: &[(&str, &str)] = &[
    ("bilingual", "双语"),
    ("target", "译文"),
    ("source", "原文"),
];

/// 默认存盘格式（老版本一直存 ASS，保持这个默认）
pub const SAVE_FMT_DEFAULT: &str = "ass";
/// 默认内容（双语）
pub const SAVE_KIND_DEFAULT: &str = "bilingual";

/// 值是不是支持的格式
pub fn valid_fmt(fmt: &str) -> bool {
    SAVE_FMTS.iter().any(|(v, _)| *v == fmt)
}

/// 值是不是支持的内容类型
pub fn valid_kind(kind: &str) -> bool {
    SAVE_KINDS.iter().any(|(v, _)| *v == kind)
}

/// 认不出的格式回落到默认（读偏好文件时用：文件是用户手改得动的，
/// 里面写了 `save_fmt=docx` 也不该让界面崩）
pub fn norm_fmt(fmt: &str) -> String {
    if valid_fmt(fmt) {
        fmt.to_string()
    } else {
        SAVE_FMT_DEFAULT.to_string()
    }
}

/// 认不出的内容类型回落到默认
pub fn norm_kind(kind: &str) -> String {
    if valid_kind(kind) {
        kind.to_string()
    } else {
        SAVE_KIND_DEFAULT.to_string()
    }
}

/// 格式在界面上显示成什么（下拉框的选中文字、按钮提示）
pub fn fmt_label(fmt: &str) -> &str {
    SAVE_FMTS
        .iter()
        .find(|(v, _)| *v == fmt)
        .map(|(_, l)| *l)
        .unwrap_or(fmt)
}

/// 内容类型在界面上显示成什么
pub fn kind_label(kind: &str) -> &str {
    SAVE_KINDS
        .iter()
        .find(|(v, _)| *v == kind)
        .map(|(_, l)| *l)
        .unwrap_or(kind)
}

/// 时间轴上的哪一头（拖拽把手用）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// 起点：改「这句从哪儿开始」
    Start,
    /// 终点：改「这句到哪儿结束」
    End,
}

/// 一行字幕
#[derive(Debug, Clone, PartialEq)]
pub struct SegRow {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub translation: String,
}

/// 字幕表的可编辑状态
pub struct SegTable {
    pub job_id: String,
    pub rows: Vec<SegRow>,
    /// 载入时的句数：落盘时带给后端做「没被别人改过」的校验
    pub total: usize,
    /// 任务状态（running/transcribed/…）：执行中不许编辑
    pub status: String,
    /// 整体字幕偏移。`rows` 里保存的是 ASR 原始时间，显示、高亮和跳句
    /// 使用的是 `原始时间 + sub_offset` 后的媒体时间轴。
    pub sub_offset: f64,
    /// 有改动还没落盘
    pub dirty: bool,
    /// 最后一次编辑的时刻（防抖用）
    pub last_edit: Option<Instant>,
    /// 正在落盘
    pub saving: bool,
    /// 上次落盘成功的时刻
    pub saved_at: Option<Instant>,
    /// 落盘失败的原因（显示在表头上，成功后清掉）
    pub error: Option<String>,
    /// 播放跟着滚动到当前句
    pub follow: bool,
    /// 下一帧滚到这一行（用完清掉）
    pub scroll_to: Option<usize>,
    /// 当前播放到第几行（每帧由 main 算好，绘制时高亮）
    pub current: Option<usize>,
    /// 手动选中的行（点了时间或输入框）：Alt+←/→ 微调的就是它
    pub sel: Option<usize>,
    /// 翻译目标语言
    pub target_lang: String,
    /// 存到视频同目录时用哪种格式（ASS/SRT/VTT/…，见 `SAVE_FMTS`）
    pub save_fmt: String,
    /// 存到视频同目录时写哪一份内容（双语/译文/原文）
    pub save_kind: String,
    /// 查找/替换状态（跟着这张表走，换任务就重置）
    pub find: FindState,
    /// 上一帧有输入焦点的行（「只看匹配」时要把它留下）
    pub focus_row: Option<usize>,
    /// 后台保存/刷新及其编辑版本（同 crate 的测试构造器需要初始化）。
    pub(crate) io: TableIo,
}

/// 只做 HTTP + JSON 解析；由调用方决定同步等待还是放到后台线程。
pub fn load_detail(ep: &Endpoint, job_id: &str) -> Result<SegTable, String> {
    let resp = http::get(
        ep,
        &format!("/api/jobs/{job_id}"),
        None,
        TIMEOUT,
    )?;
    if !resp.is_ok() {
        return Err(http_error(&resp));
    }
    let v = Value::parse(&resp.text()).ok_or_else(|| "任务详情不是合法 JSON".to_string())?;
    let mut t = SegTable {
        job_id: job_id.to_string(),
        rows: Vec::new(),
        total: 0,
        status: String::new(),
        sub_offset: 0.0,
        dirty: false,
        last_edit: None,
        saving: false,
        saved_at: None,
        error: None,
        follow: true,
        scroll_to: None,
        current: None,
        target_lang: "zh".to_string(),
        save_fmt: SAVE_FMT_DEFAULT.to_string(),
        save_kind: SAVE_KIND_DEFAULT.to_string(),
        find: FindState::default(),
        focus_row: None,
        sel: None,
        io: TableIo::default(),
    };
    t.apply(&v);
    Ok(t)
}

impl SegTable {
    /// 用一份任务详情刷新（有编辑或保存在途时只更新安全字段，不重建行）。
    pub fn apply(&mut self, v: &Value) {
        self.status = v
            .get("status")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        self.sub_offset = v
            .get("sub_offset")
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0);
        let segs = v.get("segments").and_then(|x| x.as_array()).unwrap_or(&[]);
        let n = segs.len();
        // 有未保存改动，或保存请求还在途时，绝不能整表重建：
        // 转录新增句子会让 n != total，旧实现在这一支反而把用户输入全冲掉。
        // 等 dirty/saving 都结束后再刷新；若后端 total 已变，保存会被乐观锁拒绝，
        // 用户至少能保留内存里的原文并看到错误，而不是静默丢失。
        if self.dirty || self.saving {
            return;
        }
        self.rows = segs
            .iter()
            .map(|s| SegRow {
                start: s.get("start").and_then(|x| x.as_f64()).unwrap_or(0.0),
                end: s.get("end").and_then(|x| x.as_f64()).unwrap_or(0.0),
                text: s
                    .get("text")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                translation: s
                    .get("translation")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
            })
            .collect();
        self.total = n;
        // 整表换过了：查找结果作废（行号可能整个错位）
        self.find.mark_stale();
    }

    /// 收后台刷新结果。返回失败原因，由调用方决定是否写日志。
    pub fn poll_refresh(&mut self) -> Option<String> {
        let mut failure = None;
        while let Ok(result) = self.io.refresh_rx.try_recv() {
            self.io.refresh_in_flight = false;
            let revision = self.io.refresh_revision.take();
            match result.result {
                // 请求发出后发生过编辑：这份详情可能比刚保存的内容还旧，
                // 即使保存响应已经先到，也绝不能拿它覆盖 rows。
                Ok(v) if revision == Some(self.io.edit_revision) => self.apply(&v),
                Ok(_) => {}
                Err(e) => failure = Some(e),
            }
        }
        failure
    }

    /// 启动一次后台刷新；同一时刻只允许一个请求。
    pub fn request_refresh(&mut self, ep: &Endpoint) {
        if self.io.refresh_in_flight {
            return;
        }
        self.io.refresh_in_flight = true;
        self.io.refresh_revision = Some(self.io.edit_revision);
        let req = RefreshRequest {
            endpoint: ep.clone(),
            job_id: self.job_id.clone(),
            tx: self.io.refresh_tx.clone(),
        };
        std::thread::spawn(move || {
            let result = http::get(
                &req.endpoint,
                &format!("/api/jobs/{}", req.job_id),
                None,
                TIMEOUT,
            )
            .map_err(|e| e)
            .and_then(|resp| {
                if !resp.is_ok() {
                    return Err(http_error(&resp));
                }
                Value::parse(&resp.text())
                    .ok_or_else(|| "任务详情不是合法 JSON".to_string())
            });
            let _ = req.tx.send(RefreshResult { result });
        });
    }

    /// 转录/翻译正在跑的时候不给编辑：后端下一轮检查点会整段覆盖
    pub fn editable(&self) -> bool {
        !matches!(self.status.as_str(), "pending" | "running" | "translating")
    }

    /// 记一笔编辑（改动由 UI 直接写进 rows，这里只管防抖计时）
    fn next_revision(&mut self) -> u64 {
        self.io.edit_revision = self.io.edit_revision.wrapping_add(1);
        self.io.edit_revision
    }

    pub fn note_edit(&mut self) {
        self.dirty = true;
        self.last_edit = Some(Instant::now());
        self.error = None;
        self.next_revision();
        // 文本变了，查找结果得重算（高亮位置、命中计数都靠它）
        self.find.mark_stale();
    }

    /// 重扫查找结果（条件或内容变了才真扫）
    pub fn ensure_find(&mut self) {
        self.find.ensure(&self.rows);
    }

    /// 跳上/下一处，返回该滚到哪一行
    pub fn find_step(&mut self, delta: i32) -> Option<usize> {
        self.ensure_find();
        self.find.step(delta)
    }

    /// 替换当前这一处，返回替换了几处（0 或 1）
    pub fn replace_current(&mut self) -> usize {
        if !self.editable() {
            return 0;
        }
        self.ensure_find();
        let Some(hit) = self.find.current().copied() else {
            return 0;
        };
        let rep = self.find.replace.clone();
        let ok = find::replace_at(&mut self.rows, &hit, &rep);
        if ok {
            self.note_edit();
            // 替换后同一位置可能还有匹配（把 A 换成含 A 的词）：重扫一次，
            // 让光标停在原处附近，而不是跳回第一处
            self.ensure_find();
            1
        } else {
            0
        }
    }

    /// 全部替换，返回替换了几处
    pub fn replace_all(&mut self) -> usize {
        if !self.editable() {
            return 0;
        }
        let q = Query {
            text: &self.find.query,
            scope: self.find.scope,
            case_sensitive: self.find.case_sensitive,
        };
        if q.text.is_empty() {
            return 0;
        }
        let rep = self.find.replace.clone();
        let n = find::replace_all(&mut self.rows, &q, &rep);
        if n > 0 {
            self.note_edit();
            self.find.idx = 0;
            self.ensure_find();
        }
        n
    }

    /// 该落盘了吗（停手 800ms 之后）
    pub fn due_save(&self) -> bool {
        if !self.dirty || self.saving || !self.editable() {
            return false;
        }
        self.last_edit
            .map(|t| t.elapsed() >= Duration::from_millis(800))
            .unwrap_or(false)
    }

    /// 启动一次后台整表保存。同一时刻只允许一个请求；返回是否真的发出。
    pub fn request_save(&mut self, ep: &Endpoint) -> bool {
        if self.saving || !self.editable() {
            return false;
        }
        self.saving = true;
        let revision = self.next_revision();
        self.io.save_revision = Some(revision);
        let req = SaveRequest {
            endpoint: ep.clone(),
            job_id: self.job_id.clone(),
            body: self.body_json().to_json(),
            revision,
            tx: self.io.save_tx.clone(),
        };
        std::thread::spawn(move || {
            let result = http::post_json(
                &req.endpoint,
                &format!("/api/jobs/{}/segments", req.job_id),
                &req.body,
                TIMEOUT,
            )
            .map(|resp| {
                if resp.is_ok() {
                    Ok(())
                } else {
                    Err(http_error(&resp))
                }
            })
            .and_then(|r| r);
            let _ = req.tx.send(SaveResult {
                revision: req.revision,
                result,
            });
        });
        true
    }

    /// 收取后台保存结果。UI 线程每帧调用，不等待网络。
    pub fn poll_saves(&mut self) -> Vec<TableEvent> {
        let mut events = Vec::new();
        while let Ok(result) = self.io.save_rx.try_recv() {
            if self.io.save_revision != Some(result.revision) {
                continue;
            }
            self.saving = false;
            self.io.save_revision = None;
            let stale = result.revision != self.io.edit_revision;
            match result.result {
                Ok(()) => {
                    self.saved_at = Some(Instant::now());
                    if stale {
                        // 请求发出后用户又改了内容：新版本仍然 dirty，
                        // 由防抖逻辑紧接着再保存一次。
                        self.dirty = true;
                    } else {
                        self.dirty = false;
                        self.last_edit = None;
                        self.error = None;
                    }
                }
                Err(msg) => {
                    self.dirty = true;
                    let notify = self.error.is_none();
                    self.error = Some(msg.clone());
                    // 失败后不要每帧重试；从现在起再走一次防抖。
                    self.last_edit = Some(Instant::now());
                    events.push(TableEvent::SaveFailed { message: msg, notify });
                }
            }
        }
        events
    }

    /// 退出/切换任务前等待正在进行的保存。只在明确需要确保落盘时调用。
    /// 返回 Err 时调用方应取消切换，避免把可能还没存上的旧表直接丢掉。
    pub fn wait_for_save(&mut self) -> Result<(), String> {
        if !self.saving {
            return Ok(());
        }
        match self.io.save_rx.recv_timeout(TIMEOUT) {
            Ok(result) => {
                self.saving = false;
                self.io.save_revision = None;
                let stale = result.revision != self.io.edit_revision;
                match result.result {
                    Ok(()) if !stale => {
                        self.dirty = false;
                        self.last_edit = None;
                        self.error = None;
                        self.saved_at = Some(Instant::now());
                        Ok(())
                    }
                    // 响应之后又有新编辑：旧版本确实存上了，但新版本仍待保存。
                    Ok(()) => {
                        self.dirty = true;
                        Ok(())
                    }
                    Err(e) => {
                        self.dirty = true;
                        self.error = Some(e.clone());
                        self.last_edit = Some(Instant::now());
                        Err(e)
                    }
                }
            }
            Err(_) => {
                // 超时或后台线程丢失：保留 dirty，界面/日志仍能提示未保存。
                self.saving = false;
                self.io.save_revision = None;
                self.dirty = true;
                Err("等待字幕保存超时，请确认工作台后端仍在运行".to_string())
            }
        }
    }

    /// 同步保存：仅用于用户明确点击“提交/导出”和测试；自动保存走后台。
    pub fn save(&mut self, ep: &Endpoint) -> Result<(), String> {
        if self.saving {
            return Err("上一次保存还没完成，请稍候".to_string());
        }
        if !self.editable() {
            return Err("任务正在执行，暂时不能保存".to_string());
        }
        self.saving = true;
        let revision = self.next_revision();
        let body = self.body_json().to_json();
        let r = http::post_json(
            ep,
            &format!("/api/jobs/{}/segments", self.job_id),
            &body,
            TIMEOUT,
        );
        self.saving = false;
        match r {
            Ok(resp) if resp.is_ok() => {
                self.saved_at = Some(Instant::now());
                self.error = None;
                if revision == self.io.edit_revision {
                    self.dirty = false;
                    self.last_edit = None;
                }
                Ok(())
            }
            Ok(resp) => {
                // 后端拒绝（409：执行中/句数变了）：改动还在内存里，报给用户
                self.dirty = true;
                let msg = http_error(&resp);
                self.error = Some(msg.clone());
                Err(msg)
            }
            Err(e) => {
                self.dirty = true;
                self.error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// 写回用的请求体
    fn body_json(&self) -> Value {
        let mut arr = Vec::with_capacity(self.rows.len());
        for r in &self.rows {
            let mut o = Value::object();
            o.set("start", Value::from(r.start));
            o.set("end", Value::from(r.end));
            o.set("text", Value::from(r.text.as_str()));
            o.set("translation", Value::from(r.translation.as_str()));
            arr.push(o);
        }
        let mut body = Value::object();
        body.set("total", Value::from(self.total as i64));
        body.set("segments", Value::Arr(arr));
        body
    }

    /// 原始字幕时间 → 媒体时间。
    pub fn media_time(&self, subtitle_time: f64) -> f64 {
        subtitle_time + self.sub_offset
    }

    /// 媒体播放位置 → 字幕原始时间（二分查找用）。
    pub fn subtitle_time(&self, media_pos: f64) -> f64 {
        media_pos - self.sub_offset
    }

    /// 第几行是某个播放位置（媒体时间轴，二分）
    pub fn row_at(&self, pos: f64) -> Option<usize> {
        let raw = self.subtitle_time(pos);
        let i = self
            .rows
            .partition_point(|r| r.start <= raw)
            .saturating_sub(1);
        self.rows.get(i).map(|_| i)
    }

    /// 这一刻**正在显示**的是哪一行：必须落在 `start..=end` 里。
    ///
    /// 和 `row_at` 的区别是句子之间的空隙：高亮（"播到哪儿了"）算在上一句上，
    /// 显示（"现在该出哪句字幕"）空隙就该空着，否则上一句会一直挂在画面上。
    pub fn row_covering(&self, pos: f64) -> Option<usize> {
        let raw = self.subtitle_time(pos);
        let i = self
            .rows
            .partition_point(|r| r.start <= raw)
            .checked_sub(1)?;
        let r = self.rows.get(i)?;
        (raw <= r.end).then_some(i)
    }

    /// 整句平移 delta 秒（微调用），返回新的起点；动不了就返回 None。
    ///
    /// 三条约束：
    /// - **保持时长**：起点终点一起挪，用户调的是「这句早了/晚了」；
    /// - **保持有序**：起点不能超过下一句的起点（`row_at` 的二分靠它）；
    /// - **不进负数**：0 秒之前没有东西可对。
    pub fn nudge(&mut self, row: usize, delta: f64) -> Option<f64> {
        if !self.editable() {
            return None;
        }
        let r = self.rows.get(row)?;
        let dur = (r.end - r.start).max(0.01);
        let lo = if row > 0 { self.rows[row - 1].start } else { 0.0 };
        let hi = self
            .rows
            .get(row + 1)
            .map(|n| n.start)
            .unwrap_or(f64::MAX);
        let mut start = (r.start + delta).max(lo).max(0.0).min(hi);
        // 撞到边界时至少保证还有一点时长，别把 end 压到 start 之前
        if start < 0.0 {
            start = 0.0;
        }
        // 已经被夹到原地（或反向）就当作动不了，别让界面看起来「按了没反应」
        if (delta > 0.0 && start <= r.start + 1e-9) || (delta < 0.0 && start >= r.start - 1e-9) {
            return None;
        }
        if (start - r.start).abs() < 1e-9 {
            return None;
        }
        let r = &mut self.rows[row];
        r.start = start;
        r.end = start + dur;
        self.note_edit();
        Some(start)
    }

    /// 记一笔「只动了时间」的编辑。
    ///
    /// 和 `note_edit` 的区别是**不重扫查找**：拖时间不改文本，命中位置不会变，
    /// 而拖动过程中每帧都会调这个，全表重扫就白烧了。松手后仍然是同一套
    /// 800ms 防抖落盘。
    pub fn note_time_edit(&mut self) {
        self.dirty = true;
        self.last_edit = Some(Instant::now());
        self.error = None;
        self.next_revision();
    }

    /// 拖某一端 delta 秒，返回新值；夹在原地（没动）返回 None。
    ///
    /// 约束比 `nudge` 松一档：拖拽是「我要这句从 3.2 秒开始」这种精确意图，
    /// 允许句子之间重叠（双语字幕本来就常叠），只守三条底线：
    /// - 起点不越过上一句的起点，保住 `start` 升序（二分定位靠它）；
    /// - 起点不越过自己的终点，留 `MIN_DUR`；
    /// - 终点可以盖住下一句的开头，但不越过下一句的终点。
    ///
    /// 这里只改值，不置 dirty——调用方（拖动中每帧）用 `note_time_edit`。
    pub fn drag_edge(&mut self, row: usize, edge: Edge, delta: f64) -> Option<f64> {
        if !self.editable() {
            return None;
        }
        let prev_start = row
            .checked_sub(1)
            .and_then(|i| self.rows.get(i))
            .map(|r| r.start);
        let next = self.rows.get(row + 1).map(|r| (r.start, r.end));
        let r = self.rows.get(row)?;
        let (old, lo, hi) = match edge {
            Edge::Start => {
                let lo = prev_start.unwrap_or(0.0).max(0.0);
                // 上限同时受「自己还有一点时长」和「不越过下一句」约束
                let hi = (r.end - MIN_DUR).min(next.map(|n| n.0).unwrap_or(f64::MAX));
                (r.start, lo, hi)
            }
            Edge::End => {
                let lo = r.start + MIN_DUR;
                let hi = next.map(|n| n.1).unwrap_or(f64::MAX);
                (r.end, lo, hi)
            }
        };
        if hi < lo {
            return None;
        }
        let v = (old + delta).clamp(lo, hi);
        if (v - old).abs() < 1e-9 {
            return None;
        }
        let r = &mut self.rows[row];
        match edge {
            Edge::Start => r.start = v,
            Edge::End => r.end = v,
        }
        Some(v)
    }

    /// 播放位置变了：更新高亮行，跟着滚过去（返回要不要滚）
    pub fn set_position(&mut self, pos: f64) {
        let idx = self.row_at(pos);
        if idx != self.current {
            self.current = idx;
            if self.follow {
                self.scroll_to = idx;
            }
        }
    }
}

/// 把后端的错误响应变成一句人话。
///
/// FastAPI 的报错体是 `{"detail":"..."}`，直接用原文比 "HTTP 409" 有用得多。
fn http_error(resp: &http::Response) -> String {
    let text = resp.text();
    if let Some(v) = Value::parse(&text) {
        if let Some(d) = v.get("detail").and_then(|x| x.as_str()) {
            return d.to_string();
        }
    }
    let t = text.trim();
    if t.is_empty() {
        format!("HTTP {}", resp.status)
    } else {
        let brief: String = t.chars().take(120).collect();
        format!("HTTP {}：{brief}", resp.status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: Vec<SegRow>) -> SegTable {
        SegTable {
            job_id: "j".into(),
            total: rows.len(),
            rows,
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
            target_lang: "zh".into(),
            save_fmt: SAVE_FMT_DEFAULT.into(),
            save_kind: SAVE_KIND_DEFAULT.into(),
            find: FindState::default(),
            focus_row: None,
            sel: None,
            io: TableIo::default(),
        }
    }

    fn row(start: f64, end: f64, text: &str) -> SegRow {
        SegRow {
            start,
            end,
            text: text.into(),
            translation: String::new(),
        }
    }

    #[test]
    fn parses_job_detail() {
        let json = r#"{"id":"abc","status":"transcribed","sub_offset":0.2,
            "segments":[{"start":0.0,"end":1.5,"text":"こんにちは","translation":"你好"},
                        {"start":1.5,"end":3.0,"text":"さようなら"}]}"#;
        let mut t = table(vec![]);
        t.apply(&Value::parse(json).unwrap());
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[0].text, "こんにちは");
        assert_eq!(t.rows[0].translation, "你好");
        // 缺 translation 字段不能当解析失败
        assert_eq!(t.rows[1].translation, "");
        assert_eq!(t.total, 2);
        assert_eq!(t.status, "transcribed");
    }

    #[test]
    fn editing_or_saving_blocks_table_rebuild() {
        let json = r#"{"status":"running","segments":[{"start":0,"end":1,"text":"a"}]}"#;
        let mut t = table(vec![row(0.0, 1.0, "用户改过")]);
        t.dirty = true;
        t.apply(&Value::parse(json).unwrap());
        assert_eq!(t.rows[0].text, "用户改过");

        // 转录新增句子导致句数变化，也不能趁机整表重建冲掉输入。
        let json2 = r#"{"status":"running","segments":[
            {"start":0,"end":1,"text":"a"},{"start":1,"end":2,"text":"b"}]}"#;
        t.apply(&Value::parse(json2).unwrap());
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.total, 1);

        // 自动保存请求在途时，即使 dirty 已暂时清空也必须保护 rows。
        t.dirty = false;
        t.saving = true;
        t.apply(&Value::parse(json2).unwrap());
        assert_eq!(t.rows.len(), 1);

        // 保存完成且没有新编辑后，下一次刷新才能安全追上新增句子。
        t.saving = false;
        t.apply(&Value::parse(json2).unwrap());
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.total, 2);
    }

    #[test]
    fn nudge_shifts_whole_cue() {
        let mut t = table(vec![row(1.0, 2.0, "a"), row(2.0, 3.0, "b")]);
        // 连着的一句话往后挪 0.1：起点顶到下一句的起点为止（允许短时重叠，
        // 真实字幕本来就常有交叠；但起点顺序不能乱，二分定位靠它）
        assert_eq!(t.nudge(0, 0.1), Some(1.1));
        assert_eq!(t.rows[0].start, 1.1);
        assert_eq!(t.rows[0].end, 2.1);
        assert_eq!(t.nudge(0, -0.1), Some(1.0));
        // 最后一句可以自由往后，时长保持不变
        assert_eq!(t.nudge(1, 0.1), Some(2.1));
        assert_eq!(t.rows[1].start, 2.1);
        assert_eq!(t.rows[1].end, 3.1);
        assert!(t.dirty, "微调也是改动，得走防抖落盘");
        // 落盘请求体里必须已经是新时间，别只改内存
        assert!(t.body_json().to_json().contains("\"start\":2.1"));
    }

    #[test]
    fn nudge_keeps_order_and_non_negative() {
        let mut t = table(vec![row(0.0, 1.0, "a"), row(1.0, 2.0, "b")]);
        // 第一句已经贴 0 秒：再往前挪不动
        assert_eq!(t.nudge(0, -0.1), None);
        assert_eq!(t.rows[0].start, 0.0);
        // 第二句往前挪 0.5：被第一句的起点挡住，停在 0.5 而不是穿过去
        assert_eq!(t.nudge(1, -0.5), Some(0.5));
        assert_eq!(t.rows[1].start, 0.5);
        assert_eq!(t.rows[1].end, 1.5);
    }

    /// 显示用的定位要求「落在 start..=end 之内」：句子之间的空隙不能
    /// 继续挂着上一句（音频没画面的时候，那就是屏幕上唯一的字）。
    #[test]
    fn row_covering_skips_the_gaps() {
        let t = table(vec![row(1.0, 2.0, "a"), row(3.0, 4.0, "b")]);
        assert_eq!(t.row_covering(0.5), None, "第一句之前不该有字幕");
        assert_eq!(t.row_covering(1.0), Some(0));
        assert_eq!(t.row_covering(1.99), Some(0));
        assert_eq!(t.row_covering(2.0), Some(0), "端点算在句内");
        assert_eq!(t.row_covering(2.5), None, "两句之间的空隙要空着");
        assert_eq!(t.row_covering(3.5), Some(1));
        assert_eq!(t.row_covering(9.0), None, "最后一句之后不该有字幕");
        // 和高亮用的 row_at 是两件事：空隙里 row_at 仍然指向上一条
        assert_eq!(t.row_at(2.5), Some(0));
        assert_eq!(t.row_covering(2.5), None);
    }

    /// 拖起点：只动 start，且不许越到上一句之前、不许越过自己的终点。
    #[test]
    fn drag_start_keeps_order_and_min_duration() {
        let mut t = table(vec![row(1.0, 2.0, "a"), row(2.0, 3.0, "b")]);
        assert_eq!(t.drag_edge(1, Edge::Start, -0.5), Some(1.5));
        assert_eq!(t.rows[1].start, 1.5);
        assert_eq!(t.rows[1].end, 3.0, "拉起点不能顺带改终点");
        // 一直往左拖：停在上一句的起点，再拖就没反应了
        assert_eq!(t.drag_edge(1, Edge::Start, -9.0), Some(1.0));
        assert_eq!(t.drag_edge(1, Edge::Start, -1.0), None);
        // 往右拖：留 0.05 秒，别把句子拉成零长
        assert_eq!(t.drag_edge(1, Edge::Start, 9.0), Some(3.0 - MIN_DUR));
        assert!((t.rows[1].end - t.rows[1].start - MIN_DUR).abs() < 1e-9);
    }

    /// 拖终点：可以盖住下一句开头（双语字幕常叠），但不越过下一句的结尾。
    #[test]
    fn drag_end_stops_at_next_end() {
        let mut t = table(vec![row(0.0, 1.0, "a"), row(2.0, 3.0, "b")]);
        assert_eq!(t.drag_edge(0, Edge::End, 5.0), Some(3.0));
        assert_eq!(t.rows[0].start, 0.0, "拉终点不能顺带改起点");
        // 最后一句没有下一句可挡
        assert_eq!(t.drag_edge(1, Edge::End, 5.0), Some(8.0));
        // 往里收：不能收到起点之前
        assert_eq!(t.drag_edge(0, Edge::End, -99.0), Some(MIN_DUR));
    }

    #[test]
    fn drag_is_blocked_while_transcribing() {
        let mut t = table(vec![row(1.0, 2.0, "a")]);
        t.status = "running".into();
        assert_eq!(t.drag_edge(0, Edge::Start, 0.5), None);
        assert_eq!(t.drag_edge(0, Edge::End, 0.5), None);
        assert_eq!((t.rows[0].start, t.rows[0].end), (1.0, 2.0));
    }

    #[test]
    fn save_choices_cover_every_backend_format() {
        // 值写错了后端会 422：这里把它们钉住，改格式表时先来这里看
        for f in ["ass", "srt", "vtt", "ttml", "json", "md"] {
            assert!(valid_fmt(f), "{f} 该被认成合法格式");
        }
        for k in ["bilingual", "target", "source"] {
            assert!(valid_kind(k), "{k} 该被认成合法内容");
        }
        assert!(!valid_fmt("docx"), "没这个格式");
        assert!(!valid_kind("both"), "别把双语写成 both");
    }

    #[test]
    fn unknown_values_fall_back_to_default() {
        // 偏好文件是用户手改得动的：写了个不存在的格式也不能让界面崩
        assert_eq!(norm_fmt("docx"), SAVE_FMT_DEFAULT);
        assert_eq!(norm_kind("both"), SAVE_KIND_DEFAULT);
        assert_eq!(norm_fmt("ttml"), "ttml", "认识的就不该被改掉");
        assert_eq!(norm_kind("target"), "target");
    }

    #[test]
    fn labels_show_the_ui_text() {
        assert_eq!(fmt_label("ass"), "ASS");
        assert_eq!(fmt_label("md"), "Markdown", "md 的界面文字是 Markdown");
        assert_eq!(kind_label("bilingual"), "双语");
        // 认不出的就把原值吐回去，至少还能看出是什么
        assert_eq!(fmt_label("weird"), "weird");
    }

    #[test]
    fn new_table_starts_with_ass_bilingual() {
        let t = table(vec![]);
        assert_eq!(t.save_fmt, "ass");
        assert_eq!(t.save_kind, "bilingual");
    }

    #[test]
    fn nudge_is_blocked_while_transcribing() {

        let mut t = table(vec![row(1.0, 2.0, "a")]);
        t.status = "running".into();
        assert_eq!(t.nudge(0, 0.1), None);
        assert!(!t.dirty);
    }

    #[test]
    fn save_is_blocked_while_running() {
        let mut t = table(vec![row(0.0, 1.0, "a")]);
        t.status = "running".into();
        assert!(!t.editable());
        t.note_edit();
        // 执行中即使有改动也不该自动落盘：后端下一轮会把整段覆盖掉
        assert!(!t.editable());
        assert!(t.save(&Endpoint::default()).is_err());
    }

    #[test]
    fn debounce_waits_for_typing_to_stop() {
        let mut t = table(vec![row(0.0, 1.0, "a")]);
        assert!(!t.due_save());
        t.note_edit();
        assert!(t.dirty);
        assert!(!t.due_save(), "刚敲完不该马上发请求");
    }

    #[test]
    fn stale_save_response_does_not_clear_newer_edits() {
        let mut t = table(vec![row(0.0, 1.0, "a")]);
        t.note_edit();
        let first_rev = t.io.edit_revision;
        let tx = t.io.save_tx.clone();
        t.saving = true;
        t.io.save_revision = Some(first_rev);

        // 第一个请求发出后，用户又输入了新内容。
        t.note_edit();
        let second_rev = t.io.edit_revision;
        tx.send(SaveResult {
            revision: first_rev,
            result: Ok(()),
        })
        .unwrap();
        let events = t.poll_saves();
        assert!(events.is_empty());
        assert!(!t.saving, "旧请求结束后应允许保存新版本");
        assert!(t.dirty, "旧响应不能把随后输入的新改动标记为已保存");

        t.saving = true;
        t.io.save_revision = Some(second_rev);
        tx.send(SaveResult {
            revision: second_rev,
            result: Ok(()),
        })
        .unwrap();
        t.poll_saves();
        assert!(!t.dirty);
        assert_eq!(t.io.save_revision, None);
    }

    #[test]
    fn stale_refresh_snapshot_cannot_overwrite_newer_edit() {
        let mut t = table(vec![row(0.0, 1.0, "新输入")]);
        let rev = t.io.edit_revision;
        t.io.refresh_in_flight = true;
        t.io.refresh_revision = Some(rev);
        // 开始保存也会推进版本：保存前发出的刷新响应可能是旧后端快照。
        t.next_revision();
        let json = r#"{"status":"done","segments":[{"start":0,"end":1,"text":"旧快照"}]}"#;
        t.io
            .refresh_tx
            .send(RefreshResult {
                result: Ok(Value::parse(json).unwrap()),
            })
            .unwrap();
        assert!(t.poll_refresh().is_none());
        assert_eq!(t.rows[0].text, "新输入");
    }

    #[test]
    fn save_failure_notifies_once_and_keeps_dirty() {
        let mut t = table(vec![row(0.0, 1.0, "a")]);
        t.note_edit();
        let rev = t.io.edit_revision;
        let tx = t.io.save_tx.clone();
        t.saving = true;
        t.io.save_revision = Some(rev);
        tx.send(SaveResult {
            revision: rev,
            result: Err("后端忙".into()),
        })
        .unwrap();

        let events = t.poll_saves();
        assert_eq!(events.len(), 1);
        match &events[0] {
            TableEvent::SaveFailed { message, notify } => {
                assert_eq!(message, "后端忙");
                assert!(*notify);
            }
        }
        assert!(t.dirty);
        assert_eq!(t.error.as_deref(), Some("后端忙"));
    }

    #[test]
    fn body_carries_total_and_all_rows() {
        let t = table(vec![row(0.0, 1.5, "a"), row(1.5, 2.0, "b")]);
        let body = t.body_json();
        assert_eq!(body.get("total").and_then(|v| v.as_f64()), Some(2.0));
        let segs = body.get("segments").and_then(|v| v.as_array()).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1].get("text").and_then(|v| v.as_str()), Some("b"));
        // 中文不能被转义成 \uXXXX：后端是按 UTF-8 读的，写原文更省体积
        let mut t2 = table(vec![row(0.0, 1.0, "你好")]);
        t2.note_edit();
        assert!(t2.body_json().to_json().contains("你好"));
    }

    #[test]
    fn offset_converts_between_subtitle_and_media_timelines() {
        let mut t = table(vec![row(1.0, 2.0, "a"), row(3.0, 4.0, "b")]);
        t.sub_offset = 1.5;

        // 界面显示/点击的是媒体时间，但 rows 和保存请求仍是原始时间。
        assert_eq!(t.media_time(1.0), 2.5);
        assert_eq!(t.subtitle_time(2.5), 1.0);
        assert_eq!(t.row_at(2.6), Some(0));
        assert_eq!(t.row_at(4.6), Some(1));
        assert_eq!(t.row_covering(3.75), None, "媒体时间 3.75 落在两句之间");
        assert_eq!(t.row_covering(4.5), Some(1));
        assert_eq!(t.body_json().to_json().contains("\"start\":1"), true);
    }

    #[test]
    fn row_lookup_is_by_start_time() {
        let t = table(vec![
            row(0.0, 2.0, "a"),
            row(2.0, 4.0, "b"),
            row(4.0, 6.0, "c"),
        ]);
        assert_eq!(t.row_at(0.5), Some(0));
        assert_eq!(t.row_at(2.0), Some(1));
        assert_eq!(t.row_at(3.9), Some(1));
        assert_eq!(t.row_at(5.0), Some(2));
        // 超过最后一句仍然停在最后一行（片尾空白期别把高亮清掉）
        assert_eq!(t.row_at(99.0), Some(2));
        assert_eq!(table(vec![]).row_at(1.0), None);
    }

    #[test]
    fn follow_only_scrolls_when_row_changes() {
        let mut t = table(vec![row(0.0, 2.0, "a"), row(2.0, 4.0, "b")]);
        t.set_position(0.5);
        assert_eq!(t.current, Some(0));
        assert_eq!(t.scroll_to, Some(0));
        // 同一句里继续播：不该反复触发滚动（否则手动滚动会被拽回去）
        t.scroll_to = None;
        t.set_position(1.2);
        assert_eq!(t.scroll_to, None);
        // 换句才滚
        t.set_position(2.5);
        assert_eq!(t.scroll_to, Some(1));
        // 关掉跟随后只改高亮、不滚
        t.follow = false;
        t.scroll_to = None;
        t.set_position(0.1);
        assert_eq!(t.current, Some(0));
        assert_eq!(t.scroll_to, None);
    }

    #[test]
    fn replace_all_marks_dirty_and_rescans() {
        let mut t = table(vec![row(0.0, 1.0, "嗯，你好"), row(1.0, 2.0, "嗯，再见")]);
        t.find.query = "嗯，".into();
        t.find.scope = crate::find::Scope::Source;
        t.ensure_find();
        assert_eq!(t.find.hits.len(), 2);
        assert_eq!(t.replace_all(), 2);
        assert!(t.dirty, "替换必须触发落盘");
        assert_eq!(t.rows[0].text, "你好");
        // 替换完结果要立刻归零，不能还指着已经不存在的命中
        assert!(t.find.hits.is_empty());
    }

    #[test]
    fn replace_is_refused_while_running() {
        let mut t = table(vec![row(0.0, 1.0, "a")]);
        t.status = "running".into();
        t.find.query = "a".into();
        assert_eq!(t.replace_all(), 0);
        assert_eq!(t.replace_current(), 0);
        // 一个字都不能动：转录完后端会用检查点覆盖，但界面不该假装改成功了
        assert_eq!(t.rows[0].text, "a");
        assert!(!t.dirty);
    }

    #[test]
    fn replacing_one_leaves_other_rows_alone() {
        let mut t = table(vec![row(0.0, 1.0, "a a"), row(1.0, 2.0, "a")]);
        t.find.query = "a".into();
        t.find.replace = "b".into();
        t.find.scope = crate::find::Scope::Source;
        t.ensure_find();
        assert_eq!(t.replace_current(), 1);
        // 只替换当前这一处（第 0 行第一处），后面两处不动
        assert_eq!(t.rows[0].text, "b a");
        assert_eq!(t.rows[1].text, "a");
    }

    /// 真连后端跑一遍「载入 → 落盘 → 再载入」。
    /// 默认不跑（要后端在跑，而且会写真实任务）。手动验证：
    /// ```text
    /// SUBTRANS_TEST_JOB=<job_id> cargo test -- --ignored live_save_roundtrip
    /// ```
    /// 只回写读到的内容，不改文本，可以安全地对正式任务跑。
    #[test]
    #[ignore]
    fn live_save_roundtrip() {
        let Ok(job) = std::env::var("SUBTRANS_TEST_JOB") else {
            eprintln!("没设 SUBTRANS_TEST_JOB，跳过");
            return;
        };
        let ep = Endpoint::default();
        let mut t = load_detail(&ep, &job).expect("载入字幕表");
        assert!(!t.rows.is_empty(), "任务没有字幕，换个有字幕的");
        let before = t.rows.clone();
        t.note_edit();
        t.save(&ep).expect("落盘");
        assert!(t.error.is_none(), "落盘报错：{:?}", t.error);
        let again = load_detail(&ep, &job).expect("再载入");
        assert_eq!(again.rows.len(), before.len(), "句数变了");
        assert_eq!(again.rows[0].text, before[0].text);
        assert_eq!(again.rows[0].start, before[0].start);
        assert_eq!(again.total, before.len());
        eprintln!("回写成功：{} 句", again.rows.len());
    }
}
