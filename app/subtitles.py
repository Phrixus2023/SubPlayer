"""字幕格式化：SRT / ASS 输出 + 播放器排版。

双语顺序统一为「译文在上、原文在下」，中文用户看到的就是中文在上、外语在下。

ASS 走港片路线：字号小、描边细、贴底边，尽量不占画面。
播放器里的字幕叠加层用同一套参数（字号 36/30、描边 1.8/1.5、贴底 30，按 1080p 基准缩放），
断句则直接复用 layout_segments()，保证「屏幕上看到的」和「导出的 ASS」一致。
"""
from __future__ import annotations

import re

CJK_RE = re.compile(r"[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uac00-\ud7af]")
PUNCT_END = ".!?。！？…"

# 港片式字幕参数（基准 1920x1080）
ASS_FONT = "Microsoft YaHei"
ASS_FS_MAIN = 36          # 主行（译文）字号，1080p 下约占画面高度 3.3%
ASS_FS_SUB = 30           # 副行（原文）字号，略小一档
ASS_OUTLINE_MAIN = 1.8    # 细黑边，不要那种粗壮的描边
ASS_OUTLINE_SUB = 1.5
ASS_SHADOW_MAIN = 0.8
ASS_SHADOW_SUB = 0.6
ASS_MARGIN_V = 30         # 距底边，贴近但不顶到边
ASS_MARGIN_LR = 80
ASS_WRAP_CJK = 30         # 中文行宽（字），尽量一行说完
ASS_WRAP_LATIN = 70       # 西文行宽（字符），一行为主，避免凑成三行


def srt_time(sec: float) -> str:
    if sec < 0:
        sec = 0
    ms = int(round(sec * 1000))
    h, ms = divmod(ms, 3600_000)
    m, ms = divmod(ms, 60_000)
    s, ms = divmod(ms, 1000)
    return f"{h:02d}:{m:02d}:{s:02d},{ms:03d}"


def ass_time(sec: float) -> str:
    if sec < 0:
        sec = 0
    cs = int(round(sec * 100))
    h, cs = divmod(cs, 3600 * 100)
    m, cs = divmod(cs, 60 * 100)
    s, cs = divmod(cs, 100)
    return f"{h:d}:{m:02d}:{s:02d}.{cs:02d}"


