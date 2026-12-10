"""字幕格式化：ASS / SRT / VTT / TTML / JSON / Markdown 输出 + 播放器排版。

双语顺序统一为「译文在上、原文在下」，中文用户看到的就是中文在上、外语在下。

ASS 走港片路线：字号小、描边细、贴底边，尽量不占画面。
**所有样式参数只在 STYLE_DEFAULTS 里定义一次**：ASS 导出、网页播放器的
字幕叠加层（GET /api/subtitle-style）、Rust 播放器（拉 ASS 流）都从这儿取，
断句则统一复用 layout_segments()，保证「屏幕上看到的」和「导出的 ASS」一致。

六种格式的分工（别凭喜好加，各有各的用处）：
- ASS：带样式，播放器/压制用；
- SRT：兼容性兜底，什么都能读；
- VTT：网页 `<track>` 直读，浏览器内嵌字幕唯一选项；
- TTML：广播电视/流媒体（IMSC）交换用；
- JSON：给脚本和下游程序，**保留原始文本不折行**；
- Markdown：给人看、给人改，表格形式对照审校。
"""
from __future__ import annotations

import json
import os
import re

from .textclean import strip_sentence_periods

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
ASS_WRAP_CJK = 40         # 中文行宽（字）：和转录的单行上限对齐，一行说完不折行
ASS_WRAP_LATIN = 40       # 西文行宽（字符）：同上，40 字符内保持一行

# 旧版默认的折行宽度：升级时见到这两个值就当作「没调过」，换成上面的新默认。
# 否则 load 出来的老样式还会把 40 字的行折成两行。
_LEGACY_WRAP = {"wrap_cjk": 30, "wrap_latin": 70}

# ---- 唯一的样式真源 ----
# 网页播放器从 /api/subtitle-style 拿这一份；ASS 导出和 Rust 播放器
# （拉 /subtitles.ass）也用它。改这里就是改全套，不会两边不一致。
STYLE_DEFAULTS = {
    "font": ASS_FONT,
    "fs_main": ASS_FS_MAIN,
    "fs_sub": ASS_FS_SUB,
    "outline_main": ASS_OUTLINE_MAIN,
    "outline_sub": ASS_OUTLINE_SUB,
    "shadow_main": ASS_SHADOW_MAIN,
    "shadow_sub": ASS_SHADOW_SUB,
    "margin_v": ASS_MARGIN_V,
    "margin_lr": ASS_MARGIN_LR,
    "wrap_cjk": ASS_WRAP_CJK,
    "wrap_latin": ASS_WRAP_LATIN,
}

# 可调的数值项：范围 + 是否取整。滑块拖到头也不会拖出离谱的值。
STYLE_BOUNDS = {
    "fs_main": (20, 72, True),
    "fs_sub": (16, 72, True),
    "outline_main": (0, 8, False),
    "outline_sub": (0, 8, False),
    "shadow_main": (0, 8, False),
    "shadow_sub": (0, 8, False),
    "margin_v": (0, 200, True),
    "margin_lr": (0, 400, True),
    "wrap_cjk": (10, 120, True),
    "wrap_latin": (20, 200, True),
}

_style = dict(STYLE_DEFAULTS)
_style_rev = 1


def get_style() -> dict:
    """当前生效的样式（副本，改它不会影响模块状态）。"""
    return dict(_style)


def style_rev() -> int:
    """样式版本号：每次真的改了才 +1，用来给 ASS 的 ETag 添料。

    播放器靠它判断「内容没变」——只改字号不改文本时，ETag 必须变，
    否则网页改完样式，Rust 播放器那边一直回 304，画面永远不更新。
    """
    return _style_rev


def update_style(patch: dict) -> dict:
    """按 patch 改样式：数值钳到合法范围内，未知键报错。

    钳而不是抛：滑块/手输都可能擦边，让它们老实停在边界上比弹错误友好。
    """
    global _style, _style_rev
    st = dict(_style)
    for key, val in (patch or {}).items():
        if key == "font":
            if not isinstance(val, str):
                raise ValueError("font 必须是字符串")
            val = val.strip()
            if not 1 <= len(val) <= 64:
                raise ValueError("font 长度需在 1~64 之间")
            st["font"] = val
            continue
        if key not in STYLE_BOUNDS:
            raise ValueError(f"未知的样式项：{key}")
        lo, hi, as_int = STYLE_BOUNDS[key]
        if isinstance(val, bool) or not isinstance(val, (int, float)):
            raise ValueError(f"{key} 必须是数字")
        num = float(val)
        if num != num:  # NaN
            raise ValueError(f"{key} 不能是 NaN")
        num = min(max(num, lo), hi)
        st[key] = int(round(num)) if as_int else round(num, 2)
    if st != _style:
        _style = st
        _style_rev += 1
    return dict(_style)


