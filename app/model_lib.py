"""模型库：这份权重该有、本地在不在、缺了从哪下。

三件事分开：

- `LIB` 是**内置清单**：每份权重放哪个目录、文件名、字节数、上游仓库（三源各写一个 repo）。
- `inventory()` 回答「在不在」：文件在且大小对得上才算在，半个文件（下到一半断了）照样算缺。
- `start(model)` 回答「去哪下」：界面上一行 = 一个模型，点一次把缺的文件全补齐。
  平台探测全在后台：按 **魔搭 → HF 镜像 → HF 官方** 的优先级**并行**试所有候选
  （串行会让不通的源白等满超时，国内直连 huggingface.co 基本就是黑洞），
  用 `Range: bytes=0-1023` 试一下——连得上、文件在、总大小和清单对得上，才算这条路通；
  Facebook 那种「先返回 200 再 403」的拦法也能挡住。找到就用它分段下载。

上游换仓库、或者清单里那三个 repo 写错了，改 `work/model_sources.json` 就行，不用动代码：

```json
{"models/qwen3-asr/Qwen3-ASR-1.7B-Q8_0.gguf": {"urls": [["魔搭", "https://…"], ["HF 镜像", "https://…"]]}}
```

下载沿用 `scripts/dl_gguf.py` 的思路：8 MB 一段、并发取、`.parts` + `.meta.json` 支持断点续传，
下完合并、逐块算 SHA-256 对照清单里的官方哈希（模型仓库 API 的 Sha256；对不上直接删掉报错）、
再 rename。hf-mirror 单线程只有 200-300 KB/s，分段并发是唯一能把带宽拉起来的办法。
"""
from __future__ import annotations

import concurrent.futures as cf
import hashlib
import json
import os
import re
import threading
import time
import urllib.error
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SETTINGS_FILE = os.path.join(ROOT, "work", "model_sources.json")

UA = {"User-Agent": "Mozilla/5.0"}
CHUNK = 8 * 1024 * 1024
THREADS = 8

# 探测超时。原来给 25 秒、候选又串行试，三源 × 两条路径 = 最坏 150 秒；
# 而 huggingface.co 在国内基本是黑洞（SYN 没人回），每次都白等满。现在：
# 候选并行、普通源 6 秒、HF 官方只给 4 秒，整体体感从「分钟级」降到「几秒」。
PROBE_TIMEOUT = 6.0
HF_DIRECT_TIMEOUT = 3.0

# 量化标签：Q8_0 / Q4_K_M / IQ4_XS / f16 / bf16
_QUANT_RE = re.compile(r"(?:IQ|Q)\d+(?:_[A-Z0-9]+)*|[bf]16|[bf]32", re.I)

# 三源顺序就是这里的顺序：魔搭先（国内最快），再镜像，最后官方
SOURCE_ORDER = ["魔搭", "HF 镜像", "HuggingFace"]

