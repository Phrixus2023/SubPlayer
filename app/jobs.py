"""任务队列：两步式管线 —— ①转录（识别完自动卸载模型）②翻译（提交后跑，完成自动卸载）。

可靠性设计：
- 任务元数据与字幕落盘在 work/{id}/job.json，服务重启后历史自动恢复；
- 转录过程每 3 秒写检查点（已识别段落 + 音频位置），中断/取消后可从断点继续，
  不用重啃两小时的片子；
- 取消靠轮询 job.cancel_requested，识别/翻译循环在每个检查点抛 JobCancelled。
"""
from __future__ import annotations

import json
import logging
import os
import shutil
import subprocess
import threading
import time
import uuid
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from dataclasses import dataclass, field

from .errors import JobCancelled

log = logging.getLogger("subplayer.jobs")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORK_DIR = os.path.join(ROOT, "work")
os.makedirs(WORK_DIR, exist_ok=True)

CKPT_INTERVAL_S = 3.0     # 转录检查点写入间隔
PERSIST_DAYS = 7          # work 目录保留天数，过期启动时清理


VENDOR_BIN = os.path.join(ROOT, "vendor", "ffmpeg", "bin")


def _find_tool(env_var: str, exe: str, legacy: str = "") -> str:
    """按优先级定位外部工具：环境变量 → 项目自带 → PATH → 早年手装路径。

    PATH 必须排在 vendor 后面。以前是反过来的，结果开发机 PATH 里那份 2022
    年的 ffmpeg 永远压过 vendor 里的新版，本地测出来的编码器行为和发出去的
    不是一套。
    """
    for p in (os.environ.get(env_var), os.path.join(VENDOR_BIN, exe),
              shutil.which(exe), legacy):
        if p and os.path.exists(p):
            return p
    return exe


FFMPEG = _find_tool("FFMPEG_BIN", "ffmpeg.exe",
                    r"C:\ffmpeg-master-latest-win64-gpl\bin\ffmpeg.exe")
FFPROBE = _find_tool("FFPROBE_BIN", "ffprobe.exe",
                     r"C:\ffmpeg-master-latest-win64-gpl\bin\ffprobe.exe")


def _tool_ok(path: str) -> bool:
    if not path:
        return False
    return os.path.exists(path) if os.path.isabs(path) else shutil.which(path) is not None


def need_tool(path: str, name: str) -> None:
    """调外部工具前先确认它在。缺了给一句人话，别让用户对着 WinError 2 猜。"""
    if _tool_ok(path):
        return
    raise RuntimeError(
        f"缺少 {name}：把 {name}.exe 放到程序目录下的 vendor\\ffmpeg\\bin\\ 里，"
        f"或安装 {name} 后加入 PATH（也可以用环境变量 {name.upper()}_BIN 指定完整路径）。"
    )


def _mt_stage_name() -> str:
    """阶段文字里怎么称呼当前翻译模型。

    别把型号写死在状态文字里（以前就干过，换了权重顶栏还挂着旧型号，
    看着像切换没生效）。这里按当前权重所在目录去查模型库里的显示名，
    查不到就退回目录名。
    """
    try:
        from . import model_lib, models

        path = models.mt_path()
    except Exception:  # 设置读不到也别让任务因为这行字挂掉
        return "翻译模型"
    folder = os.path.basename(os.path.dirname(path))
    meta = model_lib.MODELS.get(folder)
    if meta and meta.get("name"):
        return str(meta["name"])
    return folder or os.path.basename(path)