def reset_style() -> dict:
    """恢复默认样式（界面上「恢复默认」按钮用）。"""
    global _style, _style_rev
    if _style != STYLE_DEFAULTS:
        _style = dict(STYLE_DEFAULTS)
        _style_rev += 1
    return dict(_style)


def load_style_file(path: str) -> bool:
    """从 JSON 文件读回上次保存的样式；文件不在或内容不对就保持默认。"""
    try:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError):
        return False
    if not isinstance(data, dict):
        return False
    try:
        patch = {k: v for k, v in data.items() if k in STYLE_DEFAULTS}
        # 旧默认的折行宽度不算「用户调过」：直接升到当前默认，
        # 不然升级后 40 字的行还是会被折成两行。
        for key, old in _LEGACY_WRAP.items():
            if patch.get(key) == old and STYLE_DEFAULTS[key] != old:
                patch[key] = STYLE_DEFAULTS[key]
        update_style(patch)
    except ValueError:
        return False
    return True


def save_style_file(path: str) -> bool:
    """把当前样式写到 JSON 文件；写不了也不该让接口挂掉。"""
    try:
        os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
        tmp = path + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(get_style(), f, ensure_ascii=False, indent=2)
        os.replace(tmp, path)
        return True
    except OSError:
        return False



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


def layout_segment(seg: dict, mode: str = "bilingual", brace_escape: bool = True) -> dict:
    """把一条字幕排成「主行 + 副行」。

    双语顺序统一为译文在上、原文在下；断句走同一套行宽规则。
    ASS 生成、SRT 生成、播放器渲染都从这里取结果——排版纪律只定义一次，
    不会出现「导出的 ASS 是一种折行、播放器里是另一种」。

    brace_escape 只管 ASS：`{` `}` 在 ASS 里是覆盖标签的定界符，必须换掉，
    否则一句台词能把整份字幕的样式改掉。VTT/TTML 这些格式里花括号是普通
    字符，跟着换会把用户的原文改错，所以它们传 False。
    """
    src = (seg.get("text") or "").strip()
    tgt = (seg.get("translation") or "").strip()
    # 展示层兜底：数据和译文里残留的句号（老任务、模型漏带的）在这里统一抹掉，
    # 保证「画面上的字」和「字幕表里的字」是同一套标点纪律。
    if src:
        src = strip_sentence_periods(src)
    if tgt:
        tgt = strip_sentence_periods(tgt)
    if brace_escape:
        src = src.replace("{", "(").replace("}", ")")
        tgt = tgt.replace("{", "(").replace("}", ")")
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


def segments_sig(segments: list[dict]) -> int:
    """整表内容签名（FNV-1a 32 位）：文本、译文、时间任一改动都会变。

    ASS 的 ETag 需要它。条数、状态、偏移都没变、只改了一个错字或把某句
    挪了 0.1 秒时，没有签名的话播放器会一直收到 304，改完看不到效果。
    """
    h = 2166136261
    for s in segments:
        for ch in (s.get("text") or ""):
            h = ((h ^ ord(ch)) * 16777619) & 0xFFFFFFFF
        h = ((h ^ 0x1F) * 16777619) & 0xFFFFFFFF
        for ch in (s.get("translation") or ""):
            h = ((h ^ ord(ch)) * 16777619) & 0xFFFFFFFF
        h = ((h ^ 0x1E) * 16777619) & 0xFFFFFFFF
        for v in (s.get("start"), s.get("end")):
            ms = int(round(float(v or 0.0) * 1000))
            for i in range(4):
                h = ((h ^ ((ms >> (i * 8)) & 0xFF)) * 16777619) & 0xFFFFFFFF
    return h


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


