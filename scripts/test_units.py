"""纯函数单元测试：字幕格式化、翻译解析、分句与时间分配。

运行：.venv\\Scripts\\python.exe scripts\\test_units.py
"""
from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from app.subtitles import (  # noqa: E402
    EXPORT_FORMATS, FORMAT_META, STYLE_DEFAULTS, ass_time, build_ass,
    build_json, build_markdown, build_srt, build_subtitle, build_ttml,
    build_vtt, get_style, reset_style, srt_time, update_style, vtt_time,
    wrap_text,
)

# 本机存过自定义样式时，测试要的是默认值那套断言：先复位（只改进程内存，不落盘）
reset_style()
from app.translator import _parse_numbered  # noqa: E402
from app.asr_ext import distribute_on_speech, split_text  # noqa: E402
from app.textclean import collapse_repeats, is_filler_noise, split_long_line  # noqa: E402

PASS = 0


def ok(name: str, cond: bool, detail: str = "") -> None:
    global PASS
    if not cond:
        raise AssertionError(f"{name}: {detail}")
    PASS += 1
    print(f"  ok  {name}")


def _raises(fn) -> bool:
    """跑一下，有没有抛异常（要断言「该报错的地方真的报错」）。"""
    try:
        fn()
    except Exception:  # noqa: BLE001
        return True
    return False


# ---- 时间格式 ----
ok("srt_time", srt_time(3661.5) == "01:01:01,500")
ok("srt_time 负数钳零", srt_time(-1) == "00:00:00,000")
ok("ass_time", ass_time(3661.234) == "1:01:01.23")
ok("ass_time 负数钳零", ass_time(-0.5) == "0:00:00.00")

# ---- SRT：双语时译文在上、原文在下 ----
segs = [{"start": 1.0, "end": 2.0, "text": "Hello", "translation": "你好"}]
srt = build_srt(segs, mode="bilingual")
ok("SRT 双语顺序", "你好\nHello" in srt, srt)
ok("SRT 译文模式", build_srt(segs, mode="target").splitlines()[2] == "你好")
ok("SRT 原文模式", build_srt(segs, mode="source").splitlines()[2] == "Hello")
long_segs = [{"start": 1.0, "end": 2.0,
              "text": "这是一段特别长的中日韩混合字幕内容" * 4,
              "translation": "A very long latin subtitle line " * 3}]
srt_long = build_srt(long_segs, mode="bilingual")
blocks = srt_long.strip().split("\n\n")[-1].split("\n")
body_lines = blocks[2:]
ok("SRT 长行按语种折行(最多两行/条)",
   all(0 < len(x) <= 70 for x in body_lines) and len(body_lines) <= 4, srt_long)

# ---- ASS：双语两段式 + 花括号消毒 ----
ass = build_ass([{"start": 1.0, "end": 2.0, "text": "{x}Hi", "translation": "你好"}], mode="bilingual")
ok("ASS 译文在上", "Dialogue: 0,0:00:01.00,0:00:02.00,Main,,0,0,0,,你好\\N{\\rSub}(x)Hi" in ass, ass)
ok("ASS 花括号消毒", "{x}" not in ass and "(x)" in ass)
ok("ASS 港片字号", "Style: Main,Microsoft YaHei,36," in ass and "Style: Sub,Microsoft YaHei,30," in ass)

# ---- VTT：浏览器 <track> 直读，时间用点号 ----
ok("vtt_time 用点号毫秒", vtt_time(3661.5) == "01:01:01.500")
vtt = build_vtt(segs, mode="bilingual")
ok("VTT 头", vtt.startswith("WEBVTT\n\n"), vtt)
ok("VTT 时间轴", "00:00:01.000 --> 00:00:02.000" in vtt, vtt)
ok("VTT 双语顺序", "你好\nHello" in vtt, vtt)
# 文本里的 --> 会把 cue 截断，行内空行会拆成两个 cue
vtt_bad = build_vtt([{"start": 0, "end": 1, "text": "a --> b\n\nc", "translation": ""}])
# 前 3 行是 WEBVTT 头 + 空行 + 时间轴，正文从第 4 行开始
body = "\n".join(vtt_bad.split("\n")[3:])
ok("VTT 挡掉正文里的 -->", "-->" not in body, vtt_bad)
ok("VTT 不留空行", "\n\n" not in body.strip("\n"), vtt_bad)
ok("VTT 不消毒花括号", "{" in build_vtt([{"start": 0, "end": 1, "text": "{x}", "translation": ""}]))

# ---- TTML：最小骨架 + XML 转义 ----
ttml = build_ttml([{"start": 1.0, "end": 2.5, "text": "a<b>&c", "translation": "你好"}],
                  mode="bilingual", lang="ja")
ok("TTML 根元素", 'xmlns="http://www.w3.org/ns/ttml"' in ttml and 'xml:lang="ja"' in ttml, ttml)
ok("TTML 时间与双语",
   'begin="00:00:01.000" end="00:00:02.500">你好<br/>a&lt;b&gt;&amp;c</p>' in ttml, ttml)
ok("TTML 不留未转义的尖括号", "<b>" not in ttml)

# ---- JSON：给程序用，原文本不折行不消毒 ----
js = build_json([{"start": 1.0004, "end": 2.5, "text": "a{b}", "translation": "你好"}], mode="bilingual")
import json as _json  # noqa: E402

doc = _json.loads(js)
ok("JSON 结构", doc["version"] == 1 and doc["mode"] == "bilingual" and len(doc["segments"]) == 1)
ok("JSON 时间取三位小数", doc["segments"][0]["start"] == 1.0)
ok("JSON 保留原始花括号", doc["segments"][0]["text"] == "a{b}")
ok("JSON 原文模式不带译文字段", "translation" not in _json.loads(build_json(segs, mode="source"))["segments"][0])
ok("JSON 译文模式不带原文字段", "text" not in _json.loads(build_json(segs, mode="target"))["segments"][0])

