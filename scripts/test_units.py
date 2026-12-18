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
from app.translator import _parse_numbered, _single_line  # noqa: E402
from app.asr_ext import CohereAsr, distribute_on_speech, split_text  # noqa: E402
from app.textclean import (  # noqa: E402
    SUBTITLE_MAX_LINE,
    collapse_repeats,
    is_filler_noise,
    split_long_line,
)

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


def _raises_msg(fn) -> str:
    """跑一下，把异常文案取出来（报错要说人话，文案本身也要断言）。"""
    try:
        fn()
    except Exception as e:  # noqa: BLE001
        return str(e)
    return ""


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
# 一行 40 字（转录的硬上限）必须原样落在一条字幕的两行里，不许再折
ok("折行宽默认 40", get_style()["wrap_cjk"] == 40 and get_style()["wrap_latin"] == 40, str(get_style()))
ass40 = build_ass([{"start": 1.0, "end": 2.0, "text": "字" * 40, "translation": "字" * 40}], mode="bilingual")
last = [ln for ln in ass40.splitlines() if ln.startswith("Dialogue:")][-1]
ok("双语 40 字各一行", last.count("\\N") == 1, last)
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

# 中文文件名不能以裸 UTF-8 放进 filename*；必须百分号编码并保留 ASCII fallback。
_cn_job = _FakeJob()
_cn_job.source_name = "我的 视频.mp4"
_cn_cd = _main._subtitle_response(_cn_job, segs, "bilingual", "srt").headers["content-disposition"]
from urllib.parse import unquote as _unquote  # noqa: E402

ok("下载中文文件名带 ASCII fallback", 'filename="__ __.zh.srt"' in _cn_cd
   and "filename*=UTF-8''" in _cn_cd, _cn_cd)
# Starlette 响应头必须能按 ASGI 的 latin-1 编码进原始字节。
_cn_cd.encode("latin-1")
ok("下载中文文件名 RFC5987 编码", "filename*=UTF-8''" in _cn_cd
   and "%E6%88%91%E7%9A%84%20%E8%A7%86%E9%A2%91.zh.srt" in _cn_cd
   and "我的" not in _cn_cd, _cn_cd)
_ok_filename = _cn_cd.split("filename*=UTF-8''", 1)[1]
ok("下载中文文件名解码正确", _unquote(_ok_filename) == "我的 视频.zh.srt", _ok_filename)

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

# ---- 模型设置：扫目录、配对 mmproj、切换与回落 ----
import os as _mos  # noqa: E402
import shutil as _msh  # noqa: E402
import tempfile as _mtf  # noqa: E402
from app import models as _models  # noqa: E402


def _fake_models(root: Path) -> tuple[str, str]:
    """造一棵假 models 目录：JA 版（配套投影）、原版（缺投影）、两个翻译模型。"""
    m = root / "models"
    ja = m / "qwen3-asr-ja"
    ja.mkdir(parents=True)
    (ja / "Qwen3-ASR-1.7B-JA-Q8_0.gguf").write_bytes(b"x" * 2048)
    (ja / "mmproj-Qwen3-ASR-1.7B-JA-Q8_0.gguf").write_bytes(b"x" * 1024)
    old = m / "qwen3-asr"
    old.mkdir()
    (old / "Qwen3-ASR-1.7B-Q8_0.gguf").write_bytes(b"x" * 2048)
    mt = m / "hy-mt3-7b"
    mt.mkdir()
    (mt / "Hy-MT3-7B-Q4_K_M.gguf").write_bytes(b"x" * 4096)
    chat = m / "chat"
    chat.mkdir()
    (chat / "Chat-7B-Q4.gguf").write_bytes(b"x" * 512)
    return str(m), str(root / "work" / "model_settings.json")


_JA = "models/qwen3-asr-ja/Qwen3-ASR-1.7B-JA-Q8_0.gguf"
_OLD = "models/qwen3-asr/Qwen3-ASR-1.7B-Q8_0.gguf"
_MT = "models/hy-mt3-7b/Hy-MT3-7B-Q4_K_M.gguf"
_CHAT = "models/chat/Chat-7B-Q4.gguf"

_root = Path(_mtf.mkdtemp())
try:
    _mdir, _file = _fake_models(_root)
    _ko = {"models_dir": _mdir, "settings_file": _file, "root": str(_root)}
    _cat = _models.scan(_mdir, str(_root))

    ok("识别模型按 asr 归堆", [e["key"] for e in _cat["asr"]] == [_JA, _OLD],
       [e["key"] for e in _cat["asr"]])
    ok("翻译模型归到另一堆", sorted(e["key"] for e in _cat["mt"]) == sorted([_MT, _CHAT]))
    ok("投影按同名自动配对",
       next(e for e in _cat["asr"] if e["key"] == _JA)["mmproj"]
       == "models/qwen3-asr-ja/mmproj-Qwen3-ASR-1.7B-JA-Q8_0.gguf")
    _old_entry = next(e for e in _cat["asr"] if e["key"] == _OLD)
    ok("缺投影标不可用", not _old_entry["usable"] and "mmproj" in _old_entry["note"],
       _old_entry)
    ok("可用项排在不可用之前", _cat["asr"][0]["usable"] and _cat["asr"][0]["key"] == _JA)
    ok("大小写成人话", _cat["mt"][0]["size"].endswith(("GB", "MB")), _cat["mt"][0]["size"])

    # 默认值指向真实仓库里的权重，假目录里没有 → 回落到第一个能用的
    ok("默认权重缺失时回落", _models.current(**_ko)["asr"] == _JA, _models.current(**_ko))
    ok("默认翻译权重同理", _models.current(**_ko)["mt"] in (_MT, _CHAT))

    ok("切到缺投影的模型被拒",
       _raises(lambda: _models.set_settings(asr=_OLD, **_ko)))
    ok("切到不存在的模型被拒",
       _raises(lambda: _models.set_settings(mt="models/nope/Nope.gguf", **_ko)))
    _after = _models.set_settings(mt=_CHAT, **_ko)
    ok("切换后 immediate 生效", _after["mt"] == _CHAT, _after)
    ok("切换落盘", _json.loads(Path(_file).read_text(encoding="utf-8"))["mt"] == _CHAT)
    ok("没动的那一栏保持原样", _after["asr"] == _JA, _after)

    ok("识别主权重 + 投影都给了",
       _models.asr_paths(**_ko)[0].endswith("Qwen3-ASR-1.7B-JA-Q8_0.gguf")
       and _models.asr_paths(**_ko)[1].endswith("mmproj-Qwen3-ASR-1.7B-JA-Q8_0.gguf"))
    ok("翻译路径指向所选项", _models.mt_path(**_ko).endswith("Chat-7B-Q4.gguf"))

    # 手改坏的设置文件不能把服务带崩，也不能把选择卡死
    Path(_file).write_text("not json", encoding="utf-8")
    ok("坏设置文件当没设置过", _models.current(**_ko)["asr"] == _JA)

    # 选中的权重被删掉：回落到还能用的，不能一直指着不存在的文件
    Path(_mdir, "chat", "Chat-7B-Q4.gguf").unlink()
    ok("选中的权重消失后回落", _models.current(**_ko)["mt"] == _MT, _models.current(**_ko))

    # key 从 HTTP 来，绝对路径 / 穿越一律不认
    ok("拒绝路径穿越", _models.resolve("../../windows/x.gguf") is None)
    ok("拒绝绝对路径", _models.resolve("C:/windows/x.gguf") is None
       and _models.resolve("/etc/passwd") is None)
    ok("正常相对路径放行", _models.resolve("models/a/b.gguf", str(_root)) is not None)
finally:
    _msh.rmtree(_root, ignore_errors=True)

# ---- 硬件分档：装得下两份才并行，装不下就串行，再不行退回 CPU ----
from app import hardware as _hw  # noqa: E402

# 现役权重的量级：识别约 2.9 GB、翻译约 5.9 GB（含上下文与计算缓冲）
_A_NEED, _M_NEED = 2900, 5900


def _plan(vram=8192, ram=16384, cores=12, force_cpu=False):
    return _hw.plan({"gpu": "某显卡" if vram else "", "vram_mb": vram,
                     "ram_mb": ram, "cores": cores, "cpu": "某 CPU"},
                    _A_NEED, _M_NEED, force_cpu=force_cpu)


_p24 = _plan(24576)
ok("24 GB 显存：两份同时驻留", _p24["tier"] == "parallel" and _p24["concurrent"], _p24["tier"])
ok("并行档两个模型都上显卡",
   _p24["asr"]["ngl"] == 99 and _p24["mt"]["ngl"] == 99)
ok("并行档才允许常驻", _p24["keep_warm"] and _p24["label"].count("显存") == 1, _p24["label"])

_p8 = _plan(8192)
ok("8 GB 显存：串行（一次跑一个）", _p8["tier"] == "serial", _p8["tier"])
ok("串行档不并行也不常驻", not _p8["concurrent"] and not _p8["keep_warm"])
ok("串行档单个仍走显卡", _p8["asr"]["device"] == "cuda" and _p8["mt"]["device"] == "cuda")

# 6 GB：识别装得下（2.9 + 1 GB 余量），翻译装不下（5.9 + 1 GB）
_p6 = _plan(6144)
ok("6 GB 显存：识别上显卡、翻译退 CPU", _p6["tier"] == "partial", _p6["tier"])
ok("半档的设备各自正确",
   _p6["asr"]["device"] == "cuda" and _p6["mt"]["device"] == "cpu", _p6)
