# 任务转交清单

> **给接手的一方**：读完这一份就能直接干活，不用翻历史对话。
> 快照时间：2026-12-04 · 分支 `main` · M21–M22 已提交于 `2a780fa` · M23 与「播放器唯一工作台」迁移已提交
> 项目路径：`D:\Work\OpenCodeProject\subtrans`
>
> **2026-12-05 当前入口更新**：网页与 Electron 已删除，Rust 播放器是唯一界面和工作台。
> `scripts/start.py` / `start.bat` 改为启动 release（其次 debug）播放器；普通播放器按需托管
> 受支持的启动方式仅绑定 `127.0.0.1` 的 Python 后端，不再打开浏览器。仅网页使用的
> `/api/jobs/{id}/layout`、`/api/jobs/{id}/seek` 跳句信箱和 `web` 播放源也已一并移除，
> 播放器报位置只走 `/api/jobs/{id}/playback`。下文标注为历史里程碑/快照的内容保留当时事实，
> 当前操作以 `README.md` 为准；`work/` 与旧 `uploads/` 用户数据不得删除。

---

## 一、这是什么

**本地语音转录 + 字幕翻译 + 播放工作台**。全程离线，媒体文件不出本机。

主流程分两步，中间隔着人工校对：

1. **① 语音转录** —— 识别模型用时加载，转录完自动卸载 → 人工确认/修改字幕原文
2. **② 字幕翻译** —— 点「提交翻译」才跑，翻完自动卸载 → 译文可再编辑

当前由 **Rust 原生播放器**在同一窗口提供播放、任务中心、字幕表格和翻译导出；Python 只是本机后端。
2026-12-04 之前的网页工作台与 Electron 壳已删除，以下历史描述仅用于理解迁移前的功能和坑。

| 路线 | 技术栈 | 当前状态 |
|---|---|---|
| Rust 桌面播放器 | Rust + egui + libmpv | **唯一界面与工作台**；Windows 为当前主要验证平台 |
| 网页工作台 / Electron | 原生 JS 单页 + Electron 壳 | **已于 2026-12-05 删除**，不再是入口 |

---

## 二、跑到哪了

### 历史网页工作台（功能已迁入原生播放器，源码已删除）

拖入文件 → 转录 → 校对原文 → 翻译 → 校对译文 → 自动保存双语 ASS 到视频同目录。
播放器支持拖放、播放列表、进度条带字幕刻度、字幕偏移校正（±2 秒）、点表格时间跳句、
翻译流式上屏（MSE 逐条收割）、MKV/AVI 自动转 MP4 代理。
表格上方有查找栏：按原文/译文/两者检索，支持正则与区分大小写，↑↓ 逐处跳转、
只看匹配行、替换本条或全部替换（替换留空即删除）。

### Rust 播放器里程碑

