# subtrans

> **任务转交清单**见 [`HANDOVER.md`](HANDOVER.md)：代码地图、硬约束、踩过的坑、遗留工作与优先级——
> 给接手的一方看的那份，看完就能直接干活。

本地语音转录 + 字幕翻译 + 播放工作台。全程离线，媒体文件不出本机，分两步走：

> **① 语音转录**（识别模型用时加载，转录完自动卸载）→ 人工确认/修改字幕原文 → **② 字幕翻译**（点「提交翻译」才跑，翻完自动卸载）

两步都在同一个页面里跑，**页面顶部就是播放器**：拖进视频立刻开播，转录跑着的时候字幕就实时上屏，
翻译完再把译文叠上去——不必导出再丢给 PotPlayer 来回倒腾。

- **识别**：**Qwen3-ASR 1.7B**（GGUF Q8_0，llama.cpp + CUDA），支持指定源语言锚定语种
- **翻译**：腾讯混元 **Hy-MT3-7B**（专用机器翻译模型，GGUF Q4_K_M，llama.cpp + CUDA，Apache 2.0）；逐批翻译时自动带上一批结尾做上下文，译名前后一致；可日中等 30+ 语种互译；**流式上屏**——每条译文生成即出现在表格里（SSE 逐条收割，实测第一条 ~0.7s 到达）；**按上下文预算自动拆批**——短句多装、长句少装，逼近但不超出窗口（`SUBT_MT_CTX` 可调，默认 4096，单批最多 20 条）
- **界面**：本地 Web 单页，两个步骤各有独立进度条，字幕逐条可编辑；多文件拖入自动排队，刷新页面自动恢复最近的任务

## 启动

**桌面版（推荐，支持拖入文件）**：双击桌面的 `subtrans` 图标。

拖入视频/音频到窗口任意位置，立即开始转录 —— 文件不会被复制，字幕直接落到视频同目录。桌面版基于 Electron（`electron/`），拖放靠 `webUtils.getPathForFile()` 拿真实路径，这是纯网页做不到的。

桌面版会自己检查本地服务：没在跑就用 `.venv` 拉起 uvicorn，窗口关闭时把自己启动的服务一起收掉。同时开着的网页版会复用同一服务。

**网页版**：双击 `subtrans 网页版.lnk`，或命令行：

```powershell
cd D:\Work\OpenCodeProject\subtrans
.venv\Scripts\python.exe scripts\start.py
```

浏览器会自动打开 http://127.0.0.1:8765 。网页版没有拖入能力（浏览器安全限制），只能点「选择视频 / 音频文件」弹系统对话框。

**后端守护（长期挂着跑的场合推荐）**：后端进程偶尔会被外部硬杀——不是崩溃
（Windows 事件日志里查不到崩溃记录，stderr 里也没有 uvicorn 的关停信息），
而 stdout 是块缓冲的，进程被杀时缓冲区跟着一起没了，所以日志里一片空白，
看着就像「自己退出了」。`scripts/run_backend.py` 专门治这个：

```powershell
python scripts\run_backend.py --detach    # 放到后台托管
python scripts\run_backend.py --status    # 看当前状态
python scripts\run_backend.py --stop      # 停掉（连后端一起）
```

它把后端拉成**无控制台、无窗口**的后台进程，输出**实时逐行**写进 `logs/backend.log`
（每行带时间戳）；进程退出时记下**退出码和存活时长**，然后自动重新拉起；
连续快速失败 3 次就停下来报错，不刷屏。只用标准库，不引新依赖。

⚠️ 后台进程必须用 `pythonw.exe` 启动，不能用 `python.exe`：uv 建的 venv 里
`python.exe` 是跳板程序，会再拉一层真实解释器，**那一层会新建一个控制台窗口**，
于是就有了「关掉一个黑窗→后端死→守护进程又拉起一个新的黑窗」的鬼打墙。
`quiet_python()` 里记了实测对照表。另外 `--stop` 除了按 PID 文件停，还会按端口
把「守护进程已死但 uvicorn 还在」的孤儿收掉。