@dataclass
class Job:
    id: str
    source_name: str
    source_path: str
    language: str | None = None
    asr_engine: str = "qwen3"      # qwen3 | whisper | parakeet
    auto_save: bool = True
    save_kind: str = "bilingual"   # source | target | bilingual（翻译阶段生效）
    save_fmt: str = "ass"          # ass | srt | vtt | ttml | json | md
    target_lang: str = "zh"        # 翻译阶段提交时更新
    # pending → running(转录) → transcribed → translating → done
    # 取消 → cancelled（转录阶段可断点续跑）；服务重启时在跑的任务 → interrupted
    status: str = "pending"
    stage: str = "排队中"
    phase: str = "transcribe"      # transcribe | translate（取消/续跑时区分阶段用）
    progress: float = 0.0
    duration: float = 0.0
    segments: list = field(default_factory=list)
    error: str | None = None
    created: float = field(default_factory=time.time)
    phase_started: float = 0.0  # 当前阶段起始时间（前端秒表基准，页面刷新也不归零）
    elapsed: float = 0.0        # 转录用时
    elapsed_mt: float = 0.0     # 翻译用时
    audio_path: str | None = None
    device: str = ""
    is_upload: bool = False
    saved_path: str | None = None
    cancel_requested: bool = False
    # 每次重新提交/续跑递增；只用于阻止旧 worker 的 finally 覆盖新一轮状态。
    # 纯内存态，不落盘、不进 API。
    run_id: int = 0
    # 曾加入 _jobs；删除后即使旧引用迟到 persist，也不能重建任务目录。
    _registered_once: bool = field(default=False, repr=False, compare=False)
    # 字幕整体偏移（秒）：ASR 时间轴按字数比例分配，会有系统性早晚，
    # 播放时用滑杆校正，这里只存最终值
    sub_offset: float = 0.0
    # 转录检查点（只在转录进行中/中断态有值，不进 to_dict）
    ckpt_segments: list = field(default_factory=list)
    ckpt_offset: float = 0.0
    # ---- 播放联动（纯内存态：不进 to_dict，也不落盘）----
    # 播放器上报的播放位置：{"position":…, "paused":…, "duration":…, "at":…}
    playback: dict = field(default_factory=dict)

    def display_segments(self) -> list:
        """界面要显示的字幕。

        转录进行中给的是「已识别的那部分」——转录是流式上屏的，
        边识别边出现在播放器的字幕层里，不用等整段跑完。
        """
        if self.status == "running" and self.ckpt_segments:
            return self.ckpt_segments
        return self.segments

    def to_dict(self, with_segments: bool = True):
        d = {
            "id": self.id,
            "source_name": self.source_name,
            "source_path": self.source_path,
            "status": self.status,
            "stage": self.stage,
            "phase": self.phase,
            "resumable": self.phase == "transcribe"
            and self.status in ("interrupted", "cancelled", "error"),
            "progress": round(self.progress, 3),
            "duration": round(self.duration, 2),
            "target_lang": self.target_lang,
            "language": self.language or "auto",
            "asr_engine": self.asr_engine,
            "auto_save": self.auto_save,
            "save_kind": self.save_kind,
            "save_fmt": self.save_fmt,
            "error": self.error,
            "elapsed": round(self.elapsed, 1),
            "elapsed_mt": round(self.elapsed_mt, 1),
            "device": self.device,
            "saved_path": self.saved_path,
            "created": self.created,
            "phase_started": round(self.phase_started, 2),
            "sub_offset": round(self.sub_offset, 3),
        }
        # 列表不发送整份字幕，但任务中心仍需显示句数。只取长度，不复制列表；
        # 转录进行中显示检查点，其余状态显示正式字幕。
        d["segment_count"] = (
            len(self.ckpt_segments)
            if self.status == "running" and self.ckpt_segments
            else len(self.segments)
        )
        if with_segments:
            d["segments"] = self.display_segments()
        return d


def near_index_at(segments: list, offset: float, pos: float) -> int:
    """``pos`` 之前（含）最近一条字幕的索引；一条都没有就 -1。

    和 :func:`cue_index_at` 的区别：这个不管当前时刻**有没有字幕**，
    只看「播放器刚经过的是哪一句」。对白稀疏的片子中间有大片空档，
    高亮要靠它才不会在空档里消失。
    """
    ans = -1
    for i, s in enumerate(segments):
        if float(s.get("start") or 0.0) + offset <= pos:
            ans = i
        else:
            break
    return ans


def cue_index_at(segments: list, offset: float, pos: float) -> int:
    """媒体时间 ``pos`` 上正在显示第几条字幕（-1 表示这会儿没字幕）。

    字幕被整体平移了 ``offset`` 之后才落到媒体时间轴上，
    所以第 i 条的显示区间是 ``[start+offset, end+offset)``。
    上报的播放位置一律是**媒体时间轴**（媒体文件本身没动，动的只是字幕），
    网页端和外部播放器都用同一个公式，两边算出来的句子必然一致。

    注意：这里必须和网页端的 ``plActiveIndex`` 行为完全一致——
    两条字幕之间的空档一律算「没有字幕」，不做回溯。两边算法要是分叉了，
    外部播放器带动的表格高亮就会和网页自己算的对不上。
    """
    ans = near_index_at(segments, offset, pos)
    if ans < 0:
        return -1
    if pos < float(segments[ans].get("end") or 0.0) + offset:
        return ans
    return -1


_jobs: dict[str, Job] = {}
# 模型切换闸门会持锁调用 has_active_jobs()，用可重入锁。
_lock = threading.RLock()
# 单 worker：转录和翻译天然串行，显存不需要考虑并发抢占
_executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="job")


def list_jobs() -> list[dict]:
    with _lock:
        items = sorted(_jobs.values(), key=lambda j: j.created, reverse=True)
        return [j.to_dict(with_segments=False) for j in items]


def get_job(job_id: str) -> Job | None:
    with _lock:
        return _jobs.get(job_id)


ACTIVE_STATUSES = ("pending", "running", "translating")


class ActiveJobsError(RuntimeError):
    """模型切换与正在执行的任务冲突。"""


def has_active_jobs() -> bool:
    """模型切换前的统一闸门：排队、转录、翻译任一存在都不许换权重。"""
    with _lock:
        return any(j.status in ACTIVE_STATUSES for j in _jobs.values())


@contextmanager
def model_switch_guard():
    """把「检查活动任务 → 改设置 → 停侧车」与任务提交/状态迁移串行化。

    HTTP 的同步 handler 在线程池执行；只在 set_models 里检查一次会和紧接着的
    提交形成 TOCTOU，因此这里复用任务状态锁，并一直持有到切换完成。
    """
    with _lock:
        if any(j.status in ACTIVE_STATUSES for j in _jobs.values()):
            raise ActiveJobsError("有任务正在排队、转录或翻译，请等任务结束后再切换模型")
        yield


def _norm_fmt(fmt: str | None) -> str:
    """把外部传来的格式名收敛到受支持的那几个，认不出的回落 ASS。

    存进 Job 的值会一路用到「存到视频同目录」，所以这里就得挡住乱码格式，
    不能等到写文件时才发现扩展名不认识。
    """
    from .subtitles import FORMAT_META

    return fmt if fmt in FORMAT_META else "ass"