# ---- Markdown：审校表格 ----
md = build_markdown([{"start": 1.0, "end": 2.0, "text": "a|b", "translation": "你好"}])
ok("MD 表头", md.startswith("| # | 时间 | 原文 | 译文 |"), md)
ok("MD 竖线转义", "a\\|b" in md, md)
ok("MD 时间列", "00:00:01.000 – 00:00:02.000" in md, md)
ok("MD 原文模式只有一列正文",
   build_markdown(segs, mode="source").splitlines()[0] == "| # | 时间 | 原文 |")

# ---- 格式总表：扩展名/MIME/BOM 只有一处定义 ----
ok("格式清单", set(EXPORT_FORMATS) == {"ass", "srt", "vtt", "ttml", "json", "md"})
ok("BOM 只给 ASS/SRT", [f for f in EXPORT_FORMATS if FORMAT_META[f][2]] == ["ass", "srt"])
ok("build_subtitle 走对应格式", build_subtitle(segs, "bilingual", "vtt").startswith("WEBVTT"))
ok("build_subtitle 认不出的格式要报错", _raises(lambda: build_subtitle(segs, "bilingual", "docx")))

# ---- 下载接口：扩展名 / MIME / BOM 全按 FORMAT_META 走 ----
from app import main as _main  # noqa: E402


class _FakeJob:
    source_name = "demo.mp4"


for _fmt in EXPORT_FORMATS:
    _r = _main._subtitle_response(_FakeJob(), segs, "bilingual", _fmt)
    _ext, _mime, _bom = FORMAT_META[_fmt]
    ok(f"下载 {_fmt}：扩展名", _r.headers["content-disposition"].endswith(f"demo.zh.{_ext}"),
       _r.headers["content-disposition"])
    ok(f"下载 {_fmt}：MIME", _r.media_type == _mime, _r.media_type)
    ok(f"下载 {_fmt}：BOM {'有' if _bom else '无'}",
       (_r.body[:3] == b"\xef\xbb\xbf") == _bom)

# ---- 字幕样式：唯一真源，改了导出和播放器一起变 ----
ok("样式默认值", get_style() == STYLE_DEFAULTS, get_style())
_style_copy = get_style()
_style_copy["fs_main"] = 99
ok("get_style 返回副本", get_style()["fs_main"] == 36)
update_style({"fs_main": 44, "margin_v": 55})
ok("ASS 用当前样式",
   "Style: Main,Microsoft YaHei,44," in build_ass(segs, mode="target")
   and ",80,80,55,1" in build_ass(segs, mode="target"))
ok("样式数值钳到范围内", update_style({"fs_main": 999})["fs_main"] == 72)
ok("负数钳到下限", update_style({"outline_main": -3})["outline_main"] == 0)
_raised = False
try:
    update_style({"bogus": 1})
except ValueError:
    _raised = True
ok("未知样式项报错", _raised)
reset_style()
ok("恢复默认样式", get_style() == STYLE_DEFAULTS, get_style())

# ---- 折行 ----
ok("折行 CJK 窄行宽", len(wrap_text("一" * 40).splitlines()) == 2)
ok("折行 短文本不动", wrap_text("hello") == "hello")

# ---- 翻译编号解析 ----
got = _parse_numbered("1. 甲\n2. 乙\n3. 丙", 3)
ok("编号解析", got == ["甲", "乙", "丙"], str(got))
got = _parse_numbered("1. 甲\n2. 乙第二行\n续行\n3. 丙", 3)
ok("折行并入上一条", got == ["甲", "乙第二行 续行", "丙"], str(got))
got = _parse_numbered("上文不编号，应被忽略\n1. 甲\n2. 乙", 2)
ok("编号前的散行忽略", got == ["甲", "乙"], str(got))
try:
    _parse_numbered("1. 甲", 2)
    ok("缺条目报错", False)
except ValueError:
    ok("缺条目报错", True)

# ---- 分句与时间分配 ----
parts = split_text("第一句。第二句！第三句？")
ok("标点分句", parts == ["第一句。", "第二句！", "第三句？"], str(parts))
out = distribute_on_speech(["甲" * 10, "乙"], [(0.0, 10.0)])
ok("按字数分配时长", abs(out[0]["end"] - out[0]["start"]) > abs(out[1]["end"] - out[1]["start"]))
ok("语音时间对齐", out[0]["start"] == 0.0 and abs(out[-1]["end"] - 10.0) < 0.3, str(out))

# ---- 循环幻觉折叠与超长行切分 ----
ok("折叠单字循环", collapse_repeats("嗯" * 50) == "嗯嗯…", collapse_repeats("嗯" * 50))
ok("折叠带标点循环", collapse_repeats("ああ、" * 155) == "ああ、ああ、…", collapse_repeats("ああ、" * 155))
ok("正常对话不动", collapse_repeats("今天天气真好。") == "今天天气真好。")
ok("笑声适度折叠", collapse_repeats("哈" * 15) == "哈哈…", collapse_repeats("哈" * 15))
parts = split_long_line("呃" + "，好" * 120, 100)
ok("无句读长行硬切", len(parts) >= 3 and all(len(p) <= 100 for p in parts), str([len(p) for p in parts]))
parts = split_long_line("第一句。第二句。" * 40, 100)
ok("带句读长行沿标点切", len(parts) >= 3 and all(len(p) <= 110 for p in parts), str([len(p) for p in parts]))
ok("短行不切", split_long_line("你好", 100) == ["你好"])

# ---- 流式翻译回调（打桩，不起真服务） ----
from app import translator as _mt  # noqa: E402

_orig_once, _orig_server = _mt._translate_once, _mt._server
_counter = {"n": 0}


def _fake_once(lines, tgt, timeout=180, context=None, on_line=None):
    out = []
    for _ in lines:
        _counter["n"] += 1
        out.append(f"T{_counter['n']}")
    if on_line:
        for i, t in enumerate(out):
            on_line(i, t)
    return out


class _FakeServer:
    def start(self):
        return True


