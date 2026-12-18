"""本地翻译：管理 llama.cpp server 并调用 OpenAI 兼容接口。

翻译模型为腾讯混元 Hy-MT3-7B（专用机器翻译模型，官方 GGUF）。
它是单轮翻译模型：无系统提示词，固定英文指令 + 全称语言名，
llama-server 必须带 --jinja 才能启用其自带聊天模板。
"""
from __future__ import annotations

import json
import logging
import os
import re
import subprocess
import threading
import time
import urllib.error
import urllib.request

from .errors import JobCancelled
from .glossary import as_prompt as glossary_block
from .glossary import hits as glossary_hits
from .glossary import reserve_chars as glossary_reserve

log = logging.getLogger("subplayer.mt")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LLAMA_BIN = os.path.join(ROOT, "vendor", "llama", "llama-server.exe")
# 权重走设置（「模型」面板里可切），不再写死；`SUBT_MT_MODEL` 仍可临时覆盖。
def model_path() -> str:
    from . import models

    return models.mt_path()
HOST = "127.0.0.1"
PORT = int(os.environ.get("SUBT_MT_PORT", "8090"))
BASE = f"http://{HOST}:{PORT}"

# 界面上一律用语言自己的写法（中文写中文、English 写 English、日本語写日本語），
# 不翻译成中文名；只有本机没有对应字体、画出来是方块的文字（天城文、泰米尔文、
# 孟加拉文、僧伽罗文、高棉文、阿姆哈拉文等）才退回官方英文名。
# 常用语言排最前，其余保持官方顺序。
_POPULAR = [
    "zh", "en", "ja", "ko", "ru", "es", "fr", "de", "pt", "it",
    "ar", "th", "vi", "id", "ms", "hi", "tr", "pl", "nl", "uk",
    "zh-tw", "yue", "tl", "cs",
]

