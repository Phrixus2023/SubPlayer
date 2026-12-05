//! UI 的输入输出类型：状态从 main 传进来，交互动作再返回去。

/// 字幕编辑方案。方案 1 是右侧字幕表；方案 2 是时间线 + 画面字幕编辑。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubtitleEditMode {
    #[default]
    Off,
    Table,
    Timeline,
}

impl SubtitleEditMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭编辑",
            Self::Table => "方案1 · 字幕表",
            Self::Timeline => "方案2 · 时间线字幕",
        }
    }

    /// 顶栏分段按钮上的短名字：不带解释，省横向空间
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Off => "关",
            Self::Table => "方案1",
            Self::Timeline => "方案2",
        }
    }
}

/// 画面纹理（render API 模式才有；老路子画面是独立子窗口）
#[derive(Clone, Copy)]
pub struct VideoImage {
    pub texture_id: egui::TextureId,
}

/// 画面中央要显示的当前这一句
///
/// 只有「没有视频轨」时才用得上：ASS 是画在视频帧上的，纯音频没有帧，
/// libass 什么都不显示，字幕得由 egui 自己画。
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Caption {
    /// 主行（原文）
    pub main: String,
    /// 副行（译文），没翻译时是空串
    pub sub: String,
}

/// 这一帧要画的东西
pub struct UiState {
    pub media_name: String,
    pub engine_desc: String,
    pub subtitle_cues: usize,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub paused: bool,
    pub fullscreen: bool,
    pub show_playlist: bool,
    /// 播放列表：文件名 + 是否当前
    pub playlist: Vec<(String, bool)>,
    /// 播放列表每一项的字幕文件名
    pub playlist_subs: Vec<Option<String>>,
    /// 播放列表每项的本机绝对路径，用于直接新建转录。
    pub playlist_paths: Vec<String>,
    /// 每句字幕的区间（媒体时间，秒），用来在进度条上画色块。
    ///
    /// 用区间而不是起点：只有起点看不出「这句多长、两句之间空了多久」，
    /// 而对校对来说，句长和空隙比「有多少句」有用得多。
    pub cue_spans: Vec<(f64, f64)>,
    /// 右下角浮层提示
    pub toast: Option<String>,
    /// 工作台联动状态（独立播放时为空）
    pub workbench_status: Option<String>,
    /// 当前绑定的任务 id，任务中心据此标记“当前”。
    pub workbench_job: Option<String>,
    /// 转录/翻译进度 0.0~1.0（没有任务在跑时为空）
    pub workbench_progress: Option<f32>,
    /// 阶段文案，例如「转录中 80/128」
    pub workbench_stage: String,
    /// 有没有可显示的字幕表（工作台任务或已载入的本地字幕）
    pub has_table: bool,
    /// 字幕表是否来自独立本地文件；本地模式不调用任务保存/翻译接口。
    pub local_table: bool,
    /// 本次运行是否已有可在资源管理器中定位的导出文件。
    pub can_reveal_export: bool,
    /// 当前字幕编辑方案（工作台和本地字幕都可用）
    pub edit_mode: SubtitleEditMode,
    /// 方案 2：时间线上选中的字幕区间（媒体时间，秒）
    pub timeline_cue: Option<(f64, f64)>,
    /// 方案 2：画面里的字幕正处于「可打字」状态吗
    pub caption_editing: bool,
    /// 当前字幕样式（后端下发，面板上拖的就是它）
    pub sub_style: crate::style::SubStyle,
    /// 样式面板展开着吗
    pub style_open: bool,
    /// 模型面板展开着吗
    pub models_open: bool,
    /// 当前可用权重清单（没展开、没拉到就是 None）
    pub models: Option<crate::models::Catalog>,
    /// 画面（render API 模式）
    pub video: Option<VideoImage>,
    /// 当前媒体没有视频轨：视频区改成「字幕舞台」，铺不了画面
    pub audio_only: bool,
    /// 当前视频的显示宽高比；本地视频、工作台视频和直播共用它做等比居中。
    pub video_aspect: Option<f32>,
    /// 这一刻该显示的那一句（没有就空着）
    pub caption: Option<Caption>,
    /// 正在看的抖音直播（None = 普通媒体）。
    ///
    /// 直播没有时长、没法拖、也没字幕，进度条和倍速都要跟着换样子，
    /// 所以这个字段不是「顺带显示个标题」，而是切换整个播放态。
    pub live_title: Option<String>,
    /// 直播地址条展开着吗
    pub live_open: bool,
    /// 地址条里的输入内容（每帧拷进 UI，改过再通过动作送回来）
    pub live_input: String,
    /// 正在解析地址（后台请求中）
    pub live_busy: bool,
    /// 地址条下面的提示：解析进度或失败原因
    pub live_msg: String,
    /// 刚展开地址条，要把光标放进输入框
    pub live_focus: bool,
}