## 使用流程

1. 把视频/音频拖进窗口（桌面版，立即开始转录；一次拖多个会自动排队），或点「选择视频 / 音频文件」后点「开始转录」
2. **① 语音转录**：进度条走完，表格里出现「时间 / 原文」，可以直接改正文里的错字（改完再提交翻译）；开了「自动保存」且视频同目录**还没有字幕**时，会先落一份原文版——已有字幕（比如上次的成品双语）不会被无译文的原文版覆盖，等翻译完成的双语版来替换
3. **② 字幕翻译**：选目标语言，点「提交翻译」——把表格里（含你的修改）的字幕交回后端翻译
4. 翻译进度条走完，表格补上「译文（可编辑）」，同样可以直接改
5. **自动保存**：翻译完成时按所选「格式」把字幕写到源文件同目录，文件名与视频同名（`视频名.ass`），PotPlayer 打开同目录的视频会自动加载
6. 默认「双语 ASS」——**译文在上、原文在下**，字号刻意做小（1080p 下主行 36px、副行 30px），细黑边、贴底居中，港片那种不占画面的味道
7. 想换纯译文 / 纯原文 / SRT，改「格式」下拉后再存或再导出；导出按钮（双语/译文/原文 × SRT/ASS）都用表格里**当前编辑的内容**
   - 所有格式共享同一套排版纪律：**译文在上、原文在下** + 统一行宽断句（中日韩 30 字、西文 70 字，最多两行）
   - 但字号/描边/贴底位置是 **ASS 独有**的能力，SRT 是纯文本格式存不下这些，渲染效果由播放器决定——要港片样式请用 ASS
8. **随时可取消**：转录或翻译进行中点进度条旁的「取消」；转录被取消/中断后任务会停在断点上，点「继续转录」从上次识别到的位置接着跑，不用重啃整部片子
9. 任务状态与断点存于 `work/{任务id}/job.json`（7 天自动清理）：服务重启后，最近一个未收尾的任务会在打开页面时**自动恢复**（含「继续转录」按钮）；右上角「重置页面」可一键清空界面状态（不影响后台任务）

## 播放器（工作台的核心）

页面顶部那块就是播放器，和转录/翻译同屏：

- **边播边转录**：拖进视频立刻开播，识别出的字幕随进度实时叠在画面上（不用等整段跑完）；
  翻译是流式上屏的，每翻完一批译文就补进画面
- **字幕排版与导出同源**：叠加层用的是导出 ASS 那套港片参数（默认 1080p 基准：主行 36px、副行 30px、
  细黑边 1.8、贴底 30），断句直接取 `layout_segments()`——**屏幕上看到的就是导出的那份**
- **字幕样式可调**：播放器右上角「样式」→ 调主/副行字号、描边、贴底，拖动即时生效，
  停手 350ms 存到 `work/subtitle_style.json`。这套参数由后端统一下发
  （`GET/PUT /api/subtitle-style`），网页、导出的 ASS、Rust 播放器用的是同一份；
  Rust 播放器拉 ASS 流时 ETag 带样式版本号，改完 2 秒内热重载
- **整句微调**：Rust 播放器字幕表每行时间两侧有「−/+」，`Alt+←/→` 调选中行，
  整句平移 0.1 秒（保持时长、不越过下一句起点），停手自动落盘
- **点表格里的时间**跳到该句；播放时当前句在表格里高亮并自动带入视野
- **字幕偏移滑杆**（±2 秒）：ASR 时间轴按字数比例分配，会有系统性早晚，用滑杆校正，值随任务存盘
- **快捷键**：空格 播放/暂停 · ← → 跳 5 秒 · ↑ ↓ 上下句
- **进度条刻度**是每句字幕的位置，一眼看出哪段有字幕、哪段空着
- **浏览器放不了的封装（MKV/AVI 等）**：播放器会提示，点「转成 MP4 播放」——
  先试只换封装不重编码（快），失败才退回重编码（慢）；代理文件在 `work/{任务id}/proxy.mp4`
