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
import re
import shutil
import subprocess
import threading
import time
import uuid
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field

from .errors import JobCancelled

log = logging.getLogger("subtrans.jobs")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORK_DIR = os.path.join(ROOT, "work")
os.makedirs(WORK_DIR, exist_ok=True)

CKPT_INTERVAL_S = 3.0     # 转录检查点写入间隔
PERSIST_DAYS = 7          # work 目录保留天数，过期启动时清理


def _exe(name: str, candidates: list[str]) -> str:
    if os.path.isabs(name) and os.path.exists(name):
        return name
    for c in candidates:
        if c and os.path.exists(c):
            return c
    return name


FFMPEG = _exe(os.environ.get("FFMPEG_BIN") or shutil.which("ffmpeg") or "ffmpeg",
              [r"C:\ffmpeg-master-latest-win64-gpl\bin\ffmpeg.exe"])
FFPROBE = _exe(os.environ.get("FFPROBE_BIN") or shutil.which("ffprobe") or "ffprobe",
               [r"C:\ffmpeg-master-latest-win64-gpl\bin\ffprobe.exe"])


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
    # 字幕整体偏移（秒）：ASR 时间轴按字数比例分配，会有系统性早晚，
    # 播放时用滑杆校正，这里只存最终值
    sub_offset: float = 0.0
    # 浏览器播不了的封装（MKV/AVI）转一份 MP4 代理的状态
    proxy_status: str = ""      # "" | running | done | error
    proxy_progress: float = 0.0
    proxy_mode: str = ""        # copy（只换封装）| h264（重编码）
    proxy_error: str = ""
    # 转录检查点（只在转录进行中/中断态有值，不进 to_dict）
    ckpt_segments: list = field(default_factory=list)
    ckpt_offset: float = 0.0
    # ---- 播放联动（纯内存态：不进 to_dict，也不落盘）----
    # 各播放源上报的播放位置：{"player": {...}, "web": {...}}
    playback: dict = field(default_factory=dict)
    # 跳句指令：网页端点行时写进来，外部播放器轮询到就跳
    seek_seq: int = 0
    seek_time: float = -1.0
    seek_ack: int = 0
    seek_at: float = 0.0          # 指令下达时刻：过期的指令播放器不该执行
    seek_ack_at: float = 0.0     # 播放器已执行的指令时刻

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
            "resumable": self.phase == "transcribe" and self.status in ("interrupted", "cancelled"),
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
            "proxy_status": self.proxy_status,
            "proxy_progress": round(self.proxy_progress, 3),
            "proxy_mode": self.proxy_mode,
            "proxy_error": self.proxy_error,
        }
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
_lock = threading.Lock()
# 单 worker：转录和翻译天然串行，显存不需要考虑并发抢占
_executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="job")


def list_jobs() -> list[dict]:
    with _lock:
        items = sorted(_jobs.values(), key=lambda j: j.created, reverse=True)
    return [j.to_dict(with_segments=False) for j in items]


def get_job(job_id: str) -> Job | None:
    with _lock:
        return _jobs.get(job_id)


def _norm_fmt(fmt: str | None) -> str:
    """把外部传来的格式名收敛到受支持的那几个，认不出的回落 ASS。

    存进 Job 的值会一路用到「存到视频同目录」，所以这里就得挡住乱码格式，
    不能等到写文件时才发现扩展名不认识。
    """
    from .subtitles import FORMAT_META

    return fmt if fmt in FORMAT_META else "ass"


def submit(source_path: str, source_name: str | None = None, language: str | None = None,
           asr_engine: str = "qwen3", auto_save: bool = True,
           save_fmt: str = "ass", is_upload: bool = False) -> Job:
    """提交 ① 转录任务。"""
    job = Job(
        id=uuid.uuid4().hex[:12],
        source_name=source_name or os.path.basename(source_path),
        source_path=source_path,
        language=language or None,
        asr_engine=(asr_engine or "qwen3").lower(),
        auto_save=auto_save,
        save_fmt=_norm_fmt(save_fmt),
        is_upload=is_upload,
    )
    job.phase_started = time.time()
    with _lock:
        _jobs[job.id] = job
    _persist(job)
    _executor.submit(_run_transcribe, job)
    return job


