# Changelog

All notable changes to SubPlayer are recorded here. Dates use the local build date.

**English** · [中文](CHANGELOG.zh-CN.md)

## 0.9.11 — 2026-12-18

Six-stem BS-RoFormer separation, no console flashes, and deleted videos stay deleted.

### Changed

- **Stem separation is now BS-RoFormer-SW six-stem GGUF.** The 180 MB `bs-roformer-sw-q8_0.gguf` runs through the bundled audio.cpp Vulkan runtime and produces vocals, drums, bass, guitar, piano and other — replacing SCNet-XL. It shares the audio.cpp service with ACE Music; `max_loaded_models=1` unloads the idle model when switching, and separation is refused while music is generating or another song is already separating.
- **CUDA ONNX Runtime dependency removed.** SCNet-XL code, weights and its `onnxruntime-gpu` package are gone; the plain CPU `onnxruntime` package stays for OCR. The installer returns to roughly 295 MB instead of growing by ~120 MB for CUDA.
- Packaging self-checks now cover `bs_roformer.json`, the CPU-only onnxruntime build and hidden-console subprocess flags.
- Version 0.9.11.

### Fixed

- **Console windows flashing during transcription, translation, audio generation and recording.** A few helper subprocesses (`ffprobe` duration probing, `ffmpeg` waveform extraction, `netstat` port checks and live-recording remuxing) were launched without Windows `CREATE_NO_WINDOW`. All backend subprocess launches now hide their console windows.
- **Deleted playlist videos reappearing and auto-playing on the next launch.** Removing a video now clears its saved playback position and the explicit `last_played.txt` marker; deleting an associated task also clears `last_job.txt`, so startup no longer falls back to an older recording. A video is only auto-restored if it is still the explicitly recorded last-played video.

## 0.9.10 — 2026-12-17

Subtitle timing accuracy, window restore reliability and subtitle table multi-select.

### Fixed

- **Cohere Transcribe 2 subtitles with badly drifted or overlapping timestamps.** When word timestamps were missing, the fallback restarted at 0 seconds and advanced 0.12 seconds per character instead of using the entry's `offsets.from/to`; this produced long cues starting at zero and many overlapping lines. Missing word timestamps now fall back to the entry bounds, punctuation padding no longer crosses long pauses, filler-only segments are dropped, and segments are normalized (short pieces merged, duplicates filtered, overlaps trimmed).
- **Black video after minimizing and restoring the window.** Windows can report a tiny iconic client size (e.g. 160×28) instead of 0×0 when minimized; the resize handler treated it as a normal resize and scaled the mpv child window off-screen to an oversized rect. Minimized state is now detected with `IsIconic`, scaling is skipped while iconic, and the video host is repositioned, redrawn and asked to repaint the current mpv frame after restore.

### Added

- **Subtitle table multi-select.** `Ctrl+click` toggles rows and `Shift+click` selects a range in the currently visible order (including filtered views); the row number, time and text cells all participate. Selected rows get a clear accent strip.
- **Batch actions for selected subtitle rows.** `Delete` removes all selected rows; the row context menu adds delete selected, retranslate selected, and shift selected ±0.1 seconds. `Alt+←/→` and the row ± buttons shift the whole selection together and refuse the batch atomically if any row would go negative or collide with an unselected neighbour. Editing, caption and timeline row indices stay in sync after batch deletion.

### Changed

- Version 0.9.10.

## 0.9.9 — 2026-12-17

Music generation fixes for the installed build, plus music/video playback isolation.

### Fixed

- **Music generation failing immediately in the installed build.** The bundled audio.cpp Vulkan runtime was the 2026-12-08 v0.9.8 build, which predates ACE Music support and rejected every request with `unsupported model family hint: ace_music`. It is now the official `v0.9.8-mr3-acemusic` Windows x64 Vulkan portable build, shipped with its `ggml*.dll` modules and `model_specs` folder (the non-portable Vulkan build crashed on non-AVX-512 CPUs such as the i7-9750H). Verified end-to-end with both Q8_0 and Q4_0 weights.
- **Generic "service returned no audio" error hiding the real cause.** The backend now parses SSE `error` events from the music engine and reports the actual engine message.
- **Switching from music or multitrack view back to Video kept playing the music.** Returning to the Video tab now stops music and restores the previously open video paused at its last position (with its subtitles); switching to Live clears music; opening a video exits music view. Finished tracks replay from the start, and solo selection in multitrack view supports multiple stems.