ok("CPU 那一侧 -ngl 归零", _p6["mt"]["ngl"] == 0)
ok("半档说明里点明是谁退回了 CPU", "CPU" in _p6["reason"] and "翻译" in _p6["reason"],
   _p6["reason"])

_p3 = _plan(3072)
ok("3 GB 显存：全退 CPU", _p3["tier"] == "cpu", _p3["tier"])
ok("全 CPU 时两侧 ngl 都是 0",
   _p3["asr"]["ngl"] == 0 and _p3["mt"]["ngl"] == 0)

_p0 = _plan(0)
ok("没有独显：CPU 档且提示可换显卡",
   _p0["tier"] == "cpu" and "显卡" in _p0["label"], _p0["label"])

_p_fail = _plan(0, ram=0)
ok("内存探不到不算低配", _p_fail["tier"] != "insufficient", _p_fail["tier"])

_p_low = _plan(8192, ram=6144)
ok("内存 6 GB：明确不建议", _p_low["tier"] == "insufficient", _p_low["tier"])
ok("不建议时强制 CPU，不能去抢显存",
   _p_low["asr"]["device"] == "cpu" and _p_low["mt"]["device"] == "cpu")
ok("不建议时给出具体内存数字", "6.0 GB" in _p_low["label"], _p_low["label"])

_p_force = _plan(24576, force_cpu=True)
ok("强行 CPU（SUBT_DEVICE=cpu）压过显存判断",
   _p_force["tier"] == "cpu" and _p_force["mt"]["ngl"] == 0)

ok("CPU 线程数按物理核估且不超过 8", _p3["asr"]["threads"] == 6, _p3["asr"])
ok("核少的机器至少给 2 线程", _plan(0, cores=2)["asr"]["threads"] == 2)
ok("显卡档线程数固定（识别 6 / 翻译 4）",
   _p24["asr"]["threads"] == 6 and _p24["mt"]["threads"] == 4)
ok("每一档都有标签和说明", all(
    _plan(v)["label"] and _plan(v)["reason"] for v in (24576, 8192, 6144, 3072, 0)))
ok("档位名只有约定的四种", {_plan(v)["tier"] for v in (24576, 8192, 6144, 3072, 0)}
   == {"parallel", "serial", "partial", "cpu"})
_asr_spec = _models.asr_spec()
_asr_mb = sum(
    int(_mos.path.getsize(p) / 1048576)
    for p in (_asr_spec["main"], _asr_spec["mmproj"], _asr_spec["enc"], _asr_spec["vad"])
    if p and _mos.path.exists(p)
)
ok("显存需求随权重文件大小算（不是写死的常量）",
   _hw.need_mb("asr") > _asr_mb > 0
   and _hw.need_mb("mt") > int(_mos.path.getsize(_models.mt_path()) / 1048576) > 0,
   (_hw.need_mb("asr"), _hw.need_mb("mt")))

# ---- 抖音直播：地址归一、选流档位、没开播要说人话 ----
from app import live as _live  # noqa: E402

ok("直播地址：标准网页地址取房间号",
   _live.parse_room("https://live.douyin.com/348768206786") == ("rid", "348768206786"))
ok("直播地址：带查询串和结尾斜杠也认",
   _live.parse_room(" https://live.douyin.com/123456789/?enter_from=web_live ") == ("rid", "123456789"))
ok("直播地址：直接粘房间号", _live.parse_room("348768206786") == ("rid", "348768206786"))
# 抖音号形式的房间（live.douyin.com/yall1102）网页版真能打开。之前只认纯数字，
# 把它当短链处理，拿到的 room_id 是内部数字 ID，再拿去解析就找不到房间 ——
# 表现正是「显示一下直播间名称就断开」。
ok("直播地址：抖音号形式也算房间号",
   _live.parse_room("https://live.douyin.com/yall1102") == ("rid", "yall1102"))
ok("直播地址：抖音号带查询串",
   _live.parse_room("https://live.douyin.com/AKAYCX?from=x") == ("rid", "AKAYCX"))
# 播放器拉中转用的是后端给的 room_id，抖音号房间就是裸的 "AKAYCX"，
# 这里也必须认，否则中转那一步会回「看不出这是直播间地址」。
ok("直播地址：裸的抖音号也认",
   _live.parse_room("AKAYCX") == ("rid", "AKAYCX"))
ok("直播地址：短链交给下一步跟跳转",
   _live.parse_room("https://v.douyin.com/iAbCdEf/")[0] == "url")
ok("直播地址：分享文案里夹着链接也认",
   _live.parse_room("7- 长按复制此条消息，打开抖音搜索，看TA直播！https://live.douyin.com/123456789 复制")[1]
   == "123456789")
ok("直播地址：不是地址就明确报错",
   _raises(lambda: _live.parse_room("今晚八点开播")) and
   _raises(lambda: _live.parse_room("")))

# 首批 9 个平台的域名分派：缺一个就会在「添加直播」里报暂不支持。
for _url, _key in (
    ("https://live.douyin.com/123", "douyin"),
    ("https://live.kuaishou.com/u/abc", "kuaishou"),
    ("https://www.huya.com/123", "huya"),
    ("https://www.douyu.com/123", "douyu"),
    ("https://live.bilibili.com/123", "bilibili"),
    ("https://www.yy.com/123", "yy"),
    ("https://www.tiktok.com/@abc/live", "tiktok"),
    ("https://www.twitch.tv/abc", "twitch"),
    ("https://www.youtube.com/watch?v=abc", "youtube"),
):
    ok(f"平台识别：{_key}", _live.detect_platform(_url)["key"] == _key)
ok("平台识别：不认识的域名明确报错",
   "暂不支持" in str(_raises_msg(lambda: _live.detect_platform("https://example.com/live"))))

# 非抖音平台也必须能走通 resolve；返回的 room_id 是会话 token，不是 URL。
_live._cache.clear()
_live._sessions.clear()
_saved_sg = _live._via_streamget


def _fake_twitch(target, room_id):
    return {"title": "t", "anchor": "a", "quality": "原画 HLS",
            "url": "https://cdn.example/live.m3u8", "hls": "https://cdn.example/live.m3u8",
            "source": "streamget"}


_live._via_streamget = _fake_twitch
try:
    _r = _live.resolve("https://www.twitch.tv/abc")
    ok("非抖音平台走 StreamGet，且 room_id 是 token",
       _r["platform"] == "twitch" and _r["room_id"] and "twitch.tv" not in _r["room_id"])
    ok("会话 token 能重新解析回原地址",
       _live.resolve(_r["room_id"])["url"] == "https://cdn.example/live.m3u8")
finally:
    _live._via_streamget = _saved_sg
    _live._cache.clear()
_live._sessions.clear()

# 缓存命中返回副本：调用方改返回值不能改坏下一次解析
_live._cache.clear()
_live._via_streamget = _fake_twitch
try:
    _r1 = _live.resolve("https://www.twitch.tv/abc")
    _cached = _live._cache["https://www.twitch.tv/abc"][1]
    _r2 = _live.resolve("https://www.twitch.tv/abc")
    _r2["room_id"] = "changed-by-caller"
    ok("缓存命中返回副本，不污染缓存", _cached["room_id"] == _r1["room_id"])
finally:
    _live._via_streamget = _saved_sg
    _live._cache.clear()
_live._sessions.clear()

_STREAM = {
    "flv_pull_url": {"SD1": "http://cdn/sd.flv", "HD1": "http://cdn/hd.flv",
                     "FULL_HD1": "http://cdn/full.flv"},
    "hls_pull_url_map": {"FULL_HD1": "http://cdn/full.m3u8"},
    "hls_pull_url": "http://cdn/any.m3u8",
}
ok("选流：FLV 优先且挑最高档",
   _live.pick_stream(_STREAM) == ("FULL_HD1", "http://cdn/full.flv"))
ok("选流：没有全高清就退一档",
   _live.pick_stream({"flv_pull_url": {"HD1": "http://cdn/hd.flv",
                                        "SD1": "http://cdn/sd.flv"}})
   == ("HD1", "http://cdn/hd.flv"))
ok("选流：没有 FLV 才用 HLS",
   _live.pick_stream({"hls_pull_url_map": {"HD1": "http://cdn/hd.m3u8"}})
   == ("HD1(HLS)", "http://cdn/hd.m3u8"))
ok("选流：只剩一条地址也认",
   _live.pick_stream({"hls_pull_url": "http://cdn/a.m3u8"}) == ("HLS", "http://cdn/a.m3u8"))
ok("选流：什么都没有时报错而不是返回空串",
   _raises(lambda: _live.pick_stream({})))

# h265 装在 FLV 里是非标封装，mpv 放不出来（StreamCap 也绕开这条路）
ok("选地址：h264 的 FLV 直接用",
   _live.pick_url("http://cdn/a.flv?codec=h264", "http://cdn/a.m3u8") == "http://cdn/a.flv?codec=h264")
ok("选地址：h265 的 FLV 改用 HLS",
   _live.pick_url("http://cdn/a.flv?codec=h265", "http://cdn/a.m3u8") == "http://cdn/a.m3u8")
ok("选地址：只有 h265 的 FLV 也别返回空",
   _live.pick_url("http://cdn/a.flv?codec=h265", "") == "http://cdn/a.flv?codec=h265")
ok("选地址：没 FLV 就给 HLS",
   _live.pick_url("", "http://cdn/a.m3u8") == "http://cdn/a.m3u8")