def submit_translate(job_id: str, segments: list | None = None, target_lang: str = "zh",
                     auto_save: bool = True, save_kind: str = "bilingual",
                     save_fmt: str = "ass") -> Job:
    """把（可能人工改过的）字幕提交回 ② 翻译阶段。"""
    job = get_job(job_id)
    if job is None:
        raise KeyError(job_id)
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
    _persist(job, final=True)
    _executor.submit(_run_translate, job)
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
    job = get_job(job_id)
    if job is None:
        raise KeyError(job_id)
    if job.status in ("pending", "running", "translating"):
        raise ValueError(f"任务正在执行（{job.stage}），等这一段跑完再改")
    if total is not None and total != len(job.segments):
        raise ValueError(f"字幕已变化（{total} → {len(job.segments)} 句），请重新载入")
    job.segments = segments
    # 转录被取消/中断的任务还留着续跑点：校对过的前缀要同步进检查点，
    # 否则点「继续转录」会把改过的句子丢掉；续跑位置也不能被打回 0。
    if job.phase == "transcribe" and job.status in ("cancelled", "interrupted") and segments:
        job.ckpt_segments = list(segments)
        tail = float(segments[-1].get("end") or 0.0)
        job.ckpt_offset = max(job.ckpt_offset, tail)
    _persist(job, final=True)
    return job


def request_cancel(job_id: str) -> None:
    """请求取消：真正的退出点在识别/翻译循环的检查点上。"""
    job = get_job(job_id)
    if job is None:
        raise KeyError(job_id)
    job.cancel_requested = True
    if job.status == "pending":
        job.stage = "取消中…"