_LANG_TABLE = [
    # ---- Hy-MT2 起就支持的 33 种 ----
    ("zh", "中文", "Simplified Chinese"),
    ("zh-tw", "繁體中文", "Traditional Chinese"),  # 官方写作 zh-TR
    ("en", "English", "English"),
    ("fr", "Français", "French"),
    ("pt", "Português", "Portuguese"),
    ("es", "Español", "Spanish"),
    ("ja", "日本語", "Japanese"),
    ("tr", "Türkçe", "Turkish"),
    ("ru", "Русский", "Russian"),
    ("ar", "العربية", "Arabic"),
    ("ko", "한국어", "Korean"),
    ("th", "ไทย", "Thai"),
    ("it", "Italiano", "Italian"),
    ("de", "Deutsch", "German"),
    ("vi", "Tiếng Việt", "Vietnamese"),
    ("ms", "Bahasa Melayu", "Malay"),
    ("id", "Bahasa Indonesia", "Indonesian"),
    ("tl", "Filipino", "Filipino"),
    ("hi", "Hindi", "Hindi"),  # 天城文缺字体，先给英文名
    ("pl", "Polski", "Polish"),
    ("cs", "Čeština", "Czech"),
    ("nl", "Nederlands", "Dutch"),
    ("km", "Khmer", "Khmer"),  # 高棉文缺字体
    ("my", "မြန်မာ", "Burmese"),
    ("fa", "فارسی", "Persian"),
    ("gu", "Gujarati", "Gujarati"),
    ("ur", "اردو", "Urdu"),
    ("te", "Telugu", "Telugu"),
    ("mr", "Marathi", "Marathi"),
    ("he", "עברית", "Hebrew"),
    ("bn", "Bengali", "Bengali"),
    ("ta", "Tamil", "Tamil"),
    ("uk", "Українська", "Ukrainian"),
    # ---- 民汉 / 方言 5 种 ----
    ("bo", "བོད་སྐད", "Tibetan"),
    ("mn", "Монгол", "Traditional Mongolian"),
    ("yue", "粵語", "Cantonese"),
    ("kk", "Қазақша", "Arabic Kazakh"),
    ("ug", "ئۇيغۇرچە", "Uyghur"),
    # ---- Hy-MT3 新增的 64 种 ----
    ("el", "Ελληνικά", "Greek"),
    ("cy", "Cymraeg", "Welsh"),
    ("si", "Sinhala", "Sinhala"),  # 僧伽罗文缺字体
    ("ro", "Română", "Romanian"),
    ("ca", "Català", "Catalan"),
    ("pa", "Punjabi", "Punjabi"),
    ("hu", "Magyar", "Hungarian"),
    ("gl", "Galego", "Galician"),
    ("sd", "سنڌي", "Sindhi"),
    ("bg", "Български", "Bulgarian"),
    ("eu", "Euskara", "Basque"),
    ("as", "Assamese", "Assamese"),
    ("sr", "Српски", "Serbian"),
    ("af", "Afrikaans", "Afrikaans"),
    ("or", "Odia", "Odia"),
    ("hr", "Hrvatski", "Croatian"),
    ("lb", "Lëtzebuergesch", "Luxembourgish"),
    ("kn", "Kannada", "Kannada"),
    ("sk", "Slovenčina", "Slovak"),
    ("mt", "Malti", "Maltese"),
    ("ml", "Malayalam", "Malayalam"),
    ("sl", "Slovenščina", "Slovenian"),
    ("eo", "Esperanto", "Esperanto"),
    ("sa", "Sanskrit", "Sanskrit"),
    ("sq", "Shqip", "Albanian"),
    ("yi", "ייִדיש", "Yiddish"),
    ("lo", "ລາວ", "Lao"),
    ("mk", "Македонски", "Macedonian"),
    ("hy", "Հայերեն", "Armenian"),
    ("jv", "Basa Jawa", "Javanese"),
    ("be", "Беларуская", "Belarusian"),
    ("ka", "ქართული", "Georgian"),
    ("su", "Basa Sunda", "Sundanese"),
    ("lt", "Lietuvių", "Lithuanian"),
    ("az", "Azərbaycanca", "Azerbaijani"),
    ("ceb", "Cebuano", "Cebuano"),
    ("lv", "Latviešu", "Latvian"),
    ("uz", "Oʻzbekcha", "Uzbek"),
    ("war", "Winaray", "Waray"),
    ("et", "Eesti", "Estonian"),
    ("ky", "Кыргызча", "Kyrgyz"),
    ("sw", "Kiswahili", "Swahili"),
    ("fi", "Suomi", "Finnish"),
    ("tk", "Türkmençe", "Turkmen"),
    ("am", "Amharic", "Amharic"),  # 埃塞俄比亚文缺字体
    ("sv", "Svenska", "Swedish"),
    ("tg", "Тоҷикӣ", "Tajik"),
    ("so", "Soomaali", "Somali"),
    ("da", "Dansk", "Danish"),
    ("tt", "Татарча", "Tatar"),
    ("mg", "Malagasy", "Malagasy"),
    ("nb", "Norsk", "Norwegian"),
    ("ba", "Башҡортса", "Bashkir"),
    ("ht", "Kreyòl Ayisyen", "Haitian Creole"),
    ("nn", "Norsk (nynorsk)", "Norwegian Nynorsk"),
    ("ku", "Kurdî", "Kurdish"),
    ("kk-Cyrl", "Қазақша (Кирилл)", "Cyrillic Kazakh"),
    ("is", "Íslenska", "Icelandic"),
    ("ckb", "کوردیی ناوەندی", "Central Kurdish"),
    ("mn-Cyrl", "Монгол (Кирилл)", "Cyrillic Mongolian"),
    ("ga", "Gaeilge", "Irish"),
    ("ps", "پښتو", "Pashto"),
    ("gd", "Gàidhlig", "Scottish Gaelic"),
    ("ne", "Nepali", "Nepali"),  # 天城文缺字体
]


def _ordered_lang_table():
    """常用语言在前，其余按官方顺序；返回 (code, 界面名, 英文全名) 三元组列表。"""
    by_code = {row[0]: row for row in _LANG_TABLE}
    head = [by_code[c] for c in _POPULAR if c in by_code]
    tail = [row for row in _LANG_TABLE if row[0] not in _POPULAR]
    return head + tail


LANG_NAMES = {code: label for code, label, _en in _ordered_lang_table()}
TARGET_NAMES = {code: en for code, _label, en in _ordered_lang_table()}
# 官方把繁体中文写作 zh-TR；老任务/偏好里存的是 zh-tw，两种代码都认。
TARGET_NAMES["zh-TR"] = "Traditional Chinese"


PROMPT_TMPL = ("Translate the following text into {target}. "
               "Note that you should only output the translated result "
               "without any additional explanation. "
               "Keep every numbered line within 40 characters, "
               "about as short as the source line. "
               "The numbered lines below are the subtitle text to translate. "
               "Do not translate this instruction.")