# HTTPS 只作为备用协议：部分抖音节点会跳到证书不匹配的 IPv6 主机。
ok("拉流：http 直链可生成 https 备用地址",
   _live.secure("http://cdn/a.flv?codec=h264") == "https://cdn/a.flv?codec=h264")
ok("拉流：已经是 https 就不动",
   _live.secure("https://cdn/a.m3u8") == "https://cdn/a.m3u8")
ok("拉流：只换 http 前缀，别碰查询串里的 http",
   _live.secure("http://cdn/a.flv?r=http://x") == "https://cdn/a.flv?r=http://x")

# HLS：相对分片/密钥/子码率地址必须按最终 CDN URL 补全，并换成本机令牌。
_registered = []


def _reg(u, h=None):
    _registered.append(u)
    return f"tok{len(_registered)}"


_hls_text = """#EXTM3U
#EXT-X-VERSION:3
#EXT-X-KEY:METHOD=AES-128,URI="key.bin?k=1"
#EXT-X-MAP:URI="init.mp4"
#EXTINF:5,
segments/a.ts?s=1
#EXT-X-ENDLIST
"""
_rewritten = _live.rewrite_playlist(
    _hls_text,
    "https://cdn/live/index.m3u8?sign=x",
    "http://127.0.0.1:8765",
    _reg,
)
ok("HLS：相对分片和 URI 属性都换成本机令牌",
   _rewritten.count("http://127.0.0.1:8765/api/live/hls/tok") == 3
   and "segments/a.ts" not in _rewritten
   and 'URI="key.bin?k=1"' not in _rewritten, _rewritten)
ok("HLS：相对地址按播放列表所在目录解析",
   _registered == [
       "https://cdn/live/key.bin?k=1",
       "https://cdn/live/init.mp4",
       "https://cdn/live/segments/a.ts?s=1",
   ], str(_registered))
ok("HLS：分片保留 .ts 后缀且播放列表以换行结束",
   "/tok3.ts\n" in _rewritten and _rewritten.endswith("\n"))

_master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nsub/hd.m3u8?x=1\n"
_registered.clear()
_master_out = _live.rewrite_playlist(
    _master, "https://cdn/live/master.m3u8", "http://127.0.0.1:8765", _reg
)
ok("HLS：master 子流标记为 m3u8",
   "/tok1.m3u8" in _master_out and _registered == ["https://cdn/live/sub/hd.m3u8?x=1"])

_live._hls_tokens.clear()
_tok = _live.register_hls_url("https://cdn/secret.ts", {"User-Agent": "test"})
ok("HLS：令牌只能取回登记过的 URL 和请求头",
   _live.take_hls_url(_tok) == ("https://cdn/secret.ts", {"User-Agent": "test"}))
try:
    _live.take_hls_url("not-registered")
    ok("HLS：未知令牌拒绝", False)
except _live.LiveError:
    ok("HLS：未知令牌拒绝", True)
_live._hls_tokens.clear()

_OK_PAYLOAD = {"status_code": 0, "data": {"data": [{
    "status": 2, "title": "暗区最蛆之人",
    "owner": {"nickname": "某主播"},
    "stream_url": _STREAM,
}]}}
_out = _live.extract(_OK_PAYLOAD, "348768206786")
ok("解析：标题、主播、房间号、直链都对",
   (_out["title"], _out["anchor"], _out["room_id"], _out["quality"])
   == ("暗区最蛆之人", "某主播", "348768206786", "FULL_HD1"), _out)
ok("解析：没有标题就用主播名兜底",
   _live.extract({"status_code": 0, "data": {"data": [{
       "status": 2, "owner": {"nickname": "某主播"}, "stream_url": _STREAM}]}})["title"]
   == "某主播 的直播")
ok("解析：房间不存在要说「可能已下播」",
   "下播" in str(_raises_msg(lambda: _live.extract({"status_code": 0, "data": {"data": []}}))))
ok("解析：没在播（status=4）明确告知",
   "没在播" in str(_raises_msg(lambda: _live.extract({"status_code": 0, "data": {"data": [{
       "status": 4, "stream_url": _STREAM}]}}))))
ok("解析：接口报错误码要说清是限流",
   "错误码" in str(_raises_msg(lambda: _live.extract({"status_code": 10011}))))

# 两条链路都失败时，界面该显示哪句话：具体的结论优先，别甩 JSONDecodeError
_e1 = _live.LiveError("解析直播流失败（JSONDecodeError: Expecting value）")
_e2 = _live.LiveError("这个直播间当前没在播（某主播）")
ok("两条链路都失败：优先给具体的「没在播」",
   "没在播" in str(_live._both_failed(_e1, _e2)))
ok("两条链路都失败：只有网络错误时给可行动的提示",
   "等十几秒" in str(_live._both_failed(_e1, _live.LiveError("连不上抖音直播（URLError）")))
   and "JSONDecode" not in str(_live._both_failed(_e1, _e1)))

# 被风控时 StreamGet 回「当前服务繁忙」，而 enter 接口的 data.data 此时是空的，
# 会被判成「没在播」。同一个直播明明在播，这句话是误导 —— 限流优先。
_busy = _live.LiveError("解析直播流失败（Exception: 当前服务繁忙，请稍后重试）")
ok("两条链路都失败：限流的结论优先于「没在播」",
   "限流" in str(_live._both_failed(_busy, _e2)))

# 拉流的请求头：抖音不挑 Referer/Cookie（StreamCap 的 record_headers 里没有
# douyin），只要 UA 像浏览器。移动端 UA 排前面，桌面 Chrome 垫底。
_hdrs = _live._pull_headers()
ok("拉流头：两套候选，第一套是移动端 UA",
   len(_hdrs) >= 2 and "Android" in _hdrs[0]["User-Agent"])
ok("拉流头：候选里一定有 UA，且不硬塞 Cookie",
   all("User-Agent" in h for h in _hdrs)
   and all("Cookie" not in h for h in _hdrs))

# StreamGet 刚失败过就别再试：冷却期内直接走自研路径，省掉 5 秒白等
import time as _time  # noqa: E402

_live._cache.clear()
_live._sg_down_at = _time.time()
_called = {"sg": False, "builtin": False}


def _fake_sg(target, room_id):
    _called["sg"] = True
    raise AssertionError("冷却期内不该再试 StreamGet")


def _fake_builtin(kind, value):
    _called["builtin"] = True
    return {"room_id": value, "title": "t", "anchor": "a", "quality": "原画",
            "url": "http://cdn/x.flv", "hls": "", "source": "builtin"}


_orig_sg, _orig_builtin = _live._via_streamget, _live._via_builtin
_live._via_streamget, _live._via_builtin = _fake_sg, _fake_builtin
try:
    _r = _live.resolve("348768206786")
finally:
    _live._via_streamget, _live._via_builtin = _orig_sg, _orig_builtin
    _live._sg_down_at = 0.0
    _live._cache.clear()
ok("StreamGet 冷却期内直接走兜底路径",
   _called == {"sg": False, "builtin": True} and _r["source"] == "builtin", str(_called))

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

# 模型把说明本身也翻一遍再给译文：单条短文本最容易（画面文字里「地球防衛重基地」实测）
echo_two_lines = "将每条带编号的行控制在40个字符以内，长度与源行大致相当。\n1. 地球防卫重基地"
ok("单条剥说明回显", _single_line(echo_two_lines) == "地球防卫重基地", _single_line(echo_two_lines))
echo_one_line = "将每条带编号的行控制在40个字符以内，长度与源行大致相当 1. 地球防卫重基地"
ok("同一行的说明回显", _single_line(echo_one_line) == "地球防卫重基地", _single_line(echo_one_line))
ok("单条无编号照旧", _single_line("地球防卫重基地") == "地球防卫重基地")
got = _parse_numbered("将每条带编号的行控制在40个字符以内。\n1. 甲\n2. 乙", 2)
ok("多条剥说明回显", got == ["甲", "乙"], str(got))
try:
    _single_line("将每条带编号的行控制在40个字符以内，长度与源行大致相当。")
    ok("只有说明时判失败", False)
except ValueError:
    ok("只有说明时判失败", True)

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
parts = split_long_line("呃" + "，好" * 120)
ok("无句读长行硬切", len(parts) >= 6 and all(len(p) <= SUBTITLE_MAX_LINE for p in parts), str([len(p) for p in parts]))
parts = split_long_line("第一句。第二句。" * 40)
ok("带句读长行沿标点切", len(parts) >= 3 and all(len(p) <= SUBTITLE_MAX_LINE for p in parts), str([len(p) for p in parts]))
ok("短行不切", split_long_line("你好") == ["你好"])
# 一行 30 字是硬上限：正好 30 不动，31 就切
ok("正好 30 字不切", split_long_line("字" * 30) == ["字" * 30])
parts = split_long_line("字" * 31)
ok("31 字切成两行", len(parts) == 2 and all(len(p) <= 30 for p in parts) and min(len(p) for p in parts) >= 12, str([len(p) for p in parts]))
# 超长句按段数均分：不能切出只剩「了」这种一两个字的尾巴
parts = split_long_line("字" * 88)
ok("88 字均匀三段", len(parts) == 3 and all(len(p) <= 30 for p in parts) and min(len(p) for p in parts) >= 20, str([len(p) for p in parts]))
# 拉丁文优先落在空格上，别把单词拦腰切断
parts = split_long_line("the quick brown fox jumps over the lazy dog and keeps running")
ok("英文沿空格切", all(len(p) <= SUBTITLE_MAX_LINE for p in parts) and all(not p.startswith(" ") for p in parts), str(parts))
# 标点优先：断点范围内若有逗号，就切在逗号后面
parts = split_long_line("一" * 24 + "，" + "二" * 56)
ok("优先断在标点上", parts[0].endswith("，") and len(parts[0]) <= SUBTITLE_MAX_LINE, str([len(p) for p in parts]))