def submit(source_path: str, source_name: str | None = None, language: str | None = None,
           asr_engine: str = "qwen3", auto_save: bool = True,
           save_kind: str = "bilingual", save_fmt: str = "ass",
           is_upload: bool = False) -> Job:
    """提交 ① 转录任务。"""
    job = Job(
        id=uuid.uuid4().hex[:12],
        source_name=source_name or os.path.basename(source_path),
        source_path=source_path,
        language=language or None,
        asr_engine=(asr_engine or "qwen3").lower(),
        auto_save=auto_save,
        save_kind=save_kind if save_kind in ("source", "target", "bilingual") else "bilingual",
        save_fmt=_norm_fmt(save_fmt),
        is_upload=is_upload,
    )
    job.phase_started = time.time()
    with _lock:
        job.run_id += 1
        job._registered_once = True
        _jobs[job.id] = job
        run_id = job.run_id
        _persist(job)
    _executor.submit(_run_transcribe, job, False, run_id)
    return job


def submit_translate(job_id: str, segments: list | None = None, target_lang: str = "zh",
                     auto_save: bool = True, save_kind: str = "bilingual",
                     save_fmt: str = "ass") -> Job:
    """把（可能人工改过的）字幕提交回 ② 翻译阶段。"""
    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            raise KeyError(job_id)
        if job.status in ACTIVE_STATUSES:
            raise ValueError(f"任务正在执行（{job.stage}），不能重复提交翻译")
        # 只要还停在 transcribe 阶段，取消/中断/失败都可能只有半份原文，
        # 必须先走 resume；不能只对 error 检查，否则 cancelled 可绕过。
        if job.status not in ("transcribed", "done") and job.phase != "translate":
            raise ValueError("转录尚未完成，请先继续转录，不能直接提交翻译")
        if job.status not in ("transcribed", "done", "cancelled", "interrupted", "error"):
            raise ValueError(f"当前状态（{job.stage}）不能提交翻译，请先完成转录")
        if segments is not None and not segments:
            raise ValueError("不能用空字幕列表提交翻译，原有字幕已保留")
        candidate = segments if segments is not None else job.segments
        if not candidate:
            raise ValueError("没有可翻译的字幕条目")
        if segments is not None:
            job.segments = segments
        job.target_lang = target_lang or "zh"
        job.auto_save = auto_save
        job.save_kind = save_kind if save_kind in ("source", "target", "bilingual") else "bilingual"
        job.save_fmt = _norm_fmt(save_fmt)
        job.status = "translating"
        job.stage = "翻译排队中"
        job.phase = "translate"
        job.progress = 0.0
        job.phase_started = time.time()
        job.error = None
        job.saved_path = None
        # 取消后重新提交是新一轮：旧的取消请求不能把新任务立刻打掉。
        job.cancel_requested = False
        job.run_id += 1
        run_id = job.run_id
        snapshot = job.to_dict(with_segments=False)
        snapshot["segments"] = job.segments
        snapshot["offset"] = job.ckpt_offset
        _write_job_json(job, snapshot)
    _executor.submit(_run_translate, job, run_id)
    return job


def update_segments(job_id: str, segments: list[dict], total: int | None = None) -> Job:
    """把人工校对后的字幕写回任务并落盘（不触发翻译/导出）。

    只改 ``segments``，不动 ``status``/``phase``——校对不等于推进阶段。

    两条守卫，都是为了「别悄悄吃掉数据」：
    - 转录/翻译**正在跑**时拒绝：循环会把 ``job.segments`` 整体覆盖掉，
      这时候写进去的编辑活不过下一次检查点；
    - 句数对不上就拒绝：编辑器拿着旧快照来存（比如中途续跑补了后半段），
      整体替换会把多出来的句子抹掉。

    参数 total 是客户端「载入时有几段」，None 表示不做这项校验。
    """
    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            raise KeyError(job_id)
        # 状态复核、正式 segments 和 checkpoint 必须与 resume/submit 互斥；
        # 否则续跑可在检查与写入之间插入，导致磁盘快照和内存状态分叉。
        if job.status in ACTIVE_STATUSES:
            raise ValueError(f"任务正在执行（{job.stage}），等这一段跑完再改")
        # 空列表不是“没有修改”：已有字幕时整体替换为空会永久丢内容。
        # 守卫必须在这里（锁内、写入前），不能只在某个调用方端点里预检。
        if not segments and job.segments:
            raise ValueError("不能把字幕清空")
        if total is not None and total != len(job.segments):
            raise ValueError(f"字幕已变化（{total} → {len(job.segments)} 句），请重新载入")
        job.segments = segments
        # 转录被取消/中断/失败的任务还留着续跑点：校对过的前缀要同步进检查点，
        # 否则点「继续转录」会把改过的句子丢掉；续跑位置也不能被打回 0。
        if job.phase == "transcribe" and job.status in ("cancelled", "interrupted", "error") and segments:
            job.ckpt_segments = list(segments)
            tail = float(segments[-1].get("end") or 0.0)
            job.ckpt_offset = max(job.ckpt_offset, tail)
        snapshot = job.to_dict(with_segments=False)
        snapshot["segments"] = job.segments
        snapshot["offset"] = job.ckpt_offset
        _write_job_json(job, snapshot)
    return job