| | 内容 | 关键点 |
|---|---|---|
| M0 | 地基 | libmpv 运行时动态加载（libloading），手写 FFI 只碰 `const char*`；引擎藏在 `Engine` trait 后面 |
| M1 | egui 自建界面 | 画面和 UI 共处一个窗口；进度条带字幕刻度 |
| M2 | 与工作台联动 | 字幕热重载（`sub-reload`），内容变了就地替换 |
| M3 | render API + 断点记忆 | 画面画进我们的纹理，外挂 ASS 由 libass 渲染，港片双语样式原样保留 |
| M4 | 工作台 ↔ 播放器双向联动 | 播放器报位置回后端；网页点某句 → 后端下 seek 指令 → 播放器跳过去 |
| M5 | 功能声明 + 被 AI 调用 | 一张能力表派生三种出口：`--describe` / `--control stdio` / `--mcp` |
| M6 | AI 驱动整套工作台 | 工作台侧 9 条命令也接进同一张表，一个 AI 能跑完整条链路 |
| M7 | VTT 解析器 + 进度条可拖动 | 自写 VTT 解析器；拖动进度条的两个 egui 坑都修了 |
| M8 | 退出时不再崩 | 析构顺序修复（见第六节） |
| M9 | 原生工作台入口 | 顶栏「新建转录…」→ 原生文件框（comdlg32 FFI）→ `job_start` 命令 → `POST /api/local`；顶栏底边画转录进度线。拖放仍只做本地播放。无参数启动即开空窗口 |
| M10 | 字幕表（替换网页的核心一块） | 底部抽屉式表格：`show_rows` 虚拟滚动、原文/译文就地编辑、点时间跳句、当前句跟随高亮、停手 800ms 防抖落盘（`POST /api/jobs/{id}/segments`，带 total 乐观锁） |
| M11 | 字幕表里查找 / 批量替换 | `find.rs` 只有字面量匹配（不引 crate，不写正则引擎）；Ctrl+F 开栏、Enter/Shift+Enter 跳、只看匹配（正在编辑的行不消失）、替换本条/全部替换。命中行淡蓝底、当前处左侧 3px 蓝边 |
| M12 | 字幕样式一份真源 | 样式从 `app/subtitles.py:STYLE_DEFAULTS` 单点定义，`GET/PUT /api/subtitle-style` 下发并落盘 `work/subtitle_style.json`；网页播放器去掉自写常量，改为从接口取（样式面板可调主/副行字号、描边、贴底）；ASS 的 ETag 带样式版本号，改完样式 Rust 播放器 2 秒内热重载 |
| M13 | 原生样式滑杆 + 按行微调 | 顶栏「样式」展开四个滑杆（主行/副行/描边/贴底）+ 恢复默认，停手 400ms PUT 回后端；`caps.rs` 加 `subtitle_style` 命令（无参读、有参写），AI 也能调。字幕表每行时间两侧加「−/+」整句平移 0.1 秒、`Alt+←/→` 调选中行；`nudge` 保持时长与起点有序，走原有 800ms 防抖落盘。ASS 的 ETag 补了**内容签名**，改字/改时间都会让播放器热重载（此前只改文本会一直 304） |
| M14 | 纯音频也能看字幕 | `Engine::video_stream()` 读 `track-list` 判有无视频轨（不看 `vid`——那是选项值），连续两次才切换（FileLoaded 瞬间 track-list 可能还空）；无画面时视频区变「字幕舞台」，egui 自绘双语当前句，句子空隙不画东西；`--legacy-video` 下把 mpv 子窗口 `SW_HIDE` 掉 |
| M15 | 时间两端可拖 | 时间列拆成「起点 → 终点」两个 62px 把手，拖动改单端（50pt=1 秒，Shift 精细十倍）；`drag_edge` 只夹紧三条底线：起点不越过上一句起点、不越过自己终点（留 0.05s）、终点不越过下一句终点（允许句间重叠）；拖动每帧只 `note_time_edit` 不重扫查找 |
| M16 | 导出格式扩到六种 | ASS / SRT / VTT / TTML / JSON / Markdown × 原文/译文/双语。`FORMAT_META` 一处定义扩展名/MIME/BOM；VTT 挡 `-->` 与空行、TTML 转义 XML、JSON 不折行不消毒、MD 出审校表格；网页导出改「格式下拉 + 三个内容按钮」 |
| M17 | 播放器也能选存盘格式 | 字幕表头两个下拉（内容 + 格式）挨着「存到同目录」；选择落 `prefs.txt` 下次沿用；`job_save`/`job_export` 命令收 `kind`/`fmt`，认不出的值报错而不是回落 ASS |
| M18 | 音视频拖放与本地状态隔离 | 拖放支持九种音频；本地媒体/字幕成功打开后退出旧工作台绑定，旧轮询/seek/字幕表不再覆盖本地播放；切换前先保存未落盘编辑，保存或打开失败则保留原任务。重复挂载同一任务幂等，不重拉表格冲掉编辑 |
| M19 | 播放速度控制 | 底部速度下拉 0.5–2.0×；`[`/`]` 按档位调整、`0` 回 1×；任意有限值可由 AI `set_speed` 设置，越界钳制、NaN/Infinity 拒绝；速度写 `prefs.txt`，切文件与引擎初始化后重新同步。`state` 返回 `speed` |
| M20 | 播放列表增删排序 | `playlist.rs` 独立队列模型；原生文件框支持多选并入队（不打断播放），每项可上移/下移/移除，拖放立即播放首个新文件并按路径去重。当前项随移动跟随、删除其前置项自动修正索引；删当前项只取消高亮，不停止播放、不删磁盘文件。AI 新增 `playlist/add/remove/move`，`state` 增加 `playlist_index/count`。队列仅本次运行保留 |
| M21 | 播放卡顿治理 | 实测原 FBO 路径 UI 15fps、持续丢帧；mpv `render()` 等待与 swap vsync 串行使帧间隔恶化。改为新帧才渲染、FBO 重建/seek 强制重画、帧截止时间从帧首计算、按显示器 30–120Hz 调度并启用 vsync；`block_for_target_time=false`。默认改用 mpv 直接渲染（`--render-api` 保留实验路径），同段 720p/24fps 测试片从持续丢帧降为 0，`hwdec=d3d11va`。`SUBT_PLAYER_PERF=1` 每 5 秒输出 UI fps/drop/avsync/hwdec。注意：直接渲染的子 HWND 不能被 egui 悬浮覆盖，现有控件均为停靠面板 |
| M22 | 点击/seek 卡顿治理 | 实测两个 UI 线程阻塞源：后端未监听时样式 HTTP 同步等待约 2.1s；seek 繁忙时每帧 5 次 mpv `get_property` 中 `props` 曾达 959ms。样式读写改后台线程 + channel 回传（编辑期间丢弃旧读取、保存串行）；mpv 用 `time-pos/duration/volume/mute/pause/speed` 属性事件维护缓存，UI/AI state 不再每帧同步查询；无窗口模式也泵事件。进度条区分预览/最终定位，预览 120ms 节流 + keyframes，松手 exact 且不丢最后目标；子窗口可见性仅变化时调用。连续 5 次 seek 后无长帧、0 丢帧。M23 已接手处理剩余同步 HTTP |
| M23 | 工作台与字幕表不再卡 UI | 工作台字幕/状态轮询、播放位置上报全部改后台线程 + channel，单请求在途、结果回 UI 线程合并；位置上报限 250ms，避免每帧打后端。字幕表定时刷新、800ms 自动保存同样异步化；编辑版本号防止旧保存响应清掉保存期间的新输入，失败保留 dirty 且只弹一次。切换任务/提交翻译/导出前仅在确有必要时等待保存。修正 `sub_offset` 时间轴：rows 保存 ASR 原始时间，表格显示、点击 seek、当前句、进度条刻度和高亮统一使用 `原始时间 + sub_offset`，并随工作台状态同步偏移 |

