"""识别文本的清洁工具：折叠 ASR 循环幻觉、切分超长行。

呼吸声、背景音乐等非语音片段会被识别模型"复读"成一整条
（嗯嗯嗯嗯… / ああ、ああ…，几百字）。这种行送进翻译会撑爆
max_tokens 引发重试风暴（GPU/CPU 长时间满载），字幕本身也没法看。
"""
from __future__ import annotations

import re

# 同一短单元（1-8 字）连续重复 ≥10 次 → 折叠成两遍 + 省略号
_REPEAT_RE = re.compile(r"(.{1,8}?)\1{9,}")

# 句内标点优先级：先按句号切，再逗号、顿号，最后空格
_SOFT_BREAK = "。！？!?…；;，,、 "


def collapse_repeats(text: str) -> str:
    """把同一短单元连续重复 ≥10 次的循环幻觉折叠掉。

    嗯嗯嗯嗯…(50 次) → 嗯嗯…；ああ、ああ、…(155 次) → ああ、ああ、…
    合法的重复（比如笑声"哈哈哈"）最多保留两遍，字幕语境下可接受。
    """
    out = (text or "").strip()
    if not out:
        return out
    prev = None
    while prev != out:          # 替换后相邻的重复可能再拼成新的，循环到稳定
        prev = out
        out = _REPEAT_RE.sub(lambda m: m.group(1) * 2 + "…", out)
    return out


def split_long_line(text: str, max_len: int = 100) -> list[str]:
    """把没有句读的超长行按标点/长度切成 ≤max_len 的短句。

    歌词、旁白等没有句号的内容只靠 split_text 切不开，
    不切的话单条翻译要生成上千 token。
    """
    text = (text or "").strip()
    if not text or len(text) <= max_len:
        return [text] if text else []

    parts: list[str] = []
    rest = text
    while len(rest) > max_len:
        # 在前 max_len 字里从后往前找最晚的软断点，找不到就硬切
        cut = max_len
        for i in range(min(max_len, len(rest) - 1), max_len // 2, -1):
            if rest[i] in _SOFT_BREAK:
                cut = i + 1
                break
        parts.append(rest[:cut].strip())
        rest = rest[cut:].strip()
    if rest:
        parts.append(rest)
    return [p for p in parts if p]


# 呻吟/喘息/咳嗽这类非语音，识别出来只会是拟声词的排列组合（日中皆然）。
# 整行全由这些字符组成且达到一定长度时，作为字幕噪音丢弃。
_FILLER_CHARS = set("嗯啊唔哦噢呀哎哟欸诶喔呜唉"
                    "あいうえおんっやゆよわーぁぃぅぇぉ"
                    "、。，,．.！!？?…～~·ー")


def is_filler_noise(text: str, min_chars: int = 4) -> bool:
    """整行都是拟声词（≥min_chars 个）→ True。

    短的"嗯。""哟。"保留（可能是真实应答台词），
    长的"嗯，嗯，嗯，嗯，啊！"、"うんうんうんああ"整体丢弃。
    """
    core = [c for c in (text or "").strip() if not c.isspace()]
    if len(core) < min_chars:
        return False
    return all(c in _FILLER_CHARS for c in core)
