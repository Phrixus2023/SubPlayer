"""识别引擎注册：Qwen3-ASR 唯一主力。

旧方案的 Whisper（faster-whisper）与 Parakeet-ja（sherpa-onnx）已按需求移除；
识别、断句、拟声过滤等文本清洁逻辑统一在 asr_ext + textclean。
"""
from __future__ import annotations

import logging
import os

from .asr_ext import Qwen3Asr, model_label

log = logging.getLogger("subplayer.asr")

DEFAULT_ENGINE = "qwen3"

_engine: Qwen3Asr | None = None


def engine_choices() -> list[dict]:
    """前端下拉用：现在只有一个引擎，字段保留以兼容旧接口。"""
    from . import asr_ext, hardware

    av = asr_ext.available()
    return [
        {"key": "qwen3", "label": model_label(),
         # 显卡装不下就报 cpu：界面上「用显卡/用 CPU」不能写死
         "device": hardware.setup("asr")["device"],
         "available": bool(av.get("qwen3"))},
    ]


def get_engine(name: str | None = None) -> Qwen3Asr:
    """取识别后端。旧的 whisper/parakeet 任务名一律回落到 qwen3。"""
    global _engine
    key = (name or os.environ.get("SUBT_ASR") or DEFAULT_ENGINE).lower()
    if key not in ("", "auto", DEFAULT_ENGINE):
        log.info("引擎 %s 已移除，回落到 %s", key, DEFAULT_ENGINE)
    if _engine is None:
        _engine = Qwen3Asr()
    return _engine


def unload_all() -> None:
    """转录阶段结束调用：识别模型卸载，显存/内存一并交还。"""
    if _engine is not None:
        _engine.unload()
