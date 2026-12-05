"""FastAPI 入口：两步式字幕工具（① 转录 → 人工确认 → ② 翻译 → 导出）。"""
from __future__ import annotations

import logging
import os
import time
from logging.handlers import RotatingFileHandler
from typing import Literal

from fastapi import FastAPI, HTTPException, Request
from fastapi.responses import FileResponse, Response, StreamingResponse
from pydantic import BaseModel, ConfigDict

from . import jobs as jobs_mod
from . import hardware
from .jobs import cue_index_at, near_index_at
from .subtitles import (
    FORMAT_META, apply_offset, build_ass, build_subtitle, get_style,
    load_style_file, reset_style, save_style_file,
    segments_sig, style_rev, update_style,
)
from .translator import LANG_NAMES, get_server, model_path as translate_model_path

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

LOG_DIR = os.path.join(ROOT, "logs")
os.makedirs(LOG_DIR, exist_ok=True)

# 字幕样式落盘：改一次收一次，重启后还是用户挑的那套
STYLE_FILE = os.path.join(ROOT, "work", "subtitle_style.json")
load_style_file(STYLE_FILE)

# 模型选择落盘：识别权重 / 翻译权重各一份，切换后下次转录、翻译按它拉起
MODEL_FILE = os.path.join(ROOT, "work", "model_settings.json")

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
    save_kind: Literal["source", "target", "bilingual"] = "bilingual"
    save_fmt: Literal["ass", "srt", "vtt", "ttml", "json", "md"] = "ass"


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
        "translate_model": os.path.basename(translate_model_path() or ""),
        "languages": LANG_NAMES,
        "asr_languages": ASR_LANGS,
        # 这台机器能怎么跑（串行/并行/CPU）：界面据此提示，播放器模型面板也显示
        "plan": hardware.current(),
    }


@app.post("/api/local")
def local(req: LocalReq):
    if not os.path.exists(req.path):
        raise HTTPException(404, f"文件不存在: {req.path}")
    job = jobs_mod.submit(req.path, os.path.basename(req.path),
                          None if req.language in ("", "auto") else req.language,
                          asr_engine=req.asr_engine, auto_save=req.auto_save,
                          save_kind=req.save_kind, save_fmt=req.save_fmt)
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


class SavePrefsReq(BaseModel):
    save_kind: Literal["source", "target", "bilingual"]
    save_fmt: Literal["ass", "srt", "vtt", "ttml", "json", "md"]


