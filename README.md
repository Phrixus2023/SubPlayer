# subtrans

> **任务转交清单**见 [`HANDOVER.md`](HANDOVER.md)：代码地图、硬约束、踩过的坑、遗留工作与优先级——
> 给接手的一方看的那份，看完就能直接干活。

本地语音转录 + 字幕翻译 + 播放工作台。全程离线，媒体文件不出本机，分两步走：

> **① 语音转录**（识别模型用时加载，转录完自动卸载）→ 人工确认/修改字幕原文 → **② 字幕翻译**（点「提交翻译」才跑，翻完自动卸载）

**Rust 播放器是唯一界面和工作台**：原生窗口里同时提供播放、任务中心、字幕表格、样式、偏移、翻译和导出。
转录时字幕实时上屏，翻译时译文逐条补入，不必导出后再丢给 PotPlayer。

- **识别**：**Qwen3-ASR 1.7B**（GGUF Q8_0，llama.cpp + CUDA），支持指定源语言锚定语种
- **翻译**：腾讯混元 **Hy-MT3-7B**（专用机器翻译模型，GGUF Q4_K_M，llama.cpp + CUDA，Apache 2.0）；逐批翻译时自动带上一批结尾做上下文，译名前后一致；可日中等 30+ 语种互译；**流式上屏**——翻译过程中由播放器异步刷新任务状态和字幕，不必等全部翻译结束；**按上下文预算自动拆批**——短句多装、长句少装，逼近但不超出窗口（`SUBT_MT_CTX` 可调，默认 4096，单批最多 20 条）
- **界面**：Rust + egui + libmpv；任务历史、进度、字幕编辑、查找替换、样式和导出均在同一窗口，文件直接读本机原路径，不复制媒体

## 启动

双击 `scripts\start.bat`，或在 PowerShell 中运行：

```powershell
cd D:\Work\OpenCodeProject\subtrans
.venv\Scripts\python.exe scripts\start.py
```

启动器只启动 Rust 播放器：优先使用 `rust/player/target/release/subtrans-player.exe`，
其次使用 `target/debug/subtrans-player.exe`；**不会启动浏览器、Electron 或安装 npm 依赖**。
也可以直接双击上述 exe。若两个构建都不存在，启动器会提示构建命令：

```powershell
cd D:\Work\OpenCodeProject\subtrans\rust\player
cargo build --release --bin subtrans-player
```

播放器会在源码树和 `.venv` 可用时按需拉起 Python 后端，并在退出时回收自己创建的后端；
已有后端则直接复用。受支持的启动方式让 Python/FastAPI 只监听 **`127.0.0.1:8765`**，不向局域网、手机或其他电脑开放；手工运行 uvicorn 时也不要改成 `0.0.0.0`。
后端未启动不影响本地视频播放，但转录、翻译、任务和样式接口会不可用；启动失败原因见
`logs/player-backend.log`。普通使用不需要先运行 uvicorn。

常用参数会原样传给播放器，例如：

```powershell
# 打开指定工作台任务
.venv\Scripts\python.exe scripts\start.py --workbench <任务id>

# 直接播放本地视频并挂载字幕
.venv\Scripts\python.exe scripts\start.py D:\Media\movie.mkv --sub D:\Media\movie.ass

# 指定本机后端端口（仅应使用回环地址）
.venv\Scripts\python.exe scripts\start.py --workbench-url 127.0.0.1:8765

# 打印 AI 能力清单后退出，不打开窗口、不启动后端
.venv\Scripts\python.exe scripts\start.py --describe
```

旧的「网页版」「Electron 桌面版」快捷方式若仍指向已删除文件，请改指 `scripts\start.bat`
或 `subtrans-player.exe`。仓库当前没有纳入安装包、`.lnk` 或 CI 发布配置。

**可选：后端独立守护（调试或长期后台运行）**。普通桌面启动不需要它。
`scripts/run_backend.py` 仅绑定 `127.0.0.1`，不会提供远程工作台：

```powershell
python scripts\run_backend.py --detach    # 放到后台托管
python scripts\run_backend.py --status    # 看当前状态
python scripts\run_backend.py --stop      # 停掉（连后端一起）
```

