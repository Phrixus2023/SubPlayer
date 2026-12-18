"""直播间开播检测 + 后台录制。

这里只做两件事：

1. `status_many(urls)` —— 问抖音「这几个房间现在在不在播」。并行探测、互不阻塞，
   给播放器的直播列表画状态点用。
2. `record_start / record_stop / list_jobs` —— 在播时把流转存成本地 `.flv`。

**录的是什么**：CDN 的原始 FLV 字节，`live.pump` 原样读、原样写，不转码也不重封装。
所以文件就是标准 FLV，VLC / ffmpeg / 本项目播放器都能直接放。
**断流怎么办**：主播下播、CDN 抖动都会让读循环结束；按 `RETRY` 间隔重连，
连续 `MAX_FAILS` 次连不上才收工——一次网络抖就把整场录制结束掉是最糟的体验。
**进程边界**：录制线程是 daemon，播放器关掉后端退出时线程跟着走，
已经写下去的数据都在磁盘上（FLV 天然可随时截断）。
"""
from __future__ import annotations

import logging
import os
import re
import subprocess
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from typing import Any

log = logging.getLogger("subplayer.live-rec")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT_DIR = os.path.join(ROOT, "work", "recordings")

# 录的一直是 CDN 原始 FLV（断流也不会把文件写坏）；mp4/mkv/ts 是收尾时
# 用 ffmpeg -c copy 转封装，不重编码，所以几乎不花时间。
FORMATS = ("flv", "mp4", "mkv", "ts")

RETRY = 5.0        # 断流重试间隔（秒）
MAX_FAILS = 6      # 连续失败多少次才放弃

_lock = threading.Lock()
_jobs: dict[str, dict[str, Any]] = {}
# 同一 URL 的 resolve/建任务/启动线程也要互斥；只锁 _jobs 检查会让两个并发
# start 都看到“没有任务”，随后各开一路写同一个新文件。
_starting: dict[str, threading.Event] = {}

STATUS_WORKERS = 4


def _safe(name: str) -> str:
    """文件名里不能有的字符压成下划线；空名退成「直播」。"""
    s = re.sub(r'[\\/:*?"<>|\r\n\t]+', "_", (name or "").strip()).strip("_ .")
    return s[:48] or "直播"


def _ts() -> str:
    return time.strftime("%Y%m%d-%H%M%S")


def status_one(url: str) -> dict:
    """探测一个地址：在播 / 没在播 / 探测出错（网络等）。

    `live.resolve` 本身就会校验「是否在播」，所以这里不必再单独请求一次页面。
    它的 20 秒内存缓存顺带把「列表轮询」压得很轻。
    """
    from . import live

    try:
        out = live.resolve(url)
        return {
            "url": url,
            "state": "live",
            "title": str(out.get("title") or ""),
            "anchor": str(out.get("anchor") or ""),
            "room": str(out.get("room_id") or ""),
            "error": "",
        }
    except live.LiveError as e:
        # 绝大多数是「没在播」；房间不存在、解析失败也落在这条，文案原样带回前端
        return {"url": url, "state": "offline", "title": "", "anchor": "", "room": "", "error": str(e)}
    except Exception as e:  # noqa: BLE001
        log.exception("直播状态检测失败")
        return {
            "url": url,
            "state": "error",
            "title": "",
            "anchor": "",
            "room": "",
            "error": f"{type(e).__name__}: {e}",
        }


def status_many(urls: list[str], workers: int = STATUS_WORKERS) -> list[dict]:
    """一次问一批。去重、保序；单条失败不影响别的。"""
    seen: set[str] = set()
    items: list[str] = []
    for u in urls:
        u = (u or "").strip()
        if u and u not in seen:
            seen.add(u)
            items.append(u)
    if not items:
        return []
    with ThreadPoolExecutor(
        max_workers=max(1, min(workers, len(items))),
        thread_name_prefix="live-status",
    ) as ex:
        return list(ex.map(status_one, items))


def _snapshot(job: dict[str, Any]) -> dict:
    alive = job["thread"].is_alive()
    stop_set = job["stop"].is_set()
    # finalizing 只表示正在转封装；stop 已置位但还卡在关流时由 stopping 表示。
    finalizing = bool(job.get("finalizing"))
    return {
        "url": job["url"],
        "path": job["path"],
        "title": job["title"],
        "recording": alive and not finalizing,
        "finalizing": finalizing,
        "stopping": stop_set,
        "ended": job.get("ended"),
        "bytes": job["bytes"],
        "started": job["started"],
        "error": job.get("hint", ""),
    }


