"""audio.cpp 引擎驱动：ACE Music v1 Flash 的公开 GGUF 包。

和官方 acemusic 的区别：那边的权重是我们自己转换的，没法给用户下载；audio.cpp
的 Q8_0 包（6.77 GB）在 HuggingFace / ModelScope 上直接可下，所以音乐这一路
改成「下载官方包 + 自带 audio.cpp 运行时」。

这里只做引擎层：
- 起停 `audiocpp_server`（127.0.0.1:23865），模型懒加载；
- 提交一首歌走 `/v1/tasks/stream`（SSE），边生成边拿音频块，进度就是已生成秒数；
- 成品 WAV 落到 `work/music/out/`，再转 mp3 给播放器；
- 参数按 audio.cpp 的 ace_music 规格映射，剩下的自己算/忽略。

上层 `app/music.py` 仍然只认「歌」，对外接口不变。
"""
from __future__ import annotations

import base64
import json
import os
import subprocess
import threading
import time
import urllib.request
from urllib import error as urlerr

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BASE = os.path.join(ROOT, "work", "music")
CONFIG = os.path.join(BASE, "audiocpp.json")
OUT = os.path.join(BASE, "out")
MODELS = os.path.join(ROOT, "models", "ace-music-v1-flash")
# 选中的是哪一个量化包（写文件名），几份 gguf 可以同时躺在目录里
ACTIVE = os.path.join(MODELS, "active.txt")
VARIANT_ORDER = (
    "ace-music-v1-flash-q8_0.gguf",
    "ace-music-v1-flash-q4_0.gguf",
)
# 转换用的母版（f16 10.3 GB）不进发行、也不作为候选：8 GB 卡装不进显存
PORT = 23865
HOST = f"http://127.0.0.1:{PORT}"
MODEL_ID = "ace_music"
# 分轨：audio.cpp 自带的 BS-RoFormer-SW 六轨 GGUF（和音乐生成共用同一个服务，
# max_loaded_models=1，切模型时自动卸载另一个，省显存）
SEP_MODEL_ID = "bs_roformer"
SEP_MODELS = os.path.join(ROOT, "models", "BS-RoFormer-SW-GGUF")
SEP_WEIGHT = os.path.join(SEP_MODELS, "bs-roformer-sw-q8_0.gguf")

_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))
_LOCK = threading.Lock()
_PROC: subprocess.Popen | None = None
# 这台机器上「连一个没人监听的本地端口」不是立刻 RST，而是要等到超时（2 秒），
# 所以绝不能在界面线程上盲目探测：只有我们自己起的进程在跑、或者对方明确要求
# force 时才真的发请求，其余情况直接用已知状态。
_HEALTH = {"ok": False, "at": 0.0, "known": False}


# ---------- 程序与权重 ----------

def exe() -> str:
    env = os.environ.get("AUDIOCPP_BIN")
    if env and os.path.isfile(env):
        return env
    for rel in (
        # 分发包里是这一份：Vulkan 版，旁边带 DLL 和 backend.txt
        ("tools", "audiocpp", "dist", "audiocpp_server.exe"),
        # 编译产物：开发机上的 CUDA 版
        ("tools", "audiocpp", "bin", "audiocpp_server.exe"),
        ("tools", "audiocpp", "build", "windows-vulkan-release", "bin", "audiocpp_server.exe"),
        ("tools", "audiocpp", "build", "windows-cuda-release", "bin", "audiocpp_server.exe"),
    ):
        cand = os.path.join(ROOT, *rel)
        if os.path.isfile(cand):
            return cand
    return ""


def variants() -> list[dict]:
    """同一份权重有两个量化包：Q8_0 歌词最准，Q4_0 最省显存（F16 母版不支持）。"""
    out = []
    for name in VARIANT_ORDER:
        path = os.path.join(MODELS, name)
        if os.path.isfile(path):
            try:
                size = os.path.getsize(path)
            except OSError:
                size = 0
            out.append({"file": name, "size": size, "mb": round(size / 1048576.0)})
    return out


