"""多平台直播间：把「粘贴的地址」变成播放器能放的地址（后端中转）。

这是项目里唯一会主动外呼公网的模块。其余部分（转写、翻译、字幕、
样式、模型清单）都只走 127.0.0.1，这一点在加这个功能时是明确承认过的
例外：只有点了「观看直播」才会联网；不录制、不上传、不转播。

取流主路是 StreamGet（``pip install streamget``），和 StreamCap
（ihmily/StreamCap）同款解析库，40+ 平台、风控参数由库自己跟。
用法就三步：``fetch_web_stream_data(url)`` → ``fetch_stream_url(data, "OD")``
→ ``StreamData.flv_url / m3u8_url``。平台改参数时升级这个包就行，
不用我们跟着改代码。

目前只开放首批 9 个平台：抖音、快手、虎牙、斗鱼、B 站、YY、TikTok、
Twitch、YouTube。抖音额外保留自研兜底（ttwid + webcast/room/web/enter），
StreamGet 没装或被限流时还能走另一条链路；其他平台没有兜底。

直链自带签名和有效期，所以每次点播都现场解析，不落盘、不缓存。
失败文案直接把原因写清楚，免得用户以为播放器坏了。
"""

from __future__ import annotations

import http.cookiejar
import json
import logging
import re
import secrets
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

log = logging.getLogger("subplayer.live")

UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
)

HOME = "https://live.douyin.com/"
ENTER = "https://live.douyin.com/webcast/room/web/enter/"

# 画质优先级：先要最清楚的，再看带宽
QUALITY_ORDER = ("FULL_HD1", "HD1", "SD1", "SD2")

# 首批开放的 9 个平台。hosts 只做「域名 → 解析器」的分派，不决定平台是否
# 真的能播；能播与否由 StreamGet 和主播端状态决定。
PLATFORM_SPECS: tuple[dict, ...] = (
    {
        "key": "douyin", "name": "抖音",
        "hosts": ("live.douyin.com", "v.douyin.com"),
        "cls": "DouyinLiveStream", "referer": "https://live.douyin.com/",
    },
    {
        "key": "kuaishou", "name": "快手",
        "hosts": ("live.kuaishou.com", "kuaishou.com"),
        "cls": "KwaiLiveStream", "referer": "https://live.kuaishou.com/",
    },
    {
        "key": "huya", "name": "虎牙",
        "hosts": ("huya.com",),
        "cls": "HuyaLiveStream", "referer": "https://www.huya.com/",
    },
    {
        "key": "douyu", "name": "斗鱼",
        "hosts": ("douyu.com",),
        "cls": "DouyuLiveStream", "referer": "https://www.douyu.com/",
    },
    {
        "key": "bilibili", "name": "B 站",
        "hosts": ("live.bilibili.com",),
        "cls": "BilibiliLiveStream", "referer": "https://live.bilibili.com/",
    },
    {
        "key": "yy", "name": "YY",
        "hosts": ("yy.com",),
        "cls": "YYLiveStream", "referer": "https://www.yy.com/",
    },
    {
        "key": "tiktok", "name": "TikTok",
        "hosts": ("tiktok.com",),
        "cls": "TikTokLiveStream", "referer": "https://www.tiktok.com/",
    },
    {
        "key": "twitch", "name": "Twitch",
        "hosts": ("twitch.tv", "twitch.com"),
        "cls": "TwitchLiveStream", "referer": "https://www.twitch.tv/",
    },
    {
        "key": "youtube", "name": "YouTube",
        "hosts": ("youtube.com", "youtu.be"),
        "cls": "YoutubeLiveStream", "referer": "https://www.youtube.com/",
    },
)
DOUYIN_SPEC = PLATFORM_SPECS[0]
_SPEC_BY_KEY = {s["key"]: s for s in PLATFORM_SPECS}

# 电视 / 广播那种「本来就是直链」的地址：不解析、不套平台，直接中转给 mpv。
# hosts 留空——它不该被 detect_platform 认出来（那儿的报错还要列平台名）。
DIRECT_SPEC = {"key": "direct", "name": "电视/广播", "hosts": (), "referer": ""}
_SPEC_BY_KEY["direct"] = DIRECT_SPEC

# 这些后缀的地址不用问任何平台，自己就是能播的流
_DIRECT_SUFFIX = (".m3u8", ".flv", ".mp3", ".aac", ".m4a", ".mp4")


def is_direct_stream(url: str) -> bool:
    parsed = urllib.parse.urlparse((url or "").strip())
    # 直链只放行 http/https：避免 file:// 之类的地址被当成播放源交给 urllib
    if parsed.scheme not in ("http", "https"):
        return False
    return parsed.path.lower().endswith(_DIRECT_SUFFIX) or ".m3u8" in (url or "").lower()