### AI 接入的三层模型（**这是这个项目的设计核心，务必理解**）

```
功能声明  = 说明书      --describe 打印 JSON 能力清单
JSON 通道 = 插头        --control stdio，一行一条 NDJSON 命令
MCP      = 接口标准    --mcp，标准 JSON-RPC 2.0（stdio）
```

- **唯一事实源**：`rust/player/src/caps.rs` 里的 `COMMANDS` 表。改一个动作只改这张表，三种出口自动同步。
- **31 条命令**：播放器侧 21 条（`describe` `state` `play` `pause` `toggle` `seek` `set_volume`
  `set_speed` `set_mute` `load_media` `playlist` `playlist_add` `playlist_remove` `playlist_move`
  `load_subtitle` `reload_subtitle` `list_jobs` `set_workbench_job`
  `subtitle_style` `fullscreen` `quit`）+ 工作台侧 10 条（`job_info` `job_segments` `job_translate`
  `job_export` `job_save` `job_offset` `job_cancel` `job_resume` `job_start` `seek_to_cue`）。
- **MCP 宿主放在 Rust 播放器侧**（stdio），**没有**写 Python 侧的 MCP server——零新依赖，符合项目调性。
  工作台侧能力靠播放器已有的手写 HTTP 客户端打后端。
- **命令实现全部落在 `Engine` trait 之后**：界面按的键、AI 发的命令、工作台下发的跳句指令走同一条路。

---

## 三、代码地图

### Rust 播放器 `rust/player/src/`

