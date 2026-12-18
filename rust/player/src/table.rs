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

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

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
    /// 本地文件保存成功后的新快照；任务保存为 None。
    pub saved_local: Option<LocalSaved>,
}

pub struct LocalSaved {
    pub original: String,
    pub modified: Option<SystemTime>,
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
    /// 一次已合并的保存成功；job_id 供宿主继续翻译/导出。
    Saved { job_id: String },
    /// 自动保存失败；`notify` 只在这是该错误第一次出现时为真。
    SaveFailed { job_id: String, message: String, notify: bool },
    /// 本地字幕已写入磁盘，播放器可以热重载。
    SavedLocal { path: PathBuf },
}

struct SaveRequest {
    endpoint: Endpoint,
    job_id: String,
    body: String,
    revision: u64,
    tx: mpsc::Sender<SaveResult>,
}

/// 后台写本地字幕所需的快照；不能把 `SegTable` 整个跨线程移动。
#[derive(Clone)]
pub struct LocalSave {
    pub path: PathBuf,
    pub original: String,
    pub rows: Vec<SegRow>,
    pub source_lines: Vec<Option<usize>>,
    /// 哪几行是表里新插的（要被真的写进 ASS）
    pub new_rows: Vec<bool>,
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

/// 撤销栈上限：一步一份整表副本，20 步够退回一次误操作。
pub const UNDO_LIMIT: usize = 20;
/// 同一动作的合并窗口：拖动时间轴每帧都会记一次编辑，窗口内的算一步。
const UNDO_MERGE: std::time::Duration = std::time::Duration::from_millis(500);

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

/// 导出文件扩展名；未知格式回退 ASS。
pub fn fmt_ext(fmt: &str) -> &'static str {
    match norm_fmt(fmt).as_str() {
        "srt" => "srt",
        "vtt" => "vtt",
        "ttml" => "ttml",
        "json" => "json",
        "md" => "md",
        _ => "ass",
    }
}

/// 从最终文件名识别导出格式；不认识的扩展名返回 None，
/// 避免把 ASS 内容写成 .srt/.txt 这类名不副实的文件。
pub fn fmt_from_extension(ext: &str) -> Option<&'static str> {
    match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
        "ass" | "ssa" => Some("ass"),
        "srt" => Some("srt"),
        "vtt" => Some("vtt"),
        "ttml" | "xml" => Some("ttml"),
        "json" => Some("json"),
        "md" | "markdown" => Some("md"),
        _ => None,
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

/// 一步撤销 / 基线快照。
///
/// 只存 `rows` 不够：增删一句要连源行映射（`source_lines`）和「这行是表里新插的」
/// （`new_rows`）一起动。撤了 rows 却不撤映射，下一步保存就会按旧行号写错行，
/// 或者把已经删掉的句子又写回文件。
#[derive(Clone, Default)]
pub struct Snap {
    pub rows: Vec<SegRow>,
    pub source_lines: Vec<Option<usize>>,
    pub new_rows: Vec<bool>,
}

/// 字幕行的右键菜单：哪一行、弹在哪儿。
///
/// 状态放在表里而不是 ui 里，因为它要跨帧活着（菜单开着的时候，
/// 表格每一帧都还在重画）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CueMenu {
    pub row: usize,
    /// 屏幕坐标（egui 点），菜单左上角
    pub pos: egui::Pos2,
    /// 刚弹出来的那一帧：打开它的右键本身也算一次点击，
    /// 不跳过就会当场把自己关掉
    pub fresh: bool,
}

