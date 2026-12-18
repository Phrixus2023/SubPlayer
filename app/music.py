"""ACE Music v1 Flash：用 audio.cpp 的 GGUF 引擎生成音乐。

只有一条路：官方公开的 `ace-music-v1-flash-q8_0.gguf`（或 Q4_0）单文件权重 +
我们自带的 `audiocpp_server`（见 `app/audiocpp.py`）。以前那套「自己转换
lm/dit/decoder 再挂官方 acemusic 服务」已经删掉：那份权重没法给用户下载。

这里做四件事：

1. 起停 `audiocpp_server`（懒加载，显存不够时会自己退回 CPU）；
2. 提交生成请求、把进度翻成「已生成多少秒 / 哪一段」，成品 WAV 转 mp3 落 `work/music/songs`；
3. 维护本地曲库（`work/music/library.json`），引擎没开时列表也还在；
4. 管权重目录 `models/ace-music-v1-flash`：选哪份量化包、删哪份。

界面和这里只认「歌」：id、标题、状态、已生成秒数、本地文件路径。
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import threading
import time

from . import audiocpp as _cpp

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BASE = os.path.join(ROOT, "work", "music")
LEDGER = os.path.join(BASE, "library.json")
SONGS = os.path.join(BASE, "songs")
OUT = os.path.join(BASE, "out")
COVERS = os.path.join(BASE, "covers")
# 模型写出来的 ABC 谱：生成时勾了「先写谱」才有，按歌 id 存，服务重启后还能看
SCORES = os.path.join(BASE, "scores")
# 分轨：生成完后用 BS-RoFormer-SW 拆出来的人声 / 鼓 / 贝斯 / 吉他 / 钢琴 / 其他，
# 按歌 id 放一个目录（vocals.mp3 等）
STEMS = os.path.join(BASE, "stems")
WEIGHTS = os.path.join(ROOT, "models", "ace-music-v1-flash")
# 界面上的展示顺序
STEM_ORDER = ("vocals", "drums", "bass", "guitar", "piano", "other")

NAME = "ACE Music v1 Flash"

_LOCK = threading.Lock()
# 每首歌的进度：{id: {"status": str, "seconds": float, "stage": str, "error": str}}
_PROG: dict[str, dict] = {}
_JOB: dict = {"state": "idle", "error": ""}
# 小显存卡上一个刚生成完的服务会一直占着约 5 GB 显存，播放器自己就没显存画界面了
# （花屏就是这么来的）。生成结束后空闲一会儿就把它停掉，把显存还给播放器。
_IDLE_RELEASE = float(os.environ.get("ACEMUSIC_IDLE_RELEASE") or 30)
_LAST_DONE = 0.0
_WATCH: threading.Thread | None = None
# 分轨分离进度：{歌 id: {"status": "running"/"complete"/"failed", "error": str}}
_STEM: dict[str, dict] = {}


# ---------- 引擎 ----------

def _use_cpp() -> bool:
    return bool(_cpp.exe() and _cpp.weights()[0])


def _cpp_precision(name: str) -> str:
    """从文件名读出量化级别，界面那一栏直接显示 Q8_0 / Q4_0 / F16。"""
    low = (name or "").lower()
    if "q8_0" in low:
        return "Q8_0"
    if "q4_0" in low:
        return "Q4_0"
    if "f16" in low:
        return "F16"
    return "量化包"


def _cpp_state() -> dict:
    ready, size = _cpp.weights()
    busy = any(v.get("status") == "running" for v in _PROG.values()) or any(
        v.get("status") == "running" for v in _STEM.values()
    )
    return {
        "name": NAME,
        "installed": bool(_cpp.exe()),
        "exe": _cpp.exe(),
        "runtime": "",
        "backend": "cpp" if _cpp.exe() else "",
        "running": _cpp.running(),
        "host": _cpp.HOST,
        "readiness": "就绪" if _cpp.running() else "",
        "busy": busy,
        "lm_backend": "audio.cpp",
        "audio_backend": "audio.cpp",
        "audio_device": "",
        "precision": _cpp_precision(_cpp.active_name()),
        "models_dir": os.path.join(ROOT, "models", "ace-music-v1-flash"),
        "weights": ready,
        "size": size,
        "active": _cpp.active_name(),
        "variants": _cpp.variants(),
        "songs": songs(),
        "job": dict(_JOB),
        "install_hint": (
            "引擎在 tools/audiocpp（audiocpp_server.exe），权重是官方公开的 "
            "ace-music-v1-flash-q8_0.gguf，放在 models/ace-music-v1-flash 下。"
            "缺哪份补哪份，放好后点「启动」。"
        ),
    }


def _cpp_create(caption: str, lyrics: str, duration: float, seed: int,
                abc: bool, options: dict | None) -> dict:
    """提交一首歌：后台线程跑 SSE，立刻返回 id。"""
    song_id = os.urandom(8).hex()
    opts = dict(options or {})
    items = _ledger()
    items.append({
        "id": song_id,
        "title": _safe(caption, 80),
        "caption": caption,
        "lyrics": lyrics,
        "duration": float(duration),
        "seconds": 0.0,
        "status": "running",
        "file": "",
        "created": time.time(),
        "params": {k: v for k, v in opts.items() if v not in (None, "", [])},
    })
    _write_ledger(items)
    prog = {"status": "running", "seconds": 0.0, "stage": "加载引擎", "error": ""}
    _PROG[song_id] = prog
    global _LAST_DONE
    _LAST_DONE = 0.0

    def done(ok: bool, err: str, wav: str = "") -> None:
        global _LAST_DONE
        if ok:
            try:
                _cpp_finalize(song_id, wav)
                prog.update(status="complete", stage="", error="")
            except Exception as exc:  # noqa: BLE001
                prog.update(status="failed", stage="", error=str(exc))
        else:
            prog.update(status="failed", stage="", error=err)
        _touch(song_id, status=prog["status"], seconds=round(prog.get("seconds", 0.0), 1))
        _LAST_DONE = time.time()
        _arm_idle_release()

    def work() -> None:
        try:
            prog.update(stage="加载引擎")
            _cpp.start(require_id=_cpp.MODEL_ID)
            prog.update(stage="生成中")
            _cpp.run_job(song_id, caption, lyrics, duration, seed, abc, opts, prog, done)
        except Exception as exc:  # noqa: BLE001
            done(False, str(exc))

    threading.Thread(target=work, daemon=True).start()
    return {"id": song_id, "status": "running"}


def _cpp_finalize(song_id: str, wav: str) -> dict:
    """WAV 转 mp3 落到 songs/，写进曲库。"""
    entry = _entry(song_id) or {}
    os.makedirs(SONGS, exist_ok=True)
    name = f"{_safe(entry.get('title') or 'song')}-{song_id[:8]}.mp3"
    path = os.path.join(SONGS, name)
    tool = ffmpeg()
    if not tool:
        raise RuntimeError("没找到 ffmpeg：vendor/ffmpeg/bin 下缺 ffmpeg.exe")
    proc = subprocess.run(
        [tool, "-y", "-i", wav, "-vn", "-c:a", "libmp3lame", "-q:a", "2", path],
        capture_output=True, text=True, timeout=600,
        creationflags=0x08000000 if os.name == "nt" else 0,
    )
    if proc.returncode != 0 or not os.path.isfile(path):
        raise RuntimeError((proc.stderr or "转码失败").strip()[-200:])
    secs = float(entry.get("seconds") or entry.get("duration") or 0.0)
    has_score = os.path.isfile(_score_path(song_id))
    _touch(song_id, file=path, status="complete", seconds=round(secs, 1), has_score=has_score)
    return {"id": song_id, "file": path, "seconds": round(secs, 1)}


def _cpp_cover(song_id: str) -> bytes:
    """没有服务画封面，就自己画一张渐变 PNG（按歌名取个稳定色）。"""
    local = os.path.join(COVERS, f"{song_id}.png")
    if os.path.isfile(local):
        try:
            with open(local, "rb") as fh:
                data = fh.read()
            if data:
                return data
        except OSError:
            pass
    import hashlib
    import struct
    import zlib

    seed = int(hashlib.sha1(song_id.encode()).hexdigest()[:6], 16)
    hue = seed % 360
    w = h = 320

    def rgb(t: float) -> tuple[int, int, int]:
        import colorsys

        r, g, b = colorsys.hsv_to_rgb(((hue + int(t * 40)) % 360) / 360.0, 0.55, 0.55)
        return int(r * 255), int(g * 255), int(b * 255)

    rows = []
    for y in range(h):
        c = rgb(y / h)
        rows.append(bytes(c) * w)
    raw = b"".join(b"\x00" + row for row in rows)

    def chunk(tag: bytes, data: bytes) -> bytes:
        return tag + struct.pack(">I", len(data)) + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    png = (b"\x89PNG\r\n\x1a\n"
           + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(raw, 6))
           + chunk(b"IEND", b""))
    try:
        os.makedirs(COVERS, exist_ok=True)
        with open(local, "wb") as fh:
            fh.write(png)
    except OSError:
        pass
    return png



# ---------- 配置 ----------

def _load_json(path: str, default):
    try:
        with open(path, "r", encoding="utf-8") as fh:
            return json.load(fh)
    except Exception:  # noqa: BLE001  坏文件就当没有
        return default


def _save_json(path: str, data) -> None:
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(data, fh, ensure_ascii=False, indent=2)
    os.replace(tmp, path)


def state() -> dict:
    """界面要的全部：装没装、跑没跑、权重在哪、有哪些歌。"""
    return _cpp_state()


def require_ready() -> None:
    """生成前统一把关：引擎在、权重在，缺什么直接说清楚。"""
    if not _cpp.exe():
        raise RuntimeError("没找到 audiocpp_server.exe（tools/audiocpp 下），发行包应该自带")
    if not _cpp.weights()[0]:
        raise RuntimeError(
            "音乐权重没下载：到「模型设置 · 音乐生成」里下 Q8_0 或 Q4_0"
            "（models/ace-music-v1-flash 下）"
        )


def start() -> dict:
    """起引擎（后台线程，立刻返回）：模型是懒加载，这里只等进程起来。"""
    require_ready()
    with _LOCK:
        if _JOB.get("state") == "starting":
            return {"started": True, "starting": True}
        _JOB.update(state="starting", error="")

    def boot() -> None:
        try:
            _cpp.start(require_id=_cpp.MODEL_ID)
            _JOB.update(state="started", error="")
        except Exception as exc:  # noqa: BLE001
            _JOB.update(state="failed", error=str(exc))

    threading.Thread(target=boot, daemon=True).start()
    return {"started": True, "starting": True}


def stop() -> dict:
    """停引擎，把显存还回去。"""
    _cpp.stop()
    _JOB.update(state="idle", error="")
    return {"stopped": True, "running": False}


def _arm_idle_release() -> None:
    """生成结束后起一个看门线程：空闲够久就把引擎停掉，显存还回去。

    audio.cpp 服务常驻会占着 6 GB 上下显存，播放器自己就没显存画界面了。
    """
    global _LAST_DONE, _WATCH
    _LAST_DONE = time.time()
    if _WATCH is not None and _WATCH.is_alive():
        return

    def watch() -> None:
        while True:
            time.sleep(10.0)
            if time.time() - _LAST_DONE < _IDLE_RELEASE:
                continue
            if any(v.get("status") == "running" for v in _PROG.values()):
                continue
            if any(v.get("status") == "running" for v in _STEM.values()):
                continue
            try:
                _cpp.stop()
            except Exception:  # noqa: BLE001
                pass
            return

    _WATCH = threading.Thread(target=watch, daemon=True)
    _WATCH.start()


# ---------- 曲库 ----------

def _safe(name: str, limit: int = 60) -> str:
    name = re.sub(r"[\\/:*?\"<>|\r\n\t]+", " ", name).strip()
    name = re.sub(r"\s+", " ", name)
    return name[:limit] or "song"


def _ledger() -> list[dict]:
    data = _load_json(LEDGER, [])
    return data if isinstance(data, list) else []


def _write_ledger(items: list[dict]) -> None:
    _save_json(LEDGER, items)


def _entry(song_id: str) -> dict | None:
    for item in _ledger():
        if item.get("id") == song_id:
            return item
    return None


def _touch(song_id: str, **fields) -> dict | None:
    items = _ledger()
    for item in items:
        if item.get("id") == song_id:
            item.update(fields)
            _write_ledger(items)
            return item
    return None


def songs() -> list[dict]:
    """本地曲库：按生成时间倒序。成品文件在不在由播放器自己判断。"""
    items = _ledger()
    items.sort(key=lambda i: i.get("created", 0), reverse=True)
    return items


def create(caption: str, lyrics: str = "", duration: float = 180.0,
           seed: int = -1, abc: bool = False, options: dict | None = None) -> dict:
    """提交一首歌。立刻返回 id，进度靠 `progress()` 轮。"""
    require_ready()
    return _cpp_create(caption, lyrics, duration, seed, abc, options)


def progress(song_id: str) -> dict:
    """一首歌现在到哪了：状态、已生成多少秒、当前阶段。"""
    cur = _PROG.get(song_id)
    if not cur:
        entry = _entry(song_id) or {}
        return {"status": entry.get("status", ""), "seconds": float(entry.get("seconds") or 0.0),
                "stage": "", "error": ""}
    return {"status": cur.get("status", ""), "seconds": float(cur.get("seconds", 0.0)),
            "stage": cur.get("stage", ""), "error": cur.get("error", "")}


# ---------- 乐谱（ABC） ----------
#
# 这个模型是「先写谱再渲染」：勾了「先写谱再出音乐」，第一段 LM 会把整首歌写成
# ABC 记谱，第二段才拿谱去渲染音频。谱由 `audiocpp.py` 在生成完成时落到
# `scores/<id>.abc`，界面能画谱、也能导出 .abc。

def _score_path(song_id: str) -> str:
    return os.path.join(SCORES, f"{_safe(song_id)}.abc")


def score(song_id: str) -> dict:
    """某首歌的 ABC 谱。没有就返回空串（说明生成时没勾「先写谱」）。

    谱由 `audiocpp.py` 在生成完成时落到 `scores/<id>.abc`（引擎把 ABC 放在结果 text 里）。
    """
    path = _score_path(song_id)
    try:
        with open(path, "r", encoding="utf-8") as fh:
            text = fh.read()
    except OSError:
        text = ""
    if text:
        entry = _entry(song_id) or {}
        if not entry.get("has_score"):
            _touch(song_id, has_score=True)
    return {"id": song_id, "abc": text, "chars": len(text)}


def save_score(song_id: str) -> dict:
    """把谱存成 `work/music/out/歌名-xxxx.abc`（MuseScore / EasyABC 能直接开）。"""
    text = score(song_id)["abc"]
    if not text.strip():
        raise RuntimeError("这首歌没有谱：生成时要勾上「先写谱再出音乐」")
    entry = _entry(song_id) or {}
    os.makedirs(OUT, exist_ok=True)
    name = f"{_safe(entry.get('title') or 'song')}-{song_id[:8]}.abc"
    path = os.path.join(OUT, name)
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(text if text.endswith("\n") else text + "\n")
    return {"id": song_id, "file": path, "chars": len(text)}


def save(song_id: str) -> dict:
    """把成品落到 `songs/`，返回本地路径（生成完成时已经自动转了 mp3）。"""
    entry = _entry(song_id) or {}
    if entry.get("file") and os.path.isfile(entry["file"]):
        return {"id": song_id, "file": entry["file"],
                "seconds": round(float(entry.get("seconds") or 0.0), 1)}
    wav = os.path.join(OUT, f"{song_id}.wav")
    if os.path.isfile(wav):
        return _cpp_finalize(song_id, wav)
    raise RuntimeError("这首歌还没有成品（生成失败或还在跑）")


def _stems_dir(song_id: str) -> str:
    return os.path.join(STEMS, _safe(song_id))


def _run_ffmpeg(tool: str, args: list[str]) -> None:
    proc = subprocess.run(
        [tool, *args],
        capture_output=True, text=True, timeout=600,
        creationflags=0x08000000 if os.name == "nt" else 0,
    )
    if proc.returncode != 0:
        raise RuntimeError((proc.stderr or "ffmpeg 转码失败").strip()[-200:])


def separate(song_id: str) -> dict:
    """把生成好的歌拆成 6 条分轨（BS-RoFormer-SW 六轨 GGUF，audio.cpp Vulkan），后台跑，立刻返回。

    成品是 mp3，BS-RoFormer 只吃 44.1 kHz 立体声 WAV：这里用 ffmpeg 解成临时 WAV，
    再通过 audiocpp_server 的 /v1/tasks/run 跑 sep 任务。拆出来的六条也转成 mp3，
    放在 `work/music/stems/<歌 id>/`，路径记进曲库。
    """
    if not _cpp.sep_weight():
        raise RuntimeError("分轨权重还没下载：到「模型设置 · 分轨分离」里下载 BS-RoFormer-SW（约 180 MB）")
    entry = _entry(song_id)
    if entry is None:
        raise ValueError("曲库里没有这首歌")
    cur = _STEM.get(song_id)
    if cur and cur.get("status") == "running":
        raise RuntimeError("这首歌正在分离分轨，等它完成")
    if any(v.get("status") == "running" for v in _PROG.values()):
        raise RuntimeError("正在生成音乐，等生成完成后再分离分轨")
    if any(k != song_id and v.get("status") == "running" for k, v in _STEM.items()):
        raise RuntimeError("另一首歌正在分离分轨，等它完成")
    if entry.get("status") not in ("complete", "stopped", "paused"):
        raise RuntimeError("这首歌还没生成完，完成后才能分离分轨")
    if not entry.get("file") or not os.path.isfile(entry["file"]):
        save(song_id)
        entry = _entry(song_id) or entry
    if not entry.get("file"):
        raise RuntimeError("这首歌还没有成品（生成失败或还在跑）")

    prog = {"status": "running", "error": ""}
    _STEM[song_id] = prog
    _touch(song_id, stem_status="running", stem_error="")
    global _LAST_DONE
    _LAST_DONE = 0.0

    def work() -> None:
        global _LAST_DONE
        tool = ffmpeg()
        tmp_wav = os.path.join(OUT, f"{song_id}.sep.wav")
        tmp_dir = _stems_dir(song_id) + ".tmp"
        try:
            if not tool:
                raise RuntimeError("没找到 ffmpeg：vendor/ffmpeg/bin 下缺 ffmpeg.exe")
            os.makedirs(OUT, exist_ok=True)
            # 生成时留下的无损 WAV 还在就用它，省掉 mp3 解码损耗；不在就从 mp3 解
            src = os.path.join(OUT, f"{song_id}.wav")
            if not os.path.isfile(src):
                src = entry["file"]
            _run_ffmpeg(
                tool,
                ["-y", "-i", src, "-vn", "-ar", "44100", "-ac", "2", "-c:a", "pcm_s16le", tmp_wav],
            )
            # 和音乐生成共用一个 audio.cpp 服务；max_loaded_models=1 会在切到
            # BS-RoFormer 时自动卸载 ACE Music，不用额外手动停服务。
            _cpp.start(require_id=_cpp.SEP_MODEL_ID)
            parts = _cpp.separate_wav(tmp_wav)
            shutil.rmtree(tmp_dir, ignore_errors=True)
            os.makedirs(tmp_dir, exist_ok=True)
            stems: list[dict] = []
            ordered = [k for k in STEM_ORDER if k in parts] + [k for k in parts if k not in STEM_ORDER]
            for sid in ordered:
                wav_path = os.path.join(tmp_dir, f"{sid}.wav")
                with open(wav_path, "wb") as fh:
                    fh.write(parts[sid])
                _run_ffmpeg(
                    tool,
                    ["-y", "-i", wav_path, "-vn", "-c:a", "libmp3lame", "-q:a", "2",
                     os.path.join(tmp_dir, f"{sid}.mp3")],
                )
                try:
                    os.remove(wav_path)
                except OSError:
                    pass
                stems.append({"id": sid, "file": os.path.join(_stems_dir(song_id), f"{sid}.mp3")})
            final = _stems_dir(song_id)
            shutil.rmtree(final, ignore_errors=True)
            shutil.move(tmp_dir, final)
            _touch(song_id, stems=stems, stem_status="complete", stem_error="")
            prog.update(status="complete", error="")
        except Exception as exc:  # noqa: BLE001
            prog.update(status="failed", error=str(exc))
            _touch(song_id, stem_status="failed", stem_error=str(exc)[:300])
        finally:
            try:
                if os.path.isfile(tmp_wav):
                    os.remove(tmp_wav)
            except OSError:
                pass
            shutil.rmtree(tmp_dir, ignore_errors=True)
            _LAST_DONE = time.time()
            _arm_idle_release()

    threading.Thread(target=work, daemon=True, name=f"music-sep-{song_id[:6]}").start()
    return {"id": song_id, "status": "running"}


def mix(song_id: str, stems: list[str]) -> dict:
    """把选中的几条分轨叠成一条混音（多选独奏时播放用）。

    只选一条时直接用那条分轨的文件，不另外生成；两条以上用 ffmpeg amix
    按原音量相加（normalize=0，否则会被平均成越来越小声），结果缓存在分轨目录，
    同名组合下次直接复用；删歌/重新分离时跟着分轨目录一起清掉。
    """
    entry = _entry(song_id)
    if entry is None:
        raise ValueError("曲库里没有这首歌")
    by_id = {
        s.get("id"): s.get("file")
        for s in (entry.get("stems") or [])
        if s.get("file") and os.path.isfile(s["file"])
    }
    if not by_id:
        raise RuntimeError("这首歌还没有分轨")
    ordered = [k for k in STEM_ORDER if k in by_id] + [k for k in by_id if k not in STEM_ORDER]
    want = [sid for sid in ordered if sid in set(stems)]
    if not want:
        raise ValueError("没有选中有效的分轨")
    if len(want) == 1:
        return {"id": song_id, "file": by_id[want[0]], "stems": want}
    tool = ffmpeg()
    if not tool:
        raise RuntimeError("没找到 ffmpeg：vendor/ffmpeg/bin 下缺 ffmpeg.exe")
    folder = _stems_dir(song_id)
    os.makedirs(folder, exist_ok=True)
    cache = os.path.join(folder, "mix-" + "-".join(want) + ".mp3")
    if os.path.isfile(cache) and os.path.getsize(cache) > 0:
        return {"id": song_id, "file": cache, "stems": want}
    tmp = cache + ".tmp.mp3"
    inputs: list[str] = []
    for sid in want:
        inputs += ["-i", by_id[sid]]
    labels = "".join(f"[{i}:a]" for i in range(len(want)))
    fc = f"{labels}amix=inputs={len(want)}:normalize=0:dropout_transition=0:duration=longest[out]"
    try:
        _run_ffmpeg(
            tool,
            ["-y", "-loglevel", "error", *inputs, "-filter_complex", fc,
             "-map", "[out]", "-c:a", "libmp3lame", "-q:a", "2", tmp],
        )
        os.replace(tmp, cache)
    finally:
        try:
            if os.path.isfile(tmp):
                os.remove(tmp)
        except OSError:
            pass
    return {"id": song_id, "file": cache, "stems": want}


def remove(song_id: str) -> dict:
    """从本地曲库删一首：连带删掉我们落盘的 mp3（服务端那份不动）。"""
    items = _ledger()
    keep, gone = [], None
    for item in items:
        if item.get("id") == song_id:
            gone = item
        else:
            keep.append(item)
    if gone is None:
        raise ValueError("曲库里没有这首歌")
    path = gone.get("file") or ""
    if path and os.path.isfile(path):
        try:
            os.remove(path)
        except OSError as exc:
            raise RuntimeError(f"删不掉 {os.path.basename(path)}：{exc}") from exc
    _write_ledger(keep)
    _PROG.pop(song_id, None)
    cached_cover = os.path.join(COVERS, f"{song_id}.png")
    if os.path.isfile(cached_cover):
        try:
            os.remove(cached_cover)
        except OSError:
            pass
    cached_score = _score_path(song_id)
    if os.path.isfile(cached_score):
        try:
            os.remove(cached_score)
        except OSError:
            pass
    shutil.rmtree(_stems_dir(song_id), ignore_errors=True)
    _STEM.pop(song_id, None)
    return {"removed": 1}


def rename(song_id: str, title: str) -> dict:
    """改曲库里的显示名（磁盘文件名不动，取回时按当时标题起的名）。"""
    title = title.strip()
    if not title:
        raise ValueError("名字不能为空")
    items = _ledger()
    for item in items:
        if item.get("id") == song_id:
            item["title"] = title[:80]
            _write_ledger(items)
            return {"id": song_id, "title": item["title"]}
    raise ValueError("曲库里没有这首歌")


def cover(song_id: str) -> bytes:
    """封面（PNG）：按歌 id 生成一张稳定渐变色，缓存在 covers/。"""
    return _cpp_cover(song_id)


def ffmpeg() -> str:
    """项目自带的 ffmpeg（转录用的那套），没有就找 PATH。"""
    env = os.environ.get("FFMPEG_BIN")
    if env and os.path.isfile(env):
        return env
    local = os.path.join(ROOT, "vendor", "ffmpeg", "bin", "ffmpeg.exe")
    if os.path.isfile(local):
        return local
    found = shutil.which("ffmpeg")
    return found or ""


def export(song_id: str, fmt: str = "wav") -> dict:
    """把已取回的 mp3 转一份 wav/flac，放在同一目录。"""
    fmt = (fmt or "wav").lower()
    if fmt not in ("wav", "flac"):
        raise ValueError("只支持 wav 或 flac")
    entry = _entry(song_id)
    if not entry or not entry.get("file") or not os.path.isfile(entry["file"]):
        raise RuntimeError("这首歌还没有取回音频：先点「取回音频」")
    tool = ffmpeg()
    if not tool:
        raise RuntimeError("没找到 ffmpeg：vendor/ffmpeg/bin 下缺 ffmpeg.exe")
    src = entry["file"]
    out = os.path.splitext(src)[0] + "." + fmt
    codec = ["-c:a", "pcm_s16le"] if fmt == "wav" else ["-c:a", "flac"]
    proc = subprocess.run(
        [tool, "-y", "-i", src, "-vn", *codec, out],
        capture_output=True, text=True, timeout=600,
        creationflags=0x08000000 if os.name == "nt" else 0,
    )
    if proc.returncode != 0 or not os.path.isfile(out):
        raise RuntimeError((proc.stderr or "转换失败").strip()[-200:])
    return {"id": song_id, "file": out, "format": fmt, "size": os.path.getsize(out)}


def set_weight(name: str) -> dict:
    """换一个量化包（q8_0 / q4_0 / f16）。换完要重新启动服务才生效。"""
    if not _use_cpp():
        raise RuntimeError("当前不是 audio.cpp 引擎，没有可切换的权重包")
    if any(v.get("status") == "running" for v in _PROG.values()):
        raise RuntimeError("还有一首在生成，等它结束再换权重")
    out = _cpp.set_weight(name)
    return {"active": out.get("active"), "size": out.get("size"), "running": _cpp.running()}


def remove_weight_file(name: str) -> dict:
    """删掉某一份量化包（不是当前在用的那份）。"""
    if not _use_cpp():
        raise RuntimeError("当前不是 audio.cpp 引擎，没有单份权重可删")
    if not name or os.sep in name or "/" in name:
        raise ValueError("文件名不对")
    if name == _cpp.active_name():
        raise RuntimeError("这是当前正在用的权重，先切到别的再删")
    if any(v.get("status") == "running" for v in _PROG.values()):
        raise RuntimeError("还有一首在生成，等它结束再删")
    if _cpp.running():
        raise RuntimeError("服务还开着，先点「服务已启动」把它关掉再删")
    path = os.path.join(ROOT, "models", "ace-music-v1-flash", name)
    if not os.path.isfile(path):
        raise FileNotFoundError(f"没有这个文件：{name}")
    freed = os.path.getsize(path)
    os.remove(path)
    return {"freed": freed, "file": name}


def remove_weights() -> dict:
    """删掉 ACE Music 的权重（整个权重目录）。服务在跑时先拒，避免边读边删。"""
    if _cpp.running():
        raise RuntimeError("服务还在跑：先「停止」再删权重")
    root = WEIGHTS
    if not os.path.isdir(root):
        return {"removed": 0, "freed": 0}
    freed = 0
    for dirpath, _, files in os.walk(root):
        for f in files:
            try:
                freed += os.path.getsize(os.path.join(dirpath, f))
            except OSError:
                pass
    try:
        shutil.rmtree(root)
    except OSError as exc:
        raise RuntimeError(f"删不掉权重目录：{exc}") from exc
    return {"removed": 1, "freed": freed}