| 文件 | 行数 | 职责 |
|---|---|---|
| `caps.rs` | 1266 | **能力表 + 分发**（`COMMANDS` / `manifest()` / `tool_json()` / `run()`）。改命令先看这里 |
| `main.rs` | 2416 | `PlayerApp` 状态机、`parse_args`、事件循环、`create_gui`、`teardown()` 析构顺序。启动侧还有：`hide_own_console()`（双击时藏掉独占的控制台）、`report_fatal()`（失败弹窗 + 落 `player-error.log`）、`last_job.txt`（双击续上次任务） |
| `table.rs` | 862 | 字幕表：载入/防抖落盘、查找、**按行微调（`nudge` 整句平移 / `drag_edge` 单端伸缩）**；存盘选项表 `SAVE_FMTS` / `SAVE_KINDS`（与后端 `FORMAT_META` 对应） |
| `prefs.rs` | 178 | 用户偏好（`%APPDATA%\subtrans\prefs.txt`，一行一个 `key=value`）：存盘格式与内容类型 |
| `style.rs` | 194 | 字幕样式：从后端读写 `/api/subtitle-style`（唯一真源在后端） |
| `json.rs` | 477 | 手写迷你 JSON（`Value` / `parse` / `to_json`），**解析前剥 BOM** |
| `engine.rs` | 371 | `Engine` trait + `MpvEngine`。⚠️ 字段声明顺序有讲究，见第六节 |
| `subs.rs` | 445 | 字幕解析：`parse_ass` / `parse_srt` / `parse_vtt`；`cue_at` / `cue_index_at` |
| `positions.rs` | 395 | 断点记忆（`%APPDATA%\subtrans\positions.json`） |
| `workbench.rs` | 392 | 工作台联动（HTTP 用 absolute-form） |
| `ui.rs` | 1777 | egui 界面：顶栏、控制栏、字幕表、查找栏、样式面板、纯音频字幕舞台。只管摆放，**颜色/圆角/间距在 `theme.rs`**。`TOPBAR_H` 40、`CONTROLS_H` 74 都是算出来的（8+8 内边距 + 20 进度条 + 6 间距 + 30 按钮行），加控件要同步改 |
| `theme.rs` | 308 | 主题：调色板、`Visuals`/`Spacing`/`TextStyle`、胶囊标签、次级/主按钮、卡片、1px 分隔线 |
| `http.rs` | 305 | 手写 HTTP 客户端（无 reqwest/tokio），GET/POST/PUT |
| `mpv/` | 557 | FFI 封装：`mod.rs`（动态加载）、`render.rs`（render API）、`ffi.rs` |
| `video.rs` | 115 | 画面落点（FBO + 纹理） |
| `host.rs` | 182 | 老路线的 mpv 子窗口容器（WS_CHILD） |
| `control.rs` | 320 | stdio 通道：NDJSON + MCP JSON-RPC；后台线程收 stdin，主线程每帧取 |
| `fonts.rs` | 66 | 运行时找系统中文字体（不入库字体文件） |
| `ui_types.rs` | 38 | UI 与引擎之间的中间结构 |

### Python 后端 `app/`

| 文件 | 行数 | 职责 |
|---|---|---|
| `jobs.py` | 620 | `Job` 模型、转录/翻译状态机、**内存态**（playback / seek_*）、`display_segments()` |
| `main.py` | 594 | FastAPI 路由：`/api/jobs`、`/state`、`/playback`、`/seek`、`/offset`、`/translate`、`/export`、`/save`、`/layout`、`/subtitles.ass`、`/api/subtitle-style`、`/api/media/{id}` |
| `translator.py` | 366 | 翻译侧 llama-server 托管、显存调度 |
| `asr_ext.py` | 316 | 识别侧 qwen3-asr 托管 |
| `subtitles.py` | 521 | **字幕排版 + 样式真源 + 六种导出格式**：`STYLE_DEFAULTS` 一处定义字号/描边/贴底/断句，`FORMAT_META` 一处定义扩展名/MIME/BOM；ASS 导出、网页叠加层、Rust 播放器共用同一套排版；译文在上原文在下 |
| `pickers.py` | 65 | 模型/引擎路径探测 |
| `textclean.py` | 48 | 文本清洗 |

其他：`scripts/`（启动、守护与测试脚本）、`rust/player/`（当前唯一界面）。`web/` 与 `electron/` 已删除。

---

## 四、硬约束（**别破坏的**）

这些是项目一路走来定下的规矩，动手前先看清楚：

1. **不引新依赖、不加构建步骤**。Rust 侧尤其克制：HTTP 客户端手写、JSON 解析手写，
   不用 reqwest / tokio / serde_json。
2. **Rust 只负责「壳 + 播放」，Python 管线绝不动**。转录/翻译仍然只跑在 Python 侧。
3. **libmpv 用 LGPL 构建**（`-Dgpl=false`）：mpv 本身可分发，GPL 只要求 app 也开源。
   选 LGPL 是为了不给整个项目套开源义务。
4. **libmpv 用手写 FFI + libloading 运行时动态加载**，只碰 `const char*` 接口。
   官方 Windows 构建是 MinGW 编的，链接它的导入库去配 MSVC Rust 是已知的坑。
5. **界面前端是 egui 自建**，不是 mpv 自带 OSD，也不复用 HTML。
6. **Windows 优先 → macOS → Android**；Android 跑不了 Python 管线，工作台与播放器逻辑分家。iOS 放弃。
7. **不动用户全局 `~/.cargo/config.toml`**；cargo 源覆盖只放项目 `rust/player/.cargo/config.toml`。
8. **不删用户真实媒体/字幕文件**；`work/` 里 27 个真实任务目录 + `uploads` 绝��改动。
9. **自动化验证一律静音**（`--mute`）。
10. **编译必须零警告；单测必须全绿且不能偶发**；单元测试不得污染用户真实 `work/`。
11. **截图不上传服务器**，只留本地绝对路径。
12. **界面按钮用中文文字**（「播放」「静音」「全屏」），不用 emoji / 几何符号。
13. **保留既有换行符**；README.md 是 LF。
14. **界面偏好：画面里不要悬浮控制条**（M3 原带的已删，详见 README）。

