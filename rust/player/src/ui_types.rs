//! UI 的输入输出类型：状态从 main 传进来，交互动作再返回去。

/// 画面纹理（render API 模式才有；老路子画面是独立子窗口）
#[derive(Clone, Copy)]
pub struct VideoImage {
    pub texture_id: egui::TextureId,
}

/// 悬浮在画面上的 HUD（鼠标移到画面上才出现）
#[derive(Clone, Copy)]
pub struct HudState {
    /// 要不要显示
    pub visible: bool,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub paused: bool,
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
    pub paused: bool,
    pub fullscreen: bool,
    pub show_playlist: bool,
    /// 当前字幕行（没有字幕时为空）
    pub current_line: Option<String>,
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
    /// 画面（render API 模式）
    pub video: Option<VideoImage>,
    /// 悬浮 HUD
    pub hud: Option<HudState>,
}

/// UI 上要响应的事件
pub enum UiAction {
    TogglePlay,
    /// 跳到某个绝对位置（秒）
    Seek(f64),
    SetVolume(f64),
    ToggleMute,
    ToggleFullscreen,
    TogglePlaylist,
    /// 播放列表里点第几项
    PlayIndex(usize),
}