# ---- 流式翻译回调（打桩，不起真服务） ----
from app import translator as _mt  # noqa: E402

_orig_once, _orig_server = _mt._translate_once, _mt._server
_counter = {"n": 0}


def _fake_once(lines, tgt, timeout=180, context=None, on_line=None, glossary=None):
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

# ---- Cohere 词级时间戳缺失/重叠时的兜底 ----
_co = CohereAsr()


def _cohere_json(entries: list[dict], offset: float = 0.0) -> list[dict]:
    fd, path = tempfile.mkstemp(suffix=".json")
    os.close(fd)
    try:
        with open(path, "w", encoding="utf-8") as fh:
            _json.dump({"transcription": entries}, fh, ensure_ascii=False)
        return _co._from_json(path, offset)
    finally:
        os.remove(path)


_c1 = _cohere_json([
    {"text": "こんにちは、元気ですか", "offsets": {"from": 120000, "to": 132000},
     "words": None},
], offset=100.0)
ok("缺词时间戳时按 entry offsets 分配",
   bool(_c1) and _c1[0]["start"] >= 220.0 and _c1[-1]["end"] <= 232.01,
   str(_c1))
_c2 = _cohere_json([
    {"text": "Ahello world", "offsets": {"from": 0, "to": 5000},
     "words": [{"text": "hello world", "offsets": {"from": 1000, "to": 4000}}]},
], offset=500.0)
ok("开头漏词不从 0 秒起算", bool(_c2) and _c2[0]["start"] >= 500.0, str(_c2))
_c3 = _cohere_json([
    {"text": "hello world!!!", "offsets": {"from": 0, "to": 8000},
     "words": [{"text": "hello world", "offsets": {"from": 1000, "to": 3000}}]},
], offset=100.0)
ok("结尾漏词不超过 entry offsets",
   bool(_c3) and max(s["end"] for s in _c3) <= 108.01, str(_c3))
_c4 = _cohere_json([{"text": "うん" * 253, "offsets": {"from": 0, "to": 120000}}],
                   offset=12100.0)
ok("CTC 失败的长串拟声不生成霸屏字幕", _c4 == [], str(_c4[:2]))
_c5 = _cohere_json([
    {"text": "你好。再见", "offsets": {"from": 0, "to": 12000},
     "words": [{"text": "你好", "offsets": {"from": 0, "to": 1000}},
               {"text": "再见", "offsets": {"from": 10000, "to": 12000}}]},
], offset=50.0)
ok("词间长停顿不算进标点时长",
   len(_c5) == 2 and _c5[0]["end"] <= 51.2 and _c5[1]["start"] == 60.0, str(_c5))
_many = [{"start": 12150 + i * 0.16, "end": 12150 + i * 0.16 + 0.4,
          "text": "うん"} for i in range(40)]
_norm = CohereAsr._normalize_segments(_many)
ok("连续重叠短碎段不残留", _norm == [], str(_norm[:3]))
_ov = CohereAsr._normalize_segments([
    {"start": 1.0, "end": 2.0, "text": "你好"},
    {"start": 1.5, "end": 2.5, "text": "世界"},
])
ok("相邻重叠合并", len(_ov) == 1 and _ov[0]["text"] == "你好世界"
   and _ov[0]["end"] == 2.5, str(_ov))
_long_a = CohereAsr._normalize_segments([
    {"start": 1.0, "end": 3.0, "text": "甲" * 25},
    {"start": 2.0, "end": 4.0, "text": "乙" * 25},
])
ok("无法合并的重叠裁剪前一条结尾",
   len(_long_a) == 2 and _long_a[0]["end"] <= _long_a[1]["start"] + 1e-6,
   str([(s["start"], s["end"], len(s["text"])) for s in _long_a]))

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
from starlette.testclient import TestClient  # noqa: E402
from app.main import app as _http_app  # noqa: E402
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
    with TestClient(_http_app) as _c:
        _st = _c.get("/api/status")
        ok("状态端点返回 200", _st.status_code == 200, _st.status_code)
        ok("状态端点带语言与引擎", "languages" in _st.json() and "engines" in _st.json())
        _jl = _c.get("/api/jobs")
        ok("任务列表端点返回 200", _jl.status_code == 200 and isinstance(_jl.json(), list),
           _jl.status_code)
        _jl0 = _jl.json()[0] if _jl.json() else {}
        ok("任务列表带轻量句数且不发送 segments",
           "segment_count" in _jl0 and "segments" not in _jl0 if _jl0 else True,
           {k: _jl0.get(k) for k in ("id", "segment_count")})
        for _path in ("/", "/api/pick", "/api/upload", "/api/jobs/wbtest/proxy",
                      "/api/jobs/wbtest/layout", "/api/jobs/wbtest/seek"):
            for _method in ("get", "post"):
                _gone = getattr(_c, _method)(_path)
                ok(f"网页路由已移除 {_method.upper()} {_path}",
                   _gone.status_code in (404, 405), _gone.status_code)

        for _fmt in ("ass", "srt", "vtt", "ttml", "json", "md"):
            for _kind in ("source", "target", "bilingual"):
                _ex = _c.post("/api/jobs/wbtest/export", json={"fmt": _fmt, "kind": _kind})
                _label = f"导出 {_fmt}/{_kind}"
                if _ex.status_code != 200:
                    ok(_label, False, _ex.status_code)
                    continue
                _bytes = _ex.content
                _text = _bytes.decode("utf-8-sig")
                _wanted = "Hello" if _kind == "source" else "你好"
                _other = "你好" if _kind == "source" else "Hello"
                _good = _wanted in _text and (_kind == "bilingual" or _other not in _text)
                if _fmt == "json":
                    try:
                        _data = json.loads(_text)
                        _good = _good and isinstance(_data, (list, dict))
                    except ValueError:
                        _good = False
                ok(_label, _good and len(_bytes) > 20,
                   f"{len(_bytes)} bytes; {_text[:100]!r}")
        _sp = _c.post("/api/jobs/wbtest/save-prefs", json={"kind": "bad"})
        ok("保存偏好拒绝无效内容", _sp.status_code == 422, _sp.status_code)
        _sp = _c.post("/api/jobs/wbtest/save-prefs", json={"save_kind": "target", "save_fmt": "srt"})
        ok("任务保存偏好可更新", _sp.status_code == 200 and _sp.json()["save_kind"] == "target"
           and _sp.json()["save_fmt"] == "srt", _sp.text[:200])
        _spj = _c.get("/api/jobs/wbtest").json()
        ok("任务保存偏好持久返回", _spj["save_kind"] == "target" and _spj["save_fmt"] == "srt")

        ok("ASS 导出带 UTF-8 BOM",
           _c.post("/api/jobs/wbtest/export", json={"fmt": "ass"}).content.startswith(b"\xef\xbb\xbf"))
        ok("SRT 导出带 UTF-8 BOM",
           _c.post("/api/jobs/wbtest/export", json={"fmt": "srt"}).content.startswith(b"\xef\xbb\xbf"))
        ok("VTT 导出不带 BOM",
           not _c.post("/api/jobs/wbtest/export", json={"fmt": "vtt"}).content.startswith(b"\xef\xbb\xbf"))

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
        # 已翻条数：翻译阶段的唯一进度信号（句数不动，只有它在长）。
        # 用一个独立任务，别动上面那条——后面还有依赖它内容和 ETag 的断言
        _tr = Job(id="wbtrans", source_name="t.mp4", source_path=os.path.join(_d, "t.mp4"),
                  status="translating")
        _tr.segments = [{"start": 0.0, "end": 1.0, "text": "a", "translation": "甲"},
                        {"start": 1.0, "end": 2.0, "text": "b"}]
        _jm._jobs["wbtrans"] = _tr
        ok("状态端点带已翻条数",
           _c.get("/api/jobs/wbtrans/state").json()["translated"] == 1)
        _tr.segments[1]["translation"] = "乙"
        ok("翻译中计数跟着长",
           _c.get("/api/jobs/wbtrans/state").json()["translated"] == 2)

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

        # 播放器上报播放位置 → 界面能拉到
        _rp = _c.post("/api/jobs/wbtest/playback",
                      json={"position": 1.5, "paused": False})
        ok("播放位置上报返回 200", _rp.status_code == 200, _rp.status_code)
        _pb = _c.get("/api/jobs/wbtest/playback").json()
        ok("播放位置能查到", abs(_pb["position"] - 1.5) < 1e-6, _pb)
        ok("播放位置标为在线", _pb["online"] is True, _pb)
        ok("播放位置算出当前句", _pb["cue"] == 0, _pb)
        ok("播放位置带最近句", _pb["near"] == 0, _pb)
        ok("不再分网页/播放器两个播放源", "sources" not in _pb and "web" not in _pb, _pb)

        # 超过有效期就算离线（模拟把上报时间改老）
        _wb.playback["player"]["at"] = time.time() - 60
        _pb2 = _c.get("/api/jobs/wbtest/playback").json()
        ok("超时后判为离线", _pb2["online"] is False, _pb2)
        ok("状态端点不再带跳句信箱",
           not any(k.startswith("seek_") for k in _sj), _sj)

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

        # ---- 字幕样式：一份真源，导出 / Rust 播放器共用 ----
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
_job_dir(_r, "tre", status="error", phase="transcribe", progress=0.4,
         stage="转录失败", segments=_seg, offset=33.0, error="asr boom")