---

## 五、怎么跑、怎么验

### 日常命令

```powershell
# 当前默认入口：Rust 播放器（release 优先，其次 debug；不打开浏览器）
cd D:\Work\OpenCodeProject\subtrans
.venv\Scripts\python.exe scripts\start.py
# 或直接双击 scripts\start.bat / rust\player\target\release\subtrans-player.exe

# 可选：独立后端守护（普通桌面使用无需先运行；固定 127.0.0.1）
.venv\Scripts\python.exe scripts\run_backend.py --detach    # 放到后台托管
.venv\Scripts\python.exe scripts\run_backend.py --status    # 看状态
.venv\Scripts\python.exe scripts\run_backend.py --stop      # 停掉（连后端一起，含孤儿）
# 日志：logs/backend.log（实时逐行，带时间戳；进程死了会记退出码和存活时长）
# 后台进程走 pythonw：用 python.exe 会因为 venv 跳板重建控制台，见第六节第 11 条

# Rust 播放器
cd D:\Work\OpenCodeProject\subtrans\rust\player
cargo build --release
.\target\release\subtrans-player.exe <视频> --sub <字幕> [--start 秒] [--mute]
.\target\release\subtrans-player.exe --describe              # 打印能力清单
.\target\release\subtrans-player.exe --mcp --mute            # MCP 服务器（stdio）

# 测试基线（2026-12-04：当前应当全绿）
cargo test                              # 139 passed, 2 ignored（需本机后端/显式启用）
cd D:\Work\OpenCodeProject\subtrans
.venv\Scripts\python.exe scripts\test_units.py   # 210 项全部通过
```

### MCP 注册（MCode profile）

```
name        = subtrans-player
transport   = stdio
command     = D:\Work\OpenCodeProject\subtrans\rust\player\target\release\subtrans-player.exe
args        = ["--mcp", "--mute"]
timeout_ms  = 30000
```

⚠️ MCP/control/`--no-window` 不会自动拉起 Python 后端；使用 `job_*` 前先开普通播放器或运行 `run_backend.py`。
改完 release 二进制后必须 toggle 一遍（`mcp_server_update` enabled:false → enabled），
否则宿主还握着旧二进制不放。

### 验收方法

- **功能声明**：`--describe` 打印 JSON，和 `caps.rs` 的 `COMMANDS` 表对得上
- **AI 接入**：MCP 的 `tools/list` 条数 == `COMMANDS.len()`（有单测守着）
- **工作台联动**：播放器报位置 → `GET /api/jobs/{id}/state` 里能看到 `playback.player.online=true`
- **端到端**：`scripts/test_e2e.py`（需先起服务，跑真实模型）

---

## 六、踩过的坑（**别再踩**）

### Rust 侧

1. **`cargo test` 不更新 `target/debug/subtrans-player.exe`** —— 要跑二进制必须 `cargo build`。
2. **`cargo build --release` 报 "failed to remove file ... 拒绝访问"** —— 旧播放器进程占着 exe。
   `Get-Process -Name 'subtrans-player' | ForEach-Object { Stop-Process -Id $_.Id -Force }` 后再编。
3. **Rust 的析构顺序 = 字段声明顺序**。mpv 要求 `mpv_render_context_free()` 必须先于
   `mpv_terminate_destroy()`，而 render context 是拿裸函数指针调 DLL 的——DLL 一旦先被卸载，
   调用就是跳进已释放的内存。M8 就是这个坑：一天崩 17 次（0xC0000409，ucrtbase.dll），
   残留的「0 线程进程条目」**每一条都是一次真崩溃**，不是正常退出的残渣。
   现在字段顺序调对了 + 有 `Drop` 兜底 + `teardown()` 固定五步顺序。
4. **egui 0.38**：`Sense` 没有 `and()` 方法，要拖动用 `Sense::click_and_drag()`；
   `Response::interact_pointer_pos()` 是**按下时**的位置，拖动要用 `Response::hover_pos()`。
5. **mpv `flip_y` 传 true 画面会上下颠倒**（mpv 画进 FBO 时 v=0 就是图像顶端，正好和 egui 一致）。
6. **`libmpv.dll.a` 是 MinGW 导入库**，动态加载用不上，别去链它。
7. **字幕表写回接口的 `total` 必须必填**。M10 做端到端验证时，我用「整表替换但不带
   `total`」试了一次，直接把 240 句冲成 1 句（好在同源文件还有两份副本，逐句比对确认后
   用接口写回，完全复原）。现在模型里 `total: int` 是必填，缺了直接 422。
   **教训**：给「整体替换」类接口设计参数时，乐观锁字段不能是可选。