守护进程把后端输出实时逐行写进 `logs/backend.log`，退出时记录退出码和存活时长，
并在连续快速失败 3 次后停止重启。`--stop` 也会按端口清理「守护进程已死但 uvicorn 还在」的孤儿。
后台进程使用 `pythonw.exe`，避免 venv 跳板再创建控制台窗口。

## 使用流程

1. 点顶栏「新建转录…」，选择本机音视频、源语言、识别引擎和保存参数后创建任务；一次选择多个文件会依次排队。也可以把文件拖进窗口——**默认直接播放**；在新建表单勾选「拖入时创建转录任务」后，拖入才会创建转录任务
2. **① 语音转录**：任务进度和阶段显示在顶栏/任务中心；打开任务字幕后，表格出现「时间 / 原文」，可直接改正文错字（改完再翻译）。开了「自动保存」且视频同目录**还没有字幕**时，会先落原文版；已有字幕（例如上次的成品双语）不会被无译文的原文版覆盖，等翻译完成的双语版替换
3. **② 字幕翻译**：在字幕表选择目标语言，点「翻译成…」——表格里（含修改后）的字幕会交回本机后端翻译
4. 翻译进度显示在任务中心和顶栏；完成后表格补上可编辑的「译文」，并流式更新画面字幕
5. **自动保存**：翻译完成时按所选格式把字幕写到源文件同目录，文件名与视频同名（`视频名.ass`），PotPlayer 等播放器可自动加载
6. 默认「双语 ASS」——**译文在上、原文在下**，字号刻意做小（1080p 下主行 36px、副行 30px），细黑边、贴底居中，保留港片风格
7. 字幕表的内容/格式下拉决定「存到同目录」的产物；「另存为…」可导出当前编辑内容。AI/MCP 的 `job_export` 仍返回字幕文本，不依赖浏览器下载
   - 所有格式共享同一套排版纪律：**译文在上、原文在下** + 统一行宽断句（中日韩 30 字、西文 70 字，最多两行）
   - 字号/描边/贴底是 **ASS 独有**的能力；SRT 等纯文本格式存不下，最终渲染由播放器决定
8. **随时可取消/继续**：在任务中心取消任务；转录被取消或中断后，点「继续转录」从检查点接着跑，不必重啃整部片子
9. 任务状态、字幕和断点仍保存在 `work/{任务id}/job.json`；历史任务可从「任务」中心重新打开，无参数启动会尝试恢复上次绑定的任务。关闭当前任务或切换本地播放不会删除任务数据。既有 `work/` 与旧 `uploads/` 用户文件均保留；网页上传入口及其临时副本清理逻辑已移除，旧上传文件不会由本次迁移自动删除

## 播放器（唯一工作台）

播放、任务和字幕编辑都在同一个原生窗口：

- **边播边看字幕**：打开工作台任务后，识别出的字幕随进度实时叠在画面上；翻译每完成一批就补进画面
- **字幕排版与导出同源**：画面与导出的 ASS 共用港片参数（默认 1080p 基准：主行 36px、副行 30px、
  细黑边 1.8、贴底 30），断句使用同一套规则
- **字幕样式可调**：顶栏「样式」调整主/副行字号、描边和贴底，停手后存入 `work/subtitle_style.json`；
  `GET/PUT /api/subtitle-style` 仍是样式接口，导出的 ASS 与 Rust 播放器共用这份配置
- **整句微调**：字幕表每行时间两侧有「−/+」，`Alt+←/→` 调整选中行，整句平移 0.1 秒（保持时长、不越过相邻句起点），停手自动落盘
- **点表格时间**跳到该句；播放时当前句在表格中高亮并可自动跟随
- **整体偏移**：字幕表中的偏移数值用于校正 ASR 时间轴，正数延后、负数提前，可一键重置，值随任务保存
- **快捷键**：空格 播放/暂停 · ← → 跳 5 秒 · ↑ ↓ 音量 · `T` 开关字幕表 · `Ctrl+F` 查找（输入框聚焦时以文字输入优先）
- **进度条刻度**标出每句字幕的位置，一眼看出哪里有对白
- **本机格式直接播放**：libmpv 负责解码，MKV/AVI 等无需先转成浏览器 MP4；工作台媒体由 `/api/media/{任务id}` 提供并支持 Range，拖动进度条可精确跳转