_job_dir(_r, "mte", status="error", phase="translate", progress=0.6,
         stage="翻译失败", segments=_seg, error="mt boom")
_workdir = jobs_mod.WORK_DIR
jobs_mod.WORK_DIR = _r
jobs_mod._jobs.clear()
try:
    jobs_mod.load_persisted_jobs()
    _cxl, _cxt, _itp = (jobs_mod._jobs[k] for k in ("cxl", "cxt", "itp"))
    _oldfmt = jobs_mod._jobs["old"]
    _tre, _mte = jobs_mod._jobs["tre"], jobs_mod._jobs["mte"]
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
ok("转录失败恢复 segments/ckpt", len(_tre.segments) == 2 and len(_tre.ckpt_segments) == 2
   and abs(_tre.ckpt_offset - 33.0) < 1e-6 and _tre.error == "asr boom")
ok("转录失败可续跑但不可翻译", _tre.to_dict(False)["resumable"] is True)
ok("翻译失败保留完整 segments 且不可转录续跑", len(_mte.segments) == 2
   and not _mte.ckpt_segments and _mte.to_dict(False)["resumable"] is False
   and _mte.error == "mt boom")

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
# recordings 是共享录制目录；其他无法识别的旧目录也不能按“过期目录”整棵删掉。
_rec_dir = os.path.join(_sw, "recordings")
os.makedirs(_rec_dir)
_rec_file = os.path.join(_rec_dir, "old.flv")
open(_rec_file, "wb").write(b"keep")
_unknown_dir = os.path.join(_sw, "shared-cache")
os.makedirs(_unknown_dir)
_unknown_file = os.path.join(_unknown_dir, "keep.bin")
open(_unknown_file, "wb").write(b"keep")
for _p in (_rec_file, _rec_dir, _unknown_file, _unknown_dir):
    os.utime(_p, (_old_t, _old_t))
_hex_dir = os.path.join(_sw, "abcd1234ef56")
os.makedirs(_hex_dir)
os.utime(_hex_dir, (_old_t, _old_t))
jobs_mod.WORK_DIR = _sw
try:
    jobs_mod._sweep_work_dir()
finally:
    jobs_mod.WORK_DIR = _workdir
ok("仍在使用的老任务不被清理", os.path.isdir(_keep))
ok("真正过期的任务被清理", not os.path.isdir(_drop))
ok("无 job.json 的合法任务 id 仍可清理", not os.path.isdir(_hex_dir))
ok("work/recordings 永不被任务清理删除", os.path.isfile(_rec_file))
ok("无法识别的旧共享目录不被清理", os.path.isfile(_unknown_file))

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

# ---- 重提/续跑：清取消标志、拒绝活动任务、error 按阶段重试 ----
class _CaptureExecutor:
    def __init__(self):
        self.calls = []

    def submit(self, fn, *args):
        self.calls.append((fn, args))


_retry_dir = tempfile.mkdtemp()
_retry_jobs = {
    "mtok": Job(id="mtok", source_name="x.mp4", source_path="x.mp4",
                status="cancelled", phase="translate", cancel_requested=True,
                segments=list(_seg)),
    "ctrans": Job(id="ctrans", source_name="x.mp4", source_path="x.mp4",
                  status="cancelled", phase="transcribe", segments=list(_seg)),
    "itrans": Job(id="itrans", source_name="x.mp4", source_path="x.mp4",
                  status="interrupted", phase="transcribe", segments=list(_seg)),
    "asrerr": Job(id="asrerr", source_name="x.mp4", source_path="x.mp4",
                  status="error", phase="transcribe", segments=list(_seg)),
    "mterr": Job(id="mterr", source_name="x.mp4", source_path="x.mp4",
                 status="error", phase="translate", segments=list(_seg)),
    "rsume": Job(id="rsume", source_name="x.mp4", source_path="x.mp4",
                 status="error", phase="transcribe", cancel_requested=True,
                 segments=list(_seg), ckpt_segments=list(_seg), ckpt_offset=12.0),
    "fresh": Job(id="fresh", source_name="x.mp4", source_path="x.mp4",
                 status="error", phase="transcribe"),
}
_saved_jobs, jobs_mod._jobs = jobs_mod._jobs, _retry_jobs
_saved_exec, jobs_mod._executor = jobs_mod._executor, _CaptureExecutor()
_saved_workdir = jobs_mod.WORK_DIR
jobs_mod.WORK_DIR = _retry_dir
try:
    _mtj = jobs_mod.submit_translate("mtok")
    ok("重提翻译清除取消标志", _mtj.cancel_requested is False
       and _mtj.status == "translating" and _mtj.run_id == 1)
    ok("翻译重提进入单 worker 队列", len(jobs_mod._executor.calls) == 1
       and jobs_mod._executor.calls[0][1][1] == 1, jobs_mod._executor.calls)
    ok("活动任务禁止重复翻译", _raises(lambda: jobs_mod.submit_translate("mtok"))
       and len(jobs_mod._executor.calls) == 1)
    ok("has_active_jobs 识别翻译排队", jobs_mod.has_active_jobs() is True)
    try:
        _main.job_translate("asrerr", _main.TranslateReq())
        _asr_api_status = 0
    except _main.HTTPException as _e:
        _asr_api_status = _e.status_code
    ok("API 拒绝转录失败直接翻译", _asr_api_status == 409, _asr_api_status)
    for _partial_id, _label in (("ctrans", "取消"), ("itrans", "中断")):
        try:
            jobs_mod.submit_translate(_partial_id)
            _partial_ok = True
        except ValueError:
            _partial_ok = False
        ok(f"{_label}的转录半成品不能直接翻译", not _partial_ok)
        ok(f"{_label}拒绝翻译后仍保持原阶段",
           _retry_jobs[_partial_id].status == "cancelled" if _partial_id == "ctrans"
           else _retry_jobs[_partial_id].status == "interrupted")
    _main.job_translate("mterr", _main.TranslateReq())
    _mte2 = jobs_mod._jobs["mterr"]
    ok("API 接受翻译失败重试", _mte2.status == "translating" and _mte2.error is None
       and _mte2.cancel_requested is False)
    _main.job_resume("rsume")
    _rs = jobs_mod._jobs["rsume"]
    ok("API 接受 error 转录续跑并清取消", _rs.status == "running"
       and _rs.cancel_requested is False and _rs.run_id == 1)
    ok("续跑传递已有断点", jobs_mod._executor.calls[-1][1][1] is True)
    ok("活动任务禁止重复续跑", _raises(lambda: jobs_mod.resume_job("rsume")))
    _fresh = jobs_mod.resume_job("fresh")
    ok("无 ckpt 的转录失败允许从头跑", _fresh.status == "running"
       and jobs_mod._executor.calls[-1][1][1] is False)
    for _j in _retry_jobs.values():
        if _j.status in jobs_mod.ACTIVE_STATUSES:
            _j.status = "done"
    ok("无活动任务时模型闸门放行", jobs_mod.has_active_jobs() is False)

    # 旧 worker 在探测时长时被新一轮取代：随后的异常/finally 都不得覆盖新状态。
    _stale = Job(id="stale", source_name="x.mp4", source_path="x.mp4",
                 status="running", phase="transcribe", duration=0.0, run_id=1)
    _retry_jobs["stale"] = _stale
    _writes = []
    _orig_probe = jobs_mod._probe_duration
    _orig_write = jobs_mod._write_job_json

    def _probe_then_replace(path):
        _stale.run_id += 1
        _stale.status = "translating"
        _stale.stage = "新任务"
        _stale.elapsed = 99.0
        raise RuntimeError("stale failure")

    def _record_write(job, data):
        _writes.append((job.run_id, dict(data)))

    jobs_mod._probe_duration = _probe_then_replace
    jobs_mod._write_job_json = _record_write
    try:
        jobs_mod._run_transcribe(_stale, False, 1)
    finally:
        jobs_mod._probe_duration = _orig_probe
        jobs_mod._write_job_json = _orig_write
    ok("旧 worker 异常不覆盖新状态", _stale.status == "translating"
       and _stale.stage == "新任务" and _stale.elapsed == 99.0)
    ok("旧 worker finally 不落盘", _writes == [], _writes)
finally:
    jobs_mod._jobs = _saved_jobs
    jobs_mod._executor = _saved_exec
    jobs_mod.WORK_DIR = _saved_workdir

# 写回与续跑的竞态：旧实现可在状态检查后被 resume_job 插入，导致正式字幕
# 已更新但 ckpt_segments 仍是旧前缀，随后续跑覆盖用户校对。
import threading as _threading  # noqa: E402
from concurrent.futures import ThreadPoolExecutor as _TPE  # noqa: E402

_race_dir = tempfile.mkdtemp()
_race_job = Job(id="race1", source_name="x.mp4", source_path="x.mp4",
                status="cancelled", phase="transcribe",
                segments=[{"start": 0.0, "end": 1.0, "text": "old"}],
                ckpt_segments=[{"start": 0.0, "end": 1.0, "text": "old"}],
                ckpt_offset=1.0)