### Changed

- Packaging and release manifests now require the split audio.cpp runtime files (`ggml-vulkan.dll`, `ggml.dll`, `model_specs/ace_music.json`, `model_specs/htdemucs_6stems.json`).
- Version 0.9.9.

## 0.9.8 — 2026-12-16

Fixes since 0.9.7 plus a hardened packaging self-check.

### Fixed

- **Cohere Transcribe 2 reporting "missing crispasr.exe" in the installed build.** The installer now ships the `tools/crispasr/vulkan` runtime (`crispasr.exe` and all its DLLs), and the packaging manifest requires it.
- **Sidecars failing to start on clean machines without the VC runtime / Vulkan loader.** Packaging now places the VC runtime DLLs and `vulkan-1.dll` next to each sidecar (llama, FunASR, crispasr, libmpv, audiocpp) and next to `subplayer.exe`, so a fresh Windows install no longer depends on an installed VC++ redistributable or a GPU driver's loader.
- **Transcription status and subtitles not refreshing live.** The workbench status, subtitle, playback-report and waveform URLs went back to origin-form paths (`/api/jobs/...`) the backend understands; they had been built as absolute URLs, so every poll 404'd.
- **Clicking the same timecode after playback moved on didn't seek back.** Seek de-duplication now only applies while the playback position is still near the target.

### Changed

- **New release self-check `scripts/check_dist.py`.** Runs after staging `dist` and before compiling the installer: required-file manifest, forbidden files, version consistency, PE import dependencies, isolated bundled-Python imports, sidecar launches, libmpv load and the Cohere model entry; it runs again after the clean-machine silent install and after the in-place upgrade.
- Version 0.9.8.

## 0.9.7 — 2026-12-16

A visual-polish release on top of 0.9.6, plus a rebuilt About dialog.

### Added

- **Redesigned About dialog.** The native panel now opens with a brand header (app icon, bold name, accent version pill, tagline) followed by three grouped sections — App / Tech stack / Services — with a label column measured from the current language. Version, build time, email and QQ group rows are click-to-copy with a "Copied" toast in the top bar; Network relay is a real pill switch; the footer carries an "Open help" button and a copyright line. Hover highlights and a hand cursor now cover the whole panel.
- **Live / TV / Radio polish.** The sidebar "+" moved ahead of the 直播 / 电视 / 广播 tabs. The radio spectrum was rebuilt as 46 bottom-aligned rounded bars with reflection, falling peak caps and a soft glow, smoothed across frames with separate attack/release timing; the signal lamp pulses with the audio level.
- **Interface typography and layout pass.** HarmonyOS Sans SC is now preferred when installed (falling back to Microsoft YaHei UI / Deng / SimHei). The subtitle toolbar is grouped into two rows, the default subtitle panel is wider with wider text columns, the bottom bar and music panel were cleaned up, and the Model settings and Add-live dialogs were restyled to match the theme.

### Fixed

- **Radio spectrum stuck at zero / TV streams failing to start.** Hardened the live level helper: after a child exits it backs off briefly instead of hammering CreateProcess, reaps only idle workers, keeps the age counter non-negative and guards its worker threads against transient OS errors.

### Changed

- The About page version now follows `Cargo.toml`; the build timestamp is shown on its own row to the minute.

## 0.9.6 — 2026-12-15

A small follow-up to 0.9.5: window resizing, live URL resolution and model download verification.

### Fixed