def active_name() -> str:
    """界面选了哪个包；没选过就按 Q8_0 → Q4_0 的顺序挑第一个存在的。"""
    try:
        with open(ACTIVE, encoding="utf-8") as fh:
            name = fh.read().strip()
        if name and os.path.isfile(os.path.join(MODELS, name)):
            return name
    except OSError:
        pass
    for name in VARIANT_ORDER:
        if os.path.isfile(os.path.join(MODELS, name)):
            return name
    return ""


def set_weight(name: str) -> dict:
    """换一个量化包：下次启动服务才生效，正在跑就先停掉（不然显存里还是旧权重）。"""
    path = os.path.join(MODELS, name)
    if not os.path.isfile(path):
        raise RuntimeError(f"没有这个权重文件：{name}")
    os.makedirs(MODELS, exist_ok=True)
    with open(ACTIVE, "w", encoding="utf-8") as fh:
        fh.write(name)
    if running(force=True):
        stop()
    return {"active": name, "size": os.path.getsize(path)}


def weight() -> str:
    """当前选中的那个 gguf；没选就是 Q8_0 优先。"""
    name = active_name()
    return os.path.join(MODELS, name) if name else ""


def sep_weight() -> str:
    """BS-RoFormer-SW 六轨分轨权重；缺失返回空串。"""
    return SEP_WEIGHT if os.path.isfile(SEP_WEIGHT) else ""


def weights() -> tuple[bool, int]:
    path = weight()
    if not path:
        return False, 0
    try:
        return True, os.path.getsize(path)
    except OSError:
        return False, 0


def _backend() -> str:
    """运行时带哪个后端就用哪个；CUDA 版更快，Vulkan 版分发包小。"""
    env = os.environ.get("AUDIOCPP_BACKEND")
    if env:
        return env
    # 分发包里 exe 名不带后端字样，旁边放一个 backend.txt 说明
    exe_path = exe()
    marks = []
    if exe_path:
        marks.append(os.path.join(os.path.dirname(exe_path), "backend.txt"))
    marks.append(os.path.join(ROOT, "tools", "audiocpp", "bin", "backend.txt"))
    for mark in marks:
        try:
            with open(mark, encoding="utf-8") as fh:
                tag = fh.read().strip().lower()
            if tag in ("cuda", "vulkan", "cpu", "hip", "metal"):
                return tag
        except OSError:
            pass
    low = exe_path.lower()
    if "cuda" in low:
        return "cuda"
    if "vulkan" in low:
        return "vulkan"
    return "cuda"


def _config_body() -> dict:
    models: list[dict] = []
    if weight():
        models.append({
            "id": MODEL_ID,
            "family": "ace_music",
            "path": weight().replace("\\", "/"),
            "task": "gen",
            "mode": "streaming",
            # 8 GB 卡：文本编码器放 CPU、解码分片 64 帧，峰值能压到 6.4 GB
            "session_options": {"mem_saver": True},
        })
    sep = sep_weight()
    if sep:
        models.append({
            "id": SEP_MODEL_ID,
            "family": "bs_roformer",
            "path": sep.replace("\\", "/"),
            "task": "sep",
            "mode": "offline",
        })
    return {
        "host": "127.0.0.1",
        "port": PORT,
        "backend": _backend(),
        "device": 0,
        "threads": max(2, min(8, (os.cpu_count() or 4) - 2)),
        "lazy_load": True,
        "max_loaded_models": 1,
        "ui": False,
        "models": models,
    }


def configured_ids() -> set[str]:
    """正在跑的服务里挂了哪些模型 id（config 是起服务时读的，后下的权重要重开才认识）。"""
    try:
        data = _get("/v1/models", timeout=3.0)
    except (OSError, ValueError, urlerr.HTTPError):
        return set()
    out: set[str] = set()
    for item in data.get("data") or []:
        if isinstance(item, dict) and item.get("id"):
            out.add(str(item["id"]))
    return out


# ---------- HTTP ----------

def _get(path: str, timeout: float = 5.0) -> dict:
    req = urllib.request.Request(HOST + path, method="GET")
    with _OPENER.open(req, timeout=timeout) as resp:
        return json.loads(resp.read() or b"{}")


