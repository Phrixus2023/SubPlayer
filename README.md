# SubPlayer

**Local, fully offline speech transcription · subtitle translation · playback workbench**

Drop a video in and it plays. Click **New transcript** and it transcribes while you watch; skim the source lines, fix the typos, then hit **Translate** and watch the translation stream in batch by batch. The result is written as a bilingual `.ass` next to your video and reloaded automatically the next time you open it.

Your media never leaves its original path — nothing is copied, nothing is uploaded, no server is involved.

Windows 10/11 · Rust + egui + libmpv for the UI · Python backend bound to `127.0.0.1` only · llama.cpp for local inference

**Download:** [latest SubPlayer installer](https://github.com/Phrixus2023/SubPlayer/releases/latest) (Windows, about 295 MB; Python runtime, ffmpeg, OCR weights and the music engine included; model weights download in-app).

**English** · [中文](README.zh-CN.md)

![Workbench: player on the left, subtitle table on the right](docs/images/main-workbench-0.9.5.png)

The UI ships in 11 languages and you can switch at any time in Settings. The same workbench, in English:

![English UI: Subtitle list · 52 lines, Time / Original / Translation in the table](docs/images/main-workbench-en-0.9.5.png)

## What makes it different

- **The player *is* the workbench.** No web version, no Electron, no "export first, then open it in something else". Subtitles are drawn over the picture while transcribing, translations are merged in as each batch lands, and you fix lines directly in the table before translating them.
- **Two stages, models never compete for VRAM.** Transcription loads only the ASR model and unloads it immediately; the translation model is only started when you submit a translation job, and it is unloaded when done. An 8 GB laptop GPU can get through a full feature film precisely because the two models are never resident at the same time.
- **Streaming translation.** You don't wait for the whole file: progress and translations refresh batch by batch, so a 40-episode series can be watched and translated in parallel.
- **Resumable.** Cancel, crash, or shut down and it stops on a ~20 s window boundary; hit **Continue** and it picks up from there instead of re-chewing the whole file.
- **One layout discipline.** On-screen subtitles and the exported ASS share the same parameters and line-breaking rules (30 CJK characters, 70 Latin characters per line, max two lines), so what looks right on screen looks the same in the file.
- **Text burned into the picture is capturable.** One click reads the frame for hard subtitles and signs, or the whole film can be scanned automatically (one frame every 2 seconds); the result becomes **its own track and never overwrites an existing line**, can be dragged into place, and is remembered in `.ass.ocr.tsv` alongside the subtitles.
- **Local music generation too.** The Music tab turns the centre into a generation view (caption, lyrics, duration, BPM, key, time signature). It runs on a bundled GGUF engine over Vulkan — no torch, no second runtime — and the result is a local mp3 in the same list you play from.

## Interface

The settings card pulled out by the top-bar button (native GDI popup, outside egui's paint budget):

![Settings menu](docs/images/settings-menu-0.9.5.png)

The model page lists every weight it *should* have; missing ones download with a single click (ModelScope → HF mirror → HuggingFace, three-source probing with resumed shards). The rows above it are this machine's runtime environment and VRAM budget:

![Model settings: recognition / translation / music groups, each row showing size, GGUF format, GPU or CPU, and a delete button](docs/images/model-settings-0.9.5.png)

## Three ways to edit subtitles

Subtitles aren't something you "tweak before exporting" — they are the working object in the window. Three views, each with its own job, switchable at any time (Settings → **Subtitles**, or `T`):

**① Subtitle table (list) — the whole film on one screen, fix line by line**

- Four columns `# / Time / Original / Translation`; click the time to jump to that line; while playing, the current row is highlighted and auto-scrolls
- Edit original or translation right in the cell; **Find** jumps, **Replace** batch-edits (unify names and catchphrases in one go)
- The `−/+` buttons either side of each time shift the whole line by 0.1 s (`Alt+←/→`), preserving duration and never crossing a neighbour
- The **offset** field corrects the entire ASR timeline, resettable in one click
- Best for line-by-line proofreading, batch replacement, bilingual comparison

**② Timeline (block track) — see the timing relationships, drag blocks to change rhythm**

- Switch to this mode and the control bar is raised into a timeline: a ruler strip on top, a block track below, one block per line
- Drag the middle of a block = shift the whole line; drag its left/right edge = change in/out point (stretch)
- Magnetic snapping within 6 px of a block's edges, so you can't accidentally leave a gap or crush the next line
- Scroll-wheel zoom: all the way in to a 1 s window, all the way out to the whole film
- Right-click empty space to **add a subtitle block**, right-click a block to **split this line** — that's where you patch missed lines and cut long ones
- Best for fixing ±0.3 s ASR drift, handling overlaps, and re-timing to the cut

![Timeline editing: ruler strip + block track, the highlighted block is the current line](docs/images/timeline-edit-0.9.5.png)

You can also edit in place over the picture: click a displayed subtitle, type, press Enter — with a **Split** button next to it to turn one line into two.

**③ Text in the picture (OCR) — burned-in subtitles, signs, title cards**

- **OCR** in the toolbar (or `O`) reads the frame at the playhead at the higher detection resolution; **Scan whole film** walks the entire file one frame every 2 seconds with a progress readout you can stop at any time, without disturbing playback
- Results land on their own **Screen text** tab and **the dialogue table is untouched**: index / time / original / translation, editable in place, retimeable with the handles, right-click to delete or re-translate that one record, or translate the whole tab at once
- They are also drawn over the picture at the detected box: drag to move, right-click to delete
- They persist with the subtitles (`<subtitle>.ocr.tsv` next to a local file, inside the task record for job subtitles), and exporting ASS merges them into the same file under their own `ScreenText` style

## Playlist and live list

The handle on the right opens three tabs: **Play / Live / Music**. Audio files sit in the Play tab next
to videos and are marked with a ♪ prefix:

- **Drag to reorder**: hold a card, drop it on another card, the list swaps immediately; audio and video share one page, so they mix freely
- Click a title to play; the right-click menu offers transcribe, open task, cancel / resume, remove from list, close current task
- "Remove from list" also clears that file's transcription task record; the video and saved subtitle on disk are left alone
- Each live row is one stream address, with a status dot for on air / off air / unreachable; right-click for auto-record and delete
- Under the Live tab there are three sub-tabs — **Live / TV / Radio** — each with its own list and never mixed: **Live** holds only the short-video rooms you add yourself, **TV** is the presets of the CCTV channels, **Radio** is the CNR FM stations. One click starts playback; TV and Radio need no URLs of your own

Each of the three has its own stage: Live shows the LIVE waiting state, TV opens the channel straight away, Radio is a receiver panel (spectrum bars driven by the actual audio, an FM tuning dial, and the live bitrate in the bottom-left corner):

![Live: only the short-video rooms you added yourself](docs/images/live-shortvideo-0.9.5.png)

![TV: preset CCTV channels, click one to start watching](docs/images/live-tv-0.9.5.png)

![Radio: spectrum bars plus an FM tuning dial, live bitrate bottom-left](docs/images/live-radio-0.9.5.png)

## Music generation

The **Music** tab is not only a list — switching to it swaps the centre for the generation view: caption, lyrics, duration, BPM, key and time signature on the left, service state and the song list on the right.

- **Engine:** bundled `audiocpp_server` (audio.cpp, GGUF + Vulkan). Nothing to install, no PyTorch, no Python inference stack; it can fall back to CPU when VRAM is short
- **Weights are not in the installer:** Settings → Models → Music generation offers **Q8_0 (6.3 GB, most accurate lyrics)** and **Q4_0 (4.6 GB, tight VRAM)**, downloaded from ModelScope → HF mirror → HuggingFace. A downloaded row reads “ready”, the one loaded by the engine reads “in use”
- **Generation:** fill in a caption (lyrics optional), default 3 minutes; tick “score first” to have ABC notation written before rendering, viewable and exportable as `.abc`
- **Results:** converted to mp3 under `work/music/songs`, played from the shared bottom control bar; right-click for rename, wav / flac export, score export, folder, delete
- **VRAM discipline:** the engine holds 5–6 GB, so it stops itself after about 30 s idle and hands VRAM back to the player and to ASR/MT; click the service button again when you want more

![Music generation: caption and lyrics on the left, the service switch and the song list on the right](docs/images/music-page-0.9.5.png)

## Quick start

### Prerequisites

- Windows 10/11, NVIDIA GPU + driver (needed by llama.cpp's CUDA/Vulkan build)
- [Rust](https://rustup.rs/) (to build the player)
- Python 3.11+ (HTTP service, see `requirements.txt`; Silero VAD comes via faster-whisper, the inference sidecar ships with the project config)
- ffmpeg / ffprobe (audio extraction, transcoding), on `PATH` or pointed to by `FFMPEG_BIN` / `FFPROBE_BIN`

### 1. Build the player

```
cd rust\player
cargo build --release --bin subplayer
```

Output: `rust\player\target\release\subplayer.exe`

### 2. Python environment

```
python -m venv .venv
.venv\Scripts\pip.exe install -r requirements.txt
```

### 3. Fill in the three things that are not in the repo

| Missing | Where | How to get it |
| --- | --- | --- |
| `libmpv-2.dll` | `vendor/mpv/` | Already tracked as a plain 98.3 MB blob — a normal `git clone` gets it, no Git LFS needed |
| Inference engine | `vendor/llama/` | Grab a llama.cpp release from [Releases](https://github.com/ggml-org/llama.cpp/releases): `bin-win-vulkan-x64` (~107 MB, what the installer uses) or `bin-win-cuda-*` (faster, but ~800 MB of CUDA runtimes). Unpack the whole build directory into `vendor/llama/` and make sure `llama-server.exe` is there |
| Model weights | `models/` | **Recommended**: after launch, Settings → **Models**, click Download on the missing ones. Or `scripts\dl_gguf.py <direct-url> <dest>` by hand |
| Music engine | `tools/audiocpp/dist/` | audio.cpp build: `audiocpp_server.exe` (Vulkan backend) plus `backend.txt` containing `vulkan` and the MSVC/Vulkan DLLs that sit beside it. Too large for the repo (100 MB single file) |
| FunASR sidecar | `vendor/funasr/` | `llama-funasr-cli.exe` (CPU) and its siblings — only needed for the Fun-ASR-Nano engine |

Model list:

- `models/qwen3-asr/` — Qwen3-ASR-1.7B (GGUF Q8\_0, about 2.0 GB, multilingual ASR, GPU)
- `models/fun-asr-nano/` — Alibaba Fun-ASR-Nano (encoder + Qwen3-0.6B + FSMN-VAD, about 1.2 GB, zh/en/ja + Chinese dialects, CPU-only)
- `models/hy-mt3-7b/` — Tencent Hunyuan Hy-MT3-7B (GGUF Q4\_K\_M, about 4.8 GB, dedicated MT, Apache 2.0, GPU)
- `models/hy-mt3-1.8b/` — Tencent Hunyuan Hy-MT3-1.8B (GGUF Q4\_K\_M, about 1.3 GB, lightweight MT for tight VRAM, GPU)
- `models/ace-music-v1-flash/` — ACE Music v1 Flash (GGUF: `-q8_0` about 6.3 GB or `-q4_0` about 4.6 GB, song generation, GPU over Vulkan). Download both from Settings → Models → Music generation; the installer ships neither

### 4. Launch

```
scripts\start.bat
```

or:

```
.venv\Scripts\python.exe scripts\start.py
```

The launcher does exactly two things: find `subplayer.exe`, start it, and forward the arguments. The Python backend is hosted on demand by the player (it starts automatically when the tree has `vendor\python` or `.venv`, and is reaped on exit) — **you don't need to start uvicorn yourself**. Release builds use the bundled full interpreter in `vendor\python` (dependencies and the MSVC runtime live inside it, so it runs wherever it is copied); a source tree falls back to `.venv`.

The player **starts the backend before it opens the window**: if the first attempt fails it leaves one short sentence (“the backend has not come up yet; retrying in the background — local playback is unaffected”) instead of a wall of connection errors, then retries every 5 s while local playback keeps working. Missing weights are reported as one sentence starting “还没有可用模型” (no usable model: download it in Settings → Models) rather than the backend's raw error. Details on persistent failure live in `logs/player-backend.log`.

Double-clicking `subplayer.exe` also works; you just lose transcription / translation / job endpoints (local playback is unaffected).

## Workflow

1. **New transcript**: Settings → **New transcript…**. The target is whatever the player currently has open (path is prefilled); pick source language, ASR engine, save format, and hit **Start**. You can also drag a file into the window — that only plays it; a job is created only if **Create a transcript job on drop** is checked.
2. **① Transcribe**: progress and stage show in the top bar and the task centre. The table fills with **Time / Original**; fix typos right there — **fix the source before translating**, it makes a large difference in output quality.
3. **② Translate**: pick the target language in the table and click **Translate to …**. The table content (including your edits) goes to the local backend and is translated batch by batch; each batch carries the previous batch's tail as context so terminology stays consistent.
4. **Bilingual on screen**: on-screen subtitles refresh live during translation, and the table fills in translations line by line.
5. **Auto-save**: default is **bilingual ASS** — translation on top, original below, written next to the video under the same name (`<video>.ass`). Use **Save as…** if you don't want to overwrite.
6. **Fine-tuning**: the `−/+` buttons beside each time shift the whole line by 0.1 s (`Alt+←/→` works too); the offset field corrects the ASR timeline globally; click a time to jump, and the current line is highlighted and followed automatically during playback.

Shortcuts: `Space` play/pause · `←/→` seek 5 s · `↑/↓` volume · `T` toggle the subtitle table · `Ctrl+F` find (a focused text field takes precedence).

## Layout

```
app/              local backend (Starlette, 127.0.0.1 only)
  main.py            jobs, media Range, subtitles, styles, live streams
  jobs.py            two-stage queue (transcribed → translating), auto-saves subtitles
  asr_ext.py         Qwen3-ASR sidecar: VAD 20 s windows, time alignment, language anchoring
  translator.py      translation service management + batched MT (context-aware, budget-split)
  subtitles.py       SRT / ASS export and layout (bilingual HK-film style)
  live.py            Douyin live-stream resolution (auth and risk control live here)
  ocr_engine.py      single-frame OCR (PP-OCR, weights in models/ocr)
rust/player/       the only UI and workbench (Rust + egui + libmpv)
  src/main.rs        event loop, CLI, shortcuts, UI assembly
  src/ui.rs          top bar / control bar / subtitle table / find bar / playlist
  src/settings_float.rs  settings card (native GDI popup)
  src/caption_edit.rs    in-place editing layer over the picture
  src/ocr.rs         on-picture text: persisting and rendering OCR notes
  src/yao_apps.rs    Yao host supervision (peer count)
  src/engine.rs      Engine trait + libmpv implementation (swap cores by adding one impl)
  src/caps.rs        capability table: command list and dispatch (single source of truth for --describe / control channel / MCP)
scripts/           launcher, model download, unit tests and e2e smoke
work/              one directory per job: job.json (state + subtitles, survives restarts)
vendor/mpv/        libmpv (LGPL build) + C headers
vendor/llama/      llama.cpp server and CUDA runtimes
models/            GGUF weights
docs/              design notes and language / model inventory
```

Not in the repo: `models/`, `vendor/llama/`, `work/`, `logs/`, `.venv/`, `rust/player/target/` (see `.gitignore`).

## Environment variables

| Variable | Default | Meaning |
| --- | --- | --- |
| `SUBT_PORT` | 8765 | Backend port; bind address is fixed at `127.0.0.1`. `start.py` turns it into `--workbench-url` |
| `SUBTRANS_LOCAL_BASE` | the backend's own port | Origin the backend uses for its **self-calls** (spectrum ffmpeg, recording readback, local URLs handed to mpv). The player sets it when spawning the backend, so a backend pushed to 8766/8767 still talks to itself and keeps working |
| `SUBT_ASR_PORT` | 8091 | ASR sidecar port |
| `SUBT_MT_PORT` | 8090 | Translation service port |
| `SUBT_MT_MODEL` | `models/hy-mt3-7b/…gguf` | Translation weight path |
| `SUBT_MT_CTX` | 4096 | Translation context window, coupled to the batch budget |
| `SUBT_ASR_DEVICE` | `cuda` | Set to `cpu` for pure CPU (very slow; only for accepting the pipeline without a GPU) |
| `FFMPEG_BIN` / `FFPROBE_BIN` | PATH | ffmpeg / ffprobe paths |

## Measured results and known limits

The three language inventories (11 UI / 28 transcription / 102 translation), model and VRAM details are in [`docs/语言与模型.md`](docs/语言与模型.md). Here we only cover speed and the sharp edges.

RTX 2070 Max-Q 8 GB / i7-9750H / 12 threads: 30 s of Japanese speech → 19 s to transcribe (including model load); 15 lines translated in 11.5 s (including service start). With the Vulkan build the figures are about 20 % slower (54.6 s for a 100-line batch vs 45.6 s on CUDA), at less than a fifth of the disk footprint.

Limits (all real, stated up front so you don't trip over them):

- **Timeline accuracy**: Qwen3-ASR emits no word-level timestamps; times are distributed over VAD speech segments by character count, so fast cuts can drift by ±0.3 s. That is exactly what line shifting and global offset are for.
- **Language detection**: auto-detect is easily fooled by short clips and pure music; specifying **source language** is the most reliable (and even then a system message anchors the language, so moans and short utterances aren't transliterated into Chinese onomatopoeia).
- **Onomatopoeia**: breathing and background music are sometimes looped into one long "mmm mmm mmm…"; the tool folds and re-splits it by sentence, drops lines that are purely onomatopoeic (≥4), and keeps short acknowledgements.
- **Resume granularity**: progress advances in ~20 s windows, so a cancel can lag by one window; after a crash the boundary may leave a few-second gap.
- **Platform**: Windows only. The pipeline depends on Windows ffmpeg, the llama.cpp CUDA runtimes and libmpv; there are no porting plans.
- **Scope**: personal, local use. No web workbench, no LAN sharing, no remote uploads. Moving machines means installing a fresh copy there.
- **Live streams**: Douyin resolution depends on the platform's auth and risk control and may break at any time — an experimental feature.
- **What OCR trades off**: manual **OCR** reads only the frame at the playhead, at higher precision; **Scan whole film** samples one frame every 2 seconds and needs the same text on two consecutive frames before it records anything, so a momentary flash can be missed and pure digits/symbols are dropped as debris. Clean, high-contrast static text works best; scrolling credits, motion blur and low-res frames will mangle characters, so treat it as a first pass and fix records afterwards.

## Release

```
powershell -File scripts\release.ps1 -Version 0.9.8
```

One command does the whole chain: bump the version in `Cargo.toml` and `installer/subplayer.iss`, rebuild the player, stage `dist/SubPlayer`, run the `scripts/check_dist.py` release self-check (manifest, forbidden files, PE import dependencies, isolated bundled-Python imports, sidecar launches, libmpv load, Cohere entry), compile the Inno Setup installer, then verify it. Verification installs silently into `.tmp\relcheck-<ver>` (never your real install directory), launches it with a blank `APPDATA` / `LOCALAPPDATA` / `USERPROFILE` so it behaves like a fresh machine, checks the backend endpoints (model list still empty, music engine present but weights missing, TV/radio presets, port autonomy), then reinstalls **while the player is still running** — the upgrade path that used to fail because the leftover `pythonw`/`yaoapp` locked `vendor\python` — confirms the interpreter survived, uninstalls, restores your existing uninstall record and Start-menu shortcut, and confirms the copy you already have is byte-identical. Flags: `-NoVerify` (package only), `-OnlyVerify` (re-verify an existing installer).

## Tests

```
# pure-function unit tests (subtitle formats, translation parsing, sentence splitting, cleanup rules)
.venv\Scripts\python.exe scripts\test_units.py

# player unit tests
cd rust\player; cargo test --release --bin subplayer

# end-to-end smoke: first start the test endpoint on 127.0.0.1:8790 in another terminal
.venv\Scripts\python.exe -m uvicorn app.main:app --host 127.0.0.1 --port 8790
.venv\Scripts\python.exe scripts\test_e2e.py
```

## License

MIT, see [LICENSE](LICENSE).

Dependency licences: libmpv is an **LGPL build** (keep its licence notice when redistributing; it does not require this repository to be open source), llama.cpp is MIT, Hy-MT3-7B weights are Apache 2.0, Qwen3-ASR weights follow their upstream licence.

The film and TV frames in the screenshots are only there to demonstrate layout; copyright belongs to the respective rights holders.
