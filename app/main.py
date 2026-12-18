"""HTTP 入口：两步式字幕工具（① 转录 → 人工确认 → ② 翻译 → 导出）。"""
from __future__ import annotations

import base64
import logging
import os
import threading
import time
from logging.handlers import RotatingFileHandler
from typing import Literal
from urllib.parse import quote

from starlette.exceptions import HTTPException
from starlette.requests import Request
from starlette.responses import FileResponse, Response, StreamingResponse

from . import jobs as jobs_mod
from . import hardware
from .httpapi import App, Schema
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
log = logging.getLogger("subplayer")

app = App(title="SubPlayer", version="2.0")


# 识别语言（Whisper 常用语种，value 为 Whisper 语言代码）
# 名字用语言自己的写法，和翻译下拉保持一致；只有本机缺字体的文字（印地语等）
# 才写英文名。
ASR_LANGS = [
    {"code": "auto", "label": "自动检测"},
    {"code": "zh", "label": "中文"},
    {"code": "yue", "label": "粵語"},
    {"code": "en", "label": "English"},
    {"code": "ja", "label": "日本語"},
    {"code": "ko", "label": "한국어"},
    {"code": "ru", "label": "Русский"},
    {"code": "de", "label": "Deutsch"},
    {"code": "fr", "label": "Français"},
    {"code": "es", "label": "Español"},
    {"code": "pt", "label": "Português"},
    {"code": "it", "label": "Italiano"},
    {"code": "nl", "label": "Nederlands"},
    {"code": "pl", "label": "Polski"},
    {"code": "tr", "label": "Türkçe"},
    {"code": "ar", "label": "العربية"},
    {"code": "hi", "label": "Hindi"},
    {"code": "th", "label": "ไทย"},
    {"code": "vi", "label": "Tiếng Việt"},
    {"code": "id", "label": "Bahasa Indonesia"},
    {"code": "uk", "label": "Українська"},
    {"code": "sv", "label": "Svenska"},
    {"code": "cs", "label": "Čeština"},
    {"code": "el", "label": "Ελληνικά"},
    {"code": "he", "label": "עברית"},
    {"code": "hu", "label": "Magyar"},
    {"code": "fi", "label": "Suomi"},
    {"code": "da", "label": "Dansk"},
    {"code": "no", "label": "Norsk"},
]


class SegmentIn(Schema):
    start: float
    end: float
    text: str = ""
    translation: str = ""


class SegmentsReq(Schema):
    segments: list[SegmentIn]
    # 客户端载入时的句数：这是乐观锁，不是「新表有多长」。
    # 必填——少了它一次整体替换就能把整表冲掉（踩过一次）
    total: int


class LocalReq(Schema):
    path: str
    language: str = "auto"
    asr_engine: str = "qwen3"
    auto_save: bool = True
    save_kind: Literal["source", "target", "bilingual"] = "bilingual"
    save_fmt: Literal["ass", "srt", "vtt", "ttml", "json", "md"] = "ass"


class TranslateReq(Schema):
    target_lang: str = "zh"
    segments: list[SegmentIn] | None = None   # 人工改过的字幕；不给就用服务端现存的
    auto_save: bool = True
    save_kind: str = "bilingual"
    save_fmt: str = "ass"


class SubtitleReq(Schema):
    kind: str = "bilingual"        # source | target | bilingual
    # 可选值见 subtitles.FORMAT_META（ass/srt/vtt/ttml/json/md）。
    # 用 Literal 而不是自由字符串：写错格式给 422，比静默回落成 ASS 好排查
    fmt: Literal["ass", "srt", "vtt", "ttml", "json", "md"] = "ass"
    segments: list[SegmentIn] | None = None