# 官方推荐生成参数
GEN_PARAMS = {"temperature": 0.7, "top_p": 0.6, "top_k": 20, "repeat_penalty": 1.05}

_LINE_RE = re.compile(r"^\s*(\d+)\s*[.、):：]\s*(.*)$")


def _ctx_tokens() -> int:
    """上下文窗口（token），与 llama-server 的 -c 用同一个环境变量。"""
    return int(os.environ.get("SUBT_MT_CTX", "4096"))


def _char_budget() -> int:
    """单次请求能安全携带的正文估算字数。

    推导（保守）：指令 ~50 token + 上文提示最多 ~300 token + 编号 ~80 token
    + 输出预留（≈输入的 1.2 倍）≤ ctx - 余量 128。中日文按 1.5 token/字估。
    """
    return max(300, int((_ctx_tokens() - 574) / 3.3))


def _pack_batches(lines: list[str], char_budget: int, max_lines: int = 20) -> list[tuple[int, list[str]]]:
    """按字数预算把行装车：短句多装、长句少装，逼近但不超出上下文窗口。

    返回 [(起始行号, [该批的行...])]；顺序保持，行不重不漏。
    """
    batches: list[tuple[int, list[str]]] = []
    cur: list[str] = []
    cur_chars = 0
    start = 0
    for i, line in enumerate(lines):
        n = max(1, len(line))
        if cur and (cur_chars + n > char_budget or len(cur) >= max_lines):
            batches.append((start, cur))
            cur, cur_chars, start = [], 0, i
        cur.append(line)
        cur_chars += n
    if cur:
        batches.append((start, cur))
    return batches


def set_low_priority(proc: subprocess.Popen | None) -> None:
    """把推理进程压到低优先级。

    CPU 让给前台（BELOW_NORMAL_PRIORITY_CLASS），
    内存优先级设为 VERY_LOW，物理内存吃紧时 Windows 会优先把它的页面换出去，
    而不是把用户正在用的程序挤到磁盘上 —— 这是「电脑卡死」的直接对策。
    """
    if os.name != "nt" or proc is None or proc.poll() is not None:
        return
    try:
        import ctypes
        from ctypes import wintypes

        k32 = ctypes.WinDLL("kernel32", use_last_error=True)
        handle = wintypes.HANDLE(int(proc._handle))
        k32.SetPriorityClass(handle, 0x00004000)  # BELOW_NORMAL_PRIORITY_CLASS

        class MEMORY_PRIORITY_INFORMATION(ctypes.Structure):
            _fields_ = [("MemoryPriority", wintypes.ULONG)]

        info = MEMORY_PRIORITY_INFORMATION(1)  # MEMORY_PRIORITY_VERY_LOW
        k32.SetProcessInformation(handle, 0, ctypes.byref(info), ctypes.sizeof(info))
    except Exception as e:  # noqa: BLE001
        log.warning("设置低优先级失败（不影响运行）: %s", e)


def _pid_listening_on(port: int) -> int | None:
    """从 netstat 找出占用指定 TCP 端口的进程 PID。"""
    try:
        # 中文 Windows 的 netstat 输出是 GBK 编码；text=True 按 UTF-8 解码会在
        # 读取线程里抛 UnicodeDecodeError，stdout 直接变 None（还不报错），
        # 所以这里必须拿字节流自己解码
        flags = 0x08000000 if os.name == "nt" else 0  # CREATE_NO_WINDOW
        out = subprocess.run(["netstat", "-ano", "-p", "tcp"],
                             capture_output=True, timeout=10,
                             creationflags=flags).stdout or b""
    except Exception:  # noqa: BLE001
        return None
    for line in out.decode("gbk", "ignore").splitlines():
        parts = line.split()
        # 形如：TCP    127.0.0.1:8090    0.0.0.0:0    LISTENING    1234
        if len(parts) >= 5 and parts[3].upper() == "LISTENING" \
                and parts[1].rsplit(":", 1)[-1] == str(port):
            try:
                return int(parts[-1])
            except ValueError:
                continue
    return None


