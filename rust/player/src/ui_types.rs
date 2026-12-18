//! UI 的输入输出类型：状态从 main 传进来，交互动作再返回去。

/// 字幕编辑方案。方案 1 是右侧字幕表；方案 2 是时间线 + 画面字幕编辑。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubtitleEditMode {
    #[default]
    Off,
    Table,
    Timeline,
}

/// 设置页。
///
/// 界面由画面左上角的原生浮窗画（settings_float.rs），这里只是主线程的状态标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsPage {
    #[default]
    Menu,
    /// 字幕的二级菜单：关闭 / 字幕方案 1 / 字幕方案 2 / 字幕样式
    SubtitleMenu,
    /// 字幕样式（四个滑杆那一页）
    Subtitle,
    /// 界面语言（左边语言清单，右边主菜单）
    Language,
    /// 关于：版本 / 内核 / 模型 / 代码库
    About,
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

/// 播放列表卡片上的任务状态：这条媒体已经有转录任务时显示。
///
/// 任务中心那张卡的状态信息全搬到了这里——合并之后用户只在列表里看任务，
/// 所以状态、阶段、进度、错误、产物、元信息、可执行的操作都要带过来。
#[derive(Clone, Debug, PartialEq)]
pub struct PlaylistTask {
    /// 任务 id，取消/继续这类操作要用
    pub job_id: String,
    /// 后端原始状态：pending / running / transcribed / translating / done / error …
    pub status: String,
    /// 本地化后的状态名，画在胶囊里
    pub label: String,
    /// 阶段文案，例如「转录中 80/128」；空串不画
    pub stage: String,
    /// 0.0~1.0，仅进行中的任务画进度条
    pub progress: f32,
    /// 任务还活着（等待中 / 转录中 / 翻译中）
    pub active: bool,
    /// 失败态单独上色
    pub failed: bool,
    /// 可以「继续转录」
    pub resumable: bool,
    /// 这个任务正在执行取消/继续，按钮先灰掉
    pub busy: bool,
    /// 失败原因；空串不画
    pub error: String,
    /// 已保存产物文件名（空串 = 还没落盘）
    pub saved_name: String,
    /// 产物的完整路径，悬停用
    pub saved_path: String,
    /// 辅助信息：id · 句数 · 时长 · 创建时间
    pub meta: String,
}