def wrap_text(text: str, limit: int | None = None) -> str:
    """折成最多两行；中日韩文本按更窄的行宽折。"""
    text = text.strip()
    if not text:
        return text
    if limit is None:
        limit = 20 if CJK_RE.search(text) else 42
    if len(text) <= limit:
        return text
    mid = len(text) // 2
    best = mid
    for off in range(0, max(1, len(text) // 3)):
        for cand in (mid - off, mid + off):
            if 0 < cand < len(text) and text[cand] in " ，,、;；:：":
                best = cand + 1
                break
        else:
            continue
        break
    return text[:best].strip() + "\n" + text[best:].strip()


def wrap_body(body: str, limit: int | None = None) -> str:
    """双语字幕按行分别折行。"""
    return "\n".join(wrap_text(line, limit) for line in body.split("\n"))


def layout_segment(seg: dict, mode: str = "bilingual") -> dict:
    """把一条字幕排成「主行 + 副行」。

    双语顺序统一为译文在上、原文在下；断句走同一套行宽规则。
    ASS 生成、SRT 生成、播放器渲染都从这里取结果——排版纪律只定义一次，
    不会出现「导出的 ASS 是一种折行、播放器里是另一种」。
    """
    src = (seg.get("text") or "").strip().replace("{", "(").replace("}", ")")
    tgt = (seg.get("translation") or "").strip().replace("{", "(").replace("}", ")")
    if mode == "target":
        main, sub = _wrap_by_script(tgt or src), ""
    elif mode == "bilingual" and tgt:
        main, sub = _wrap_by_script(tgt), _wrap_by_script(src)
    else:
        main, sub = _wrap_by_script(src), ""
    return {"start": float(seg.get("start") or 0.0), "end": float(seg.get("end") or 0.0),
            "main": main, "sub": sub}


def layout_segments(segments: list[dict], mode: str = "bilingual") -> list[dict]:
    """整批字幕的排版结果，给播放器的字幕叠加层用。"""
    return [layout_segment(s, mode) for s in segments]


def apply_offset(segments: list[dict], offset: float) -> list[dict]:
    """把整条时间轴平移 offset 秒。

    只给「把字幕喂给外部播放器」的接口用：外部播放器没有偏移的概念，
    时间轴必须在生成时就校正好。网页播放器不一样——它自己存着偏移量、
    渲染时现算，所以别在这儿给它用（会偏移两次）。
    """
    if not offset:
        return segments
    out = []
    for s in segments:
        d = dict(s)
        d["start"] = float(d.get("start") or 0.0) + offset
        d["end"] = float(d.get("end") or 0.0) + offset
        out.append(d)
    return out


def build_srt(segments: list[dict], mode: str = "bilingual") -> str:
    """mode: source | target | bilingual（双语时译文在上、原文在下）

    SRT 是纯文本格式，存不下字号/描边/位置（那只有 ASS 能控制），
    这里把 ASS 的排版纪律带过来：同一套行宽折行、双语顺序一致，
    保证两种格式断句观感一致。
    """
    out = []
    for i, seg in enumerate(segments, 1):
        lay = layout_segment(seg, mode)
        body = lay["main"] + ("\n" + lay["sub"] if lay["sub"] else "")
        out.append(
            f"{i}\n{srt_time(lay['start'])} --> {srt_time(lay['end'])}\n{body}\n"
        )
    return "\n".join(out)


def _wrap_by_script(text: str) -> str:
    """按语种选行宽折行（中日韩 30 字 / 西文 70 字，最多两行）。

    ASS 和 SRT 共用同一套行宽规则，保证两种格式导出的断句一致。
    """
    text = text.strip()
    if not text:
        return text
    limit = ASS_WRAP_CJK if CJK_RE.search(text) else ASS_WRAP_LATIN
    return wrap_text(text, limit)


def _ass_wrap(text: str) -> str:
    """按 ASS 行宽折行，用 \\N 连接。"""
    return _wrap_by_script(text).replace("\n", "\\N")


def _ass_text(main: str, sub: str) -> str:
    """主行 + 副行（副行用 \\r 切回 Sub 样式，字号小一档）。"""
    if not sub:
        return _ass_wrap(main)
    return _ass_wrap(main) + "\\N{\\rSub}" + _ass_wrap(sub)


def build_ass(segments: list[dict], mode: str = "bilingual", font: str = ASS_FONT) -> str:
    header = f"""[Script Info]
Title: subtrans
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080
WrapStyle: 2
ScaledBorderAndShadow: yes

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Main,{font},{ASS_FS_MAIN},&H00FFFFFF,&H00FFFFFF,&H00000000,&H80000000,-1,0,0,0,100,100,0.3,0,1,{ASS_OUTLINE_MAIN},{ASS_SHADOW_MAIN},2,{ASS_MARGIN_LR},{ASS_MARGIN_LR},{ASS_MARGIN_V},1
Style: Sub,{font},{ASS_FS_SUB},&H00FFFFFF,&H00FFFFFF,&H00000000,&H80000000,0,0,0,0,100,100,0.3,0,1,{ASS_OUTLINE_SUB},{ASS_SHADOW_SUB},2,{ASS_MARGIN_LR},{ASS_MARGIN_LR},{ASS_MARGIN_V},1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
"""
    lines = []
    for seg in segments:
        # 排版与断句统一走 layout_segment（与播放器共用），花括号在那边已消毒
        lay = layout_segment(seg, mode)
        body = _ass_text(lay["main"], lay["sub"])
        lines.append(
            f"Dialogue: 0,{ass_time(lay['start'])},{ass_time(lay['end'])},Main,,0,0,0,,{body}"
        )
    return header + "\n".join(lines) + "\n"