def request_cancel(job_id: str, expected_run_id: int | None = None) -> int:
    """请求取消指定 run，返回实际收到信号的 run_id。

    不绑定 run_id 时，旧 HTTP 请求可能在任务完成并重提后迟到，把新一轮
    误标为取消。API 从读取任务到调用本函数可能跨越重提，因此同时接受
    expected_run_id 并在锁内复核。
    """
    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            raise KeyError(job_id)
        if job.status not in ACTIVE_STATUSES:
            raise ValueError("任务不在执行中")
        if expected_run_id is not None and job.run_id != expected_run_id:
            raise ValueError("任务已开始新一轮，取消请求已过期")
        job.cancel_requested = True
        if job.status == "pending":
            job.stage = "取消中…"
        return job.run_id


def resume_job(job_id: str) -> Job:
    """继续转录：取消/中断可接断点，转录失败也允许从现有检查点重试。"""
    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            raise KeyError(job_id)
        if job.status in ACTIVE_STATUSES:
            raise ValueError(f"任务正在执行（{job.stage}），不能重复继续")
        if job.phase != "transcribe" or job.status not in (
            "interrupted", "cancelled", "error"
        ):
            raise ValueError("该任务不需要继续转录")
        # 无检查点的失败任务从头跑；resume=True 时前缀为空、offset 为 0。
        job.cancel_requested = False  # 不清除的话新 worker 一进来又把自己取消
        job.status = "running"
        job.stage = "从断点继续转录…" if job.ckpt_offset else "重新转录…"
        job.progress = 0.0
        job.error = None
        job.run_id += 1
        run_id = job.run_id
        resume = bool(job.ckpt_segments or job.ckpt_offset)
        snapshot = job.to_dict(with_segments=False)
        snapshot["segments"] = job.ckpt_segments
        snapshot["offset"] = job.ckpt_offset
        _write_job_json(job, snapshot)
    _executor.submit(_run_transcribe, job, resume, run_id)
    return job


def delete_job(job_id: str) -> bool:
    """把一个任务从列表和磁盘上彻底删掉（连带 work 目录里的音频、job.json）。

    - 找不到返回 False（调用方给 404）
    - 还在跑（pending/running/translating）抛 ValueError：后台线程还拿着这个
      目录在写，先取消、等它真停下再删，否则日志里会一串「写不进去」
    - 该任务自己保存出去的字幕（source_path 同目录）不动：那是用户的成品
    """
    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            return False
        job._registered_once = True
        if job.status in ACTIVE_STATUSES:
            raise ValueError("任务还在运行，先取消，等它停下再删除")
        _jobs.pop(job_id, None)
        # 与所有元数据/终态写盘互斥；否则旧写者可在 rmtree 后重建 job.json。
        shutil.rmtree(os.path.join(WORK_DIR, job_id), ignore_errors=True)
    log.info("job deleted: %s (%s)", job_id, job.source_name)
    return True


# ---------- 落盘 ----------

def _write_job_json(job: Job, d: dict) -> None:
    path = os.path.join(WORK_DIR, job.id, "job.json")
    try:
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as f:
            json.dump(d, f, ensure_ascii=False)
    except Exception:  # noqa: BLE001
        log.warning("persist job %s failed", job.id, exc_info=True)


def _persist(job: Job, final: bool = False) -> None:
    """把任务元数据写进 work/{id}/job.json。

    调用方可持有 ``_lock``（RLock 可重入）；未持有时这里也会取得同一把锁。
    快照与写盘在临界区内完成，且已从 ``_jobs`` 删除的旧对象不能再把目录
    重建出来。``final`` 决定写正式 segments 还是转录检查点。
    """
    with _lock:
        current = _jobs.get(job.id)
        if current is not None and current is not job:
            return
        # 已删除的注册对象不能借底层 persist 复活目录；未注册的独立 Job
        # （单元测试/迁移工具）仍允许显式写自己的 job.json。
        if current is None and getattr(job, "_registered_once", False):
            return
        d = job.to_dict(with_segments=False)
        if final:
            d["segments"] = job.segments
        else:
            d["segments"] = job.ckpt_segments
        d["offset"] = job.ckpt_offset
        _write_job_json(job, d)


def persist_meta(job: Job) -> None:
    """只改任务元数据（例如字幕偏移）时落盘。

    字幕按当前状态写：转录中写检查点，其余状态写正式结果。
    与状态迁移/写回/删除共用同一临界区，避免旧快照后写回退新字幕。
    """
    with _lock:
        current = _jobs.get(job.id)
        if current is not None and current is not job:
            return
        # 已删除的注册对象不能借底层 persist 复活目录；未注册的独立 Job
        # （单元测试/迁移工具）仍允许显式写自己的 job.json。
        if current is None and getattr(job, "_registered_once", False):
            return
        d = job.to_dict(with_segments=False)
        d["segments"] = job.display_segments()
        d["offset"] = job.ckpt_offset
        _write_job_json(job, d)


def job_snapshot(job_id: str) -> dict:
    """API 详情的一致快照，避免序列化期间读到变化中的 lists。"""
    import copy

    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            raise KeyError(job_id)
        data = job.to_dict()
        data["segments"] = copy.deepcopy(data.get("segments", []))
        return data


def playback_snapshot(job_id: str) -> tuple[Job, list[dict]]:
    """外部播放器读取状态时的一致字幕快照；Job 字段仅作只读用途。"""
    import copy

    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            raise KeyError(job_id)
        return job, copy.deepcopy(job.display_segments())