/// 这一帧要画的东西
pub struct UiState {
    pub media_name: String,
    pub subtitle_cues: usize,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub paused: bool,
    pub fullscreen: bool,
    /// 窗口是否置顶（置顶按钮点亮的依据）
    ///
    /// 顶栏的置顶按钮已经收进设置菜单里，egui 侧暂时没人读它；
    /// 留着是因为 main 仍按它决定 `SetWindowPos(HWND_TOPMOST)` 的状态显示。
    #[allow(dead_code)]
    pub always_on_top: bool,
    pub show_playlist: bool,
    /// 当前有没有打开媒体（空窗口要画 logo + 提示，别去画音频舞台）
    pub has_media: bool,
    /// 启动后还没打开任何媒体时，画面中央那块 logo（解不出就是 None）
    pub logo: Option<egui::TextureId>,
    /// 播放列表侧栏的标签页：0 视频 / 1 直播 / 2 音频
    pub playlist_tab: usize,
    /// 直播列表：地址 + 名字 + 开播状态 + 自动录制开关
    /// （持久化在 session_dir() 下的 live.txt，跟只存本次运行的 live_history 不同）
    pub live_entries: Vec<crate::live_list::LiveEntry>,
    /// 正在看的那场直播在列表里的地址（直播列表高亮那一行用）；没在看直播是 None
    pub live_current: Option<String>,
    /// 直播 / 电视 / 广播页签停在哪一个：0 直播 / 1 电视 / 2 广播
    pub live_tab: u8,
    /// 正在看的直播这一路上的拉流速度（字节/秒）；不在直播时是 0
    pub live_bps: f64,
    /// 当前页签的频道表：(分组, 名称, 地址)；「直播」页签时为空
    pub live_presets: Vec<(String, String, String)>,
    /// 播放列表：文件名 + 是否当前
    pub playlist: Vec<(String, bool)>,
    /// 播放列表每一项的字幕文件名
    pub playlist_subs: Vec<Option<String>>,
    /// 播放列表每一项对应的转录任务（按源文件路径匹配）；没有任务时是 None。
    pub playlist_tasks: Vec<Option<PlaylistTask>>,
    /// 正在被拖着排序的那一项（按播放列表下标）；没在拖是 None
    pub playlist_drag: Option<usize>,
    /// 转录设置框开着吗（播放列表右键「转录」弹出的模态浮层）
    pub transcribe_open: bool,
    /// 每句字幕的区间（媒体时间，秒），用来在进度条上画色块。
    ///
    /// 用区间而不是起点：只有起点看不出「这句多长、两句之间空了多久」，
    /// 而对校对来说，句长和空隙比「有多少句」有用得多。
    pub cue_spans: Vec<(f64, f64)>,
    /// 每句字幕的原文，和 `cue_spans` 一一对应（下标相同）。
    ///
    /// 时间轴上的块够宽时直接把原文画在块里，校对时不用点开就能认出是哪一句；
    /// 悬停信息牌也靠它把整句带出来。
    pub cue_texts: Vec<String>,
    /// 方案 2 时间轴的可见窗口：(起点秒, 时长秒)。
    ///
    /// 时长为 0 或超过总时长都算「全片」——这样默认不必知道 duration 就能画。
    pub timeline_view: (f64, f64),
    /// 方案 2 时间轴下方的音频波形（后端算好的峰值，没有音轨时为空）
    pub waveform: Option<std::sync::Arc<crate::waveform::Waveform>>,
    /// 右下角浮层提示
    pub toast: Option<String>,
    /// 工作台联动状态（独立播放时为空）
    pub workbench_status: Option<String>,
    /// 翻译目标语言清单（code, 展示名），后端 `/api/status` 下发；空时界面用兜底几种
    pub languages: Vec<(String, String)>,
    /// 转录/翻译进度 0.0~1.0（没有任务在跑时为空）
    pub workbench_progress: Option<f32>,
    /// 本地字幕翻译进度（已翻句数 / 总句数），没有在翻时为空
    pub translate_progress: Option<(usize, usize)>,
    /// 阶段文案，例如「转录中 80/128」
    pub workbench_stage: String,
    /// 有没有可显示的字幕表（工作台任务或已载入的本地字幕）
    pub has_table: bool,
    /// 字幕表是否来自独立本地文件；本地模式不调用任务保存/翻译接口。
    /// 顶栏已不再用它标「本地字幕」（有表一律报「字幕」），字段留着
    /// 是因为主线程还要按它区分保存/翻译走哪条接口。
    #[allow(dead_code)]
    pub local_table: bool,
    /// 当前字幕编辑方案（工作台和本地字幕都可用）
    pub edit_mode: SubtitleEditMode,
    /// 方案 2：时间线上选中的字幕区间（媒体时间，秒）
    pub timeline_cue: Option<(f64, f64)>,
    /// 方案 2：画面里的字幕正处于「可打字」状态吗
    pub caption_editing: bool,
    /// 当前字幕样式（后端下发，设置里拖的就是它）
    pub sub_style: crate::style::SubStyle,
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
    /// 现在听的是广播（纯音频频道）：画面区画频谱/调频盘，而不是「纯音频」空提示
    pub live_radio: bool,
    /// 广播的实时响度（0~1）：频谱条的幅度按它走，0 = 没在播/还没量到
    pub live_level: f32,
    /// 最新一段真实波形（64 列包络，来自后端解码的 PCM），空 = 还没量到
    pub live_wave: Vec<f32>,
    /// 频谱柱的跨帧平滑值（46 根，主线程按起音/落音逐帧逼近 live_wave）
    pub radio_bars: Vec<f32>,
    /// 每根柱子的峰值帽（慢落，像电平表的 peak hold）
    pub radio_peaks: Vec<f32>,
    /// 画面识图正在跑（按钮显示「识别中…」，防止连点）
    pub ocr_busy: bool,
    /// 全片识图进度：(已扫格数, 总格数)。None 就是没在扫
    pub ocr_scan: Option<(usize, usize)>,
    /// 识图认出的多行文本（文本, 置信度），等着用户点一行
    pub ocr_lines: Option<Vec<(String, f32)>>,
    /// 「画面文字」轨的全部记录：(起, 止, 认出的原文, 译文)
    ///
    /// 独立一轨，不进对白表：字幕表抽屉里有个切换能单独看它、改译文、删条。
    pub ocr_notes: Vec<(f64, f64, String, String)>,
    /// 字幕表抽屉当前看的是「画面文字」轨（true）还是对白表（false）
    pub notes_tab: bool,
    // ---- ACE Music：音乐生成 ----
    /// 主画面现在是音乐生成视图（视频区让位给它）
    pub music_view: bool,
    pub music_installed: bool,
    pub music_running: bool,
    pub music_weights: bool,
    /// 引擎状态一句话（未安装 / 服务未启动 / 加载中 / 就绪）
    pub music_line: String,
    /// 本地曲库（按时间倒序）
    pub music_songs: Vec<crate::music::Song>,
    /// 生成视图里当前看的是哪一首（下标进 `music_songs`）
    pub music_sel: Option<usize>,
    /// 生成中的阶段文案，如「生成音乐 · 0:32」
    pub music_stage: String,
    /// 当前这首的生成进度 0~1（不知道总长时为空，只画已生成秒数）
    pub music_progress: Option<f32>,
    /// 当前这首已生成 / 成品秒数
    pub music_secs: f64,
    /// 提交后正在等第一帧 / 取音频中（按钮先灰掉）
    pub music_busy: bool,
    /// 没装引擎时的安装提示
    pub music_hint: String,
    /// 正在改某一首的名字（改名输入框在选中那首的卡片里）
    pub music_rename_on: bool,
    /// 选中那首的封面（服务端画的渐变图），拿不到就不画
    pub music_cover: Option<egui::TextureHandle>,
    /// 选中那首的 ABC 谱（歌 id, 文本）；`None` = 没打开或没谱
    pub music_score: Option<(String, String)>,
    /// 乐谱视图看的是 ABC 源码（true）还是画好的五线谱（false）
    pub music_score_tab: bool,
    /// 谱面用白纸（true）还是跟深色主题（false）
    pub music_score_paper: bool,
    /// 播放器当前加载的媒体就是选中那首歌（或它的某条分轨）（音乐栏据此决定时间码和按钮状态）
    pub music_playing: bool,
    /// 正在播的是选中那首歌的哪条分轨（中文名，如「人声」）；播的是整首歌时为空
    pub music_stem: String,
    /// 选中这首歌正在播的是哪一条：""（没在播这首歌）/ "master"（整曲）/ 分轨 id
    pub music_active_track: String,
    /// 多选独奏：选中的分轨 id（可多条叠加播放）；空 = 整曲
    pub music_solo: Vec<String>,
    /// 这首歌的音频已经播到结尾（没在播了）：底栏显示 ▶，再按播放从头开始
    pub music_ended: bool,
    /// 选中这首歌有多轨（分过轨）：标题栏才显示「生成 / 多轨」切换
    pub music_tracks_ready: bool,
    /// 中央视图现在是选中这首歌的多轨视图（否则是生成表单 / 乐谱）
    pub music_tracks: bool,
    /// 多轨视图里的波形：按文件路径对齐（整曲 + 各分轨），没算好是 None
    pub music_track_waves: Vec<(String, Option<std::sync::Arc<crate::waveform::Waveform>>)>,
    /// 一首放完怎么接（音乐栏右侧那个小按钮）
    pub music_repeat: MusicRepeat,
}