> 所有媒体都从用户选择的本机原路径读取，不产生网页上传副本；旧任务已有的上传/代理文件不会被启动器主动删除。

## Rust 播放器与 Python 后端

`rust/player/` 是唯一桌面界面，使用 Rust + egui + libmpv，不复用 HTML。
**Python 管线保持不变**：转录、翻译和任务持久化仍只在本机 Python 侧运行；受支持的 HTTP 启动方式仅绑定 `127.0.0.1`。

当前主要验证平台是 Windows。macOS / Android 属于后续跨端路线，不代表这些平台已经能直接运行完整的本机 Python 管线。

### M0（已完成）：地基

libmpv 把画面画进我们的窗口，libass 渲染外挂 ASS，港片双语样式原样保留——
这是 M1 之前那版的样子（画面铺满整个窗口，没有自建 UI）：

- **libmpv 运行时动态加载**（`libloading`），不链接期绑定：官方 Windows 构建是 MinGW 编的，
  拿它的导入库去配 MSVC 的 Rust 是已知的坑；动态加载只要一个 DLL，绕开导入库和 CRT 差异
- **FFI 手写声明**，只碰 `const char *` 接口，跨边界只有裸指针和整数
- **引擎藏在 `Engine` trait 后面**（`src/engine.rs`），以后换 libVLC / FFmpeg 只加一个实现，上层不动
- **用的是 LGPL 构建**（`-Dgpl=false`）：mpv 本身可分发，GPL 只要求 app 也开源；
  我们选 LGPL 是为了不给整个项目套开源义务

命令行用法：

```powershell
cd D:\Work\OpenCodeProject\subtrans\rust\player
cargo build --release
.\target\release\subtrans-player.exe <视频文件> --sub <字幕文件> [--start 秒] [--mute] [--pause]
```

也可以直接把文件拖进窗口。

**双击 exe 也行**：会接着上次的工作台任务打开（任务 id 记在 `%APPDATA%\subtrans\last_job.txt`），
不再弹黑控制台——只有在终端里启动时才保留控制台，AI 的 `--control stdio` / `--mcp` 不受影响；
启动失败会弹一个错误框，并把原因追加到 `%APPDATA%\subtrans\player-error.log`，
不会再「闪一下就没了」。

快捷键：空格 播放/暂停 · ← → 跳 5 秒 · ↑ ↓ 音量 · `[` `]` 逐级变速 · `0` 恢复 1× · M 静音 · F 全屏 · L 播放列表。
底部控制栏也有速度下拉（0.5×–2×），选择会记住，切换媒体和下次启动都沿用。

libmpv 的 DLL 放在 `vendor/mpv/`，程序按 `SUBT_MPV_DLL` → exe 目录 → 仓库 `vendor/mpv/` 的顺序找。

### M1（已完成）：egui 自建界面

跑起来的样子——一个窗口里，mpv 的画面和自建的控制栏并存：

- **画面和 UI 共处一个窗口**：mpv 的 `wid` 会让它自建一个铺满客户区的子窗口，
  那样 UI 全被盖住。所以我们**自己**建一个 WS_CHILD 容器窗口给 mpv（`src/host.rs`），
  egui 算完布局再把容器挪过去/改大小——视频区归 mpv，其余归 egui
- **渲染后端选 OpenGL 不是 wgpu**：wgpu 在 Windows 上走 DXGI flip-model，
  那种交换链和子 HWND 的合成会打架；OpenGL 走 GDI 合成路径，和子窗口共存是成熟方案
- **进度条带字幕刻度**：解析外挂 ASS/SSA/SRT/VTT 的时间轴，每句一个刻度（密了会抽样显示）
- **界面主题集中在一处**：`src/theme.rs` 管调色板、圆角、间距、字阶，`ui.rs` 只负责摆放。
  顶栏用强调色竖条 + 胶囊标签（引擎 / 句数），控制栏是「进度条在上、按钮在下」；
  字幕表有表头色带、斑马纹、当前行左侧强调边；主操作用实心强调色，次要用描边按钮