def export_segments(job_id: str, requested=None) -> list[dict]:
    """取得导出/保存用的独立字幕快照，绝不先改写运行中任务。

    ``requested`` 是 API 已规范化的 dict 列表；显式空列表必须拒绝。
    深拷贝避免响应渲染期间 worker 的流式回调原地修改同一批 dict。
    """
    import copy

    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            raise KeyError(job_id)
        if requested is not None:
            if not requested:
                raise ValueError("还没有字幕内容")
            return copy.deepcopy(requested)
        segments = job.display_segments()
        if not segments:
            raise ValueError("还没有字幕内容")
        return copy.deepcopy(segments)


def update_meta(job_id: str, **changes) -> Job:
    """在状态锁内修改白名单元数据并写一致快照。"""
    with _lock:
        job = _jobs.get(job_id)
        if job is None:
            raise KeyError(job_id)
        for key, value in changes.items():
            if key not in {"sub_offset", "save_kind", "save_fmt", "auto_save"}:
                raise ValueError(f"不支持的元数据字段：{key}")
            setattr(job, key, value)
        persist_meta(job)
        return job


def _sweep_work_dir() -> None:
    """work 目录保留 PERSIST_DAYS 天，过期整目录清理（含历史 job.json 与遗留音频）。

    判据是**目录里最新文件的 mtime**，不是目录本身的 mtime：
    改写一个已存在的 job.json 不会更新父目录的 mtime，按目录算会把
    「建了很久、但昨天还在调偏移/刚翻完」的任务误删。
    """
    cutoff = time.time() - PERSIST_DAYS * 86400
    try:
        names = os.listdir(WORK_DIR)
    except OSError:
        return
    for name in names:
        d = os.path.join(WORK_DIR, name)
        if not os.path.isdir(d):
            continue
        # work/ 下还有 recordings、样式/模型设置等共享数据。只清理本模块建立的
        # 任务目录：合法任务 id（12 位十六进制）或至少含 job.json 的目录。
        # 其他未知目录即使很旧也绝不整棵删除。
        is_task_id = len(name) == 12 and all(c in "0123456789abcdef" for c in name.lower())
        has_job_json = os.path.isfile(os.path.join(d, "job.json"))
        if name == "recordings" or not (is_task_id or has_job_json):
            log.info("skip non-task work dir during sweep: %s", name)
            continue
        try:
            newest = max(
                (os.path.getmtime(os.path.join(d, f)) for f in os.listdir(d)),
                default=os.path.getmtime(d),
            )
        except OSError:
            continue
        if newest < cutoff:
            shutil.rmtree(d, ignore_errors=True)
            log.info("swept old work dir: %s", name)


def load_persisted_jobs() -> None:
    """服务启动时恢复 work/ 里的任务：历史回列表，在跑的标记为可续跑。"""
    _sweep_work_dir()
    try:
        names = os.listdir(WORK_DIR)
    except Exception:  # noqa: BLE001
        return
    for name in names:
        jp = os.path.join(WORK_DIR, name, "job.json")
        if not os.path.isfile(jp):
            continue
        try:
            with open(jp, encoding="utf-8") as f:
                data = json.load(f)
        except Exception:  # noqa: BLE001
            log.warning("skip corrupt job.json: %s", jp)
            continue
        status = data.get("status", "pending")
        if status in ("pending", "running"):
            status, stage = "interrupted", "上次运行中断 · 可从断点继续"
        elif status == "translating":
            status, stage = "transcribed", "上次翻译中断 · 请重新提交翻译"
        else:
            stage = data.get("stage", "")
        job = Job(
            id=data["id"], source_name=data.get("source_name", "未知"),
            source_path=data.get("source_path", ""), language=data.get("language"),
            asr_engine=data.get("asr_engine", "qwen3"),
            auto_save=data.get("auto_save", True),
            save_kind=data.get("save_kind", "bilingual"),
            save_fmt=data.get("save_fmt", "ass"),
            target_lang=data.get("target_lang", "zh"),
            is_upload=data.get("is_upload", False),
        )
        job.created = data.get("created", time.time())
        job.phase_started = data.get("phase_started", 0.0)
        job.duration = data.get("duration", 0.0)
        job.elapsed = data.get("elapsed", 0.0)
        job.elapsed_mt = data.get("elapsed_mt", 0.0)
        job.device = data.get("device", "")
        job.saved_path = data.get("saved_path")
        job.sub_offset = float(data.get("sub_offset") or 0.0)
        job.status = status
        job.stage = stage
        job.phase = data.get("phase", "transcribe")
        # 进度也要还原：中断的任务本来就在半路上，界面不该显示 0%
        job.progress = float(data.get("progress") or 0.0)
        segs = data.get("segments") or []
        # 转录阶段被取消/中断/失败 = 可续跑。
        # 以前漏了这些分支：重启后 segments / 断点 / 进度全空，但 resumable 还是 true，
        # 点「继续转录」其实从 0 重跑整部片子。
        if status in ("interrupted", "cancelled", "error") and job.phase == "transcribe":
            job.ckpt_segments = list(segs)
            ckpt_offset = float(data.get("offset") or 0.0)
            if not ckpt_offset and segs:
                # 老版本 job.json 的 final 分支没写 offset：拿最后一条的结束时间兜底。
                # 不给兜底的话续跑会从 0 重来，再把已有前缀叠一遍（字幕重复）。
                ckpt_offset = max(float(s.get("end") or 0.0) for s in segs)
            job.ckpt_offset = ckpt_offset
            job.segments = list(segs)
        elif status in ("transcribed", "done", "cancelled", "error"):
            # 翻译阶段取消/失败：字幕是完整的，重新提交翻译即可。
            # 注意上面的 transcribe 分支优先，转录失败不会被误当成翻译重试。
            job.segments = segs
        job.error = data.get("error")
        job._registered_once = True
        with _lock:
            _jobs[job.id] = job
        log.info("restored job %s (%s) from disk", job.id, status)


