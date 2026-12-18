"""识别后端：Qwen3-ASR（llama.cpp 侧车服务，唯一引擎）。

模型不吐词级时间戳，所以统一走「silero VAD 切语音段 → 逐段识别 → 按标点分句」，
分段按 60 秒块流式跑，不把整段音频读进内存（长片两小时也就 450MB，不能一次性吃进来）。
VAD 用的是 faster-whisper 包里内置的 silero 模型（只取其 VAD，不做转录）。
"""
from __future__ import annotations

import base64
import io
import json
import logging
import math
import os
import queue
import re
import subprocess
import threading
import time
import urllib.error
import urllib.request
import wave

log = logging.getLogger("subplayer.asr_ext")


def _np():
    """numpy 惰性导入：只有真正跑转录时才加载，纯播放/浏览态的后端不必背着它。"""
    import numpy

    return numpy

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
VENDOR_LLAMA = os.path.join(ROOT, "vendor", "llama", "llama-server.exe")
# 权重不再写死在这里：`models.current()` 读 work/model_settings.json（界面上可切）。
# 现役默认还是日语优化微调版（minimalcorp/Qwen3-ASR-1.7B-JA，日 CER 8.2% vs 原版 11.5%），
# 原版权重留在 models/qwen3-asr/，在「模型」面板里点一下就切回去。
QWEN_PORT = int(os.environ.get("SUBT_ASR_PORT", "8091"))

# FunASR 侧车（modelscope/FunASR 的 llama.cpp 运行时）：命令行工具，没有常驻服务。
# 它自带 FSMN-VAD 和 SRT 输出，所以整条音轨一次跑完，不再由我们切窗口。
FUNASR_DIR = os.path.join(ROOT, "vendor", "funasr")
FUNASR_EXE = os.path.join(FUNASR_DIR, "llama-funasr-cli.exe")

# Cohere Transcribe 2（CrispASR 的 cohere_v2 后端，Vulkan 构建）：同样是按需装的命令行工具，
# 自带长音频切分和词级时间戳，整条音轨一次跑完。
CRISPASR_DIR = os.path.join(ROOT, "tools", "crispasr")
CRISPASR_EXE = os.path.join(
    CRISPASR_DIR, "vulkan", "crispasr-windows-x86_64-vulkan", "crispasr.exe"
)


def active_paths() -> tuple[str, str]:
    """当前识别权重的 (主权重, mmproj)。缺投影时第二项为空串。"""
    from . import models

    return models.asr_paths()

VAD_BLOCK_S = 60.0
SENT_RE = re.compile(r"(?<=[。．！？!?…])\s*")

# 源语言代码 → 英文全称。JA 微调版认「系统消息 + 英文语种名」的提示格式：
# 实测这种喂法能同时锚定语种并保住标点；塞在用户消息里的中文提示会让它丢标点。
_LANG_EN = {
    "ja": "Japanese", "en": "English", "zh": "Mandarin Chinese", "yue": "Cantonese",
    "ko": "Korean", "fr": "French", "de": "German", "es": "Spanish",
    "ru": "Russian", "pt": "Portuguese", "it": "Italian", "ar": "Arabic",
    "hi": "Hindi", "th": "Thai", "vi": "Vietnamese", "id": "Indonesian",
    "uk": "Ukrainian", "sv": "Swedish", "cs": "Czech", "el": "Greek",
    "he": "Hebrew", "hu": "Hungarian", "fi": "Finnish", "da": "Danish",
    "no": "Norwegian", "nl": "Dutch", "pl": "Polish", "tr": "Turkish",
}


def _lang_hint(language: str | None) -> str | None:
    """源语言 → 系统消息提示；自动检测(None)或未知代码不给提示。"""
    name = _LANG_EN.get((language or "").lower())
    if not name:
        return None
    return f"Language: {name}. Transcribe the audio verbatim in {name} with punctuation."


def _serving_model(port: int, timeout: float = 2.0) -> str:
    """侧车 /props 里报的权重文件名；读不到返回空串。

    只凭 /health 判断「服务在跑」是不够的：端口上那台可能是别的进程、甚至别的
    模型起的（后端重启、上次测试残留），不看权重名就会拿旧模型冒充新选择。
    """
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/props",
                                    timeout=timeout) as r:
            data = json.loads(r.read().decode("utf-8", "replace"))
    except Exception:  # noqa: BLE001
        return ""
    return os.path.basename(str(data.get("model_path") or ""))


def model_label() -> str:
    """按实际加载的模型文件名生成显示名——界面能看出跑的是哪个版本，
    换模型/回滚后无需改代码，标签自动跟随。"""
    base = os.path.basename(active_paths()[0])
    size = "0.6B" if "0.6B" in base else "1.7B"
    tag = "JA 日语优化" if "-JA-" in base else "原版"
    return f"Qwen3-ASR {size}（{tag}）"


def available() -> dict[str, bool]:
    """模型文件在不在，前端用它决定引擎是否可选。"""
    gguf, proj = active_paths()
    return {"qwen3": bool(gguf) and os.path.exists(gguf) and bool(proj) and os.path.exists(proj)}


# ---------- 共用：VAD 切段 ----------

def speech_segments(wav_path: str, sr: int = 16000, progress=None) -> list[tuple[float, float]]:
    """返回 [(start, end)]，按 60 秒块跑 silero VAD，块边界处断开的两段合并。"""
    np = _np()
    import soundfile as sf
    from faster_whisper.vad import VadOptions, get_speech_timestamps

    opts = VadOptions(threshold=0.35, neg_threshold=0.25,
                      min_speech_duration_ms=250, max_speech_duration_s=22.0,
                      min_silence_duration_ms=500, speech_pad_ms=180)
    total_frames = max(1, sf.info(wav_path).frames)
    segs: list[tuple[float, float]] = []
    block = int(VAD_BLOCK_S * sr)
    pos = 0
    with sf.SoundFile(wav_path) as f:
        while True:
            chunk = f.read(block, dtype="float32", always_2d=False)
            if chunk is None or len(chunk) == 0:
                break
            if getattr(chunk, "ndim", 1) > 1:
                chunk = chunk.mean(axis=1)
            ts = get_speech_timestamps(np.ascontiguousarray(chunk, dtype=np.float32),
                                       vad_options=opts, sampling_rate=sr)
            base = pos / sr
            for t in ts:
                segs.append((base + t["start"] / sr, base + t["end"] / sr))
            pos += len(chunk)
            if progress:
                progress(min(1.0, pos / total_frames))

    out: list[tuple[float, float]] = []
    for s, e in segs:
        if out and s - out[-1][1] < 0.4:      # 被块边界切断的同一句
            out[-1] = (out[-1][0], max(out[-1][1], e))
        else:
            out.append((s, e))
    return out