- **Black bands while resizing the window.** Edge dragging used to go through the OS modal sizing loop, which stalled the whole event loop until the mouse was released — the GL surface and the mpv child window stayed at the old size. The main loop now repositions the window itself every frame from the cursor position, so layout and painting follow the new size in the same frame and the window really tracks the mouse.
- **The middle of the left/right edges could not be dragged.** The mpv video is a separate child HWND that swallows mouse presses, so the side bands got nothing when the video spanned the full width. Presses are now picked up by a global hit test, so all eight edges work (disabled while maximized or fullscreen).
- **Some Douyin live rooms would not play.** When the resolver returned both FLV and HLS the room was always routed to the HLS rewrite, so the "FLV failed, fall back to HLS" branch never ran; routing now looks only at whether the direct URL itself is an m3u8.
- **Hardened live URL resolution.** Direct URLs only accept http/https (no more `file://` treated as a playable source); cached resolutions are returned as copies so concurrent lookups cannot overwrite `room_id`; an https URL is no longer tried twice under the same address; stale entries are pruned once the cache exceeds 32.
- **Model downloads verify integrity.** Every weight carries its official sha256, checked chunk by chunk while merging; a mismatch deletes the merged file and reports an error.

### Changed

- **API query parameters are coerced by type**: query strings become bool / int / float according to the annotation, invalid values return 422.
- **Pinned dependency versions**: numpy / soundfile / psutil are pinned so the bundled Python runtime matches the dev environment.
- Internally, duplicate Win32 declarations across nine floating-window modules were consolidated into `win32.rs` (no behaviour change), Rust build warnings are back to zero, and a set of backend unit tests was added.

## 0.9.5 — 2026-12-15

Everything since 0.8.0. 0.9.0 – 0.9.4 were intermediate builds of the same stretch of work, so their changes are folded in here.

### Added

- **Local music generation.** The Music tab turns the centre of the window into a generation view: caption, lyrics, duration, BPM, key and time signature. It runs on a bundled `audiocpp_server` (audio.cpp, GGUF weights over Vulkan — no PyTorch), with **ACE Music v1 Flash** downloaded in settings as **Q8_0 (6.3 GB)** or **Q4_0 (4.6 GB)**. Default length is 3 minutes, generation starts from the caption alone (lyrics optional), and the finished track lands in the same list as mp3 under `work/music/songs`.
- **Score view.** Ticking "score first" makes it write ABC notation before rendering the audio; the score can be displayed on a stave with a playback line that follows the audio, auto-scroll, and a white-background theme, and exported as `.abc`.
- **Loop modes for the music player**: single track, list loop and shuffle, with the shared bottom control bar.
- **Live TV and radio.** The Live list now has three sub-tabs that never mix: **Live** (only the short-video rooms you add yourself), **TV** (preset CCTV channels) and **Radio** (preset CNR FM stations). One click starts watching or listening — no URLs to find.
- **A live stage that looks like live.** Live rooms show the LIVE waiting state, TV opens the channel straight away, and radio gets a receiver panel: spectrum bars driven by the real audio level, an FM tuning dial, and the live bitrate in the bottom-left corner.
- **Cohere Transcribe 2** joins the ASR models (2.2 GB GGUF, GPU). Together with Hy-MT3-1.8B it is the default pairing for machines that are short on VRAM.
- **Model settings say what each weight needs.** Every row now carries its size, its **GGUF format**, a **GPU / CPU** badge, and a **Delete** button for weights you no longer want; downloaded and ready states use one consistent wording, and the music group shows only the two ACE Music quants.
- **The music engine's service switch lives on the music page** as a two-state button (not started / started) instead of inside the model settings.
- **Per-room live recording menu**: open the recording folder, recording settings, recording info, copy the stream address.
- **`scripts/release.ps1`** builds and verifies a release in one command: bump versions, compile, lay out `dist`, build the Inno package, then install it silently into `.tmp` with a blank `APPDATA` / `LOCALAPPDATA` / `USERPROFILE`, check the backend and the model catalogue, **upgrade over the running copy**, and confirm the installed copy on this machine is byte-identical afterwards. Windows Sandbox scripts for a real clean-machine pass sit next to it in `scripts/sandbox`.
- **Port autonomy.** The backend no longer assumes 8765: the player injects the real port, and self-calls (waveforms, recording read-back, handed to mpv) go through `SUBTRANS_LOCAL_BASE`, so a second install that gets pushed to 8766/8767 cannot read the first one's data.

### Changed