# 界面上的「一行」= 一个模型（MODELS）；一个模型可能由多份文件组成（LIB），
# 比如识别模型 = 主权重 + mmproj 投影。下载以模型为单位：点一次就把缺的文件全补齐。
# `device` 是这个模型**本身的**硬件归属：GGUF 侧车能不能上显卡。
# Fun-ASR-Nano 的 llama-funasr 只有 CPU 构建，其余都是 llama-server（Vulkan/CUDA）；
# 显卡装不下时 GPU 模型会自动退回 CPU，实际档位看「运行环境」那一行。
MODELS = {
    "qwen3-asr": {"kind": "asr", "name": "Qwen3-ASR-1.7B", "note": "识别 · 多语言", "device": "GPU"},
    "fun-asr-nano": {"kind": "asr", "name": "Fun-ASR-Nano", "note": "识别 · 中英日 + 方言", "device": "CPU"},
    "cohere-transcribe-2": {
        "kind": "asr", "name": "Cohere Transcribe 2", "note": "识别 · 14 语种 · 词级时间戳",
        "device": "GPU",
    },
    "hy-mt3-7b": {"kind": "mt", "name": "Hy-MT3-7B", "note": "翻译 · 中英日", "device": "GPU"},
    "hy-mt3-1.8b": {"kind": "mt", "name": "Hy-MT3-1.8B", "note": "翻译 · 中英日 · 轻量", "device": "GPU"},
    # 音乐生成：官方公开的两个 GGUF 量化包，一份一个模型（界面上两行，选哪份就用哪份）
    "ace-music-q8": {
        "kind": "music", "name": "ACE Music v1 Flash Q8_0",
        "note": "音乐生成 · 歌词最准", "device": "GPU",
    },
    "ace-music-q4": {
        "kind": "music", "name": "ACE Music v1 Flash Q4_0",
        "note": "音乐生成 · 省显存", "device": "GPU",
    },
    # 分轨分离：生成完之后把成品拆成人声/鼓/贝斯/吉他/钢琴/其他 6 条（BS-RoFormer-SW GGUF）
    "bs-roformer": {
        "kind": "sep", "name": "BS-RoFormer-SW",
        "note": "分轨分离 · 人声 / 鼓 / 贝斯 / 吉他 / 钢琴 / 其他 · Q8_0", "device": "GPU",
    },
}