def _post(path: str, body, timeout: float = 10.0):
    req = urllib.request.Request(
        HOST + path,
        data=json.dumps(body).encode("utf-8"),
        method="POST",
        headers={"Content-Type": "application/json"},
    )
    return _OPENER.open(req, timeout=timeout)


def running(force: bool = False) -> bool:
    """服务在不在。

    已知没起时直接返回 False，不去连那个关着的端口——本机连空端口要等两秒超时，
    界面每 1.5 秒问一次状态，就一直卡在这里。只有 `force=True`（启动流程）才真探测。
    """
    if not force:
        if _PROC is not None and _PROC.poll() is not None:
            _HEALTH.update(ok=False, known=True, at=time.time())
            return False
        if _HEALTH["known"] and not _HEALTH["ok"]:
            return False
        if _HEALTH["ok"] and time.time() - _HEALTH["at"] < 2.0:
            return True
    ok = False
    try:
        ok = bool(_get("/health", timeout=0.35))
    except (OSError, ValueError):
        ok = False
    _HEALTH.update(ok=ok, known=True, at=time.time())
    return ok


def _mark_running() -> None:
    _HEALTH.update(ok=True, known=True, at=time.time())


def start(require_id: str = "") -> None:
    """起服务，等 /health 通。模型是懒加载，这里只等进程起来。

    require_id 指定这次要用的模型：如果服务已经在跑但当时配置里没有这份权重
    （例如服务起来后才下载完模型），会重启服务重新读配置。
    """
    global _PROC
    with _LOCK:
        if running(force=True):
            if not require_id or require_id in configured_ids():
                _mark_running()
                return
            # 运行中的配置没有要用的模型：收掉，按最新权重重起
            try:
                _post("/v1/tasks/unload_all_models", {})
            except (OSError, ValueError, urlerr.HTTPError):
                pass
            if _PROC is not None:
                try:
                    _PROC.terminate()
                    _PROC.wait(timeout=8)
                except (OSError, subprocess.TimeoutExpired):
                    try:
                        _PROC.kill()
                    except OSError:
                        pass
                _PROC = None
            _HEALTH.update(ok=False, known=True, at=time.time())
        path = exe()
        if not path:
            raise RuntimeError("没找到 audiocpp_server.exe（tools/audiocpp 下）")
        entries = _config_body()["models"]
        ids = {m["id"] for m in entries}
        if require_id and require_id not in ids:
            if require_id == MODEL_ID:
                raise RuntimeError("没找到 ace-music-v1-flash-q8_0.gguf（models/ace-music-v1-flash 下）")
            if require_id == SEP_MODEL_ID:
                raise RuntimeError(
                    "没找到 BS-RoFormer-SW 权重（models/BS-RoFormer-SW-GGUF 下）"
                )
            raise RuntimeError(f"没有配置要用的模型：{require_id}")
        if not entries:
            raise RuntimeError("没有可用模型：先下载 ACE Music 或 BS-RoFormer-SW 权重")
        os.makedirs(BASE, exist_ok=True)
        with open(CONFIG, "w", encoding="utf-8") as fh:
            json.dump(_config_body(), fh, ensure_ascii=False, indent=2)
        kw: dict = {}
        if os.name == "nt":
            kw["creationflags"] = 0x08000000  # 不弹黑框
        log = os.path.join(ROOT, "logs", "audiocpp.log")
        os.makedirs(os.path.dirname(log), exist_ok=True)
        _PROC = subprocess.Popen(
            [path, "--config", CONFIG],
            cwd=ROOT,
            stdout=open(log, "ab"),
            stderr=subprocess.STDOUT,
            **kw,
        )
    deadline = time.time() + 200.0
    while time.time() < deadline:
        time.sleep(0.7)
        if running(force=True):
            _mark_running()
            return
        if _PROC is not None and _PROC.poll() is not None:
            raise RuntimeError("audio.cpp 服务退出了，看 logs/audiocpp.log")
    raise RuntimeError("audio.cpp 服务起不来（120 秒超时）")