- **进度条可以拖**：点一下跳过去，按住拖就一路跟手（`src/ui.rs`）
  - 两个坑：egui 的 `Sense::click()` 只接点击不接拖动，得用 `Sense::click_and_drag()`；
    `interact_pointer_pos()` 是**按下时**的位置，拖动要用 `hover_pos()` 才是当前指针
  - 拖动时每帧都会送来一个目标位置，所以加了节流：两次 seek 至少隔 100 毫秒，
    且离当前位置 0.25 秒以内的目标直接忽略——网络流式播放时每次 seek 都是一次 Range 请求
- **字幕解析支持 ASS / SSA / SRT / VTT**：VTT 是自己写的解析器（`src/subs.rs`），
  点分隔毫秒、小时可省略、NOTE/STYLE 块跳过、行内标签剥掉；
  同目录自动挂载的顺序是 `.ass → .srt → .ssa → .vtt`
- **字幕只在画面里出现一次**：外挂 ASS 交给 mpv 渲染（`sub-add` + `sub-reload`），
  控制栏不再重复印一行纯文本——那行会把双语的换行拍平成一条、也不跟字号/描边走，
  比画面里那份更差；删掉后控制栏从 96px 收到 78px，画面多出 18px
- **拖放或多选添加文件**，同目录同名字幕自动带上；播放列表（`L` 键）支持切换、移除和上移/下移。
  移除只清理列表，不删除磁盘文件；删除当前项不会停止播放。队列仅本次运行保留
- **中文字体运行时从系统找**（Windows 上是黑体），不往仓库里塞字体文件
- mpv 的 OSD 关掉了——时间/进度由我们的界面显示，两个 OSD 打架

### M2（已完成）：与工作台联动

后端提供 `GET /api/jobs/{id}/subtitles.ass`（实时生成），播放器用 `sub-reload` 热重载；
字幕内容变了就地替换，不打断播放。早期「手机开网页工作台、电脑当副屏」的用法已随网页入口移除，
不再是受支持的操作方式；AI 遥控请使用播放器的 stdio/MCP 通道。

### M3（已完成）：render API + 断点记忆

外挂 ASS 由 libass 直接渲染进画面，港片双语样式（译文在上、原文在下）原样保留。
M21 起默认使用更流畅的 mpv 直接渲染；render API 纹理路径保留为实验选项 `--render-api`。

断点记在 `%APPDATA%\subtrans\positions.json`：看满 5 秒才记、距片尾不足 10 秒不记、30 天过期、看完了删断点。

> M3 原本还带一条「鼠标移进画面就浮出来的控制条」（悬浮 HUD）。2026-12-03 按需求删掉了：
> 窗口底部本来就有一条完整控制条（播放/暂停、时间码、音量、字幕刻度），两条并排纯属重复。
> 现在画面里只留画面和字幕。

### M4（已完成）：工作台 ↔ 播放器双向联动

- 播放器把播放位置报回后端（`POST /api/jobs/{id}/playback`），并读取任务状态中的跳句指令
- 后端保留 `POST /api/jobs/{id}/seek` 等本机联动/调试 API；网页端反向控制入口已删除。
  播放器用**时间戳**而不是序号确认指令，避免后端重启后序号归零导致重复跳转；指令 30 秒过期
- 跳转统一以**媒体时间轴**为准，时刻由发起方算好，后端不碰偏移

### M5（已完成）：功能声明 + 被 AI 调用

播放器的全部对外能力收在一张表里（`rust/player/src/caps.rs`），三种接入方式都从它派生：

| 入口 | 命令 | 说明 |
|---|---|---|
| `--describe` | — | 打印 JSON 能力清单（功能声明），打完就退出 |
| `--control stdio` | `{"id":1,"cmd":"seek","args":{"time":378}}` | JSON 控制通道，一行一条命令 |
| `--mcp` | MCP `tools/list` + `tools/call` | 标准 MCP 服务器（stdio, JSON-RPC 2.0） |

