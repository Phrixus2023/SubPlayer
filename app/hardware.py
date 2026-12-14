"""硬件能力判断：这台机器该怎么跑识别和翻译。

本地推理吃的是显存和内存。两个侧车各有自己的份量（现役权重下识别约 3 GB、
翻译约 5.5 GB），能不能同时在场全看显卡有多大。这里只做一件事：
**探一次硬件，给一个档位**——推理侧按档位取 `-ngl` 和线程数，
任务流水线按档位决定「阶段结束后要不要卸载」。

五档：

| tier | 条件 | 行为 |
|---|---|---|
| `parallel` | 显存装得下两份 + 1 GB 余量 | 两个侧车常驻，切阶段不重载，能一边转录一边翻译 |
| `serial` | 两份各装得下、同时装不下 | 一次跑一个，切阶段卸载再加载 |
| `partial` | 只有一份装得下 | 装得下的那份用显卡，另一份退回 CPU |
| `cpu` | 显卡不够 / 没有 NVIDIA | 全走 CPU，慢很多 |
| `insufficient` | 内存 < 7.5 GB | 照 CPU 跑，但明确不建议 |

探测结果缓存（`PROBE_TTL`），否则 `/api/status` 每秒一次会把 nvidia-smi 拖成瓶颈；
切模型时调 `reset_cache()` 立即重算（权重变了，需要多少显存也跟着变）。
"""
from __future__ import annotations

import logging
import os
import subprocess
import time

log = logging.getLogger("subplayer.hw")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# 显存要留给桌面合成器的那一份：扣掉它再谈「装得下」，否则一开视频就掉驱动
RESERVE_MB = 1024
# 低于这个内存不建议跑本地模型：7B 翻译模型自己就要 ~5.5 GB，剩下不够系统用
MIN_RAM_MB = 7500

# 权重之外的开销：上下文 KV + 计算缓冲 + CUDA 上下文
ASR_OVERHEAD_MB = 800
MT_OVERHEAD_MB = 1000
# 权重文件读不到时按现役权重估（Qwen3-ASR-1.7B-Q8 + mmproj / Hy-MT3-7B-Q4_K_M）
FALLBACK_ASR_WEIGHTS_MB = 2500
FALLBACK_MT_WEIGHTS_MB = 4500

PROBE_TTL = 600.0
# 没探到显卡时只信 60 秒：nvidia-smi 偶发失败（刚重启、驱动忙）不该让人
# 在「CPU 推理」上挂十分钟。真没独显的机器每次只是白起一个进程，代价可忽略。
PROBE_TTL_NONE = 60.0
PLAN_TTL = 30.0

_hw: dict | None = None
_hw_at = 0.0
_plan: dict | None = None
_plan_at = 0.0

# 侧车在显卡上起不来、自动退回 CPU 的记录（进程内，按侧车分开记）
_fallback: dict[str, str] = {}


# ---------- 探测 ----------

def _no_window() -> int:
    """CREATE_NO_WINDOW：起 nvidia-smi 时别闪黑框。"""
    return 0x08000000 if os.name == "nt" else 0


def _ram_mb() -> int:
    """物理内存总量（MB）。探不到返回 0——调用方按「未知」处理，不当低配。"""
    try:
        import psutil
        return int(psutil.virtual_memory().total / 1048576)
    except Exception:  # noqa: BLE001
        pass
    if os.name == "nt":
        try:
            import ctypes

            class MemoryStatusEx(ctypes.Structure):
                _fields_ = [
                    ("dwLength", ctypes.c_ulong),
                    ("dwMemoryLoad", ctypes.c_ulong),
                    ("ullTotalPhys", ctypes.c_ulonglong),
                    ("ullAvailPhys", ctypes.c_ulonglong),
                    ("ullTotalPageFile", ctypes.c_ulonglong),
                    ("ullAvailPageFile", ctypes.c_ulonglong),
                    ("ullTotalVirtual", ctypes.c_ulonglong),
                    ("ullAvailVirtual", ctypes.c_ulonglong),
                    ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
                ]

            st = MemoryStatusEx()
            st.dwLength = ctypes.sizeof(MemoryStatusEx)
            if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(st)):
                return int(st.ullTotalPhys / 1048576)
        except Exception:  # noqa: BLE001
            pass
    try:
        with open("/proc/meminfo", encoding="ascii") as f:
            for line in f:
                if line.startswith("MemTotal:"):
                    return int(int(line.split()[1]) / 1024)
    except Exception:  # noqa: BLE001
        pass
    return 0


