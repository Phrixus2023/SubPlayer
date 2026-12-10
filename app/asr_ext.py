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
import os
import re
import subprocess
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


def model_label() -> str:
    """按实际加载的模型文件名生成显示名——界面能看出跑的是哪个版本，
    换模型/回滚后无需改代码，标签自动跟随。"""
    base = os.path.basename(active_paths()[0])
    tag = "JA 日语优化" if "-JA-" in base else "原版"
    return f"Qwen3-ASR 1.7B（{tag}）"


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
        if self._healthy():
            return
        gguf, proj = active_paths()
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
        if proc and proc.poll() is None:
            flags = 0x08000000 if os.name == "nt" else 0
            try:
                subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                               capture_output=True, creationflags=flags, timeout=10)
            except Exception:  # noqa: BLE001
                proc.terminate()
        self._proc = None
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