- 播放器要的文件由后端 `/api/media/{任务id}` 流式吐出（支持 Range，拖进度条精确跳转）

> 网页版只能播上传副本（浏览器安全限制）；桌面版直接播原文件，不复制。

## Rust 播放器（跨端路线）

`rust/player/` 是**另一条线**：用 Rust + libmpv 写的独立桌面播放器（egui 自建界面，不复用 HTML）。
它和上面的网页工作台并存，**Python 管线一点没动**——转录/翻译仍然只跑在本机的 Python 侧。

为什么要有它：网页播放器受浏览器限制（不能直接播 MKV、不能拖任意路径、没法跨端），
Rust 播放器可以在 Windows / macOS / Android 上跑同一套播放逻辑，Python 侧只在有网有卡的机器上跑。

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

后端加 `GET /api/jobs/{id}/subtitles.ass`（实时生成不落盘），播放器用 `sub-reload` 热重载；
手机开工作台、电脑这边当副屏。字幕内容变了就地替换，不打断播放。

### M3（已完成）：render API + 断点记忆

外挂 ASS 由 libass 直接渲染进画面，港片双语样式（译文在上、原文在下）原样保留。
M21 起默认使用更流畅的 mpv 直接渲染；render API 纹理路径保留为实验选项 `--render-api`。

断点记在 `%APPDATA%\subtrans\positions.json`：看满 5 秒才记、距片尾不足 10 秒不记、30 天过期、看完了删断点。

> M3 原本还带一条「鼠标移进画面就浮出来的控制条」（悬浮 HUD）。2026-12-03 按需求删掉了：
> 窗口底部本来就有一条完整控制条（播放/暂停、时间码、音量、字幕刻度），两条并排纯属重复。
> 现在画面里只留画面和字幕。

### M4（已完成）：工作台 ↔ 播放器双向联动

- 播放器把播放位置报回后端（`POST /api/jobs/{id}/playback`），网页端表格高亮跟着挪
- 网页端点某一句 → 后端下 `seek` 指令 → 播放器跳过去（指令用**时间戳**确认，不是序号：
  后端重启后序号会归零，用序号会让播放器误判「已执行过」而永远不跳；指令 30 秒过期）
- 两端统一以**媒体时间轴**为准，跳转时刻由发起方算好，后端不碰偏移

### M5（已完成）：功能声明 + 被 AI 调用

播放器的全部对外能力收在一张表里（`rust/player/src/caps.rs`），三种接入方式都从它派生：

| 入口 | 命令 | 说明 |
|---|---|---|
| `--describe` | — | 打印 JSON 能力清单（功能声明），打完就退出 |
| `--control stdio` | `{"id":1,"cmd":"seek","args":{"time":378}}` | JSON 控制通道，一行一条命令 |
| `--mcp` | MCP `tools/list` + `tools/call` | 标准 MCP 服务器（stdio, JSON-RPC 2.0） |

- 31 条命令（含工作台任务操作）：播放器侧覆盖 `describe` `state` `play` `pause` `toggle` `seek`
  `set_volume` `set_speed` `set_mute` `load_media` `playlist` `playlist_add` `playlist_remove`
  `playlist_move` `load_subtitle` `reload_subtitle` `list_jobs` `set_workbench_job`
  `subtitle_style` `fullscreen` `quit`，另有任务查询/翻译/导出/保存/偏移等命令；
  完整参数以 `--describe` 的 JSON 为准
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
- `job_segments` 默认只给 20 句：AI 的上下文有限，424 句一次塞进去会撑爆
- `seek_to_cue` 走的是**媒体时间轴**：句子起点 + 字幕偏移，和网页端、播放器内部完全一致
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
app/          后端（FastAPI）
  main.py       接口与静态页
  jobs.py       任务队列：两阶段（transcribed → translating），自动存字幕、临时文件清理
  asr_engine.py 引擎注册/卸载调度（Qwen3-ASR 唯一引擎）
  asr_ext.py    Qwen3-ASR（llama.cpp 侧车）：VAD 切段、时间对齐、语言提示
  translator.py llama.cpp 服务管理、逐批翻译（带上下文）、低优先级防卡死
  subtitles.py  SRT / ASS 生成（港片样式，双语译文在上）
  pickers.py    系统文件对话框（取真实路径，不复制）