def read_slice(wav_path: str, start: float, end: float, sr: int = 16000) -> np.ndarray:
    np = _np()
    import soundfile as sf
    with sf.SoundFile(wav_path) as f:
        f.seek(int(start * sr))
        data = f.read(max(1, int((end - start) * sr)), dtype="float32", always_2d=False)
    if getattr(data, "ndim", 1) > 1:
        data = data.mean(axis=1)
    return np.ascontiguousarray(data, dtype=np.float32)


def to_wav_bytes(samples: np.ndarray, sr: int = 16000) -> bytes:
    np = _np()
    pcm = (np.clip(samples, -1.0, 1.0) * 32767).astype("<i2").tobytes()
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(sr)
        w.writeframes(pcm)
    return buf.getvalue()


def split_text(text: str) -> list[str]:
    text = (text or "").strip()
    if not text:
        return []
    parts = [p.strip() for p in SENT_RE.split(text) if p.strip()]
    return parts or [text]


def distribute(parts: list[str], start: float, end: float) -> list[dict]:
    """段内按字数比例分配时间，让一句台词不会霸占整段时长。"""
    if not parts:
        return []
    weights = [max(1, len(p)) for p in parts]
    total = sum(weights)
    out, t0 = [], start
    for p, w in zip(parts, weights):
        dur = (end - start) * w / total
        out.append({"start": round(t0, 2), "end": round(t0 + dur, 2), "text": p})
        t0 += dur
    return out


def speech_windows(wav_path: str, target: float = 20.0, max_gap: float = 2.5,
                   max_len: float = 32.0) -> list[tuple[float, float, list[tuple[float, float]]]]:
    """把相邻语音段拼成 20 秒左右的窗口：一次请求喂一段连续的对话。

    Qwen3-ASR 要 20-30 秒的上下文才稳，切成一两秒的小段反而既慢又容易听错。
    返回 [(窗口起, 窗口止, 窗口内的 VAD 段)]，VAD 段用来做时间对齐。
    """
    segs = speech_segments(wav_path)
    wins: list[list[tuple[float, float]]] = []
    cur: list[tuple[float, float]] = []
    for s, e in segs:
        if cur and ((e - cur[0][0] > target) or (s - cur[-1][1] > max_gap) or (e - cur[0][0] > max_len)):
            wins.append(cur)
            cur = []
        cur.append((s, e))
        if e - cur[0][0] >= target:
            wins.append(cur)
            cur = []
    if cur:
        wins.append(cur)
    return [(w[0][0], w[-1][1], w) for w in wins]


def distribute_on_speech(parts: list[str], segs: list[tuple[float, float]]) -> list[dict]:
    """按「语音时间轴」分配：静音不计入时长，句子落在真正有声音的位置。"""
    if not parts:
        return []
    pauses = [(e - s) for s, e in segs]
    total_speech = sum(pauses) or 0.05
    weights = [max(1, len(p)) for p in parts]
    wsum = sum(weights)

    def real_time(x: float) -> float:
        c = 0.0
        for s, e in segs:
            d = e - s
            if x <= c + d:
                return s + (x - c)
            c += d
        return segs[-1][1]

    out = []
    acc = 0.0
    for p, w in zip(parts, weights):
        a = acc / wsum * total_speech
        acc += w
        b = acc / wsum * total_speech
        st = real_time(a)
        en = real_time(b)
        if en - st < 0.2:
            en = min(st + 0.2, segs[-1][1])
        out.append({"start": round(st, 2), "end": round(en, 2), "text": p})
    return out


def _run_common(backend, wav_path: str, duration: float | None, progress,
                on_segment=None, should_cancel=None, start_offset: float = 0.0,
                language: str | None = None) -> list[dict]:
    from .textclean import (
        SUBTITLE_MAX_LINE,
        collapse_repeats,
        is_filler_noise,
        split_long_line,
        strip_sentence_periods,
    )

    wins = speech_windows(wav_path)
    dur = duration or (wins[-1][1] if wins else 0.0)
    out: list[dict] = []
    for ws, we, inner in wins:
        if should_cancel is not None and should_cancel():
            from .errors import JobCancelled
            raise JobCancelled()
        if we <= start_offset or ws < start_offset:
            # 断点续跑：offset 之前（以及骑跨 offset）的窗口已在检查点里，跳过防重复
            if progress and dur:
                progress(min(1.0, we / dur))
            continue
        text = None
        for attempt in range(3):
            try:
                text = backend.ask_segment(read_slice(wav_path, ws, we), language=language)
                break
            except Exception as exc:  # noqa: BLE001
                log.warning("window %.1f-%.1f attempt %d failed: %s", ws, we, attempt + 1, exc)
                time.sleep(1.5)
        if text is None:
            # 重试仍失败：跳过该窗口（字幕出现缺口），绝不静默吞掉整个任务
            log.warning("window %.1f-%.1f dropped after 3 retries", ws, we)
            if progress and dur:
                progress(min(1.0, we / dur))
            continue
        # 循环幻觉（呼吸声被复读成几百字）先折叠，再按句读切，超长的再硬切，
        # 否则一条 500 字的行能把翻译的 max_tokens 撑爆。
        # 切完再统一去掉句号（。．.）——断句靠句号做完了，字幕里不必显示它。
        parts: list[str] = []
        for p in split_text(collapse_repeats(text)):
            for q in split_long_line(p, SUBTITLE_MAX_LINE):
                q = strip_sentence_periods(q)
                if q:
                    parts.append(q)
        for seg in distribute_on_speech(parts, inner):
            if is_filler_noise(seg["text"]):
                # 纯拟声行（呻吟/喘息的"嗯嗯啊啊"）对字幕是噪音，直接丢弃
                continue
            out.append(seg)
            if on_segment is not None:
                try:
                    on_segment(seg)
                except Exception:  # noqa: BLE001
                    pass
        if progress and dur:
            progress(min(1.0, we / dur))
    return out


# ---------- Qwen3-ASR（llama.cpp server） ----------