# 每份文件：模型名（MODELS 的键）、仓库内相对 key（和 models.scan 的 key 一致）、字节数、
# 官方 sha256、三个源上的 repo
LIB = [
    {
        "model": "qwen3-asr",
        "key": "models/qwen3-asr/Qwen3-ASR-1.7B-Q8_0.gguf",
        "size": 2165035232,
        "sha256": "cd5f5ce9d7c9c03ff47d54d7f2726e63a39e61e3001640c5d08b6e4d3aed1e6d",
        "repos": {
            "魔搭": "ggml-org/Qwen3-ASR-1.7B-GGUF",
            "HF 镜像": "ggml-org/Qwen3-ASR-1.7B-GGUF",
            "HuggingFace": "ggml-org/Qwen3-ASR-1.7B-GGUF",
        },
        "note": "主权重",
    },
    {
        "model": "qwen3-asr",
        "key": "models/qwen3-asr/mmproj-Qwen3-ASR-1.7B-Q8_0.gguf",
        "size": 355709376,
        "sha256": "24eaf9a96fa94fe36ed0c1de68d44cccdb3f2229ee614e5b1b5bab951bc37883",
        "repos": {
            "魔搭": "ggml-org/Qwen3-ASR-1.7B-GGUF",
            "HF 镜像": "ggml-org/Qwen3-ASR-1.7B-GGUF",
            "HuggingFace": "ggml-org/Qwen3-ASR-1.7B-GGUF",
        },
        "note": "投影",
    },
    {
        "model": "fun-asr-nano",
        "key": "models/fun-asr-nano/funasr-encoder-f16.gguf",
        "size": 469331008,
        "sha256": "f92f91d01a24fbed6c863495b2ee8c6a6788144a02858b75743f0946668de8a2",
        "repos": {
            "魔搭": "FunAudioLLM/Fun-ASR-Nano-GGUF",
            "HF 镜像": "FunAudioLLM/Fun-ASR-Nano-GGUF",
            "HuggingFace": "FunAudioLLM/Fun-ASR-Nano-GGUF",
        },
        "note": "声学编码器",
    },
    {
        "model": "fun-asr-nano",
        "key": "models/fun-asr-nano/qwen3-0.6b-q8_0.gguf",
        "size": 804753280,
        "sha256": "819f385dc0e035dccc3d9e7edaf6b7b044b8ba7ace63cbcbf84c7e397eecbf27",
        "repos": {
            "魔搭": "FunAudioLLM/Fun-ASR-Nano-GGUF",
            "HF 镜像": "FunAudioLLM/Fun-ASR-Nano-GGUF",
            "HuggingFace": "FunAudioLLM/Fun-ASR-Nano-GGUF",
        },
        "note": "LLM 解码器",
    },
    {
        "model": "fun-asr-nano",
        "key": "models/fun-asr-nano/fsmn-vad.gguf",
        "size": 1720512,
        "sha256": "1270f2559c495f4e7b6e739541151027d360761a3fda43fc147034f5719f5479",
        "repos": {
            "魔搭": "FunAudioLLM/fsmn-vad-GGUF",
            "HF 镜像": "FunAudioLLM/fsmn-vad-GGUF",
            "HuggingFace": "FunAudioLLM/fsmn-vad-GGUF",
        },
        "note": "FSMN-VAD 切段",
    },
    {
        "model": "cohere-transcribe-2",
        "key": "models/cohere-transcribe-2/cohere-transcribe-2-q8_0.gguf",
        "size": 2313732064,
        "sha256": "4f9e7fa9b5af1f4f993d6984f2218ffa38502a8578dc821f99aecefbea561820",
        "repos": {
            "HF 镜像": "cstr/cohere-transcribe-2.0-GGUF",
            "HuggingFace": "cstr/cohere-transcribe-2.0-GGUF",
        },
        "note": "Q8_0 权重",
    },
    {
        "model": "hy-mt3-7b",
        "key": "models/hy-mt3-7b/Hy-MT3-7B-Q4_K_M.gguf",
        "size": 5145531232,
        "sha256": "e08a5098918c6615e1a84fbe714637237bfdc832e17761bdde4bb65878eb17c9",
        "repos": {
            "魔搭": "Tencent-Hunyuan/Hy-MT3-7B-GGUF",
            "HF 镜像": "tencent/Hy-MT3-7B-GGUF",
            "HuggingFace": "tencent/Hy-MT3-7B-GGUF",
        },
        "note": "翻译权重",
    },
    {
        "model": "hy-mt3-1.8b",
        "key": "models/hy-mt3-1.8b/Hy-MT3-1.8B-Q4_K_M.gguf",
        "size": 1348432160,
        "sha256": "bae6e591103654ff43ef0de7d1492f6e6df1f955505f6bb2cc52e86fc399a942",
        "repos": {
            "魔搭": "Tencent-Hunyuan/Hy-MT3-1.8B-GGUF",
            "HF 镜像": "tencent/Hy-MT3-1.8B-GGUF",
            "HuggingFace": "tencent/Hy-MT3-1.8B-GGUF",
        },
        "note": "翻译权重",
    },
    {
        "model": "ace-music-q8",
        "key": "models/ace-music-v1-flash/ace-music-v1-flash-q8_0.gguf",
        "size": 6772986560,
        "sha256": "ba4214d5165a7868c36971936d96da79d521d120c6bbadaa79bf7952400ea485",
        "repos": {
            "魔搭": "audio-cpp/ACE-Music-V1-Flash-GGUF",
            "HF 镜像": "audio-cpp/ACE-Music-V1-Flash-GGUF",
            "HuggingFace": "audio-cpp/ACE-Music-V1-Flash-GGUF",
        },
        "note": "Q8_0 单文件权重",
    },
    {
        "model": "ace-music-q4",
        "key": "models/ace-music-v1-flash/ace-music-v1-flash-q4_0.gguf",
        "size": 4889678528,
        "sha256": "6c29a9a25f1f4f4d303f36437f0a7055d4ecffcedb7d6a8885d61370fb66b9b3",
        "repos": {
            "魔搭": "audio-cpp/ACE-Music-V1-Flash-GGUF",
            "HF 镜像": "audio-cpp/ACE-Music-V1-Flash-GGUF",
            "HuggingFace": "audio-cpp/ACE-Music-V1-Flash-GGUF",
        },
        "note": "Q4_0 单文件权重",
    },
    {
        "model": "bs-roformer",
        "key": "models/BS-RoFormer-SW-GGUF/bs-roformer-sw-q8_0.gguf",
        "size": 188281088,
        "sha256": "eaaa4319db0d486f228beb277849055f02fac20c51338b411d9f2aca97618c1c",
        "repos": {
            "HF 镜像": "audio-cpp/audio.cpp-gguf",
            "HuggingFace": "audio-cpp/audio.cpp-gguf",
        },
        "rev": "6cfb9fb92f11caa4c99665eff95f9ed44daad818",
        "note": "Q8_0 六轨 GGUF 权重",
    },
]


