"""识别文本的清洁工具：折叠 ASR 循环幻觉、切分超长行。

呼吸声、背景音乐等非语音片段会被识别模型"复读"成一整条
（嗯嗯嗯嗯… / ああ、ああ…，几百字）。这种行送进翻译会撑爆
max_tokens 引发重试风暴（GPU/CPU 长时间满载），字幕本身也没法看。
"""
from __future__ import annotations

import re

# 同一短单元（1-8 字）连续重复 ≥10 次 → 折叠成两遍 + 省略号
_REPEAT_RE = re.compile(r"(.{1,8}?)\1{9,}")

# 字幕里的句号不显示：中文「。」、全角「．」和英文「.」。
# 判定只看点两侧：紧挨着数字（3.14）或点（...、v1.2）就留着，
# 否则一律当断句记号删掉。逗号、问号、感叹号都不动——那些是语气。
_PERIOD_RE = re.compile(r"(?<![\d.])\.(?![\d.])|。|．")

# 句内标点优先级：句末标点最强，逗号顿号次之，空格最弱
_STRONG_BREAK = "。！？!?…；;"
_WEAK_BREAK = "，,、 "
_SOFT_BREAK = _STRONG_BREAK + _WEAK_BREAK

# 字幕单行上限：一行最多 30 个字符（中英日一视同仁，按 Unicode 字符数算）。
# 超过就按段数均分再切，尽量落在标点或空格上，实在没有断点才硬切。
SUBTITLE_MAX_LINE = 30


def strip_sentence_periods(text: str) -> str:
    """删掉字幕里的句号（中文「。」/「．」、英文「.」）。

    识别模型给的句号只是断句记号，字幕里默认不显示；问号、感叹号
    这类带语气的标点保留。小数点和省略号里的点绝不误伤
    （3.14 不能变 314）。
    """
    out = _PERIOD_RE.sub("", text or "")
    return re.sub(r"[ \t]{2,}", " ", out).strip()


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


def _best_cut(text: str, cur: int, ideal: int, lo: int, hi: int) -> int:
    """在 [lo, hi) 里挑一个尽量靠近 ideal 的断点。

    优先级：句末标点 → 逗号顿号空格 → 硬切。不把英文单词拦腰切断。
    lo 是下限：切点再早，剩下的字就放不进后面的段了。
    """
    n = len(text)
    hi = min(hi, n - 1)
    lo = max(cur + 1, lo, hi - 60)
    for chars in (_STRONG_BREAK, _WEAK_BREAK):
        best, best_d = None, None
        for i in range(lo, hi):
            if text[i] not in chars:
                continue
            d = abs(i + 1 - ideal)
            if best_d is None or d < best_d:
                best, best_d = i + 1, d
        if best is not None and best - cur <= (hi - cur):
            return best
    cut = min(max(ideal, lo), hi)
    # 硬切时避开拉丁单词内部：往回退到最近的空格
    if 0 < cut < n and text[cut].isascii() and text[cut].isalnum():
        for back in range(cut, max(cur, cut - 12), -1):
            if text[back - 1] == " ":
                return back
    return cut


def split_long_line(text: str, max_len: int = SUBTITLE_MAX_LINE) -> list[str]:
    """把没有句读的超长行切成 ≤max_len 的短句。

    按段数均分，而不是「装满 40 字就切」：后者会把 88 字的句子切成
    40 / 40 / 8，最后那 8 个字常常只剩一个「了」，断句看着就散。
    均分后再往最近的标点上靠，标点找不到才硬切。
    """
    text = (text or "").strip()
    if not text or len(text) <= max_len:
        return [text] if text else []

    n = len(text)
    k = (n + max_len - 1) // max_len          # 至少要几段
    target = n / k                             # 每段的理想长度

    parts: list[str] = []
    cur = 0
    for i in range(k - 1):
        ideal = cur + int(round(target))
        # hi：这一刀最晚能切到哪（不许超过一行上限，也要给后面的段留够位置）
        hi = min(cur + max_len, n - (k - 1 - i))
        # lo：这一刀最早能切到哪（否则剩下的字放不进后面的段，会切出 50 字的长行）
        lo = max(cur + 1, n - (k - 1 - i) * max_len)
        if hi <= cur + 1:                     # 理论上不会发生，兜底防死循环
            cut = min(n - 1, cur + max_len)
        else:
            cut = _best_cut(text, cur, ideal, lo, hi)
        parts.append(text[cur:cut].strip())
        cur = cut
        while cur < n and text[cur].isspace():
            cur += 1
    parts.append(text[cur:].strip())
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
