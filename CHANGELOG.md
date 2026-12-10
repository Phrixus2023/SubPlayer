# Changelog

All notable changes to SubPlayer are recorded here. Dates use the local build date.

**English** · [中文](CHANGELOG.zh-CN.md)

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