# ---------- 下载任务状态 ----------
#
# 一个 key 同时只有一个任务；状态是给人看的中文，前端直接显示，不在这里拼句子。

_JOBS: dict[str, dict] = {}
_LOCK = threading.Lock()


def _job(key: str) -> dict | None:
    with _LOCK:
        return _JOBS.get(key)


def _set(key: str, **patch) -> dict:
    with _LOCK:
        job = _JOBS.setdefault(
            key,
            {
                "state": "missing",
                "source": "",
                "url": "",
                "done": 0,
                "total": 0,
                "error": "",
                "tried": [],
            },
        )
        job.update(patch)
        return dict(job)


# ---------- 清单与「在不在」 ----------

def _files_of(model: str) -> list[dict]:
    """一个模型下的所有文件（主权重 + 投影等）"""
    return [e for e in LIB if e["model"] == model]


def _size_label(size: int) -> str:
    gb = size / float(1024 ** 3)
    if gb >= 0.1:
        return f"{gb:.1f} GB"
    return f"{max(size, 0) / float(1024 ** 2):.0f} MB"


def abs_path(key: str) -> str:
    return os.path.join(ROOT, *[p for p in key.split("/") if p])


def present(e: dict) -> bool:
    """文件在、且大小对得上才算有。

    下到一半断掉的文件（.part 还在）也算缺——llama-server 读到半个 gguf 会直接崩，
    不如让它显示「缺失」重新下。
    """
    path = abs_path(e["key"])
    if not os.path.isfile(path):
        return False
    # 差 2% 以内算对得上：不同量化的行尾差异、重新上传都可能差几 MB
    return os.path.getsize(path) >= int(e["size"] * 0.98)


def _paths(e: dict) -> list[str]:
    """仓库内可能用的相对路径。权重可能在根目录、也可能在子目录。

    投影还多一种排法：llama.cpp 官方仓库把它简写成 `mmproj-Q8_0.gguf`，
    本地却按 `mmproj-<模型名>-Q8_0.gguf` 存。两种都试，命中哪个都行——
    落地文件名永远按清单来，跟远程 path 无关。
    """
    name = os.path.basename(e["key"])
    folder = os.path.basename(os.path.dirname(e["key"]))
    cands = [name, f"{folder}/{name}"]
    if name.startswith("mmproj-"):
        quants = _QUANT_RE.findall(name)
        if quants:
            short = f"mmproj-{quants[-1]}.gguf"
            cands = [short, f"{folder}/{short}"] + cands
    out, seen = [], set()
    for p in cands:
        if p not in seen:
            seen.add(p)
            out.append(p)
    return out


def _sources(e: dict) -> list[tuple[str, str]]:
    """生成三源候选 URL。`work/model_sources.json` 里给了就直接用它的（可覆盖、可只留一条）。"""
    overrides = _overrides()
    custom = overrides.get(e["key"], {}).get("urls")
    if custom:
        return [(str(s), str(u)) for s, u in custom]

    out: list[tuple[str, str]] = []
    for src in SOURCE_ORDER:
        repo = e["repos"].get(src)
        if not repo:
            continue
        for path in _paths(e):
            rev = str(e.get("rev") or "")
            if src == "魔搭":
                url = f"https://modelscope.cn/models/{repo}/resolve/{rev or 'master'}/{path}"
            elif src == "HF 镜像":
                url = f"https://hf-mirror.com/{repo}/resolve/{rev or 'main'}/{path}"
            else:
                url = f"https://huggingface.co/{repo}/resolve/{rev or 'main'}/{path}"
            out.append((src, url))
    return out