# enter 接口的固定参数（抄的是网页版的请求）
BASE_QUERY = {
    "aid": "6383",
    "app_name": "douyin_web",
    "live_id": "1",
    "device_platform": "web",
    "language": "zh-CN",
    "enter_from": "web_live",
    "cookie_enabled": "true",
    "screen_width": "1920",
    "screen_height": "1080",
    "browser_language": "zh-CN",
    "browser_platform": "Win32",
    "browser_name": "Chrome",
    "browser_version": "131.0.0.0",
}

TIMEOUT = 8.0
# 拉流是长连接，读超时给宽一点：正常每几百毫秒就有数据
STREAM_TIMEOUT = 20.0
# ttwid 一般能活很久，但换得也勤；超过这个时间重新换一次
COOKIE_TTL = 600.0
# 同一个房间短时间内重复点「观看直播」不重复打接口
CACHE_TTL = 20.0

_opener: urllib.request.OpenerDirector | None = None
# StreamGet 最近一次失败的时间：冷却期内直接走自研路径，别让用户白等
_sg_down_at = 0.0
SG_COOLDOWN = 45.0
_opener_at = 0.0
_cache: dict[str, tuple[float, dict]] = {}


class LiveError(RuntimeError):
    """解析失败；message 直接展示给用户。"""


# ---- 纯函数：地址归一 与 取流 ----


def parse_room(text: str) -> tuple[str, str]:
    """把用户粘贴的东西归一成 ``("rid", 房间号)`` 或 ``("url", 短链)``。

    认这几种写法：
    - ``https://live.douyin.com/123456789``（最正规，网页版地址）
    - ``123456789``（直接粘房间号）
    - ``https://v.douyin.com/xxxxxx/``（App 分享出来的短链，要跟一次跳转）
    - 分享文案里夹着上面任意一种（顺带把前后废话去掉）
    """
    s = (text or "").strip()
    if not s:
        raise LiveError("还没填直播间地址")
    # 数字后面不能紧跟字母数字（用 ASCII 类，`\w` 会把中文也算进去）：
    # `live.douyin.com/3666666vivi` 这种「数字打头的抖音号」不能被截成
    # `3666666`，否则拿一个不存在的房间号去解析，明明在播也会报「没找到」。
    m = re.search(r"live\.douyin\.com/(\d{5,})(?![A-Za-z0-9_])", s)
    if m:
        return "rid", m.group(1)
    # 抖音号形式的房间地址（如 live.douyin.com/yall1102）：StreamCap 支持，
    # 网页版也真能打开；只认纯数字会把这种地址当成短链，最后拿到的是内部
    # 数字 ID，再拿去解析就找不到房间了。
    m = re.search(r"live\.douyin\.com/([A-Za-z0-9_]{2,32})(?=[\s/?#\"'）】]|$)", s)
    if m:
        return "rid", m.group(1)
    if re.fullmatch(r"[A-Za-z0-9_]{2,32}", s):
        return "rid", s
    m = re.search(r"https?://[^\s'\"<>，。]+", s)
    if m:
        return "url", m.group(0)
    raise LiveError("看不出这是直播间地址，试试 https://live.douyin.com/房间号")


def pick_url(flv: str, hls: str) -> str:
    """挑一个 mpv 真能放的地址。

    抖音的 FLV 里装 h265 时是非标封装（HEVC over FLV），ffmpeg/mpv 基本放不
    出来，表现是黑屏或直接报错。StreamCap 就是这么绕的：抖音优先 FLV，但地
    址里 ``codec=h265`` 就改用 HLS。这里照搬。
    """
    flv = (flv or "").strip()
    hls = (hls or "").strip()
    if flv and "codec=h265" not in flv:
        return flv
    return hls or flv


def pick_stream(stream_url: dict) -> tuple[str, str]:
    """从 ``stream_url`` 里挑一个能放的地址，返回 ``(档位名, 地址)``。

    FLV 优先：延迟低，mpv 拖不了但直播本来就没法拖。
    """
    flv = stream_url.get("flv_pull_url") or {}
    if isinstance(flv, dict):
        for q in QUALITY_ORDER:
            u = str(flv.get(q) or "").strip()
            if u:
                return q, u
        # 抖音偶尔换档位名，认识就直接用
        for q, u in flv.items():
            u = str(u or "").strip()
            if u:
                return str(q), u

    hls_map = stream_url.get("hls_pull_url_map") or {}
    if isinstance(hls_map, dict):
        for q in QUALITY_ORDER:
            u = str(hls_map.get(q) or "").strip()
            if u:
                return q + "(HLS)", u
        for q, u in hls_map.items():
            u = str(u or "").strip()
            if u:
                return str(q) + "(HLS)", u

    u = str(stream_url.get("hls_pull_url") or "").strip()
    if u:
        return "HLS", u

    raise LiveError("这个直播间没有可用的流地址，可能刚开播，过几秒再试")