try:
    _mt._translate_once = _fake_once
    _mt._server = _FakeServer()
    snaps = []
    _mt.translate_lines(["あ", "い", "う", "え", "お", "か"], tgt="zh",
                        progress=lambda d, t, p=None: snaps.append(list(p)))
finally:
    _mt._translate_once, _mt._server = _orig_once, _orig_server

ok("流式回调按条粒度", len(snaps) == 7, str(len(snaps)))  # 6 次逐条 + 1 次批末快照（短行同批）
ok("流式第一条到达", snaps[0] == ["T1", "", "", "", "", ""], str(snaps[0]))
ok("流式最终全填充", snaps[-1] == ["T1", "T2", "T3", "T4", "T5", "T6"], str(snaps[-1]))

# ---- 任务拆分器：按字数预算装车 ----
from app.translator import _pack_batches  # noqa: E402

mix = ["あ" * 100] * 5 + ["い" * 300] * 3 + ["う"] * 50
packed = _pack_batches(mix, 1059)
flat = [x for _, b in packed for x in b]
ok("装车顺序与覆盖", flat == mix)
ok("每批字数不超预算", all(sum(len(x) for x in b) <= 1059 for _, b in packed),
   str([sum(len(x) for x in b) for _, b in packed]))
ok("每批条数不超上限", all(len(b) <= 20 for _, b in packed),
   str([len(b) for _, b in packed]))

# ---- 原文版不覆盖已有字幕（skip_if_exists） ----
import os  # noqa: E402
import tempfile  # noqa: E402
import time  # noqa: E402
from app.jobs import Job, cue_index_at, near_index_at, save_subtitle  # noqa: E402

_d = tempfile.mkdtemp()
_j = Job(id="t1", source_name="demo.mp4", source_path=os.path.join(_d, "demo.mp4"))
_j.segments = [{"start": 1, "end": 2, "text": "こんにちは", "translation": "你好"}]
p1 = save_subtitle(_j, kind="bilingual")
full = open(p1, encoding="utf-8-sig").read()
ok("首次落双语", "你好" in full and "こんにちは" in full)
p2 = save_subtitle(_j, kind="source", skip_if_exists=True)
ok("原文版跳过已有字幕", p2 == "")
after = open(p1, encoding="utf-8-sig").read()
ok("已有字幕未被原文覆盖", after == full and "こんにちは" in after and "你好" in after)
p3 = save_subtitle(_j, kind="source")
ok("显式覆盖仍可用", "你好" not in open(p3, encoding="utf-8-sig").read() and os.path.exists(p3 + ".bak"))

# ---- 存到同目录也能选格式（播放器表头那两个下拉走的就是这条路） ----
p4 = save_subtitle(_j, kind="target", fmt="vtt")
vtt4 = open(p4, encoding="utf-8").read()
ok("存盘格式 vtt 就是 .vtt", p4.endswith(".vtt"), p4)
ok("vtt 不带 BOM", not vtt4.startswith("\ufeff"), repr(vtt4[:8]))
ok("vtt 只写译文", "WEBVTT" in vtt4 and "你好" in vtt4 and "こんにちは" not in vtt4, vtt4)
p5 = save_subtitle(_j, kind="target", fmt="md")
ok("存盘格式 md", p5.endswith(".md") and "你好" in open(p5, encoding="utf-8").read(), p5)
p6 = save_subtitle(_j, kind="bilingual", fmt="docx")
ok("认不出的格式回落 ASS", p6.endswith(".ass"), p6)
ok("不同格式可以并存", all(os.path.exists(p) for p in (p1, p4, p5)), f"{p1} {p4} {p5}")
ok("拟声长行判噪", is_filler_noise("嗯，嗯，嗯，嗯，啊！"))
ok("假名拟声判噪", is_filler_noise("うんうんうんああ"))
ok("真实应答保留", not is_filler_noise("嗯，好吧。"))
ok("短应答保留", not is_filler_noise("嗯。"))
ok("正常台词保留", not is_filler_noise("ちょっと待ってよ。"))
ok("汉字台词保留", not is_filler_noise("大丈夫。"))

# ---- 排版：播放器叠加层与导出共用同一份断句 ----
from app.subtitles import layout_segments  # noqa: E402

_one = [{"start": 1.0, "end": 2.0, "text": "Hello", "translation": "你好"}]
lay = layout_segments(_one, mode="bilingual")
ok("布局 双语译文在上", lay[0]["main"] == "你好" and lay[0]["sub"] == "Hello", lay)
ok("布局 带时间轴", lay[0]["start"] == 1.0 and lay[0]["end"] == 2.0, lay)
ok("布局 纯译文无副行", layout_segments(_one, mode="target")[0]["sub"] == "")
ok("布局 纯原文", layout_segments(_one, mode="source")[0]["main"] == "Hello")
ok("布局 花括号消毒", layout_segments(
    [{"start": 0, "end": 1, "text": "{x}", "translation": "你好"}])[0]["sub"] == "(x)")
# 布局的主行/副行必须与导出的 SRT/ASS 正文完全一致（同一份断句）
_srt_lines = build_srt(_one, mode="bilingual").splitlines()
ok("布局与SRT一致", _srt_lines[2:4] == [lay[0]["main"], lay[0]["sub"]], _srt_lines)
_ass_line = build_ass(_one, mode="bilingual").splitlines()[-1]
_ass_body = _ass_line[_ass_line.rfind(",,") + 2:]
ok("布局与ASS一致", _ass_body == "你好\\N{\\rSub}Hello", _ass_body)
# 长句折行：布局与 SRT 用同一套行宽规则
_long = [{"start": 1.0, "end": 2.0, "text": "这是" * 40, "translation": "A long line " * 10}]
_lay_long = layout_segments(_long, mode="bilingual")[0]
ok("布局长句折成两行",
   len(_lay_long["main"].splitlines()) <= 2 and len(_lay_long["sub"].splitlines()) <= 2, _lay_long)