- 命令数量与完整参数以 `--describe` 的当前 JSON 为准（含工作台任务操作）：播放器侧覆盖 `describe` `state` `play` `pause` `toggle` `seek`
  `set_volume` `set_speed` `set_mute` `load_media` `playlist` `playlist_add` `playlist_remove`
  `playlist_move` `load_subtitle` `reload_subtitle` `list_jobs` `set_workbench_job`
  `subtitle_style` `fullscreen` `quit`，另有任务查询/翻译/导出/保存/偏移等命令
- **加一个动作只改一张表**：三种出口自动同步，不会各写各的
- 命令实现全部落在 `Engine` trait 之后——界面按的键、AI 发的命令、工作台下发的跳句指令走同一条路
- `--no-window` 模式不开窗口也不出声（`vo=null`/`ao=null`），给纯脚本/CI 用
- 通道跑在 stdin/stdout 上，**日志一律走 stderr**——stdout 上混进一行日志就把协议流冲坏了
- 注册成 MCP 服务器后（stdio，命令指向 exe，参数 `--mcp`），Claude Code / MCode 等就能直接调用：
  「打开任务 4e97e035f2a1 的视频」「跳到第 120 句」「列出所有任务」

### M6（已完成）：AI 驱动整套工作台

工作台侧的能力也接进同一张表（还是走播放器进程，用它那个手写 HTTP 客户端打后端），
所以**一个 AI 能跑完整条链路**：列任务 → 看字幕 → 提交翻译 → 导出 → 跳到某句校验。

新增 9 条命令：

| 命令 | 作用 |
|---|---|
| `job_info` | 任务状态（阶段、进度、句数、已保存路径、报错） |
| `job_segments` | 字幕段（序号/时间/原文/译文），可分段取（默认 20 句，最多 200） |
| `job_translate` | 提交翻译（异步，用 `job_info` 轮询） |
| `job_export` | 导出字幕内容（ass/srt × 原文/译文/双语） |
| `job_save` | 把字幕存到源文件同目录 |
| `job_offset` | 调整字幕整体偏移（ASR 时间轴校正） |
| `job_cancel` / `job_resume` | 取消任务 / 从断点续跑 |
| `seek_to_cue` | **按序号跳句**：第 N 句 → 换算成媒体时间 → 跳过去 |

- 后端地址来自 `--workbench-url`（默认 `127.0.0.1:8765`），**不绑定任务也能用**这些命令
- `--describe` 只打印能力清单，不启动后端、不打开窗口。`--mcp`、`--control stdio` 和 `--no-window`
  属于宿主/脚本接入模式，**不会自动拉起 Python 后端**；使用 `job_*` 前请先打开普通播放器，
  或单独运行 `scripts/run_backend.py`。MCP 注册直接使用播放器 exe，参数为 `["--mcp"]`（可加 `--mute`），
  不要把 `scripts/start.py` 当作 stdio MCP 服务器
- `job_segments` 默认只给 20 句：AI 的上下文有限，424 句一次塞进去会撑爆
- `seek_to_cue` 走的是**媒体时间轴**：句子起点 + 字幕偏移，和播放器内部使用的时间轴一致
- 后端报错会把 FastAPI 的 `detail` 原样带回来（「任务不存在」这类提示才有用）
- M13 又补了一条 `subtitle_style`：不带参数读当前样式，带 `fs_main`/`fs_sub`/
  `outline_main`/`margin_v`/`reset` 则改并落盘——AI 也能调字号

### M7（已完成）：VTT 解析器 + 进度条可拖动

- **VTT 解析器**：自己写的（`src/subs.rs`），点分隔毫秒、小时可省略、
  NOTE/STYLE/REGION 块跳过、行内标签 `<v 名字>` 剥掉；
  `Subtitles::load` 按扩展名分流（ass/ssa → ASS，vtt/webvtt → VTT，其余 → SRT）
- **进度条能拖了**：原来只能点一下跳过去，按住拖不动。两个根因都修了——
  egui 的 `Sense::click()` 只接点击不接拖动（改用 `Sense::click_and_drag()`），
  以及 `interact_pointer_pos()` 拿到的是**按下时**的位置（拖动改用 `hover_pos()`）

### M8（已完成）：退出时不再崩