_saved_race_jobs, jobs_mod._jobs = jobs_mod._jobs, {"race1": _race_job}
_saved_race_exec, jobs_mod._executor = jobs_mod._executor, _CaptureExecutor()
_saved_race_workdir = jobs_mod.WORK_DIR
_saved_write_json = jobs_mod._write_job_json
jobs_mod.WORK_DIR = _race_dir
_race_started = _threading.Event()
_race_release = _threading.Event()
_race_original_write = jobs_mod._write_job_json
_race_state = {"entered": False}


def _block_snapshot(job, data):
    # update_segments 在锁内生成快照后才调用；若锁错误地在写盘前释放，
    # 这里会给 resume_job 一个明确的插入窗口。
    if job.id == "race1" and data.get("segments", [{}])[0].get("text") == "user edit" \
            and not _race_state["entered"]:
        _race_state["entered"] = True
        _race_started.set()
        _race_release.wait(timeout=5)
    _race_original_write(job, data)


jobs_mod._write_job_json = _block_snapshot
try:
    _edit = [{"start": 0.0, "end": 1.0, "text": "user edit"}]
    with _TPE(max_workers=2) as _pool:
        _write_future = _pool.submit(jobs_mod.update_segments, "race1", _edit, 1)
        assert _race_started.wait(timeout=5), "写回没有进入预期快照点"
        _resume_future = _pool.submit(jobs_mod.resume_job, "race1")
        time.sleep(0.1)
        ok("写回临界区阻止续跑插入", not _resume_future.done(),
           "resume_job 在写回快照完成前修改了任务")
        _race_release.set()
        _written_job = _write_future.result(timeout=5)
        _resume_future.result(timeout=5)
    # 写回先完成且仍为 cancelled，随后续跑才合法进入 running；它拿到的必须是
    # 已同步的新 checkpoint，而不是旧前缀。
    ok("写回与续跑顺序完成", _written_job.segments[0]["text"] == "user edit")
    ok("续跑拿到校对后的 checkpoint",
       _race_job.ckpt_segments[0]["text"] == "user edit"
       and _race_job.ckpt_offset == 1.0, _race_job.ckpt_segments)
    with open(os.path.join(_race_dir, "race1", "job.json"), encoding="utf-8") as _f:
        _race_disk = json.load(_f)
    ok("竞态后的持久化字幕与断点一致",
       _race_disk["segments"][0]["text"] == "user edit"
       and _race_disk["offset"] == 1.0, _race_disk.get("segments"))
finally:
    _race_release.set()
    jobs_mod._write_job_json = _saved_write_json
    jobs_mod._jobs = _saved_race_jobs
    jobs_mod._executor = _saved_race_exec
    jobs_mod.WORK_DIR = _saved_race_workdir

# 模型切换：有活动任务时必须在任何设置写入/侧车停止前返回 409。
_switch_jobs = {"busy-model": Job(
    id="busymodel", source_name="x.mp4", source_path="x.mp4", status="running")}
_saved_switch_jobs, jobs_mod._jobs = jobs_mod._jobs, _switch_jobs
_saved_current = _models.current
_saved_set = _models.set_settings
_switch_calls = {"current": 0, "set": 0}


def _unexpected_current(**kw):
    _switch_calls["current"] += 1
    return {"asr": _JA, "mt": _MT}


def _unexpected_set(**kw):
    _switch_calls["set"] += 1
    raise AssertionError("active job must block settings write")


_models.current = _unexpected_current
_models.set_settings = _unexpected_set
try:
    try:
        _main.set_models(_main.ModelsReq(asr=_OLD, mt=None))
        _switch_status = 0
    except _main.HTTPException as _e:
        _switch_status = _e.status_code
finally:
    _models.current = _saved_current
    _models.set_settings = _saved_set
    jobs_mod._jobs = _saved_switch_jobs
ok("活动任务时模型切换回 409", _switch_status == 409, _switch_status)
ok("409 不改模型设置", _switch_calls == {"current": 0, "set": 0}, _switch_calls)

# 显式空列表不是“没有传 segments”：必须拒绝并保留已有字幕。
_empty_job = Job(id="emptyseg", source_name="x.mp4", source_path="x.mp4",
                 status="cancelled", phase="translate",
                 segments=[{"start": 0.0, "end": 1.0, "text": "keep"}])
_saved_empty_jobs, jobs_mod._jobs = jobs_mod._jobs, {"emptyseg": _empty_job}
try:
    try:
        jobs_mod.submit_translate("emptyseg", segments=[])
        _empty_rejected = False
    except ValueError:
        _empty_rejected = True
    ok("空 segments 不能清空已有字幕并提交翻译", _empty_rejected)
    ok("空 segments 拒绝后原字幕保留",
       len(_empty_job.segments) == 1 and _empty_job.status == "cancelled")
finally:
    jobs_mod._jobs = _saved_empty_jobs

# 旧翻译 worker 的终态发布/落盘与重提竞态。屏障模拟“检查 run_id 后、旧快照
# 写完前”的窗口；新实现的原子提交持锁经过屏障，因此重提不能插入。
_term_dir = tempfile.mkdtemp()
_term_job = Job(id="termrace", source_name="x.mp4", source_path="x.mp4",
                status="translating", phase="translate",
                segments=[{"start": 0.0, "end": 1.0, "text": "old"}])
_saved_term_jobs, jobs_mod._jobs = jobs_mod._jobs, {"termrace": _term_job}
_saved_term_exec, jobs_mod._executor = jobs_mod._executor, _CaptureExecutor()
_saved_term_workdir = jobs_mod.WORK_DIR
_saved_term_write = jobs_mod._write_job_json
_saved_term_hw = None
jobs_mod.WORK_DIR = _term_dir
_term_started = _threading.Event()
_term_release = _threading.Event()
_term_entered = False
_term_original_write = jobs_mod._write_job_json
_term_resubmit_started = _threading.Event()
_term_resubmit_original = jobs_mod.submit_translate


def _observed_resubmit(*args, **kwargs):
    _term_resubmit_started.set()
    return _term_resubmit_original(*args, **kwargs)


jobs_mod.submit_translate = _observed_resubmit


def _block_terminal_snapshot(job, data):
    global _term_entered
    if job.id == "termrace" and data.get("status") == "cancelled" and not _term_entered:
        _term_entered = True
        _term_started.set()
        assert _term_release.wait(timeout=5)
    _term_original_write(job, data)


jobs_mod._write_job_json = _block_terminal_snapshot
# 避免真实 llama-server / 硬件探测。
import app.hardware as _hw_mod  # noqa: E402
_saved_hw_current = _hw_mod.current
_hw_mod.current = lambda: {"keep_warm": True}
import app.translator as _translator_mod  # noqa: E402
_saved_translate_lines = _translator_mod.translate_lines


def _cancel_translate(*args, **kwargs):
    raise jobs_mod.JobCancelled()


_translator_mod.translate_lines = _cancel_translate
try:
    _term_job.run_id = 1
    with _TPE(max_workers=2) as _pool:
        _old_future = _pool.submit(jobs_mod._run_translate, _term_job, 1)
        assert _term_started.wait(timeout=5), "旧 worker 未进入终态快照"
        # 旧实现此时 status 已是 cancelled 且锁已释放，submit 会成功并写新快照。
        # 新实现仍持锁，因此这里应等待，直到旧终态快照完成。
        _resubmit_future = _pool.submit(
            jobs_mod.submit_translate, "termrace",
            [{"start": 0.0, "end": 1.0, "text": "user-new"}],
        )
        assert _term_resubmit_started.wait(timeout=5), "重提线程没有开始执行"
        # 等待者已启动且屏障仍未放行；此时若旧实现已释放锁，它必然能完成。
        time.sleep(0.05)
        ok("旧 worker 终态提交阻止重提插入", not _resubmit_future.done(),
           "重提在旧终态快照完成前插入")
        _term_release.set()
        _old_future.result(timeout=5)
        _new_job = _resubmit_future.result(timeout=5)
    ok("重提递增 run_id", _new_job.run_id == 2 and _new_job.status == "translating")
    with open(os.path.join(_term_dir, "termrace", "job.json"), encoding="utf-8") as _f:
        _term_disk = json.load(_f)
    ok("旧 worker 快照未覆盖重提",
       _term_disk["status"] == "translating"
       and _term_disk["segments"][0]["text"] == "user-new",
       (_term_disk.get("status"), _term_disk.get("segments")))
finally:
    _term_release.set()
    _translator_mod.translate_lines = _saved_translate_lines
    _hw_mod.current = _saved_hw_current
    jobs_mod._write_job_json = _saved_term_write
    jobs_mod.submit_translate = _term_resubmit_original
    jobs_mod._jobs = _saved_term_jobs
    jobs_mod._executor = _saved_term_exec
    jobs_mod.WORK_DIR = _saved_term_workdir

# ---- R3：导出/保存、元数据删除、取消代际与翻译取消异常 ----
_r3_dir = tempfile.mkdtemp()
_r3_job = Job(id="r3save", source_name="x.mp4", source_path="x.mp4",
              status="translating", phase="translate",
              segments=[{"start": 0.0, "end": 1.0, "text": "old", "translation": "旧"}])
