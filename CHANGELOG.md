# Changelog

All notable changes to SubPlayer are recorded here. Dates use the local build date.

**English** · [中文](CHANGELOG.zh-CN.md)

## Unreleased

### Changed

- **Renamed the product to SubPlayer.** The window title, backend logs, exported ASS header, MCP server name and the control protocol all carry the new name (`subplayer-control/1`). Technical identifiers — environment variables, API paths, temp-file prefixes and the legacy `%APPDATA%\subtrans` data folder — are left alone so existing installs keep working.
- **Rounded corners are now half as tight.** Every rounded surface inside the player uses half the previous radius: egui cards, buttons and inputs, plus the GDI-drawn floating windows. The main window keeps its original corner radius, which it shares with the OS frame.
- **Volume tops out at 100.** The bottom-right slider and the `set_volume` command both stop at 100; the extra gain range above 100% is gone.
- **Playback controls moved to the bottom centre.** The play/pause button and the time counter now sit in the middle of the bottom bar instead of the far left. Speed, volume and mute stay in the bottom-right corner.

### Fixed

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