之前每次退出播放器都会崩一次：Windows 事件日志里一天记着十几条
`subtrans-player.exe` 的 Application Error，异常码 `0xC0000409`（ucrtbase.dll）。
残留的「0 线程僵尸进程」不是正常退出的残渣，**每一次都是一次真崩溃**——
而且它会占着 exe，`cargo build --release` 会因此报「拒绝访问」。

根因是**析构顺序错了**：

- mpv 要求 `mpv_render_context_free()` 必须先于 `mpv_terminate_destroy()`；
- 而 render context 是拿**裸函数指针**调 DLL 的，DLL 一旦先被 `FreeLibrary` 卸载，
  这个调用就是跳进已经释放的内存
- Rust 按**字段声明顺序**析构，`MpvEngine` 里 `mpv` 声明在前、`render` 在后，
  于是先销毁 mpv 核心（连带卸载 DLL），再释放 render context —— 正好反了

修法（`src/engine.rs` + `src/main.rs`）：

- `MpvEngine` 字段顺序调整，`render` 声明在 `mpv` 前面；再加一道 `Drop` 兜底
  （`Drop::drop` 在字段析构之前跑，所以那时 mpv 核心和 DLL 都还活着）
- 退出流程写成显式的 `teardown()`，顺序固定为
  **mpv render context → 我们的 FBO → mpv 核心 → glutin surface 与 GL 上下文 → 窗口**，
  每一步都趁该在的上下文还活着时做；`exiting()` 和 `Drop for PlayerApp` 都会调它（幂等）

实测：退出码从 `3221226505`（0xC0000409）变成 `0`，退出耗时 6.3 秒 → 0.5 秒，
Windows 事件日志里不再新增崩溃记录；播放中退出、点 X 关窗、`--mcp` 收到 EOF 三条路径都干净。

## 识别引擎

**Qwen3-ASR-1.7B-JA**（日语优化微调版，CUDA，约 2.4 GB 显存；日 CER 8.2% vs 原版 11.5%）：
silero VAD 切 20 秒窗口整段识别，按标点分句。指定「源语言」会以**系统消息**形式
锚定语种（`Language: Japanese. ... with punctuation.`）——避免呻吟/短句被识别成中文拟声词，
同时保住标点（塞在用户消息里的中文提示会让 JA 版丢标点，勿改）。
转录阶段结束时**自动卸载**，显存交还系统。原版权重在 models/qwen3-asr/ 供回滚。

旧的 Whisper / Parakeet 方案已按需求移除（识别、断句、拟声过滤统一走 textclean）。

## 显存怎么调度（8GB 卡也能跑）

两个模型从不同时在场：

1. **转录时**：若翻译服务在跑，先停掉让出显存 → 识别模型加载 → 识别 → **识别模型立即卸载**
2. **翻译时**：点「提交翻译」才拉起 llama-server（Hy-MT3-7B，约 6.5GB）→ 逐批翻译 → **翻完立即卸载**，下次再起只要几秒

## 实测（RTX 2070 Max-Q 8GB / 12 线程 CPU）

| 素材 | 识别引擎 | 转录 | 翻译（15 条） |
|---|---|---|---|
| 30 秒日语语音 | Qwen3-ASR | 19 s（含模型加载） | 11.5 s（含翻译服务启动） |

纯 CPU 兜底（`SUBT_ASR_DEVICE=cpu`）只有 0.7× 实时，不建议：这台机器的瓶颈在 CPU，识别必须在显卡上跑。

## 目录