def stop() -> None:
    global _PROC
    _HEALTH.update(ok=False, known=True, at=time.time())
    try:
        _post("/v1/tasks/unload_all_models", {})
    except (OSError, ValueError, urlerr.HTTPError):
        pass
    with _LOCK:
        if _PROC is not None:
            try:
                _PROC.terminate()
                _PROC.wait(timeout=8)
            except (OSError, subprocess.TimeoutExpired):
                try:
                    _PROC.kill()
                except OSError:
                    pass
            _PROC = None
        else:
            # 不是我们起的（比如上次残留），没人可关
            pass


# ---------- 生成 ----------

WAV_BYTES_PER_SEC = 48000 * 2 * 2  # 48 kHz / 立体声 / 16-bit


def _wav_seconds(data: bytes) -> float:
    """一段 WAV 数据的时长：按 fmt 里的采样率/声道/位深算，算不出按 48k 立体声估。"""
    if len(data) < 44:
        return 0.0
    try:
        channels = int.from_bytes(data[22:24], "little")
        rate = int.from_bytes(data[24:28], "little")
        bits = int.from_bytes(data[34:36], "little")
        if rate and channels and bits:
            return len(data) / (rate * channels * (bits // 8))
    except (ValueError, IndexError):
        pass
    return len(data) / WAV_BYTES_PER_SEC


def _request_body(caption: str, lyrics: str, duration: float, seed: int,
                  abc: bool, options: dict) -> dict:
    opt: dict = {"duration_sec": float(duration)}
    if lyrics.strip():
        opt["lyrics"] = lyrics
    steps = int(float(options.get("steps") or 0))
    if steps > 0:
        opt["num_inference_steps"] = max(4, min(60, steps))
    sampler = str(options.get("sampler") or "")
    if sampler in ("ab3", "euler"):
        opt["sampler_mode"] = sampler
    # 谱子默认就要：少这一步，音乐列表里的「看谱」就永远是空的
    opt["generate_score"] = True
    _ = abc  # 参数留着，接口不变
    req = {"text": caption, "options": opt}
    if seed >= 0:
        req["seed"] = int(seed)
    return {"model": MODEL_ID, "stream_format": "sse", "request": req}


def run_job(song_id: str, caption: str, lyrics: str, duration: float, seed: int,
            abc: bool, options: dict, progress: dict, done) -> None:
    """一首歌：开 SSE、累音频、写成品。progress/done 是上层给的回调容器。"""
    body = _request_body(caption, lyrics, duration, seed, abc, options)
    req = urllib.request.Request(
        HOST + "/v1/tasks/stream",
        data=json.dumps(body).encode("utf-8"),
        method="POST",
        headers={"Content-Type": "application/json", "Accept": "text/event-stream"},
        # 3 分钟的歌在 8 GB 卡上要几分钟，连接别提前断
    )
    chunks: list[bytes] = []
    final: dict = {}
    err = ""
    t0 = time.time()
    try:
        with _OPENER.open(req, timeout=3600) as resp:
            for raw in resp:
                line = raw.decode("utf-8", "replace").strip()
                if not line.startswith("data:"):
                    continue
                payload = line[5:].strip()
                if payload in ("[DONE]", ""):
                    continue
                try:
                    ev = json.loads(payload)
                except ValueError:
                    continue
                if ev.get("type") in ("error", "task.stream.error"):
                    # 引擎在流里报错（比如模型族不支持、权重不匹配）时要把它带出来，
                    # 不能再吞成「服务没有返回音频」。
                    detail = ev.get("error") or ev.get("message") or ev
                    if isinstance(detail, dict):
                        detail = detail.get("message") or json.dumps(detail, ensure_ascii=False)
                    err = str(detail).strip()[:300] or "引擎返回了错误"
                    break
                if ev.get("type") == "task.stream.event":
                    inner = ev.get("event") or {}
                    audio = inner.get("audio")
                    if audio:
                        chunks.append(audio)
                        secs = _wav_seconds(base64.b64decode(audio))
                        progress["seconds"] = progress.get("seconds", 0.0) + secs
                        progress["stage"] = "渲染中"
                    elif inner.get("is_final"):
                        progress["stage"] = "收尾"
                elif ev.get("type") == "task.stream.done":
                    final = ev.get("result") or {}
                    break
    except Exception as exc:  # noqa: BLE001
        done(False, f"{exc}", "")
        return
    audio_b64 = final.get("audio") or ""
    data = base64.b64decode(audio_b64) if audio_b64 else b""
    if not data and chunks:
        data = _concat_wavs([base64.b64decode(c) for c in chunks])
    if not data:
        done(False, err or "服务没有返回音频", "")
        return
    os.makedirs(OUT, exist_ok=True)
    wav = os.path.join(OUT, f"{song_id}.wav")
    with open(wav, "wb") as fh:
        fh.write(data)
    # 谱子：服务把 ABC 放在结果的 text 里（我们在引擎侧改过一处，见 docs）
    abc_text = str(final.get("text") or "").strip()
    if abc_text:
        scores = os.path.join(BASE, "scores")
        os.makedirs(scores, exist_ok=True)
        with open(os.path.join(scores, f"{song_id}.abc"), "w", encoding="utf-8") as fh:
            fh.write(abc_text)
    progress["seconds"] = max(progress.get("seconds", 0.0), _wav_seconds(data))
    progress["elapsed"] = time.time() - t0
    done(True, "", wav)


def _http_error_text(exc: urlerr.HTTPError) -> str:
    """把引擎的 HTTP 错误体压成一句人话。"""
    try:
        raw = exc.read().decode("utf-8", "replace")
    except Exception:  # noqa: BLE001
        return str(exc)
    try:
        j = json.loads(raw)
    except ValueError:
        return raw.strip()[:300] or str(exc)
    if isinstance(j, dict):
        err = j.get("error") or j.get("detail") or j.get("message") or raw
        if isinstance(err, dict):
            err = err.get("message") or json.dumps(err, ensure_ascii=False)
        return str(err)[:300]
    return raw.strip()[:300] or str(exc)


def separate_wav(wav_path: str, timeout: float = 3600.0) -> dict[str, bytes]:
    """把 44.1 kHz 立体声 WAV 交给 BS-RoFormer-SW 六轨分离，返回 {轨名: WAV 字节}。"""
    body = {
        "model": SEP_MODEL_ID,
        "request": {"audio": os.path.abspath(wav_path).replace("\\", "/")},
    }
    req = urllib.request.Request(
        HOST + "/v1/tasks/run",
        data=json.dumps(body).encode("utf-8"),
        method="POST",
        headers={"Content-Type": "application/json"},
    )
    try:
        with _OPENER.open(req, timeout=timeout) as resp:
            data = json.loads(resp.read() or b"{}")
    except urlerr.HTTPError as exc:
        raise RuntimeError(_http_error_text(exc)) from exc
    except Exception as exc:  # noqa: BLE001
        raise RuntimeError(f"BS-RoFormer 分离失败：{exc}") from exc
    if isinstance(data, dict) and data.get("error"):
        raise RuntimeError(str(data.get("error"))[:300])
    outs = data.get("named_audio_outputs") if isinstance(data, dict) else None
    if not isinstance(outs, list):
        outs = []
    parts: dict[str, bytes] = {}
    for item in outs:
        if not isinstance(item, dict):
            continue
        sid = str(item.get("id") or "").strip()
        audio_b64 = str(item.get("audio") or "")
        if not sid or not audio_b64:
            continue
        try:
            raw = base64.b64decode(audio_b64)
        except Exception:  # noqa: BLE001
            continue
        if raw:
            parts[sid] = raw
    if not parts:
        raise RuntimeError("BS-RoFormer 没有返回分轨音频")
    return parts


def _concat_wavs(parts: list[bytes]) -> bytes:
    """把多段 WAV 拼成一个：保留第一段头，其余去头取 PCM。"""
    if not parts:
        return b""
    head = parts[0][:44]
    body = parts[0][44:]
    if len(parts) > 1:
        body += b"".join(p[44:] for p in parts[1:])
    return head + body