class Qwen3Asr:
    name = "qwen3"

    @property
    def label(self) -> str:
        return model_label()

    @property
    def device(self) -> str:
        """实际推理设备。由硬件档位决定：显卡装不下就退回 cpu，界面上要如实显示。"""
        from . import hardware

        return hardware.setup("asr")["device"]

    def __init__(self):
        self._proc: subprocess.Popen | None = None
        self._log = None
        self._neg_until = 0.0   # 健康检查失败短缓存（拒连在本机有 ~2s 延迟）

    @property
    def ready(self) -> bool:
        return self._healthy()

    def describe(self) -> dict:
        gguf, proj = active_paths()
        return {
            "engine": self.label, "device": self.device,
            "compute_type": "GGUF Q8_0", "loaded": self.ready,
            "model_dir": gguf, "model_file": os.path.basename(gguf),
            "mmproj": os.path.basename(proj) if proj else "",
            "prefer": "",
        }
    def _healthy(self) -> bool:
        if time.time() < self._neg_until:
            return False
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{QWEN_PORT}/health", timeout=1.5) as r:
                return b"ok" in r.read().lower()
        except Exception:  # noqa: BLE001
            self._neg_until = time.time() + 5.0
            return False

    def _launch(self, gguf: str, proj: str, setup: dict, timeout: int = 240) -> bool:
        """按给定参数起一次 ASR 侧车，等到健康为止；起不来抛 RuntimeError。"""
        log.info("starting qwen3-asr server (%s, ngl=%s, t=%s) ...",
                 setup["device"], setup["ngl"], setup["threads"])
        log_dir = os.path.join(ROOT, "logs")
        os.makedirs(log_dir, exist_ok=True)
        if self._log is None or self._log.closed:
            self._log = open(os.path.join(log_dir, "asr-server.log"), "a", encoding="utf-8")
        flags = 0x08000000 if os.name == "nt" else 0
        args = [VENDOR_LLAMA, "-m", gguf, "--mmproj", proj]
        if setup["ngl"]:
            # 投影上显卡只在真有显卡时加：CPU 档把这条也传过去，
            # 少数构建会因为它去找 CUDA 设备而直接起不来
            args.append("--mmproj-offload")
        args += ["--jinja", "-ngl", str(setup["ngl"]), "-c", "4096",
                 "-t", str(setup["threads"]),
                 "--host", "127.0.0.1", "--port", str(QWEN_PORT), "--no-webui"]
        self._proc = subprocess.Popen(
            args, stdout=self._log, stderr=subprocess.STDOUT, creationflags=flags,
        )
        # 侧车会把核心吃满，压一压优先级别跟界面抢；导入放这里，纯播放态
        # 的后端不必为此拖着 translator 那一串依赖。
        from .translator import set_low_priority

        set_low_priority(self._proc)
        deadline = time.time() + timeout
        while time.time() < deadline:
            if self._healthy():
                log.info("qwen3-asr ready")
                return True
            if self._proc.poll() is not None:
                raise RuntimeError("Qwen3-ASR 启动失败，详见 logs/asr-server.log")
            time.sleep(2)
        raise RuntimeError("Qwen3-ASR 启动超时")

    def _discard(self) -> None:
        """清掉上一次起失败的进程（已退出就只清引用）。"""
        proc = self._proc
        if proc and proc.poll() is None:
            flags = 0x08000000 if os.name == "nt" else 0
            try:
                subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                               capture_output=True, creationflags=flags, timeout=10)
            except Exception:  # noqa: BLE001
                proc.terminate()
        self._proc = None

    def load(self, on_stage=None) -> None:
        self._neg_until = 0.0   # 生命周期决策弃用缓存
        gguf, proj = active_paths()
        want = os.path.basename(gguf)
        if self._healthy():
            served = _serving_model(QWEN_PORT)
            if not served or served == want:
                return
            # 端口上活着的是另一份权重：停掉重起，别拿旧模型冒充这次的选择
            log.info("识别侧车在跑 %s，选中的是 %s，重启侧车", served, want)
            self.unload()
        if not proj:
            raise RuntimeError(
                f"识别模型缺少 mmproj 投影：{os.path.basename(gguf)}"
                "（在「模型」面板里换一个，或把投影文件放到同目录）"
            )
        for p in (VENDOR_LLAMA, gguf, proj):
            if not os.path.exists(p):
                raise RuntimeError(f"缺少文件: {p}")
        from . import hardware

        plan = hardware.current()
        setup = plan["asr"]
        if on_stage:
            on_stage("加载 Qwen3-ASR（CPU 推理，会比较慢）"
                     if not setup["ngl"] else "加载 Qwen3-ASR（约 2.4 GB 显存）")
        # 串行档才让出显存：并行档（显存装得下两份）里翻译服务可以继续留着，
        # 下次翻译不用再等一遍加载
        from .translator import release_for_vram, set_low_priority

        if not plan["concurrent"]:
            release_for_vram()

        try:
            ok = self._launch(gguf, proj, setup)
            if setup["ngl"]:
                hardware.note_fallback("asr", "")   # 这次显卡起来了，清掉旧记录
            if not ok:
                return
        except RuntimeError as e:
            if not int(setup.get("ngl") or 0):
                raise   # 本来就是 CPU 档，没得退
            # 显卡档起不来：去掉 --mmproj-offload、整份退回 CPU 再试一次。
            # 这条路走通时用户只会觉得「慢」，而不是「一按开始就报错」。
            cpu = hardware.cpu_setup("asr")
            log.warning("Qwen3-ASR 在显卡上起不来（%s），改用 CPU 重试", e)
            self._discard()
            if on_stage:
                on_stage("显卡上加载失败，改用 CPU 加载识别模型（会明显更慢）")
            ok = self._launch(gguf, proj, cpu)
            if ok:
                hardware.note_fallback(
                    "asr", "识别服务在显卡上起不来，已自动改用 CPU 推理（明显更慢）")

    def unload(self) -> None:
        proc = self._proc
        self._proc = None
        flags = 0x08000000 if os.name == "nt" else 0
        if proc and proc.poll() is None:
            try:
                subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                               capture_output=True, creationflags=flags, timeout=10)
            except Exception:  # noqa: BLE001
                proc.terminate()
            log.info("qwen3-asr stopped")
            return
        # 侧车不是本进程拉起的（后端重启、上次异常退出留下的孤儿）：
        # 端口上还听着就按 PID 杀掉，否则切换模型只会切个寂寞——界面写着 1.7B，
        # 实际还在用上一台 0.6B 的权重
        if self._healthy():
            from .translator import _pid_listening_on

            pid = _pid_listening_on(QWEN_PORT)
            if pid:
                log.info("回收端口 %d 上的识别侧车 (pid %s)", QWEN_PORT, pid)
                try:
                    subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"],
                                   capture_output=True, creationflags=flags, timeout=10)
                except Exception:  # noqa: BLE001
                    pass
            self._neg_until = 0.0
        log.info("qwen3-asr stopped")

    def ask_segment(self, samples: np.ndarray, language: str | None = None) -> str:
        b64 = base64.b64encode(to_wav_bytes(samples)).decode()
        messages = []
        hint = _lang_hint(language)
        if hint:
            # 系统消息 + 英文语种名：实测这种喂法能同时锚定语种并保住标点
            #（塞在用户消息里的中文提示会让 JA 版丢标点）
            messages.append({"role": "system", "content": hint})
        messages.append({"role": "user", "content": [
            {"type": "input_audio", "input_audio": {"data": b64, "format": "wav"}}]})
        payload = {
            "messages": messages,
            "max_tokens": 512, "temperature": 0.0, "stream": False,
        }
        req = urllib.request.Request(
            f"http://127.0.0.1:{QWEN_PORT}/v1/chat/completions",
            data=json.dumps(payload).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req, timeout=120) as r:
            body = json.loads(r.read())
        text = (body["choices"][0]["message"].get("content") or "").strip()
        if "<asr_text>" in text:      # 有的 build 会把语种写在前面
            text = text.split("<asr_text>", 1)[1].strip()
        return text

    def transcribe(self, wav_path: str, duration: float | None = None,
                   language: str | None = None, progress=None,
                   on_segment=None, should_cancel=None, start_offset: float = 0.0) -> list[dict]:
        self.load()
        return _run_common(self, wav_path, duration, progress,
                           on_segment=on_segment, should_cancel=should_cancel,
                           start_offset=start_offset, language=language)


