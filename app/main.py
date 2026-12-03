"""FastAPI 入口：两步式字幕工具（① 转录 → 人工确认 → ② 翻译 → 导出）。"""
from __future__ import annotations

import logging
import os
import time
from logging.handlers import RotatingFileHandler
from typing import Literal

from fastapi import FastAPI, File, Form, HTTPException, Request, UploadFile
from fastapi.responses import FileResponse, HTMLResponse, Response
from pydantic import BaseModel, ConfigDict

from . import jobs as jobs_mod
from .jobs import cue_index_at, near_index_at
from .subtitles import (
    FORMAT_META, apply_offset, build_ass, build_subtitle, get_style,
    layout_segments, load_style_file, reset_style, save_style_file,
    segments_sig, style_rev, update_style,
)
from .translator import LANG_NAMES, get_server

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WEB_DIR = os.path.join(ROOT, "web")
UPLOAD_DIR = os.path.join(ROOT, "work", "uploads")
os.makedirs(UPLOAD_DIR, exist_ok=True)

LOG_DIR = os.path.join(ROOT, "logs")
os.makedirs(LOG_DIR, exist_ok=True)

# 字幕样式落盘：改一次收一次，重启后还是用户挑的那套
STYLE_FILE = os.path.join(ROOT, "work", "subtitle_style.json")
load_style_file(STYLE_FILE)

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s %(levelname)s %(name)s: %(message)s",
    handlers=[
        logging.StreamHandler(),
        # 长期挂着的服务，日志不轮换会无限膨胀
        RotatingFileHandler(os.path.join(LOG_DIR, "app.log"),
                            maxBytes=5 * 1024 * 1024, backupCount=3, encoding="utf-8"),
    ],
)
log = logging.getLogger("subtrans")

app = FastAPI(title="subtrans", version="2.0")


# 识别语言（Whisper 常用语种，value 为 Whisper 语言代码）
ASR_LANGS = [
    {"code": "auto", "label": "自动检测"},
    {"code": "en", "label": "英语 English"},
    {"code": "zh", "label": "中文 普通话"},
    {"code": "yue", "label": "粤语"},
    {"code": "ja", "label": "日语 日本語"},
    {"code": "ko", "label": "韩语 한국어"},
    {"code": "de", "label": "德语 Deutsch"},
    {"code": "fr", "label": "法语 Français"},
    {"code": "es", "label": "西语 Español"},
    {"code": "ru", "label": "俄语 Русский"},
    {"code": "pt", "label": "葡语 Português"},
    {"code": "it", "label": "意语 Italiano"},
    {"code": "nl", "label": "荷兰语"},
    {"code": "pl", "label": "波兰语"},
    {"code": "tr", "label": "土耳其语"},
    {"code": "ar", "label": "阿拉伯语"},
    {"code": "hi", "label": "印地语"},
    {"code": "th", "label": "泰语"},
    {"code": "vi", "label": "越南语"},
    {"code": "id", "label": "印尼语"},
    {"code": "uk", "label": "乌克兰语"},
    {"code": "sv", "label": "瑞典语"},
    {"code": "cs", "label": "捷克语"},
    {"code": "el", "label": "希腊语"},
    {"code": "he", "label": "希伯来语"},
    {"code": "hu", "label": "匈牙利语"},
    {"code": "fi", "label": "芬兰语"},
    {"code": "da", "label": "丹麦语"},
    {"code": "no", "label": "挪威语"},
]


class SegmentIn(BaseModel):
    start: float
    end: float
    text: str = ""
    translation: str = ""


class SegmentsReq(BaseModel):
    segments: list[SegmentIn]
    # 客户端载入时的句数：这是乐观锁，不是「新表有多长」。
    # 必填——少了它一次整体替换就能把整表冲掉（踩过一次）
    total: int


class LocalReq(BaseModel):
    path: str
    language: str = "auto"
    asr_engine: str = "qwen3"
    auto_save: bool = True
    save_fmt: str = "ass"