def _overrides() -> dict:
    try:
        with open(SETTINGS_FILE, encoding="utf-8") as f:
            data = json.load(f)
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def inventory() -> list[dict]:
    """给界面用：**一个模型一行**，缺的照实标出来，下到哪一步也一起给。

    文件级状态在这里汇总成模型级：全部文件到齐才算「已就绪」；
    只要有文件在探测/下载就显示进度（按字节汇总）；有文件报错就把原因带出来。
    """
    items = []
    for model, meta in MODELS.items():
        entries = _files_of(model)
        if not entries:
            continue
        jobs = [_job(e["key"]) or {} for e in entries]
        here = [present(e) for e in entries]
        total = sum(e["size"] for e in entries)
        exists = all(here)

        state = "done" if exists else "missing"
        source = ""
        error = ""
        done_bytes = 0
        for e, h, job in zip(entries, here, jobs):
            done_bytes += e["size"] if h else int(job.get("done") or 0)
            js = job.get("state") or ""
            if h:
                continue
            if js == "error":
                state = "error"
                error = job.get("error") or ""
            elif js == "downloading" and state != "error":
                state = "downloading"
                source = job.get("source") or ""
            elif js == "probing" and state not in ("error", "downloading"):
                state = "probing"

        # 没在下载的时候 done 就是「已经到齐的那部分」，
        # 让界面上的进度条/百分比从实际缺口起步，而不是从 0
        if state in ("missing", "error") and not exists:
            done_bytes = sum(e["size"] for e, h in zip(entries, here) if h)

        items.append(
            {
                "model": model,
                "kind": meta["kind"],
                "name": meta["name"],
                "note": meta.get("note", ""),
                "device": meta.get("device", ""),
                "dir": os.path.dirname(entries[0]["key"]),
                "size": _size_label(total),
                "bytes": total,
                # 权重格式按文件后缀取（现在全是 .gguf，将来丢 .onnx 进来也不会说错）
                "format": os.path.splitext(entries[0]["key"])[1].lstrip(".").upper(),
                # 单文件模型（音乐的两份量化包）用它跟「当前在用的是哪份」对号
                "file": os.path.basename(entries[0]["key"]),
                "exists": exists,
                "state": state,
                "source": source,
                "done": done_bytes,
                "total": total,
                "error": error,
                "files": [
                    {
                        "key": e["key"],
                        "name": os.path.basename(e["key"]),
                        "note": e.get("note", ""),
                        "bytes": e["size"],
                        "exists": h,
                        "state": (job.get("state") or ("done" if h else "missing")),
                    }
                    for e, h, job in zip(entries, here, jobs)
                ],
            }
        )
    return items


# ---------- 探测与下载 ----------