class OffsetReq(Schema):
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
    # RFC 6266/5987：filename* 必须百分号编码，裸中文会让部分客户端截断或乱码；
    # 同时给纯 ASCII fallback，老客户端仍能拿到可识别的扩展名。
    fallback = "".join(
        c if 32 <= ord(c) < 127 and c not in '"\\' else "_" for c in filename
    ).strip()
    if not fallback or fallback.startswith("."):
        fallback = f"subtitle.{ext}"
    disposition = (
        f'attachment; filename="{fallback}"; '
        f"filename*=UTF-8''{quote(filename, safe='')}"
    )
    return Response(
        content=content.encode("utf-8-sig" if bom else "utf-8"),
        media_type=media,
        headers={"Content-Disposition": disposition},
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
        # 本进程的真实根目录与录制默认目录。端口被别的实例占着时，播放器
        # 靠它判断「连上的后端是不是我这一份」——不是就换端口自己起，
        # 免得录制的文件悄悄写到另一个安装目录里。
        "root": ROOT,
        "recordings": os.path.join(ROOT, "work", "recordings"),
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
    _get_job_or_404(job_id)
    try:
        return jobs_mod.job_snapshot(job_id)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e


@app.post("/api/jobs/{job_id}/segments")
def job_segments_save(job_id: str, req: SegmentsReq):
    """把校对后的字幕整体写回（防抖落盘），供原生编辑器使用。

    网页端把编辑内容塞在翻译/导出请求里带走，刷新即失；原生界面要真存，
    就得有这个入口。守卫逻辑在 jobs 层（执行中拒绝、句数对不上拒绝）。
    """
    _get_job_or_404(job_id)
    segs = _seg_dicts(req.segments)
    try:
        jobs_mod.update_segments(job_id, segs, total=req.total)
    except ValueError as e:
        raise HTTPException(409, str(e)) from e
    return {"ok": True, "segments": len(segs)}


class SavePrefsReq(Schema):
    save_kind: Literal["source", "target", "bilingual"]
    save_fmt: Literal["ass", "srt", "vtt", "ttml", "json", "md"]


@app.post("/api/jobs/{job_id}/save-prefs")
def job_save_prefs(job_id: str, req: SavePrefsReq):
    """只记住该任务的导出/自动保存选择，不改字幕、不启动任务。"""
    job = _get_job_or_404(job_id)
    try:
        job = jobs_mod.update_meta(
            job_id, save_kind=req.save_kind, save_fmt=req.save_fmt)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
    return {"ok": True, "save_kind": job.save_kind, "save_fmt": job.save_fmt}


@app.post("/api/jobs/{job_id}/translate")
def job_translate(job_id: str, req: TranslateReq):
    """② 把字幕（可含人工修改）提交回翻译阶段。"""
    _get_job_or_404(job_id)  # 仅把不存在映射为 404；状态由服务层在锁内复核。
    segments = _seg_dicts(req.segments) if req.segments is not None else None
    try:
        jobs_mod.submit_translate(job_id, segments=segments, target_lang=req.target_lang,
                                  auto_save=req.auto_save, save_kind=req.save_kind,
                                  save_fmt=req.save_fmt)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
    except ValueError as e:
        raise HTTPException(409, str(e)) from e
    return {"ok": True}


class TranslateTextReq(Schema):
    """没有转录任务的本地字幕：直接把原文送进来翻。"""
    lines: list[str]
    target_lang: str = "zh"
    # 媒体路径：用来就近找术语表（<同名>.glossary.tsv）。可选，不传就按无术语表翻。
    source_path: str = ""


@app.post("/api/translate")
def translate_text(req: TranslateTextReq):
    """本地字幕翻译（播放器里的「本地字幕」没有 job，走不了 /api/jobs/{id}/translate）。

    同步返回逐条译文，句数一条不差；长片靠 HTTP 长超时顶着，客户端放后台线程里等。
    """
    from .glossary import load as load_glossary
    from .translator import translate_lines

    lines = [str(x) for x in req.lines]
    if not lines:
        return {"translations": []}
    gloss = load_glossary(req.source_path) if req.source_path else []
    out = translate_lines(lines, tgt=req.target_lang or "zh", glossary=gloss)
    return {"translations": out}


@app.post("/api/jobs/{job_id}/cancel")
def job_cancel(job_id: str):
    """请求取消正在执行的任务；真正的退出点在识别/翻译循环的检查点上。"""
    job = _get_job_or_404(job_id)
    try:
        # run_id 不进 API，因此这里用读取到的对象身份+当前代际由服务层复核；
        # 若读取后发生重提，请求只能作用于它最初看到的那一轮（已结束则 409）。
        jobs_mod.request_cancel(job_id, expected_run_id=job.run_id)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
    except ValueError as e:
        raise HTTPException(409, str(e)) from e
    return {"ok": True}


@app.post("/api/jobs/{job_id}/resume")
def job_resume(job_id: str):
    """从断点继续转录（上次被取消/中断的任务）。"""
    job = _get_job_or_404(job_id)
    if job.status in jobs_mod.ACTIVE_STATUSES:
        raise HTTPException(409, "任务正在执行，不能重复继续")
    if job.phase != "transcribe" or job.status not in ("interrupted", "cancelled", "error"):
        raise HTTPException(409, "该任务不需要继续转录")
    try:
        jobs_mod.resume_job(job_id)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
    except ValueError as e:
        raise HTTPException(409, str(e)) from e
    return {"ok": True}


@app.delete("/api/jobs/{job_id}")
def job_delete(job_id: str):
    """删除任务：内存里移掉，work 目录一起删。运行中的先取消再删。"""
    try:
        ok = jobs_mod.delete_job(job_id)
    except ValueError as e:
        raise HTTPException(409, str(e)) from e
    if not ok:
        raise HTTPException(404, "没有这个任务")
    return {"ok": True}


@app.post("/api/jobs/{job_id}/export")
def job_export(job_id: str, req: SubtitleReq):
    """按（可含人工修改的）字幕生成下载文件，命名规则只在后端这一处。"""
    job = _get_job_or_404(job_id)
    try:
        segments = jobs_mod.export_segments(job_id, req.segments)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
    except ValueError as e:
        raise HTTPException(409, str(e)) from e
    return _subtitle_response(job, segments, req.kind, req.fmt)


@app.post("/api/jobs/{job_id}/save")
def job_save(job_id: str, req: SubtitleReq):
    """存到源文件同目录（同名、带 .bak 备份，播放器能自动加载）。"""
    job = _get_job_or_404(job_id)
    requested = _seg_dicts(req.segments) if req.segments is not None else None
    try:
        if requested is not None:
            # 与校对写回相同的活动状态/句数检查；失败时绝不先改 job.segments。
            jobs_mod.update_segments(job_id, requested, total=None)
            segments = jobs_mod.export_segments(job_id)
        else:
            segments = jobs_mod.export_segments(job_id)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
    except ValueError as e:
        raise HTTPException(409, str(e)) from e
    # 保存只使用独立快照，避免文件 I/O 期间 worker 原地改共享 segments。
    import copy
    save_job = copy.copy(job)
    save_job.segments = segments
    path = jobs_mod.save_subtitle(save_job, kind=req.kind, fmt=req.fmt)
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


@app.get("/api/jobs/{job_id}/waveform")
def job_waveform(job_id: str):
    """时间轴用的音频峰值（二进制，格式见 waveform.py）。

    第一次请求现算并缓存到任务目录，第二次直接读文件；
    没有音轨 / 解码失败回 404，界面据此把波形带整条收掉，
    而不是画一条看起来像"静音"的平线。
    """
    from . import waveform as waveform_mod

    job = _get_job_or_404(job_id)
    data = waveform_mod.peek(job_id)
    if data is None:
        data = waveform_mod.build(job_id, jobs_mod.media_file(job))
    if not data:
        raise HTTPException(404, "没有音频波形")
    return Response(data, media_type="application/octet-stream",
                    headers={"Cache-Control": "no-store"})


@app.get("/api/waveform")
def local_waveform(path: str = ""):
    """按媒体路径出波形：本地文件播放没有任务 id 时走这里。

    缓存键是路径哈希（waveform.py::path_key），落在 work/local-<hash>/，
    第二次打开直接读文件。没有音轨 / 解码失败同样回 404，界面收掉波形带。
    """
    from . import waveform as waveform_mod

    if not path:
        raise HTTPException(400, "缺少 path")
    if not os.path.isfile(path):
        raise HTTPException(404, "媒体文件不存在")
    key = waveform_mod.path_key(path)
    data = waveform_mod.peek(key)
    if data is None:
        data = waveform_mod.build(key, path)
    if not data:
        raise HTTPException(404, "没有音频波形")
    return Response(data, media_type="application/octet-stream",
                    headers={"Cache-Control": "no-store"})


class StyleReq(Schema):
    """PUT /api/subtitle-style：只传要改的项，数值会被钳到合法范围。

    未知字段直接 422：样式项写错了要当场知道，不能被悄悄丢掉。
    """
    extra = "forbid"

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


class ModelsReq(Schema):
    """切模型：只给要改的那一栏，另一栏不动。"""

    extra = "forbid"

    asr: str | None = None
    mt: str | None = None


class ModelDownloadReq(Schema):
    """下一份缺失的权重：只给模型库里那份的 key。"""

    extra = "forbid"

    key: str


class LiveReq(Schema):
    """看直播：给一个抖音直播间地址或房间号。"""

    extra = "forbid"

    url: str = ""
    # 电视/广播这类直链没有平台标题，界面把频道名带过来
    title: str = ""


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

    # 必须先于任何设置写入/侧车停止检查；闸门持有任务锁直到切换结束，
    # 与 submit/resume 的状态迁移互斥，避免检查后刚好挤进新任务。
    try:
        with jobs_mod.model_switch_guard():
            before = models_mod.current(settings_file=MODEL_FILE)
            try:
                after = models_mod.set_settings(asr=req.asr, mt=req.mt, settings_file=MODEL_FILE)
            except ValueError as e:
                raise HTTPException(422, str(e)) from e

            stopped = []
            if after["asr"] != before["asr"]:
                # 引擎可能整个换了（Qwen3 ⇄ FunASR）：两个都停，别让旧侧车继续占显存
                from .asr_engine import unload_all

                if unload_all():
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
    except jobs_mod.ActiveJobsError as e:
        raise HTTPException(409, str(e)) from e
    return {**_models_payload(), "stopped": stopped}


@app.get("/api/models/library")
def models_library():
    """模型库：**一个模型一个条目**（主权重 + 投影等文件在 `files` 里），
    本地在不在、缺的在下到哪一步了。

    和 `/api/models` 分开：那个回答「现在能用哪些」，这个回答「本该有哪些」——
    缺失的模型根本不会出现在扫描清单里，界面就永远看不见它们缺了。
    """
    from . import model_lib

    return {"models": model_lib.inventory()}


@app.post("/api/models/download")
def models_download(req: ModelDownloadReq):
    """给一个模型名（`qwen3-asr` 这种，不是文件路径），把它缺的文件全下回来。

    按 魔搭 → HF 镜像 → HF 官方 的顺序探测通路，第一个通的源开始下载。
    立刻返回（下载在后台线程），进度靠再查 `/api/models/library`。
    """
    from . import model_lib

    try:
        job = model_lib.start(req.key)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    return {"job": job}


@app.post("/api/models/delete")
def models_delete(req: ModelDownloadReq):
    """删掉一个模型已下载的权重（模型名，不是文件路径）。

    正在用的那一份、正在下载的那一份都会被拒，理由直接回给界面显示。
    """
    from . import model_lib

    try:
        return model_lib.remove(req.key)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


class MusicCreateReq(Schema):
    """生成一首歌：描述必填，其余按官方 API 的默认值。"""

    extra = "forbid"

    caption: str
    lyrics: str = ""
    duration: float = 60.0
    seed: int = -1
    abc: bool = False
    # 以下都是可选的透传参数，空着就用官方默认
    bpm: float | None = None
    keyscale: str = ""
    timesignature: str = ""
    max_duration: float | None = None
    steps: int | None = None
    sampler: str = ""
    cfg_scale: float | None = None
    redo: int | None = None
    streaming: bool | None = None
    score: str = ""
    concurrency: int | None = None


class MusicExportReq(Schema):
    extra = "forbid"

    id: str
    format: str = "wav"


class MusicRenameReq(Schema):
    extra = "forbid"

    id: str
    title: str


class MusicWeightReq(Schema):
    extra = "forbid"

    file: str


@app.post("/api/music/weights/active")
def music_weight_active(req: MusicWeightReq):
    """换 ACE Music 的量化包（q8_0 / q4_0 / f16），下次启动服务生效。"""
    from . import music

    try:
        return music.set_weight(req.file)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.post("/api/music/weights/file")
def music_weight_file_delete(req: MusicWeightReq):
    """删掉某一份没在用的量化包。"""
    from . import music

    try:
        return music.remove_weight_file(req.file)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    except FileNotFoundError as e:
        raise HTTPException(404, str(e)) from e
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


class MusicSongReq(Schema):
    extra = "forbid"

    id: str


class MusicMixReq(Schema):
    extra = "forbid"

    id: str
    stems: list[str] = []


class MusicActionReq(Schema):
    extra = "forbid"

    action: Literal["start", "stop"]


@app.get("/api/music/state")
def music_state():
    """ACE Music 旁挂引擎的全貌：装没装、服务状态、权重、曲库。"""
    from . import music

    return music.state()


@app.post("/api/music/service")
def music_service(req: MusicActionReq):
    """起/停音乐引擎（audio.cpp）。启动要加载 6.3 GB 权重，所以后台进行、立刻返回。"""
    from . import music

    try:
        return music.start() if req.action == "start" else music.stop()
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.post("/api/music/create")
def music_create(req: MusicCreateReq):
    """提交一首歌，立刻返回 id；进度走 `/api/music/progress`。"""
    from . import music

    if not req.caption.strip():
        raise HTTPException(400, "描述不能为空")
    options = {
        "bpm": req.bpm,
        "keyscale": req.keyscale,
        "timesignature": req.timesignature,
        "max_duration": req.max_duration,
        "steps": req.steps,
        "sampler": req.sampler,
        "cfg_scale": req.cfg_scale,
        "redo": req.redo,
        "streaming": req.streaming,
        "score": req.score,
        "concurrency": req.concurrency,
    }
    try:
        return music.create(req.caption.strip(), req.lyrics, req.duration, req.seed, req.abc, options)
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.get("/api/music/progress")
def music_progress(id: str = ""):
    """一首歌到哪了：状态、已生成秒数、当前阶段。"""
    from . import music

    if not id:
        raise HTTPException(400, "缺 id")
    return music.progress(id)


@app.post("/api/music/save")
def music_save(req: MusicSongReq):
    """把成品从服务取回来落到 `work/music/`，返回本地文件路径。"""
    from . import music

    try:
        return music.save(req.id)
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.post("/api/music/delete")
def music_delete(req: MusicSongReq):
    """从本地曲库删一首（连带删掉落盘的 mp3）。"""
    from . import music

    try:
        return music.remove(req.id)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.get("/api/music/cover")
def music_cover(id: str = ""):
    """这首歌的封面（直接回 PNG 字节）。"""
    from . import music

    if not id:
        raise HTTPException(400, "缺 id")
    try:
        data = music.cover(id)
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e
    return Response(data, media_type="image/png")


@app.post("/api/music/export")
def music_export(req: MusicExportReq):
    """把已取回的音频转成 wav / flac。"""
    from . import music

    try:
        return music.export(req.id, req.format)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.post("/api/music/separate")
def music_separate(req: MusicSongReq):
    """把生成好的歌拆成 6 条分轨（BS-RoFormer-SW 六轨 GGUF）。后台跑，立刻返回，进度看曲库里的 stem_status。"""
    from . import music

    try:
        return music.separate(req.id)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.post("/api/music/mix")
def music_mix(req: MusicMixReq):
    """把选中的几条分轨叠成一条混音（多选独奏时播放用），返回本地文件路径。"""
    from . import music

    try:
        return music.mix(req.id, req.stems)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.post("/api/music/rename")
def music_rename(req: MusicRenameReq):
    """改曲库里的显示名。"""
    from . import music

    try:
        return music.rename(req.id, req.title)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e


@app.get("/api/music/score")
def music_score(id: str = ""):
    """这首歌的 ABC 谱（文本）。没谱返回空串，界面据此提示。"""
    from . import music

    if not id:
        raise HTTPException(400, "缺 id")
    return music.score(id)


@app.post("/api/music/score/save")
def music_score_save(req: MusicSongReq):
    """把谱另存成 .abc，放在 mp3 旁边。"""
    from . import music

    try:
        return music.save_score(req.id)
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


@app.post("/api/music/weights/delete")
def music_weights_delete():
    """删掉 ACE Music 的整个权重目录（服务在跑时拒绝）。"""
    from . import music

    try:
        return music.remove_weights()
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e


class OcrFrameReq(Schema):
    # base64 的 PNG：播放器抓的当前这一帧（帧可能上 4K，别直接用裸二进制字段）
    png: str


@app.post("/api/ocr/frame")
def ocr_frame(req: OcrFrameReq):
    """画面里写着什么字——单帧、手动触发、同步返回。

    播放器按下「识图」时抓一帧发过来，这里认完就把文本行直接退回去；
    没有任务队列、没有时间轴合并，时间点由播放器自己决定。
    同步 handler 会被 httpapi 丢进线程池，1 秒左右的推理不会堵事件循环。
    """
    from . import ocr_engine

    if not ocr_engine.available():
        raise HTTPException(503, "OCR 模型缺失（models/ocr）")
    # 8M 字符的 base64 ≈ 6MB 图像：远超一帧需要，拦住异常输入
    if len(req.png) > 8_000_000:
        raise HTTPException(413, "图像太大")
    try:
        data = base64.b64decode(req.png, validate=True)
    except Exception as e:
        raise HTTPException(400, "图像数据不是有效的 base64") from e
    if len(data) < 1024:
        raise HTTPException(400, "图像数据太短")
    try:
        lines = ocr_engine.recognize(data)
    except Exception as e:
        log.exception("画面识别失败")
        raise HTTPException(500, f"识别失败：{e}") from e
    return {"lines": lines}


class OcrAtReq(Schema):
    # 片源路径（本机文件）：全片识图直接从文件解码，不走 mpv 截图
    path: str
    t: float
    # 检测那一侧的长边上限；全片识图用 960，比单帧手动的 1600 快一倍多
    max_side: int = 960


@app.post("/api/ocr/at")
def ocr_at(req: OcrAtReq):
    """「第 t 秒画面上写着什么」——按时间点取帧 + 识别，同步返回。

    全片识图由播放器按 2 秒一格往前问，这里顺序解码、不重新 seek，
    一帧大约 0.4~0.5 秒（1080p、检测长边 960，CPU）。
    """
    from . import ocr_engine

    if not ocr_engine.available():
        raise HTTPException(503, "OCR 模型缺失（models/ocr）")
    if not os.path.isfile(req.path):
        raise HTTPException(404, "找不到这个视频文件")
    side = max(480, min(1600, int(req.max_side)))
    try:
        img = ocr_engine.frame_at(req.path, req.t)
    except Exception as e:
        log.exception("取帧失败")
        raise HTTPException(500, f"取帧失败：{e}") from e
    if img is None:
        # 片尾：不是错误，这一格就是没有画面
        return {"lines": [], "size": [0, 0], "eof": True}
    try:
        lines = ocr_engine.recognize_frame(img, max_side=side)
    except Exception as e:
        log.exception("画面识别失败")
        raise HTTPException(500, f"识别失败：{e}") from e
    h, w = img.shape[:2]
    return {"lines": lines, "size": [int(w), int(h)], "eof": False}


@app.get("/api/hardware")
def hardware_info(force: bool = False):
    """这台机器该怎么跑：内存/显存、每份权重吃多少、落在哪一档。

    纯诊断接口，界面上不必轮询（`/api/status` 和 `/api/models` 里都带着同一份）。
    `force=1` 丢掉缓存重新探一次——模型页那个「重新检测」按钮走的就是这条，
    否则十分钟内拿到的还是上次的快照（插了显卡 / 换了驱动都看不出变化）。
    """
    return {"hw": hardware.probe(force=force), "plan": hardware.current(force=force),
            "need": {"asr_mb": hardware.need_mb("asr"),
                     "mt_mb": hardware.need_mb("mt")}}


@app.post("/api/live/resolve")
def live_resolve(req: LiveReq, request: Request):
    """把直播间地址换成播放器能打开的地址（本机中转）。

    这是后端会访问公网的入口：解析走多平台（StreamGet + 抖音自研兜底），
    覆盖抖音、快手、虎牙、斗鱼、B 站、YY、TikTok、Twitch、YouTube，
    以及电视/广播直链（直连，不经过平台解析）。不录制、不转存；直链带
    签名和有效期，所以只在内存里留 20 秒防连点，不落盘。

    失败一律 400 + 中文原因，播放器直接显示在地址条下面。
    """
    from . import live

    try:
        out = live.resolve(req.url, req.title)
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


@app.get("/api/live/presets")
def live_presets(kind: str = "tv"):
    """电视 / 广播的预置频道（M3U 文本，播放器直接按两行一组读）。"""
    from . import iptv

    return Response(
        content=iptv.m3u(kind),
        media_type="text/plain; charset=utf-8",
        headers={"Cache-Control": "no-store"},
    )


@app.get("/api/live/stream/{room}")
def live_stream(room: str, request: Request):
    """直播流入口：FLV 直接中转；HLS 重写后交给 mpv。

    只做字节搬运/播放列表改写，不落盘、不转码。客户端断开时生成器随之结束，
    上游连接也会关掉。
    """
    from . import live

    resolved = live.resolve(room)
    # 只按「直链本身是不是 m3u8」分流。抖音解析结果必然同时带 flv 和 hls，
    # 之前写成 `or resolved.get("hls")` 会把所有抖音房间都推给 HLS 改写，
    # 下面「FLV 连不上再兜底 HLS」也就永远不会执行。
    if ".m3u8" in str(resolved.get("url") or "").lower():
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
        live.pump(stream, room=room),
        media_type="video/x-flv",
        headers={"Cache-Control": "no-store"},
    )