_saved_r3_jobs, jobs_mod._jobs = jobs_mod._jobs, {"r3save": _r3_job}
_saved_r3_workdir = jobs_mod.WORK_DIR
jobs_mod.WORK_DIR = _r3_dir
try:
    _save_empty = _c.post("/api/jobs/r3save/save", json={"segments": []})
    ok("/save 空列表返回 409 且不清空", _save_empty.status_code == 409
       and len(_r3_job.segments) == 1 and _r3_job.segments[0]["text"] == "old",
       _save_empty.text[:200])
    _save_running = _c.post("/api/jobs/r3save/save", json={"segments": [
        {"start": 0.0, "end": 1.0, "text": "replacement"}]})
    ok("/save 不能在翻译中替换任务字幕", _save_running.status_code == 409
       and len(_r3_job.segments) == 1 and _r3_job.segments[0]["text"] == "old",
       _save_running.text[:200])

    # 非活动任务同样不能借 /save 或 /segments 把已有字幕清空（R4 finding）。
    _idle_job = Job(id="r3idle", source_name="y.mp4", source_path="y.mp4",
                    status="transcribed", phase="transcribe",
                    segments=[{"start": 0.0, "end": 1.0, "text": "keep"}])
    jobs_mod._jobs["r3idle"] = _idle_job
    _idle_save = _c.post("/api/jobs/r3idle/save", json={"segments": []})
    ok("非活动任务 /save 空列表不清空字幕",
       _idle_save.status_code == 409 and len(_idle_job.segments) == 1
       and _idle_job.segments[0]["text"] == "keep", _idle_save.text[:200])
    _idle_segs = _c.post("/api/jobs/r3idle/segments", json={
        "segments": [], "total": 1})
    ok("/segments 空列表不清空字幕",
       _idle_segs.status_code == 409 and len(_idle_job.segments) == 1
       and _idle_job.segments[0]["text"] == "keep", _idle_segs.text[:200])

    _cancel_old_run = jobs_mod.request_cancel
    _r3_job.status = "cancelled"
    _r3_job.run_id = 7
    try:
        _cancel_old_run("r3save", expected_run_id=6)
        _stale_cancel_ok = True
    except ValueError:
        _stale_cancel_ok = False
    ok("迟到的取消不能作用于新 run", not _stale_cancel_ok and not _r3_job.cancel_requested)
finally:
    jobs_mod._jobs = _saved_r3_jobs
    jobs_mod.WORK_DIR = _saved_r3_workdir

# 元数据旧快照不得在写回后落盘，也不得在删除后重建目录。
_meta_dir = tempfile.mkdtemp()
_meta_job = Job(id="meta1", source_name="x.mp4", source_path="x.mp4",
                status="cancelled", phase="translate",
                segments=[{"start": 0.0, "end": 1.0, "text": "old"}])
_saved_meta_jobs, jobs_mod._jobs = jobs_mod._jobs, {"meta1": _meta_job}
_saved_meta_workdir = jobs_mod.WORK_DIR
_saved_meta_write = jobs_mod._write_job_json
jobs_mod.WORK_DIR = _meta_dir
try:
    jobs_mod.persist_meta(_meta_job)
    _meta_started = _threading.Event()
    _meta_release = _threading.Event()
    _meta_entered = False

    def _block_meta_snapshot(job, data):
        global _meta_entered
        if job.id == "meta1" and data.get("sub_offset") == -0.25 and not _meta_entered:
            _meta_entered = True
            _meta_started.set()
            assert _meta_release.wait(timeout=5)
        _saved_meta_write(job, data)

    jobs_mod._write_job_json = _block_meta_snapshot
    _meta_job.sub_offset = -0.25
    with _TPE(max_workers=2) as _pool:
        _meta_future = _pool.submit(jobs_mod.persist_meta, _meta_job)
        assert _meta_started.wait(timeout=5)
        _edit_future = _pool.submit(jobs_mod.update_segments, "meta1", [
            {"start": 0.0, "end": 1.0, "text": "user-new"}], 1)
        time.sleep(0.05)
        ok("元数据写盘期间写回不能插入", not _edit_future.done())
        _meta_release.set()
        _meta_future.result(timeout=5)
        _edit_future.result(timeout=5)
    with open(os.path.join(_meta_dir, "meta1", "job.json"), encoding="utf-8") as _f:
        _meta_disk = json.load(_f)
    ok("元数据快照不会回退写回字幕",
       _meta_disk["segments"][0]["text"] == "user-new", _meta_disk.get("segments"))

    # 删除后的旧对象即使被再次 persist，也不能重建 job.json。
    jobs_mod.delete_job("meta1")
    jobs_mod.persist_meta(_meta_job)
    ok("已删除任务的迟到元数据写盘不复活目录",
       not os.path.exists(os.path.join(_meta_dir, "meta1", "job.json")))
finally:
    _meta_release.set()
    jobs_mod._write_job_json = _saved_meta_write
    jobs_mod._jobs = _saved_meta_jobs
    jobs_mod.WORK_DIR = _saved_meta_workdir

# JobCancelled 必须穿透批翻译与逐行兜底，不能被当成普通模型错误重试。
_saved_once = _translator_mod._translate_once
_cancel_calls = {"n": 0}


def _cancel_once(*args, **kwargs):
    _cancel_calls["n"] += 1
    raise jobs_mod.JobCancelled()


_translator_mod._translate_once = _cancel_once
try:
    try:
        _translator_mod.translate_lines(["hello"], tgt="zh")
        _cancel_propagated = False
    except jobs_mod.JobCancelled:
        _cancel_propagated = True
    ok("翻译取消异常立即穿透重试", _cancel_propagated and _cancel_calls["n"] == 1,
       _cancel_calls)
finally:
    _translator_mod._translate_once = _saved_once

# 取消落在「逐条补翻」那一步（整批解析过了，但某条照抄原文要单条重翻）时
# 同样要原样穿透：这里以前误写成 `raise _filled_progress()`，会变成 TypeError
# 把取消吞掉；而且批末那次进度快照也没人发了。
_saved_once2 = _translator_mod._translate_once
_cancel_calls2 = {"n": 0}


def _cancel_in_fallback(lines, tgt, **kwargs):
    _cancel_calls2["n"] += 1
    if _cancel_calls2["n"] == 1:
        return list(lines)  # 批量照抄原文 → 触发逐条补翻
    raise jobs_mod.JobCancelled()


_translator_mod._translate_once = _cancel_in_fallback
try:
    try:
        _translator_mod.translate_lines(["hello"], tgt="zh")
        _fallback_result = "no-exception"
    except jobs_mod.JobCancelled:
        _fallback_result = "cancelled"
    except Exception as e:  # noqa: BLE001 —— 旧 bug 在这里变成 TypeError
        _fallback_result = type(e).__name__
finally:
    _translator_mod._translate_once = _saved_once2
ok("逐条补翻中的取消原样穿透（不会变成 TypeError）",
   _fallback_result == "cancelled" and _cancel_calls2["n"] == 2, _fallback_result)

# ---- 直播录制：同 URL 并发启动只建一个 job；停止超时不能谎报成功 ----
from app import live_rec as _lr  # noqa: E402

_lr_jobs_saved = _lr._jobs
_lr_starting_saved = _lr._starting
_lr._jobs = {}
_lr._starting = {}
_lr_resolve_saved = _live.resolve
_lr_out_saved = _lr.OUT_DIR
_lr.OUT_DIR = tempfile.mkdtemp()
_resolve_gate = _threading.Event()
_resolve_entered = _threading.Event()
_resolve_count = [0]
_lr_loop_saved = _lr._loop
_rec_stop = _threading.Event()
_started_threads = []


def _slow_resolve(url):
    _resolve_count[0] += 1
    _resolve_entered.set()
    _resolve_gate.wait(timeout=5)
    return {"room_id": "room1", "title": "并发房间"}


def _controlled_loop(job):
    _started_threads.append(job)
    while not _rec_stop.wait(0.02):
        pass
    job["ended"] = time.time()


class _FakeThread:
    def __init__(self, alive=True):
        self._alive = alive

    def is_alive(self):
        return self._alive

    def join(self, timeout=None):
        return None


try:
    _live.resolve = _slow_resolve
    _lr._loop = _controlled_loop
    with _TPE(max_workers=2) as _pool:
        _f1 = _pool.submit(_lr.record_start, "https://live.test/room")
        _resolve_entered.wait(timeout=5)
        _f2 = _pool.submit(_lr.record_start, "https://live.test/room")
        time.sleep(0.05)  # 让第二个调用进入启动等待，而不是重复 resolve
        _resolve_gate.set()
        _s1, _s2 = _f1.result(timeout=5), _f2.result(timeout=5)
    ok("同 URL 并发 start 只解析/启动一次", _resolve_count[0] == 1
       and _s1["path"] == _s2["path"] and len(_lr._jobs) == 1,
       (_resolve_count, _s1, _s2))

    _rec_stop.set()
    if _started_threads:
        _started_threads[0]["thread"].join(timeout=2)
    _still = {
        "url": "u", "path": "x.flv", "title": "t", "bytes": 1, "started": 0,
        "hint": "", "stop": _threading.Event(), "resp": None, "ended": None,
        "finalizing": False, "thread": _FakeThread(alive=True),
    }
    _lr._jobs["busy-stop"] = _still
    _join_saved = _FakeThread.join
    _FakeThread.join = lambda self, timeout=None: ok(
        "停止最多等待 20 秒", timeout == 20.0, timeout)
    try:
        _stop_snap = _lr.record_stop("busy-stop")
    finally:
        _FakeThread.join = _join_saved
    ok("join 超时仍存活时 stopped=false", _stop_snap["stopped"] is False
       and _stop_snap["recording"] is True and _stop_snap["finalizing"] is False
       and _stop_snap["stopping"] is True, _stop_snap)
    _still["finalizing"] = True
    _fin_snap = _lr._snapshot(_still)
    ok("收尾阶段真实标记 finalizing 且不再算录制中",
       _fin_snap["finalizing"] is True and _fin_snap["recording"] is False, _fin_snap)