class TranslateReq(BaseModel):
    target_lang: str = "zh"
    segments: list[SegmentIn] | None = None   # 人工改过的字幕；不给就用服务端现存的
    auto_save: bool = True
    save_kind: str = "bilingual"
    save_fmt: str = "ass"


class SubtitleReq(BaseModel):
    kind: str = "bilingual"        # source | target | bilingual
    # 可选值见 subtitles.FORMAT_META（ass/srt/vtt/ttml/json/md）。
    # 用 Literal 而不是自由字符串：写错格式给 422，比静默回落成 ASS 好排查
    fmt: Literal["ass", "srt", "vtt", "ttml", "json", "md"] = "ass"
    segments: list[SegmentIn] | None = None


class OffsetReq(BaseModel):
    offset: float = 0.0


# 播放器的媒体类型表：mimetypes 对 mkv/avi 这类不熟，自己兜住
MEDIA_TYPES = {
    ".mp4": "video/mp4", ".m4v": "video/mp4", ".webm": "video/webm",
    ".mkv": "video/x-matroska", ".mov": "video/quicktime", ".avi": "video/x-msvideo",
    ".flv": "video/x-flv", ".wmv": "video/x-ms-wmv", ".ts": "video/mp2t",
    ".m2ts": "video/mp2t", ".mpg": "video/mpeg", ".mpeg": "video/mpeg",
    ".mp3": "audio/mpeg", ".wav": "audio/wav", ".flac": "audio/flac",
    ".m4a": "audio/mp4", ".aac": "audio/aac", ".ogg": "audio/ogg",
    ".opus": "audio/opus", ".wma": "audio/x-ms-wma", ".aiff": "audio/aiff",
}


def _media_type(path: str) -> str:
    ext = os.path.splitext(path)[1].lower()
    if ext in MEDIA_TYPES:
        return MEDIA_TYPES[ext]
    import mimetypes
    guess, _ = mimetypes.guess_type(path)
    return guess or "application/octet-stream"


def _seg_dicts(segments: list[SegmentIn]) -> list[dict]:
    return [{"start": float(s.start), "end": float(s.end),
             "text": s.text, "translation": s.translation} for s in segments]


def _get_job_or_404(job_id: str):
    job = jobs_mod.get_job(job_id)
    if not job:
        raise HTTPException(404, "任务不存在")
    return job


def _subtitle_response(job, segments: list[dict], kind: str, fmt: str) -> Response:
    kind = kind if kind in ("source", "target", "bilingual") else "bilingual"
    fmt = fmt if fmt in FORMAT_META else "ass"
    ext, media, bom = FORMAT_META[fmt]
    content = build_subtitle(segments, mode=kind, fmt=fmt)
    stem = os.path.splitext(job.source_name)[0]
    suffix = {"source": ".src", "target": ".tgt", "bilingual": ".zh"}[kind]
    filename = f"{stem}{suffix}.{ext}"
    return Response(
        content=content.encode("utf-8-sig" if bom else "utf-8"),
        media_type=media,
        headers={"Content-Disposition": f"attachment; filename*=UTF-8''{filename}"},
    )


def _sweep_old_uploads(days: int = 7) -> None:
    """work/uploads 里是网页版复制进来的副本，只进不出会撑爆磁盘，启动时清旧的。"""
    cutoff = time.time() - days * 86400
    try:
        for name in os.listdir(UPLOAD_DIR):
            p = os.path.join(UPLOAD_DIR, name)
            if os.path.isfile(p) and os.path.getmtime(p) < cutoff:
                os.remove(p)
                log.info("swept old upload: %s", name)
    except Exception:  # noqa: BLE001
        pass


_sweep_old_uploads()


@app.get("/", response_class=HTMLResponse)
def index():
    path = os.path.join(WEB_DIR, "index.html")
    if not os.path.exists(path):
        return HTMLResponse("<h1>web/index.html 缺失</h1>", status_code=500)
    return FileResponse(path)


@app.get("/api/status")
def status():
    from .asr_engine import engine_choices, get_engine

    eng = get_engine()
    return {
        "asr_ready": eng.ready,
        "asr_device": eng.device,
        "asr": eng.describe(),
        "engines": engine_choices(),
        "translate_ready": get_server().healthy(),
        "languages": LANG_NAMES,
        "asr_languages": ASR_LANGS,
    }