def extract(payload: dict, room_id: str = "") -> dict:
    """从 enter 接口的返回里拿出标题和直链；没开播/没房间抛 LiveError。"""
    code = payload.get("status_code")
    if code not in (0, None):
        raise LiveError(f"抖音返回错误码 {code}，可能被限流了，稍等一会儿再试")

    data = payload.get("data") or {}
    rooms = data.get("data") or []
    if not rooms:
        raise LiveError("没找到这个直播间：房间号不对，或者已经下播")

    room = rooms[0]
    owner = room.get("owner") or {}
    anchor = str(owner.get("nickname") or "").strip()
    status = room.get("status")
    # status: 2 = 直播中，4 = 已结束
    if status is not None and status != 2:
        who = f"（{anchor}）" if anchor else ""
        raise LiveError(f"这个直播间当前没在播{who}")

    stream = room.get("stream_url") or {}
    if not stream:
        raise LiveError("抖音没给流地址，可能刚下播，刷新一下直播间再试")

    quality, url = pick_stream(stream)
    url = pick_url(url, str(stream.get("hls_pull_url") or ""))
    title = str(room.get("title") or "").strip()
    if not title:
        title = f"{anchor} 的直播" if anchor else "抖音直播"
    return {
        "room_id": room_id or str(data.get("enter_room_id") or ""),
        "title": title,
        "anchor": anchor,
        "quality": quality,
        "url": url,
        "hls": str(stream.get("hls_pull_url") or ""),
    }


# ---- 联网部分 ----


def _browser() -> urllib.request.OpenerDirector:
    """带 cookie 的 opener；ttwid 就是在这一步存进去的。"""
    global _opener, _opener_at

    op = urllib.request.build_opener(
        urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar())
    )
    op.addheaders = [("User-Agent", UA), ("Referer", HOME)]
    _opener = op
    _opener_at = time.time()
    return op


def _current() -> urllib.request.OpenerDirector:
    if _opener is None or time.time() - _opener_at > COOKIE_TTL:
        return _browser()
    return _opener


def _warm(op: urllib.request.OpenerDirector) -> None:
    """访问一次首页，把 ttwid 换回来。

    不带 ttwid 时 enter 接口照样返回 ``status_code: 0``，只是 ``data.data``
    是空的——很容易被误判成「房间不存在」，所以失败重试时优先怀疑它。
    """
    try:
        with op.open(HOME, timeout=TIMEOUT) as r:
            r.read(2048)
    except Exception as e:  # noqa: BLE001
        raise LiveError(f"连不上抖音直播（{type(e).__name__}），检查网络或代理") from e


def _follow(url: str, op: urllib.request.OpenerDirector) -> str:
    """跟随短链跳转，返回最终地址。"""
    try:
        req = urllib.request.Request(url, headers={"User-Agent": UA})
        with op.open(req, timeout=TIMEOUT) as r:
            return r.geturl() or url
    except Exception as e:  # noqa: BLE001
        raise LiveError(f"打不开这个短链（{type(e).__name__}）") from e


def _enter(op: urllib.request.OpenerDirector, rid: str) -> dict:
    q = dict(BASE_QUERY)
    q["web_rid"] = rid
    url = ENTER + "?" + urllib.parse.urlencode(q)
    try:
        with op.open(url, timeout=TIMEOUT) as r:
            raw = r.read()
    except urllib.error.HTTPError as e:
        raise LiveError(f"抖音接口返回 HTTP {e.code}，可能被限流了") from e
    except Exception as e:  # noqa: BLE001
        raise LiveError(f"请求直播间信息失败（{type(e).__name__}）") from e
    try:
        return json.loads(raw.decode("utf-8", "ignore"))
    except ValueError as e:
        raise LiveError("抖音返回的不是 JSON，可能改版了") from e