# ---- 转录中：界面拿到的是「已识别的那部分」，字幕随进度实时上屏 ----
_j2 = Job(id="t2", source_name="demo.mp4", source_path=os.path.join(_d, "demo.mp4"),
          status="running")
_j2.ckpt_segments = [{"start": 0.0, "end": 1.0, "text": "你好"}]
ok("转录中显示已识别字幕", _j2.to_dict()["segments"][0]["text"] == "你好", _j2.to_dict()["segments"])
_j2.status = "transcribed"
_j2.segments = [{"start": 0.0, "end": 1.0, "text": "你好", "translation": "hello"}]
ok("完成后显示正式字幕", _j2.to_dict()["segments"][0]["translation"] == "hello", _j2.to_dict()["segments"])
# 只改元数据时不能拿空检查点冲掉成品字幕
import json  # noqa: E402
import app.jobs as jobs_mod  # noqa: E402
from app.jobs import persist_meta  # noqa: E402

_jobs_workdir = jobs_mod.WORK_DIR
jobs_mod.WORK_DIR = _d          # 写到临时目录，别往真 work/ 里塞假任务
try:
    _j2.sub_offset = -0.35
    persist_meta(_j2)
    _disk = json.load(open(os.path.join(_d, "t2", "job.json"), encoding="utf-8"))
finally:
    jobs_mod.WORK_DIR = _jobs_workdir
ok("偏移落盘", abs(_disk.get("sub_offset", 0) + 0.35) < 1e-6, _disk.get("sub_offset"))
ok("落盘字幕未被冲掉", len(_disk.get("segments") or []) == 1, _disk.get("segments"))

# ---- 外部播放器：ASS 时间轴要带上偏移（网页播放器自己加，外部播放器不会） ----
from app.subtitles import apply_offset  # noqa: E402

_off = [{"start": 10.0, "end": 12.0, "text": "Hi", "translation": "你好"}]
_shifted = apply_offset(_off, 1.5)
ok("偏移平移时间轴",
   abs(_shifted[0]["start"] - 11.5) < 1e-6 and abs(_shifted[0]["end"] - 13.5) < 1e-6, _shifted)
ok("偏移不改内容", _shifted[0]["text"] == "Hi" and _shifted[0]["translation"] == "你好")
ok("零偏移原样返回", apply_offset(_off, 0.0) is _off)
_ass_off = build_ass(apply_offset(_off, 1.5), mode="bilingual")
ok("偏移后的 ASS 时间对得上", "Dialogue: 0,0:00:11.50,0:00:13.50," in _ass_off, _ass_off)

# ---- 外部播放器用的两个端点 ----
from fastapi.testclient import TestClient  # noqa: E402
from app.main import app as _fastapi_app  # noqa: E402
import app.jobs as _jm  # noqa: E402

_wb = Job(id="wbtest", source_name="demo.mp4", source_path=os.path.join(_d, "demo.mp4"),
          status="transcribed")