def vtt_time(sec: float) -> str:
    """WebVTT 的时间戳：毫秒用点号，和 SRT 的逗号不一样（浏览器只吃这个）。"""
    if sec < 0:
        sec = 0
    ms = int(round(sec * 1000))
    h, ms = divmod(ms, 3600_000)
    m, ms = divmod(ms, 60_000)
    s, ms = divmod(ms, 1000)
    return f"{h:02d}:{m:02d}:{s:02d}.{ms:03d}"


ttml_time = vtt_time


def _vtt_escape(text: str) -> str:
    """VTT 文本体的转义。

    除了 `&` `<` `>` 这三个实体，还要挡掉两种能把文件搞坏的东西：
    行内的 `-->`（会被当成新的时间轴）和空行（会把一个 cue 断成两个）。
    先把 `>` 换成 `&gt;`，`-->` 就自然消失了，不用单独处理。
    """
    text = text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    return re.sub(r"\n\s*\n+", "\n", text)


def _xml_escape(text: str) -> str:
    return (
        text.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace('"', "&quot;")
        .replace("'", "&apos;")
    )


def build_vtt(segments: list[dict], mode: str = "bilingual") -> str:
    """WebVTT：浏览器 `<track src="x.vtt">` 直接吃，网页内嵌字幕的唯一选择。

    双语和 SRT 一致（译文在上、原文在下），同一 cue 里换行。
    不写 cue 编号：编号只是给人调试用的，省略掉下游播放器也不会挑食。
    """
    out = ["WEBVTT", ""]
    for seg in segments:
        lay = layout_segment(seg, mode, brace_escape=False)
        body = lay["main"] + ("\n" + lay["sub"] if lay["sub"] else "")
        out.append(f"{vtt_time(lay['start'])} --> {vtt_time(lay['end'])}")
        out.append(_vtt_escape(body))
        out.append("")
    return "\n".join(out)


def build_ttml(segments: list[dict], mode: str = "bilingual", lang: str = "") -> str:
    """TTML（IMSC 风格）：广电/流媒体交换格式。

    只出最小骨架——`<p>` + `<br/>`，不带 styling/region。样式各家平台
    自己定，硬塞一套 region 反而会被判成不合规。
    """
    lang_attr = f' xml:lang="{_xml_escape(lang)}"' if lang else ""
    lines = []
    for seg in segments:
        lay = layout_segment(seg, mode, brace_escape=False)
        body = _xml_escape(lay["main"])
        if lay["sub"]:
            body += "<br/>" + _xml_escape(lay["sub"])
        lines.append(
            f'      <p begin="{ttml_time(lay["start"])}" '
            f'end="{ttml_time(lay["end"])}">{body}</p>'
        )
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        f'<tt xmlns="http://www.w3.org/ns/ttml"{lang_attr}>\n'
        "  <body>\n"
        "    <div>\n" + "\n".join(lines) + "\n"
        "    </div>\n"
        "  </body>\n"
        "</tt>\n"
    )


def build_json(segments: list[dict], mode: str = "bilingual") -> str:
    """给程序用的 JSON：**原始文本，不折行、不消毒**。

    电影字幕的换行是为了在屏幕上好看，对下游是纯噪音；脚本要的是
    「一句一条，时间精确到毫秒」。按 mode 决定带哪些字段，结构保持稳定。
    """
    want_text = mode in ("source", "bilingual")
    want_tr = mode in ("target", "bilingual")
    items = []
    for i, seg in enumerate(segments, 1):
        item = {
            "index": i,
            "start": round(float(seg.get("start") or 0.0), 3),
            "end": round(float(seg.get("end") or 0.0), 3),
        }
        if want_text:
            item["text"] = seg.get("text") or ""
        if want_tr:
            item["translation"] = seg.get("translation") or ""
        items.append(item)
    return json.dumps(
        {"version": 1, "mode": mode, "segments": items},
        ensure_ascii=False,
        indent=2,
    ) + "\n"


def _md_cell(text: str) -> str:
    """表格单元格：转义 HTML/竖线，换行在 Markdown 表格里只能用 <br>。

    先转义再拼 `<br>`，否则自己加的那个标签也会被转掉。
    """
    t = text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    return t.replace("|", "\\|").replace("\n", "<br>").strip()