def _serving_model(port: int, timeout: float = 2.0) -> str:
    """侧车 /props 报的权重文件名；读不到返回空串。

    只看 /health 会把「端口上有台服务」当成「选中的模型已经加载」——那台可能是
    上一个后端进程或旧测试留下的，切了模型它照样按旧权重翻译。
    """
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/props",
                                    timeout=timeout) as r:
            data = json.loads(r.read().decode("utf-8", "replace"))
    except Exception:  # noqa: BLE001
        return ""
    return os.path.basename(str(data.get("model_path") or ""))


class LlamaServer:
    def __init__(self):
        self._proc: subprocess.Popen | None = None
        self._log = None
        self._lock = threading.Lock()
        self._neg_until = 0.0   # 健康检查失败的短缓存截止时间

    @staticmethod
    def _close_log_file(log_file) -> None:
        if log_file is None:
            return
        try:
            log_file.flush()
            log_file.close()
        except (OSError, ValueError):
            pass

    def _wait_and_close_log(self, proc: subprocess.Popen, log_file) -> None:
        """后台等旧进程退出后再关旧句柄，不阻塞停止接口。"""
        while proc.poll() is None:
            try:
                proc.wait(timeout=1.0)
            except Exception:  # noqa: BLE001
                # wait 自身出错不能成为提前 close 的理由；确认仍存活就继续等。
                if proc.poll() is not None:
                    break
                time.sleep(0.5)
        self._close_log_file(log_file)

    def _close_log_after_exit(self, proc: subprocess.Popen | None) -> None:
        """摘出当前日志句柄；已退出立即关，仍存活则等退出后由后台线程关。

        不能在进程仍写 stdout 时提前 close，否则可能丢日志或让子进程写失败。
        句柄先从 self._log 摘下，重开日志时不会误关新一轮的文件。
        """
        log_file = self._log
        if log_file is None:
            return
        self._log = None
        if proc is not None and proc.poll() is None:
            threading.Thread(
                target=self._wait_and_close_log, args=(proc, log_file),
                name="mt-log-close", daemon=True,
            ).start()
            return
        self._close_log_file(log_file)

    def healthy(self) -> bool:
        # 本机拒连一次要 ~2 秒，服务没起时 /api/status 要干等 6 秒，
        # 失败结果缓存几秒：状态轮询、Electron 探测都不再被拖死
        if time.time() < self._neg_until:
            return False
        try:
            with urllib.request.urlopen(BASE + "/health", timeout=1.5) as r:
                body = r.read().decode("utf-8", "ignore").lower()
            return "ok" in body or r.status == 200
        except Exception:
            self._neg_until = time.time() + 5.0
            return False

    def alive(self) -> bool:
        """服务可用（自己拉起的或外部已运行的都算）。"""
        if self._proc is not None and self._proc.poll() is None:
            return True
        return self.healthy()

    @staticmethod
    def _kill(pid: int) -> None:
        flags = 0x08000000 if os.name == "nt" else 0
        try:
            subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"],
                           capture_output=True, creationflags=flags, timeout=10)
        except Exception as e:  # noqa: BLE001
            log.warning("taskkill pid %s failed: %s", pid, e)

    def stop(self, wait: bool = False, timeout: float = 15.0):
        """停掉翻译服务并确保显存/内存归还。

        只按 PID 精准击杀：自己拉起的进程树，或占用本服务端口的进程。
        绝不按映像名杀——llama-server.exe 同时也是 Qwen3-ASR 的服务进程，
        按名字杀会把识别侧车一起干掉。
        """
        self._neg_until = 0.0   # 生命周期决策要看真实状态，别用缓存

        proc = self._proc
        if proc and proc.poll() is None:
            self._kill(proc.pid)
        elif self.healthy():
            pid = _pid_listening_on(PORT)
            if pid:
                log.info("stopping external llama-server on port %d (pid %s)", PORT, pid)
                self._kill(pid)
            else:
                log.info("llama-server 在运行但不在端口 %d，不动它", PORT)
        if wait:
            deadline = time.time() + timeout
            while time.time() < deadline:
                if (proc is None or proc.poll() is not None) and not self.healthy():
                    break
                if proc is not None:
                    try:
                        proc.wait(timeout=1)
                    except Exception:  # noqa: BLE001
                        pass
                time.sleep(0.5)
        self._proc = None
        self._close_log_after_exit(proc)
        log.info("llama-server stopped")

    def _launch(self, path: str, setup: dict, wait_seconds: int) -> bool:
        """按给定参数起一次服务，等到健康为止；起不来抛 RuntimeError。

        单独抽出来是为了「显卡起不来 → 换 CPU 再来一次」能复用同一条路，
        不用把 Popen 参数写两遍（写两遍迟早改一处漏一处）。
        """
        log.info("starting llama-server (%s, ngl=%s, t=%s) ...",
                 setup["device"], setup["ngl"], setup["threads"])
        flags = 0x08000000 if os.name == "nt" else 0  # CREATE_NO_WINDOW
        log_dir = os.path.join(ROOT, "logs")
        os.makedirs(log_dir, exist_ok=True)
        # 重开前先收掉上一轮残留句柄；正常 stop/discard 已摘下时这里是空操作。
        self._close_log_after_exit(self._proc)
        log_file = open(os.path.join(log_dir, "llama-server.log"), "a", encoding="utf-8")
        self._log = log_file
        try:
            self._proc = subprocess.Popen(
                [
                    LLAMA_BIN,
                    "-m", path,
                    "--jinja",             # Hy-MT3 必须启用自带聊天模板
                    # 与打包器的窗口预算同源；长行大批次需要余量
                    "-c", str(_ctx_tokens()),
                    "-ngl", str(setup["ngl"]),
                    "-t", str(setup["threads"]),   # 少开线程，减少每线程的 compute buffer
                    "--parallel", "1",     # 单槽：避免多份 KV 常驻
                    "-fa", "auto",         # 有 flash-attn 就用，省显存
                    "--host", HOST,
                    "--port", str(PORT),
                    "--no-webui",
                ],
                stdout=log_file,
                stderr=subprocess.STDOUT,
                creationflags=flags,
            )
        except Exception:
            self._close_log_file(log_file)
            if self._log is log_file:
                self._log = None
            raise
        set_low_priority(self._proc)
        deadline = time.time() + wait_seconds
        while time.time() < deadline:
            if self.healthy():
                log.info("llama-server ready")
                return True
            if self._proc.poll() is not None:
                raise RuntimeError("llama-server 启动失败，请看 logs/llama-server.log")
            time.sleep(2)
        raise RuntimeError("llama-server 启动超时")

    def _discard(self) -> None:
        """清掉上一次起失败的进程（已退出就只清引用）。"""
        proc = self._proc
        if proc and proc.poll() is None:
            self._kill(proc.pid)
        self._proc = None
        # 启动失败的进程通常已退出；若 taskkill 尚未收敛，后台等它退出再关。
        self._close_log_after_exit(proc)

    def start(self, wait_seconds: int = 180) -> bool:
        with self._lock:
            self._neg_until = 0.0   # 同上：起服务是生命周期决策，弃用缓存
            path = model_path()
            if self.healthy():
                served = _serving_model(PORT)
                want = os.path.basename(path or "")
                if not served or not want or served == want:
                    return True
                # 端口上跑的是别的权重（切过模型 / 旧进程残留）：停掉再起，
                # 否则界面上选的是 1.8B，实际出字的还是 7B
                log.info("翻译侧车在跑 %s，选中的是 %s，重启侧车", served, want)
                self.stop(wait=True)
            if not os.path.exists(LLAMA_BIN):
                raise RuntimeError(f"找不到推理引擎: {LLAMA_BIN}")
            if not path or not os.path.exists(path):
                raise RuntimeError(f"找不到翻译模型: {path or '（未设置）'}")
            from . import hardware

            # 显卡装不下就整份退回 CPU（-ngl 0）；线程数也按档位给
            setup = hardware.setup("mt")
            try:
                ok = self._launch(path, setup, wait_seconds)
                if int(setup.get("ngl") or 0):
                    # 这次显卡起来了：清掉上次「已回落 CPU」的记录，别一直挂着
                    hardware.note_fallback("mt", "")
                return ok
            except RuntimeError as e:
                cpu = hardware.cpu_setup("mt")
                if int(setup.get("ngl") or 0) == 0:
                    # 本来就是 CPU 档：再退也没得退，直接报给调用方
                    raise
                # 显卡档起不来（驱动太老 / CUDA 运行库缺 / 显存被别的进程抢走）：
                # 整份退回 CPU 重试一次。宁可慢，也别让翻译停在「启动失败」上。
                log.warning("llama-server 在显卡上起不来（%s），改用 CPU 重试", e)
                self._discard()
                ok = self._launch(path, cpu, min(wait_seconds, 300))
                if ok:
                    hardware.note_fallback(
                        "mt", "翻译服务在显卡上起不来，已自动改用 CPU 推理（明显更慢）")
                return ok