/// UI 上要响应的事件
pub enum UiAction {
    TogglePlay,
    /// 跳到某个绝对位置（秒）；普通点击/字幕行定位
    Seek(f64),
    /// 正在拖动进度条：允许节流和关键帧快速定位
    SeekPreview(f64),
    /// 拖动结束：无条件精确落到最终位置
    SeekFinal(f64),
    SetVolume(f64),
    ToggleMute,
    /// 直接选择播放速度（倍）
    SetSpeed(f64),
    ToggleFullscreen,
    TogglePlaylist,
    /// 播放列表里点第几项
    PlayIndex(usize),
    /// 打开系统文件框，添加一个或多个媒体到队列
    AddPlaylist,
    /// 从队列移除第几项（不删除磁盘文件、不停止播放）
    RemovePlaylist(usize),
    /// 上移（-1）或下移（+1）第几项
    MovePlaylist { index: usize, direction: i32 },
    /// 打开任务中心并进入新建转录表单
    NewJob,
    /// 展开/收起任务中心
    ToggleJobs,
    /// 刷新历史任务列表
    RefreshJobs,
    /// 打开/绑定一个历史任务
    OpenJob(String),
    /// 关闭当前任务绑定，回到本地播放（不删除任务）
    CloseJob,
    /// 取消/继续/翻译任务；翻译会先打开并绑定任务。
    JobAction { job_id: String, action: String },
    /// 任务中心搜索/筛选/表单等状态由 UI 直接修改，无需动作。
    /// 选择本机文件作为新建任务输入。
    PickJobFiles,
    /// 直接为指定本机绝对路径创建转录任务。
    TranscribePath(String),
    /// 移除新建表单中的某个待转录路径。
    RemoveJobPath(usize),
    /// 提交新建转录批次。
    SubmitNewJobs,
    /// 切换字幕编辑方案
    SetEditMode(SubtitleEditMode),
    /// 为当前本地媒体选择并载入字幕文件
    LoadLocalSubtitle,
    /// 时间线上选中某句字幕并定位
    EditCue(usize),
    /// 提交翻译（目标语言）
    TranslateJob(String),
    /// 把当前编辑写回任务 segments（不是导出到同目录）。
    RetrySave,
    /// 把当前字幕存到源文件同目录
    SaveToMedia,
    /// 选择本机目标文件并导出当前字幕。
    ExportAs,
    /// 在系统资源管理器中选中最近一次导出的文件。
    RevealLastExport,
    /// 整体调整任务字幕偏移（秒）；0 为重置。
    SetSubtitleOffset(f64),
    /// 存盘格式 / 内容类型换了（记住这一项，下次启动还用同一个）
    ExportChoice { fmt: String, kind: String },
    /// 丢掉本地改动，重新从后端载入整表
    ReloadTable,
    /// 弹一条右下角提示（表格里的批量操作没法直接碰 main 的 toast）
    Toast(String),
    /// 展开/收起字幕样式面板
    ToggleStyle,
    /// 样式被拖过了（整份带回来，main 负责防抖推给后端）
    SetSubStyle(Box<crate::style::SubStyle>),
    /// 把第 i 句的时间轴挪 delta 秒（±0.1）
    NudgeCue(usize, f64),
    /// 展开/收起模型面板
    ToggleModels,
    /// 切换识别/翻译权重（只发要改的那一栏）
    PickModel { kind: crate::models::Kind, key: String },
    /// 地址条：输入框内容变了
    LiveInput(String),
    /// 地址条：按「开始观看」或回车
    LiveSubmit(String),
    /// 地址条：收起来
    LiveCancel,
    /// 光标已经放进地址条了（下一帧不用再抢焦点）
    LiveFocused,
    /// 停止直播，回到「没有媒体」的状态
    LiveStop,
}