@app.post("/api/jobs/{job_id}/save-prefs")
def job_save_prefs(job_id: str, req: SavePrefsReq):
    """只记住该任务的导出/自动保存选择，不改字幕、不启动任务。"""
    job = _get_job_or_404(job_id)
    job.save_kind = req.save_kind
    job.save_fmt = req.save_fmt
    jobs_mod.persist_meta(job)
    return {"ok": True, "save_kind": job.save_kind, "save_fmt": job.save_fmt}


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
    旧任务目录里还留着网页时代转的 proxy.mp4 时优先给代理，其余直接给源文件。
    """
    job = _get_job_or_404(job_id)
    path = jobs_mod.media_file(job)
    if not path or not os.path.exists(path):
        raise HTTPException(404, "媒体文件不存在")
    return FileResponse(path, media_type=_media_type(path),
                        headers={"Accept-Ranges": "bytes", "Cache-Control": "no-store"})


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


class ModelsReq(BaseModel):
    """切模型：只给要改的那一栏，另一栏不动。"""

    model_config = ConfigDict(extra="forbid")

    asr: str | None = None
    mt: str | None = None


class LiveReq(BaseModel):
    """看直播：给一个抖音直播间地址或房间号。"""

    model_config = ConfigDict(extra="forbid")

    url: str = ""


def _models_payload() -> dict:
    """清单 + 当前选择 + 各自是否已经在跑（界面据此显示「使用中/已加载」）。"""
    from . import models as models_mod
    from .asr_engine import get_engine

    catalog = models_mod.scan()
    return {
        **catalog,
        "current": models_mod.current(settings_file=MODEL_FILE),
        "running": {
            "asr": get_engine().ready,
            "mt": get_server().healthy(),
        },
        "defaults": {"asr": models_mod.DEFAULT_ASR, "mt": models_mod.DEFAULT_MT},
        # 权重变了要占多少显存也跟着变，所以档位和清单一起返回
        "plan": hardware.current(),
    }


@app.get("/api/models")
def models_list():
    """可用权重清单。

    扫描 `models/` 目录得来，不用手工维护白名单：丢一份新 gguf 进去、刷新界面就能选。
    """
    return _models_payload()


@app.put("/api/models")
def set_models(req: ModelsReq):
    """切换识别/翻译权重。

    只改「下次启动用哪个」。如果这一栏正在跑，就地停掉对应的侧车——否则界面写着 A、
    实际推理的是 B，出了问题根本查不出来。停掉不影响已有任务数据，下次转录/翻译自动重启。
    """
    from . import models as models_mod

    before = models_mod.current(settings_file=MODEL_FILE)
    try:
        after = models_mod.set_settings(asr=req.asr, mt=req.mt, settings_file=MODEL_FILE)
    except ValueError as e:
        raise HTTPException(422, str(e)) from e

    stopped = []
    if after["asr"] != before["asr"]:
        eng = get_engine()
        if eng.ready:
            eng.unload()
            stopped.append("识别")
        log.info("识别模型切到 %s", after["asr"])
    if after["mt"] != before["mt"]:
        srv = get_server()
        if srv.healthy():
            srv.stop(wait=True)
            stopped.append("翻译")
        log.info("翻译模型切到 %s", after["mt"])
    # 换权重 = 显存占用变了：档位（能不能并行、要不要退回 CPU）必须重算
    hardware.reset_cache()
    return {**_models_payload(), "stopped": stopped}


@app.get("/api/hardware")
def hardware_info():
    """这台机器该怎么跑：内存/显存、每份权重吃多少、落在哪一档。

    纯诊断接口，界面上不必轮询（`/api/status` 和 `/api/models` 里都带着同一份）。
    """
    return {"hw": hardware.probe(), "plan": hardware.current(),
            "need": {"asr_mb": hardware.need_mb("asr"),
                     "mt_mb": hardware.need_mb("mt")}}


@app.post("/api/live/resolve")
def live_resolve(req: LiveReq, request: Request):
    """把抖音直播间地址换成 mpv 能直接放的直链。

    这是整个后端唯一会访问公网的地方：只连 live.douyin.com 和它的 CDN，
    不录制、不转存。直链带签名和有效期，所以不缓存到磁盘（只在内存里
    留 20 秒，防用户连点两次）。

    失败一律 400 + 中文原因，播放器直接显示在地址条下面。
    """
    from . import live

    try:
        out = live.resolve(req.url)
    except live.LiveError as e:
        raise HTTPException(400, str(e)) from e
    except Exception as e:  # noqa: BLE001
        log.exception("解析直播地址失败")
        raise HTTPException(400, f"解析直播地址出错：{e}") from e

    # 播放器放的是这个本机地址，不是 CDN 直链：抖音 CDN 对 mpv 的 HTTP
    # 客户端一律 403，由后端中转才拉得动（详见 live.pump）
    room = out.get("room_id") or ""
    if room:
        base = str(request.base_url).rstrip("/")
        out = {**out, "play_url": f"{base}/api/live/stream/{room}"}
    return out


@app.get("/api/live/stream/{room}")
def live_stream(room: str, request: Request):
    """直播流入口：FLV 直接中转；HLS 重写后交给 mpv。

    只做字节搬运/播放列表改写，不落盘、不转码。客户端断开时生成器随之结束，
    上游连接也会关掉。
    """
    from . import live

    resolved = live.resolve(room)
    if ".m3u8" in str(resolved.get("url") or ""):
        return _live_hls_room(room, request)

    # 先连上 CDN 再回响应头：连不上时能给个 502 + 中文原因，
    # 而不是让播放器收到一个空流后报「unrecognized file format」
    try:
        stream = live.open_stream(room)
    except live.LiveError as flv_error:
        # 某些房间的 FLV 签名/节点不可用，但 HLS 是好的。只在真正建立 FLV
        # 连接失败时兜底；已经开始传输后的断流交给 mpv/重连，不在这里双开。
        if resolved.get("hls"):
            try:
                return _live_hls_room(room, request)
            except HTTPException:
                pass
        raise HTTPException(502, str(flv_error)) from flv_error
    return StreamingResponse(
        live.pump(stream),
        media_type="video/x-flv",
        headers={"Cache-Control": "no-store"},
    )


def _live_hls_room(room: str, request: Request):
    from . import live

    try:
        cdn_url, upstream = live.open_hls_room(room)
        # m3u8 很小，先完整读入再重写；不能一边流式输出一边替换 URI。
        text = upstream.read(2 * 1024 * 1024).decode("utf-8-sig", "replace")
        upstream.close()
        local_origin = str(request.base_url).rstrip("/")
        playlist = live.rewrite_playlist(text, cdn_url, local_origin)
    except live.LiveError as e:
        raise HTTPException(502, str(e)) from e
    except Exception as e:  # noqa: BLE001
        raise HTTPException(502, f"读取 HLS 直播列表失败：{e}") from e
    return Response(
        content=playlist.encode("utf-8"),
        media_type="application/vnd.apple.mpegurl",
        headers={"Cache-Control": "no-store"},
    )


@app.get("/api/live/hls/{token_with_suffix}")
def live_hls_resource(token_with_suffix: str, request: Request):
    """已登记的 HLS 子播放列表、密钥或分片；不接受任意上游 URL。"""
    from . import live

    token = token_with_suffix.split(".", 1)[0]
    try:
        upstream = live.open_hls_token(token)
    except live.LiveError as e:
        raise HTTPException(404, str(e)) from e
    except Exception as e:  # noqa: BLE001
        raise HTTPException(502, f"读取直播资源失败：{e}") from e

    cdn_url = upstream.geturl()
    is_playlist = (
        token_with_suffix.lower().endswith(".m3u8")
        or ".m3u8" in cdn_url.split("?", 1)[0].lower()
    )
    if is_playlist:
        try:
            text = upstream.read(2 * 1024 * 1024).decode("utf-8-sig", "replace")
            playlist = live.rewrite_playlist(
                text, cdn_url, str(request.base_url).rstrip("/")
            )
        finally:
            upstream.close()
        return Response(
            content=playlist.encode("utf-8"),
            media_type="application/vnd.apple.mpegurl",
            headers={"Cache-Control": "no-store"},
        )

    return StreamingResponse(
        live.pump(upstream),
        media_type="video/mp2t" if ".ts" in cdn_url else "application/octet-stream",
        headers={"Cache-Control": "no-store"},
    )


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
        # 已翻条数：翻译是逐批写回 job.segments 的，句数和状态都不变，
        # 播放器只看这两个字段就永远发现不了「译文又多了一批」——得给它一个计数器
        "translated": sum(1 for s in segs if (s.get("translation") or "").strip()),
        # 进度与阶段：播放器顶栏要显示「转录中 62%」，
        # 这两个字段本来就跟着 job 走，塞进这个轻量接口比再拉一次 /api/jobs 划算
        "progress": round(float(job.progress or 0.0), 4),
        "stage": job.stage or "",
        "playback": _playback_view(job, segs),
    }


# ---------- 播放联动：播放器 → 后端 ----------
#
# 播放器定期 POST /playback 上报位置，界面读 /playback 把高亮跟过去。
# 位置只放在内存里：每 2 秒变一次，落盘没意义。

# 多久没上报就算离线（秒）
PLAYBACK_TIMEOUT = 10.0


class PlaybackReq(BaseModel):
    position: float = 0.0       # 媒体时间轴上的秒数
    paused: bool = False
    duration: float = 0.0


def _playback_view(job, segs: list) -> dict:
    """把播放器上报的状态整理成给界面看的结构。"""
    now = time.time()
    p = job.playback.get("player") or {}
    at = float(p.get("at") or 0.0)
    pos = float(p.get("position") or 0.0)
    return {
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


@app.post("/api/jobs/{job_id}/playback")
def job_playback_report(job_id: str, req: PlaybackReq):
    """播放器上报自己的播放位置。"""
    job = _get_job_or_404(job_id)
    job.playback["player"] = {
        "position": max(0.0, float(req.position or 0.0)),
        "paused": bool(req.paused),
        "duration": max(0.0, float(req.duration or 0.0)),
        "at": time.time(),
    }
    return {"ok": True}


@app.get("/api/jobs/{job_id}/playback")
def job_playback(job_id: str):
    """播放器当前状态——界面靠它跟着播放器的位置走。"""
    job = _get_job_or_404(job_id)
    segs = job.display_segments()
    return _playback_view(job, segs)


@app.post("/api/jobs/{job_id}/offset")
def job_offset(job_id: str, req: OffsetReq):
    """保存字幕整体偏移（秒）——ASR 时间轴的系统性早晚在这里校正。"""
    job = _get_job_or_404(job_id)
    job.sub_offset = max(-10.0, min(10.0, float(req.offset or 0.0)))
    jobs_mod.persist_meta(job)
    return {"offset": job.sub_offset}