def resolve(text: str, title: str = "") -> dict:
    """完整解析：地址 → 直链。

    先走 StreamGet（StreamCap 同款）。抖音在 StreamGet 不可用时还能退回
    自研的 enter 接口；其他平台没有兜底，StreamGet 报什么就原样带给用户。
    返回的 ``room_id`` 是不透明会话 token，播放器/录制端凭它回调本机中转。

    电视/广播给的本身就是 m3u8/flv，不走任何平台解析，直接建会话。
    """
    global _sg_down_at

    known, source, token = _source_of(text)
    kind, value = parse_room(source)
    if kind == "url" and is_direct_stream(value):
        out = {
            "url": value,
            "quality": "直连",
            "title": title or "",
            "platform": "direct",
            "platform_name": DIRECT_SPEC["name"],
        }
        if ".m3u8" in value.lower():
            out["hls"] = value
        out["room_id"] = token or _new_session(DIRECT_SPEC, value, out)
        return out
    if kind == "url":
        spec = known or detect_platform(value)
        # 只有抖音的 App 短链值得跟跳转；其他平台跟一次只会白等。
        if spec["key"] == "douyin" and "v.douyin.com" in value:
            try:
                k2, v2 = parse_room(_follow(value, _current()))
                if k2 == "rid":
                    kind, value = k2, v2
            except LiveError:
                pass  # 跟不动就原样交给 StreamGet，它自己有跳转逻辑
    else:
        spec = known or DOUYIN_SPEC

    cache_key = value
    hit = _cache.get(cache_key)
    if hit and time.time() - hit[0] < CACHE_TTL:
        cached = hit[1]
        # 每次解析都会生成新会话 token；直接改缓存里的字典会让并发的另一次
        # 解析拿到被覆盖的 room_id，所以返回副本。
        out = dict(cached)
        if token:
            out["room_id"] = token
        return out

    # StreamGet 认「URL」：裸房间号只能按抖音拼（其他平台的裸 ID 无法判断平台）
    target = f"https://live.douyin.com/{value}" if kind == "rid" else value
    if spec["key"] == "douyin":
        skipped = time.time() - _sg_down_at < SG_COOLDOWN
        if skipped:
            # StreamGet 刚失败过（多半是被限流回了一段 HTML）：先不再试，
            # 否则每次点播都要白等 5 秒才轮到兜底路径
            out = _via_builtin(kind, value)
        else:
            try:
                out = _via_streamget(target, value if kind == "rid" else "")
            except _NoStreamget:
                out = _via_builtin(kind, value)
            except LiveError as first:
                # StreamGet 失败（抖音返回了 HTML、被限流、库跟不上改版……）就用
                # 自研路径再试一次。两条链路的风控是独立的，经常一条被限一条还能用。
                _sg_down_at = time.time()
                try:
                    out = _via_builtin(kind, value)
                except LiveError as second:
                    # 两条都不行：把更能说明问题的那句给用户
                    raise _both_failed(first, second) from None
    else:
        try:
            out = _via_streamget(target, value if kind == "rid" else "")
        except _NoStreamget as e:
            raise LiveError(
                f"{spec['name']} 需要 StreamGet 解析，但当前环境没装或导入失败：{e}"
            ) from e

    out.setdefault("platform", spec["key"])
    out.setdefault("platform_name", spec["name"])
    out["room_id"] = token or _new_session(spec, source, out)
    now = time.time()
    _cache[cache_key] = (now, out)
    # 过期项不会自己消失；房间看多了会一直累积，顺手清一次
    if len(_cache) > 32:
        for k in [k for k, (ts, _) in _cache.items() if now - ts >= CACHE_TTL]:
            _cache.pop(k, None)
    return out


def _both_failed(first: LiveError, second: LiveError) -> LiveError:
    """两条链路都失败：挑一句用户能行动的话。

    注意优先级：抖音被风控时会话术五花八门——StreamGet 拿到「当前服务繁忙」，
    而自研的 enter 接口此时 `data.data` 是空的，很容易被当成「没在播」。同一
    个直播在播时说「没在播」是彻底的误导，所以限流类结论优先。

    两边都不是限流，才轮到「没在播」这类具体结论；再不是就给一句笼统提示，
    不把 JSONDecodeError 这种内部细节丢到界面上。
    """
    rate = ("繁忙", "稍后", "限流", "风控", "risk")
    for e in (first, second):
        if any(k in str(e) for k in rate):
            return LiveError("抖音在限流（服务繁忙），等一分钟再点一次")
    concrete = ("没在播", "没找到", "没有可用", "房间号")
    for e in (second, first):
        if any(k in str(e) for k in concrete):
            return e
    return LiveError("抖音没正常返回（可能被限流了），等十几秒再试一次")


# ---- 主路：StreamGet（StreamCap 同款） ----


class _NoStreamget(RuntimeError):
    """没装 StreamGet，静默退回自研路径；不是用户该看到的错误。"""


# StreamGet 的画质档位（原画最好）
SG_QUALITY = "OD"
SG_QUALITY_LABEL = {"OD": "原画", "UHD": "超清", "HD": "高清", "SD": "标清", "LD": "流畅"}


def detect_platform(url: str) -> dict:
    """按直播地址的域名判断平台；不认识就明确报「暂不支持」。"""
    host = urllib.parse.urlparse((url or "").strip()).netloc.lower().split("@")[-1]
    host = host.split(":")[0]
    for spec in PLATFORM_SPECS:
        for h in spec["hosts"]:
            if host == h or host.endswith("." + h):
                return spec
    supported = "、".join(s["name"] for s in PLATFORM_SPECS)
    raise LiveError(f"暂不支持这个平台的直播，目前支持：{supported}")


