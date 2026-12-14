"""识别引擎注册：跑哪个由「模型设置」选中的权重决定。

- Qwen3-ASR（llama-server 侧车，Vulkan/CUDA）：主权重 + mmproj 投影；
- Fun-ASR-Nano（FunASR 的 llama.cpp 运行时，CPU）：encoder + LLM + FSMN-VAD。

旧方案的 Whisper（faster-whisper）与 Parakeet-ja（sherpa-onnx）已按需求移除；
识别、断句、拟声过滤等文本清洁逻辑统一在 asr_ext + textclean。

切换模型时调用方负责把两个引擎都停掉（`unload_all`）——否则旧侧车会一直占着显存。
"""
from __future__ import annotations

import logging
import os

from .asr_ext import CohereAsr, FunAsr, Qwen3Asr, model_label

log = logging.getLogger("subplayer.asr")

DEFAULT_ENGINE = "qwen3"

_engines: dict[str, object] = {}


def current_engine_key() -> str:
    """按当前选中的识别权重判断该起哪个引擎。

    扫不出模型（权重放在 models/ 之外）时按 qwen3 处理，和旧行为一致。
    """
    from . import models

    try:
        return models.asr_spec().get("engine") or DEFAULT_ENGINE
    except Exception:  # noqa: BLE001
        return DEFAULT_ENGINE


def engine_choices() -> list[dict]:
    """前端下拉用：一个引擎一条，键固定 `qwen3`（旧客户端只认这个键）。

    真正选哪个由模型设置决定，这里只报「现在跑的是什么」。
    """
    eng = get_engine()
    return [
        {"key": "qwen3", "label": getattr(eng, "label", None) or model_label(),
         # 显卡装不下就报 cpu：界面上「用显卡/用 CPU」不能写死
         "device": eng.device,
         "available": bool(getattr(eng, "ready", False))},
    ]


def get_engine(name: str | None = None):
    """取当前识别后端。

    `name` 只为兼容旧调用（任务里存着 `asr_engine` 字段）：以前它决定引擎，
    现在引擎跟着模型设置走，只有显式写 `funasr` 才强制——正常路径一律看当前权重。
    """
    env = (os.environ.get("SUBT_ASR") or "").strip().lower()
    forced = (name or "").strip().lower()
    keys = ("qwen3", "funasr", "cohere")
    key = env if env in keys else ("funasr" if forced == "funasr" else current_engine_key())
    if key not in keys:
        log.info("引擎 %s 已移除，按当前模型设置选择", key)
        key = current_engine_key()
    eng = _engines.get(key)
    if eng is None:
        if key == "funasr":
            eng = FunAsr()
        elif key == "cohere":
            eng = CohereAsr()
        else:
            eng = Qwen3Asr()
        _engines[key] = eng
    return eng


def unload_all() -> bool:
    """转录阶段结束 / 切换模型时调用：停掉所有引擎，显存内存一并交还。

    返回是否真的停掉了什么，调用方用来说明「停掉了识别侧车」。
    """
    stopped = False
    for eng in list(_engines.values()):
        proc = getattr(eng, "_proc", None)
        try:
            if proc is not None and proc.poll() is None:
                stopped = True
            eng.unload()
        except Exception:  # noqa: BLE001
            pass
    return stopped