/// 字幕表的可编辑状态
pub struct SegTable {
    /// 工作台任务 id；本地字幕使用 `local:<路径>` 仅作标识，不会发给后端。
    pub job_id: String,
    /// true = 独立字幕文件，自动保存/退出保存走本机文件，不走任务 segments API。
    pub local: bool,
    /// 本地字幕路径；工作台表为 None。
    pub local_path: Option<std::path::PathBuf>,
    /// 载入/上次保存时的文件修改时间，用于发现外部程序的并发修改。
    pub local_modified: Option<SystemTime>,
    /// 每行对应的 ASS 源文件行号；SRT/VTT 为 None。
    pub local_source_lines: Vec<Option<usize>>,
    /// 这一行是不是在表里新插的（右键「在这句后面插入」、拆分、时间轴新建块）。
    /// 新插的行没有源行号，保存 ASS 时要在锚点行后面真的写一条 Dialogue：
    /// 而「画面文字」块同样没有源行号，却不该写进对白轨——靠这个区分。
    pub new_rows: Vec<bool>,
    /// 最近一次读取的原文；ASS 保存时保留文件头、样式和未修改文本标签。
    pub local_original: String,
    /// 右侧字幕表宽度（点）。只由用户拖拽改变，窗口缩放时不重算。
    pub width: f32,
    pub rows: Vec<SegRow>,
    /// 载入时的句数：落盘时带给后端做「没被别人改过」的校验
    pub total: usize,
    /// 载入时已翻好的条数。翻译阶段句数和状态都不变，只有它在长——
    /// 不盯它就不会重拉，表里的译文停在开始翻译那一刻
    pub translated: usize,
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
    /// 多选出来的全部行号（已排序去重）；单行选择时也同步成只含这一行。
    /// 右键批量删除、批量重译、批量平移时间都看它。
    pub sel_rows: Vec<usize>,
    /// 翻译目标语言
    pub target_lang: String,
    /// 存到视频同目录时用哪种格式（ASS/SRT/VTT/…，见 `SAVE_FMTS`）
    pub save_fmt: String,
    /// 存到视频同目录时写哪一份内容（双语/译文/原文）
    pub save_kind: String,
    /// 查找/替换状态（跟着这张表走，换任务就重置）
    pub find: FindState,
    /// 术语表：和当前媒体同目录的那个 TSV，界面侧读写（注入在后端）
    pub glossary: crate::glossary::Panel,
    /// 行右键菜单（None = 没开）
    pub cue_menu: Option<CueMenu>,
    /// 正在编辑的行（双击才进来）：None = 全表都是展示态，
    /// 单击只选中，避免手一碰就把字改了
    pub editing_row: Option<usize>,
    /// 上一帧有输入焦点的行（「只看匹配」时要把它留下）
    pub focus_row: Option<usize>,
    /// 撤销栈：每一步存「那次动作之前」的整表快照，最多 `UNDO_LIMIT` 步。
    pub undo: Vec<Snap>,
    /// 上一次动作结束时的表；下一次动作开始时先把它压进撤销栈。
    pub baseline: Snap,
    /// 上一次压栈的时刻：拖动时间轴时每帧都会 note_edit，用时间窗把同一动作合并。
    pub undo_gate: Option<Instant>,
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
        local: false,
        local_path: None,
        local_modified: None,
        local_source_lines: Vec::new(),
        new_rows: Vec::new(),
        local_original: String::new(),
        width: 500.0,
        rows: Vec::new(),
        total: 0,
        translated: 0,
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
        glossary: Default::default(),
        cue_menu: None,
        editing_row: None,
        focus_row: None,
        sel: None,
        sel_rows: Vec::new(),
        io: TableIo::default(),
        undo: Vec::new(),
        baseline: Snap::default(),
        undo_gate: None,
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
        self.translated = self
            .rows
            .iter()
            .filter(|r| !r.translation.trim().is_empty())
            .count();
        // 整表换过了：查找结果作废（行号可能整个错位）
        self.find.mark_stale();
        // 撤销历史跟着这张表走：换表就不能再退回旧内容
        self.reset_undo();
    }

    /// 服务端进度和本地这份表对不对得上（要不要重拉整表）。
    ///
    /// 三个维度缺一不可：转录阶段只有 `segments` 在长；翻译阶段句数和
    /// 状态都不动、只有 `translated` 在涨——只比前两个的话，表里的译文
    /// 会永远停在开始翻译那一刻。
    pub fn differs(&self, segments: usize, status: &str, translated: usize) -> bool {
        self.total != segments || self.status != status || self.translated != translated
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

    /// 把一批译文写进表（本地字幕直接翻译用）。
    ///
    /// 句数必须一一对应，对不上就整批丢弃——错位写进去比不翻更糟。
    /// 有译文时把保存类型提到 bilingual，否则写回去只剩原文，翻译就白做了。
    // 目前只有测试在用（正式路径走 apply_translations_at），先留着不删
    #[allow(dead_code)]
    pub fn apply_translations(&mut self, texts: Vec<String>) -> bool {
        if texts.len() != self.rows.len() {
            return false;
        }
        let mut changed = false;
        for (row, text) in self.rows.iter_mut().zip(texts) {
            let text = text.trim();
            if !text.is_empty() && row.translation != text {
                row.translation = text.to_string();
                changed = true;
            }
        }
        if changed {
            self.translated = self
                .rows
                .iter()
                .filter(|r| !r.translation.trim().is_empty())
                .count();
            if self.save_kind == "source" {
                self.save_kind = "bilingual".to_string();
            }
            self.note_edit();
        }
        changed
    }

    /// 分批写入译文（本地字幕翻译按 8 句一批回来，边翻边能看到）。
    ///
    /// 越界就整批丢弃：错位写进去比不翻更糟。批次之间不覆盖已翻好的行。
    pub fn apply_translations_at(&mut self, start: usize, texts: &[String]) -> bool {
        if start + texts.len() > self.rows.len() {
            return false;
        }
        let mut changed = false;
        for (i, text) in texts.iter().enumerate() {
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let row = &mut self.rows[start + i];
            if row.translation != text {
                row.translation = text.to_string();
                changed = true;
            }
        }
        if changed {
            self.translated = self
                .rows
                .iter()
                .filter(|r| !r.translation.trim().is_empty())
                .count();
            if self.save_kind == "source" {
                self.save_kind = "bilingual".to_string();
            }
            self.note_edit();
        }
        changed
    }

    /// 当前表的可还原快照（内容 + 源行映射 + 哪几行是新插的）
    fn snapshot(&self) -> Snap {
        Snap {
            rows: self.rows.clone(),
            source_lines: self.local_source_lines.clone(),
            new_rows: self.new_rows.clone(),
        }
    }

    pub fn note_edit(&mut self) {
        // 一步撤销 = 一个动作。拖动时间轴时每帧都会调到这里，用 `UNDO_MERGE`
        // 时间窗合并：只在动作的第一下把「动作前的样子」压栈。
        let fresh = self
            .undo_gate
            .map(|t| t.elapsed() >= UNDO_MERGE)
            .unwrap_or(true);
        // baseline 还没建起来（表刚构造、还没走过 apply）时不压，免得拿空表当历史
        let has_baseline = !(self.baseline.rows.is_empty() && !self.rows.is_empty());
        if fresh && has_baseline {
            if self.undo.len() >= UNDO_LIMIT {
                self.undo.remove(0);
            }
            self.undo.push(self.baseline.clone());
        }
        self.undo_gate = Some(Instant::now());
        self.baseline = self.snapshot();
        self.dirty = true;
        self.last_edit = Some(Instant::now());
        self.error = None;
        self.next_revision();
        // 文本变了，查找结果得重算（高亮位置、命中计数都靠它）
        self.find.mark_stale();
    }

    /// 撤销栈里还有几步可退
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// 整表换过（载入 / 后端刷新）：历史作废，基线回到当前内容。
    fn reset_undo(&mut self) {
        self.undo.clear();
        self.baseline = self.snapshot();
        self.undo_gate = None;
    }

    /// 退回上一步；返回是否真的退了。
    ///
    /// 撤销本身也是改动：会标 dirty、走同一套防抖保存，所以撤完照样能落盘。
    /// 这里不能借 `note_edit()`——它会把「撤销前」的表又压回栈里。
    pub fn undo(&mut self) -> bool {
        if !self.editable() {
            return false;
        }
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        self.rows = prev.rows;
        self.local_source_lines = prev.source_lines;
        self.new_rows = prev.new_rows;
        self.baseline = self.snapshot();
        // 撤销之后立刻又编辑，应该算新的一步
        self.undo_gate = Some(Instant::now());
        let n = self.rows.len();
        if self.sel.map(|i| i >= n).unwrap_or(false) {
            self.sel = None;
        }
        if self.focus_row.map(|i| i >= n).unwrap_or(false) {
            self.focus_row = None;
        }
        if self.scroll_to.map(|i| i >= n).unwrap_or(false) {
            self.scroll_to = None;
        }
        self.translated = self
            .rows
            .iter()
            .filter(|r| !r.translation.trim().is_empty())
            .count();
        self.dirty = true;
        self.last_edit = Some(Instant::now());
        self.error = None;
        self.next_revision();
        self.find.mark_stale();
        true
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
        let Some(local) = self.local_save_snapshot() else {
            if self.local {
                self.error = Some("本地字幕路径丢失，无法保存".to_string());
                return false;
            }
            self.request_job_save(ep);
            return true;
        };
        self.saving = true;
        let revision = self.next_revision();
        self.io.save_revision = Some(revision);
        let tx = self.io.save_tx.clone();
        std::thread::spawn(move || {
            let result = write_local_subtitle(&local);
            let saved_local = result.as_ref().ok().map(|(original, modified)| LocalSaved {
                original: original.clone(),
                modified: *modified,
            });
            let _ = tx.send(SaveResult {
                revision,
                result: result.map(|_| ()),
                saved_local,
            });
        });
        true
    }

    fn request_job_save(&mut self, ep: &Endpoint) {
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
                saved_local: None,
            });
        });
    }

    fn local_save_snapshot(&self) -> Option<LocalSave> {
        if !self.local {
            return None;
        }
        // 空的新行只是「插进来了还没写字」的草稿：落盘后解析端会把空字幕当成
        // 无效行丢掉，再回读就没了（表现是「插入的行过一秒自己消失」）。
        // 所以保存时跳过草稿行，让它们只活在内存里，由
        // `reload_local_after_save` 原位放回去。
        let mut rows = Vec::with_capacity(self.rows.len());
        let mut source_lines = Vec::with_capacity(self.rows.len());
        let mut new_rows = Vec::with_capacity(self.rows.len());
        for i in 0..self.rows.len() {
            if self.is_draft(i) {
                continue;
            }
            rows.push(self.rows[i].clone());
            if !self.local_source_lines.is_empty() {
                source_lines.push(self.local_source_lines.get(i).copied().flatten());
            }
            if !self.new_rows.is_empty() {
                new_rows.push(self.new_rows.get(i).copied().unwrap_or(false));
            }
        }
        Some(LocalSave {
            path: self.local_path.clone()?,
            original: self.local_original.clone(),
            rows,
            source_lines,
            new_rows,
        })
    }

    /// 这一行是不是「刚插进来、一个字还没写」的草稿行。
    ///
    /// 草稿不进文件：空文本的 Dialogue / 空正文的 SRT 条目读回来会被解析端
    /// 丢掉（`subs::parse_*` 跳过空字幕），所以它只活在表里，等用户敲字。
    fn is_draft(&self, i: usize) -> bool {
        self.new_rows.get(i).copied().unwrap_or(false)
            && self
                .rows
                .get(i)
                .map(|r| r.text.trim().is_empty() && r.translation.trim().is_empty())
                .unwrap_or(false)
    }

    /// 原文与译文整表对调（表头两列之间的 ⇄）。
    ///
    /// 一次点击 = 一步：走 `note_edit` 的撤销栈，本地字幕随自动保存写回文件，
    /// 任务表写回后端；画面上的双语顺序跟着保存内容自然翻过来。
    /// 译文为空的行不动——把原文挪进译文列等于把原文弄丢。
    pub fn swap_source_and_translation(&mut self) -> bool {
        if !self.editable() || self.rows.is_empty() {
            return false;
        }
        let has_translation = self.rows.iter().any(|r| !r.translation.trim().is_empty());
        if !has_translation {
            return false;
        }
        for row in &mut self.rows {
            if !row.translation.trim().is_empty() {
                std::mem::swap(&mut row.text, &mut row.translation);
            }
        }
        // 强制开一步新的撤销（不受 UNDO_MERGE 时间窗合并），点一次就能撤回一次
        self.undo_gate = None;
        self.note_edit();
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
                    let mut local_saved_path = None;
                    if let Some(local) = result.saved_local {
                        self.local_original = local.original;
                        self.local_modified = local.modified;
                        local_saved_path = self.local_path.clone();
                    }
                    if let Some(path) = local_saved_path {
                        events.push(TableEvent::SavedLocal { path });
                    }
                    self.saved_at = Some(Instant::now());
                    // 拆句改过行数：基准跟刚写上去的句数对齐（见 `save` 里的说明）
                    self.total = self.rows.len();
                    if !stale {
                        events.push(TableEvent::Saved { job_id: self.job_id.clone() });
                    }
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
                    events.push(TableEvent::SaveFailed { job_id: self.job_id.clone(), message: msg, notify });
                }
            }
        }
        events
    }

    /// 同步保存：仅用于测试或确需立即拿到结果的入口；界面切换不得调用。
    #[cfg(test)]
    pub fn save(&mut self, ep: &Endpoint) -> Result<(), String> {
        if self.saving {
            return Err("上一次保存还没完成，请稍候".to_string());
        }
        if !self.editable() {
            return Err("字幕正在执行任务，暂时不能保存".to_string());
        }
        self.saving = true;
        let revision = self.next_revision();
        if self.local {
            let Some(local) = self.local_save_snapshot() else {
                self.saving = false;
                return Err("本地字幕路径丢失，无法保存".to_string());
            };
            let result = write_local_subtitle(&local);
            self.saving = false;
            return match result {
                Ok((original, modified)) => {
                    self.local_original = original;
                    self.local_modified = modified;
                    self.total = self.rows.len();
                    self.saved_at = Some(Instant::now());
                    self.error = None;
                    if revision == self.io.edit_revision {
                        self.dirty = false;
                        self.last_edit = None;
                    }
                    Ok(())
                }
                Err(e) => {
                    self.dirty = true;
                    self.error = Some(e.clone());
                    Err(e)
                }
            };
        }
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
                // 拆句之后行数和载入时不一样了：把基准同步成刚写上去的句数，
                // 否则下一次保存会被后端当成「别人改过」直接拒掉。
                self.total = self.rows.len();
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
    ///
    /// 本地表的时间写在 rows 里、直接落回字幕文件：偏移已经作用在行上，
    /// 这里不能再叠一次，否则画面位置会翻倍跑偏。任务表才是「行不动、
    /// 偏移只作用于换算」。
    pub fn media_time(&self, subtitle_time: f64) -> f64 {
        if self.local {
            return subtitle_time;
        }
        subtitle_time + self.sub_offset
    }

    /// 媒体播放位置 → 字幕原始时间（二分查找用）。
    pub fn subtitle_time(&self, media_pos: f64) -> f64 {
        if self.local {
            return media_pos;
        }
        media_pos - self.sub_offset
    }

    /// 整表平移时间：本地字幕的「偏移」就是真的把每一句提前/推后，
    /// 随编辑自动写回字幕文件。返回是否真的动了。
    ///
    /// 偏移量按「绝对值」处理：调用方传进来的 `offset` 与已应用的
    /// `sub_offset` 求差，避免拖动数值框时把平移叠成累加。
    pub fn shift_all(&mut self, delta: f64) -> bool {
        if delta.abs() < 0.0001 || !delta.is_finite() {
            return false;
        }
        for r in self.rows.iter_mut() {
            // 提前到负数没有意义：整行一起夹到 0，句长保持不变
            let s = (r.start + delta).max(0.0);
            r.end = (s + (r.end - r.start)).max(s);
            r.start = s;
        }
        true
    }

    /// 把当前内容按目标扩展名写出一份副本（本地表的「另存为」）。
    ///
    /// 不建 .bak、不改原文件、不动 `local_original`：这是导出，不是保存。
    ///
    /// 「画面文字」轨一并写进这份文件（一个字幕文件装两轨）；只有 ASS 带得了
    /// 位置，SRT/VTT 写不了这一轨。返回写进去的画面文字条数。
    pub fn export_to(&self, path: &Path, notes: &[crate::ocr::Note]) -> Result<usize, String> {
        if self.rows.is_empty() {
            return Err("字幕表为空，没有可导出的内容".to_string());
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let original = if !self.local_original.is_empty() {
            self.local_original.clone()
        } else {
            self.local_path
                .as_ref()
                .and_then(|p| read_local_source(p).ok())
                .map(|(o, _)| o)
                .unwrap_or_default()
        };
        let (out, wrote) = match ext.as_str() {
            "ass" | "ssa" => {
                if original.is_empty() {
                    return Err("原字幕内容已丢失，无法导出 ASS".to_string());
                }
                let save = LocalSave {
                    path: path.to_path_buf(),
                    original,
                    rows: self.rows.clone(),
                    source_lines: self.local_source_lines.clone(),
                    new_rows: self.new_rows.clone(),
                };
                let merged = update_ass(&save.original, &save)?;
                merge_notes_into_ass(&merged, notes)
            }
            "vtt" => {
                let bom = original.starts_with('\u{feff}');
                (generate_plain(&self.rows, Format::Vtt, bom), 0)
            }
            _ => {
                let bom = original.starts_with('\u{feff}');
                (generate_plain(&self.rows, Format::Srt, bom), 0)
            }
        };
        std::fs::write(path, out.as_bytes()).map_err(|e| format!("写入字幕失败：{e}"))?;
        Ok(wrote)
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

    /// 把多选出来的句子整体平移 delta 秒（同一段偏移）。
    ///
    /// 要么全部动、要么一句都不动：任何一句会跑到 0 秒以前或撞到未选中的
    /// 邻居，就返回 false，避免批量编辑只挪了一半。
    pub fn nudge_many(&mut self, rows: &[usize], delta: f64) -> bool {
        if !self.editable() || rows.is_empty() {
            return false;
        }
        let len = self.rows.len();
        let mut idx: Vec<usize> = rows.iter().copied().filter(|&i| i < len).collect();
        idx.sort_unstable();
        idx.dedup();
        if idx.is_empty() {
            return false;
        }
        let mut shifts = vec![0.0f64; len];
        for &i in &idx {
            shifts[i] = delta;
        }
        for &i in &idx {
            let new_start = self.rows[i].start + delta;
            if new_start < -1e-9 {
                return false;
            }
            if i > 0 {
                let prev_start = self.rows[i - 1].start + shifts[i - 1];
                if new_start < prev_start - 1e-9 {
                    return false;
                }
            }
            if i + 1 < len {
                let next_start = self.rows[i + 1].start + shifts[i + 1];
                if new_start > next_start + 1e-9 {
                    return false;
                }
            }
        }
        for &i in &idx {
            self.rows[i].start = (self.rows[i].start + delta).max(0.0);
            self.rows[i].end = (self.rows[i].end + delta).max(self.rows[i].start + MIN_DUR);
        }
        self.note_edit();
        true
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

    /// 能不能改「句子的结构」（增一句 / 删一句 / 拆一句）。
    ///
    /// 本地 SRT/VTT/ASS 和后端任务表都能自由增删：ASS 的写回已经不是
    /// 「按源行号逐行替换」那一套了——新插的行会以相邻行为模板写一条新
    /// Dialogue，删掉的行在保存时从文件里真的去掉（见 `update_ass`）。
    pub fn can_edit_structure(&self) -> bool {
        self.editable()
    }

    /// 把第 row 句从中间切成两句：时间对半分，两半都保留原文和译文。
    ///
    /// 不自动切字：拆开之后哪半算哪一句是要人判断的（"我…不知道"到底在哪断），
    /// 机器按字数切十次有八次是错的，还得改回来。所以拆完就是两个一样的字幕块，
    /// 等人工把其中一半的文本删掉。
    ///
    /// 返回新出现的后半段行号；拆不动（太短 / 本地 ASS）返回 None。
    /// **不动 `total`**：那是"载入时后端有多少句"，用来发现别人改过；保存成功后
    /// 由保存路径把它同步成实际句数。
    pub fn split(&mut self, row: usize) -> Option<usize> {
        // 本地 ASS 是按「源行号」逐行回写的：多出一句没地方插（insert 会破坏
        // 样式段和标签），只能让用户先把字幕转成 SRT。
        if !self.can_edit_structure() {
            return None;
        }
        let r = self.rows.get(row)?.clone();
        let dur = r.end - r.start;
        // 太短拆完两半都不足 0.1 秒，时间轴上根本拖不到
        if dur < 0.2 {
            return None;
        }
        let mid = r.start + dur / 2.0;
        self.rows[row].end = mid;
        self.rows.insert(
            row + 1,
            SegRow {
                start: mid,
                end: r.end,
                text: r.text,
                translation: r.translation,
            },
        );
        if !self.local_source_lines.is_empty() {
            self.local_source_lines.insert(row + 1, None);
        }
        if !self.new_rows.is_empty() {
            // 拆出来的后半段是新行：保存时要单独写一条 Dialogue
            self.new_rows.insert(row + 1, true);
        }
        self.note_edit();
        Some(row + 1)
    }

    /// 在时间轴的某个时间点补一个空字幕块（右键「新建字幕块」用）。
    ///
    /// 落点落在某一句里面时，从那一句的**终点之后**开始，宁可挪到空档也不
    /// 让两块时间重叠（重叠的块在时间轴上等于互相盖住，校对时根本分不清）。
    /// 后面没有下一句就默认 2 秒长。返回新行号；没地方放（空档不足 0.05 秒、
    /// 或是按源行号回写的本地 ASS）返回 None。
    pub fn insert_at(&mut self, at: f64) -> Option<usize> {
        if !self.can_edit_structure() {
            return None;
        }
        let mut start = at.max(0.0);
        for r in self.rows.iter() {
            if r.start <= start && start < r.end {
                start = r.end;
            }
        }
        let idx = self.rows.partition_point(|r| r.start < start);
        let end = match self.rows.get(idx) {
            Some(next) => next.start.min(start + 2.0),
            None => start + 2.0,
        };
        if end - start < MIN_DUR {
            return None;
        }
        self.rows.insert(
            idx,
            SegRow {
                start,
                end,
                text: String::new(),
                translation: String::new(),
            },
        );
        if !self.local_source_lines.is_empty() {
            self.local_source_lines.insert(idx, None);
        }
        if !self.new_rows.is_empty() {
            self.new_rows.insert(idx, true);
        }
        self.note_edit();
        Some(idx)
    }

    /// 给识别出来的「画面文字」单开一个字幕块，**不动原有句子**。
    ///
    /// 和 `insert_at` 的差别：允许与已有句子时间重叠（识图取的是画面上的
    /// 招牌/字幕，本来就落在某句对白中间），起点就放在 `at`，长度 `dur`，
    /// 后面紧挨着别的句子时截到那句开头。原文一个字都不改，就是多一个块。
    ///
    /// ASS 按源行号回写，新块没有源行号：保存时跳过它（见 `update_ass`），
    /// 所以不会把 ASS 写坏；这一块的时间轴显示与保存机制由调用方决定。
    ///
    /// 识图现在只进「画面文字」轨，不再往对白表插块，所以眼下没有调用方；
    /// 留着给「把一条画面文字转成一句对白」这类后续需求。
    #[allow(dead_code)]
    pub fn insert_ocr_block(&mut self, at: f64, dur: f64) -> Option<usize> {
        if !self.editable() {
            return None;
        }
        let start = at.max(0.0);
        let mut end = start + dur.max(MIN_DUR);
        let idx = self.rows.partition_point(|r| r.start < start);
        if let Some(next) = self.rows.get(idx) {
            // 只在前方真的有足够空间时才截短：连续字幕的句距常常只有几十
            // 毫秒，一律截到下一句开头会得到一个 4ms 的块，播放时根本看不见。
            if next.start - start >= 1.0 && next.start < end {
                end = next.start;
            }
        }
        self.rows.insert(
            idx,
            SegRow {
                start,
                end,
                text: String::new(),
                translation: String::new(),
            },
        );
        if !self.local_source_lines.is_empty() {
            self.local_source_lines.insert(idx, None);
        }
        // 画面文字块不进对白轨：标记成「不是表里新插的」，保存时跳过
        if !self.new_rows.is_empty() {
            self.new_rows.insert(idx, false);
        }
        self.note_edit();
        Some(idx)
    }

    /// 删掉第 row 句（右键菜单「删除字幕块」用）。
    ///
    /// 只删这一句，别的不动：后面句子的行号整体前移一位，调用方负责把
    /// 选中行/编辑态的行号跟着挪，不然编辑框会突然套到下一句的文字上。
    /// 只剩一句时拒绝（空表没意义）；按源行号回写的本地 ASS 同样拒绝。
    pub fn delete_row(&mut self, row: usize) -> bool {
        if !self.can_edit_structure() || self.rows.len() <= 1 {
            return false;
        }
        if row >= self.rows.len() {
            return false;
        }
        self.rows.remove(row);
        if !self.local_source_lines.is_empty() {
            self.local_source_lines.remove(row);
        }
        if !self.new_rows.is_empty() {
            self.new_rows.remove(row);
        }
        self.note_edit();
        true
    }

    /// 一次删掉多选出来的若干句（Ctrl / Shift 多选后右键或 Delete）。
    /// 至少留一句；按行号从大到小删，前面的行号不会因为后面的删除而偏掉。
    pub fn delete_rows(&mut self, rows: &[usize]) -> bool {
        if !self.can_edit_structure() {
            return false;
        }
        let mut idx: Vec<usize> = rows
            .iter()
            .copied()
            .filter(|&i| i < self.rows.len())
            .collect();
        idx.sort_unstable();
        idx.dedup();
        if idx.is_empty() || idx.len() >= self.rows.len() {
            return false;
        }
        for &i in idx.iter().rev() {
            self.rows.remove(i);
            if !self.local_source_lines.is_empty() {
                self.local_source_lines.remove(i);
            }
            if !self.new_rows.is_empty() {
                self.new_rows.remove(i);
            }
        }
        self.sel = None;
        self.sel_rows.clear();
        self.note_edit();
        true
    }

    /// 时间轴上拖块：直接给新的起止（绝对秒，字幕时间）。
    ///
    /// 底线和 `drag_edge` 一样：起点不越过上一句、不越过自己的终点；
    /// 终点不越过下一句的终点。拖动中每帧都会调，只改值不置 dirty，
    /// 由调用方用 `note_time_edit`。
    pub fn set_span(&mut self, row: usize, start: f64, end: f64) -> bool {
        if !self.editable() {
            return false;
        }
        let Some(r) = self.rows.get(row) else {
            return false;
        };
        let (old_s, old_e) = (r.start, r.end);
        let old_dur = (old_e - old_s).max(MIN_DUR);
        let prev = row
            .checked_sub(1)
            .and_then(|i| self.rows.get(i))
            .map(|r| r.start)
            .unwrap_or(0.0);
        let next = self.rows.get(row + 1).map(|r| (r.start, r.end));
        let lo = prev.max(0.0);
        let hi_s = next.map(|n| n.0).unwrap_or(f64::MAX).max(lo);
        let hi_e = next.map(|n| n.1).unwrap_or(f64::MAX);
        // 传入的时长和原来一样 = 用户是在「整块平移」（拖动块中间）：
        // 这时保持时长，撞到边界就整体往回让，而不是被压扁。
        let moving = ((end - start).max(MIN_DUR) - old_dur).abs() < 1e-6;
        let mut s = start.max(lo).min(hi_s);
        let mut e = if moving {
            (s + old_dur).min(hi_e)
        } else {
            end.max(s + MIN_DUR).min(hi_e)
        };
        if moving && e - s < old_dur {
            let back = old_dur - (e - s);
            s = (s - back).max(lo);
            e = (s + old_dur).min(hi_e);
        }
        // 容差别用 0：4.05 - 4.0 在 f64 里可能算出 0.04999999999999982，
        // 刚好卡在 MIN_DUR 下面，拖到极限时块会莫名其妙不动
        if e - s < MIN_DUR - 1e-9 {
            return false;
        }
        if (s - old_s).abs() < 1e-9 && (e - old_e).abs() < 1e-9 {
            return false;
        }
        let r = &mut self.rows[row];
        r.start = s;
        r.end = e;
        true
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

impl SegTable {
    /// 从已经解析的本地字幕建立可编辑表。
    pub fn from_local_cues(
        path: PathBuf,
        original: String,
        modified: Option<SystemTime>,
        cues: &[crate::subs::Cue],
    ) -> Self {
        let rows: Vec<SegRow> = cues
            .iter()
            .map(|c| SegRow {
                start: c.start,
                end: c.end,
                text: c.text.clone(),
                translation: c.translation.clone(),
            })
            .collect();
        let translated = rows.iter().filter(|r| !r.translation.trim().is_empty()).count();
        let source_lines: Vec<Option<usize>> = cues.iter().map(|c| c.source_line).collect();
        let new_rows = vec![false; rows.len()];
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let save_fmt = match ext.as_str() {
            "ssa" | "ass" => "ass",
            "vtt" => "vtt",
            _ => "srt",
        };
        let save_kind = if translated > 0 { "bilingual" } else { "source" };
        Self {
            job_id: format!("local:{}", path.display()),
            local: true,
            local_path: Some(path),
            local_modified: modified,
            new_rows,
            local_source_lines: source_lines.clone(),
            local_original: original,
            width: 500.0,
            total: rows.len(),
            translated,
            status: "local".to_string(),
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
            target_lang: "zh".to_string(),
            save_fmt: save_fmt.to_string(),
            save_kind: save_kind.to_string(),
            find: FindState::default(),
            glossary: Default::default(),
            cue_menu: None,
        editing_row: None,
            focus_row: None,
            io: TableIo::default(),
            baseline: Snap {
                rows: rows.clone(),
                source_lines: source_lines.clone(),
                new_rows: vec![false; rows.len()],
            },
            undo: Vec::new(),
            undo_gate: None,
            rows,
        }
    }

    /// 本地字幕在磁盘上被改过（最常见：任务刚把成品 ass 写下来，
    /// 表还停在转录中途那几行）。自己没有任何未保存改动时，直接跟着磁盘走：
    /// 否则表会一直卡在旧快照上，还弹「字幕已被其他程序修改」。
    pub fn sync_local_from_disk(&mut self) -> bool {
        if !self.local || self.dirty || self.saving {
            return false;
        }
        let Some(path) = self.local_path.clone() else {
            return false;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            return false;
        };
        let modified = meta.modified().ok();
        if modified == self.local_modified {
            return false;
        }
        let Ok((original, _)) = read_local_source(&path) else {
            return false;
        };
        let cues = crate::subs::Subtitles::load(&path).cues;
        if cues.is_empty() {
            return false;
        }
        self.rows = cues
            .iter()
            .map(|c| SegRow {
                start: c.start,
                end: c.end,
                text: c.text.clone(),
                translation: c.translation.clone(),
            })
            .collect();
        self.total = self.rows.len();
        self.translated = self
            .rows
            .iter()
            .filter(|r| !r.translation.trim().is_empty())
            .count();
        self.local_source_lines = cues.iter().map(|c| c.source_line).collect();
        self.local_original = original;
        self.local_modified = modified;
        self.error = None;
        if let Some(sel) = self.sel {
            if sel >= self.rows.len() {
                self.sel = self.rows.len().checked_sub(1);
            }
        }
        true
    }

    /// 保存成功之后对一遍磁盘：ASS 增删过行的话，文件里的行号和行序都变了，
    /// 表里还留着旧映射——不重读，下一轮保存就会按旧行号写到别人头上。
    ///
    /// 只在「没有新的未保存改动」时做：刚保存的内容和文件本该一致，
    /// 重读不会丢东西，只是把映射、原文快照、撤销基线一起换成新的。
    pub fn reload_local_after_save(&mut self) {
        if !self.local || self.dirty || self.saving {
            return;
        }
        let Some(path) = self.local_path.clone() else {
            return;
        };
        // 草稿行（插进来还没写字）根本没写进文件，回读会把它们弄丢：
        // 先记下位置，读完按原索引插回去，行号才不会跳。
        let drafts: Vec<(usize, SegRow)> = (0..self.rows.len())
            .filter(|i| self.is_draft(*i))
            .map(|i| (i, self.rows[i].clone()))
            .collect();
        let Ok((original, modified)) = read_local_source(&path) else {
            return;
        };
        let cues = crate::subs::Subtitles::load(&path).cues;
        if cues.is_empty() && drafts.is_empty() {
            return;
        }
        self.rows = cues
            .iter()
            .map(|c| SegRow {
                start: c.start,
                end: c.end,
                text: c.text.clone(),
                translation: c.translation.clone(),
            })
            .collect();
        self.local_source_lines = cues.iter().map(|c| c.source_line).collect();
        self.new_rows = vec![false; self.rows.len()];
        for (idx, row) in drafts {
            let at = idx.min(self.rows.len());
            self.rows.insert(at, row);
            if !self.local_source_lines.is_empty() {
                let at = at.min(self.local_source_lines.len());
                self.local_source_lines.insert(at, None);
            }
            self.new_rows.insert(at, true);
        }
        self.local_original = original;
        self.local_modified = modified;
        self.total = self.rows.len();
        self.translated = self
            .rows
            .iter()
            .filter(|r| !r.translation.trim().is_empty())
            .count();
        self.editing_row = None;
        if let Some(sel) = self.sel {
            if sel >= self.rows.len() {
                self.sel = self.rows.len().checked_sub(1);
            }
        }
        self.reset_undo();
    }
}

/// 读取本地字幕原文和修改时间。
pub fn read_local_source(path: &Path) -> Result<(String, Option<SystemTime>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取字幕失败：{e}"))?;
    // GBK/GB18030 字幕按 UTF-8 读会直接失败，用统一解码兜住。
    let text = crate::subs::decode_text(&bytes);
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    Ok((text, modified))
}

fn write_local_subtitle(save: &LocalSave) -> Result<(String, Option<SystemTime>), String> {
    let path = &save.path;
    let (current, _) = read_local_source(path)?;
    if current != save.original {
        return Err("字幕已被其他程序修改；请重新载入后再编辑，避免覆盖外部改动".to_string());
    }
    if save.rows.is_empty() {
        return Err("字幕表为空，已拒绝覆盖原文件".to_string());
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let output = match ext.as_str() {
        "ass" | "ssa" => update_ass(&save.original, save)?,
        "vtt" => generate_plain(&save.rows, Format::Vtt, save.original.starts_with('\u{feff}')),
        _ => generate_plain(&save.rows, Format::Srt, save.original.starts_with('\u{feff}')),
    };

    // 首次保存时保留一份原始字幕；已有 .bak 不覆盖，免得连续自动保存把
    // 最原始的备份冲成上一轮的中间版本。
    let file_name = path
        .file_name()
        .ok_or_else(|| "字幕路径没有文件名".to_string())?
        .to_string_lossy()
        .to_string();
    let backup = path.with_file_name(format!("{file_name}.bak"));
    if !backup.exists() {
        std::fs::copy(path, &backup)
            .map_err(|e| format!("创建字幕备份失败，已取消保存：{e}"))?;
    }

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(
        ".{file_name}.subtrans-{}-{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let write_result = std::fs::write(&tmp, output.as_bytes())
        .and_then(|_| std::fs::rename(&tmp, path));
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入字幕失败：{e}"));
    }
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    Ok((output, modified))
}

#[derive(Clone, Copy)]
enum Format {
    Srt,
    Vtt,
}

fn generate_plain(rows: &[SegRow], fmt: Format, bom: bool) -> String {
    let mut out = String::new();
    if bom {
        out.push('\u{feff}');
    }
    if matches!(fmt, Format::Vtt) {
        out.push_str("WEBVTT\n\n");
    }
    for (i, row) in rows.iter().enumerate() {
        let start = match fmt {
            Format::Srt => srt_time(row.start),
            Format::Vtt => vtt_time(row.start),
        };
        let end = match fmt {
            Format::Srt => srt_time(row.end),
            Format::Vtt => vtt_time(row.end),
        };
        let mut body = String::new();
        if !row.translation.trim().is_empty() {
            body.push_str(row.translation.trim());
            body.push('\n');
        }
        body.push_str(row.text.trim());
        match fmt {
            Format::Srt => {
                out.push_str(&format!("{}\n{start} --> {end}\n{body}\n\n", i + 1));
            }
            Format::Vtt => {
                out.push_str(&format!("{start} --> {end}\n{body}\n\n"));
            }
        }
    }
    out
}

fn srt_time(sec: f64) -> String {
    let ms = ((sec.max(0.0) * 1000.0).round() as u64).min(359_999_999);
    let (h, m, s, ms) = split_ms(ms);
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

fn vtt_time(sec: f64) -> String {
    let ms = ((sec.max(0.0) * 1000.0).round() as u64).min(359_999_999);
    let (h, m, s, ms) = split_ms(ms);
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

fn ass_time(sec: f64) -> String {
    let cs = ((sec.max(0.0) * 100.0).round() as u64).min(35_999_999);
    let h = cs / 360_000;
    let m = (cs / 6_000) % 60;
    let s = (cs / 100) % 60;
    let cs = cs % 100;
    format!("{h}:{m:02}:{s:02}.{cs:02}")
}

fn split_ms(ms: u64) -> (u64, u64, u64, u64) {
    let h = ms / 3_600_000;
    let m = (ms / 60_000) % 60;
    let s = (ms / 1_000) % 60;
    (h, m, s, ms % 1_000)
}

/// 把表写回 ASS。
///
/// 三种动作一起做：
/// 1. 有源行号的行——就地改时间和文本（样式、图层、位置标签一个字不碰，
///    只有真的改了字才重写文本段）；
/// 2. 表里删掉的行——文件里那条 Dialogue 也删掉；
/// 3. 表里新插的行（`new_rows`）——以它前面最近一条原行为模板，在那一行
///    后面写一条新 Dialogue。
///
/// 删行会改变行号，所以保存成功后调用方必须重新读文件。
fn update_ass(original: &str, save: &LocalSave) -> Result<String, String> {
    if save.source_lines.len() != save.rows.len() {
        return Err("ASS 源行映射不完整，拒绝覆盖".to_string());
    }
    // 长度对不上（老快照）就当作「一行都没新插」
    let new_rows: Vec<bool> = if save.new_rows.len() == save.rows.len() {
        save.new_rows.clone()
    } else {
        vec![false; save.rows.len()]
    };
    let crlf = original.contains("\r\n");
    let mut lines: Vec<String> = original.split('\n').map(str::to_string).collect();

    let dialogue_pos: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| ass_is_dialogue(l))
        .map(|(i, _)| i)
        .collect();

    // 1) 原有行：就地更新
    for (row, source_line) in save.rows.iter().zip(&save.source_lines) {
        // 识别出来的「画面文字」新块没有源行号：它不是原文件的对话行，
        // 只活在播放器的字幕表里（画面上由它自己的图层显示）。跳过它，
        // 既不改原文，也不会因为「缺源行号」把整次保存拒掉。
        let Some(index) = *source_line else {
            continue;
        };
        let Some(line) = lines.get(index).cloned() else {
            return Err(format!("ASS 第 {} 行不存在，拒绝覆盖", index + 1));
        };
        lines[index] = rewrite_dialogue(&line, row, index)?;
    }

    // 2) 删行：只删「载入时认识、现在表里没有了」的那几条。
    //    载入会跳过空文本行和纯标签行，它们本来就没有源行号，
    //    不能因为表里没有就当成用户删掉的。
    let known: std::collections::HashSet<usize> = crate::subs::parse_ass(original)
        .cues
        .iter()
        .filter_map(|c| c.source_line)
        .collect();
    let kept: std::collections::HashSet<usize> =
        save.source_lines.iter().flatten().copied().collect();
    // 老行号 → 删完之后的新行号（插入新行要用它定位）
    let mut shifted: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    let mut removed = 0usize;
    for &pos in &dialogue_pos {
        if !known.contains(&pos) || kept.contains(&pos) {
            shifted.insert(pos, pos - removed);
        } else {
            removed += 1;
        }
    }
    // 从后往前删，前面的行号不会飞
    for &pos in dialogue_pos.iter().rev() {
        if known.contains(&pos) && !kept.contains(&pos) {
            lines.remove(pos);
        }
    }

    // 3) 新插的行
    let mut groups: Vec<(Option<usize>, Vec<String>)> = Vec::new();
    let mut anchor: Option<usize> = None;
    for (i, row) in save.rows.iter().enumerate() {
        if let Some(src) = save.source_lines[i] {
            anchor = Some(src);
            continue;
        }
        if !new_rows[i] {
            continue; // 画面文字块：不进对白轨
        }
        // 模板：锚点那一行（已是更新后的样子）；表开头就是新行时借用第一条对话行
        let template = anchor
            .and_then(|src| shifted.get(&src).copied())
            .and_then(|idx| lines.get(idx))
            .cloned()
            .or_else(|| dialogue_pos.first().and_then(|p| lines.get(*p)).cloned());
        let text = new_dialogue_line(template.as_deref(), row, crlf);
        match groups.last_mut() {
            Some((a, v)) if *a == anchor => v.push(text),
            _ => groups.push((anchor, vec![text])),
        }
    }
    if !groups.is_empty() {
        // 落点：锚点那一行的新位置后面；没有锚点就插到第一条对话行前面；
        // 整份文件一条对话行都没有，才追加到末尾。
        let mut planned: Vec<(usize, Vec<String>)> = Vec::new();
        for (anchor, texts) in groups {
            let at = match anchor {
                Some(src) => shifted.get(&src).map(|i| i + 1),
                None => dialogue_pos.first().and_then(|p| shifted.get(p).copied()),
            }
            .unwrap_or(lines.len());
            planned.push((at, texts));
        }
        // 从后往前插：前面插入不会把后面组的落点挤走
        planned.sort_by_key(|(at, _)| *at);
        for (at, texts) in planned.into_iter().rev() {
            for (k, text) in texts.into_iter().enumerate() {
                let pos = (at + k).min(lines.len());
                lines.insert(pos, text);
            }
        }
    }

    Ok(lines.join("\n"))
}

/// 这一行是不是对话行（容忍 BOM、行首空格、行尾 CR）
fn ass_is_dialogue(line: &str) -> bool {
    line.trim_start()
        .trim_start_matches('\u{feff}')
        .starts_with("Dialogue:")
}

/// 拆一条对话行为 10 段；第 10 段（文本）保留剩余全部逗号
fn ass_fields(line: &str) -> Option<Vec<String>> {
    let body = line
        .trim_end_matches('\r')
        .trim_start_matches('\u{feff}')
        .trim_start();
    let rest = body.strip_prefix("Dialogue:")?.trim_start();
    let mut it = rest.splitn(10, ',');
    let mut fields = Vec::with_capacity(10);
    for _ in 0..10 {
        fields.push(it.next()?.trim().to_string());
    }
    Some(fields)
}

/// 就地改写一条已有对话行：只动时间和文本，其余字段原样带回去
fn rewrite_dialogue(line: &str, row: &SegRow, index: usize) -> Result<String, String> {
    let had_cr = line.ends_with('\r');
    let body = line.trim_end_matches('\r');
    if !ass_is_dialogue(body) {
        return Err(format!("ASS 第 {} 行不是对话行，拒绝覆盖", index + 1));
    }
    let Some(mut fields) = ass_fields(body) else {
        return Err(format!("ASS 第 {} 行字段不完整", index + 1));
    };
    let raw_text = fields[9].clone();
    let (old_main_raw, old_sub_raw) = crate::subs::split_bilingual_for_save(&raw_text);
    let old_main = crate::subs::plain_ass_text(old_main_raw);
    let old_sub = old_sub_raw.map(crate::subs::plain_ass_text);
    let text = render_ass_text(row, &old_main, old_sub.as_deref(), old_main_raw, old_sub_raw);
    fields[1] = ass_time(row.start);
    fields[2] = ass_time(row.end);
    fields[9] = text;
    let indent = &body[..body.len() - body.trim_start().len()];
    let mut out = format!("{indent}Dialogue: {}", fields.join(","));
    if had_cr {
        out.push('\r');
    }
    Ok(out)
}

/// 用模板行（样式、图层、边距、特效）造一条新对话行
fn new_dialogue_line(template: Option<&str>, row: &SegRow, crlf: bool) -> String {
    let mut fields = template.and_then(ass_fields).unwrap_or_else(|| {
        vec![
            "0".to_string(),
            String::new(),
            String::new(),
            "Default".to_string(),
            String::new(),
            "0".to_string(),
            "0".to_string(),
            "0".to_string(),
            String::new(),
            String::new(),
        ]
    });
    while fields.len() < 10 {
        fields.push(String::new());
    }
    fields[1] = ass_time(row.start);
    fields[2] = ass_time(row.end);
    fields[9] = render_ass_text(row, "", None, "", None);
    let mut out = format!("Dialogue: {}", fields[..10].join(","));
    if crlf {
        out.push('\r');
    }
    out
}

fn render_ass_text(
    row: &SegRow,
    old_main: &str,
    old_sub: Option<&str>,
    old_main_raw: &str,
    old_sub_raw: Option<&str>,
) -> String {
    let source_changed = old_sub
        .map(|old| old != row.text)
        .unwrap_or_else(|| old_main != row.text);
    let translation_changed = old_sub.is_some() && old_main != row.translation;

    if old_sub.is_some() || !row.translation.trim().is_empty() {
        let main = if !translation_changed && old_sub.is_some() {
            old_main_raw.to_string()
        } else {
            ass_escape(&row.translation)
        };
        let sub = if !source_changed && old_sub.is_some() {
            old_sub_raw.unwrap_or("").to_string()
        } else {
            ass_escape(&row.text)
        };
        format!("{main}\\N{{\\rSub}}{sub}")
    } else if source_changed {
        ass_escape(&row.text)
    } else {
        old_main_raw.to_string()
    }
}

fn ass_escape(text: &str) -> String {
    text.trim()
        .replace('{', "(")
        .replace('}', ")")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\\N")
}

/// 「画面文字」轨在 ASS 里的样式名。
///
/// 导出时这一轨用独立样式 + Layer 1：和对白（Layer 0）各画各的，位置按识别框
/// 走 `\pos`——所以同一个文件里就装下了两轨，不用另开一个字幕文件。
pub const SCREEN_TEXT_STYLE: &str = "ScreenText";

/// 把「画面文字」轨并进一份 ASS 文本，返回（并完的文本, 写进去的条数）。
///
/// - 只写译文：认出来的原文只是中间产物；
/// - 位置按视频区比例换算成 PlayRes 坐标，落在识别到的那块地方；
/// - 文件里要是已经有一轨（上次导出的），先清掉再写，不会堆一摞；
/// - 样式不存在就补一条，字体跟着文件里已有的样式走。
pub fn merge_notes_into_ass(ass: &str, notes: &[crate::ocr::Note]) -> (String, usize) {
    let (res_x, res_y) = ass_playres(ass);
    let fs = (res_y as f32 * 0.045).round().max(14.0);
    let mut lines: Vec<String> = Vec::new();
    let mut in_events = false;
    for line in ass.split('\n') {
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        if trimmed.starts_with('[') {
            in_events = trimmed.eq_ignore_ascii_case("[events]");
        }
        // 旧的一轨先清掉：往同一个文件里再导一次不会堆一摞
        if in_events && is_screen_text_event(trimmed) {
            continue;
        }
        lines.push(line.to_string());
    }
    if !lines
        .iter()
        .any(|l| ass_style_name(l).as_deref() == Some(SCREEN_TEXT_STYLE))
    {
        let style = format!(
            "Style: {SCREEN_TEXT_STYLE},{},{fs:.0},&H00FFFFFF,&H00FFFFFF,&H00101010,&H00000000,0,0,0,0,100,100,0,0,1,2.5,0,5,10,10,10,1",
            ass_first_font(ass)
        );
        let at = lines
            .iter()
            .position(|l| l.trim().eq_ignore_ascii_case("[events]"))
            .unwrap_or(lines.len());
        lines.insert(at, style);
    }
    let mut events: Vec<String> = Vec::new();
    for n in notes {
        let text = n.translation.trim();
        if text.is_empty() {
            continue;
        }
        events.push(format!(
            "Dialogue: 1,{},{},{SCREEN_TEXT_STYLE},,0,0,0,,{{\\an5\\pos({:.0},{:.0})\\fs{fs:.0}\\bord2.5\\shad0\\c&HFFFFFF&\\3c&H101010&}}{}",
            ass_time(n.start),
            ass_time(n.end),
            n.x * res_x as f32,
            n.y * res_y as f32,
            ass_escape(text)
        ));
    }
    let wrote = events.len();
    // 插进 [Events] 段里最后一条事件之后：文件末尾可能还有 [Fonts] 之类的段，
    // 直接追加到最末会掉到段外面去。
    let mut in_events = false;
    let mut at = lines.len();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if t.starts_with('[') {
            in_events = t.eq_ignore_ascii_case("[events]");
        } else if in_events && (t.starts_with("Dialogue:") || t.starts_with("Format:")) {
            at = i + 1;
        }
    }
    for (k, e) in events.into_iter().enumerate() {
        lines.insert(at + k, e);
    }
    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    (out, wrote)
}

/// ASS 的 PlayRes（没写就按 384x288 兜底）：`\pos` 的坐标是按它算的。
fn ass_playres(ass: &str) -> (u32, u32) {
    let mut res = (384u32, 288u32);
    for line in ass.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("PlayResX:") {
            if let Ok(n) = v.trim().parse::<u32>() {
                if n > 0 {
                    res.0 = n;
                }
            }
        } else if let Some(v) = line.strip_prefix("PlayResY:") {
            if let Ok(n) = v.trim().parse::<u32>() {
                if n > 0 {
                    res.1 = n;
                }
            }
        }
    }
    res
}

/// 一行 `Style:` 的字段（不是样式行就 None）
fn ass_style_fields(line: &str) -> Option<Vec<&str>> {
    let rest = line.trim().strip_prefix("Style:")?;
    Some(rest.split(',').map(str::trim).collect())
}

fn ass_style_name(line: &str) -> Option<&str> {
    ass_style_fields(line).and_then(|f| f.first().copied())
}

/// 文件里第一条样式的字体名：新补的样式跟着它走，免得凭空换一套字体。
fn ass_first_font(ass: &str) -> String {
    ass.lines()
        .find_map(ass_style_fields)
        .and_then(|f| f.get(1).map(|s| s.to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Arial".to_string())
}

/// 这一行是不是「画面文字」轨的事件（样式名对得上）
fn is_screen_text_event(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("Dialogue:") else {
        return false;
    };
    let mut it = rest.trim_start().splitn(5, ',');
    // Layer / Start / End 跳过，第四段是样式名
    let _ = (it.next(), it.next(), it.next());
    it.next().map(|s| s.trim() == SCREEN_TEXT_STYLE).unwrap_or(false)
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
            local: false,
            local_path: None,
            new_rows: Vec::new(),
            local_modified: None,
            local_source_lines: Vec::new(),
            local_original: String::new(),
            width: 500.0,
            total: rows.len(),
            translated: rows.iter().filter(|r| !r.translation.trim().is_empty()).count(),
            baseline: Snap {
                rows: rows.clone(),
                source_lines: Vec::new(),
                new_rows: Vec::new(),
            },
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
            glossary: Default::default(),
            cue_menu: None,
        editing_row: None,
            focus_row: None,
            sel: None,
            sel_rows: Vec::new(),
            io: TableIo::default(),
            undo: Vec::new(),
            undo_gate: None,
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
    fn srt_table_allows_structure_edit() {
        // 本地 SRT：`local_source_lines` 里是一串 None（不是空 vec），也要能增删
        let mut t = table(vec![row(0.0, 1.0, "a"), row(1.0, 2.0, "b")]);
        t.local = true;
        t.local_path = Some(std::path::PathBuf::from("x.srt"));
        t.local_source_lines = vec![None, None];
        assert!(t.can_edit_structure());
        assert!(t.delete_row(0));
        assert_eq!(t.rows.len(), 1);
        assert!(t.insert_at(5.0).is_some());
        assert_eq!(t.rows.len(), 2);
    }

    #[test]
    fn ass_table_allows_structure_edit() {
        // 本地 ASS 现在也支持增删：新插的行有 `new_rows` 标记，
        // 保存时以相邻行为模板写一条新 Dialogue，删掉的行从文件里去掉
        let mut t = table(vec![row(0.0, 1.0, "a"), row(1.0, 2.0, "b")]);
        t.local = true;
        t.local_source_lines = vec![Some(7), Some(8)];
        t.new_rows = vec![false, false];
        assert!(t.can_edit_structure());
        assert!(t.delete_row(0));
        assert_eq!(t.local_source_lines, vec![Some(8)], "源行映射跟着删");
        assert_eq!(t.new_rows, vec![false]);
        let idx = t.insert_at(5.0).expect("能插");
        assert_eq!(t.local_source_lines[idx], None, "新行没有源行号");
        assert!(t.new_rows[idx], "新行要打上标记，保存时才写得进文件");
        assert!(t.split(0).is_some(), "也能拆");
    }

    /// ASS 增删写回：删掉的行从文件里消失，新插的行按模板样式落在锚点后面，
    /// 没动过的行一个字都不变。
    #[test]
    fn ass_writeback_inserts_and_deletes_rows() {
        let original = "\
[Script Info]
ScriptType: v4.00+

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:02.00,Main,,0,0,0,,第一句
Dialogue: 0,0:00:03.00,0:00:04.00,Main,,0,0,0,,第二句
Dialogue: 0,0:00:05.00,0:00:06.00,Main,,0,0,0,,第三句
";
        let save = LocalSave {
            path: std::path::PathBuf::from("x.ass"),
            original: original.to_string(),
            // 删掉第二句；在第三句后面插一句新的（带译文）
            rows: vec![
                SegRow { start: 1.0, end: 2.0, text: "第一句".into(), translation: String::new() },
                SegRow { start: 5.0, end: 6.0, text: "第三句".into(), translation: String::new() },
                SegRow { start: 6.5, end: 7.5, text: "新插的".into(), translation: "新译文".into() },
            ],
            source_lines: vec![Some(5), Some(7), None],
            new_rows: vec![false, false, true],
        };
        let out = update_ass(original, &save).expect("该能写回");
        assert!(!out.contains("第二句"), "删掉的句子要从文件里去掉：{out}");
        assert!(out.contains("第一句") && out.contains("第三句"));
        assert!(
            out.contains("Dialogue: 0,0:00:06.50,0:00:07.50,Main,,0,0,0,,新译文\\N{\\rSub}新插的"),
            "新行要沿用模板样式，双语按「译文\\N{{rSub}}原文」写：{out}"
        );
        // 新行落在第三句后面，不能跑到文件头
        let pos3 = out.find("第三句").unwrap();
        let pos_new = out.find("新插的").unwrap();
        assert!(pos_new > pos3);
    }

    /// 表里全是新行（原文件一行对话都没有）：追加到末尾，不炸。
    #[test]
    fn ass_writeback_appends_when_file_has_no_dialogue() {
        let original = "[Script Info]\nScriptType: v4.00+\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
        let save = LocalSave {
            path: std::path::PathBuf::from("x.ass"),
            original: original.to_string(),
            rows: vec![SegRow { start: 1.0, end: 2.0, text: "只有新句".into(), translation: String::new() }],
            source_lines: vec![None],
            new_rows: vec![true],
        };
        let out = update_ass(original, &save).expect("空事件段也能写");
        assert!(out.contains("Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,只有新句"), "{out}");
    }

    #[test]
    fn rapid_edits_within_window_merge_into_one_step() {
        let mut t = table(vec![row(0.0, 1.0, "a")]);
        t.rows[0].text = "b".into();
        t.note_edit();
        // 同一动作里的第二下（拖动时间轴每帧都会走到这里）不该再压栈
        t.rows[0].text = "c".into();
        t.note_edit();
        assert_eq!(t.undo.len(), 1, "一次动作只占一步撤销");
        assert!(t.undo());
        assert_eq!(t.rows[0].text, "a", "合并后撤销应回到动作开始前");
        assert!(t.undo.is_empty(), "撤销不能把自己再压回栈里");
        assert!(t.dirty, "撤销后仍要标脏，等自动保存");
    }

    #[test]
    fn undo_keeps_limited_history_and_skips_while_running() {
        let mut t = table(vec![row(0.0, 1.0, "v0")]);
        for i in 1..=(UNDO_LIMIT + 5) {
            t.undo_gate = None; // 模拟手速不快的一次次独立编辑
            t.rows[0].text = format!("v{i}");
            t.note_edit();
        }
        assert_eq!(t.undo.len(), UNDO_LIMIT, "撤销栈超过上限要丢最老的");
        assert!(t.undo());
        assert_eq!(t.rows[0].text, format!("v{}", UNDO_LIMIT + 4));
        // 转录/翻译进行中不给编辑，也不该能撤销
        t.status = "running".into();
        assert!(!t.undo(), "运行中不允许撤销");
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
    fn nudge_many_moves_selected_rows_together_or_not_at_all() {
        let mut t = table(vec![
            row(0.0, 1.0, "a"),
            row(2.0, 3.0, "b"),
            row(4.0, 5.0, "c"),
        ]);
        assert!(t.nudge_many(&[0, 2], 0.5));
        assert!((t.rows[0].start - 0.5).abs() < 1e-9);
        assert!((t.rows[0].end - 1.5).abs() < 1e-9);
        assert!((t.rows[1].start - 2.0).abs() < 1e-9);
        assert!((t.rows[2].start - 4.5).abs() < 1e-9);

        // 有一句会跑到 0 秒前：整批拒绝，不能只挪一半
        assert!(!t.nudge_many(&[0, 1], -1.0));
        assert!((t.rows[0].start - 0.5).abs() < 1e-9);
        assert!((t.rows[1].start - 2.0).abs() < 1e-9);

        // 选中的第 0 句会撞到未选中的第 1 句：同样整批拒绝
        assert!(!t.nudge_many(&[0, 2], 2.0));
        assert!((t.rows[0].start - 0.5).abs() < 1e-9);
        assert!((t.rows[2].start - 4.5).abs() < 1e-9);
    }

    #[test]
    fn delete_rows_removes_selected_and_refuses_to_empty_table() {
        let mut t = table(vec![
            row(0.0, 1.0, "a"),
            row(1.0, 2.0, "b"),
            row(2.0, 3.0, "c"),
            row(3.0, 4.0, "d"),
        ]);
        assert!(t.delete_rows(&[3, 1]));
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[0].text, "a");
        assert_eq!(t.rows[1].text, "c");
        // 全选删除会得到空表：拒绝，原表不动
        assert!(!t.delete_rows(&[0, 1]));
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[0].text, "a");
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
        assert_eq!(fmt_from_extension(".SRT"), Some("srt"));
        assert_eq!(fmt_from_extension("markdown"), Some("md"));
        assert_eq!(fmt_from_extension("ssa"), Some("ass"));
        assert_eq!(fmt_from_extension("txt"), None);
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
    fn split_cuts_cue_in_half_and_keeps_text() {
        let mut t = table(vec![row(1.0, 3.0, "a"), row(4.0, 5.0, "b")]);
        assert_eq!(t.split(0), Some(1));
        assert_eq!(t.rows.len(), 3);
        assert_eq!((t.rows[0].start, t.rows[0].end), (1.0, 2.0));
        assert_eq!((t.rows[1].start, t.rows[1].end), (2.0, 3.0));
        // 两半文本一模一样：哪半算哪一句由人来定
        assert_eq!(t.rows[0].text, "a");
        assert_eq!(t.rows[1].text, "a");
        // 后面的句子不受影响
        assert_eq!(t.rows[2].text, "b");
        assert!(t.dirty);
    }

    #[test]
    fn split_refuses_short_and_running() {
        // 0.1 秒拆完两半都不到 0.05 秒，鼠标抠不到
        let mut t = table(vec![row(1.0, 1.1, "a")]);
        assert_eq!(t.split(0), None);
        assert_eq!(t.rows.len(), 1);
        let mut t = table(vec![row(1.0, 3.0, "a")]);
        t.status = "running".into();
        assert_eq!(t.split(0), None);
    }

    #[test]
    fn delete_row_removes_one_and_keeps_the_rest() {
        let mut t = table(vec![
            row(1.0, 2.0, "a"),
            row(3.0, 4.0, "b"),
            row(5.0, 6.0, "c"),
        ]);
        assert!(t.delete_row(1));
        assert_eq!(t.rows.len(), 2);
        // 后面的句子整体前移，时间和文本都不动
        assert_eq!(t.rows[1].text, "c");
        assert_eq!((t.rows[1].start, t.rows[1].end), (5.0, 6.0));
        assert!(t.dirty);
    }

    #[test]
    fn delete_row_refuses_single_and_running() {
        // 只剩一句时不让删：空表没有意义，回写也无从谈起
        let mut t = table(vec![row(1.0, 2.0, "a")]);
        assert!(!t.delete_row(0));
        assert_eq!(t.rows.len(), 1);
        // 识别中（running）不许改表
        let mut t = table(vec![row(1.0, 2.0, "a"), row(3.0, 4.0, "b")]);
        t.status = "running".into();
        assert!(!t.delete_row(0));
        assert_eq!(t.rows.len(), 2);
        // 越界行号直接拒绝，别 panic
        assert!(!t.delete_row(9));
    }

    #[test]
    fn set_span_clamps_between_neighbours() {
        let mut t = table(vec![
            row(1.0, 2.0, "a"),
            row(3.0, 4.0, "b"),
            row(5.0, 6.0, "c"),
        ]);
        // 拖右缘：起点钉住，终点被下一句的终点（6.0）挡住
        assert!(t.set_span(1, 3.0, 5.0));
        assert_eq!((t.rows[1].start, t.rows[1].end), (3.0, 5.0));
        // 整块往右挪：起点被下一句的起点挡住（3.0），时长 1.0 保持
        assert!(t.set_span(0, 9.0, 10.0));
        assert_eq!((t.rows[0].start, t.rows[0].end), (3.0, 4.0));
        // 拖得比 MIN_DUR 还窄：撑到 MIN_DUR 为止，不会把句子拖没
        assert!(t.set_span(2, 4.0, 4.01));
        assert!(t.rows[2].end - t.rows[2].start >= MIN_DUR - 1e-9);
        // 原样再设一遍：没动就不算编辑
        assert!(!t.set_span(0, 3.0, 4.0));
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
            saved_local: None,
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
            saved_local: None,
        })
        .unwrap();
        t.poll_saves();
        assert!(!t.dirty);
        assert_eq!(t.io.save_revision, None);
    }

    /// 翻译阶段：句数不变、状态不变，只有已翻条数在涨。
    /// `differs` 必须认得出这种变化，否则表里的译文永远停在开始翻译那一刻。
    #[test]
    fn differs_detects_translation_growth_without_new_rows() {
        let mut t = table(vec![row(0.0, 1.0, "a"), row(1.0, 2.0, "b")]);
        t.status = "translating".into();
        assert_eq!(t.translated, 0);
        assert!(!t.differs(2, "translating", 0), "什么都没变就不该重拉");

        // 后端译好了一条：句数还是 2，状态还是 translating
        assert!(t.differs(2, "translating", 1), "已翻条数变了要重拉");

        // 重拉回来：译文进表，计数跟上，之后不再反复请求
        let json = r#"{"status":"translating","segments":[
            {"start":0,"end":1,"text":"a","translation":"甲"},
            {"start":1,"end":2,"text":"b","translation":""}
        ]}"#;
        t.apply(&Value::parse(json).unwrap());
        assert_eq!(t.rows[0].translation, "甲");
        assert_eq!(t.translated, 1);
        assert!(!t.differs(2, "translating", 1), "拉过之后就不该再拉");
    }

    /// 转录阶段仍然只看句数：新句子一来就得重拉（不能因为翻译计数被卷进来）
    #[test]
    fn differs_detects_new_rows_while_transcribing() {
        let mut t = table(vec![row(0.0, 1.0, "a")]);
        t.status = "running".into();
        assert!(t.differs(2, "running", 0), "多了半句也要重拉");
        assert!(!t.differs(1, "running", 0));
        // 状态迁移（running → transcribed）本身也要触发
        assert!(t.differs(1, "transcribed", 0));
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
            saved_local: None,
        })
        .unwrap();

        let events = t.poll_saves();
        assert_eq!(events.len(), 1);
        match &events[0] {
            TableEvent::SaveFailed { job_id, message, notify } => {
                assert_eq!(job_id, "j");
                assert_eq!(message, "后端忙");
                assert!(*notify);
            }
            TableEvent::Saved { .. } => panic!("失败不应产生保存成功事件"),
            TableEvent::SavedLocal { .. } => panic!("任务保存不应产生本地保存事件"),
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

    fn temp_subtitle_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "subtrans-local-subtest-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test").replace(':', "_")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    /// 整表对调：原文列 ⇄ 译文列，译文为空的行不动，撤销能一步退回来。
    #[test]
    fn swap_columns_swaps_text_and_keeps_undo_one_step() {
        let mut t = SegTable::from_local_cues(
            std::path::PathBuf::from("x.srt"),
            String::new(),
            None,
            &[
                crate::subs::Cue { start: 0.0, end: 1.0, text: "原文一".into(), translation: "译文一".into(), source_line: Some(0) },
                crate::subs::Cue { start: 1.0, end: 2.0, text: "原文二".into(), translation: String::new(), source_line: Some(1) },
            ],
        );
        assert!(t.swap_source_and_translation());
        assert_eq!(t.rows[0].text, "译文一");
        assert_eq!(t.rows[0].translation, "原文一");
        // 没译文的那句不能把原文挪进译文列，否则原文就丢了
        assert_eq!(t.rows[1].text, "原文二");
        assert!(t.rows[1].translation.is_empty());
        assert!(t.dirty);
        // 再点一下就是换回来；两次各占一步撤销
        assert!(t.swap_source_and_translation());
        assert_eq!(t.rows[0].text, "原文一");
        assert!(t.undo());
        assert_eq!(t.rows[0].text, "译文一");
    }

    /// 一句译文都没有时什么也不做（按钮不该被点成「半张表被搬空」）。
    #[test]
    fn swap_columns_noop_without_translation() {
        let mut t = SegTable::from_local_cues(
            std::path::PathBuf::from("y.srt"),
            String::new(),
            None,
            &[crate::subs::Cue { start: 0.0, end: 1.0, text: "只有原文".into(), translation: String::new(), source_line: Some(0) }],
        );
        assert!(!t.swap_source_and_translation());
        assert_eq!(t.rows[0].text, "只有原文");
        assert!(!t.dirty);
    }

    #[test]
    fn local_ass_save_keeps_header_styles_and_bilingual_order() {
        let path = temp_subtitle_path("bilingual.ass");
        let original = "[Script Info]\nTitle: 测试\n\n[V4+ Styles]\nStyle: Default,Arial,40\nStyle: Sub,Arial,30\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.50,Default,,0,0,0,,{\\an8}译文第一行\\N{\\rSub}原文第一行\n";
        std::fs::write(&path, original).unwrap();
        let subs = crate::subs::Subtitles::load(&path);
        assert_eq!(subs.cues.len(), 1);
        assert_eq!(subs.cues[0].text, "原文第一行");
        assert_eq!(subs.cues[0].translation, "译文第一行");

        let mut t = SegTable::from_local_cues(
            path.clone(),
            original.to_string(),
            None,
            &subs.cues,
        );
        assert!(t.local && t.editable());
        t.rows[0].start = 1.25;
        t.rows[0].end = 4.0;
        t.rows[0].text = "原文改过".to_string();
        t.rows[0].translation = "译文改过".to_string();
        let ep = Endpoint::default();
        t.save(&ep).unwrap();

        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with("[Script Info]\nTitle: 测试"));
        assert!(saved.contains("Style: Default,Arial,40"));
        assert!(saved.contains("0:00:01.25,0:00:04.00"));
        assert!(saved.contains("译文改过\\N{\\rSub}原文改过"));
        assert!(!saved.contains("0:00:01.00,0:00:03.50"));
        assert!(path.with_file_name("bilingual.ass.bak").exists());

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn apply_translations_requires_matching_rows_and_keeps_original() {
        let mut t = SegTable::from_local_cues(
            std::path::PathBuf::from("x.srt"),
            String::new(),
            None,
            &[
                crate::subs::Cue { start: 0.0, end: 1.0, text: "a".into(), translation: String::new(), source_line: Some(0) },
                crate::subs::Cue { start: 1.0, end: 2.0, text: "b".into(), translation: String::new(), source_line: Some(1) },
            ],
        );
        assert_eq!(t.save_kind, "source");
        // 句数对不上：整批丢弃，表不动
        assert!(!t.apply_translations(vec!["A".into()]));
        assert!(t.rows.iter().all(|r| r.translation.is_empty()));
        // 对得上：写入译文、记脏、保存类型自动提到双语
        assert!(t.apply_translations(vec!["A".into(), "B".into()]));
        assert_eq!(t.rows[0].translation, "A");
        assert_eq!(t.translated, 2);
        assert!(t.dirty);
        assert_eq!(t.save_kind, "bilingual");
        // 原文不能动
        assert_eq!(t.rows[1].text, "b");
    }

    #[test]
    fn local_table_follows_disk_when_file_changes() {
        let path = temp_subtitle_path("fresh.srt");
        let first = "1\n00:00:01,000 --> 00:00:02,000\n一\n\n2\n00:00:03,000 --> 00:00:04,000\n二\n";
        std::fs::write(&path, first).unwrap();
        let subs = crate::subs::Subtitles::load(&path);
        let (original, modified) = read_local_source(&path).unwrap();
        let mut t = SegTable::from_local_cues(path.clone(), original, modified, &subs.cues);
        assert_eq!(t.rows.len(), 2);

        // 任务把成品写下来：磁盘变 3 句，表没动过，应自动跟过去
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(
            &path,
            "1\n00:00:01,000 --> 00:00:02,000\n一\n\n2\n00:00:03,000 --> 00:00:04,000\n二\n\n3\n00:00:05,000 --> 00:00:06,000\n三\n",
        )
        .unwrap();
        assert!(t.sync_local_from_disk());
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.total, 3);

        // 有未保存的改动时不许跟：磁盘那份可能没有用户刚敲的字
        t.rows[0].text = "我自己改的".to_string();
        t.dirty = true;
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(&path, "外部又写了一次").unwrap();
        assert!(!t.sync_local_from_disk());
        assert_eq!(t.rows[0].text, "我自己改的");

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn local_srt_save_roundtrip_and_external_change_guard() {
        let path = temp_subtitle_path("plain.srt");
        let original = "1\n00:00:01,000 --> 00:00:02,000\n你好\n\n";
        std::fs::write(&path, original).unwrap();
        let subs = crate::subs::Subtitles::load(&path);
        let mut t = SegTable::from_local_cues(
            path.clone(),
            original.to_string(),
            None,
            &subs.cues,
        );
        t.rows[0].text = "你好，世界".to_string();
        t.save(&Endpoint::default()).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("00:00:01,000 --> 00:00:02,000"));
        assert!(saved.contains("你好，世界"));

        // 模拟另一个编辑器在本轮编辑期间改了文件：不能拿旧快照覆盖。
        let stale = t.local_original.clone();
        std::fs::write(&path, "外部修改").unwrap();
        let result = write_local_subtitle(&LocalSave {
            path: path.clone(),
            original: stale,
            rows: t.rows.clone(),
            source_lines: t.local_source_lines.clone(),
            new_rows: t.new_rows.clone(),
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "外部修改");

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// 插入的空行是「草稿」：不写进文件，自动保存之后的回读也不能把它弄丢
    /// （否则表现就是「插完一秒自己消失」）。
    #[test]
    fn inserted_draft_row_survives_save_and_reload() {
        let path = temp_subtitle_path("draft.srt");
        let original = "1\n00:00:01,000 --> 00:00:02,000\n一\n\n2\n00:00:05,000 --> 00:00:06,000\n二\n";
        std::fs::write(&path, original).unwrap();
        let subs = crate::subs::Subtitles::load(&path);
        let mut t = SegTable::from_local_cues(path.clone(), original.to_string(), None, &subs.cues);

        let idx = t.insert_at(2.0).expect("该能插一行");
        assert_eq!(idx, 1);
        assert_eq!(t.rows.len(), 3);

        // 草稿不进文件：空正文的 SRT 条目回读时会被丢掉
        t.save(&Endpoint::default()).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().matches("-->").count(),
            2,
            "空行不该写进文件"
        );
        // 保存后的回读把草稿原位放回来，行号不跳
        t.reload_local_after_save();
        assert_eq!(t.rows.len(), 3);
        assert!(t.rows[1].text.is_empty());
        assert_eq!(t.rows[0].text, "一");
        assert_eq!(t.rows[2].text, "二");
        assert!(t.new_rows[1], "放回来的草稿仍算新行，写回 ASS 时才会写 Dialogue");
        assert_eq!(t.local_source_lines.len(), 3);

        // 敲上字就是真行，照常落盘
        t.rows[1].text = "插进来的".to_string();
        t.note_edit();
        t.save(&Endpoint::default()).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("插进来的"));

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// 识图新块：允许压在对白中间，原有句子一字不改。
    #[test]
    fn ocr_block_overlaps_without_touching_dialogue() {
        let path = temp_subtitle_path("ocr.srt");
        let original = "1\n00:00:01,000 --> 00:00:02,000\n一\n\n2\n00:00:03,000 --> 00:00:04,000\n二\n";
        std::fs::write(&path, original).unwrap();
        let subs = crate::subs::Subtitles::load(&path);
        let mut t = SegTable::from_local_cues(path.clone(), original.to_string(), None, &subs.cues);
        let idx = t.insert_ocr_block(1.5, 2.0).expect("该能加块");
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.rows[0].text, "一");
        assert_eq!(t.rows[2].text, "二");
        let blk = &t.rows[idx];
        assert!((blk.start - 1.5).abs() < 1e-6);
        // 后面那句从 3.0 开始：新块截到那里，不压住它
        assert!((blk.end - 3.0).abs() < 1e-6);
        // 本地 ASS 走源行号回写：新块没有源行号
        assert_eq!(t.local_source_lines[idx], None);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// 连续字幕句距只有几十毫秒时，新块不能被截成几毫秒——保持两秒，
    /// 允许和对白重叠（否则播放时一闪就没了）。
    #[test]
    fn ocr_block_keeps_two_seconds_when_next_line_is_close() {
        let path = temp_subtitle_path("tight.srt");
        let original = "1\n00:00:01,000 --> 00:00:02,000\n一\n\n2\n00:00:02,100 --> 00:00:03,000\n二\n";
        std::fs::write(&path, original).unwrap();
        let subs = crate::subs::Subtitles::load(&path);
        let mut t = SegTable::from_local_cues(path.clone(), original.to_string(), None, &subs.cues);
        let idx = t.insert_ocr_block(1.5, 2.0).expect("该能加块");
        assert!((t.rows[idx].end - 3.5).abs() < 1e-6, "不该被下一句截短");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// ASS 回写时跳过没有源行号的新块：原文不动，保存也不报错。
    #[test]
    fn ass_writeback_skips_block_without_source_line() {
        let original = "[Script Info]\nScriptType: v4.00+\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,原句\n";
        let save = LocalSave {
            path: std::path::PathBuf::from("x.ass"),
            original: original.to_string(),
            rows: vec![
                SegRow {
                    start: 1.0,
                    end: 2.0,
                    text: "原句".into(),
                    translation: String::new(),
                },
                SegRow {
                    start: 1.5,
                    end: 3.0,
                    text: "画面上的字".into(),
                    translation: String::new(),
                },
            ],
            source_lines: vec![Some(5), None],
            new_rows: vec![false, false],
        };
        let out = update_ass(original, &save).expect("不该因为新块拒绝保存");
        assert_eq!(out.trim_end(), original.trim_end(), "原文件内容不该被改");
        assert!(!out.contains("画面上的字"), "新块不进 ASS 文件");
    }

    /// 画面文字轨并进同一个 ASS：独立样式 + Layer 1 + 按识别位置 `\pos`，
    /// 只写译文；再并一次不会堆一摞。
    #[test]
    fn screen_text_track_merges_into_the_same_ass() {
        let original = "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Main,Microsoft YaHei,36\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Main,,0,0,0,,原句\n";
        let notes = vec![
            crate::ocr::Note {
                start: 158.08,
                end: 160.60,
                text: "木曽アキラ".into(),
                translation: "木曾明".into(),
                x: 0.5,
                y: 0.7,
                w: 0.25,
                h: 0.04,
            },
            // 还没译出来的不写：原文只是中间产物
            crate::ocr::Note {
                start: 167.3,
                end: 167.65,
                text: "伊集院ナ才下".into(),
                translation: String::new(),
                x: 0.4,
                y: 0.6,
                w: 0.2,
                h: 0.04,
            },
        ];
        let (out, wrote) = merge_notes_into_ass(original, &notes);
        assert_eq!(wrote, 1, "只写有译文的那条");
        assert!(out.contains("Dialogue: 0,0:00:01.00,0:00:02.00,Main,,0,0,0,,原句"), "对白不动");
        assert!(
            out.contains("Dialogue: 1,0:02:38.08,0:02:40.60,ScreenText,,0,0,0,,{\\an5\\pos(960,756)"),
            "位置要按 PlayRes 换算：{out}"
        );
        assert!(out.contains("木曾明"), "只写译文");
        assert!(!out.contains("伊集院"), "没译文的不写");
        assert!(out.contains("Style: ScreenText,Microsoft YaHei"), "样式跟着原文件的字体");

        // 往并过的文件里再并一次：旧的一轨先清掉，不会堆一摞
        let (again, wrote_again) = merge_notes_into_ass(&out, &notes);
        assert_eq!(wrote_again, 1);
        assert_eq!(
            again.matches("木曾明").count(),
            1,
            "重复并入不该堆出第二条：{again}"
        );
    }

    /// 导出：画面文字轨跟着写进同一份文件；SRT 带不了位置，一条都不写。
    #[test]
    fn export_carries_the_screen_text_track_in_one_file() {
        let dir = std::env::temp_dir().join(format!("subtrans_export_notes_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Main,Microsoft YaHei,36\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Main,,0,0,0,,原句\n";
        let src = dir.join("src.ass");
        std::fs::write(&src, original).unwrap();
        let subs = crate::subs::Subtitles::load(&src);
        let t = SegTable::from_local_cues(src.clone(), original.to_string(), None, &subs.cues);
        let notes = vec![crate::ocr::Note {
            start: 1.0,
            end: 2.0,
            text: "招牌".into(),
            translation: "招牌译文".into(),
            x: 0.5,
            y: 0.5,
            w: 0.2,
            h: 0.05,
        }];

        let ass = dir.join("out.ass");
        assert_eq!(t.export_to(&ass, &notes).unwrap(), 1);
        let text = std::fs::read_to_string(&ass).unwrap();
        assert!(text.contains("原句"), "对白要在");
        assert!(text.contains("招牌译文"), "画面文字轨要在同一个文件里");

        let srt = dir.join("out.srt");
        assert_eq!(t.export_to(&srt, &notes).unwrap(), 0, "SRT 带不了位置");
        let _ = std::fs::remove_dir_all(&dir);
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