def _cpu_name() -> str:
    """CPU 名字只用来显示，探不到就空着。"""
    if os.name == "nt":
        try:
            import winreg
            with winreg.OpenKey(
                winreg.HKEY_LOCAL_MACHINE,
                r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            ) as k:
                return str(winreg.QueryValueEx(k, "ProcessorNameString")[0]).strip()
        except Exception:  # noqa: BLE001
            pass
    try:
        with open("/proc/cpuinfo", encoding="utf-8", errors="ignore") as f:
            for line in f:
                if line.lower().startswith("model name"):
                    return line.split(":", 1)[1].strip()
    except Exception:  # noqa: BLE001
        pass
    return ""


def _gpu() -> tuple[str, int]:
    """最大那块 NVIDIA 显卡的 (名字, 显存 MB)；没有就 ("", 0)。

    只用 nvidia-smi：它是唯一能问出**真实可用显存**的途径
    （WMI 的 AdapterRAM 在 4 GB 以上一律报错，而 Windows 上显存还是动态共享的）。
    """
    try:
        out = subprocess.run(
            ["nvidia-smi", "--query-gpu=name,memory.total",
             "--format=csv,noheader,nounits"],
            capture_output=True, timeout=8, creationflags=_no_window(),
        ).stdout or b""
    except Exception as e:  # noqa: BLE001
        # 驱动没装好 / 显卡被独占 / 没进 PATH 都落这儿：日志留一句，方便排查
        # 「为什么界面说我在用 CPU」
        log.warning("nvidia-smi 调用失败，按无可用显卡处理：%s", e)
        return "", 0
    best: tuple[str, int] = ("", 0)
    for line in out.decode("utf-8", "ignore").splitlines():
        parts = [p.strip() for p in line.split(",")]
        if len(parts) < 2:
            continue
        try:
            mb = int(float(parts[1]))
        except ValueError:
            continue
        if mb > best[1]:
            best = (parts[0], mb)
    if not best[1]:
        log.warning("nvidia-smi 没有报出可用显存：%r", out[:200])
    return best


def probe(force: bool = False) -> dict:
    """本机硬件快照：`{gpu, vram_mb, ram_mb, cores, cpu}`。"""
    global _hw, _hw_at
    now = time.time()
    if not force and _hw is not None:
        ttl = PROBE_TTL if _hw.get("vram_mb") else PROBE_TTL_NONE
        if now - _hw_at < ttl:
            return _hw
    gpu, vram = _gpu()
    _hw = {
        "gpu": gpu,
        "vram_mb": vram,
        "ram_mb": _ram_mb(),
        "cores": os.cpu_count() or 4,
        "cpu": _cpu_name(),
    }
    _hw_at = now
    return _hw


# ---------- 需要多少显存 ----------

def _file_mb(path: str | None) -> int:
    try:
        return int(os.path.getsize(path) / 1048576) if path else 0
    except OSError:
        return 0


def need_mb(kind: str) -> int:
    """当前选中的权重跑起来大约占多少显存/内存（MB）。

    按**实际文件大小**算，而不是写死常量：换一份更大的权重，建议跟着变。
    读不到文件时按现役权重的量级估，宁可高估——低估的结果是启动后被系统换出去。
    """
    from . import models

    if kind == "asr":
        spec = models.asr_spec()
        # FunASR 是 encoder + LLM + VAD 三份一起进内存；Qwen3 是主权重 + 投影
        sizes = [spec["main"], spec["mmproj"], spec["enc"], spec["vad"]]
        weights = sum(_file_mb(p) for p in sizes) or FALLBACK_ASR_WEIGHTS_MB
        return weights + ASR_OVERHEAD_MB
    path = models.mt_path()
    weights = _file_mb(path) or FALLBACK_MT_WEIGHTS_MB
    return weights + MT_OVERHEAD_MB


# ---------- 分档 ----------

def _gb(mb: int) -> str:
    return f"{max(0, mb) / 1024:.1f} GB"