8. **egui 面板的上下限要自己保证 max ≥ default**。`Panel::default_size()` 内部会把
   `max_size` 抬到不小于 default，所以窗口很矮时「按屏高算的 max」会被悄悄放大，
   面板反而把视频区挤没。现在先算 default，再让 max 至少是 `default + 40`。
9. **虚拟滚动里的 `TextEdit` 必须给稳定 id**。`show_rows` 只建可见行，自动 id 是按
   位置生成的，一滚动焦点就落到别的行上（表现为「打字打到一半光标跳走」）。
   用 `ui.make_persistent_id(("seg-src", job_id, i))` 把行号写进 id。
10. **单行 `TextEdit` 按 Enter 会主动交还焦点**。想在按完继续停在输入框里（连着按
    Enter 一直往下跳），要在同一个响应里判 `lost_focus() && key_pressed(Enter)`，
    拿到就 `request_focus` 还回去。等下一帧再查 `has_focus` 已经查不到了，Esc 同理。
11. **带 Ctrl/Alt 的组合不能进单键快捷键**。主循环里 'f' 是全屏、Ctrl+F 是查找，
    不判修饰键的话一次 Ctrl+F 会顺手把全屏也切了。`ModifiersChanged` 记下来，
    有 ctrl/alt 就直接不进 `handle_key`。
12. **别在有未落盘改动时重建表格行**。`SegTable::apply()` 里判 `dirty && 句数没变`
    就直接返回，否则转录过程中每 2 秒一次的状态轮询会把用户正在敲的那几行冲掉。

### Python / PowerShell 侧

7. **PowerShell 管道给原生程序写 stdin 会带 UTF-8 BOM**（还可能带两个）→ JSON 解析必须先剥 BOM
   （`json.rs` 已经剥了）。
8. **PowerShell 5.1 的 `Select-String` 在这些 UTF-8 中文文件上常常返回空** → 改用 grep 工具。
9. **写 .ps1 脚本给 PowerShell 5.1 跑**：要么纯 ASCII，要么带 BOM，否则中文直接解析失败。
10. **后端 stdout 是块缓冲的** —— 进程被硬杀时缓冲区一起没了，日志里什么都看不到，
    看着像「自己退出了」。这就是后端守护脚本存在的理由。
11. **后台进程别用 `.venv\Scripts\python.exe`**。uv 建的 venv 里它是跳板，会再拉一层
    真实解释器，而那一层**会新建控制台窗口**——即使父进程用了 `DETACHED_PROCESS`。
    症状就是「关掉一个黑窗→后端死→守护进程立刻拉起→又冒一个黑窗」，看着像幽灵重启。
    实测（`GetConsoleWindow()`）：venv `python.exe` 有窗口、真实解释器无、venv
    `pythonw.exe` 无。所以一律 `quiet_python()` → `pythonw.exe` + `CREATE_NO_WINDOW`。
12. **`Popen.returncode` 在 Windows 是无符号的**：0xC000013A 给的是 3221225786，
    而习惯上写成 -1073741510。查表前要归一化，否则日志只剩一串数字，等于没写。
13. **守护进程被硬杀时 uvicorn 会成为孤儿**（PID 文件已删、端口还通），之后既起不来
    也停不掉。`--stop` 现在会按端口把孤儿一起收掉，`--status` 也会提示。

### 环境 / 工具

11. **`mouse_event` 模拟点击**必须先 `SetForegroundWindow` + `SetWindowPos(TOPMOST)`，否则事件落到别的窗口。
12. **窗口最小化时 `GetWindowRect` 返回 0×0**，量尺寸前要先 `ShowWindow(9)` 还原。
13. **后端 HTTP 新请求用 origin-form**（请求行只给路径，Host 头由 http 模块补）；
    老 `workbench.rs` 用 absolute-form，两者 uvicorn 都收。
14. **后端 `has_translation` 必须用 `s.get("translation")`**（段是 dict，不是字符串）。
15. **端口 8765 上看到一大堆 TimeWait 是正常的**——播放器每次 seek 都是一次新的 Range 请求。

---

## 七、遗留工作（按优先级）

### P1 · 历史网页侧（源码已删除；下列事项仅作迁移记录）