def _live_hls_room(room: str, request: Request):
    from . import live

    try:
        cdn_url, upstream, headers = live.open_hls_room(room)
        # m3u8 很小，先完整读入再重写；不能一边流式输出一边替换 URI。
        text = upstream.read(2 * 1024 * 1024).decode("utf-8-sig", "replace")
        upstream.close()
        local_origin = str(request.base_url).rstrip("/")
        playlist = live.rewrite_playlist(
            text, cdn_url, local_origin, headers=headers, room=room
        )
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
    room = live.hls_room(token)
    is_playlist = (
        token_with_suffix.lower().endswith(".m3u8")
        or ".m3u8" in cdn_url.split("?", 1)[0].lower()
    )
    if is_playlist:
        try:
            text = upstream.read(2 * 1024 * 1024).decode("utf-8-sig", "replace")
            if room:
                live.note_bytes(room, len(text))
            headers = live.take_hls_url(token)[1]
            playlist = live.rewrite_playlist(
                text,
                cdn_url,
                str(request.base_url).rstrip("/"),
                headers=headers,
                room=room,
            )
        finally:
            upstream.close()
        return Response(
            content=playlist.encode("utf-8"),
            media_type="application/vnd.apple.mpegurl",
            headers={"Cache-Control": "no-store"},
        )

    return StreamingResponse(
        live.pump(upstream, room=room),
        media_type="video/mp2t" if ".ts" in cdn_url else "application/octet-stream",
        headers={"Cache-Control": "no-store"},
    )