def _loop(job: dict[str, Any]) -> None:
    """录制主循环：连上 → 一直写到流断 → 等一会儿再连，直到被停或连续失败太多。"""
    from . import live

    if job.get("hls"):
        _loop_hls(job)
        return

    fails = 0
    while not job["stop"].is_set() and fails < MAX_FAILS:
        try:
            resp = live.open_stream(job["room"])
            job["resp"] = resp
            with open(job["tmp"], "ab") as f:
                for block in live.pump(resp):
                    if job["stop"].is_set():
                        break
                    f.write(block)
                    job["bytes"] += len(block)
            job["resp"] = None
            fails = 0
            if job["stop"].is_set():
                break
            # 流自然结束：可能只是抖了一下，也可能是下播。等一轮再试。
            if job["stop"].wait(RETRY):
                break
        except Exception as e:  # noqa: BLE001
            job["hint"] = str(e)
            log.warning("直播录制中断（%s）：%s", job["url"], e)
            fails += 1
            if job["stop"].wait(RETRY):
                break
    # 先换壳再记结束时间：前端以 `ended` 为准判断「这场录完了」
    job["finalizing"] = True
    try:
        _finalize(job)
    finally:
        job["finalizing"] = False
        job["ended"] = time.time()


def _loop_hls(job: dict[str, Any]) -> None:
    """HLS 录制：让 ffmpeg 读本机中转地址，边拉边写成 TS。

    为什么不让 Python 自己下 m3u8：分片、密钥、相对路径、鉴权头都在
    StreamGet/HLS 中转层处理，ffmpeg 读本机 `/api/live/stream/{token}`
    最省事，也不会把上游签名散落在录制代码里。
    """
    from .jobs import FFMPEG, need_tool

    need_tool(FFMPEG, "ffmpeg")
    fails = 0
    while not job["stop"].is_set() and fails < MAX_FAILS:
        cmd = [
            FFMPEG, "-y", "-hide_banner", "-loglevel", "error",
            "-i", job["input"], "-c", "copy", "-f", "mpegts", job["tmp"],
        ]
        try:
            proc = subprocess.Popen(
                cmd,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
        except Exception as e:  # noqa: BLE001
            job["hint"] = f"启动 ffmpeg 失败：{e}"
            fails += 1
            if job["stop"].wait(RETRY):
                break
            continue
        job["proc"] = proc
        while proc.poll() is None:
            if job["stop"].wait(1.0):
                proc.terminate()
                try:
                    proc.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    proc.kill()
                break
            try:
                job["bytes"] = os.path.getsize(job["tmp"])
            except OSError:
                pass
        job["proc"] = None
        rc = proc.poll()
        try:
            job["bytes"] = os.path.getsize(job["tmp"])
        except OSError:
            pass
        if job["stop"].is_set():
            break
        if rc == 0:
            fails = 0
        else:
            fails += 1
            job["hint"] = f"ffmpeg 录制中断（退出码 {rc}）"
            log.warning("HLS 录制中断（%s）：退出码 %s", job["url"], rc)
        if job["stop"].wait(RETRY):
            break
    job["finalizing"] = True
    try:
        _finalize(job)
    finally:
        job["finalizing"] = False
        job["ended"] = time.time()


def _finalize(job: dict[str, Any]) -> None:
    """收尾：格式不是 flv 就用 ffmpeg 转封装（`-c copy`，不重编码）。

    一直往 FLV 写是有意为之：mp4/mkv 的文件头是收尾才补的，边写边断流就整段
    废掉；FLV 随便截断都能放。所以先落 `.flv`，收工时再换壳。
    """
    src = job.get("tmp") or job["path"]
    dst = job["path"]
    fmt = job.get("fmt", "flv")
    if fmt == "flv" or src == dst or not os.path.exists(src):
        return
    if os.path.getsize(src) <= 0:
        return
    try:
        from .jobs import FFMPEG

        cmd = [FFMPEG, "-y", "-hide_banner", "-loglevel", "error", "-i", src, "-c", "copy"]
        if fmt == "mp4":
            # 不带 faststart 的话 moov 在文件尾，播放器要读到末尾才起播
            cmd += ["-movflags", "+faststart"]
        cmd.append(dst)
        log.info("转封装 %s → %s", os.path.basename(src), os.path.basename(dst))
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=300,
                           creationflags=flags)
        if r.returncode != 0 or not os.path.exists(dst) or os.path.getsize(dst) <= 0:
            raise RuntimeError(((r.stderr or "").strip().splitlines() or ["ffmpeg 转换失败"])[-1])
        os.remove(src)
    except Exception as e:  # noqa: BLE001
        # 转封装失败不能连带把录像丢了：改回 FLV 路径，提示一句
        log.warning("转封装失败（%s），保留 FLV：%s", fmt, e)
        job["hint"] = f"转封装成 {fmt} 失败，已保留 FLV 文件"
        job["path"] = src