def probe(url: str, timeout: float = PROBE_TIMEOUT) -> int:
    """试一条路：能连上、文件在，就返回文件总字节数（拿不到就 0）。

    用 `Range: bytes=0-1023` 而不是 HEAD：有些 CDN 的 HEAD 被拦得干干净净，
    但真下是通的；反过来也有（返回 200 但正文 403），所以这里把正文也读一点，
    读到内容才算真通。
    """
    req = urllib.request.Request(url, headers={**UA, "Range": "bytes=0-1023"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        cr = r.headers.get("Content-Range") or ""
        total = 0
        if "/" in cr:
            tail = cr.rsplit("/", 1)[1]
            if tail.strip().isdigit():
                total = int(tail)
        if not total:
            total = int(r.headers.get("Content-Length") or 0)
        body = r.read(1024)
        if not body:
            raise IOError("空响应")
        return total


def _timeout_for(url: str) -> float:
    """HF 官方在国内基本是黑洞，少等一会儿；镜像和魔搭给正常超时。"""
    return HF_DIRECT_TIMEOUT if "//huggingface.co/" in url else PROBE_TIMEOUT


def _pick_source(e: dict, job_key: str, prefer_src: str = "") -> tuple[str, str, int] | None:
    """并行试完所有候选，按 源顺序 → 候选顺序 取第一条能用的。

    并行是必须的：原来一条条串行试，某个源不通就要等满超时，
    三源 × 几条路径能拖到一两分钟；现在总耗时 ≈ 最慢的那一条探测。
    prefer_src 是同一模型里上一份文件已经验通的源，优先选它。
    """
    cands = _sources(e)
    if not cands:
        _set(job_key, tried=[{"source": "-", "url": "", "note": "清单里没有这个文件的地址"}])
        return None

    order = {s: i for i, s in enumerate(SOURCE_ORDER)}
    want = e["size"]

    def one(i: int, src: str, url: str) -> tuple[int, str, str, int, str]:
        try:
            total = probe(url, _timeout_for(url))
        except urllib.error.HTTPError as err:
            return i, src, url, 0, f"HTTP {err.code}"
        except Exception as err:  # noqa: BLE001 —— 连不上、超时、DNS 都归这里
            return i, src, url, 0, _brief(err)
        # 大小对不上说明是别的文件/别的量化，别下错东西
        if total and abs(total - want) > max(8 * 1024 * 1024, want * 0.10):
            return i, src, url, 0, f"大小不符（{_size_label(total)} ≠ {_size_label(want)}）"
        return i, src, url, total or want, ""

    tasks = [(i, src, url) for i, (src, url) in enumerate(cands)]
    rank_of = {
        i: (0 if src == prefer_src else 1, order.get(src, 99), i)
        for i, (src, url) in enumerate(cands)
    }
    results: list = []
    seen: set[int] = set()
    best, best_rank = None, None
    pool = cf.ThreadPoolExecutor(max_workers=min(16, len(tasks)))
    try:
        futs = {pool.submit(one, *t): t[0] for t in tasks}
        for fut in cf.as_completed(futs):
            r = fut.result()
            results.append(r)
            seen.add(r[0])
            if r[4]:
                continue
            if best is None or rank_of[r[0]] < best_rank:
                best, best_rank = r, rank_of[r[0]]
            # 比当前最优更优先的候选都已经回来了，剩下的不用再等
            # （魔搭一条就命中时，整个探测从「等最慢的一条」变成「等它自己」）
            if all(i in seen or rank_of[i] >= best_rank for i in rank_of):
                break
    finally:
        pool.shutdown(wait=False, cancel_futures=True)

    _set(job_key, tried=[{"source": r[1], "url": r[2], "note": r[4]} for r in results if r[4]])
    if best is None:
        return None
    return best[1], best[2], best[3]


def _brief(err: Exception) -> str:
    text = str(err)
    if isinstance(err, urllib.error.URLError):
        text = str(err.reason)
    return text.strip()[:80] or "连不上"


def _fetch_range(url: str, start: int, end: int, dst: str, retries: int = 4) -> None:
    for attempt in range(retries):
        try:
            req = urllib.request.Request(url, headers={**UA, "Range": f"bytes={start}-{end}"})
            with urllib.request.urlopen(req, timeout=180) as r:
                data = r.read()
            if len(data) != end - start + 1:
                raise IOError(f"少读了：{len(data)} / {end - start + 1}")
            with open(dst, "wb") as f:
                f.write(data)
            return
        except Exception:  # noqa: BLE001
            if attempt == retries - 1:
                raise
            time.sleep(2 * (attempt + 1))


def _download(e: dict, url: str, total: int, key: str) -> None:
    out = abs_path(e["key"])
    os.makedirs(os.path.dirname(out), exist_ok=True)
    part_dir = out + ".parts"
    os.makedirs(part_dir, exist_ok=True)
    meta_path = out + ".meta.json"

    n = (total + CHUNK - 1) // CHUNK
    if os.path.exists(meta_path):
        try:
            with open(meta_path, encoding="utf-8") as f:
                meta = json.load(f)
        except ValueError:
            meta = {}
    else:
        meta = {}
    # 段长或总数变了，旧的分段边界就不再对得上，整份重来
    if not meta or meta.get("total") != total or meta.get("chunk") != CHUNK:
        for name in os.listdir(part_dir):
            os.remove(os.path.join(part_dir, name))
        meta = {"total": total, "chunk": CHUNK, "n": n, "done": []}
        with open(meta_path, "w", encoding="utf-8") as f:
            json.dump(meta, f)

    done = set(meta.get("done") or [])
    todo = [i for i in range(n) if i not in done]
    finished = 0
    count_lock = threading.Lock()

    def chunk_size(i: int) -> int:
        start = i * CHUNK
        return min(total, start + CHUNK) - start

    def got() -> int:
        return sum(chunk_size(i) for i in done)

    _set(key, done=got(), total=total)

    def one(i: int) -> None:
        nonlocal finished
        start = i * CHUNK
        end = min(total - 1, start + CHUNK - 1)
        _fetch_range(url, start, end, os.path.join(part_dir, f"{i:05d}.part"))
        with count_lock:
            done.add(i)
            finished += 1
            reached = finished
        if reached % 4 == 0 or reached == len(todo):
            _set(key, done=got())

    with cf.ThreadPoolExecutor(max_workers=THREADS) as pool:
        list(pool.map(one, todo))

    with open(meta_path, "w", encoding="utf-8") as f:
        json.dump({"total": total, "chunk": CHUNK, "n": n, "done": sorted(done)}, f)

    merged = out + ".part"
    digest = hashlib.sha256()
    with open(merged, "wb") as fo:
        for i in range(n):
            p = os.path.join(part_dir, f"{i:05d}.part")
            if os.path.getsize(p) != chunk_size(i):
                raise IOError(f"第 {i} 段大小不对")
            with open(p, "rb") as fi:
                while True:
                    block = fi.read(1024 * 1024)
                    if not block:
                        break
                    digest.update(block)
                    fo.write(block)
    want_sha = str(e.get("sha256") or "").strip().lower()
    got_sha = digest.hexdigest()
    if want_sha and got_sha != want_sha:
        # 下完才发现不对：别把坏文件 rename 成正式权重，否则服务加载时崩溃更难查。
        # 分段也一起清掉——留着只会下次合并继续失败。
        os.remove(merged)
        for f in os.listdir(part_dir):
            os.remove(os.path.join(part_dir, f))
        os.rmdir(part_dir)
        if os.path.exists(meta_path):
            os.remove(meta_path)
        raise IOError(f"SHA-256 校验失败（得到 {got_sha[:12]}…）")
    os.replace(merged, out)

    for f in os.listdir(part_dir):
        os.remove(os.path.join(part_dir, f))
    os.rmdir(part_dir)
    if os.path.exists(meta_path):
        os.remove(meta_path)


def _run(e: dict, prefer_src: str = "") -> str | None:
    """下一份文件：先探源，再分段下。失败只记在这一份的 job 上。

    返回选中的源名（成功）或 None（失败），好让同一模型的下一个文件优先走同一条路。
    """
    key = e["key"]
    _set(key, state="probing", source="", url="", error="", tried=[], done=0, total=e["size"])
    picked = _pick_source(e, key, prefer_src)
    if picked is None:
        # 把前两条失败原因拼进 error：界面上不画 tooltip，用户得能直接看到「卡在哪」
        tried = (_job(key) or {}).get("tried") or []
        why = "；".join(f"{t.get('source')}：{t.get('note')}" for t in tried[:2])
        _set(
            key,
            state="error",
            error="三源都不通" + (f"（{why}）" if why else ""),
        )
        return None

    src, url, total = picked
    _set(key, state="downloading", source=src, url=url, total=total)
    try:
        _download(e, url, total, key)
    except Exception as err:  # noqa: BLE001
        _set(key, state="error", error=f"下载中断：{_brief(err)}")
        return None
    _set(key, state="done", done=total, total=total, source=src)
    return src


def _run_model(model: str) -> None:
    """一个模型 = 一个后台任务：把缺的文件挨个补齐（主权重下完再下投影）。"""
    prefer = ""
    for e in _files_of(model):
        if present(e):
            _set(e["key"], state="done", done=e["size"], total=e["size"], error="")
            continue
        src = _run(e, prefer)
        if src:
            prefer = src


def start(model: str) -> dict:
    """下整个模型。已经在下就返回当前状态，不重复起线程。

    界面上点一次「下载」= 这个模型缺的文件全下回来，不让人一份份点；
    探测哪个源能通也在后台按 魔搭 → HF 镜像 → 官方 依次试，界面只看到最终选中的源。
    """
    meta = MODELS.get(model)
    if meta is None:
        raise ValueError(f"模型库里没有这个模型：{model}")
    files = _files_of(model)
    missing = [e for e in files if not present(e)]
    if not missing:
        for e in files:
            _set(e["key"], state="done", done=e["size"], total=e["size"], error="")
        return {"model": model, "state": "done", "missing": []}

    busy = [
        e
        for e in missing
        if (_job(e["key"]) or {}).get("state") in ("probing", "downloading")
    ]
    if busy:
        return {"model": model, "state": "busy", "missing": [e["key"] for e in missing]}

    for e in missing:
        _set(e["key"], state="probing", error="", done=0, total=e["size"], tried=[])
    threading.Thread(target=_run_model, args=(model,), name=f"model-dl-{model}", daemon=True).start()
    return {
        "model": model,
        "state": "started",
        "missing": [e["key"] for e in missing],
    }


def remove(model: str) -> dict:
    """删掉这个模型已下载的权重（连同空出来的目录），返回删了几份、腾了多少字节。

    两条保护：正在下载/探测的不让删（线程还在写文件），当前识别或翻译选中的
    不让删（删了下次转录直接报「缺少文件」，用户会以为程序坏了）。
    没有「回收站」：权重都能重新下，删了就是删了。
    """
    meta = MODELS.get(model)
    if meta is None:
        raise ValueError(f"模型库里没有这个模型：{model}")
    entries = _files_of(model)
    if not entries:
        raise ValueError(f"这个模型没有登记权重文件：{model}")
    for e in entries:
        job = _job(e["key"]) or {}
        if job.get("state") in ("probing", "downloading"):
            raise RuntimeError("这个模型正在下载，等它下完或失败后再删")

    from . import models as _models

    here = {os.path.abspath(abs_path(e["key"])) for e in entries}
    in_use = {
        os.path.abspath(p)
        for p in (*_models.asr_paths(), _models.mt_path())
        if p
    }
    if here & in_use:
        raise RuntimeError(
            "这个模型正在使用（当前识别或翻译选的就是它）：先把那一栏换成别的模型再删"
        )

    removed = 0
    freed = 0
    for e in entries:
        path = abs_path(e["key"])
        if not os.path.isfile(path):
            continue
        size = os.path.getsize(path)
        try:
            os.remove(path)
        except OSError as err:
            raise RuntimeError(f"删除 {os.path.basename(path)} 失败：{err}") from err
        removed += 1
        freed += size
        with _LOCK:
            _JOBS.pop(e["key"], None)
    # 目录空了顺手收掉，models/ 下不留空壳文件夹（非空会抛，忽略即可）
    for folder in {os.path.dirname(abs_path(e["key"])) for e in entries}:
        try:
            os.rmdir(folder)
        except OSError:
            pass
    return {"model": model, "removed": removed, "freed": freed}
