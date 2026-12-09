# SubPlayer

**本地离线语音转录 · 字幕翻译 · 播放工作台**

一个片子拖进来就能播；点「新建转录」边转边看字幕，人工过一遍原文，再点「翻译成中文」， 译文逐批流式上屏，最后按双语排版存成 `.ass` 到视频同目录，下次打开自动加载。

媒体文件全程留在本机原路径，不复制、不上传、不经过任何服务器。

Windows 10/11 · Rust + egui + libmpv 做界面 · Python 后端只监听 `127.0.0.1` · llama.cpp 本地推理

**中文** · [English](README.en.md)

![工作台：左边播放，右边字幕表](docs/images/main-workbench.png)

界面支持 11 种语言，在设置里随时切换。同一个工作台切到 English 后：

![英文界面：顶栏 Done · 39 lines · Translated，字幕表 Time / Original / Translation](docs/images/main-workbench-en.png)

## 它和其他字幕工具不一样的地方

- **播放器就是工作台**：没有网页版、没有 Electron、没有"先导出再丢给别的播放器"。转录时字幕实时叠在画面上，翻译每完成一批就补进去，改错字时直接在表格里改，改完再翻译。
- **两段式，模型不抢显存**：转录时只加载识别模型，转完立即卸载；点「提交翻译」才拉起翻译模型，翻完再卸载。8GB 笔记本显卡能把一整部片子跑完，靠的就是"两个模型从不同时驻场"。
- **流式翻译**：不等整部翻完，进度和译文边跑边刷，几十集的片子也能先看后面的。
- **断点续跑**：取消、崩溃、关机都停在约 20 秒的窗口边界，点「继续转录」接着跑，不重啃全片。
- **排版纪律统一**：画面字幕和导出的 ASS 共用同一套参数与断句规则（中日韩 30 字、西文 70 字一行，最多两行），不会出现"屏幕上看挺好、导出来变样"。

## 界面

顶栏设置按钮拉出的菜单卡片（原生 GDI 浮窗，不占 egui 绘制预算）：

![设置菜单](docs/images/settings-menu.png)

模型页把"本该有的权重"全列出来，缺的直接点下载（魔搭 → HF 镜像 → HuggingFace 三源探测，分片续传），上面那几行是当前机器的运行环境和显存预算：

![模型设置](docs/images/model-settings.png)

## 两种字幕编辑方式

字幕不是"导出前改一改"，而是在窗口里当工作对象来编辑，两种视图各有分工，随时切换（设置 →「字幕」，`T` 键直接开字幕表）：

**① 字幕表（列表）——一屏看全集，按句改字**

- 四列 `# / 时间 / 原文 / 译文`，点时间跳到该句；播放时当前行高亮并自动跟随
- 格子里直接改原文或译文；「查找」跳转、「替换」批量改（专名、口头禅一次统一）
- 每行时间两侧的 `−/+` 整句平移 0.1 秒（`Alt+←/→`），保持时长、不越过相邻句
- 表格里的「偏移」数值整体校正 ASR 时间轴，可一键重置
- 适合逐句校对、批量替换、对照双语

**② 时间轴（块轨）——一条轨道看时间关系，拖块改节奏**

- 切到这个模式，控制栏整块抬高成时间轴：上面是刻度带，下面一条块轨，每句一个块
- 拖块中间 = 整句平移；拖块的左缘/右缘 = 改入点/出点（伸缩时长）
- 块首尾 6px 内磁性吸附，不会一不小心拖出空隙或压住邻句
- 滚轮缩放：最放大 1 秒窗口，最缩小整片，看局部节奏或全局分布
- 右键空白处「新建字幕块」，右键块「拆分这一句」——补漏句、切长句都在这里做
- 适合修 ASR 的 ±0.3 秒偏差、处理叠话、按镜头节奏重排

![时间轴编辑：刻度带 + 块轨，播放头右侧高亮的是当前句](docs/images/timeline-edit.png)

画面上还能就地编辑：点正在显示的字幕直接改字，回车生效，旁边有「拆分」按钮把一句切成两句。

## 快速开始

### 前置