def record_start(
    url: str,
    name: str = "",
    dir: str = "",
    fmt: str = "flv",
    local_base: str = "",
) -> dict:
    """开始录一个地址。已经录着/正在启动就返回现状；没在播会抛 `live.LiveError`。

    `dir` 空则落默认 `work/recordings`；`fmt` 取 `FORMATS` 之一。
    `local_base` 是本机后端 origin；HLS 平台让 ffmpeg 读本机中转地址。
    """
    from . import live

    url = (url or "").strip()
    if not url:
        raise live.LiveError("还没填直播间地址")

    fmt = (fmt or "flv").strip().lower().lstrip(".")
    if fmt not in FORMATS:
        fmt = "flv"

    # 每个 URL 只放一个调用者完成 resolve → 建文件 → start。其他并发请求等它
    # 完成后复用同一个 job，而不是各自启动 ffmpeg/写线程。
    while True:
        with _lock:
            existing = _jobs.get(url)
            if existing is not None and existing["thread"].is_alive():
                return _snapshot(existing)
            claim = _starting.get(url)
            if claim is None:
                claim = threading.Event()
                _starting[url] = claim
                owner = True
            else:
                owner = False
        if not owner:
            claim.wait(timeout=30.0)
            with _lock:
                existing = _jobs.get(url)
                if existing is not None and existing["thread"].is_alive():
                    return _snapshot(existing)
                if url not in _starting:
                    # 首启失败且没有留下任务：等待者可尝试成为下一个 owner。
                    continue
            # 超时或首启仍卡在 resolve：不能冒险再起一路写同一房间；返回忙碌。
            raise live.LiveError("该地址正在启动录制，请稍后重试")
        break

    try:
        info = live.resolve(url)  # 没在播：抛给调用方，前端显示原因
        room = str(info.get("room_id") or url)
        stream_url = str(info.get("url") or "")
        hls = ".m3u8" in stream_url or bool(info.get("hls"))
        title = (name or "").strip() or str(info.get("title") or info.get("anchor") or "直播")
        out_dir = (dir or "").strip() or OUT_DIR
        try:
            os.makedirs(out_dir, exist_ok=True)
        except OSError as e:
            raise live.LiveError(f"录制目录不可用：{out_dir}（{e.strerror or e}）") from e
        base = os.path.join(out_dir, f"{_safe(title)}_{_ts()}")
        final = f"{base}.{fmt}"
        # HLS 先落 TS（断流时 TS 也能直接放），收工再换壳；FLV 平台维持原路径。
        tmp = f"{base}.ts" if hls else (final if fmt == "flv" else f"{base}.flv")
        input_url = f"{local_base.rstrip('/')}/api/live/stream/{room}" if hls and local_base else stream_url

        job: dict[str, Any] = {
            "url": url,
            "room": room,
            "title": title,
            "path": final,
            "tmp": tmp,
            "fmt": fmt,
            "hls": hls,
            "input": input_url,
            "stop": threading.Event(),
            "bytes": 0,
            "started": time.time(),
            "hint": "",
            "resp": None,
            "proc": None,
            "ended": None,
            "finalizing": False,
        }
        job["thread"] = threading.Thread(target=_loop, args=(job,), name="live-rec", daemon=True)
        with _lock:
            _jobs[url] = job
        job["thread"].start()
        log.info("开始录制 %s → %s", url, final)
        return _snapshot(job)
    finally:
        with _lock:
            if _starting.get(url) is claim:
                _starting.pop(url, None)
            claim.set()


def record_stop(url: str) -> dict:
    """请求停止录制并最多等 20 秒；超时如实返回未停止及当前阶段。"""
    url = (url or "").strip()
    with _lock:
        job = _jobs.get(url)
    if job is None:
        return {"url": url, "stopped": False, "recording": False, "path": "", "bytes": 0}
    job["stop"].set()
    resp = job.get("resp")
    if resp is not None:
        try:
            resp.close()
        except Exception:  # noqa: BLE001
            pass
    proc = job.get("proc")
    if proc is not None and proc.poll() is None:
        try:
            proc.terminate()
        except Exception:  # noqa: BLE001
            pass
    job["thread"].join(timeout=20.0)
    alive = job["thread"].is_alive()
    log.info("停止录制 %s（%d 字节，alive=%s）", url, job["bytes"], alive)
    # stopped 只表示线程确实退出、收尾完成；仍存活时由 snapshot 区分 recording
    # 与 finalizing，不能把“已发停止请求”谎报成 stopped:true。
    return {"stopped": not alive, **_snapshot(job)}


def list_jobs() -> list[dict]:
    with _lock:
        jobs = list(_jobs.values())
    return [_snapshot(j) for j in jobs]