/// 音乐播完一首之后的接法
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MusicRepeat {
    /// 顺序：接下一首，到最后一首就停
    #[default]
    Off,
    /// 单曲循环
    One,
    /// 列表循环：接下一首，最后一首接回第一首
    All,
}

/// UI 上要响应的事件
#[derive(Clone)]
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
    /// 点开播放倍速菜单；`at` 是按钮的右上角（egui 点）。
    /// 菜单是原生浮窗，由 main 照着这个锚点往上弹。
    ///
    /// `btn` 是按钮自己的矩形：菜单开着时再点这个位置要算「点的是按钮」，
    /// 不能当成点了外面（否则一按就先关，松手又被重新打开）。
    ToggleSpeedMenu { at: egui::Pos2, btn: egui::Rect },
    ToggleFullscreen,
    /// 窗口置顶开关（始终在最前）
    ToggleAlwaysOnTop,
    /// 网络中转开关：本机是否替 Yao 网络当中转（写偏好 + 重启宿主）
    ToggleRelay,
    /// 展开/收起设置抽屉
    ToggleSettings,
    /// 记住设置按钮右边缘（窗口逻辑点），菜单贴着它挂
    SettingsAnchor(f32),
    /// 界面语言：`auto` 或语言 code
    SetUiLang(String),
    /// 打开帮助文档
    OpenHelp,
    /// 设置抽屉翻页（菜单 → 字幕 / 模型）
    SetSettingsPage(SettingsPage),
    TogglePlaylist,
    /// 播放列表侧栏切标签页：0 视频 / 1 直播 / 2 音频
    SetPlaylistTab(usize),
    /// 播放历史里的某个直播地址
    PlayLive(String),
    /// 电视 / 广播页签里点了某个频道：直接打开看，名字带过去当标题（不进直播列表）
    PlayLiveNamed(String, String),
    /// 直播页里换页签：0 直播 / 1 电视 / 2 广播
    LiveTab(u8),
    /// 直播列表条目被右键：请求弹「录制 / 删除」小菜单
    LiveMenu { index: usize, at: egui::Pos2 },
    /// 打开第 i 条的录制面板（直播列表右键「录制…」）
    LiveRecordPanel(usize),
    /// 从直播列表里删掉第 i 条
    LiveDelete(usize),
    /// 展开直播地址条（侧栏「直播」页的添加入口）
    LiveOpen,
    /// 播放列表里点第几项
    PlayIndex(usize),
    /// 从队列移除第几项（不删除磁盘文件、不停止播放）
    RemovePlaylist(usize),
    /// 播放列表条目被右键：在指针处弹「新建转录 / 移除」小菜单
    PlaylistMenu { index: usize, at: egui::Pos2 },
    /// 为指定本机文件打开「新建转录」表单（播放列表右键入口）。
    /// 只填表单、不立刻创建——源语言、引擎这些还得让人看一眼再提交。
    NewJobFor(String),
    /// 收起转录设置框（取消按钮 / 点遮罩）
    CloseNewJob,
    /// 在当前音频/视频分组内移动到相邻项（使用完整列表下标）。
    // 这几个动作目前还没接上（拖动排序和识图标注的落点在别的路径上），
    // 先留着，别让人以为是被误删的
    #[allow(dead_code)]
    MovePlaylist { from: usize, to: usize },
    /// 在卡片上按下：开始拖动排序（记住抓的是哪一项）
    PlaylistGrab(usize),
    /// 拖动中指针落到另一张卡：把 from 挪到 to（拖动时实时换位）
    PlaylistDrop { from: usize, to: usize },
    /// 松手 / 拖出列表：结束这次拖动
    PlaylistDragEnd,
    /// 打开/绑定一个历史任务
    OpenJob(String),
    /// 关闭当前任务绑定，回到本地播放（不删除任务）
    CloseJob,
    /// 取消/继续/翻译任务；翻译会先打开并绑定任务。
    JobAction { job_id: String, action: String },
    /// 提交新建转录批次。
    SubmitNewJobs,
    /// 切换字幕编辑方案
    SetEditMode(SubtitleEditMode),
    /// 画面字幕只显示其中一种语言：bilingual / source / target
    SetSubDisplay(String),
    /// 画面字幕总开关：关掉时画面上不出字幕（表、编辑、导出都不受影响）
    SetSubVisible(bool),
    /// 整表原文与译文对调（表头两列之间的 ⇄ 按钮）
    SwapCueColumns,
    /// 为当前本地媒体选择并载入字幕文件
    LoadLocalSubtitle,
    /// 时间线上选中某句字幕并定位
    EditCue(usize),
    /// 时间轴上拖字幕块：给出新的起止（秒，绝对时间）。
    /// 夹紧（不越过邻居、最小时长）在 table 里做，这里只是"想把它放哪"。
    SetCueSpan { index: usize, start: f64, end: f64 },
    /// 时间轴上右键：请求弹出「新建 / 拆分 / 删除」小菜单。
    /// `at` 是 egui 点坐标（转成屏幕坐标后摆浮窗），`row` 是按下位置覆盖的那一句。
    OpenTimelineMenu {
        at: egui::Pos2,
        time: f64,
        row: Option<usize>,
    },
    /// 在时间轴的这个时间点补一个空字幕块
    NewCueAt(f64),
    /// 把第 i 块从中间拆成两块
    SplitCue(usize),
    /// 删掉第 i 块
    DeleteCue(usize),
    /// 字幕表多选后一次删掉这几句（行号按升序/任意顺序均可，表内会去重）
    DeleteCues(Vec<usize>),
    /// 时间轴缩放/平移后的可见窗口（起点秒, 时长秒）。
    /// UI 只管算「用户想看到哪一段」，夹紧和持久化由 main 做。
    TimelineView { start: f64, span: f64 },
    /// 自绘标题栏：最小化到任务栏
    Minimize,
    /// 自绘标题栏：最大化 / 还原
    ToggleMaximize,
    /// 自绘标题栏：关窗口（走 prepare_exit，先保存位置和样式）
    RequestExit,
    /// 提交翻译（目标语言）
    TranslateJob(String),
    /// 把当前编辑写回任务 segments（不是导出到同目录）。
    RetrySave,
    /// 撤销上一步整表改动（Ctrl+Z）
    Undo,
    /// 选择本机目标文件并导出当前字幕。
    ExportAs,
    /// 整体调整任务字幕偏移（秒）；0 为重置。
    SetSubtitleOffset(f64),
    /// 弹一条右下角提示（表格里的批量操作没法直接碰 main 的 toast）
    Toast(String),
    /// 术语表：丢掉编辑内容，重新从文件读（写盘由面板自己完成）
    ReloadGlossary,
    /// 字幕行右键：只重译这一句（写回译文列）
    TranslateCue(usize),
    /// 字幕行多选后右键：把选中的这几句一起重新翻译
    TranslateCues(Vec<usize>),
    /// 样式被拖过了（整份带回来，main 负责防抖推给后端）
    SetSubStyle(Box<crate::style::SubStyle>),
    /// 把第 i 句的时间轴挪 delta 秒（±0.1）
    NudgeCue(usize, f64),
    /// 展开/收起模型面板
    OpenModels,
    /// 抓当前这一帧认字（手动触发一次，结果插到当前时间点）
    OcrFrame,
    /// 从头到尾自动扫一遍：每 2 秒一格，边扫边落进「画面文字」轨
    OcrScan,
    /// 停掉正在跑的全片识图
    OcrScanStop,
    /// 从识图结果里选第 i 行；i 按「从上到下」排
    OcrUse(usize),
    /// 关掉识图结果的选择框
    OcrClose,
    /// 拖动画面文字：给出新的中心位置（视频区内比例 0~1）
    #[allow(dead_code)]
    OcrNoteMove { index: usize, x: f32, y: f32 },
    /// 画面文字松手：把位置落盘
    #[allow(dead_code)]
    OcrNotePlace,
    /// 右键删掉这一条画面文字
    OcrNoteRemove(usize),
    /// 表里改了某一条画面文字的译文
    OcrNoteTranslation { index: usize, text: String },
    /// 表里改了某一条画面文字的原文（OCR 认错时改）
    OcrNoteSource { index: usize, text: String },
    /// 一次把这轨里还没译文的条目翻完
    TranslateOcrNotes,
    /// 表里点某一条画面文字的时间：跳过去看一眼
    OcrNoteSeek(usize),
    /// 点结尾那把手的「跳到结尾」（落在 end 上看不到这条，所以提前一点）
    OcrNoteSeekEnd(usize),
    /// 拖把手改这一条的起止时间（秒）
    OcrNoteTime { index: usize, start: f64, end: f64 },
    /// 字幕表抽屉在「对白表 / 画面文字轨」之间切换
    ToggleNotesTab,
    /// 停止直播，回到「没有媒体」的状态
    LiveStop,
    // ---- ACE Music ----
    /// 播放列表「音乐」页点了第 i 首：主画面切到音乐生成视图
    OpenMusic(usize),
    /// 点「音乐」页签本身：直接进生成视图，不改变已选的歌和表单
    OpenMusicView,
    /// 打开空白的生成视图（新写一首）
    NewMusic,
    /// 按当前表单提交生成
    MusicGenerate,
    /// 起 / 停 ACE Music 旁挂服务（true = 启动）
    MusicService(bool),
    /// 用播放器本体播第 i 首（mp3 走音频舞台）
    MusicPlay(usize),
    /// 一定切回整曲播：正在试听分轨时点「整曲」/「播放整曲」/双击卡片走这条
    MusicPlayMaster(usize),
    /// 多选独奏：切换第 i 首的某条轨（"master" = 清空独奏回整曲；分轨 id = 勾选/取消勾选）
    MusicSoloToggle(usize, String),
    /// 把第 i 首拆成 6 条分轨（BS-RoFormer-SW，后台跑）
    MusicSeparate(usize),
    /// 打开第 i 首的多轨视图（把整首歌当成一个项目：整曲 + 6 条分轨）
    MusicTracksOpen(usize),
    /// 关掉多轨视图，回到生成表单
    MusicTracksClose,
    /// 切换循环方式：顺序 → 单曲 → 列表
    MusicRepeatCycle,
    /// 从本地曲库删第 i 首
    MusicDelete(usize),
    /// 用 ffmpeg 把第 i 首转成指定格式（"wav" / "flac"）
    MusicExport(usize, String),
    /// 在资源管理器里选中第 i 首
    MusicReveal(usize),
    /// 开始改第 i 首的名字
    MusicRenameStart(usize),
    /// 改名存下来
    MusicRenameCommit,
    /// 改名放弃
    MusicRenameCancel,
    /// 打开第 i 首的乐谱（向后端取 ABC 文本）
    MusicScoreOpen(usize),
    /// 关掉乐谱视图，回到生成表单
    MusicScoreClose,
    /// 把谱另存成 .abc
    MusicScoreSave(usize),
    /// 乐谱视图切「画好的谱面 / ABC 源码」（true = 源码）
    MusicScoreTab(bool),
    /// 谱面换纸（true = 白底黑字，false = 深色）
    MusicScorePaper(bool),
}