_server = LlamaServer()


def get_server() -> LlamaServer:
    return _server


def release_for_vram() -> bool:
    """停掉翻译服务并等它真正退出，把显存让给下一阶段的模型。

    识别引擎（Whisper / Qwen3-ASR）加载前都调这个。返回是否真的停了东西。
    """
    srv = get_server()
    if not srv.alive():
        return False
    log.info("让出显存：停止翻译服务")
    srv.stop(wait=True, timeout=20)
    time.sleep(1.0)
    return True


def _post(payload: dict, timeout: int = 180) -> dict:
    req = urllib.request.Request(
        BASE + "/v1/chat/completions",
        data=json.dumps(payload, ensure_ascii=False).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read())


# 模型偶尔把指令本身也翻一遍，再写编号译文——单条短文本（「へえ」「地球防衛重基地」）
# 最容易：它把整段当文档，顺手把说明也交了。这些词组只出现在说明里，译文里不会出现。
_ECHO_HINTS = (
    "字符以内", "带编号", "编号的行", "本说明", "此说明", "此指令",
    "不要输出", "只输出译文", "40 characters", "character",
    "numbered line", "numbered lines", "this instruction", "translate the",
)


def _looks_like_echo(s: str) -> bool:
    low = s.lower()
    return any(k in low for k in _ECHO_HINTS)