```
app/          本机后端（FastAPI，仅 127.0.0.1）
  main.py       任务、媒体 Range、字幕 ASS、播放状态、样式、直播等 API
  jobs.py       任务队列：两阶段（transcribed → translating），自动存字幕、临时文件清理
  asr_engine.py 引擎注册/卸载调度（Qwen3-ASR 唯一引擎）
  asr_ext.py    Qwen3-ASR（llama.cpp 侧车）：VAD 切段、时间对齐、语言提示
  translator.py llama.cpp 服务管理、逐批翻译（带上下文）、低优先级防卡死
  subtitles.py  SRT / ASS 等导出与排版（港片样式，双语译文在上）
models/
  qwen3-asr-ja/          Qwen3-ASR-1.7B-JA GGUF（现役识别，日语优化）
  qwen3-asr/             原版识别权重（回滚用）
  hy-mt3-7b/             翻译模型 GGUF（腾讯混元 Hy-MT3-7B，专用 MT）
vendor/llama/   llama.cpp（含 CUDA 运行库）
vendor/mpv/     libmpv-2.dll（LGPL 构建）+ mpv 的 C 头文件
rust/player/    唯一桌面界面与工作台（Rust + libmpv + egui，按需托管本机后端）
  src/mpv/ffi.rs  手写的 libmpv FFI 声明（以 vendor/mpv/include/mpv/client.h 为准）
  src/mpv/mod.rs  运行时动态加载 DLL + 安全封装
  src/engine.rs   Engine trait（换内核的隔离层）+ libmpv 实现
  src/host.rs     Win32 子窗口容器（给 mpv 画面用，让 UI 和画面共处一个窗口）
  src/ui.rs       egui 界面（顶栏、控制栏、字幕表、查找栏、样式面板）
  src/theme.rs    主题：调色板、圆角、间距、字阶，以及胶囊标签 / 主次按钮 / 卡片
  src/subs.rs     ASS / SRT 解析（只取时间轴和文本：刻度 + 当前行）
  src/fonts.rs    中文字体（运行时找系统字体，不往仓库塞字体文件）
  src/caps.rs     能力表：命令清单 + 分发（--describe / 控制通道 / MCP 的唯一事实源）
  src/control.rs  stdio 通道：JSON 控制通道（NDJSON）与 MCP（JSON-RPC 2.0）
  src/json.rs     迷你 JSON 读写（不引 serde_json）
  src/main.rs     winit 事件循环、OpenGL 上下文、命令行参数、快捷键
scripts/        启动、模型下载与测试脚本（test_units.py 单元测试 / test_e2e.py 端到端）
work/           每个任务一个目录：job.json（任务状态+字幕，重启后恢复历史）
                + audio16k.wav（抽取的音轨，任务完成即删；中断/取消时保留供续跑）
                uploads/ 是旧网页版遗留的用户上传副本；不再写入，也不会被启动器删除
logs/           运行日志（app.log 自动轮换）
```

### 仓库里有什么、没什么

**入库**：源码（`app/`、`rust/player/src/`、`scripts/`）、`Cargo.lock`、
mpv 的 C 头文件（`vendor/mpv/include/`）、
以及 `vendor/mpv/libmpv-2.dll`——它走 **git-lfs**（98MB，GitHub 单文件 100MB 硬限，
LFS 是绕开它的标准做法）。

**不入库**（见 `.gitignore`）：

| 路径 | 为什么 | 怎么补 |
|---|---|---|
| `models/` | 9.4GB 的 GGUF 权重 | `scripts/dl_gguf.py` |
| `vendor/llama/` | 806MB 的 llama.cpp + CUDA 运行库，跟着 CUDA 版本走 | 按下方「重新下载模型」一节自行放置 |
| `work/` | 真实任务数据（媒体、字幕产物、job.json），是用户数据 | 无需补 |
| `logs/`、`*.log`、`*.err` | 运行日志 | 无需补 |
| `.venv/`、`rust/player/target/` | Python 环境与 Rust 构建产物 | 按本机 Python 依赖重建 / `cargo build --release --bin subtrans-player`；不需要 npm |
| `ui-*.png` | 界面截图（部分含影视画面），只在本机留档 | 无需补 |

克隆后要跑起来，缺的是 `models/`、`vendor/llama/` 和一个 Python 虚拟环境；
`vendor/mpv/libmpv-2.dll` 会随 LFS 一起下来（需要 `git lfs install`）。

## 环境变量

| 变量 | 默认 | 说明 |
|---|---|---|
| `SUBT_PORT` | 8765 | 本机 Python 后端端口；`start.py` 会转成播放器的 `--workbench-url 127.0.0.1:<端口>`，`run_backend.py` 也使用它。监听地址固定为 `127.0.0.1` |
| `SUBT_ASR_PORT` | 8091 | Qwen3-ASR 侧车服务端口 |
| `SUBT_MT_PORT` | 8090 | 翻译服务端口 |
| `SUBT_MT_MODEL` | models/hy-mt3-7b/…gguf | 翻译模型路径 |
| `SUBT_MT_CTX` | 4096 | 翻译上下文窗口（与拆批预算联动；加大需同步评估显存） |
| `FFMPEG_BIN` / `FFPROBE_BIN` | PATH 或 C:\ffmpeg-… | ffmpeg / ffprobe 路径 |