def build_markdown(segments: list[dict], mode: str = "bilingual") -> str:
    """Markdown 表格：给人对照审校用（导出、贴進 issue、交给译者改）。"""
    cols = ["#", "时间"]
    if mode in ("source", "bilingual"):
        cols.append("原文")
    if mode in ("target", "bilingual"):
        cols.append("译文")
    rows = [
        "| " + " | ".join(cols) + " |",
        "|" + "|".join(" --- " for _ in cols) + "|",
    ]
    for i, seg in enumerate(segments, 1):
        start = float(seg.get("start") or 0.0)
        end = float(seg.get("end") or 0.0)
        cells = [str(i), f"{vtt_time(start)} – {vtt_time(end)}"]
        if mode in ("source", "bilingual"):
            cells.append(_md_cell(seg.get("text") or ""))
        if mode in ("target", "bilingual"):
            cells.append(_md_cell(seg.get("translation") or ""))
        rows.append("| " + " | ".join(cells) + " |")
    return "\n".join(rows) + "\n"


def _wrap_by_script(text: str) -> str:
    """按语种选行宽折行（中日韩 30 字 / 西文 70 字，最多两行）。

    ASS 和 SRT 共用同一套行宽规则，保证两种格式导出的断句一致；
    行宽取自当前样式，改了样式导出也跟着变。
    """
    text = text.strip()
    if not text:
        return text
    limit = _style["wrap_cjk"] if CJK_RE.search(text) else _style["wrap_latin"]
    return wrap_text(text, limit)


def _ass_wrap(text: str) -> str:
    """按 ASS 行宽折行，用 \\N 连接。"""
    return _wrap_by_script(text).replace("\n", "\\N")


def _ass_text(main: str, sub: str) -> str:
    """主行 + 副行（副行用 \\r 切回 Sub 样式，字号小一档）。"""
    if not sub:
        return _ass_wrap(main)
    return _ass_wrap(main) + "\\N{\\rSub}" + _ass_wrap(sub)


def build_ass(segments: list[dict], mode: str = "bilingual", font: str | None = None) -> str:
    st = _style
    font = font or st["font"]
    header = f"""[Script Info]
Title: SubPlayer
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080
WrapStyle: 2
ScaledBorderAndShadow: yes

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Main,{font},{st['fs_main']},&H00FFFFFF,&H00FFFFFF,&H00000000,&H80000000,-1,0,0,0,100,100,0.3,0,1,{st['outline_main']},{st['shadow_main']},2,{st['margin_lr']},{st['margin_lr']},{st['margin_v']},1
Style: Sub,{font},{st['fs_sub']},&H00FFFFFF,&H00FFFFFF,&H00000000,&H80000000,0,0,0,0,100,100,0.3,0,1,{st['outline_sub']},{st['shadow_sub']},2,{st['margin_lr']},{st['margin_lr']},{st['margin_v']},1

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


# ---------- 导出格式总表 ----------
#
# 扩展名 / MIME / 是否带 BOM 只在这里写一次：下载接口和「存到视频同目录」
# 都查这张表，免得两边各写一遍、加格式时漏掉一处。
#
# BOM 只给 ASS 和 SRT：Windows 上的老播放器（PotPlayer 等）靠 BOM 判 UTF-8，
# 少了会显示成乱码。VTT / TTML / JSON / Markdown 反过来——BOM 会让
# 浏览器的 `<track>` 和 JSON 解析器把开头几个字节当成内容。
FORMAT_META: dict[str, tuple[str, str, bool]] = {
    "ass": ("ass", "text/x-ssa; charset=utf-8", True),
    "srt": ("srt", "application/x-subrip; charset=utf-8", True),
    "vtt": ("vtt", "text/vtt; charset=utf-8", False),
    "ttml": ("ttml", "application/ttml+xml; charset=utf-8", False),
    "json": ("json", "application/json; charset=utf-8", False),
    "md": ("md", "text/markdown; charset=utf-8", False),
}

EXPORT_FORMATS = tuple(FORMAT_META)


def build_subtitle(segments: list[dict], mode: str = "bilingual", fmt: str = "ass") -> str:
    """按格式生成字幕正文。未知格式抛 ValueError（接口层应提前挡掉）。"""
    builders = {
        "ass": build_ass,
        "srt": build_srt,
        "vtt": build_vtt,
        "ttml": build_ttml,
        "json": build_json,
        "md": build_markdown,
    }
    try:
        fn = builders[fmt]
    except KeyError:
        raise ValueError(f"不支持的格式：{fmt}") from None
    return fn(segments, mode)