@app.get("/api/live/level/{room}")
def live_level(room: str):
    """这场直播当前的响度（0~1）与 dB，给频谱条用。

    第一次问就把只解音频的 ffmpeg 拉起来，读本机中转的同一条流；
    没人问 20 秒自动收掉。
    """
    from . import live_level as meter

    return meter.level(room)


@app.post("/api/live/level/stop/{room}")
def live_level_stop(room: str):
    """停掉某个房间的响度表（切台/停播时）。"""
    from . import live_level as meter

    return meter.stop(room)


@app.get("/api/live/speed/{room}")
def live_speed(room: str):
    """这场直播最近 4 秒的拉流速度（字节/秒）。

    播放器底栏那行「↓ x MB/s」每秒问一次——它量的就是本机中转真正从 CDN
    搬回来的字节，卡不卡一眼看得出来。
    """
    from . import live

    return {"bps": round(live.speed_bps(room))}


class LiveStatusReq(Schema):
    """批量探测：给直播列表画「在播/没播」状态点用。"""

    urls: list[str] | None = None


class LiveRecordReq(Schema):
    """录制：`start` 前会先校验是否在播，没播直接 400 给原因。

    `dir` 空 = 默认 `work/recordings`；`fmt` 是 flv / mp4 / mkv / ts，
    非 flv 的话收尾时用 ffmpeg 转封装（不重编码）。
    """

    extra = "forbid"

    url: str = ""
    action: Literal["start", "stop"] = "start"
    name: str = ""
    dir: str = ""
    fmt: str = "flv"