## 说明与限制

- 定位是本机自用：播放器是唯一界面，受支持的 Python 启动方式只监听 `127.0.0.1`；不提供网页/手机/局域网工作台，不做远程上传。新建任务和本地播放都直接读取用户选择的原路径，不复制媒体
- 热词 / 提示功能已移除；专有名词识别不准时，直接在表格里改原文再提交翻译即可
- Qwen3-ASR 不吐词级时间戳，时间轴按 VAD 语音段 + 字数比例分配，快节奏 cut 镜头可能有 ±0.3 秒偏差
- 识别语言靠模型自动检测，短音频或纯音乐可能误判，指定「源语言」最稳
- 呼吸声、背景音乐等非语音片段有时会被识别模型**循环复读**（整条"嗯嗯嗯…"几百字），
  工具会自动折叠成"嗯嗯…"并按句读切分超长行——否则翻译阶段要为这些行反复生成
  上千 token，轻则字幕被截断，重则 GPU/CPU 长时间满载
- 整行都是拟声词（"嗯，嗯，嗯，啊！""うんうんああ"，≥4 个）的字幕会**自动丢弃**，
  短应答（"嗯。""大丈夫。"）保留
- **Qwen3-ASR-JA 支持源语言提示**：界面上指定了「源语言」时，会以系统消息锚定语种——
  否则呻吟/短句可能被"音译"成中文拟声词（原文列出现中文、没法对照）。用自动检测时无提示
- 中文/日文识别结果会自动把半角标点转全角
- **断点续跑的粒度**：按约 20 秒窗口推进，取消最多延迟一个窗口生效，崩溃恢复时窗口边界附近可能有几秒缺口
- 任务历史保存在 `work/*/job.json`，后端原有的 7 天过期清理仍可能清理长期未更新的任务目录；已保存到视频同目录的字幕不受影响。启动器不会主动删除 `work/` 或旧 `uploads/` 用户数据

## 测试

```powershell
# 纯函数单元测试（字幕格式、翻译解析、分句等）
.venv\Scripts\python.exe scripts\test_units.py

# 端到端冒烟（先在另一个终端启动仅本机回环的 8790 测试 API；不打开网页）
.venv\Scripts\python.exe -m uvicorn app.main:app --host 127.0.0.1 --port 8790
.venv\Scripts\python.exe scripts\test_e2e.py

# 服务重启后验证任务历史已从磁盘恢复
.venv\Scripts\python.exe scripts\test_e2e.py verify
```

## 重新下载模型

```powershell
# 识别/翻译模型 GGUF（多线程分段下载，支持断点续传）
.venv\Scripts\python.exe scripts\dl_gguf.py <gguf直链> <保存路径>
```

### 推理引擎（`vendor/llama/`，不入库）

后端调的是 llama.cpp 的 server（`vendor/llama/llama-server.exe`），识别和翻译都靠它。
这个目录 806MB、跟着 CUDA 版本变，所以没进仓库。补齐方式：

1. 到 [ggml-org/llama.cpp Releases](https://github.com/ggml-org/llama.cpp/releases) 下载
   名字带 `bin-win-cuda` 的压缩包（CUDA 大版本要匹配本机驱动）
2. 解压后把**整个 build 目录**的内容（`llama-server.exe`、`llama-server-impl.dll`、
   `llama-common.dll`、`llama.dll`、`ggml*.dll`、`ggml-cuda.dll`、`cublas*.dll`、`cudart64_*.dll` 等）
   放进 `vendor/llama/`
3. 确认 `vendor/llama/llama-server.exe` 存在——`app/translator.py` 的 `LLAMA_BIN` 指向它，
   找不到会直接报「找不到推理引擎」

只想跑纯 CPU 的话不必补 CUDA 那几个 dll，但要能启动 `llama-server.exe`；
注意本项目实测在 8GB 显卡上靠 CUDA 才跑得动（见「显存怎么调度」）。