load_persisted_jobs()


def _probe_duration(path: str) -> float:
    """时长（秒），先问音频流、再退回整个容器。

    有些 mkv 不给音频流写 duration 标签，ffprobe 回的是字面量 `N/A` 而不是
    空行——拿第一行直接 float 会抛 ValueError 被 except 吞掉，整个函数返回
    0.0，后面「问容器时长」这一级永远走不到，进度百分比一直是 0。
    """
    need_tool(FFPROBE, "ffprobe")

    def ask(args: list[str]) -> float:
        try:
            cflags = 0x08000000 if os.name == "nt" else 0  # CREATE_NO_WINDOW
            out = subprocess.run([FFPROBE, *args], capture_output=True, text=True,
                                 timeout=60, creationflags=cflags).stdout.strip().splitlines()
            v = out[0].strip() if out else ""
            return float(v) if v and v != "N/A" else 0.0
        except Exception:
            return 0.0

    return ask(["-v", "error", "-select_streams", "a:0", "-show_entries",
                "stream=duration", "-of", "default=nw=1:nk=1", path]) or \
        ask(["-v", "error", "-show_entries", "format=duration",
             "-of", "default=nw=1:nk=1", path])


def _extract_audio(src: str, dst: str) -> None:
    need_tool(FFMPEG, "ffmpeg")
    cmd = [FFMPEG, "-y", "-i", src, "-vn", "-ac", "1", "-ar", "16000",
           "-acodec", "pcm_s16le", dst]
    cflags = 0x08000000 if os.name == "nt" else 0
    proc = subprocess.run(cmd, capture_output=True, text=True, creationflags=cflags)
    if proc.returncode != 0 or not os.path.exists(dst) or os.path.getsize(dst) < 1024:
        raise RuntimeError(f"音频抽取失败: {proc.stderr[-400:]}")


def media_file(job: Job) -> str:
    """本机播放器要播放的文件；旧任务已有代理 MP4 时继续兼容使用。"""
    proxy = proxy_path(job)
    if os.path.exists(proxy):
        return proxy
    return job.source_path


def proxy_path(job: Job) -> str:
    return os.path.join(WORK_DIR, job.id, "proxy.mp4")


def save_subtitle(job: Job, kind: str | None = None, fmt: str | None = None,
                  skip_if_exists: bool = False) -> str:
    """把字幕写到源文件所在目录（上传文件则写进下载目录），旧文件先备份 .bak。

    文件名与视频同名（{stem}.ass/.srt），PotPlayer 打开同目录视频会自动加载；
    内容里是哪种（原文/译文/双语）由 kind 决定，不体现在文件名上。
    skip_if_exists=True 时目标已有字幕则直接跳过（返回空串）——
    转录阶段的无译文原文版不该把上一次的成品双语顶掉。
    """
    from .subtitles import FORMAT_META, build_subtitle

    kind = kind if kind in ("source", "target", "bilingual") else job.save_kind
    fmt = fmt or job.save_fmt
    if fmt not in FORMAT_META:
        fmt = "ass"
    ext, _media, bom = FORMAT_META[fmt]
    if job.is_upload:
        out_dir = os.path.join(os.path.expanduser("~"), "Downloads")
    else:
        out_dir = os.path.dirname(os.path.abspath(job.source_path))
    os.makedirs(out_dir, exist_ok=True)

    stem = os.path.splitext(job.source_name)[0]
    content = build_subtitle(job.segments, mode=kind, fmt=fmt)
    path = os.path.join(out_dir, f"{stem}.{ext}")

    if os.path.exists(path) and skip_if_exists:
        log.info("字幕已存在，跳过本次覆盖: %s", path)
        return ""
    if os.path.exists(path):
        # 已存在就先备份一份，避免误删用户原来的字幕
        try:
            os.replace(path, path + ".bak")
        except Exception as e:  # noqa: BLE001
            log.warning("备份旧字幕失败: %s", e)

    # BOM 跟着格式走（见 subtitles.FORMAT_META）：ASS/SRT 要，其余不要
    with open(path, "w", encoding="utf-8-sig" if bom else "utf-8") as f:
        f.write(content)
    log.info("subtitle saved -> %s (%s/%s)", path, kind, ext)
    return path


def _run_is_current(job: Job, run_id: int) -> bool:
    with _lock:
        return job.run_id == run_id


_UNSET = object()