@app.post("/api/pick")
def api_pick():
    """弹出系统原生文件对话框，返回真实路径（不复制文件）。"""
    from .pickers import pick_media

    try:
        paths = pick_media()
    except Exception as e:  # noqa: BLE001
        raise HTTPException(500, f"打开文件对话框失败：{e}")
    return {"paths": paths}


@app.post("/api/upload")
async def upload(file: UploadFile = File(...), language: str = Form("auto"),
                 asr_engine: str = Form("qwen3"), auto_save: bool = Form(True),
                 save_fmt: str = Form("ass")):
    """网页版没法拿真实路径，只能上传副本（转录完成后 7 天自动清理）。"""
    name = os.path.basename(file.filename or "input")
    os.makedirs(UPLOAD_DIR, exist_ok=True)  # 目录可能被清理过，每次兜底创建
    dst = os.path.join(UPLOAD_DIR, f"{int(time.time())}_{name}")
    try:
        with open(dst, "wb") as f:
            while chunk := await file.read(8 * 1024 * 1024):
                f.write(chunk)
        if os.path.getsize(dst) == 0:
            raise RuntimeError("上传内容为空")
    except Exception as e:  # noqa: BLE001
        raise HTTPException(500, f"保存上传文件失败：{e}")
    job = jobs_mod.submit(dst, name, None if language in ("", "auto") else language,
                          asr_engine=asr_engine, auto_save=auto_save, save_fmt=save_fmt,
                          is_upload=True)
    return {"job_id": job.id}


@app.post("/api/local")
def local(req: LocalReq):
    if not os.path.exists(req.path):
        raise HTTPException(404, f"文件不存在: {req.path}")
    job = jobs_mod.submit(req.path, os.path.basename(req.path),
                          None if req.language in ("", "auto") else req.language,
                          asr_engine=req.asr_engine, auto_save=req.auto_save,
                          save_fmt=req.save_fmt)
    return {"job_id": job.id}


@app.get("/api/jobs")
def job_list():
    return jobs_mod.list_jobs()


@app.get("/api/jobs/{job_id}")
def job_detail(job_id: str):
    job = _get_job_or_404(job_id)
    return job.to_dict()


@app.post("/api/jobs/{job_id}/segments")
def job_segments_save(job_id: str, req: SegmentsReq):
    """把校对后的字幕整体写回（防抖落盘），供原生编辑器使用。

    网页端把编辑内容塞在翻译/导出请求里带走，刷新即失；原生界面要真存，
    就得有这个入口。守卫逻辑在 jobs 层（执行中拒绝、句数对不上拒绝）。
    """
    job = _get_job_or_404(job_id)
    segs = _seg_dicts(req.segments)
    if not segs and job.segments:
        raise HTTPException(409, "不能把字幕清空")
    try:
        jobs_mod.update_segments(job_id, segs, total=req.total)
    except ValueError as e:
        raise HTTPException(409, str(e)) from e
    return {"ok": True, "segments": len(segs)}


@app.post("/api/jobs/{job_id}/translate")
def job_translate(job_id: str, req: TranslateReq):
    """② 把字幕（可含人工修改）提交回翻译阶段。"""
    job = _get_job_or_404(job_id)
    if job.status not in ("transcribed", "done", "cancelled"):
        raise HTTPException(409, f"当前状态（{job.stage}）不能提交翻译，请先完成转录")
    segments = _seg_dicts(req.segments) if req.segments is not None else None
    jobs_mod.submit_translate(job_id, segments=segments, target_lang=req.target_lang,
                              auto_save=req.auto_save, save_kind=req.save_kind,
                              save_fmt=req.save_fmt)
    return {"ok": True}


@app.post("/api/jobs/{job_id}/cancel")
def job_cancel(job_id: str):
    """请求取消正在执行的任务；真正的退出点在识别/翻译循环的检查点上。"""
    job = _get_job_or_404(job_id)
    if job.status not in ("pending", "running", "translating"):
        raise HTTPException(409, "任务不在执行中")
    jobs_mod.request_cancel(job_id)
    return {"ok": True}