def _strip_echo_prefix(text: str) -> str:
    """切掉「先翻了一遍说明」的那一段，只留编号条目。

    只在第一个编号标记之前那段明显像说明时才动手：正常译文里夹着「3.」不误伤。
    """
    m = re.search(r"(?:^|\s)(\d{1,2})\s*[.、．)）:：]\s*", text)
    if not m or m.start() == 0:
        return text
    head = text[: m.start()].strip()
    if head and _looks_like_echo(head):
        return text[m.start():].lstrip()
    return text


def _single_line(text: str) -> str:
    """单条批的收尾：优先取「1.」后面那截，没有编号就整段当译文。

    只发一条时模型经常不写「1.」，直接给一句翻译。按编号解析会判成缺行，
    重试三次后再退化成原文兜底——看上去就是「这句怎么翻都不变」。
    反过来，它也可能先把指令翻一遍、再另起一行写「1. 译文」，所以先剥说明。
    """
    body = _strip_echo_prefix(text).strip()
    if not body:
        return ""
    # 编号可能就在第一行，也可能被说明挤到了后面几行
    for raw in body.splitlines():
        line = raw.strip()
        if not line:
            continue
        m = _LINE_RE.match(line)
        if m and m.group(1) == "1":
            return m.group(2).strip()
    if _looks_like_echo(body):
        # 整段只有说明回显、没给出译文：别把说明当译文写进去，交给上层重试
        raise ValueError("model echoed the instruction")
    parts = [ln.strip() for ln in body.splitlines() if ln.strip()]
    # 可能残留一个没被正则吃掉的编号前缀（全角括号之类的）
    parts[0] = re.sub(r"^\s*1\s*[.、．)）:：]\s*", "", parts[0])
    return " ".join(parts)


def _parse_numbered(text: str, n: int) -> list[str]:
    """解析 "序号. 译文" 格式；容忍模型把一条译文折成多行、也容忍开头的说明回显。"""
    text = _strip_echo_prefix(text)
    got: dict[int, str] = {}
    last: int | None = None
    for raw in text.splitlines():
        line = raw.strip()
        if not line:
            continue
        m = _LINE_RE.match(line)
        if m:
            idx = int(m.group(1)) - 1
            body = m.group(2).strip()
            if 0 <= idx < n:
                got[idx] = body
                last = idx
            continue
        if last is not None:
            got[last] = (got[last] + " " + line).strip()
    missing = [i for i in range(n) if i not in got or not got[i]]
    if missing:
        raise ValueError(f"missing lines: {missing}")
    return [got[i] for i in range(n)]