finally:
    _rec_stop.set()
    for _job in _started_threads:
        _job["stop"].set()
        _job["thread"].join(timeout=2)
    _live.resolve = _lr_resolve_saved
    _lr._loop = _lr_loop_saved
    _lr.OUT_DIR = _lr_out_saved
    _lr._jobs = _lr_jobs_saved
    _lr._starting = _lr_starting_saved

# ---- 翻译服务日志：重开先关旧句柄，进程存活时不得提前关闭 ----
from app.translator import LlamaServer as _LlamaServer  # noqa: E402


class _LogFile:
    def __init__(self):
        self.closed = 0
        self.flushed = 0

    def flush(self):
        self.flushed += 1

    def close(self):
        self.closed += 1


class _Proc:
    def __init__(self, alive):
        self.alive = alive
        self.waited = 0
        self.exited = _threading.Event()

    def poll(self):
        return None if self.alive else 0

    def wait(self, timeout=None):
        self.waited += 1
        if self.alive:
            self.exited.wait(timeout if timeout is not None else 1.0)
        if self.alive:
            raise TimeoutError("still running")
        return 0

    def finish(self):
        self.alive = False
        self.exited.set()


_srv = _LlamaServer()
_old_log = _LogFile()
_srv._log = _old_log
_srv._proc = _Proc(alive=False)
_srv.healthy = lambda: False
_srv.stop()
ok("stop 关闭已退出进程的旧日志", _old_log.closed == 1 and _srv._log is None)

_srv2 = _LlamaServer()
_live_log = _LogFile()
_live_proc = _Proc(alive=True)
_srv2._log = _live_log
_srv2._proc = _live_proc
_srv2._close_log_after_exit(_live_proc)
ok("进程仍活着时不关闭日志", _live_log.closed == 0 and _srv2._log is None)
_live_proc.finish()
for _ in range(100):
    if _live_log.closed:
        break
    time.sleep(0.02)
ok("旧进程退出后后台关闭旧日志", _live_log.closed == 1)

# ---- 本机 HTTP：Host 防 DNS rebinding，写请求校验同源 Origin ----
from app.httpapi import _host_allowed, _origin_allowed  # noqa: E402

ok("本机 Host 与当前端口可用", _host_allowed("127.0.0.1:8765", 8765)
   and _host_allowed("localhost:8765", 8765)
   and _host_allowed("[::1]:8765", 8765))
ok("默认 80 端口可省略", _host_allowed("127.0.0.1", 80))
for _bad_host in (
    "evil.example:8765", "127.0.0.1:8766", "127.0.0.1",
    "localhost", "user@127.0.0.1:8765", "127.0.0.1:bad",
):
    ok(f"非法 Host 被拒绝：{_bad_host}", not _host_allowed(_bad_host, 8765))
ok("无 Origin 的本机客户端不受影响", _origin_allowed(None, "127.0.0.1:8765"))
ok("同源 Origin 写请求可用", _origin_allowed(
    "http://127.0.0.1:8765", "127.0.0.1:8765"))
for _bad_origin in (
    "https://127.0.0.1:8765", "http://localhost:8765",
    "http://127.0.0.1:8766", "https://evil.example", "null",
):
    ok(f"跨源写请求被拒绝：{_bad_origin}", not _origin_allowed(
        _bad_origin, "127.0.0.1:8765"))

# 直接调用 ASGI，验证中间件确实拦截，而不只是辅助函数正确。
import asyncio as _asyncio  # noqa: E402


def _asgi_status(method: str, host: str, origin: str | None = None) -> int:
    headers = [(b"host", host.encode("latin-1"))]
    if origin is not None:
        headers.append((b"origin", origin.encode("latin-1")))
    scope = {
        "type": "http", "asgi": {"version": "3.0"}, "http_version": "1.1",
        "method": method, "scheme": "http", "path": "/api/status",
        "raw_path": b"/api/status", "query_string": b"", "headers": headers,
        "server": ("127.0.0.1", 8765), "client": ("127.0.0.1", 54321),
    }
    seen = []

    async def _receive():
        return {"type": "http.request", "body": b"", "more_body": False}

    async def _send(message):
        if message["type"] == "http.response.start":
            seen.append(message["status"])

    _asyncio.run(_http_app(scope, _receive, _send))
    return seen[0] if seen else 0


ok("ASGI 拒绝非法 Host", _asgi_status("GET", "evil.example:8765") == 403)
ok("ASGI 接受本机 Host", _asgi_status("GET", "127.0.0.1:8765") == 200)
ok("ASGI 拒绝跨源 POST", _asgi_status("POST", "127.0.0.1:8765",
                                       "http://evil.example") == 403)
ok("ASGI 接受同源 POST 的校验并进入路由", _asgi_status(
    "POST", "127.0.0.1:8765", "http://127.0.0.1:8765") in {404, 405, 422})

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

# ---- 端口自治：后端自调用必须用本进程真实端口，不能写死 8765 ----
import os as _os  # noqa: E402

from app import live_level as _ll  # noqa: E402

_old_env = {k: _os.environ.get(k) for k in ("SUBTRANS_LOCAL_BASE", "SUBT_PORT")}
_old_argv = sys.argv
try:
    _os.environ.pop("SUBTRANS_LOCAL_BASE", None)
    _os.environ.pop("SUBT_PORT", None)
    sys.argv = ["uvicorn", "app.main:app", "--port", "8766"]
    ok("端口取自 uvicorn 的 --port", _ll._port() == 8766, str(_ll._port()))
    ok("自调用地址跟着端口走", _ll._local_base() == "http://127.0.0.1:8766", _ll._local_base())
    _os.environ["SUBT_PORT"] = "8767"
    ok("环境变量优先于命令行", _ll._port() == 8767, str(_ll._port()))
    _os.environ["SUBTRANS_LOCAL_BASE"] = "http://127.0.0.1:9001/"
    ok("显式 origin 最优先且去掉尾斜杠", _ll._local_base() == "http://127.0.0.1:9001", _ll._local_base())
finally:
    for _k, _v in _old_env.items():
        if _v is None:
            _os.environ.pop(_k, None)
        else:
            _os.environ[_k] = _v
    sys.argv = _old_argv

ok("直链校验只放行 http/https",
   _live.is_direct_stream("https://cdn/a.m3u8")
   and not _live.is_direct_stream("file:///C:/x/a.mp4"))

# ---- query 参数按注解转换（?force=0 不能当 True） ----
from app.httpapi import _coerce_query  # noqa: E402

_qerr: list = []
ok("query bool：1/true 为真，0/false 为假",
   _coerce_query(bool, "1", _qerr, ["force"]) is True
   and _coerce_query(bool, "true", _qerr, ["force"]) is True
   and _coerce_query(bool, "0", _qerr, ["force"]) is False
   and _coerce_query(bool, "FALSE", _qerr, ["force"]) is False
   and _coerce_query(bool, "off", _qerr, ["force"]) is False)
ok("query int 从字符串解析", _coerce_query(int, "12", _qerr, ["n"]) == 12)
_qerr.clear()
_coerce_query(bool, "maybe", _qerr, ["force"])
ok("query bool 非法值报错", len(_qerr) == 1 and _qerr[0]["loc"] == ["force"])

# ---- 模型清单带官方 sha256，下载后校验不对就删坏文件 ----
import hashlib as _hl  # noqa: E402
import shutil as _shutil  # noqa: E402
import tempfile as _tempfile  # noqa: E402

from app import model_lib as _mlib  # noqa: E402

ok("模型清单每份都有 64 位 sha256",
   all(len(e.get("sha256") or "") == 64 and
       all(c in "0123456789abcdef" for c in e["sha256"]) for e in _mlib.LIB))

_mroot = _tempfile.mkdtemp(prefix="subtrans-modelsha-")
_saved = (_mlib.ROOT, _mlib.CHUNK, _mlib._fetch_range)
try:
    _mlib.ROOT = _mroot
    _mlib.CHUNK = 4
    _payload = b"abcdefgh"
    _mlib._fetch_range = lambda url, s, e, dst, retries=4: open(dst, "wb").write(
        _payload[s:e + 1])
    _ok_entry = {"key": "models/t/a.bin", "size": len(_payload),
                 "sha256": _hl.sha256(_payload).hexdigest()}
    _mlib._download(_ok_entry, "http://x/a.bin", len(_payload), "t-good")
    _good = os.path.join(_mroot, "models", "t", "a.bin")
    ok("sha256 匹配时正常落盘", open(_good, "rb").read() == _payload)

    _bad_entry = {"key": "models/t/b.bin", "size": len(_payload),
                  "sha256": "0" * 64}
    _failed = False
    try:
        _mlib._download(_bad_entry, "http://x/b.bin", len(_payload), "t-bad")
    except IOError as _e:
        _failed = "SHA-256" in str(_e)
    _bad_path = os.path.join(_mroot, "models", "t", "b.bin")
    ok("sha256 不符时报错且不留下正式文件",
       _failed and not os.path.exists(_bad_path)
       and not os.path.exists(_bad_path + ".parts"))
finally:
    _mlib.ROOT, _mlib.CHUNK, _mlib._fetch_range = _saved
    _mlib._JOBS.pop("t-good", None)
    _mlib._JOBS.pop("t-bad", None)
    _shutil.rmtree(_mroot, ignore_errors=True)

print(f"\n{PASS} 项全部通过")
