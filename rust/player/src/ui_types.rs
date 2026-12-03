//! UI 的输入输出类型：状态从 main 传进来，交互动作再返回去。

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
    /// 每句字幕的起点（秒），用来在进度条上画刻度
    pub tick_positions: Vec<f64>,
    /// 右下角浮层提示
    pub toast: Option<String>,
    /// 工作台联动状态（独立播放时为空）
    pub workbench_status: Option<String>,
    /// 转录/翻译进度 0.0~1.0（没有任务在跑时为空）
    pub workbench_progress: Option<f32>,
    /// 阶段文案，例如「转录中 80/128」
    pub workbench_stage: String,
    /// 有没有可显示的字幕表（挂着工作台任务才有）
    pub has_table: bool,
    /// 字幕表展开着吗
    pub show_table: bool,
    /// 当前字幕样式（后端下发，面板上拖的就是它）
    pub sub_style: crate::style::SubStyle,
    /// 样式面板展开着吗
    pub style_open: bool,
    /// 画面（render API 模式）
    pub video: Option<VideoImage>,
    /// 当前媒体没有视频轨：视频区改成「字幕舞台」，铺不了画面
    pub audio_only: bool,
    /// 这一刻该显示的那一句（没有就空着）
    pub caption: Option<Caption>,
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
    /// 新建转录任务（弹文件选择框）
    NewJob,
    /// 展开/收起字幕表
    ToggleTable,
    /// 提交翻译（目标语言）
    TranslateJob(String),
    /// 把当前字幕存到源文件同目录
    SaveToMedia,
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
}