@app.post("/api/jobs/{job_id}/resume")
def job_resume(job_id: str):
    """从断点继续转录（上次被取消/中断的任务）。"""
    job = _get_job_or_404(job_id)
    if job.phase != "transcribe" or job.status not in ("interrupted", "cancelled"):
        raise HTTPException(409, "该任务不需要继续转录")
    jobs_mod.resume_job(job_id)
    return {"ok": True}


@app.post("/api/jobs/{job_id}/export")
def job_export(job_id: str, req: SubtitleReq):
    """按（可含人工修改的）字幕生成下载文件，命名规则只在后端这一处。"""
    job = _get_job_or_404(job_id)
    segments = _seg_dicts(req.segments) if req.segments is not None else job.segments
    if not segments:
        raise HTTPException(409, "还没有字幕内容")
    return _subtitle_response(job, segments, req.kind, req.fmt)


@app.post("/api/jobs/{job_id}/save")
def job_save(job_id: str, req: SubtitleReq):
    """存到源文件同目录（同名、带 .bak 备份，播放器能自动加载）。"""
    job = _get_job_or_404(job_id)
    if req.segments is not None:
        job.segments = _seg_dicts(req.segments)
    if not job.segments:
        raise HTTPException(409, "还没有字幕内容")
    path = jobs_mod.save_subtitle(job, kind=req.kind, fmt=req.fmt)
    return {"path": path}


# ---------- 播放器 ----------

@app.get("/api/media/{job_id}")
def media(job_id: str):
    """把源文件流式吐给播放器。

    Starlette 的 FileResponse 自带 Range 支持（206），拖进度条、精确跳转都能用。
    有 MP4 代理时优先给代理——Chromium 播不了 MKV/AVI。
    """
    job = _get_job_or_404(job_id)
    path = jobs_mod.media_file(job)
    if not path or not os.path.exists(path):
        raise HTTPException(404, "媒体文件不存在")
    return FileResponse(path, media_type=_media_type(path),
                        headers={"Accept-Ranges": "bytes", "Cache-Control": "no-store"})


@app.get("/api/jobs/{job_id}/layout")
def job_layout(job_id: str, mode: str = "bilingual"):
    """播放器字幕层用的排版结果（与导出的 ASS 同一套断句）。

    样式也一起带回去：网页播放器的字号/描边/贴底全从这儿取，
    不再自己写一份常量，改了样式两端一起变。
    """
    job = _get_job_or_404(job_id)
    mode = mode if mode in ("source", "target", "bilingual") else "bilingual"
    segs = job.display_segments()
    return {
        "segments": layout_segments(segs, mode=mode) if segs else [],
        "style": get_style(),
        "style_rev": style_rev(),
    }


class StyleReq(BaseModel):
    """PUT /api/subtitle-style：只传要改的项，数值会被钳到合法范围。

    未知字段直接 422：样式项写错了要当场知道，不能被悄悄丢掉。
    """
    model_config = ConfigDict(extra="forbid")

    font: str | None = None
    fs_main: float | None = None
    fs_sub: float | None = None
    outline_main: float | None = None
    outline_sub: float | None = None
    shadow_main: float | None = None
    shadow_sub: float | None = None
    margin_v: float | None = None
    margin_lr: float | None = None
    wrap_cjk: float | None = None
    wrap_latin: float | None = None
    reset: bool = False


@app.get("/api/subtitle-style")
def subtitle_style():
    """当前字幕样式。网页播放器和任何外部界面都用这一份。"""
    return {"style": get_style(), "style_rev": style_rev()}


@app.put("/api/subtitle-style")
def set_subtitle_style(req: StyleReq):
    """改字幕样式并落盘；ASS 流会跟着变（ETag 带样式版本号）。"""
    patch = {k: v for k, v in req.model_dump(exclude_none=True).items()
             if k not in ("reset",)}
    try:
        st = reset_style() if req.reset else update_style(patch)
    except ValueError as e:
        raise HTTPException(422, str(e)) from e
    save_style_file(STYLE_FILE)
    log.info("字幕样式更新 rev=%s %s", style_rev(), st)
    return {"style": st, "style_rev": style_rev()}