_wb.segments = [{"start": 1.0, "end": 2.0, "text": "Hello", "translation": "你好"}]
_jm._jobs["wbtest"] = _wb          # 塞一个假任务进内存
# 注意：/offset 端点会 persist_meta 落盘，得把 WORK_DIR 指到临时目录，
# 否则测试会在真的 work/ 里留下假任务
_real_workdir = _jm.WORK_DIR
_jm.WORK_DIR = _d
try:
    with TestClient(_fastapi_app) as _c:
        _r = _c.get("/api/jobs/wbtest/subtitles.ass")
        ok("ASS 端点返回 200", _r.status_code == 200, _r.status_code)
        ok("ASS 端点带 BOM", _r.content.startswith(b"\xef\xbb\xbf"))
        ok("ASS 端点内容对", "0:00:01.00,0:00:02.00" in _r.text, _r.text[-200:])
        _etag = _r.headers.get("etag", "")
        ok("ASS 端点给 ETag", bool(_etag), _etag)
        _r2 = _c.get("/api/jobs/wbtest/subtitles.ass", headers={"If-None-Match": _etag})
        ok("ASS 端点条件请求回 304", _r2.status_code == 304, _r2.status_code)
        # 偏移变了：ETag 和时间轴都要跟着变
        _c.post("/api/jobs/wbtest/offset", json={"offset": 2.0})
        _r3 = _c.get("/api/jobs/wbtest/subtitles.ass")
        ok("ASS 端点带上偏移", "0:00:03.00,0:00:04.00" in _r3.text, _r3.text[-200:])
        ok("ASS 端点偏移后 ETag 变了", _r3.headers.get("etag") != _etag)

        _s = _c.get("/api/jobs/wbtest/state")
        ok("状态端点返回 200", _s.status_code == 200, _s.status_code)
        _sj = _s.json()
        ok("状态端点字段齐", _sj["id"] == "wbtest" and _sj["status"] == "transcribed"
           and _sj["segments"] == 1 and _sj["has_translation"] is True, _sj)
        ok("状态端点带偏移", abs(_sj["sub_offset"] - 2.0) < 1e-6, _sj)

        _c.post("/api/jobs/wbtest/offset", json={"offset": 0.0})
        _empty = Job(id="wbempty", source_name="x.mp4", source_path=os.path.join(_d, "x.mp4"))
        _jm._jobs["wbempty"] = _empty
        _re = _c.get("/api/jobs/wbempty/subtitles.ass")
        ok("没有字幕时回 409", _re.status_code == 409, _re.status_code)

        # ---- 双向联动 ----
        # 当前句索引：媒体时间轴上的位置 → 第几条字幕
        _csegs = [{"start": 0.0, "end": 2.0}, {"start": 2.0, "end": 4.0}, {"start": 5.0, "end": 7.0}]
        ok("当前句 命中第一条", cue_index_at(_csegs, 0.0, 1.0) == 0)
        ok("当前句 命中第二条", cue_index_at(_csegs, 0.0, 3.0) == 1)
        ok("当前句 落在空档", cue_index_at(_csegs, 0.0, 4.5) == -1)
        ok("当前句 字幕之前", cue_index_at(_csegs, 0.0, -1.0) == -1)
        ok("当前句 带偏移", cue_index_at(_csegs, 1.0, 1.0) == 0)
        ok("当前句 带偏移后落在空档", cue_index_at(_csegs, 1.0, 5.5) == -1)
        # 最近一句：空档期也要能指出「刚经过哪句」，高亮才不会断
        ok("最近句 命中", near_index_at(_csegs, 0.0, 3.0) == 1)
        ok("最近句 落在空档也有值", near_index_at(_csegs, 0.0, 4.5) == 1)
        ok("最近句 字幕之前", near_index_at(_csegs, 0.0, -1.0) == -1)

        # 播放器上报播放位置 → 网页端能拉到
        _rp = _c.post("/api/jobs/wbtest/playback",
                      json={"source": "player", "position": 1.5, "paused": False})
        ok("播放位置上报返回 200", _rp.status_code == 200, _rp.status_code)
        _pb = _c.get("/api/jobs/wbtest/playback").json()
        ok("播放位置能查到", abs(_pb["sources"]["player"]["position"] - 1.5) < 1e-6, _pb)
        ok("播放位置标为在线", _pb["sources"]["player"]["online"] is True, _pb)
        ok("播放位置算出当前句", _pb["sources"]["player"]["cue"] == 0, _pb)
        ok("播放位置带最近句", _pb["sources"]["player"]["near"] == 0, _pb)
        ok("另一个播放源不受影响", _pb["sources"]["web"]["online"] is False, _pb)

        # 超过有效期就算离线（模拟把上报时间改老）
        _wb.playback["player"]["at"] = time.time() - 60
        _pb2 = _c.get("/api/jobs/wbtest/playback").json()
        ok("超时后判为离线", _pb2["sources"]["player"]["online"] is False, _pb2)

        # 工作台点行 → 跳句指令进信箱，序号递增
        _sk = _c.post("/api/jobs/wbtest/seek", json={"time": 12.5}).json()
        ok("跳句指令有回执", _sk.get("ok") and _sk.get("seq", 0) >= 1, _sk)
        ok("跳句指令带目标时间", abs(_sk.get("time", 0) - 12.5) < 1e-6, _sk)
        _sk2 = _c.post("/api/jobs/wbtest/seek", json={"time": 20.0}).json()
        ok("跳句指令序号递增", _sk2["seq"] == _sk["seq"] + 1, (_sk, _sk2))
        _st2 = _c.get("/api/jobs/wbtest/state").json()
        ok("状态端点带跳句指令", _st2["seek_seq"] == _sk2["seq"]
           and abs(_st2["seek_time"] - 20.0) < 1e-6, _st2)
        ok("状态端点带指令时间戳", _st2["seek_at"] > 0, _st2)

        # 给句索引也行：后端按当前偏移换算成媒体时间
        _sk3 = _c.post("/api/jobs/wbtest/seek", json={"cue": 0}).json()
        ok("按句索引跳句", abs(_sk3["time"] - 1.0) < 1e-6, _sk3)

        # 播放器回执：指令被销掉，播放器不会反复跳同一条
        _at = _c.post("/api/jobs/wbtest/seek", json={"time": 20.0}).json()
        _c.post("/api/jobs/wbtest/playback",
                json={"source": "player", "position": 20.0, "ack_at": _at["at"]})
        _pb3 = _c.get("/api/jobs/wbtest/playback").json()
        ok("回执记下了已执行的指令", _pb3["seek_ack_at"] == _at["at"], _pb3)
        ok("指令带下达时刻", _at["at"] > 0, _at)

        # ---- 内容签名：改字 / 挪 0.1 秒都要让 ETag 变 ----
        # 否则播放器一直收到 304，用户改了字幕却看不到变化
        _base = _c.get("/api/jobs/wbtest/subtitles.ass").headers.get("etag", "")
        _c.post("/api/jobs/wbtest/segments", json={
            "total": 1,
            "segments": [{"start": 1.0, "end": 2.0, "text": "Hello!", "translation": "你好"}]})
        _r_text = _c.get("/api/jobs/wbtest/subtitles.ass")
        ok("改文本后 ETag 变了", _r_text.headers.get("etag") != _base, _base)
        ok("改文本后 ASS 跟着变", "Hello!" in _r_text.text)
        _etag_text = _r_text.headers.get("etag", "")
        _c.post("/api/jobs/wbtest/segments", json={
            "total": 1,
            "segments": [{"start": 1.1, "end": 2.1, "text": "Hello!", "translation": "你好"}]})
        _r_nudge = _c.get("/api/jobs/wbtest/subtitles.ass")
        ok("挪 0.1 秒后 ETag 变了", _r_nudge.headers.get("etag") != _etag_text, _etag_text)
        ok("挪 0.1 秒后 ASS 时间变了", "0:00:01.10" in _r_nudge.text, _r_nudge.text[-300:])

        # ---- 字幕样式：一份真源，导出 / 网页 / Rust 播放器共用 ----
        import app.main as _main  # noqa: E402
        _real_style_file = _main.STYLE_FILE
        _main.STYLE_FILE = os.path.join(_d, "subtitle_style.json")
        try:
            _st0 = _c.get("/api/subtitle-style").json()
            ok("样式端点给默认值", _st0["style"] == STYLE_DEFAULTS and _st0["style_rev"] >= 1, _st0)
            _put = _c.put("/api/subtitle-style",
                          json={"fs_main": 48, "margin_v": 60}).json()
            ok("样式可改", _put["style"]["fs_main"] == 48 and _put["style"]["margin_v"] == 60, _put)
            ok("样式版本号递增", _put["style_rev"] > _st0["style_rev"], (_st0, _put))
            ok("样式落盘", os.path.exists(_main.STYLE_FILE))
            _r4 = _c.get("/api/jobs/wbtest/subtitles.ass")
            ok("ASS 用新字号", "Style: Main,Microsoft YaHei,48," in _r4.text, _r4.text[:400])
            ok("样式变了 ETag 也变", _r4.headers.get("etag") != _r3.headers.get("etag"))
            _lay = _c.get("/api/jobs/wbtest/layout").json()
            ok("layout 带回样式", _lay["style"]["fs_main"] == 48 and len(_lay["segments"]) == 1, _lay)
            _bad = _c.put("/api/subtitle-style", json={"nope": 1})
            ok("未知样式项回 422", _bad.status_code == 422, _bad.status_code)
            _clamp = _c.put("/api/subtitle-style", json={"fs_main": 999}).json()
            ok("越界字号被钳住", _clamp["style"]["fs_main"] == 72, _clamp)
            _num = _c.put("/api/subtitle-style", json={"fs_sub": "big"})
            ok("非数字字号回 422", _num.status_code == 422, _num.status_code)
        finally:
            _c.put("/api/subtitle-style", json={"reset": True})
            _main.STYLE_FILE = _real_style_file
            ok("样式可恢复默认", get_style() == STYLE_DEFAULTS, get_style())
