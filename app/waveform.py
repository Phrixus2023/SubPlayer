"""音频波形：给时间轴画一条峰值带。

为什么要自己算而不是让 ffmpeg 出图：
`-filter_complex showwavespic` 只能给一张静态 PNG，时间轴一放大（窗口缩到 1 秒）
就糊成一片；而时间轴真正要用的是「每个像素列对应哪一段声音」，必须能跟着
`view_start / view_span` 重新采样，所以这里存的是**峰值数组**，不是图。

做法：
1. ffmpeg 解成单声道 8kHz s16le，直接从 stdout 流式读（不落中间文件）；
2. 每 WINDOW_MS 毫秒取一次 (min, max)，转成 i8（-128..127）；
3. 写进 work/<job_id>/waveform.bin，第二次打开直接读缓存。

文件格式（小端）：
  magic  4B  "SPWV"
  ver    1B  1
  win_ms 2B  u16     —— 每点覆盖的毫秒数
  count  4B  u32     —— 点数
  data   count*2B    —— 每点 min(i8) + max(i8)

3 分钟片子约 9000 点（18KB）；两小时电影约 720k 点（1.4MB）。
"""
from __future__ import annotations

import os
import struct
import threading

from .jobs import FFMPEG, WORK_DIR

WINDOW_MS = 20
SAMPLE_RATE = 8000
# 一次读 64KB（8192 个 s16 样本）—— 大文件也不会把整条音轨读进内存
CHUNK_BYTES = 65536

_locks: dict[str, threading.Lock] = {}
_locks_guard = threading.Lock()

_cache: dict[str, bytes] = {}

MAGIC = b"SPWV"
VERSION = 1


def cache_path(job_id: str) -> str:
    return os.path.join(WORK_DIR, job_id, "waveform.bin")


def path_key(path: str) -> str:
    """本地播放（没有任务 id）时的缓存键：按绝对路径哈希。

    放在 work/local-<hash>/waveform.bin，跟随同一个 work 目录，重启后仍能复用。
    """
    import hashlib

    norm = os.path.normcase(os.path.abspath(path))
    return "local-" + hashlib.sha1(norm.encode("utf-8", "ignore")).hexdigest()[:16]


def _lock_for(job_id: str) -> threading.Lock:
    with _locks_guard:
        lock = _locks.get(job_id)
        if lock is None:
            lock = threading.Lock()
            _locks[job_id] = lock
        return lock


def _decode_peaks(source_path: str) -> tuple[list[int], list[int]] | None:
    """跑 ffmpeg，按窗口算 min/max。无音轨 / 解码失败返回 None。"""
    import numpy as np
    import subprocess

    from .jobs import need_tool

    need_tool(FFMPEG, "ffmpeg")
    per_window = max(1, SAMPLE_RATE * WINDOW_MS // 1000)
    proc = subprocess.Popen(
        [FFMPEG, "-v", "error", "-i", source_path, "-vn", "-ac", "1",
         "-ar", str(SAMPLE_RATE), "-f", "s16le", "-"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        creationflags=0x08000000 if os.name == "nt" else 0,  # CREATE_NO_WINDOW
    )
    mins: list[int] = []
    maxs: list[int] = []
    rem = np.empty(0, dtype=np.int16)
    try:
        while True:
            chunk = proc.stdout.read(CHUNK_BYTES)
            if not chunk:
                break
            arr = np.frombuffer(chunk, dtype=np.int16)
            if rem.size:
                arr = np.concatenate([rem, arr])
            n = arr.size // per_window
            if n:
                block = arr[: n * per_window].reshape(n, per_window)
                # 量化到 i8：时间轴上一条竖线只有几十像素高，i16 的精度用不上
                mins.extend((block.min(axis=1) >> 8).astype(np.int8).tolist())
                maxs.extend((block.max(axis=1) >> 8).astype(np.int8).tolist())
            rem = arr[n * per_window:]
    finally:
        proc.stdout.close()
        proc.stderr.close()
        code = proc.wait()

    if code != 0 or not mins:
        return None
    # 尾巴不足一个窗口的样本：补一个点，别让最后几十毫秒空着
    if rem.size:
        mins.append(int(rem.min()) >> 8)
        maxs.append(int(rem.max()) >> 8)
    return mins, maxs


def build(job_id: str, source_path: str) -> bytes | None:
    """生成波形并写缓存；并发请求只算一次。"""
    with _lock_for(job_id):
        cached = _cache.get(job_id)
        if cached is not None:
            return cached
        path = cache_path(job_id)
        if os.path.exists(path):
            try:
                with open(path, "rb") as f:
                    data = f.read()
                if _valid(data):
                    _cache[job_id] = data
                    return data
            except OSError:
                pass
        if not source_path or not os.path.exists(source_path):
            return None
        peaks = _decode_peaks(source_path)
        if not peaks:
            return None
        mins, maxs = peaks
        count = min(len(mins), len(maxs))
        payload = bytearray()
        payload.extend(MAGIC)
        payload.append(VERSION)
        payload.extend(struct.pack("<HI", WINDOW_MS, count))
        for i in range(count):
            payload.append(mins[i] & 0xFF)
            payload.append(maxs[i] & 0xFF)
        data = bytes(payload)
        try:
            os.makedirs(os.path.dirname(path), exist_ok=True)
            tmp = path + ".tmp"
            with open(tmp, "wb") as f:
                f.write(data)
            os.replace(tmp, path)
        except OSError:
            # 写不进缓存也不是错误：这次照样能把波形给出去
            pass
        _cache[job_id] = data
        return data


def _valid(data: bytes) -> bool:
    if len(data) < 11 or data[:4] != MAGIC or data[4] != VERSION:
        return False
    count = struct.unpack("<I", data[7:11])[0]
    return len(data) == 11 + count * 2


def peek(job_id: str) -> bytes | None:
    """只读缓存，不触发解码（给「先给界面一份旧的、后台再补」用）。"""
    cached = _cache.get(job_id)
    if cached is not None:
        return cached
    path = cache_path(job_id)
    if not os.path.exists(path):
        return None
    try:
        with open(path, "rb") as f:
            data = f.read()
    except OSError:
        return None
    if not _valid(data):
        return None
    _cache[job_id] = data
    return data


def forget(job_id: str) -> None:
    """任务删掉时清掉内存副本（文件由 jobs 的目录清理带走）。"""
    _cache.pop(job_id, None)