@app.get("/api/jobs/{job_id}/subtitles.ass")
def job_subtitles_ass(job_id: str, request: Request, mode: str = "bilingual"):
    """给外部播放器（Rust 播放器）用的 ASS 字幕流。

    - **实时生成，不落盘**：转录中的任务也能拉到当前已识别的那部分字幕
    - **条件请求**：内容没变时回 304，播放器不用反复重载
    """
    job = _get_job_or_404(job_id)
    mode = mode if mode in ("source", "target", "bilingual") else "bilingual"
    segs = job.display_segments()
    if not segs:
        raise HTTPException(409, "还没有字幕内容")
    # 外部播放器不知道「偏移」这回事，时间轴在这里就校正好
    content = build_ass(apply_offset(segs, job.sub_offset), mode=mode)
    # ETag = 条数 + 状态 + 偏移 + 样式版本 + **内容签名**。
    # 最后一项不能省：改一个错字、把某句挪 0.1 秒，前面几项都不变，
    # 只有签名会让播放器重新拉一次（否则它一直收到 304，改了也看不见）。
    etag = (f'W/"{job_id}-{len(segs)}-{job.status}-{job.sub_offset:.3f}'
            f'-s{style_rev()}-h{segments_sig(segs):08x}"')
    if request.headers.get("if-none-match") == etag:
        return Response(status_code=304, headers={"ETag": etag})
    return Response(
        content=content.encode("utf-8-sig"),
        media_type="text/x-ssa; charset=utf-8",
        headers={
            "ETag": etag,
            "Cache-Control": "no-store",
        },
    )


@app.get("/api/jobs/{job_id}/state")
def job_state(job_id: str):
    """外部播放器轮询用的轻量状态（比拉整个 job 详情小得多）。"""
    job = _get_job_or_404(job_id)
    segs = job.display_segments()
    return {
        "id": job.id,
        "status": job.status,
        "phase": job.phase,
        "segments": len(segs),
        "sub_offset": round(job.sub_offset, 3),
        "source_name": job.source_name,
        "has_translation": any(s.get("translation") or "" for s in segs),
        # 进度与阶段：播放器顶栏要显示「转录中 62%」，
        # 这两个字段本来就跟着 job 走，塞进这个轻量接口比再拉一次 /api/jobs 划算
        "progress": round(float(job.progress or 0.0), 4),
        "stage": job.stage or "",
        # 跳句指令：播放器看到时间戳变了就跳
        "seek_seq": job.seek_seq,
        "seek_time": job.seek_time,
        "seek_at": job.seek_at,
        "playback": _playback_view(job, segs),
    }


# ---------- 双向联动：工作台 ⇄ 播放器 ----------
#
# 两条通道，都以媒体时间轴（秒）为准：
#   工作台 → 播放器：网页端点一行 → POST /seek 写指令 → 播放器轮询 /state 时执行
#   播放器 → 工作台：播放器定期 POST /playback 上报位置 → 网页端轮询 /playback 跟过去
#
# 指令与进度都只放在内存里：进度每 2 秒变一次，落盘没意义；
# 指令丢了顶多下次点一次，不值得为它写文件。

# 播放源多久没上报就算离线（秒）
PLAYBACK_TIMEOUT = 10.0


class PlaybackReq(BaseModel):
    source: str = "player"      # player（外部 Rust 播放器）| web（网页内嵌播放器）
    position: float = 0.0       # 媒体时间轴上的秒数
    paused: bool = False
    duration: float = 0.0
    ack_at: float = 0.0         # 已经执行到哪条跳句指令（下达时刻）


class SeekReq(BaseModel):
    time: float = 0.0           # 媒体时间轴上的目标秒数
    cue: int = -1               # 或者给句索引，后端按当前偏移换算