- ~~**字幕搜索 + 批量替换**（`web/index.html`）——424 句的表翻起来很痛苦~~ **网页版已完成，原生版由 M11 替代**：
  原文/译文/两者范围、区分大小写、正则、↑↓ 跳转、只看匹配、替换本条/全部替换。
  纯匹配逻辑（`findCompile` / `findCount` / `findReplace`）在 `index.html` 里用
  `==FIND-PURE-START==` 标记圈出，`scripts/test_units.py` 会截出来交给 node 跑 16 项断言。
  **现状**：网页实现已随 `web/` 删除；Rust 字幕表已有原生查找/替换（见 M11/P2），网页正则能力未原样迁移。
- ~~**字幕样式可调**~~ **已完成（M12，后端+网页）**：样式只在 `subtitles.STYLE_DEFAULTS`
  定义一次，`GET/PUT /api/subtitle-style` 下发、存 `work/subtitle_style.json`；网页播放器
  「样式」按钮里可调主/副行字号、描边、贴底，拖动即时上屏、停手 350ms 落盘；ASS 的 ETag
  带样式版本号，所以 Rust 播放器不用改代码就能跟着变；原生滑杆见 M13。
- ~~**导出格式扩展**~~ **已完成（M16）**：ASS / SRT / VTT / TTML / JSON / Markdown
  六种 × source/target/bilingual。格式元信息（扩展名 / MIME / 要不要 BOM）只在
  `subtitles.FORMAT_META` 写一次，下载接口和「存到视频同目录」都查这张表。
  **BOM 只给 ASS/SRT**（老播放器靠它认 UTF-8），VTT/TTML/JSON/MD 带上会害了
  浏览器 `<track>` 和 JSON 解析器。JSON 不折行不消毒（给程序），VTT/TTML 也不做
  ASS 那套花括号替换（那是 ASS 的转义规则，套到别的格式会把原文改错）。
  网页端导出从 6 个按钮改成「格式下拉 + 双语/译文/原文 三个按钮」。

### P2 · Rust 播放器功能

- ~~**字幕表：搜索 / 批量替换**~~ **已完成**（M11，`find.rs`）：字面量匹配、原文/译文/两者、
  区分大小写、↑↓、只看匹配、替换本条/全部替换。**没有正则**——本项目不引第三方 crate，
  自己写正则引擎的边界 bug 比功能价值高，真要用例再说
- ~~**字幕表：整句偏移微调**~~ **已完成**（M13）：每行时间两侧「−/+」平移 0.1 秒、
  `Alt+←/→` 调选中行；保持时长、起点有序（不越过下一句起点），走 800ms 防抖落盘
- ~~**字幕样式原生滑杆**~~ **已完成**（M13）：顶栏「样式」四个滑杆 + 恢复默认，
  停手 400ms `PUT /api/subtitle-style`；`caps.rs` 的 `subtitle_style` 命令让 AI 也能读写
- ~~**播放器端只能存 ASS**~~ **已完成（M17）**：字幕表头「存到同目录」旁边加了两个下拉——
  内容（双语/译文/原文）和格式（ASS/SRT/VTT/TTML/JSON/Markdown），走的是后端同一条
  `save_subtitle`，所以存出来的文件与网页导出完全一致。选择落 `%APPDATA%\subtrans\prefs.txt`，
  下次启动沿用；`caps.rs` 的 `job_save` / `job_export` 也收 `kind` / `fmt`（给错值直接报错，
  不悄悄回落成 ASS——AI 要 VTT 却拿到 ASS 是最难查的那种错）
- **播放列表持久化 / 自动连播 / 拖拽排序**：M20 已支持添加、移除、上移下移和当前项索引维护，
  但队列不落盘、不会自动播下一首，也还不是鼠标拖拽排序；**书签**、**截图**、**多字幕轨**
- **视频上的悬浮 HUD / 全屏自动隐藏控件**：M21 默认直接渲染后视频是子 HWND，不能被 egui 纹理覆盖；
  若要做悬浮控件，需先解决窗口层级，或修复 `--render-api` 在本机的丢帧/硬解互操作问题
- ~~**变速**~~ **已完成（M19）**：0.5–2.0×，界面/快捷键/AI 命令与偏好持久化均已接通
- **拖放白名单**（`main.rs:884`）现在是硬编码扩展名表，建议改成「交给 mpv 探测」
- ~~**音频文件拖进来会被忽略**~~ **已完成（2026-12-04）**：拖放分类补上
  mp3/wav/flac/m4a/aac/ogg/opus/wma/aiff，与原生选择框、后端媒体表一致；
  音视频统一进播放列表并自动挂同名字幕。本地媒体/字幕打开时会先保存旧工作台表，
  打开命令成功后解除任务轮询、seek 与字幕表绑定，避免旧任务字幕串到本地播放；
  切换前先保存未落盘编辑，保存失败或打开命令失败则保留原任务。