def _commit_run_terminal(
    job: Job,
    run_id: int,
    *,
    status: str,
    stage: str,
    final: bool,
    error=_UNSET,
    segments=_UNSET,
    ckpt_segments=_UNSET,
    ckpt_offset=_UNSET,
    elapsed=_UNSET,
    elapsed_mt=_UNSET,
) -> bool:
    """原子发布本轮终态并写首份终态快照。

    旧实现先在锁外把 status 改成 cancelled/error，再落盘；重提可在两步之间
    插入，随后被旧 worker 的旧快照覆盖。这里在同一临界区内复核 run_id、修改
    状态并生成快照，重提/续跑会排在其后。返回 False 表示 run 已被取代。
    """
    with _lock:
        if job.run_id != run_id:
            return False
        job.status = status
        job.stage = stage
        if error is not _UNSET:
            job.error = error
        if segments is not _UNSET:
            job.segments = segments
        if ckpt_segments is not _UNSET:
            job.ckpt_segments = ckpt_segments
        if ckpt_offset is not _UNSET:
            job.ckpt_offset = ckpt_offset
        if elapsed is not _UNSET:
            job.elapsed = elapsed
        if elapsed_mt is not _UNSET:
            job.elapsed_mt = elapsed_mt
        _persist(job, final=final)
    return True


def _run_transcribe(job: Job, resume: bool = False, run_id: int = 0):
    """① 转录：抽音轨 → 识别（带检查点/取消点）→ 卸载识别模型 →（可选）自动保存原文。"""
    from .asr_engine import get_engine, unload_all

    if not _run_is_current(job, run_id):
        return
    t0 = time.time()
    with _lock:
        if job.run_id != run_id:
            return
        if job.cancel_requested:
            job.status = "cancelled"
            job.stage = "转录已取消 · 可从断点继续"
            job.elapsed = time.time() - t0
            _persist(job, final=True)
            return
        job.status = "running"
        job.phase = "transcribe"
    try:
        job_dir = os.path.join(WORK_DIR, job.id)
        os.makedirs(job_dir, exist_ok=True)
        job.audio_path = os.path.join(job_dir, "audio16k.wav")

        job.stage = "读取时长"
        job.progress = 0.02
        if not job.duration:
            job.duration = _probe_duration(job.source_path)

        if not os.path.exists(job.audio_path):
            job.stage = "抽取音轨"
            job.progress = 0.06
            _extract_audio(job.source_path, job.audio_path)

        if job.cancel_requested:
            raise JobCancelled()

        job.stage = "加载识别模型"
        job.progress = 0.10
        engine = get_engine(job.asr_engine)

        def _stage(txt: str):
            job.stage = txt

        engine.load(on_stage=_stage)
        job.device = engine.device
        eng_label = getattr(engine, "label", None) or job.asr_engine

        if job.cancel_requested:
            raise JobCancelled()

        offset = job.ckpt_offset if resume else 0.0
        # 快照旧断点前缀：识别过程中 _on_segment 还会往 ckpt_segments 里追加新段落，
        # 最终结果必须用「旧前缀 + 引擎本次返回」拼，不能直接用累加器（会把新段落算两遍）
        prefix = list(job.ckpt_segments) if resume else []
        if resume and offset > 0:
            job.stage = f"从断点继续（{offset:.0f} 秒后）"
        job.progress = 0.15

        last_write = [0.0]

        def _asr_progress(frac: float):
            frac = max(0.0, min(1.0, frac or 0.0))
            with _lock:
                if job.run_id != run_id:
                    return
                job.progress = 0.15 + 0.72 * frac
                job.stage = f"语音识别 {int(frac * 100)}%（{eng_label}）"

        def _on_segment(seg: dict):
            # 检查点：追加段落并按节流落盘，进程被杀也能从这继续。
            # 与重提/续跑共用状态锁，旧 run 的最后一个回调不能追加到新断点。
            with _lock:
                if job.run_id != run_id:
                    return
                job.ckpt_segments.append({"start": seg["start"], "end": seg["end"],
                                          "text": seg["text"]})
                job.ckpt_offset = max(job.ckpt_offset, float(seg["end"]))
                now = time.time()
                if now - last_write[0] >= CKPT_INTERVAL_S:
                    last_write[0] = now
                    _persist(job)

        segs = engine.transcribe(
            job.audio_path,
            duration=job.duration or None,
            language=job.language or None,
            progress=_asr_progress,
            on_segment=_on_segment,
            should_cancel=lambda: job.cancel_requested or not _run_is_current(job, run_id),
            start_offset=offset,
        )
        if resume:
            segs = prefix + segs
        with _lock:
            if job.run_id != run_id:
                return
            job.segments = segs
            job.progress = 0.87
        log.info("job %s: %d segments on %s", job.id, len(segs), engine.device)

        # 转录阶段到此为止。串行档把识别模型卸掉、显存交还（翻译模型在 ② 提交时
        # 自己再加载，两边不同时在场）；并行档常驻——显存装得下，下一个任务
        # 不用再等一遍加载。
        from . import hardware

        if hardware.current()["keep_warm"]:
            job.stage = "识别模型常驻（显存够，不用卸载）"
        else:
            job.stage = "准备释放识别模型"
        job.progress = 0.93

        if not _run_is_current(job, run_id):
            return
        if job.auto_save and segs:
            with _lock:
                if job.run_id != run_id:
                    return
                job.stage = "保存原文字幕"
            try:
                # 无译文的原文版不覆盖磁盘上已有的字幕（很可能是上一次的成品双语），
                # 只在第一次跑这个视频时落一份；译好的双语版翻译完成时会来替换
                saved = save_subtitle(job, kind="source", skip_if_exists=True)
                job.saved_path = saved or None
            except Exception as e:  # noqa: BLE001
                log.warning("自动保存原文字幕失败: %s", e)

        # 卸载模型/释放音频可能耗时数秒（taskkill 最长 10 秒），不能持状态锁做，
        # 否则 /api/jobs、/state 轮询会被卡住。此时 status 仍是 running，
        # 提交/续跑/删除都会因活动状态被拒绝，不会插入新一轮。
        if not _run_is_current(job, run_id):
            return
        if not hardware.current()["keep_warm"]:
            try:
                unload_all()
            except Exception:  # noqa: BLE001
                pass
        _cleanup_audio(job)
        _persist(job, final=True)  # 先保存进度；最终状态由下面的原子提交发布
        committed = _commit_run_terminal(
            job, run_id, status="transcribed",
            stage="转录完成 · 原文已保存" if job.saved_path else "转录完成 · 可提交翻译",
            final=True, ckpt_segments=[], ckpt_offset=0.0,
            elapsed=time.time() - t0,
        )
        if not committed:
            return
    except JobCancelled:
        with _lock:
            if job.run_id != run_id:
                return
        try:
            unload_all()
        except Exception:  # noqa: BLE001
            pass
        if not _commit_run_terminal(
            job, run_id, status="cancelled",
            stage="转录已取消 · 可从断点继续", final=True,
            segments=list(job.ckpt_segments), elapsed=time.time() - t0,
        ):
            return
        log.info("job %s transcribe cancelled at %.1fs", job.id, job.ckpt_offset)
        return
    except Exception as e:
        with _lock:
            if job.run_id != run_id:
                return
        log.exception("job %s transcribe failed", job.id)
        try:
            unload_all()
        except Exception:  # noqa: BLE001
            pass
        if not _commit_run_terminal(
            job, run_id, status="error", stage="转录失败", final=True,
            error=str(e), segments=list(job.ckpt_segments),
            elapsed=time.time() - t0,
        ):
            return
        return