def _playback_view(job, segs: list) -> dict:
    """把各播放源的上报整理成给前端看的结构。"""
    now = time.time()
    out = {}
    for src in ("player", "web"):
        p = job.playback.get(src) or {}
        at = float(p.get("at") or 0.0)
        pos = float(p.get("position") or 0.0)
        out[src] = {
            "position": round(pos, 3),
            "paused": bool(p.get("paused")),
            "duration": round(float(p.get("duration") or 0.0), 2),
            "at": round(at, 3),
            # 超过 PLAYBACK_TIMEOUT 没上报就是离线了（播放器关了或者后端重启）
            "online": bool(at) and (now - at) < PLAYBACK_TIMEOUT,
            # cue：此刻屏幕上正显示第几句（-1 = 正好在两句之间的空档）
            "cue": cue_index_at(segs, job.sub_offset, pos) if at else -1,
            # near：刚经过的是第几句——空档里也用它，高亮才不会闪断
            "near": near_index_at(segs, job.sub_offset, pos) if at else -1,
        }
    return out


@app.post("/api/jobs/{job_id}/playback")
def job_playback_report(job_id: str, req: PlaybackReq):
    """播放器上报自己的播放位置（联动的「反向」通道）。

    ``ack_at`` 是播放器已经执行到哪条跳句指令（用下达时刻表示）——
    后端据此把指令销掉，否则播放器每次轮询都会重复跳同一条。
    用时刻而不是序号：后端重启后序号会归零，用序号的话
    播放器会误以为指令已经执行过，从此再也不跳。
    """
    job = _get_job_or_404(job_id)
    src = req.source if req.source in ("player", "web") else "player"
    job.playback[src] = {
        "position": max(0.0, float(req.position or 0.0)),
        "paused": bool(req.paused),
        "duration": max(0.0, float(req.duration or 0.0)),
        "at": time.time(),
    }
    if req.ack_at and req.ack_at > job.seek_ack_at:
        job.seek_ack_at = req.ack_at
    return {"ok": True, "ack_at": job.seek_ack_at}


@app.get("/api/jobs/{job_id}/playback")
def job_playback(job_id: str):
    """各播放源的当前状态——网页端靠它跟着外部播放器走。"""
    job = _get_job_or_404(job_id)
    segs = job.display_segments()
    return {
        "sources": _playback_view(job, segs),
        "seek_seq": job.seek_seq,
        "seek_time": job.seek_time,
        "seek_at": job.seek_at,
        "seek_ack_at": job.seek_ack_at,
    }


@app.post("/api/jobs/{job_id}/seek")
def job_seek(job_id: str, req: SeekReq):
    """工作台 → 播放器的跳句指令。

    指令存在后端当信箱：外部播放器轮询 /state 时看到新的 seq 就跳过去。
    ``time`` 是**媒体时间轴**的绝对秒数——发起方算好，后端不碰偏移，
    这样网页端和外部播放器一定落在同一帧上。
    """
    job = _get_job_or_404(job_id)
    segs = job.display_segments()
    t = float(req.time or 0.0)
    if 0 <= req.cue < len(segs):
        # 给的是句索引：原始时间轴 + 当前偏移 = 媒体时间轴
        t = float(segs[req.cue].get("start") or 0.0) + job.sub_offset
    job.seek_seq += 1
    job.seek_time = max(0.0, t)
    job.seek_at = time.time()
    return {"ok": True, "seq": job.seek_seq, "time": job.seek_time, "at": job.seek_at}


@app.post("/api/jobs/{job_id}/offset")
def job_offset(job_id: str, req: OffsetReq):
    """保存字幕整体偏移（秒）——ASR 时间轴的系统性早晚在这里校正。"""
    job = _get_job_or_404(job_id)
    job.sub_offset = max(-10.0, min(10.0, float(req.offset or 0.0)))
    jobs_mod.persist_meta(job)
    return {"offset": job.sub_offset}


@app.post("/api/jobs/{job_id}/proxy")
def job_proxy(job_id: str):
    """起一个后台任务，把源文件转成浏览器能播的 MP4。"""
    job = _get_job_or_404(job_id)
    if not os.path.exists(job.source_path):
        raise HTTPException(404, "源文件不存在")
    jobs_mod.start_proxy(job)
    return {"status": job.proxy_status}