# ---------- FunASR（llama.cpp 侧车，命令行长音频一次跑完） ----------

_SRT_TIME = re.compile(
    r"(\d+):(\d{2}):(\d{2})[,.](\d{1,3})\s*-->\s*"
    r"(\d+):(\d{2}):(\d{2})[,.](\d{1,3})"
)


def _srt_seconds(match: re.Match, at: int) -> float:
    """`HH:MM:SS,mmm` 四段 → 秒。"""
    return (int(match.group(at)) * 3600 + int(match.group(at + 1)) * 60
            + int(match.group(at + 2)) + int(match.group(at + 3).ljust(3, "0")) / 1000.0)


class FunAsr:
    """Fun-ASR-Nano：encoder + Qwen3-0.6B LLM + FSMN-VAD，单进程跑完整条音轨。

    和 Qwen3 那条路的区别：模型不吐词级时间戳，但侧车自己带 VAD 并能直接输出 SRT，
    所以不再由 `_run_common` 切 20 秒窗口，而是一次喂整份 wav、边跑边解析 SRT——
    每次请求都要重载 1.2 GB 权重，切窗口反而更慢。语种由模型自己判断（31 语种）。
    """

    name = "funasr"

    def __init__(self):
        self._proc: subprocess.Popen | None = None
        self._spec: dict = {}

    def _refresh(self) -> dict:
        from . import models

        self._spec = models.asr_spec()
        return self._spec

    @property
    def label(self) -> str:
        spec = self._refresh()
        folder = os.path.basename(os.path.dirname(spec["main"])).lower()
        name = "Fun-ASR-Nano" if "nano" in folder else "Fun-ASR"
        return f"{name}（CPU）"

    @property
    def device(self) -> str:
        """FunASR 侧车只有 CPU 构建，如实显示 cpu。"""
        return "cpu"

    @property
    def ready(self) -> bool:
        spec = self._refresh()
        if not os.path.exists(FUNASR_EXE):
            return False
        return all(spec.get(k) and os.path.exists(spec[k])
                   for k in ("main", "enc", "vad"))

    def describe(self) -> dict:
        spec = self._refresh()
        return {
            "engine": self.label, "device": self.device,
            "compute_type": "GGUF · CPU", "loaded": self.ready,
            "model_dir": spec["main"], "model_file": os.path.basename(spec["main"]),
            "mmproj": "",
            "prefer": "",
        }

    def load(self, on_stage=None) -> None:
        spec = self._refresh()
        missing = [p for p in (FUNASR_EXE, spec.get("main"), spec.get("enc"), spec.get("vad"))
                   if not p or not os.path.exists(p)]
        if missing:
            raise RuntimeError(
                "Fun-ASR 缺少文件：" + "、".join(os.path.basename(p) for p in missing)
                + "（在「模型」面板里重新下载这份模型）"
            )
        if on_stage:
            on_stage("加载 Fun-ASR-Nano（CPU 推理，约 1 倍实时）")

    def unload(self) -> None:
        proc = self._proc
        self._proc = None
        if proc and proc.poll() is None:
            flags = 0x08000000 if os.name == "nt" else 0
            try:
                subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                               capture_output=True, creationflags=flags, timeout=10)
            except Exception:  # noqa: BLE001
                proc.terminate()

    # ---- 内部 ----

    def _cut(self, wav_path: str, offset: float) -> str:
        """断点续跑：从 offset 起截一份临时 wav，时间戳按 offset 平移。"""
        import soundfile as sf

        with sf.SoundFile(wav_path) as f:
            sr = f.samplerate
            total = f.frames
        data = read_slice(wav_path, offset, total / float(sr), sr=int(sr))
        out = f"{wav_path}.from{int(offset)}.wav"
        with open(out, "wb") as f:
            f.write(to_wav_bytes(data, sr=int(sr)))
        return out

    def _clean(self, start: float, end: float, text: str) -> list[dict]:
        """SRT 一段 → 清洗后的字幕行（和 Qwen3 那条路同一套规则）。"""
        from .textclean import (
            SUBTITLE_MAX_LINE,
            collapse_repeats,
            is_filler_noise,
            split_long_line,
            strip_sentence_periods,
        )

        parts: list[str] = []
        for p in split_text(collapse_repeats(text)):
            for q in split_long_line(p, SUBTITLE_MAX_LINE):
                q = strip_sentence_periods(q)
                if q:
                    parts.append(q)
        out = []
        for seg in distribute(parts, start, end):
            if is_filler_noise(seg["text"]):
                continue
            out.append(seg)
        return out

    def _run(self, wav_path: str, duration: float | None, progress, on_segment,
             should_cancel, offset: float) -> list[dict]:
        from .errors import JobCancelled

        spec = self._refresh()
        log_dir = os.path.join(ROOT, "logs")
        os.makedirs(log_dir, exist_ok=True)
        logf = open(os.path.join(log_dir, "funasr.log"), "a", encoding="utf-8")
        flags = 0x08000000 if os.name == "nt" else 0
        args = [FUNASR_EXE,
                "--enc", spec["enc"], "-m", spec["main"],
                "--vad", spec["vad"], "-a", wav_path, "--srt"]
        proc = subprocess.Popen(
            args, stdout=subprocess.PIPE, stderr=logf, creationflags=flags,
        )
        self._proc = proc
        from .translator import set_low_priority

        set_low_priority(proc)

        lines: queue.Queue[str | None] = queue.Queue()

        def reader() -> None:
            assert proc.stdout is not None
            for raw in proc.stdout:
                lines.put(raw.decode("utf-8", "replace").rstrip("\r\n"))
            lines.put(None)

        threading.Thread(target=reader, name="funasr-srt", daemon=True).start()

        out: list[dict] = []
        cur: tuple[float, float] | None = None
        texts: list[str] = []

        def flush() -> None:
            nonlocal cur, texts
            if cur is None or not texts:
                cur, texts = None, []
                return
            start, end = cur
            start, end = start + offset, end + offset
            text = "".join(texts)
            cur, texts = None, []
            for seg in self._clean(start, end, text):
                out.append(seg)
                if on_segment is not None:
                    try:
                        on_segment(seg)
                    except Exception:  # noqa: BLE001
                        pass
            if progress and duration:
                progress(min(1.0, end / duration))

        try:
            while True:
                if should_cancel is not None and should_cancel():
                    raise JobCancelled()
                try:
                    line = lines.get(timeout=0.4)
                except queue.Empty:
                    continue
                if line is None:
                    break
                if not line.strip():
                    flush()
                    continue
                m = _SRT_TIME.search(line)
                if m:
                    flush()
                    cur = (_srt_seconds(m, 1), _srt_seconds(m, 5))
                    continue
                if cur is not None:
                    texts.append(line.strip())
            flush()
            try:
                proc.wait(timeout=30)
            except subprocess.TimeoutExpired:
                proc.kill()
            rc = proc.returncode
            if rc not in (0, None) and not out:
                raise RuntimeError(f"Fun-ASR 退出码 {rc}，详见 logs/funasr.log")
            if progress:
                progress(1.0)
            return out
        finally:
            logf.close()
            if self._proc is proc:
                self._proc = None
            if proc.poll() is None:
                try:
                    subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                                   capture_output=True, creationflags=flags, timeout=10)
                except Exception:  # noqa: BLE001
                    proc.kill()

    def transcribe(self, wav_path: str, duration: float | None = None,
                   language: str | None = None, progress=None,
                   on_segment=None, should_cancel=None, start_offset: float = 0.0) -> list[dict]:
        spec = self._refresh()
        if not (spec.get("enc") and spec.get("vad")):
            raise RuntimeError("Fun-ASR 缺少 encoder / fsmn-vad，请重新下载这份模型")
        self.load()
        offset = float(start_offset or 0.0)
        temp = ""
        try:
            if offset > 0.5:
                temp = self._cut(wav_path, offset)
                wav_path = temp
            if progress:
                progress(0.0)
            return self._run(wav_path, duration, progress, on_segment,
                             should_cancel, offset)
        finally:
            if temp and os.path.exists(temp):
                try:
                    os.remove(temp)
                except OSError:
                    pass