web/index.html  单页界面（两步式：① 转录 → ② 翻译，双进度条 + 任务列表）
electron/       桌面外壳（Electron）：拖入取真实路径、自动拉起后端
models/
  qwen3-asr-ja/          Qwen3-ASR-1.7B-JA GGUF（现役识别，日语优化）
  qwen3-asr/             原版识别权重（回滚用）
  hy-mt3-7b/             翻译模型 GGUF（腾讯混元 Hy-MT3-7B，专用 MT）
vendor/llama/   llama.cpp（含 CUDA 运行库）
vendor/mpv/     libmpv-2.dll（LGPL 构建）+ mpv 的 C 头文件
rust/player/    Rust 桌面播放器（libmpv 内核 + 自建界面，跨端路线）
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
                uploads/ 网页版上传副本（7 天自动清理）
logs/           运行日志（app.log 自动轮换）
```

### 仓库里有什么、没什么

**入库**：源码（`app/`、`web/`、`electron/`、`rust/player/src/`、`scripts/`）、锁文件
（`Cargo.lock`、`package-lock.json`）、mpv 的 C 头文件（`vendor/mpv/include/`）、
以及 `vendor/mpv/libmpv-2.dll`——它走 **git-lfs**（98MB，GitHub 单文件 100MB 硬限，
LFS 是绕开它的标准做法）。

**不入库**（见 `.gitignore`）：

| 路径 | 为什么 | 怎么补 |
|---|---|---|
| `models/` | 9.4GB 的 GGUF 权重 | `scripts/dl_gguf.py` |
| `vendor/llama/` | 806MB 的 llama.cpp + CUDA 运行库，跟着 CUDA 版本走 | 按下方「重新下载模型」一节自行放置 |
| `work/` | 真实任务数据（媒体、字幕产物、job.json），是用户数据 | 无需补 |
| `logs/`、`*.log`、`*.err` | 运行日志 | 无需补 |
| `.venv/`、`node_modules/`、`rust/player/target/` | 依赖与构建产物 | `pip install -r` / `npm i` / `cargo build` |
| `ui-*.png` | 界面截图（部分含影视画面），只在本机留档 | 无需补 |

克隆后要跑起来，缺的是 `models/`、`vendor/llama/` 和一个 Python 虚拟环境；
`vendor/mpv/libmpv-2.dll` 会随 LFS 一起下来（需要 `git lfs install`）。

## 环境变量

| 变量 | 默认 | 说明 |
|---|---|---|
| `SUBT_PORT` | 8765 | Web 服务端口 |
| `SUBT_ASR_PORT` | 8091 | Qwen3-ASR 侧车服务端口 |
| `SUBT_MT_PORT` | 8090 | 翻译服务端口 |
| `SUBT_MT_MODEL` | models/hy-mt3-7b/…gguf | 翻译模型路径 |
| `SUBT_MT_CTX` | 4096 | 翻译上下文窗口（与拆批预算联动；加大需同步评估显存） |
| `FFMPEG_BIN` / `FFPROBE_BIN` | PATH 或 C:\ffmpeg-… | ffmpeg / ffprobe 路径 |

## 说明与限制

- 定位是本机自用：不对外服务、不做远程上传，选文件靠系统对话框直接拿路径，不复制原文件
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
- 任务历史保存在 `work/*/job.json`（保留 7 天），重启服务后列表还在；已保存到磁盘的字幕不受影响

## 测试

```powershell
# 纯函数单元测试（字幕格式、翻译解析、分句等）
.venv\Scripts\python.exe scripts\test_units.py

# 端到端冒烟（需先起服务，跑真实模型：转录+翻译+导出+取消续跑）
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