def _headers_for(spec: dict) -> list[dict]:
    """拉流请求头。

    抖音直链不挑 Referer、也不挑 Cookie，只要 UA 像真浏览器，所以沿用原来
    的移动端/桌面两套候选；其他平台带自己的 Referer，CDN 才不会 403。
    """
    if spec["key"] == "douyin":
        return _pull_headers()
    base = {
        "User-Agent": UA,
        "Accept-Language": "zh-CN,zh;q=0.9,en;q=0.8",
    }
    referer = str(spec.get("referer") or "").strip()
    if referer:
        base["Referer"] = referer
    return [base]


def _spec_for_key(key: str) -> dict:
    return _SPEC_BY_KEY.get(key) or DOUYIN_SPEC


# ---- 本机中转会话：room_id 不再假设是抖音房间号 ----
#
# 播放器只拿一个不透明 token 调 /api/live/stream/{token}；后端凭 token 找回
# 原始地址和平台。这样 B 站、Twitch 这类 URL 很长、带参数的平台也能走同一条
# 中转路径，不会把 URL 塞进 path 或假定 room_id 能反解析。

_SESSION_TTL = 6 * 3600.0
_SESSION_MAX = 256
_sessions: dict[str, tuple[float, dict, str]] = {}
_sessions_lock = threading.Lock()


def _new_session(spec: dict, source: str, resolved: dict) -> str:
    now = time.time()
    token = secrets.token_urlsafe(18)
    with _sessions_lock:
        expired = [k for k, (exp, _, _) in _sessions.items() if exp <= now]
        for k in expired:
            _sessions.pop(k, None)
        if len(_sessions) >= _SESSION_MAX:
            for k in sorted(_sessions, key=lambda k: _sessions[k][0])[:64]:
                _sessions.pop(k, None)
        _sessions[token] = (now + _SESSION_TTL, spec, source)
    return token


def _session(token: str) -> tuple[dict, str] | None:
    with _sessions_lock:
        item = _sessions.get(token)
        if item is None:
            return None
        exp, spec, source = item
        if exp <= time.time():
            _sessions.pop(token, None)
            return None
        return spec, source


def _source_of(text: str) -> tuple[dict | None, str, str]:
    """返回 (已知平台, 原始地址, 会话 token)；不是 token 时平台为 None。"""
    token = (text or "").strip()
    sess = _session(token)
    if sess:
        spec, source = sess
        return spec, source, token
    return None, token, ""


def _via_streamget(target: str, room_id: str) -> dict:
    """调 StreamGet 拿直链；它没装就抛 `_NoStreamget` 交给兜底。"""
    spec = detect_platform(target)
    try:
        import asyncio

        import streamget
    except Exception as e:  # noqa: BLE001
        raise _NoStreamget(str(e)) from e
    cls = getattr(streamget, spec["cls"], None)
    if cls is None:
        raise LiveError(f"StreamGet 当前版本没有 {spec['name']} 的解析器")

    async def _run():
        live = cls()
        info = await live.fetch_web_stream_data(target)
        if not info:
            raise LiveError(f"{spec['name']} 没返回直播间信息，可能地址不对或刚下播")
        stream = await live.fetch_stream_url(info, SG_QUALITY)
        return info, stream

    try:
        info, stream = asyncio.run(_run())
    except LiveError:
        raise
    except Exception as e:  # noqa: BLE001
        raise LiveError(f"{spec['name']} 解析直播流失败（{type(e).__name__}: {e}）") from e

    anchor = str(
        getattr(stream, "anchor_name", "")
        or info.get("anchor_name")
        or info.get("anchor")
        or ""
    ).strip()
    if not getattr(stream, "is_live", True):
        who = f"（{anchor}）" if anchor else ""
        raise LiveError(f"这个直播间当前没在播{who}")

    flv = str(getattr(stream, "flv_url", "") or info.get("flv_url") or "").strip()
    hls = str(
        getattr(stream, "m3u8_url", "")
        or info.get("m3u8_url")
        or info.get("hls_url")
        or ""
    ).strip()
    url = pick_url(flv, hls)
    if not url:
        url = str(
            getattr(stream, "record_url", "")
            or info.get("record_url")
            or ""
        ).strip()
    if not url:
        raise LiveError(f"{spec['name']} 没给可用的流地址，可能刚开播，过几秒再试")

    title = str(
        getattr(stream, "title", "")
        or info.get("title")
        or ""
    ).strip()
    if not title:
        title = f"{anchor} 的直播" if anchor else f"{spec['name']}直播"
    quality = str(getattr(stream, "quality", "") or "").strip()
    quality_label = SG_QUALITY_LABEL.get(quality, quality or "原画")
    if ".m3u8" in url or (hls and url == hls):
        quality_label += " HLS"
    return {
        "room_id": room_id or str(info.get("id_str") or ""),
        "platform": spec["key"],
        "platform_name": spec["name"],
        "title": title,
        "anchor": anchor,
        "quality": quality_label,
        "url": url,
        "hls": hls,
        "source": "streamget",
    }