@app.post("/api/live/status")
def live_status(req: LiveStatusReq):
    """一次问一批直播间在不在播。

    并行探测，单条失败只影响自己；`live.resolve` 的 20 秒缓存让「列表每 30 秒
    轮询一次」不会把抖音页面刷崩。
    """
    from . import live_rec

    return {"items": live_rec.status_many(req.urls or [])}


@app.post("/api/live/record")
def live_record(req: LiveRecordReq, request: Request):
    """开始 / 停止后台录制。

    录的是 CDN 原始流；HLS 平台让 ffmpeg 读本机中转地址，收尾再换壳。
    默认落在 `work/recordings/主播名_时间.扩展名`，`dir` 可以改。
    """
    from . import live, live_rec

    try:
        if req.action == "start":
            return live_rec.record_start(
                req.url, req.name, req.dir, req.fmt,
                local_base=str(request.base_url).rstrip("/"),
            )
        return live_rec.record_stop(req.url)
    except live.LiveError as e:
        raise HTTPException(400, str(e)) from e


@app.get("/api/live/records")
def live_records():
    """当前所有录制任务（在录的和录完的），列表上「录制中」就靠它。"""
    from . import live_rec

    return {"items": live_rec.list_jobs()}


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
    try:
        _job_snapshot, segs = jobs_mod.playback_snapshot(job_id)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
    if not segs:
        raise HTTPException(409, "还没有字幕内容")
    # 外部播放器不知道「偏移」这回事，时间轴在这里就校正好
    content = build_ass(apply_offset(segs, job.sub_offset), mode=mode)
    # ETag = 条数 + 状态 + 偏移 + 样式版本 + **内容签名**。
    # 最后一项不能省：改一个错字、把某句挪 0.1 秒，前面几项都不变，
    # 只有签名会让播放器重新拉一次（否则它一直收到 304，改了也看不见）。
    etag = (f'W/"{job_id}-{len(segs)}-{job.status}-{job.sub_offset:.3f}'
            f'-s{style_rev()}-m{mode}-h{segments_sig(segs):08x}"')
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
    try:
        job, segs = jobs_mod.playback_snapshot(job_id)
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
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