def _cpu_threads(cores: int | None) -> int:
    """CPU 推理开几个线程。

    物理核心数拿不到，按「逻辑核 = 2 × 物理核」估；留两核给界面和系统。
    """
    cores = max(2, int(cores or 4))
    return max(2, min(8, cores // 2))


def _device(on_gpu: bool, kind: str, cores: int | None) -> dict:
    """一个侧车的启动参数：走显卡就全量 offload，走 CPU 就 `-ngl 0`。"""
    if on_gpu:
        # 线程数沿用实测值：识别 6 线程（mmproj 编码仍有 CPU 侧活）、翻译 4
        return {"device": "cuda", "ngl": 99, "threads": 6 if kind == "asr" else 4}
    return {"device": "cpu", "ngl": 0, "threads": _cpu_threads(cores)}


def cpu_setup(kind: str = "mt") -> dict:
    """显卡上起不来时的兜底参数：整份退回 CPU，线程按本机核数给。

    侧车加载失败（驱动太老、CUDA 运行库缺失、显存被别的进程抢走）时用这个
    重试一次——宁可慢，也别让整个转录/翻译卡在「启动失败」上。
    """
    try:
        cores = int(probe().get("cores") or 0)
    except Exception:  # noqa: BLE001
        cores = 0
    return _device(False, kind, cores)


def note_fallback(kind: str, text: str) -> None:
    """记一条「自动退回 CPU」的说明（`kind` 是 asr / mt）；空串表示这一栏已恢复。

    只给界面看：真起不来的时候不能让整个转录/翻译停在这儿，任务照跑，
    但用户得知道「为什么突然这么慢」。
    """
    if text:
        _fallback[kind] = text
        log.warning("自动回落 CPU（%s）：%s", kind, text)
    else:
        _fallback.pop(kind, None)


def fallback_note() -> str:
    """一条可以直接显示的话；两栏都回落就并成一句。"""
    return "；".join(v for v in _fallback.values() if v)


def plan(hw: dict, asr_need_mb: int, mt_need_mb: int,
         force_cpu: bool = False, asr_on_cpu: bool = False) -> dict:
    """按硬件和使用量给出档位与启动参数（纯函数，测试直接喂假硬件）。

    `force_cpu` 来自 `SUBT_DEVICE=cpu`：显卡被别的活占着时，允许手动退回 CPU。
    `asr_on_cpu` 是「这个识别引擎本来就不上显卡」——FunASR 侧车只有 CPU 构建，
    它的权重照样吃内存，但不占显存，档位不能按显存装不装得下算。
    """
    vram = max(0, int(hw.get("vram_mb") or 0))
    ram = max(0, int(hw.get("ram_mb") or 0))
    cores = max(2, int(hw.get("cores") or 4))
    gpu = str(hw.get("gpu") or "")

    low_ram = bool(ram) and ram < MIN_RAM_MB
    use_gpu = (not force_cpu) and vram > 0

    asr_fits = use_gpu and (not asr_on_cpu) and vram >= asr_need_mb + RESERVE_MB
    mt_fits = use_gpu and vram >= mt_need_mb + RESERVE_MB
    pair_fits = use_gpu and (not asr_on_cpu) and vram >= asr_need_mb + mt_need_mb + RESERVE_MB
    if low_ram:
        # 内存不够就一律 CPU + 降档：显存再大也顶不住系统一直换页
        asr_fits = mt_fits = pair_fits = False

    concurrent = pair_fits
    asr = _device(False, "asr", cores) if asr_on_cpu else _device(asr_fits, "asr", cores)
    mt = _device(mt_fits, "mt", cores)

    if low_ram:
        tier = "insufficient"
    elif concurrent:
        tier = "parallel"
    elif asr_fits and mt_fits:
        tier = "serial"
    elif asr_fits or mt_fits or asr_on_cpu:
        tier = "partial"
    else:
        tier = "cpu"

    a, m, v = _gb(asr_need_mb), _gb(mt_need_mb), _gb(vram)
    if tier == "parallel":
        label = f"显存 {v} · 识别和翻译可同时跑"
        reason = (f"识别约 {a}、翻译约 {m}，合计 {_gb(asr_need_mb + mt_need_mb)}；"
                  f"显存 {v} 装得下两份。两个模型常驻，切阶段不用重载，"
                  "也可以一边转录一边翻译。")
    elif tier == "serial":
        label = f"显存 {v} · 一次跑一个（先识别后翻译）"
        reason = (f"识别约 {a}、翻译约 {m}，合计 {_gb(asr_need_mb + mt_need_mb)}，"
                  f"超过显存 {v}。一次只跑一个，切阶段自动换模型"
                  "（每次加载约 10–30 秒）。")
    elif tier == "partial":
        if asr_on_cpu:
            label = f"显存 {v} · 翻译用显卡，识别走 CPU"
            reason = (f"Fun-ASR 只有 CPU 推理，权重约 {a} 进内存、不占显存；"
                      f"翻译约 {m} 照样上显卡。识别速度约 1 倍实时，长片会比较久。")
        elif asr_fits:
            label = f"显存 {v} · 识别用显卡，翻译用 CPU"
            reason = (f"识别约 {a} 装得下；翻译约 {m} 加余量超过显存 {v}，"
                      "只能退回 CPU。翻译会明显变慢，建议换更小的翻译权重，"
                      "或者把片子切短一点分批翻译。")
        else:
            label = f"显存 {v} · 翻译用显卡，识别用 CPU"
            reason = (f"翻译约 {m} 装得下；识别约 {a} 加余量超过显存 {v}，"
                      "只能退回 CPU。识别会慢很多（还要跑 VAD 切段），"
                      "建议换更小的识别权重。")
    elif tier == "cpu":
        where = (f"显存 {v} 装不下任一模型（识别约 {a}、翻译约 {m}）"
                 if vram > 0 else "没检测到可用的 NVIDIA 显卡")
        label = "CPU 推理 · 比显卡慢很多"
        reason = (f"{where}，全部改用 CPU 推理。"
                  "10 分钟的片子大约要 20–60 分钟，先用短片试一下速度再决定。")
    else:
        label = f"内存 {_gb(ram)} · 不建议跑本地模型"
        reason = (f"内存只有 {_gb(ram)}，而翻译模型自身就要约 {m}；"
                  "勉强跑会不停读写页面文件，整机卡死。"
                  f"建议只做识别，或者换内存 ≥ 16 GB（显存 ≥ 8 GB）的机器。")

    return {
        "tier": tier,
        "label": label,
        "reason": reason,
        "concurrent": concurrent,
        # 只有并行档让两个侧车常驻：串行档留着就等于占着显存不给下一个用
        "keep_warm": concurrent,
        "asr": asr,
        "mt": mt,
        "hw": {"gpu": gpu, "vram_mb": vram, "ram_mb": ram,
               "cores": cores, "cpu": str(hw.get("cpu") or "")},
        "need": {"asr_mb": asr_need_mb, "mt_mb": mt_need_mb},
        "forced_cpu": force_cpu,
    }


# ---------- 对外的两个入口 ----------

def forced_cpu() -> bool:
    return (os.environ.get("SUBT_DEVICE") or "").strip().lower() in ("cpu", "off", "none")


def setup(kind: str) -> dict:
    """某个侧车的启动参数：`{device, ngl, threads}`。

    推理侧每次加载时取一次——档位缓存 30 秒，取这个不会带来额外开销。
    """
    return current()["asr" if kind == "asr" else "mt"]


def current(force: bool = False) -> dict:
    """当前档位（含启动参数）。改模型后调 `reset_cache()`。"""
    global _plan, _plan_at
    now = time.time()
    if not force and _plan is not None and now - _plan_at < PLAN_TTL:
        _plan["fallback"] = fallback_note()
        return _plan
    try:
        asr_mb, mt_mb = need_mb("asr"), need_mb("mt")
    except Exception:  # noqa: BLE001
        # 权重清单读不出来也不能让播放器/状态接口跟着挂
        asr_mb, mt_mb = (FALLBACK_ASR_WEIGHTS_MB + ASR_OVERHEAD_MB,
                         FALLBACK_MT_WEIGHTS_MB + MT_OVERHEAD_MB)
    try:
        from . import models

        asr_on_cpu = models.asr_spec().get("engine") == "funasr"
    except Exception:  # noqa: BLE001
        asr_on_cpu = False
    _plan = plan(probe(force=force), asr_mb, mt_mb, force_cpu=forced_cpu(),
                 asr_on_cpu=asr_on_cpu)
    # 回落记录不属于「硬件算出来的档位」，每次回填而不是塞进缓存
    _plan["fallback"] = fallback_note()
    _plan_at = now
    return _plan


def reset_cache() -> None:
    """切了权重 / 换了环境变量：探测结果和档位都重算。"""
    global _hw, _hw_at, _plan, _plan_at
    _hw, _hw_at = None, 0.0
    _plan, _plan_at = None, 0.0