- **One control bar for all three kinds of playback.** Video, live and music share a single bottom bar of the same height, so switching tabs no longer makes the player jump. The music card no longer draws its own player inside the generation page: pick a track and it plays in that bar.
- **The music page got flattened out.** Duration, BPM, key and time signature sit in one row, extra parameters hide behind a disclosure that is also laid out in a row, and the generate button is pulled in from the right so it no longer collides with the sliders.
- **Input fields have no focus outline.** The white halo on focus is gone everywhere; the border turns the same blue it uses on hover.
- **Radio spectrum is driven by sound only.** The bars have no animation of their own — pause the stream and they fall still.
- **The right-click menu on a music row** holds score, rename, wav / flac export, folder and delete; the six buttons that used to sit in the card are gone.
- **The music engine is audio.cpp only.** Our own converted weights and the code that loaded them were removed; only the upstream GGUF builds are offered, because only those can be fetched from the network.

### Fixed

- **The speed button did nothing.**
- **The subtitle table jumped every line after line 29** — the list scrolled itself back on each tick.
- **Two players on the same LAN could not see each other.**
- **An installed build wrote recordings into the development directory.**
- **Some Douyin rooms would not play** (room `3666666vivi` among them).
- **Clicking anywhere in the music generation view paused the music**, the play button was missing on first load and sat too close to the bottom edge, and the progress bar could not be dragged.
- **The score's playback line faded out and came back** while moving.
- **Upgrades failed when `vendor\python` stayed locked.** The backend and the yaoapp host are now attached to a kill-on-close job object, the backend also watches `SUBT_PARENT_PID`, and the installer stops stale processes under the install directory before copying — this was the root cause of in-place upgrades breaking.
- **A stale model stayed in use after switching.** Picking another weight now actually swaps it, and Fun-ASR-Nano (CPU-only) no longer tries the GPU first.

## 0.8.0 — 2026-12-11

### Added

- **Full-film OCR (automatic).** The Screen text tab now has **Scan whole film** next to **OCR**: instead of stepping frame by frame by hand, it walks the entire file at **one frame every 2 seconds**. Frames are decoded by the backend straight from the source, so playback keeps running — no seeking, no interruption. While scanning, the button turns into **Stop · N%** and a progress pill at the bottom of the video reads "scanning N% (d/t frames) · stop any time"; you can stop whenever, and whatever was already found stays.
  A record only lands when the same text is found in the same place on two consecutive frames, so rescanning never stacks duplicates. **Pure digits and pure symbols are dropped as debris** — a belt buckle or a button of two squares gets read as "00" with confidence up to 0.98; anything containing a letter, kana or ideograph still passes, so "第12話" is unaffected.
  Timing reference (i7-9750H, detection long side 960): 92 frames / ~55 s for a 3-minute clip; roughly 7 minutes for a 24-minute episode and 36 minutes for a 2-hour film.
