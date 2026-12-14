"""直播/广播的实时音量表 + 波形。

画面里那台「收音机」的频谱要完全由声音驱动，不能自己动，所以这里
不只算总响度，还把 ffmpeg 解出来的 PCM 切成一格一格的包络：

- `astats` 每帧给一行 RMS → 总响度 level（0~1）；
- 同时把同一份音频以 s16le 吐到 stdout，按 0.125 秒一段、
  每段取 64 个短窗的峰值 → 一条真实的波形轮廓 wave。

播放器每秒问十几次，拿到的永远是最新一段的真实数据；没人问 20 秒
就把 ffmpeg 收掉。
"""

from __future__ import annotations

import math
import os
import re
import subprocess
import sys
import threading
import time

from .jobs import FFMPEG

IDLE_SECS = 20.0
# -re 之后 astats 每 0.02 秒一行、PCM 每 0.125 秒一段
STALE_SECS = 2.5

# PCM：8 kHz、单声道、16 bit → 每秒 16000 字节
RATE = 8000
CHUNK_SECS = 0.125
CHUNK_SAMPLES = int(RATE * CHUNK_SECS)  # 1000
WAVE_COLS = 64
_GAIN_MAX = 6.0  # 自适应归一时最多放大 6 倍，免得安静段把底噪也糊上去

_LOCK = threading.Lock()
_ROOMS: dict[str, dict] = {}

_RMS = re.compile(r"lavfi\.astats\.Overall\.RMS_level=(-?\d+(?:\.\d+)?|-inf|[+-]?inf)")


def _port() -> int:
    """后端自己的端口。8765 被别的安装占着时播放器会顺延到 8766/8767……

    这里不能写死 8765：ffmpeg 要读的是**本进程**的 `/api/live/stream/<token>`，
    连到另一个安装的后端上，会话 token 对不上，返回 404，波形就一直是 0。
    端口来源：环境变量 SUBT_PORT / SUBTRANS_PORT → uvicorn 启动参数（`--port`）→ 默认 8765。
    """
    for name in ("SUBT_PORT", "SUBTRANS_PORT"):
        value = (os.environ.get(name) or "").strip()
        if value.isdigit():
            return int(value)
    args = sys.argv[1:]
    for i, arg in enumerate(args[:-1]):
        if arg in ("--port", "-p") and args[i + 1].isdigit():
            return int(args[i + 1])
    return 8765


def _local_base() -> str:
    base = os.environ.get("SUBTRANS_LOCAL_BASE", "").strip()
    if base:
        return base.rstrip("/")
    return f"http://127.0.0.1:{_port()}"


def _spawn(room: str) -> dict | None:
    if not FFMPEG or not os.path.isfile(FFMPEG):
        return None
    url = f"{_local_base()}/api/live/stream/{room}"
    cmd = [
        FFMPEG,
        "-hide_banner",
        "-nostdin",
        # 按原速读：不然 live 的 m3u8 一次能吐几十秒，波形会跑到声音前面
        "-re",
        "-loglevel",
        "info",
        "-i",
        url,
        "-vn",
        "-ac",
        "1",
        "-ar",
        str(RATE),
        "-af",
        "astats=metadata=1:reset=1,"
        "ametadata=print:key=lavfi.astats.Overall.RMS_level",
        # 同一份音频再从 stdout 吐成裸 PCM，给波形用
        "-f",
        "s16le",
        "-acodec",
        "pcm_s16le",
        "-",
    ]
    flags = 0x08000000 if os.name == "nt" else 0  # CREATE_NO_WINDOW
    try:
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            creationflags=flags,
        )
    except OSError:
        return None
    state = {
        "proc": proc,
        "db": -90.0,
        "level": 0.0,
        "wave": [0.0] * WAVE_COLS,
        "at": time.time(),
        "asked": time.time(),
    }

    def stats() -> None:
        assert proc.stderr is not None
        for raw in proc.stderr:
            m = _RMS.search(raw.decode("utf-8", "replace"))
            if not m:
                continue
            text = m.group(1)
            db = -90.0 if "inf" in text else float(text)
            state["db"] = db
            # 说话的峰值大致 -30~-8 dB，取 -50~-5 铺满 0~1
            state["level"] = max(0.0, min(1.0, (db + 50.0) / 45.0))
            state["at"] = time.time()

    def pcm() -> None:
        out = proc.stdout
        assert out is not None
        width = CHUNK_SAMPLES * 2
        buf = b""
        while True:
            part = out.read(width)
            if not part:
                return
            buf += part
            # ffmpeg 的块边界和我们要的不一定对得上，攒够一整段再切
            while len(buf) >= width:
                block = buf[:width]
                buf = buf[width:]
                cols = WAVE_COLS
                step = CHUNK_SAMPLES // cols
                raw: list[float] = []
                for c in range(cols):
                    # 用这一小格的 RMS 而不是单个峰值：峰值太尖，整条带子会顶到天花板
                    acc = 0.0
                    base = c * step
                    for s in range(base, base + step):
                        v = int.from_bytes(block[s * 2 : s * 2 + 2], "little", signed=True)
                        acc += float(v) * float(v)
                    raw.append(((acc / step) ** 0.5) / 32768.0)
                # 自适应归一：每段按自己的最响那一格铺到 0.9，台子大声小声画面都饱满；
                # 增益起音快、落音慢，免得整条带子随每段忽大忽小地闪
                loud = max(raw) if raw else 0.0
                target = min(_GAIN_MAX, 0.8 / loud) if loud > 0.004 else 0.0
                agc = state.get("agc", 1.0)
                agc += (target - agc) * (0.75 if target > agc else 0.18)
                state["agc"] = agc
                wave = [min(1.0, r * agc) for r in raw]
                state["wave"] = wave
                if state["at"] < time.time() - 1.0:
                    state["at"] = time.time()

    threading.Thread(target=stats, name=f"level-{room}", daemon=True).start()
    threading.Thread(target=pcm, name=f"wave-{room}", daemon=True).start()
    return state


def _kill(state: dict) -> None:
    proc = state.get("proc")
    if proc is None:
        return
    try:
        if proc.poll() is None:
            proc.kill()
    except OSError:
        pass


def _reap(now: float) -> None:
    for room, state in list(_ROOMS.items()):
        idle = now - float(state.get("asked") or 0.0)
        dead = state["proc"].poll() is not None
        if idle > IDLE_SECS or dead:
            _kill(state)
            _ROOMS.pop(room, None)


def level(room: str) -> dict:
    """这一刻的响度 + 最新一段的真实波形。"""
    now = time.time()
    with _LOCK:
        _reap(now)
        state = _ROOMS.get(room)
        if state is None or state["proc"].poll() is not None:
            if state is not None:
                _kill(state)
            state = _spawn(room)
            if state is None:
                return {"ok": False, "level": 0.0, "db": -90.0, "age": 0.0, "wave": []}
            _ROOMS[room] = state
        state["asked"] = now
        age = now - float(state["at"])
        return {
            "ok": age <= STALE_SECS,
            "level": round(float(state["level"]), 3),
            "db": round(float(state["db"]), 1),
            "age": round(age, 2),
            "wave": [round(v, 3) for v in state["wave"]],
        }


def stop(room: str = "") -> dict:
    """手动收摊（切台/停播时调）。"""
    with _LOCK:
        if room:
            state = _ROOMS.pop(room, None)
            if state:
                _kill(state)
        else:
            for state in _ROOMS.values():
                _kill(state)
            _ROOMS.clear()
    return {"ok": True}