# ---------- Cohere Transcribe 2（CrispASR 命令行，Vulkan/CPU） ----------

# Cohere 只认这 14 种；别的语种交给它自动判断，别硬塞一个 ISO 码进去。
_COHERE_LANGS = {"en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar"}


class CohereAsr:
    """Cohere Transcribe 2：整条音轨一次喂给 crispasr，边跑边解析 SRT。

    和 Fun-ASR 同一条思路：模型自带长音频切分（>35 s 在静音点断开）和词级时间戳，
    切窗口反而要反复重载 2.3 GB 权重。显卡走 Vulkan；起不来就退回 CPU 重跑一次。
    """

    name = "cohere"

    def __init__(self):
        self._proc: subprocess.Popen | None = None
        self._spec: dict = {}
        self._cpu = False

    def _refresh(self) -> dict:
        from . import models

        self._spec = models.asr_spec()
        return self._spec

    @property
    def label(self) -> str:
        spec = self._refresh()
        name = os.path.basename(spec.get("main") or "").lower()
        quant = "Q8_0" if "q8" in name else "Q6_K" if "q6" in name else "GGUF"
        return f"Cohere Transcribe 2（{quant}）"

    @property
    def device(self) -> str:
        """实际推理设备：Vulkan 起不来过一次就按 cpu 报，界面别骗人。"""
        return "cpu" if self._cpu else "GPU"

    @property
    def ready(self) -> bool:
        spec = self._refresh()
        main = spec.get("main") or ""
        return os.path.exists(CRISPASR_EXE) and bool(main) and os.path.exists(main)

    def describe(self) -> dict:
        spec = self._refresh()
        return {
            "engine": self.label, "device": self.device,
            "compute_type": "GGUF Q8_0 · Vulkan", "loaded": self.ready,
            "model_dir": spec.get("main") or "",
            "model_file": os.path.basename(spec.get("main") or ""),
            "mmproj": "", "prefer": "",
        }

    def load(self, on_stage=None) -> None:
        spec = self._refresh()
        missing = [p for p in (CRISPASR_EXE, spec.get("main"))
                   if not p or not os.path.exists(p)]
        if missing:
            raise RuntimeError(
                "Cohere Transcribe 缺少文件：" + "、".join(os.path.basename(p) for p in missing)
                + "（在「模型」面板里重新下载这份模型；运行时是 tools/crispasr）"
            )
        if on_stage:
            on_stage(f"加载 {self.label}（{self.device} 推理）")

    def unload(self) -> None:
        proc = self._proc
        self._proc = None
        if proc and proc.poll() is None:
            flags = 0x08000000 if os.name == "nt" else 0
            try:
                subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                               capture_output=True, creationflags=flags, timeout=10)
            except Exception:  # noqa: BLE001
                proc.terminate()

    # ---- 内部 ----

    def _cut(self, wav_path: str, offset: float) -> str:
        """断点续跑：从 offset 起截一份临时 wav。"""
        import soundfile as sf

        with sf.SoundFile(wav_path) as f:
            sr = f.samplerate
            total = f.frames
        data = read_slice(wav_path, offset, total / float(sr), sr=int(sr))
        out = f"{wav_path}.from{int(offset)}.wav"
        with open(out, "wb") as f:
            f.write(to_wav_bytes(data, sr=int(sr)))
        return out

    def _clean(self, start: float, end: float, text: str) -> list[dict]:
        """SRT 一段 → 清洗后的字幕行（和其它引擎同一套规则）。"""
        from .textclean import (
            SUBTITLE_MAX_LINE,
            collapse_repeats,
            is_filler_noise,
            split_long_line,
            strip_sentence_periods,
        )

        raw = collapse_repeats(text)
        if not raw or is_filler_noise(raw):
            return []
        parts: list[str] = []
        for p in split_text(raw):
            for q in split_long_line(p, SUBTITLE_MAX_LINE):
                q = strip_sentence_periods(q)
                if q:
                    parts.append(q)
        out = []
        for seg in distribute(parts, start, end):
            if is_filler_noise(seg["text"]):
                continue
            out.append(seg)
        return out

    def _args(self, wav_path: str, language: str | None, cpu: bool) -> list[str]:
        lang = (language or "").strip().lower()[:2]
        # -ojf：带词级时间戳的 JSON，时间轴靠它；-osrt：stdout 打「[起 --> 止] 文本」，
        # 只用来估进度。-of 指到 logs 下，别往源音频旁边写文件。
        base = os.path.join(ROOT, "logs", "cohere-asr-out")
        args = [CRISPASR_EXE, "--backend", "cohere_v2",
                "-m", self._spec["main"], "-f", wav_path,
                "-l", lang if lang in _COHERE_LANGS else "auto",
                "-t", "8", "-ojf", "-osrt", "-of", base,
                # 默认是整条跑完才吐 SRT；每段一完成就 flush，进度条才能往前走
                "--flush-after", "1"]
        if cpu:
            args.append("-ng")
        return args

    # 断句点：句末标点一定断，逗号在行太长时也断
    _SENT_END = "。！？!?；;…"

    def _last_srt_time(self, path: str) -> float:
        """读 SRT 尾巴上最后一个时间戳（秒），用来推进度。

        子进程 stdout 是块缓冲的，管道里看不到「一段一段」的输出；
        但 `--flush-after 1` 会把每段实时写进文件，轮询文件才拿得到真进度。
        """
        try:
            size = os.path.getsize(path)
            if not size:
                return 0.0
            with open(path, "rb") as fh:
                fh.seek(max(0, size - 4096))
                tail = fh.read().decode("utf-8", "replace")
        except OSError:
            return 0.0
        last = 0.0
        for m in _SRT_TIME.finditer(tail):
            last = max(last, _srt_seconds(m, 5))
        return last

    def _run(self, wav_path: str, duration: float | None, progress, on_segment,
             should_cancel, offset: float, language: str | None) -> list[dict]:
        from .errors import JobCancelled

        log_dir = os.path.join(ROOT, "logs")
        os.makedirs(log_dir, exist_ok=True)
        logf = open(os.path.join(log_dir, "cohere-asr.log"), "a", encoding="utf-8")
        flags = 0x08000000 if os.name == "nt" else 0
        base = os.path.join(log_dir, "cohere-asr-out")
        json_path = base + ".json"
        srt_path = base + ".srt"

        def spawn(cpu: bool):
            args = self._args(wav_path, language, cpu)
            log.info("crispasr: %s", " ".join(args))
            proc = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=logf,
                                    creationflags=flags)
            self._proc = proc
            from .translator import set_low_priority

            set_low_priority(proc)
            return proc

        out: list[dict] = []

        def run_once(cpu: bool) -> int:
            proc = spawn(cpu)
            lines: queue.Queue[str | None] = queue.Queue()

            def reader() -> None:
                assert proc.stdout is not None
                for raw in proc.stdout:
                    lines.put(raw.decode("utf-8", "replace").rstrip("\r\n"))
                lines.put(None)

            threading.Thread(target=reader, name="cohere-asr", daemon=True).start()
            last_poll = 0.0
            seen = 0.0

            try:
                while True:
                    if should_cancel is not None and should_cancel():
                        raise JobCancelled()
                    try:
                        line = lines.get(timeout=0.4)
                    except queue.Empty:
                        line = ""
                    # stdout 里的 SRT 行只用来推进度；分段等跑完读 JSON
                    m = _SRT_TIME.search(line or "")
                    if m and progress and duration:
                        seen = max(seen, _srt_seconds(m, 5))
                        progress(min(0.98, (seen + offset) / duration))
                    elif line is None:
                        break
                    now = time.time()
                    if progress and duration and now - last_poll > 0.5:
                        last_poll = now
                        ts = self._last_srt_time(srt_path)
                        if ts > seen:
                            seen = ts
                            progress(min(0.98, (ts + offset) / duration))
                try:
                    proc.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    proc.kill()
                return proc.returncode or 0
            finally:
                if self._proc is proc:
                    self._proc = None
                if proc.poll() is None:
                    try:
                        subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                                       capture_output=True, creationflags=flags, timeout=10)
                    except Exception:  # noqa: BLE001
                        proc.kill()

        try:
            rc = run_once(self._cpu)
            if rc != 0 and not self._cpu:
                log.warning("crispasr 退出码 %s（GPU），改用 CPU 重试", rc)
                self._cpu = True
                rc = run_once(True)
            if rc != 0:
                raise RuntimeError(f"crispasr 退出码 {rc}，详见 logs/cohere-asr.log")
            out = self._from_json(json_path, offset)
            if not out:
                # 老版本/坏输出：退回到 SRT 的整段切分
                out = self._from_srt(srt_path, offset)
            out = self._normalize_segments(out)
        finally:
            logf.close()
            for p in (json_path, srt_path):
                if os.path.exists(p):
                    try:
                        os.remove(p)
                    except OSError:
                        pass
        for seg in out:
            if on_segment is not None:
                try:
                    on_segment(seg)
                except Exception:  # noqa: BLE001
                    pass
        if progress:
            progress(1.0)
        return out

    @staticmethod
    def _entry_bounds(entry: dict, offset: float) -> tuple[float, float]:
        """取一条 JSON 识别结果在整条音轨上的起止时间（秒）。"""
        off = entry.get("offsets") or {}
        try:
            start = float(off.get("from", 0)) / 1000.0 + offset
        except (TypeError, ValueError):
            start = offset
        try:
            end = float(off.get("to", off.get("from", 0))) / 1000.0 + offset
        except (TypeError, ValueError):
            end = start
        start = max(0.0, start)
        return start, max(start, end)

    @staticmethod
    def _join_sub_text(a: str, b: str) -> str:
        """拼接相邻字幕；只有两边都是 ASCII 单词字符时补一个空格。"""
        if not a:
            return b
        if not b:
            return a
        if a[-1].isascii() and a[-1].isalnum() and b[0].isascii() and b[0].isalnum():
            return a + " " + b
        return a + b

    @classmethod
    def _normalize_segments(cls, segs: list[dict]) -> list[dict]:
        """收口时间轴：合并极短碎段、去掉纯拟声噪音、消除相邻重叠。

        crispasr 在噪声段可能连续吐出很多间隔 0.1~0.2 秒的短条目；如果每条都
        单独保留再强制 0.4 秒，字幕就会堆在一起。这里在整条音轨上统一整理。
        """
        from .textclean import (
            SUBTITLE_MAX_LINE,
            collapse_repeats,
            is_filler_noise,
            strip_sentence_periods,
        )

        items: list[dict] = []
        for raw in segs or []:
            try:
                start = float(raw.get("start"))
                end = float(raw.get("end"))
            except (TypeError, ValueError):
                continue
            text = (raw.get("text") or "").strip()
            if not text or not math.isfinite(start) or not math.isfinite(end):
                continue
            start = max(0.0, start)
            end = max(start, end)
            items.append({"start": start, "end": end, "text": text})
        if not items:
            return []
        items.sort(key=lambda x: (x["start"], x["end"]))

        merged = [items[0]]
        for cur in items[1:]:
            prev = merged[-1]
            gap = cur["start"] - prev["end"]
            prev_dur = prev["end"] - prev["start"]
            cur_dur = cur["end"] - cur["start"]
            joined = cls._join_sub_text(prev["text"], cur["text"])
            overlap = gap < -0.02
            both_short = prev_dur < 0.8 and cur_dur < 0.8
            if (overlap or (both_short and gap <= 0.25)) and len(joined) <= SUBTITLE_MAX_LINE:
                prev["text"] = joined
                prev["end"] = max(prev["end"], cur["end"])
                continue
            merged.append({"start": cur["start"], "end": cur["end"], "text": cur["text"]})

        cleaned: list[dict] = []
        for seg in merged:
            txt = strip_sentence_periods(collapse_repeats(seg["text"]))
            txt = re.sub(r"(?<=[\u4e00-\u9fff]),(?=[\u4e00-\u9fff])", "，", txt)
            txt = txt.strip().rstrip("，,、；;：:")
            if not txt or is_filler_noise(txt):
                continue
            seg["text"] = txt
            cleaned.append(seg)

        out: list[dict] = []
        for seg in cleaned:
            start = round(seg["start"], 2)
            end = round(seg["end"], 2)
            if out and start < out[-1]["end"]:
                if start <= out[-1]["start"] + 0.01:
                    continue
                out[-1]["end"] = start
            if end <= start:
                continue
            out.append({"start": start, "end": end, "text": seg["text"]})
        return out

    def _timed_chars(self, entry: dict, offset: float) -> list[tuple[str, float, float, bool]]:
        """把「整段文本 + 词级时间戳」对齐成逐字时间。

        返回 (字, 起, 止, 是不是某个词的首字)。末位标记用来避免把英文单词
        从中间劈开——只有词首才允许换行/断句。
        """
        text = (entry.get("text") or "").strip()
        if not text:
            return []
        n = len(text)
        entry_start, entry_end = self._entry_bounds(entry, offset)
        times: list[list[float] | None] = [None] * n
        wstart = [False] * n
        pos = 0
        matched = False
        for w in entry.get("words") or []:
            piece = (w.get("text") or "").strip()
            off = w.get("offsets") or {}
            t0, t1 = off.get("from"), off.get("to")
            if not piece or t0 is None or t1 is None or t0 < 0:
                continue
            idx = text.find(piece, pos)
            if idx < 0:
                continue
            t0 = max(entry_start, float(t0) / 1000.0 + offset)
            t1 = max(t0, float(t1) / 1000.0 + offset)
            for k in range(idx, min(idx + len(piece), n)):
                times[k] = [t0, t1]
            wstart[idx] = True
            pos = idx + len(piece)
            matched = True
        if not matched:
            # 词级时间戳整体缺失（CTC 对齐失败）时不要在字符层瞎补；
            # 交给 _from_json 按整条 entry 的 offsets 均匀切分。
            return []
        # 没对上的字（漏词、标点、空格）只补很短的一段，不能把两个词之间
        # 几秒钟的停顿全算到标点头上，否则上一句字幕会一直挂到下一句开口。
        last_end = entry_start
        has_prev = False
        i = 0
        while i < n:
            if times[i] is not None:
                last_end = times[i][1]
                has_prev = True
                i += 1
                continue
            j = i
            while j < n and times[j] is None:
                j += 1
            cnt = j - i
            if j < n:
                nxt = times[j][0]
                gap = max(0.0, nxt - last_end)
                fill = min(gap, 0.12 * cnt)
                start = last_end if has_prev else max(entry_start, nxt - fill)
                step = fill / cnt
                for k in range(i, j):
                    s = start + step * (k - i)
                    times[k] = [s, s + step]
            else:
                limit = entry_end if entry_end > last_end else last_end + 0.12 * cnt
                fill = min(max(0.0, limit - last_end), 0.12 * cnt)
                step = fill / cnt
                for k in range(i, j):
                    s = last_end + step * (k - i)
                    times[k] = [s, s + step]
                last_end = times[j - 1][1]
            i = j
        return [(text[k], times[k][0], times[k][1], wstart[k])
                for k in range(n) if times[k]]

    def _from_json(self, json_path: str, offset: float) -> list[dict]:
        """按词级时间戳断句：这是时间轴准的关键，别再用整段均分。"""
        from .textclean import (
            SUBTITLE_MAX_LINE,
            collapse_repeats,
            is_filler_noise,
            strip_sentence_periods,
        )

        if not os.path.exists(json_path):
            return []
        try:
            with open(json_path, encoding="utf-8", errors="replace") as fh:
                data = json.load(fh)
        except (OSError, ValueError) as exc:
            log.warning("读 cohere JSON 失败：%s", exc)
            return []

        out: list[dict] = []
        for entry in data.get("transcription") or []:
            chars = self._timed_chars(entry, offset)
            if not chars:
                start, end = self._entry_bounds(entry, offset)
                text = entry.get("text") or ""
                if text:
                    if end <= start + 0.01:
                        end = start + max(0.4, 0.12 * len(text))
                    out.extend(self._clean(start, end, text))
                continue

            buf: list[str] = []
            span = [0.0, 0.0]
            last_end = [0.0]  # 上一个非空格字符的结束时间

            def flush() -> None:
                raw = "".join(buf).strip()
                if not raw:
                    buf.clear()
                    return
                txt = strip_sentence_periods(collapse_repeats(raw))
                # 行尾的逗号/顿号剪掉，字幕里没人这么写
                txt = txt.strip().rstrip("，,、；;：:")
                # 模型中文里给的是半角逗号，夹在汉字之间换成全角
                txt = re.sub(r"(?<=[\u4e00-\u9fff]),(?=[\u4e00-\u9fff])", "，", txt)
                s, e = span[0], last_end[0]
                buf.clear()
                if not txt or is_filler_noise(txt):
                    return
                out.append({"start": round(s, 2),
                            "end": round(max(e, s + 0.4), 2), "text": txt})

            for ch, t0, t1, is_wstart in chars:
                if ch == " ":
                    if buf and not buf[-1].endswith(" "):
                        buf.append(" ")
                    continue
                # 换行只在词首：英文单词不会被切成 "remarkab / bly"
                if is_wstart and buf:
                    joined = "".join(buf).strip()
                    if t0 - last_end[0] >= 0.35 or len(joined) >= SUBTITLE_MAX_LINE:
                        flush()
                if not buf:
                    span[0] = t0
                buf.append(ch)
                last_end[0] = t1
                if ch in self._SENT_END:
                    flush()
                elif ch in "，,、：:" and len("".join(buf).strip()) >= SUBTITLE_MAX_LINE * 0.6:
                    flush()
            flush()
        return self._normalize_segments(out)

    def _from_srt(self, srt_path: str, offset: float) -> list[dict]:
        if not os.path.exists(srt_path):
            return []
        out: list[dict] = []
        cur: tuple[float, float] | None = None
        texts: list[str] = []
        with open(srt_path, encoding="utf-8", errors="replace") as fh:
            for raw in fh:
                line = raw.rstrip("\r\n")
                if not line.strip():
                    if cur and texts:
                        out.extend(self._clean(cur[0] + offset, cur[1] + offset, "".join(texts)))
                    cur, texts = None, []
                    continue
                m = _SRT_TIME.search(line)
                if m:
                    cur = (_srt_seconds(m, 1), _srt_seconds(m, 5))
                elif cur is not None and not line.strip().isdigit():
                    texts.append(line.strip())
            if cur and texts:
                out.extend(self._clean(cur[0] + offset, cur[1] + offset, "".join(texts)))
        return out

    # 每段交给一次进程：模型一次只能吃 35 s，长时间整条跑没有任何中间反馈，
    # 切成 5 分钟一段、每段单独起进程，代价是重载 ~2 s 权重，换来进度和边跑边出。
    CHUNK_SECONDS = 300.0

    def _slice(self, wav_path: str, start: float, length: float, out: str) -> str:
        # read_slice 的第二个参数是「结束时间」，不是长度
        data = read_slice(wav_path, start, start + length, sr=16000)
        with open(out, "wb") as f:
            f.write(to_wav_bytes(data, sr=16000))
        return out

    def _silence_cut(self, wav_path: str, start: float, end: float) -> float:
        """在目标切点附近找一段最安静的位置切，别把一句话切成两半。"""
        try:
            import numpy as np

            span = 6.0
            lo = max(start, end - span)
            data = read_slice(wav_path, lo, min(end + span, lo + span * 2), sr=16000)
            if len(data) < 3200:
                return end
            pcm = np.asarray(data, dtype=np.float32)
            step = 800  # 50 ms 帧
            n = len(pcm) // step
            if n < 2:
                return end
            frames = pcm[: n * step].reshape(n, step)
            rms = np.sqrt((frames ** 2).mean(axis=1))
            best = int(np.argmin(rms))
            return lo + best * step / 16000.0
        except Exception:  # noqa: BLE001
            return end

    def transcribe(self, wav_path: str, duration: float | None = None,
                   language: str | None = None, progress=None,
                   on_segment=None, should_cancel=None, start_offset: float = 0.0) -> list[dict]:
        from .errors import JobCancelled

        self._refresh()
        self.load()
        offset = float(start_offset or 0.0)
        temp = ""
        total = float(duration) if duration else None
        try:
            if offset > 0.5:
                temp = self._cut(wav_path, offset)
                wav_path = temp
                if total:
                    total = max(0.0, total - offset)
            if progress:
                progress(0.0)
            if not total or total <= self.CHUNK_SECONDS + 1.0:
                return self._run(wav_path, total, progress, on_segment,
                                 should_cancel, offset, language)

            # 长音频：按静音点切段，逐段起进程，一段出完就把字幕交出去
            out: list[dict] = []
            done = 0.0
            idx = 0
            parts: list[str] = []
            try:
                while done < total - 0.5:
                    if should_cancel is not None and should_cancel():
                        raise JobCancelled()
                    raw_end = min(total, done + self.CHUNK_SECONDS)
                    cut = raw_end if raw_end >= total else self._silence_cut(
                        wav_path, done, raw_end)
                    seg_len = max(1.0, cut - done)
                    part = os.path.join(ROOT, "logs", f"cohere-part-{idx}.wav")
                    parts.append(part)
                    self._slice(wav_path, done, seg_len, part)
                    base_frac = done / total
                    span = seg_len / total

                    def cp(frac: float, _b: float = base_frac, _s: float = span) -> None:
                        if progress:
                            progress(min(0.998, _b + _s * max(0.0, min(1.0, frac))))

                    segs = self._run(part, seg_len, cp, None, should_cancel,
                                     offset + done, language)
                    for seg in segs:
                        out.append(seg)
                        if on_segment is not None:
                            try:
                                on_segment(seg)
                            except Exception:  # noqa: BLE001
                                pass
                    done = cut
                    idx += 1
            finally:
                for p in parts:
                    if os.path.exists(p):
                        try:
                            os.remove(p)
                        except OSError:
                            pass
            out = self._normalize_segments(out)
            if progress:
                progress(1.0)
            return out
        finally:
            if temp and os.path.exists(temp):
                try:
                    os.remove(temp)
                except OSError:
                    pass