# ---- 兜底：自研 enter 接口（StreamGet 不可用时） ----


def _via_builtin(kind: str, value: str) -> dict:
    """老的 `ttwid + webcast/room/web/enter` 路径，逻辑保持不变。"""
    op = _current()

    if kind == "url":
        final = _follow(value, op)
        kind2, value2 = "", ""
        try:
            kind2, value2 = parse_room(final)
        except LiveError:
            kind2 = ""
        if kind2 != "rid":
            raise LiveError(
                "这个链接里没找到房间号，请用 https://live.douyin.com/房间号 这种地址"
            )
        value = value2

    _warm(op)
    payload = _enter(op, value)
    try:
        out = extract(payload, value)
    except LiveError as first:
        # 最常见的原因就是 ttwid 过期：换一个再试一次，还不行就照实报
        op = _browser()
        _warm(op)
        payload = _enter(op, value)
        try:
            out = extract(payload, value)
        except LiveError:
            raise first from None
    out["source"] = "builtin"
    return out


# ---- 中转：把 CDN 流原样倒给本机播放器 ----


def _pull_headers() -> list[dict]:
    """拉流用的请求头候选。

    抖音的直链**不挑 Referer、也不挑 Cookie**（StreamCap 给各平台配的
    `record_headers` 里根本没有 douyin），只要 UA 像个真浏览器就行，代价最
    低。它给 ffmpeg 用的是 Android 三星浏览器 UA；这里把移动端那套排在前面，
    桌面 Chrome 垫底 —— 抖音给移动端的风控一般更松。
    """
    mobile = {
        "User-Agent": (
            "Mozilla/5.0 (Linux; Android 11; SAMSUNG SM-G973U) AppleWebKit/537.36 "
            "(KHTML, like Gecko) SamsungBrowser/14.2 Chrome/87.0.4280.141 "
            "Mobile Safari/537.36"
        ),
    }
    desktop = {"User-Agent": UA, "Referer": HOME}
    return [mobile, desktop]


def secure(url: str) -> str:
    """把直链的 ``http://`` 换成 ``https://``（仅作为备用协议）。

    2026-12 实测部分抖音 CDN 节点会把 HTTPS 跳到主机名不匹配的 IPv6 节点，
    Python 会在证书校验处失败，而原始 HTTP 直接返回 200。因此 ``open_stream``
    改为先走解析器给出的原始协议，再用另一种协议兜底，不能让一次必然失败的
    TLS 握手拖慢开播。
    """
    return "https://" + url[7:] if url.startswith("http://") else url


def alternate_protocol(url: str) -> str:
    """返回另一套协议：https → http，http → https；其他原样返回。"""
    if url.startswith("https://"):
        return "http://" + url[8:]
    if url.startswith("http://"):
        return "https://" + url[7:]
    return url


def open_stream(room: str, attempts: int = 2):
    """先跟 CDN 建立连接，成功后再交给 `StreamingResponse`。

    顺序很重要：连接放在生成器里（也就是响应头已经发出去之后），一旦上游给
    403，播放器只会收到一个空响应，报「unrecognized file format」，看不出
    真正原因。这里先连上、连不上就抛 `LiveError`，接口能回个像样的 502。

    每次重试都重新解析（直链里的签名是新的），请求头按候选轮换。总尝试次数
    保持很小：播放器重连时会再次请求本接口，不能在后台叠出长时间重试。
    """
    last: Exception | None = None
    resolved = resolve(room)
    headers_list = _headers_for(_spec_for_key(str(resolved.get("platform") or "douyin")))
    for attempt in range(attempts):
        if attempt:
            _cache.clear()
            time.sleep(0.4)
        url = resolve(room)["url"]
        headers = headers_list[attempt % len(headers_list)]
        # 原始协议优先；另一种协议兜底。抖音常见 https 跳证书不匹配节点，
        # 斗鱼则相反：https 节点会跳 IPv6 坏证书，http 反而稳定。
        targets = [url]
        alt = alternate_protocol(url)
        if alt != url:
            targets.append(alt)
        for target in targets:
            req = urllib.request.Request(target, headers=headers)
            try:
                return urllib.request.urlopen(req, timeout=STREAM_TIMEOUT)
            except urllib.error.HTTPError as e:
                last = e
                log.warning(
                    "拉流被拒：HTTP %s（第 %d 次，%s）",
                    e.code,
                    attempt + 1,
                    "https" if target.startswith("https://") else "http",
                )
                if e.code not in (401, 403, 410):
                    raise LiveError(
                        f"{resolved.get('platform_name') or '直播平台'}返回 HTTP {e.code}"
                    ) from e
            except Exception as e:  # noqa: BLE001
                last = e
                log.warning(
                    "拉流失败：%s: %s（第 %d 次，%s）",
                    type(e).__name__,
                    str(e)[:240],
                    attempt + 1,
                    "https" if target.startswith("https://") else "http",
                )
    # 走到这里说明每种组合都失败了；保留最后一次真实原因，别只说“网络不通”。
    if last is None:
        raise LiveError("拉流失败（网络不通），检查网络或代理")
    if isinstance(last, urllib.error.HTTPError):
        code = last.code
        if code in (403, 404):
            # 主播刚下播、或者换了推流地址，最典型的表现就是直链立刻 403
            raise LiveError(
                f"拉不到这个流（HTTP {code}），主播可能刚下播，换一个房间试试"
            ) from last
        raise LiveError(
            f"{resolved.get('platform_name') or '直播平台'}拒绝了这次拉流（HTTP {code}），"
            "等十几秒再点一次"
        ) from last
    raise LiveError(
        f"连接直播 CDN 失败：{type(last).__name__}: {str(last)[:160]}"
    ) from last