- Windows 10/11、NVIDIA 显卡 + 驱动（llama.cpp 的 CUDA 或 Vulkan 版都需要）
- [Rust](https://rustup.rs/)（构建播放器）
- Python 3.11+（HTTP 服务见 `requirements.txt`；Silero VAD 由 faster-whisper 提供，模型推理侧车随项目配置）
- ffmpeg / ffprobe（抽音轨、转码用），PATH 里能找到，或用 `FFMPEG_BIN` / `FFPROBE_BIN` 指定

### 1. 构建播放器

```
cd rust\player
cargo build --release --bin subplayer
```

产物：`rust\player\target\release\subplayer.exe`

### 2. Python 环境

```
python -m venv .venv
.venv\Scripts\pip.exe install -r requirements.txt
```

### 3. 补齐不入库的三样东西

| 缺什么 | 在哪 | 怎么补 |
| --- | --- | --- |
| `libmpv-2.dll` | `vendor/mpv/` | 按普通二进制入库（98.3MB），`git clone` 直接就有，不需要 Git LFS |
| 推理引擎 | `vendor/llama/` | 下 [llama.cpp Releases](https://github.com/ggml-org/llama.cpp/releases) 的 `bin-win-vulkan-x64`（约 107MB，安装包用的就是这个）或 `bin-win-cuda-*`（更快，但 CUDA 运行库 800MB+）；整个 build 目录解压进 `vendor/llama/`，确认 `llama-server.exe` 在 |
| 模型权重 | `models/` | **推荐**：启动后设置菜单 →「模型」，缺的直接点「下载」；也可用 `scripts\dl_gguf.py <直链> <保存路径>` 手动下 |

模型清单：

- `models/qwen3-asr/` — Qwen3-ASR-1.7B（GGUF Q8\_0，约 2.0GB，多语言识别）
- `models/hy-mt3-7b/` — 腾讯混元 Hy-MT3-7B（GGUF Q4\_K\_M，约 4.8GB，专用机器翻译，Apache 2.0）

### 4. 启动

```
scripts\start.bat
```

或：

```
.venv\Scripts\python.exe scripts\start.py
```

启动器只做两件事：找到 `subplayer.exe` 拉起、把参数原样传过去。Python 后端由播放器按需托管（源码树和 `.venv` 可用时自动起，退出时一并回收），**不需要先手动开 uvicorn**。

直接双击 `subplayer.exe` 也能用，只是转录/翻译/任务接口会不可用（本地播放不受影响）。

## 使用流程

1. **新建转录**：设置菜单 →「新建转录…」。转录对象就是播放器里当前在播的文件（路径自动带入），选源语言、识别引擎、保存格式，点「开始转录」。也可以把文件拖进窗口——默认只播放，勾了「拖入时创建转录任务」才会建任务。
2. **① 转录**：进度和阶段显示在顶栏与任务中心。打开的表格出现「时间 / 原文」，可以直接改错字——**先改原文再翻译**，翻译质量差别很大。
3. **② 翻译**：在字幕表选目标语言，点「翻译成…」。表格里的内容（含你的修改）交回本机后端逐批翻译，每批自动带上上一批结尾做上下文，译名前后一致。
4. **双语上屏**：翻译过程中画面字幕实时刷新，表格逐条补入译文。
5. **自动保存**：默认「双语 ASS」，译文在上、原文在下，写到视频同目录同名文件（`视频名.ass`）。不想覆盖就「另存为…」。
6. **微调**：每行时间两侧的「−/+」整句平移 0.1 秒（`Alt+←/→` 也可），表格里的偏移数值整体校正 ASR 时间轴；点时间跳转，播放时当前句自动高亮跟随。

快捷键：`空格` 播放/暂停 · `←/→` 跳 5 秒 · `↑/↓` 音量 · `T` 开关字幕表 · `Ctrl+F` 查找（输入框聚焦时优先当文字输入）。

## 目录

```
app/              本机后端（Starlette，仅 127.0.0.1）
  main.py           任务、媒体 Range、字幕、样式、直播等接口
  jobs.py           两阶段任务队列（transcribed → translating），自动存字幕
  asr_ext.py        Qwen3-ASR 侧车：VAD 切 20s 窗口、时间对齐、语言锚定
  translator.py     翻译服务管理 + 逐批翻译（带上下文、按预算拆批）
  subtitles.py      SRT / ASS 导出与排版（港片双语样式）
  live.py           抖音直播解析（鉴权与风控在这一层）
rust/player/      唯一界面与工作台（Rust + egui + libmpv）
  src/main.rs       事件循环、命令行、快捷键、界面拼装
  src/ui.rs         顶栏/控制栏/字幕表/查找栏
  src/settings_float.rs  设置菜单卡片（原生 GDI 浮窗）
  src/caption_edit.rs    画面字幕就地编辑层
  src/engine.rs     Engine trait + libmpv 实现（换内核只加一个实现）
  src/caps.rs       能力表：命令清单与分发（--describe / 控制通道 / MCP 的唯一事实源）
scripts/          启动器、模型下载、单元测试与端到端冒烟
work/             每个任务一个目录：job.json（状态+字幕，重启可恢复）
vendor/mpv/       libmpv（LGPL 构建）+ C 头文件
vendor/llama/     llama.cpp 的服务端与 CUDA 运行库
models/           GGUF 权重
docs/             设计稿与语言/模型清单
```

不入库的：`models/`、`vendor/llama/`、`work/`、`logs/`、`.venv/`、`rust/player/target/`（见 `.gitignore`）。

## 环境变量

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `SUBT_PORT` | 8765 | 后端端口，监听地址固定 `127.0.0.1`；`start.py` 会转成 `--workbench-url` |
| `SUBT_ASR_PORT` | 8091 | 识别侧车端口 |
| `SUBT_MT_PORT` | 8090 | 翻译服务端口 |
| `SUBT_MT_MODEL` | `models/hy-mt3-7b/…gguf` | 翻译权重路径 |
| `SUBT_MT_CTX` | 4096 | 翻译上下文窗口，与拆批预算联动 |
| `SUBT_ASR_DEVICE` | `cuda` | 设成 `cpu` 走纯 CPU（很慢，只适合没有显卡时验收流程） |
| `FFMPEG_BIN` / `FFPROBE_BIN` | PATH | ffmpeg / ffprobe 路径 |

## 实测与已知限制

三套语言清单（界面 11 种 / 转录 28 种 / 翻译 102 种）、模型与显存细节见 [`docs/语言与模型.md`](docs/语言与模型.md)。这里只说速度和坑。

RTX 2070 Max-Q 8GB / i7-9750H / 12 线程：30 秒日语语音，转录 19 秒（含模型加载），翻译 15 条 11.5 秒（含服务启动）。同机 Vulkan 版慢约 20%（100 行 54.6 秒，CUDA 版 45.6 秒），体积只有它的五分之一。

限制（都是真的，写在前面省得踩）：

- **时间轴精度**：Qwen3-ASR 不吐词级时间戳，按 VAD 语音段 + 字数比例分配，快切镜头可能有 ±0.3 秒偏差；整句平移和整体偏移就是为此准备的。
- **语言检测**：自动检测对短音频、纯音乐容易误判，指定「源语言」最稳（指定时也用系统消息锚定语种，避免呻吟/短句被音译成中文拟声词）。
- **拟声词**：呼吸声和背景音乐有时被循环复读成一整条"嗯嗯嗯…"，工具会折叠并按句读切开；整行纯拟声（≥4 个）自动丢弃，短应答保留。
- **断点粒度**：以约 20 秒窗口推进，取消最多延迟一个窗口；崩溃恢复时窗口边界可能有几秒缺口。
- **平台**：只支持 Windows。本机管线依赖 Windows 上的 ffmpeg、llama.cpp CUDA 运行库和 libmpv，没有移植计划。
- **定位**：本机自用，不做网页工作台、不做局域网共享，也不提供远程上传。想换机器就在那边重新装一套。
- **直播**：抖音解析依赖平台的鉴权与风控，随时可能失效，属实验功能。

## 测试

```
# 纯函数单元测试（字幕格式、翻译解析、分句、清理规则）
.venv\Scripts\python.exe scripts\test_units.py

# 播放器单元测试
cd rust\player; cargo test --release --bin subplayer

# 端到端冒烟：先另开一个终端起 127.0.0.1:8790 的测试接口
.venv\Scripts\python.exe -m uvicorn app.main:app --host 127.0.0.1 --port 8790
.venv\Scripts\python.exe scripts\test_e2e.py
```

## 许可

MIT，见 [LICENSE](LICENSE)。

依赖许可：libmpv 用 **LGPL 构建**（分发时保留其许可声明即可，不要求本仓库开源）、llama.cpp 为 MIT、Hy-MT3-7B 权重 Apache 2.0、Qwen3-ASR 权重遵循其上游许可。

界面截图里的影视画面仅用于演示排版效果，版权归原片方。