class PlaybackReq(Schema):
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
    try:
        job = jobs_mod.update_meta(
            job_id, sub_offset=max(-10.0, min(10.0, float(req.offset or 0.0))))
    except KeyError as e:
        raise HTTPException(404, "任务不存在") from e
    return {"offset": job.sub_offset}


def _watch_parent() -> None:
    """播放器没了（关窗口、崩溃、被安装程序收掉），后端也别赖着。

    播放器拉起后端时把自身 pid 放进 SUBT_PARENT_PID。这里等它退出，先把音乐
    引擎收掉，再硬退——不然 pythonw 会一直占着安装目录里的 vendor\\python，
    覆盖安装删不掉文件，升级就失败。
    """
    raw = os.environ.get("SUBT_PARENT_PID", "").strip()
    if os.name != "nt" or not raw.isdigit():
        return
    import ctypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    synchronize = 0x00100000
    handle = kernel32.OpenProcess(synchronize, False, int(raw))
    if not handle:
        return
    kernel32.WaitForSingleObject(handle, 0xFFFFFFFF)
    try:
        from . import audiocpp

        if audiocpp.running():
            audiocpp.stop()
    except Exception:
        pass
    os._exit(0)


threading.Thread(target=_watch_parent, name="parent-watch", daemon=True).start()