def pump(resp, chunk: int = 256 * 1024, room: str = ""):
    """把已经连上的上游响应原样倒出去；客户端断开时上游一起关掉。

    给了 ``room`` 就顺手记一笔字节数，`/api/live/speed/<room>` 用它算拉流速度
    （界面上那行「↓ x MB/s」打开直播时就在看这个数）。
    """
    with resp:
        while True:
            block = resp.read(chunk)
            if not block:
                break
            if room:
                note_bytes(room, len(block))
            yield block


# ---- 拉流速度：滑动窗口累计字节 ----

# 4 秒窗口：够平滑，又不会把「刚卡了 2 秒」糊掉
_SPEED_WINDOW = 4.0
_speed_samples: dict[str, list[tuple[float, int]]] = {}
_speed_lock = threading.Lock()


def note_bytes(room: str, nbytes: int) -> None:
    now = time.time()
    with _speed_lock:
        samples = _speed_samples.setdefault(room, [])
        samples.append((now, nbytes))
        cut = now - _SPEED_WINDOW - 1.0
        while samples and samples[0][0] < cut:
            samples.pop(0)
        # 一场直播最多留两屏窗口，防止长时间开着把内存拖大
        if len(samples) > 4096:
            del samples[:-2048]
        if len(_speed_samples) > 64:
            for old in [k for k, v in _speed_samples.items() if not v][:32]:
                _speed_samples.pop(old, None)


def speed_bps(room: str) -> float:
    """最近 4 秒的平均拉流速率（字节/秒）；没有数据时返回 0。"""
    now = time.time()
    with _speed_lock:
        samples = [s for s in (_speed_samples.get(room) or []) if s[0] >= now - _SPEED_WINDOW]
    if not samples:
        return 0.0
    span = now - samples[0][0]
    if span < 0.4:
        # 刚开始拉（一个采样的跨度太小），把分母托到 0.4 秒，别报一个爆表的值
        span = 0.4
    return sum(n for _, n in samples) / span


# ---- HLS：重写播放列表，分片仍由本机带请求头中转 ----

_HLS_TTL = 30 * 60.0
_HLS_MAX_TOKENS = 1024
_hls_tokens: dict[str, tuple[float, str, dict]] = {}
# 令牌 → 这场直播的会话 token（算拉流速度时用来归堆）
_token_room: dict[str, str] = {}
_hls_lock = threading.Lock()
_URI_ATTR = re.compile(r'URI="([^"]+)"')


def _url_suffix(url: str) -> str:
    """保留 .ts/.m3u8/.key 等后缀，帮助 mpv/ffmpeg 识别资源类型。"""
    path = urllib.parse.urlparse(url).path
    suffix = path.rsplit(".", 1)[-1] if "." in path.rsplit("/", 1)[-1] else ""
    if suffix and re.fullmatch(r"[A-Za-z0-9]{1,8}", suffix):
        return "." + suffix.lower()
    return ""


def register_hls_url(url: str, headers: dict | None = None, room: str = "") -> str:
    """登记一个允许经本机 HLS 接口访问的 CDN URL，返回随机令牌。

    ``room`` 是这场直播的会话 token：分片经本机中转时按它累计字节，
    界面上那个「↓ x MB/s」才对得上号。
    """
    now = time.time()
    with _hls_lock:
        expired = [k for k, (exp, _, _) in _hls_tokens.items() if exp <= now]
        for k in expired:
            _hls_tokens.pop(k, None)
            _token_room.pop(k, None)
        if len(_hls_tokens) >= _HLS_MAX_TOKENS:
            # 正常一路直播只保留最近几张播放列表的分片；极端情况下先清最旧的。
            for k in sorted(_hls_tokens, key=lambda k: _hls_tokens[k][0])[:128]:
                _hls_tokens.pop(k, None)
                _token_room.pop(k, None)
        token = secrets.token_urlsafe(24)
        _hls_tokens[token] = (
            now + _HLS_TTL,
            url,
            dict(headers or _pull_headers()[0]),
        )
        if room:
            _token_room[token] = room
        return token