finally:
    _jm._jobs.pop("wbtest", None)
    _jm._jobs.pop("wbempty", None)
    _jm.WORK_DIR = _real_workdir

# ---- 重启恢复：进度、断点、取消态都不能丢 ----
def _job_dir(root: str, jid: str, **fields) -> str:
    d = os.path.join(root, jid)
    os.makedirs(d, exist_ok=True)
    data = {"id": jid, "source_name": "x.mp4", "source_path": "x.mp4", **fields}
    with open(os.path.join(d, "job.json"), "w", encoding="utf-8") as f:
        json.dump(data, f, ensure_ascii=False)
    return d


_r = tempfile.mkdtemp()
_seg = [{"start": 0.0, "end": 1.0, "text": "a"}, {"start": 1.0, "end": 2.0, "text": "b"}]
_job_dir(_r, "cxl", status="cancelled", phase="transcribe", progress=0.62,
         stage="转录已取消 · 可从断点继续", segments=_seg, offset=42.0)
_job_dir(_r, "cxt", status="cancelled", phase="translate", progress=0.4,
         stage="翻译已取消", segments=_seg)
_job_dir(_r, "itp", status="interrupted", phase="transcribe", progress=0.55,
         stage="上次运行中断", segments=_seg, offset=17.0)
# 老格式：final 落盘只有 segments、没有 offset（续跑点得从最后一条的 end 推回来）
_job_dir(_r, "old", status="cancelled", phase="transcribe", progress=0.3,
         stage="转录已取消", segments=_seg)
_workdir = jobs_mod.WORK_DIR
jobs_mod.WORK_DIR = _r
jobs_mod._jobs.clear()
try:
    jobs_mod.load_persisted_jobs()
    _cxl, _cxt, _itp = (jobs_mod._jobs[k] for k in ("cxl", "cxt", "itp"))
    _oldfmt = jobs_mod._jobs["old"]
finally:
    jobs_mod.WORK_DIR = _workdir

ok("取消(转录)恢复已识别字幕", len(_cxl.segments) == 2 and len(_cxl.ckpt_segments) == 2,
   _cxl.to_dict(False))
ok("取消(转录)恢复续跑点", abs(_cxl.ckpt_offset - 42.0) < 1e-6, _cxl.ckpt_offset)
ok("取消(转录)仍可续跑", _cxl.to_dict(False)["resumable"] is True)
ok("取消(翻译)保留完整字幕", len(_cxt.segments) == 2, len(_cxt.segments))
ok("取消(翻译)不误标可续跑", _cxt.to_dict(False)["resumable"] is False)
ok("中断任务恢复进度", abs(_itp.progress - 0.55) < 1e-6, _itp.progress)
ok("老格式无 offset 时从字幕末条推算", abs(_oldfmt.ckpt_offset - 2.0) < 1e-6, _oldfmt.ckpt_offset)

# 取消收尾走的是 final 分支：续跑点必须照样落盘，否则重启后从 0 重跑 + 字幕重复
_pj = Job(id="cxl2", source_name="x.mp4", source_path="x.mp4",
          status="cancelled", phase="transcribe")
_pj.segments = list(_seg)
_pj.ckpt_segments = list(_seg)
_pj.ckpt_offset = 42.0
jobs_mod.WORK_DIR = _r
try:
    jobs_mod._persist(_pj, final=True)
    with open(os.path.join(_r, "cxl2", "job.json"), encoding="utf-8") as _f:
        _disk2 = json.load(_f)
finally:
    jobs_mod.WORK_DIR = _workdir
ok("取消后落盘仍带续跑点", abs(_disk2.get("offset", 0) - 42.0) < 1e-6, _disk2.get("offset"))
ok("取消后落盘字幕完整", len(_disk2.get("segments") or []) == 2, _disk2.get("segments"))

# ---- 7 天清理：按「目录里最新文件」判断，不按目录 mtime ----
_sw = tempfile.mkdtemp()
_old_t = time.time() - 8 * 86400
_now_t = time.time()
_keep = _job_dir(_sw, "keepme", status="done")
_drop = _job_dir(_sw, "dropme", status="done")
os.utime(os.path.join(_keep, "job.json"), (_now_t, _now_t))
os.utime(_keep, (_old_t, _old_t))      # 目录很老，但 job.json 刚刚改过（改偏移/翻译完成）
os.utime(os.path.join(_drop, "job.json"), (_old_t, _old_t))
os.utime(_drop, (_old_t, _old_t))
jobs_mod.WORK_DIR = _sw
try:
    jobs_mod._sweep_work_dir()
finally:
    jobs_mod.WORK_DIR = _workdir
ok("仍在使用的老任务不被清理", os.path.isdir(_keep))
ok("真正过期的任务被清理", not os.path.isdir(_drop))