def _translate_once(lines: list[str], tgt: str, timeout: int = 180,
                    context: list[tuple[str, str]] | None = None,
                    on_line=None,
                    glossary: list[tuple[str, str]] | None = None,
                    strict: bool = False) -> list[str]:
    """发一次翻译请求（SSE 流式），返回逐条译文。

    on_line(idx0based, text)：生成过程中每当一条编号译文完整出现就回调，
    供流式上屏；只是展示层的尽力而为，最终以 _parse_numbered 的结果为准。
    glossary：术语表（原词, 译词），只传本批命中的那几条。
    strict：重试时用，明确禁止把原文原样抄回来（短句、残句很容易被抄）。
    """
    # 单轮格式：无 system，固定指令在前，编号条目随后。
    # 实测（scripts/_mt_probe.py）：编号批量 1:1 保留，带上文前缀也不破坏对齐。
    user = PROMPT_TMPL.format(target=TARGET_NAMES.get(tgt, "Simplified Chinese"))
    if strict:
        user += (f"\n注意：每一条都必须译成{TARGET_NAMES.get(tgt, '简体中文')}，"
                 "不允许原样复制原文；人名、专有名词也保留原文读音并给出译名。")
    # 术语表紧跟指令：它比「上一批结尾」更硬，模型对靠前的要求遵守得更好
    gloss = glossary_block(glossary or [])
    if gloss:
        user += "\n" + gloss
    if context:
        # 带上前一批的结尾，让译名和语气前后一致。
        # 上下文不编号且放在编号条目之前：解析器会忽略第一条编号前的散行。
        ctx = "\n".join(f"· {o} → {t}" for o, t in context)
        user += (f"\n上文（已翻译完成，仅供保持人名与语气一致，不要输出）：\n{ctx}")
    user += "\n" + "\n".join(f"{i + 1}. {t}" for i, t in enumerate(lines))
    payload = {
        "model": "local",
        "messages": [
            {"role": "user", "content": user},
        ],
        # 按批次内容的量给预算：固定 450 会把几百字的长行拦腰截断，
        # 截断导致解析失败 → 重试风暴（单批次从 1 秒膨胀到 1-2 分钟的连续生成）
        "max_tokens": min(2048, max(512, int(sum(len(x) for x in lines) * 2) + 128)),
        "stream": True,
        **GEN_PARAMS,
    }
    req = urllib.request.Request(BASE + "/v1/chat/completions",
                                 data=json.dumps(payload).encode(),
                                 headers={"Content-Type": "application/json"})
    parts: list[str] = []
    buf = ""
    emitted: set[int] = set()
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        for raw in resp:
            chunk_line = raw.decode("utf-8", "ignore").strip()
            if not chunk_line.startswith("data:"):
                continue
            data = chunk_line[5:].strip()
            if data == "[DONE]":
                break
            try:
                chunk = json.loads(data)
                delta = chunk["choices"][0]["delta"].get("content") or ""
            except (ValueError, KeyError, IndexError, TypeError):
                continue
            if not delta:
                continue
            parts.append(delta)
            if on_line is None:
                continue
            buf += delta
            # 逐行收割：完整换行结尾且编号未发过的才算一条
            while "\n" in buf:
                seg, buf = buf.split("\n", 1)
                m = _LINE_RE.match(seg.strip())
                if m:
                    idx = int(m.group(1)) - 1
                    body = m.group(2).strip()
                    if 0 <= idx < len(lines) and idx not in emitted and body:
                        emitted.add(idx)
                        on_line(idx, body)
    text = "".join(parts)
    if len(lines) == 1:
        return [_single_line(text)]
    return _parse_numbered(text, len(lines))


_PUNCT_STRIP = re.compile(r"[\s，。、；：！？!?,.;:'\"“”（）()「」『』【】…~～·—\-]")
_KANA = re.compile(r"[\u3040-\u30ff]")


def _same_text(a: str, b: str) -> bool:
    """去掉标点空白后是否同一句：用来识别「模型把原文抄回来了」。"""
    na = _PUNCT_STRIP.sub("", a or "")
    nb = _PUNCT_STRIP.sub("", b or "")
    return bool(na) and na == nb


def _needs_retry(src: str, dst: str, tgt: str) -> bool:
    """这条算不算没翻：空、照抄，或译成中文却还带着日文假名。

    模型对残句（「疑心性のズ」「ール」）经常只把汉字换成简体，片假名原样留着，
    看着就是「这句没翻」。中译目标下只要还见假名就再要一次。
    """
    if not (dst or "").strip():
        return True
    if _same_text(src, dst):
        return True
    if (tgt or "zh").lower().startswith("zh") and _KANA.search(dst or ""):
        return True
    return False