def hls_room(token: str) -> str:
    """令牌属于哪场直播（没登记过就返回空串）。"""
    with _hls_lock:
        return _token_room.get(token, "")


def take_hls_url(token: str) -> tuple[str, dict]:
    """取出令牌对应的 URL；不接受调用方传入任意上游地址。"""
    with _hls_lock:
        item = _hls_tokens.get(token)
        if item is None:
            raise LiveError("直播分片链接已过期，请重新打开直播")
        expires, url, headers = item
        if expires <= time.time():
            _hls_tokens.pop(token, None)
            raise LiveError("直播分片链接已过期，请重新打开直播")
        # 分片可能在一张播放列表里被重试多次，因此只读取、不删除令牌。
        return url, headers


def rewrite_playlist(
    text: str,
    cdn_base_url: str,
    local_base_url: str,
    register=register_hls_url,
    headers: dict | None = None,
    room: str = "",
) -> str:
    """把 m3u8 里的 URI 全部换成本机令牌地址。

    ``cdn_base_url`` 用于解析相对分片地址（应是播放列表的最终响应 URL），
    ``local_base_url`` 是写给 mpv 的本机后端 origin。``headers`` 是后续分片
    请求要带的头（不同平台的 CDN 要求不一样）。``room`` 会记在令牌上，
    分片流经本机时按它累计字节，用来算界面上那行拉流速度。
    """
    local_base = local_base_url.rstrip("/")
    master = "#EXT-X-STREAM-INF" in text
    out: list[str] = []

    def local_uri(raw: str, playlist: bool) -> str:
        absolute = urllib.parse.urljoin(cdn_base_url, raw.strip())
        if urllib.parse.urlparse(absolute).scheme not in ("http", "https"):
            # 播放列表来自外部 CDN，不能借它让本机访问 file/data 等协议。
            raise LiveError("HLS 播放列表包含不支持的资源地址")
        if room:
            token = register(absolute, headers, room)
        else:
            token = register(absolute, headers)
        kind = ".m3u8" if playlist else _url_suffix(absolute)
        return f"{local_base}/api/live/hls/{token}{kind}"

    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if stripped.startswith("#"):
            # EXT-X-KEY/MAP/MEDIA 的 URI 在属性里；子播放列表通常含 m3u8。
            def repl(match: re.Match) -> str:
                raw = match.group(1)
                is_playlist = ".m3u8" in urllib.parse.urlparse(raw).path.lower()
                return f'URI="{local_uri(raw, is_playlist)}"'

            out.append(_URI_ATTR.sub(repl, line))
        else:
            out.append(local_uri(stripped, master))
    # m3u8 必须保留末尾换行，部分 ffmpeg 版本对最后一行很敏感。
    return "\n".join(out) + "\n"


def open_hls_room(room: str):
    """打开该房间的 HLS 播放列表，返回 ``(最终 URL, 上游响应, 请求头)``。"""
    resolved = resolve(room)
    candidates: list[str] = []
    # 有些 CDN 的 HLS 地址路径里没有 .m3u8（B 站常见），不能只看后缀。
    hls_hint = str(resolved.get("hls") or "")
    if hls_hint:
        candidates.append(hls_hint)
    for key in ("url", "hls"):
        url = str(resolved.get(key) or "")
        if ".m3u8" in url and url not in candidates:
            candidates.append(url)
    if not candidates:
        raise LiveError("这个直播间没有可用的 HLS 地址")

    last: Exception | None = None
    headers = _headers_for(_spec_for_key(str(resolved.get("platform") or "douyin")))[0]
    seen: set[str] = set()
    for original in candidates:
        # 已是 https 时 secure() 返回同一个地址，不去重就会把同一 URL 白试两遍
        for url in (original, alternate_protocol(original)):
            if url in seen:
                continue
            seen.add(url)
            try:
                req = urllib.request.Request(url, headers=headers)
                resp = urllib.request.urlopen(req, timeout=STREAM_TIMEOUT)
                return resp.geturl(), resp, headers
            except Exception as e:  # noqa: BLE001
                last = e
    raise LiveError(f"打不开 HLS 直播列表：{type(last).__name__ if last else '无地址'}")


def open_hls_token(token: str):
    """按已登记令牌打开子播放列表/密钥/分片。"""
    url, headers = take_hls_url(token)
    req = urllib.request.Request(url, headers=headers)
    return urllib.request.urlopen(req, timeout=STREAM_TIMEOUT)