def resume_job(job_id: str) -> Job:
    """从断点继续转录（只对转录阶段被取消/中断的任务有意义）。"""
    job = get_job(job_id)
    if job is None:
        raise KeyError(job_id)
    if job.phase != "transcribe" or job.status not in ("interrupted", "cancelled"):
        raise ValueError("该任务不需要继续转录")
    job.cancel_requested = False  # 上次取消的标志必须清掉，否则任务一进来又把自己取消
    job.status = "running"
    job.stage = "从断点继续转录…"
    job.progress = 0.0
    job.error = None
    _persist(job)
    _executor.submit(_run_transcribe, job, True)
    return job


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

    final=True 写入正式 segments（阶段完成/提交翻译时），
    否则写检查点（ckpt_segments + ckpt_offset，转录进行中/中断态）。

    ``offset`` **两种情况都要写**：取消时收尾走的是 final 分支，
    以前只在检查点分支写，结果 job.json 里没有续跑点——重启后只能从 0 重跑，
    还会把旧前缀叠在新结果前面（字幕重复）。
    """
    d = job.to_dict(with_segments=False)
    if final:
        d["segments"] = job.segments
    else:
        d["segments"] = job.ckpt_segments
    d["offset"] = job.ckpt_offset
    _write_job_json(job, d)


def persist_meta(job: Job) -> None:
    """只改元数据（字幕偏移、代理状态）时落盘。

    字幕按当前状态写：转录中写检查点，其余状态写正式结果——
    绝不能拿空的检查点去覆盖已经存好的成品字幕。
    """
    d = job.to_dict(with_segments=False)
    d["segments"] = job.display_segments()
    d["offset"] = job.ckpt_offset
    _write_job_json(job, d)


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
        # 代理转换是临时活：服务重启后上一轮多半没转完，让用户重新触发
        job.proxy_status = ""
        job.proxy_progress = 0.0
        job.status = status
        job.stage = stage
        job.phase = data.get("phase", "transcribe")
        # 进度也要还原：中断的任务本来就在半路上，界面不该显示 0%
        job.progress = float(data.get("progress") or 0.0)
        segs = data.get("segments") or []
        # 转录阶段被取消 = 可续跑（和 interrupted 同等对待）。
        # 以前漏了这一支：重启后 segments / 断点 / 进度全空，但 resumable 还是 true，
        # 点「继续转录」其实从 0 重跑整部片子。
        if status in ("interrupted", "cancelled") and job.phase == "transcribe":
            job.ckpt_segments = list(segs)
            ckpt_offset = float(data.get("offset") or 0.0)
            if not ckpt_offset and segs:
                # 老版本 job.json 的 final 分支没写 offset：拿最后一条的结束时间兜底。
                # 不给兜底的话续跑会从 0 重来，再把已有前缀叠一遍（字幕重复）。
                ckpt_offset = max(float(s.get("end") or 0.0) for s in segs)
            job.ckpt_offset = ckpt_offset
            job.segments = list(segs)
        elif status in ("transcribed", "done", "cancelled"):
            # 翻译阶段取消：字幕是完整的，重新提交翻译即可
            job.segments = segs
        with _lock:
            _jobs[job.id] = job
        log.info("restored job %s (%s) from disk", job.id, status)


load_persisted_jobs()


def _probe_duration(path: str) -> float:
    try:
        out = subprocess.run(
            [FFPROBE, "-v", "error", "-select_streams", "a:0",
             "-show_entries", "stream=duration", "-of", "default=nw=1:nk=1", path],
            capture_output=True, text=True, timeout=60,
        ).stdout.strip().splitlines()
        if out:
            return float(out[0])
        out = subprocess.run(
            [FFPROBE, "-v", "error", "-show_entries", "format=duration",
             "-of", "default=nw=1:nk=1", path],
            capture_output=True, text=True, timeout=60,
        ).stdout.strip()
        return float(out) if out else 0.0
    except Exception:
        return 0.0


def _extract_audio(src: str, dst: str) -> None:
    cmd = [FFMPEG, "-y", "-i", src, "-vn", "-ac", "1", "-ar", "16000",
           "-acodec", "pcm_s16le", dst]
    cflags = 0x08000000 if os.name == "nt" else 0
    proc = subprocess.run(cmd, capture_output=True, text=True, creationflags=cflags)
    if proc.returncode != 0 or not os.path.exists(dst) or os.path.getsize(dst) < 1024:
        raise RuntimeError(f"音频抽取失败: {proc.stderr[-400:]}")


def media_file(job: Job) -> str:
    """播放器要流式播放的文件。

    有 MP4 代理就优先用它——Chromium 播不了 MKV/AVI，
    代理是「浏览器能播的那一份」。
    """
    proxy = proxy_path(job)
    if os.path.exists(proxy):
        return proxy
    return job.source_path


def proxy_path(job: Job) -> str:
    return os.path.join(WORK_DIR, job.id, "proxy.mp4")


def start_proxy(job: Job) -> None:
    """后台把源文件转成浏览器能播的 MP4。

    先试「只换封装不重编码」（快，磁盘 IO 级别），失败再退回重编码（慢）。
    港片十有八九是 MKV，不转的话播放器里就是一片黑。
    """
    if job.proxy_status == "running":
        return
    if job.proxy_status == "done" and os.path.exists(proxy_path(job)):
        return          # 已经有能用的代理了，别重复转
    job.proxy_status = "running"
    job.proxy_progress = 0.0
    job.proxy_mode = ""
    job.proxy_error = ""
    persist_meta(job)
    threading.Thread(target=_run_proxy, args=(job,), daemon=True).start()


def _ffmpeg_run(job: Job, args: list[str], dst: str) -> tuple[bool, str, str]:
    """跑一次 ffmpeg，边跑边报进度。返回 (成功?, 错误说明, ffmpeg 模式)。"""
    cmd = [FFMPEG, "-y", "-i", job.source_path] + args + [dst]
    flags = 0x08000000 if os.name == "nt" else 0   # CREATE_NO_WINDOW
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                            creationflags=flags, text=True, encoding="utf-8",
                            errors="replace")
    try:
        from .translator import set_low_priority
        set_low_priority(proc)
    except Exception:  # noqa: BLE001
        pass
    tail = ""
    for line in proc.stderr:
        tail = line.strip()
        m = re.search(r"time=(\d+):(\d+):(\d+)", tail)
        if m and job.duration:
            t = int(m.group(1)) * 3600 + int(m.group(2)) * 60 + int(m.group(3))
            job.proxy_progress = max(0.0, min(1.0, t / max(1.0, job.duration)))
    proc.wait()
    ok = (proc.returncode == 0 and os.path.exists(dst)
          and os.path.getsize(dst) > 1024)
    return ok, tail[-300:]


def _run_proxy(job: Job) -> None:
    dst = proxy_path(job)
    try:
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        if os.path.exists(dst):
            os.remove(dst)
        # 第一步：只换封装，不重编码。H.264/AAC 的 MKV 基本都能秒转。
        ok, err = _ffmpeg_run(job, ["-c", "copy", "-movflags", "+faststart"], dst)
        mode = "copy"
        if not ok:
            # 第二步：封装不兼容（AVI 之类）只能重编码，慢但能用
            job.proxy_progress = 0.0
            ok, err = _ffmpeg_run(job, [
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "23",
                "-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart",
            ], dst)
            mode = "h264"
        if ok:
            job.proxy_status = "done"
            job.proxy_mode = mode
            job.proxy_progress = 1.0
            log.info("proxy ready for job %s (%s) -> %s", job.id, mode, dst)
        else:
            job.proxy_status = "error"
            job.proxy_error = err or "ffmpeg 转码失败"
            # 半截文件留在那儿会被当成可用代理（media_file 会优先用它），必须清掉
            if os.path.exists(dst):
                try:
                    os.remove(dst)
                except OSError:
                    pass
            log.warning("proxy failed for job %s: %s", job.id, err)
    except Exception as e:  # noqa: BLE001
        job.proxy_status = "error"
        job.proxy_error = str(e)
        log.exception("proxy build failed for job %s", job.id)
    finally:
        persist_meta(job)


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


def _run_transcribe(job: Job, resume: bool = False):
    """① 转录：抽音轨 → 识别（带检查点/取消点）→ 卸载识别模型 →（可选）自动保存原文。"""
    from .asr_engine import get_engine, unload_all

    t0 = time.time()
    if job.cancel_requested:
        job.status = "cancelled"
        job.stage = "转录已取消 · 可从断点继续"
        _persist(job)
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
            job.progress = 0.15 + 0.72 * frac
            job.stage = f"语音识别 {int(frac * 100)}%（{eng_label}）"

        def _on_segment(seg: dict):
            # 检查点：追加段落并按节流落盘，进程被杀也能从这继续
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
            should_cancel=lambda: job.cancel_requested,
            start_offset=offset,
        )
        if resume:
            segs = prefix + segs
        job.segments = segs
        job.progress = 0.87
        log.info("job %s: %d segments on %s", job.id, len(segs), engine.device)

        # 转录阶段到此为止：识别模型全部卸载，显存/内存交还。
        # 翻译模型在 ② 提交时自己再加载，两边不同时在场。
        job.stage = "卸载识别模型"
        unload_all()
        job.progress = 0.93

        if job.auto_save and segs:
            job.stage = "保存原文字幕"
            try:
                # 无译文的原文版不覆盖磁盘上已有的字幕（很可能是上一次的成品双语），
                # 只在第一次跑这个视频时落一份；译好的双语版翻译完成时会来替换
                saved = save_subtitle(job, kind="source", skip_if_exists=True)
                job.saved_path = saved or None
            except Exception as e:  # noqa: BLE001
                log.warning("自动保存原文字幕失败: %s", e)

        job.progress = 1.0
        job.status = "transcribed"
        job.stage = "转录完成 · 原文已保存" if job.saved_path else "转录完成 · 可提交翻译"
        job.ckpt_segments = []
        job.ckpt_offset = 0.0
        _persist(job, final=True)
    except JobCancelled:
        # 断点已由检查点写好，再补一次确保最新；已识别部分同步给界面；音频留着供续跑
        job.status = "cancelled"
        job.stage = "转录已取消 · 可从断点继续"
        job.segments = list(job.ckpt_segments)
        _persist(job)
        try:
            unload_all()
        except Exception:  # noqa: BLE001
            pass
        log.info("job %s transcribe cancelled at %.1fs", job.id, job.ckpt_offset)
    except Exception as e:
        log.exception("job %s transcribe failed", job.id)
        job.status = "error"
        job.error = str(e)
        job.stage = "转录失败"
        job.segments = list(job.ckpt_segments)  # 出错也保住已识别的部分
        _persist(job)
        try:
            unload_all()
        except Exception:  # noqa: BLE001
            pass
    finally:
        job.elapsed = time.time() - t0
        # 补写最终耗时：此前落盘发生在 finally 之前，档案里的耗时是过期快照
        if job.status in ("transcribed", "cancelled", "error"):
            _persist(job, final=True)
        if job.status == "transcribed":
            _cleanup_audio(job)


def _run_translate(job: Job):
    """② 翻译：拉起 llama-server → 逐批翻译 →（可选）自动保存 → 卸载翻译模型。"""
    from .translator import get_server, translate_lines

    t0 = time.time()
    if job.cancel_requested:
        job.status = "cancelled"
        job.stage = "翻译已取消 · 可重新提交翻译"
        _persist(job, final=True)
        return
    try:
        if not job.segments:
            raise RuntimeError("没有可翻译的字幕条目")
        job.phase = "translate"
        job.stage = "启动翻译服务（Hy-MT3-7B，约 8 秒）"
        job.progress = 0.05

        def on_progress(done: int, total: int, partial=None):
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

        translations = translate_lines(
            [s["text"] for s in job.segments], tgt=job.target_lang, progress=on_progress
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
        job.status = "done"
        job.stage = "完成 · 字幕已保存" if job.saved_path else "完成"
        _persist(job, final=True)
    except JobCancelled:
        job.status = "cancelled"
        job.stage = "翻译已取消 · 可重新提交翻译"
        _persist(job, final=True)
        log.info("job %s translate cancelled", job.id)
    except Exception as e:
        log.exception("job %s translate failed", job.id)
        job.status = "error"
        job.error = str(e)
        job.stage = "翻译失败"
        _persist(job, final=True)
    finally:
        job.elapsed_mt = time.time() - t0
        if job.status in ("done", "cancelled", "error"):
            _persist(job, final=True)   # 补写最终耗时（快照此前落后于 finally）
        # 翻译完/取消都卸载：常驻要吃掉 ~1.5G 工作集 / 7G 提交 + 5G 显存，下次再起（约 8 秒）
        try:
            get_server().stop()
        except Exception:  # noqa: BLE001
            pass


def _cleanup_audio(job: Job) -> None:
    """抽出来的 16k 音轨用完即删（job.json 留着供历史恢复）。"""
    try:
        if job.audio_path and os.path.exists(job.audio_path):
            os.remove(job.audio_path)
    except Exception:  # noqa: BLE001
        pass