- ~~**纯音频播放时看不到字幕文字**~~ **已完成（M14）**：引擎按 `track-list` 判断有没有
  视频轨（排除 `albumart` 封面图），连续两次探到「没有」才切换；此时中央面板改画
  「字幕舞台」——主行 + 译文居中、长句按 78% 宽度折行、字号跟视频区高度走（18~44pt），
  内容取自字幕表（工作台任务，改字立刻上屏）或外挂字幕（独立播放，只有原文）。
  句子之间的空隙保持空白，一句字幕都没有时才给空状态卡片。
  `--legacy-video` 老路子下会把这个子窗口 `ShowWindow(SW_HIDE)`，不然它盖着字幕

### P3 · 跨端 / 打包

- **macOS** → **Android**（Android 跑不了 Python 管线，工作台与播放器逻辑要分家）
- **安装包**（Windows 安装程序 / macOS .dmg / Android .apk）
- ~~**Electron 壳接入 Rust 播放器入口**~~：Electron 已删除，不再需要
- **后端启动时扫描 `work/` 27 个任务目录**（任务中心已能列历史；无参数启动只尝试恢复上次绑定的任务）

### P4 · 工程化

- **项目未推送到任何远端**（只有本地仓库）——建议先 `git remote add` + push
- **`models/`、`vendor/llama/` 不入库**（体积巨大），换机器要按 README「重新下载模型」一节补齐
- **`vendor/mpv/libmpv-2.dll` 走 git-lfs**（99MB）
- **播放器 stderr 日志没有轮转**（后端那边 `run_backend.py` 已经做了 8MB 滚动）

---

## 八、交接时要一起带走的东西

| 东西 | 在哪 | 备注 |
|---|---|---|
| 本地 git 仓库 | `D:\Work\OpenCodeProject\subtrans` | **无远端**，换机器要 push 或打包 |
| 推理模型 | `models/`（`hy-mt3-7b` / `qwen3-asr` / `qwen3-asr-ja`） | 不入库，按 README 重下 |
| llama.cpp 引擎 | `vendor/llama/` | 不入库，800MB+ CUDA 运行库 |
| libmpv | `vendor/mpv/libmpv-2.dll` | 走 git-lfs |
| 断点记忆 | `%APPDATA%\subtrans\positions.json` | **用户数据，别删** |
| 后端守护 PID | `%APPDATA%\subtrans\backend.pid` | 运行时产生 |
| MCP 注册 | MCode profile | 换机器/换 profile 要重新注册 |
| 真实任务 | `work/` 下 27 个目录 | **用户数据，绝不改动** |
| 界面截图 | 仓库根 `ui-*.png` | 被 gitignore，只在本地；`ui-ai-mcp-player.png` 含成人内容，**别外传** |

### 两个已知的历史遗留

- `%TEMP%\subtrans_clone_test`（约 99MB 克隆副本）删不掉——可恢复删除只允许工作区内目标，别绕过
- 仓库根的 `ui-ai-mcp-player.png` 含成人内容，未交付也未删除，留在本机即可

---

## 九、接手第一步建议

先挑**一个边界清楚的小任务**端到端跑通（推荐 P1 的「字幕搜索」），用这个熟悉三层结构：

```
Rust 播放器 (caps.rs 命令表)
   ↕ 手写 HTTP (http.rs / workbench.rs)
Python 后端 (app/main.py 路由)
   ↕
work/{任务id}/  +  models/ +  vendor/
```

改命令的顺序永远是：**先 `caps.rs` 加一行** → 自动同步到 `--describe` / `--control stdio` / `--mcp` 三种出口
→ 再去实现。改完记得 `cargo test` + `scripts/test_units.py` 都绿。

---

## 十、2026-12-04 历史运行快照（非实时状态；交接时重新检查）

| 组件 | 状态 | 备注 |
|---|---|---|
| 后端守护 | 在跑 | `python scripts\run_backend.py --status` 可查；日志 `logs/backend.log` |
| 后端任务 | 26 个 | `/api/jobs` 可列；`work/` 下 27 个目录 |
| MCP 服务器 | 在跑 | 宿主拉起的 `subtrans-player.exe`（stdio） |
| llama-server | 在跑（PID 33036） | ASR 侧常驻，父进程已退出（孤儿），正常 |