- **Row context menu in the dialogue table.** Right-click any row: **Insert row below** (looks for a gap after the line's end and shifts two seconds when there is none), **Delete this line**, **Re-translate this line**. Both SRT and ASS support insert and delete — on save the ASS file is rewritten around its original `Dialogue` lines: deleted ones are removed, inserted ones sit directly below the line you pointed at and inherit its style and layer. The three items are disabled while the table is running a job, the last remaining line cannot be deleted, and undo is available.
- **An inserted row is a draft.** It does not go into the subtitle file and does not trigger autosave; it stays in the player until you type something, and becomes a real line the moment you do.
- **The glossary now has a table UI.** Global and per-film tables are separate, edited as two columns of "term / translation": **Add row** appends an empty row and drops straight into editing, the × at the end of a row removes it, and the top strip switches source, reloads from disk and saves as. Edits are written as you type, and the next translation uses the new table.
- **A packaging script, `scripts/pack.py`.** The release folder used to be assembled by hand, and whether anything was missing depended on memory; it now copies from a checklist and aborts when a required file is absent. `--mirror` rebuilds from scratch, `--venv-refresh` recreates `vendor\python`.

### Changed

- **The dialogue table is click-to-select, double-click-to-edit.** A single click only selects the row; **a double click enters editing, and only for the cell you hit** — double-click the translation cell to edit the translation, and the cell that was editing hands over. Enter or a click elsewhere finishes, <kbd>Esc</kbd> leaves outright, and <kbd>F2</kbd> opens the original cell of the selected row. Brushing across the table no longer edits anything.
- **Truncated cells no longer pop the full text.** Hovering an elided cell used to float the same content again underneath, which read like the same line printed twice — that layer is egui's own tooltip for truncated labels, and it is now off. Double-click into editing to read a long line.

### Fixed

- **The installer never shipped ffmpeg / ffprobe.** All three packages (0.1.0, 0.6.0, 0.7.0) carried only `vendor\llama` and `vendor\mpv`, so on a clean machine transcription, timeline waveforms and live recording failed at the very first step with `[WinError 2] The system cannot find the file specified` — only someone who already had ffmpeg on PATH could use them. `vendor\ffmpeg\bin` is now installed with the app.
- **The release now carries its own full Python (`vendor\python`).** The old package shipped a `.venv` created by uv, whose `python.exe` is only a trampoline: it looks up the base interpreter through the **absolute path of the build machine** recorded in `pyvenv.cfg`. On any other computer it dies with `uv trampoline failed to spawn Python child process`, the backend never starts, and live, transcription, OCR and translation are all dead — 0.7.0 and every earlier package were affected. The bundle now contains a whole CPython 3.13 with its dependencies and MSVC runtime (`msvcp140` and friends) under `vendor\python`, with every path inside the folder, so it runs wherever it is copied; the player prefers it and only falls back to the `.venv` of a source tree. Dependencies are installed from `requirements.txt` at 298 MB (which also drops the 1.3 GB of `nvidia-cudnn-cu12` / `nvidia-cublas-cu12` that the dev `.venv` had picked up and nothing imports), and `requirements.txt` gained the packages the code actually uses — `av`, `onnxruntime`, `psutil`, `streamget`.
- **The OCR weights ship with the app.** `models\ocr\det.onnx` and `rec.onnx` (31 MB together) were neither bundled nor listed in the in-app model downloads, so on a clean machine OCR and full-film scanning only reported "OCR model missing". They are now included; the multi-GB ASR and translation weights are still downloaded in the app.
- **A missing ffmpeg now says so in one sentence**: transcription, duration probing, waveforms and live recording check for the tool first and report "put ffmpeg.exe into vendor\ffmpeg\bin, or install it and add it to PATH" instead of leaking a WinError.
- **Double-clicking the dialogue table froze the whole player.**
- **Double-clicking one cell put both the original and the translation into editing.**
- **Entering editing slid the whole list down.**
- **Esc would not leave editing** (the text field swallowed Esc and only returned focus, while the pointer still rested on the row).
- **"Translate to X" on screen text echoed the prompt into the result.** For a single short string (`地球防衛重基地`, `へえ` and the like) the model treated the whole message as a document and translated the instruction itself before the numbered line. The prompt now states that the numbered lines are the text to translate and that the instruction must not be translated, and the parser strips any instruction echo as well; an output that is nothing but the instruction is treated as a failure and retried instead of being written into the table.

## 0.7.0 — 2026-12-11

### Added

- **On-picture text gets its own track.** OCR results no longer land in the dialogue table: the subtitle drawer now has two tabs, **Subtitles** and **Screen text**, and screen text gets its own page. That page is a table — index, time, original, translation; a misread original can be edited in place, and so can the translation. Drag the time handles to change where a record starts and ends (0.01 s), click the time to jump to that frame, right-click a row to delete it. Text that falls in a gap between lines gets a 2 s window; text that sits on top of a line is pushed clear of the subtitle band.
- **Screen-text translation.** Each captured record is translated as it lands; the **Translate to X** button at the top of the tab fills every still-empty translation in one pass, using the same target language as the dialogue table.
- **Exports carry the screen-text track.** Exporting ASS merges the track into the same file under its own style instead of shipping dialogue only.
- **Speed menu.** The speed control in the bottom-right corner is now a hand-drawn menu with ten steps from 0.5× to 2.0×.
- **Add-live grew to nine platforms.** It used to be Douyin only, behind a single drop-down; the window behind the **+** now lays nine platforms (Douyin, Kuaishou, Huya, Douyu, Bilibili, YY, TikTok, Twitch, YouTube) out 3×3, with the platform name and the input sharing one container split by a vertical divider. Picking a platform pre-fills the link template without dropping the ID or room number already typed.
- **Live addresses resolve to an anchor name and room title.** The backend now pulls streams through StreamGet: paste a room link and it returns the real playback address together with the anchor name and room title, so the list shows a name instead of a URL and only falls back to the link when nothing resolves.
- **The live list marks the stream you are watching.** Same visual language as the playlist: a lifted background and an accent-coloured name. Each row carries "recording" or "auto" on the right, long names are ellipsised, and hover gives the full name, address and note.

### Changed

- **Renamed the product to SubPlayer.** The window title, backend logs, exported ASS header, MCP server name and the control protocol all carry the new name (`subplayer-control/1`). Technical identifiers — environment variables, API paths, temp-file prefixes and the legacy `%APPDATA%\subtrans` data folder — are left alone so existing installs keep working.
- **Rounded corners are now half as tight.** Every rounded surface inside the player uses half the previous radius: egui cards, buttons and inputs, plus the GDI-drawn floating windows. The main window keeps its original corner radius, which it shares with the OS frame.
- **Volume tops out at 100.** The bottom-right slider and the `set_volume` command both stop at 100; the extra gain range above 100% is gone.
- **Playback controls moved to the bottom centre.** The play/pause button and the time counter now sit in the middle of the bottom bar instead of the far left. Speed, volume and mute stay in the bottom-right corner.
- **The playlist and the subtitle table share the right side and never open together.** Entering the table by any route now folds the playlist away.
- **The second line of a task card was reordered.** Segment count, duration and the output file name come first, the subtitle name last; the job id no longer eats card width — hover for the full path.
- **No more blue outline on the playing card**; the tinted background and the accent-coloured title carry that job on their own.
- **Drawer tabs got one size bigger** — Subtitles / Screen text now sit above the playlist's own three tabs.
- **The OCR button became a proper button**, and only appears on the Screen text tab (the O shortcut still works).
- **New-transcription dialog**: the Cancel button is gone (close it from the corner or with Esc), and Start sits in the bottom-right with the hint line above it.

### Improved

- **Finer timeline ruler.** Main ticks now carry four evenly spaced minor ticks (dropped automatically below 6 px spacing), and the main step is picked between 1 s and 1 h so that neighbouring labels stay at least 78 px apart — zooming in no longer drops a wall of labels. A divider was added between the ruler and the block track, and the track itself moved to a near-black fill with a 1 px inner stroke, so "ruler on top, track below" reads as two bands instead of one smear.
- **The timeline reports numbers.** Dragging the playhead carries a small time plate along the ruler showing the second under the pointer (or the mouse); hovering a line pops a plate with start, end, duration and the full text, so a too-narrow block no longer needs opening.
- **Lines are written inside their blocks.** When a block is wide enough the original text is drawn on it, so proofreading does not require clicking to see which line it is.
- **Export messages say what happened.** ASS reports "N screen-text records merged into the same file" and how many still lack a translation; position-less formats such as SRT state outright that N records were left out; exporting over the current subtitle file warns that the screen-text track was not merged (it would show twice).
- **OCR and translation answer back.** Capturing a record says "added to the Screen text track · translating"; a bulk translation starts with "translating N screen-text records…" and ends with a confirmation; with no subtitle file loaded it says the record goes away when the window closes.

### Fixed

- **A finished transcription left its playlist card blank.** The job list was only fetched once at startup, so jobs created later — and their finished state — never reached the card, which showed nothing but a file name. The list is now fetched as soon as it opens, and every 3 seconds while it is open or a task is running.
- **Coming back from Transcribe on a playlist card left the playlist and the table side by side.** The path that loads the job table and switches to it bypassed the mutual-exclusion check.
- **The dialogue table jumped back to the first line after switching tabs.** The Screen text page and the table shared one scroll state.
- The player builds warning-free again, and twelve conflicting Win32 `BOOL` declarations that disagreed with the real ABI were unified.

## 0.6.0 — 2026-12-10

### Highlights

- The native player is now the only workbench. The web UI, Electron shell and web-only endpoints are gone; playback, transcription, translation, subtitle editing and export all live in one Rust + egui + libmpv window.
- On-picture OCR turns burned-in subtitles, signs and title cards into editable subtitle blocks without touching the existing line.
- The left handle now opens a real playlist with Video / Live / Audio tabs, drag-to-reorder and live-stream status.
- The backend starts before the window, so a slow model load no longer greets you with a wall of connection errors.
- A Windows installer is available, with the runtime included and model weights downloaded in-app.

### Added

- **On-picture OCR** — one click reads the current frame with PP-OCR; the result becomes its own block, can be dragged into place over the picture, and is persisted in `<subtitle>.ocr.tsv` (or inside the task record for job subtitles). Existing originals and translations are never overwritten.
- **Playlist** — Video / Live / Audio tabs, drag a card onto another card to reorder, click to play, right-click for transcribe / open task / cancel / resume / remove. Externally opened or restored media is queued and highlighted instead of leaving an empty list.
- **Live list** — one row per stream address, status dot for on air / off air / unreachable, right-click for auto-record and delete; live recording settings and the recording panel.
- **Model manager** — catalog of the weights the app expects, one-click download with ModelScope → HF mirror → HuggingFace probing and resumed shards; runtime and VRAM budget shown above the list.
- **Six export formats** — ASS, SRT, VTT, TTML, JSON and Markdown. Default remains bilingual ASS written next to the video.
- **Native settings, models, live, help and about screens**, plus the settings popup pulled out from the brand button.
- **11 UI languages**, switchable at runtime from Settings → Language.
- **Windowless backend supervisor** — `pythonw` + `CREATE_NO_WINDOW`, orphaned uvicorn processes reaped on exit, backend details in `logs/player-backend.log`.
- **Timeline editing** — ruler strip and block track; drag a block to move it, drag its edges to change in/out points, magnetic snapping, wheel zoom, right-click to add or split a line.
- **Subtitle table tools** — in-cell proofreading with debounced saves, find and batch replace, per-line 0.1 s nudges, global offset, current-row highlight and auto-scroll.
- **Playback controls** — playback speed, draggable progress bar, VTT parsing, and centred subtitles for audio-only media.
- **Waveform rendering** for the timeline and recording panel.

### Improved

- Unified dark cinema theme: pill labels, rounded controls, zebra rows and a slimmer control bar.
- Moved subtitle style to the backend as one shared source, so on-screen and exported ASS use the same parameters and line-breaking rules.
- Backend-first startup with a one-line retry message while local playback keeps working.
- Async workbench polling and table refresh, so long jobs no longer block the UI.
- Direct rendering and cached property events to remove playback and click stutter; subtitle styles are fetched in the background.
- Subtitle cleanup rules for onomatopoeia, repeated fillers and sentence re-splitting.
- Resume checkpoints are kept when a job is cancelled; jobs still in use are not swept.
- Installer layout: no administrator prompt, installs to `%LOCALAPPDATA%\Programs\SubPlayer`, ships the Vulkan llama.cpp runtime, and leaves user data alone on overwrite.
- libmpv is stored as a regular 98.3 MB blob, so a normal clone no longer needs Git LFS.

### Fixed

- Crash on exit and orphaned backend processes.
- Stale source text in the table when switching jobs.
- Lost resume checkpoint on cancel.
- Task subtitles leaking into local playback.
- Duplicate current-line label and an oversized control bar.
- README language-switch links.

### Docs and packaging

- README rewritten around the player workbench, with new screenshots for the 0.6.0 UI.
- English README is the default; Chinese lives in `README.zh-CN.md`.
- Added the language/model inventory, design notes and a handover checklist.
- Added the Inno Setup installer, versioned `dist` layout and build-artifact ignores.

### Upgrade notes

- Running the new installer over an existing install keeps `models/` and `work/ui` (live list, preferences, last positions).
- Uninstalling removes `work/` but deliberately leaves `models/` in place.
- The installer does not bundle model weights; download them in Settings → Models after installation.
- Requires Windows 10/11; an NVIDIA GPU is recommended for CUDA inference, and the installer includes a Vulkan runtime fallback.