# ---- 字幕写回：原生编辑器的落盘入口 ----
# 两条守卫是这里的重点：执行中不许写（会被检查点覆盖）、
# 句数对不上不许写（旧快照整体替换会吃掉新增的句子）。
_ed = tempfile.mkdtemp()
_jobs_before = jobs_mod._jobs
jobs_mod.WORK_DIR = _ed
jobs_mod._jobs = {
    "e1": Job(id="e1", source_name="x.mp4", source_path="x.mp4", status="transcribed",
              segments=[{"start": 0.0, "end": 1.0, "text": "旧一", "translation": ""},
                        {"start": 1.0, "end": 2.0, "text": "旧二", "translation": ""}]),
    "e2": Job(id="e2", source_name="x.mp4", source_path="x.mp4", status="running",
              segments=[{"start": 0.0, "end": 1.0, "text": "转录中", "translation": ""}]),
    "e3": Job(id="e3", source_name="x.mp4", source_path="x.mp4", status="translating",
              segments=[{"start": 0.0, "end": 1.0, "text": "翻译中", "translation": ""}]),
    "e4": Job(id="e4", source_name="x.mp4", source_path="x.mp4", status="cancelled",
              phase="transcribe",
              segments=[{"start": 0.0, "end": 12.0, "text": "旧", "translation": ""}]),
}
jobs_mod._jobs["e4"].ckpt_segments = [{"start": 0.0, "end": 12.0, "text": "旧"}]
jobs_mod._jobs["e4"].ckpt_offset = 12.0
try:
    _new = [{"start": 0.0, "end": 1.0, "text": "新一", "translation": "译一"},
            {"start": 1.0, "end": 2.0, "text": "新二", "translation": "译二"}]
    _ej = jobs_mod.update_segments("e1", _new, total=2)
    ok("写回替换字幕", [s["text"] for s in _ej.segments] == ["新一", "新二"],
       _ej.segments)
    ok("写回不动任务状态", _ej.status == "transcribed", _ej.status)
    with open(os.path.join(_ed, "e1", "job.json"), encoding="utf-8") as _f:
        _done = json.load(_f)
    ok("写回落盘到 job.json", _done["segments"][0]["translation"] == "译一",
       _done.get("segments"))

    for _jid, _name in (("e2", "转录中"), ("e3", "翻译中")):
        try:
            jobs_mod.update_segments(_jid, [{"start": 0, "end": 1, "text": "x"}], total=1)
            ok(f"{_name}拒绝写回", False, "没抛异常")
        except ValueError as _e:
            ok(f"{_name}拒绝写回", "执行" in str(_e), _e)

    try:
        jobs_mod.update_segments("e1", [{"start": 0, "end": 1, "text": "只剩一句"}], total=1)
        ok("句数对不上拒绝写回", False, "没抛异常")
    except ValueError as _e:
        ok("句数对不上拒绝写回", "变化" in str(_e), _e)
    ok("拒绝后原字幕没被改掉", len(jobs_mod._jobs["e1"].segments) == 2,
       jobs_mod._jobs["e1"].segments)

    # 取消态的转录任务：校对过的前缀要进检查点，续跑位置不能被清零
    _c4 = jobs_mod.update_segments(
        "e4", [{"start": 0.0, "end": 12.0, "text": "改过", "translation": ""}], total=1)
    ok("校对写进转录检查点", _c4.ckpt_segments[0]["text"] == "改过", _c4.ckpt_segments)
    ok("校对不清零续跑点", abs(_c4.ckpt_offset - 12.0) < 1e-6, _c4.ckpt_offset)
    with open(os.path.join(_ed, "e4", "job.json"), encoding="utf-8") as _f:
        _c4d = json.load(_f)
    ok("取消态重新落盘仍可续跑", abs((_c4d.get("offset") or 0.0) - 12.0) < 1e-6,
       _c4d.get("offset"))
finally:
    jobs_mod._jobs = _jobs_before
    jobs_mod.WORK_DIR = _workdir

# ---- 字幕查找 / 替换的纯逻辑 ----
# 实现在 web/index.html 内联脚本里（单文件前端，没有构建步骤），
# 这里按标记截出纯函数段交给 node 跑断言——正则转义、替换里的 $ 这类
# 细节最容易写错又最难手测，值得单独守住。
import json as _json  # noqa: E402
import re as _re  # noqa: E402
import shutil as _shutil  # noqa: E402
import subprocess as _sub  # noqa: E402
import tempfile as _tmp  # noqa: E402


def _js_block(tag: str, exports: str) -> str | None:
    """从 web/index.html 里截出一段纯逻辑，附上导出语句交给 node。"""
    p = Path(__file__).resolve().parent.parent / "web" / "index.html"
    m = _re.search(rf"// =={tag}-START==(.*?)// =={tag}-END==",
                   p.read_text(encoding="utf-8"), _re.S)
    if not m:
        return None
    return m.group(1) + "\nmodule.exports = { " + exports + " };\n"


def _find_js_source() -> str | None:
    return _js_block("FIND-PURE", "findEscape, findCompile, findCount, findReplace")


def _style_js_source() -> str | None:
    return _js_block("STYLE-PURE", "plSubPx")