def _run_translate(job: Job, run_id: int = 0):
    """② 翻译：拉起 llama-server → 逐批翻译 →（可选）自动保存 → 卸载翻译模型。"""
    from .translator import get_server, translate_lines

    t0 = time.time()
    with _lock:
        if job.run_id != run_id:
            return
        if job.cancel_requested:
            job.status = "cancelled"
            job.stage = "翻译已取消 · 可重新提交翻译"
            job.elapsed_mt = time.time() - t0
            _persist(job, final=True)
            return
    try:
        if not job.segments:
            raise RuntimeError("没有可翻译的字幕条目")
        job.phase = "translate"
        # 这里的模型名跟着「模型」面板里的选择走：写死型号会让人以为切换没生效
        job.stage = f"启动翻译服务（{_mt_stage_name()}，约 10 秒）"
        job.progress = 0.05

        def on_progress(done: int, total: int, partial=None):
            with _lock:
                if job.run_id != run_id:
                    raise JobCancelled()
                if job.cancel_requested:
                    raise JobCancelled()
                frac = done / max(1, total)
                job.progress = 0.10 + 0.88 * frac
                job.stage = f"翻译字幕 {done}/{total}（{int(frac * 100)}%）"
                # 流式上屏：每批翻完立即写进任务数据，前端轮询即可边翻边看
                if partial:
                    for i, tr in enumerate(partial):
                        if i < len(job.segments) and tr and job.segments[i].get("translation") != tr:
                            job.segments[i]["translation"] = tr

        # 术语表就近读：视频同目录的 *.glossary.tsv / subplayer.glossary.tsv
        from .glossary import load as load_glossary
        gloss = load_glossary(job.source_path)
        if gloss:
            job.stage = f"翻译字幕（术语表 {len(gloss)} 条）"
        translations = translate_lines(
            [s["text"] for s in job.segments], tgt=job.target_lang,
            progress=on_progress, glossary=gloss,
        )
        for s, tr in zip(job.segments, translations):
            s["translation"] = tr

        job.progress = 1.0
        if job.auto_save and job.segments:
            job.stage = "保存字幕"
            try:
                job.saved_path = save_subtitle(job)
            except Exception as e:  # noqa: BLE001
                log.warning("自动保存字幕失败: %s", e)
        terminal = ("done", "完成 · 字幕已保存" if job.saved_path else "完成", None)
    except JobCancelled:
        terminal = ("cancelled", "翻译已取消 · 可重新提交翻译", None)
        log.info("job %s translate cancelled", job.id)
    except Exception as e:
        log.exception("job %s translate failed", job.id)
        terminal = ("error", "翻译失败", str(e))

    # 任务仍处于 translating 时清理服务，新 run 无法在清理期间启动。
    # 随后一次临界区同时复核 run_id、发布终态、最终耗时并落盘，避免旧快照
    # 在重提之后覆盖新状态。
    from . import hardware

    if not hardware.current()["keep_warm"]:
        try:
            get_server().stop()
        except Exception:  # noqa: BLE001
            pass
    _status, _stage, _error = terminal
    _commit_run_terminal(
        job, run_id, status=_status, stage=_stage, final=True,
        elapsed_mt=time.time() - t0,
        **({"error": _error} if _error is not None else {}),
    )


def _cleanup_audio(job: Job) -> None:
    """抽出来的 16k 音轨用完即删（job.json 留着供历史恢复）。"""
    try:
        if job.audio_path and os.path.exists(job.audio_path):
            os.remove(job.audio_path)
    except Exception:  # noqa: BLE001
        pass