def _strip_kana(text: str) -> str:
    """最后兜底：把还残留的假名剪掉，至少不留日文在中文行里。"""
    return _KANA.sub("", text or "").strip(" ，,、；;：:")


def _translate_line(line: str, tgt: str,
                    glossary: list[tuple[str, str]] | None = None) -> str | None:
    """单条补翻：两次机会，接受不了（空/照抄）就返回 None。

    批量里模型偶尔整批回显原文（解析照过但等于没翻），单条再要一次通常能出译文；
    人名这类本就该保持原样的，两次都「照抄」也认了，交给上层用原文兜底。
    """
    from .textclean import strip_sentence_periods

    for attempt in range(2):
        try:
            out = _translate_once([line], tgt, glossary=glossary, strict=True)
            text = strip_sentence_periods(out[0] if out else "")
            if not _needs_retry(line, text, tgt):
                return text
        except JobCancelled:
            raise
        except Exception as e:  # noqa: BLE001
            log.warning("单条补翻失败（第 %d 次）：%s", attempt + 1, e)
        time.sleep(0.3)
    return None


def translate_lines(lines: list[str], tgt: str = "zh", progress=None,
                    glossary: list[tuple[str, str]] | None = None) -> list[str]:
    """按上下文预算自动拆批翻译，失败自动重试并退化为逐条翻译。

    progress(done, total, partial)：每**条**译文生成就回调（SSE 流式收割），
    partial 是到目前为止的译文列表（未完成位置为空串），调用方用它做流式上屏。
    glossary：(原词, 译词) 列表；每批只注入本批真的出现的那几条。
    """
    from .textclean import strip_sentence_periods

    glossary = glossary or []
    _server.start()
    result: list[str] = [""] * len(lines)
    total = len(lines)
    filled = 0
    # 术语表是全表共用，先按最坏情况扣一次预算，免得某一批撞上上下文上限
    budget = _char_budget() - glossary_reserve(glossary[:40])
    batches = _pack_batches(lines, max(300, budget))

    def _filled_progress():
        if progress:
            progress(filled, total, result)

    for start, batch in batches:

        def _on_line(idx: int, text: str, _start: int = start) -> None:
            nonlocal filled
            gi = _start + idx
            if 0 <= gi < total:
                if not result[gi]:
                    filled += 1
                # 译文和原文同一套标点纪律：句号不进字幕（问号感叹号留着）
                result[gi] = strip_sentence_periods(text)
                _filled_progress()

        if not any(x.strip() for x in batch):
            _filled_progress()
            continue
        context = None
        if start > 0:
            ctx = [(lines[i], result[i]) for i in range(max(0, start - 2), start)
                   if result[i].strip()]
            context = ctx or None
        batch_gloss = glossary_hits(glossary, batch) if glossary else None
        ok = False
        for attempt in range(3):
            try:
                out = _translate_once(batch, tgt, context=context, on_line=_on_line,
                                      glossary=batch_gloss)
                # 非流式路径同样清一遍句号，和 _on_line 的结果保持一致
                out = [strip_sentence_periods(x) for x in out]
                # 逐条验收：空译文、照抄原文、中文里还带假名，都算没翻
                for i, (src, dst) in enumerate(zip(batch, out)):
                    if _needs_retry(src, dst, tgt):
                        fixed = _translate_line(src, tgt, batch_gloss)
                        if fixed:
                            out[i] = fixed
                        else:
                            # 两次都不行：至少别把假名留在中文行里
                            out[i] = _strip_kana(dst) or strip_sentence_periods(src)
                result[start: start + len(batch)] = out
                ok = True
                break
            except JobCancelled:
                # 用户停止任务不是翻译失败：不能继续重试整批或逐行，
                # 否则取消信号可能被普通异常处理吞掉数分钟。
                raise
            except Exception as e:
                log.warning("batch %d failed (%d): %s", start, attempt + 1, e)
                time.sleep(1)
        if not ok:
            for i, line in enumerate(batch):
                try:
                    one = _translate_line(line, tgt, batch_gloss)
                    result[start + i] = one if one else strip_sentence_periods(line)
                except JobCancelled:
                    raise
        # 每批收尾再报一次快照：批内没触发逐条回调的行（空行、被兜底直贴原
        # 文的行）也在这里一起上屏，否则界面会一直等到整批结束才更新。
        _filled_progress()
    return result