_FIND_DRIVER = r'''
const fs = require("fs");
const L = require(process.argv[2]);
const St = require(process.argv[3]);
const out = [];
function eq(a, b, what) {
  if (a !== b) {
    throw new Error((what ? what + "：" : "") + "期望 " + JSON.stringify(b) + " 实得 " + JSON.stringify(a));
  }
  return true;
}
function near(a, b, what) {
  if (!(Math.abs(a - b) < 1e-6)) {
    throw new Error((what ? what + "：" : "") + "期望 " + b + " 实得 " + a);
  }
  return true;
}
function t(name, fn) {
  try { fn(); out.push({ name, pass: true, detail: "" }); }
  catch (e) { out.push({ name, pass: false, detail: e.message }); }
}

// ---- 字幕样式：字号/描边/贴底全是算出来的，不该再有第二份常量 ----
t("字幕像素按 1080p 基准缩放", () => {
  const p = St.plSubPx({ fs_main: 36, fs_sub: 30, margin_v: 30, outline_main: 1.8, outline_sub: 1.5 }, 0.5, false);
  near(p.main, 18, "main");
  near(p.sub, 15, "sub");
  near(p.pad, 15, "pad");
  near(p.outlineMain, 0.9, "outline");
  return true;
});
t("大字幕是 1.35 倍", () => {
  near(St.plSubPx({ fs_main: 40 }, 1, true).main, 54);
  return true;
});
t("缺字段时回落到港片默认值", () => {
  const p = St.plSubPx({}, 1, false);
  near(p.main, 36);
  near(p.sub, 30);
  near(p.pad, 30);
  return true;
});
t("脏值不把布局搞成 NaN", () => {
  const p = St.plSubPx({ fs_main: "48", fs_sub: null, margin_v: NaN }, 0.5, false);
  near(p.main, 18);
  near(p.sub, 15);
  near(p.pad, 15);
  return true;
});

t("字面量查询里的 . 不当作通配符", () => {
  const re = L.findCompile("a.b", {});
  eq(L.findCount("a.b", re), 1, "a.b");
  eq(L.findCount("axb", re), 0, "axb");
  return true;
});
t("字面量查询里的括号不报错", () => {
  eq(L.findCount("（笑）(笑)", L.findCompile("(笑)", {})), 1);
  return true;
});
t("默认忽略大小写", () => {
  eq(L.findCount("Hello World", L.findCompile("hello", {})), 1);
  return true;
});
t("可以改成区分大小写", () => {
  eq(L.findCount("Hello World", L.findCompile("hello", { caseSensitive: true })), 0);
  return true;
});
t("正则模式匹配数字", () => {
  eq(L.findCount("第 12 句", L.findCompile("\\d+", { regex: true })), 1);
  return true;
});
t("非法正则返回 null", () => {
  eq(L.findCompile("(", { regex: true }), null);
  return true;
});
t("空查询返回 null", () => {
  eq(L.findCompile("", {}), null);
  return true;
});
t("同一行多处匹配全部计数", () => {
  eq(L.findCount("哈哈哈", L.findCompile("哈", {})), 3);
  return true;
});
t("空匹配不死循环", () => {
  const n = L.findCount("abc", L.findCompile("x*", { regex: true }));
  eq(n <= 4, true, "n=" + n);
  return true;
});
t("空文本计数为 0", () => {
  eq(L.findCount("", L.findCompile("a", {})), 0);
  return true;
});
t("非正则替换时 $1 是字面量", () => {
  eq(L.findReplace("价格 1", L.findCompile("1", {}), "$1", false), "价格 $1");
  return true;
});
t("非正则替换时 $& 是字面量", () => {
  eq(L.findReplace("a", L.findCompile("a", {}), "$&", false), "$&");
  return true;
});
t("正则替换支持分组引用", () => {
  eq(L.findReplace("第12句", L.findCompile("(\\d+)", { regex: true }), "[$1]", true), "第[12]句");
  return true;
});
t("替换覆盖一行内所有出现", () => {
  eq(L.findReplace("a-a-a", L.findCompile("a", {}), "b", false), "b-b-b");
  return true;
});
t("替换为空串即删除", () => {
  eq(L.findReplace("嗯，你好", L.findCompile("嗯，", {}), "", false), "你好");
  return true;
});
t("忽略大小写替换命中大小写变体", () => {
  eq(L.findReplace("Hi hi", L.findCompile("HI", {}), "x", false), "x x");
  return true;
});

fs.writeFileSync(process.argv[4], JSON.stringify(out));
'''

_node = _shutil.which("node")

# ---- 后端守护：后台进程必须真无窗口（否则关掉黑窗→后端死→又冒一个） ----
import importlib.util as _ilu  # noqa: E402

_rb_spec = _ilu.spec_from_file_location(
    "run_backend", Path(__file__).resolve().parent / "run_backend.py")
_rb = _ilu.module_from_spec(_rb_spec)
_rb_spec.loader.exec_module(_rb)

_qp = _rb.quiet_python()
ok("守护进程用的是 venv 里的解释器", _qp.exists(), str(_qp))
if _rb.IS_WINDOWS:
    ok("后台进程走 pythonw（不会自己开控制台）", _qp.name.lower() == "pythonw.exe", _qp.name)
ok("后台进程不用带控制台的 python.exe", _qp.name.lower() != "python.exe", _qp.name)
# Popen 在 Windows 给的是无符号 32 位；0xC000013A 得能翻译成人话
ok("退出码 3221225786 能读懂", "Ctrl+C" in _rb.explain_code(3221225786),
   _rb.explain_code(3221225786))
ok("有符号写法也一样", "Ctrl+C" in _rb.explain_code(-1073741510))
ok("正常退出码不误判", _rb.explain_code(0) == "正常退出", _rb.explain_code(0))

_src = _find_js_source()
_style_src = _style_js_source()
if not _src or not _style_src:
    raise AssertionError("web/index.html 里找不到 FIND-PURE / STYLE-PURE 标记，前端纯逻辑失去了测试覆盖")
if not _node:
    print("  --  跳过前端纯逻辑测试（本机没有 node）")
else:
    _dir = Path(_tmp.mkdtemp())
    try:
        (_dir / "findlib.js").write_text(_src, encoding="utf-8")
        (_dir / "stylelib.js").write_text(_style_src, encoding="utf-8")
        (_dir / "driver.js").write_text(_FIND_DRIVER, encoding="utf-8")
        _sub.run([_node, str(_dir / "driver.js"), str(_dir / "findlib.js"),
                  str(_dir / "stylelib.js"), str(_dir / "out.json")],
                 check=True, capture_output=True)
        for _c in _json.loads((_dir / "out.json").read_text(encoding="utf-8")):
            ok("前端 " + str(_c["name"]), bool(_c["pass"]), str(_c.get("detail") or ""))
    finally:
        _shutil.rmtree(_dir, ignore_errors=True)

print(f"\n{PASS} 项全部通过")
