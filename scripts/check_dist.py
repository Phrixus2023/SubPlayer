"""发布目录 / 安装目录自检：把「新机器上会不会缺东西」变成一条条能失败的检查。

用法（仓库根执行）：
    python scripts\\check_dist.py                       # 检查 dist\\SubPlayer
    python scripts\\check_dist.py --dir <目录>          # 检查指定目录（如刚装好的干净机副本）
    python scripts\\check_dist.py --version 0.9.8       # 顺带核对 Cargo.toml / iss 版本号
    python scripts\\check_dist.py --fresh               # 再核对 exe 与 target\\release 一致
    python scripts\\check_dist.py --installed --dir <安装目录>   # 已装目录（允许 logs/work/权重）
    python scripts\\check_dist.py --no-smoke            # 只做静态检查，不启动侧车/不导入后端

release.ps1 在两处调用它：
  1. 铺完 dist 之后、编 Inno 安装包之前——缺件当场拦住，不用等 4 分钟编译完才发现；
  2. 干净机静默安装之后——对真正装出来的目录再跑一遍。

检查项：
  - 清单齐全（复用 pack.py 的 REQUIRED）、版本号一致、可执行文件是刚编的；
  - 不夹带权重/媒体/用户数据/缓存；
  - PE 导入表里的非系统 DLL 都能在各自 exe 同目录找到（VC 运行库、vulkan-1 等）；
  - 自带 Python 不是 venv 壳子，且在隔离环境里能导入全部依赖和后端模块；
  - 每个侧车（ffmpeg / llama / FunASR / audiocpp / crispasr / yaoapp）能真正启动；
  - libmpv 能加载；Cohere 模型条目在清单里。
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))
import pack  # noqa: E402  —— 复用同一份打包清单

FORBIDDEN_EXT = {".gguf", ".mkv", ".mp4", ".mp3", ".wav", ".flac", ".tsv", ".srt", ".ass"}
JUNK_DIRS = {"logs", "work", ".venv", "__pycache__"}

# Windows 自带 / 系统级 DLL：不要求在包内同目录出现
SYSTEM_DLLS = {
    "advapi32.dll", "avicap32.dll", "avrt.dll", "bcrypt.dll", "bcryptprimitives.dll",
    "cfgmgr32.dll", "comctl32.dll", "comdlg32.dll", "credui.dll", "crypt32.dll", "d2d1.dll",
    "dbghelp.dll", "dnsapi.dll", "dwmapi.dll", "dwrite.dll", "gdi32.dll", "glu32.dll",
    "imm32.dll", "iphlpapi.dll", "kernel32.dll", "mfplat.dll", "mfreadwrite.dll",
    "msimg32.dll", "mpr.dll", "ncrypt.dll", "netapi32.dll", "normaliz.dll", "ntdll.dll",
    "odbc32.dll", "ole32.dll", "oleaut32.dll", "opengl32.dll", "psapi.dll", "rpcrt4.dll",
    "secur32.dll", "setupapi.dll", "shcore.dll", "shell32.dll", "shlwapi.dll", "usp10.dll",
    "user32.dll", "userenv.dll", "uxtheme.dll", "version.dll", "wldap32.dll", "winhttp.dll",
    "winmm.dll", "winspool.drv", "ws2_32.dll", "wsock32.dll", "wtsapi32.dll",
}

# 导入表必须自己核对的 PE 文件（相对安装目录）
KEY_PE = [
    "subplayer.exe",
    "yaoapp.exe",
    "vendor/llama/llama-server.exe",
    "vendor/llama/llama-server-impl.dll",
    "vendor/llama/ggml-vulkan.dll",
    "vendor/funasr/llama-funasr-cli.exe",
    "vendor/funasr/llama-funasr-sensevoice.exe",
    "vendor/mpv/libmpv-2.dll",
    "vendor/ffmpeg/bin/ffmpeg.exe",
    "vendor/ffmpeg/bin/ffprobe.exe",
    "tools/audiocpp/dist/audiocpp_server.exe",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/crispasr.exe",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/crispasr.dll",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/ggml-vulkan.dll",
    "vendor/python/python.exe",
    "vendor/python/pythonw.exe",
    "vendor/python/python313.dll",
]

# 必须在各自目录里出现的运行库（pefile 不可用时的固定兜底清单）
RUNTIME_PAIRS = [
    ("subplayer.exe", ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "concrt140.dll", "vulkan-1.dll"]),
    ("vendor/llama/llama-server.exe", ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll", "vulkan-1.dll"]),
    ("vendor/funasr/llama-funasr-cli.exe", ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll", "vcomp140.dll"]),
    ("vendor/mpv/libmpv-2.dll", ["vulkan-1.dll"]),
    (
        "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/crispasr.exe",
        ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll", "vcomp140.dll", "vulkan-1.dll"],
    ),
    ("tools/audiocpp/dist/audiocpp_server.exe", ["msvcp140.dll", "vcruntime140.dll", "vulkan-1.dll"]),
]

SIDECARS = [
    ("vendor/ffmpeg/bin/ffmpeg.exe", ["-version"], "ffmpeg version"),
    ("vendor/ffmpeg/bin/ffprobe.exe", ["-version"], "ffprobe version"),
    ("vendor/llama/llama-server.exe", ["--version"], "version:"),
    ("vendor/funasr/llama-funasr-cli.exe", ["--help"], "usage:"),
    ("tools/audiocpp/dist/audiocpp_server.exe", ["--help"], "audiocpp_server"),
    (
        "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/crispasr.exe",
        ["--help"],
        "usage:",
    ),
    ("yaoapp.exe", ["--help"], "usage of yaoapp"),
]


class Report:
    def __init__(self) -> None:
        self.items: list[tuple[str, bool, str]] = []

    def check(self, name: str, ok: bool, detail: str = "") -> bool:
        self.items.append((name, bool(ok), detail))
        tag = "PASS" if ok else "FAIL"
        print(f"  [{tag}] {name}" + (f"  [{detail}]" if detail else ""))
        return bool(ok)

    @property
    def failed(self) -> list[tuple[str, bool, str]]:
        return [x for x in self.items if not x[1]]


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def isolated_env() -> dict[str, str]:
    """尽量贴近干净机器：只留系统目录，去掉 Python / venv 相关变量。"""
    env = {
        "SYSTEMROOT": os.environ.get("SYSTEMROOT", r"C:\Windows"),
        "WINDIR": os.environ.get("WINDIR", r"C:\Windows"),
        "COMSPEC": os.environ.get("COMSPEC", r"C:\Windows\System32\cmd.exe"),
        "PATH": r"C:\Windows\System32;C:\Windows",
        "TEMP": tempfile.gettempdir(),
        "TMP": tempfile.gettempdir(),
    }
    return env


def run(cmd: list[str], cwd: Path, timeout: int = 120, env: dict[str, str] | None = None):
    try:
        p = subprocess.run(
            cmd,
            cwd=str(cwd),
            env=env if env is not None else isolated_env(),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
        return p.returncode, (p.stdout or "") + (p.stderr or "")
    except subprocess.TimeoutExpired:
        return -9, f"超时（{timeout}s）"
    except OSError as e:
        return -1, str(e)


def check_manifest(root: Path, rep: Report, installed: bool = False) -> None:
    missing = [r for r in pack.REQUIRED if not (root / r).is_file() or (root / r).stat().st_size == 0]
    rep.check(
        "关键文件清单齐全",
        not missing,
        "" if not missing else f"缺 {len(missing)} 个：{', '.join(missing[:6])}",
    )

    if installed:
        # 装好并跑过之后，logs/、work/、__pycache__ 和用户下载的 models 权重都是正常产物
        return

    bad: list[str] = []
    junk: list[str] = []
    models_bad: list[str] = []
    for p in root.rglob("*"):
        rel = p.relative_to(root)
        parts = set(rel.parts)
        if p.is_dir():
            if parts & JUNK_DIRS:
                junk.append(str(rel))
            continue
        if p.suffix.lower() in FORBIDDEN_EXT:
            bad.append(str(rel))
        if p.suffix.lower() == ".pyc":
            junk.append(str(rel))
        if rel.parts and rel.parts[0] == "models":
            if len(rel.parts) < 3 or rel.parts[1] != "ocr":
                models_bad.append(str(rel))
    rep.check("没夹带权重/媒体/用户数据", not bad, "; ".join(bad[:5]))
    rep.check("没夹带日志/工作目录/缓存", not junk, "; ".join(junk[:5]))
    rep.check("models 只有 OCR 权重", not models_bad, "; ".join(models_bad[:5]))

    for doc in ("docs/help-zh.html", "docs/help-en.html"):
        p = root / doc
        ok = p.is_file() and "<html" in p.read_text(encoding="utf-8", errors="replace")[:2000].lower()
        if not rep.check(f"帮助文档可用：{doc}", ok):
            break


def check_version(root: Path, rep: Report, want: str | None) -> None:
    cargo = (ROOT / "rust/player/Cargo.toml").read_text(encoding="utf-8")
    iss = (ROOT / "installer/subplayer.iss").read_text(encoding="utf-8")
    m1 = re.search(r'(?m)^version = "([^"]+)"', cargo)
    m2 = re.search(r'(?m)^#define AppVer "([^"]+)"', iss)
    v1 = m1.group(1) if m1 else ""
    v2 = m2.group(1) if m2 else ""
    ok = bool(v1) and v1 == v2 and (not want or v1 == want)
    rep.check(
        "版本号一致",
        ok,
        f"Cargo.toml={v1 or '?'} iss={v2 or '?'}" + (f" 期望={want}" if want else ""),
    )


def check_fresh(root: Path, rep: Report) -> None:
    for name in ("subplayer.exe", "yaoapp.exe"):
        built = ROOT / "rust/player/target/release" / name
        staged = root / name
        if not built.is_file():
            rep.check(f"{name} 与刚编的一致", False, f"没找到 {built}")
            continue
        ok = staged.is_file() and sha256(staged) == sha256(built)
        rep.check(f"{name} 与刚编的一致", ok)


def check_pe_deps(root: Path, rep: Report) -> None:
    try:
        import pefile  # type: ignore
    except ImportError:
        pefile = None

    missing_pairs: list[str] = []
    for exe_rel, dlls in RUNTIME_PAIRS:
        d = (root / exe_rel).parent
        for name in dlls:
            if not (d / name).is_file():
                missing_pairs.append(f"{exe_rel} 缺 {name}")
    rep.check("运行库在各自 exe 同目录", not missing_pairs, "; ".join(missing_pairs[:6]))

    if pefile is None:
        print("  [SKIP] PE 导入表逐项核对（当前 Python 没装 pefile）")
        return

    missing: list[str] = []
    checked = 0
    for rel in KEY_PE:
        p = root / rel
        if not p.is_file():
            continue
        checked += 1
        try:
            pe = pefile.PE(str(p), fast_load=True)
            pe.parse_data_directories(
                directories=[
                    pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_IMPORT"],
                    pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT"],
                ]
            )
        except Exception as e:  # noqa: BLE001
            missing.append(f"{rel} 解析失败：{e}")
            continue
        siblings = {x.name.lower() for x in p.parent.iterdir() if x.is_file()}
        dlls: set[str] = set()
        for entry in getattr(pe, "DIRECTORY_ENTRY_IMPORT", []):
            dlls.add(entry.dll.decode(errors="replace").lower())
        for entry in getattr(pe, "DIRECTORY_ENTRY_DELAY_IMPORT", []):
            dlls.add(entry.dll.decode(errors="replace").lower())
        for dll in sorted(dlls):
            if dll.startswith("api-ms-win-") or dll in SYSTEM_DLLS:
                continue
            if dll not in siblings:
                missing.append(f"{rel} -> {dll}")
    rep.check(
        "PE 导入的非系统 DLL 都在同目录",
        not missing,
        f"检查 {checked} 个文件" if not missing else f"缺 {len(missing)} 项：{'; '.join(missing[:5])}",
    )


def check_python(root: Path, rep: Report, smoke: bool) -> None:
    pydir = root / "vendor" / "python"
    py = pydir / "python.exe"
    pyw = pydir / "pythonw.exe"
    rep.check("自带 Python 不是 venv 壳子", not (pydir / "pyvenv.cfg").exists() and (pydir / "python313.dll").is_file())
    size_ok = (
        py.is_file()
        and py.stat().st_size > 60_000
        and pyw.is_file()
        and pyw.stat().st_size > 60_000
    )
    rep.check(
        "python.exe / pythonw.exe 是真解释器",
        size_ok,
        f"{py.stat().st_size // 1024} KB" if py.is_file() else "缺失",
    )

    # .pth / ._pth 里不能残留打包机绝对路径
    abs_hits: list[str] = []
    for p in pydir.rglob("*.pth"):
        try:
            text = p.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        if str(ROOT) in text or "D:\\Work\\OpenCodeProject" in text or "C:\\Users\\" in text:
            abs_hits.append(p.relative_to(root).as_posix())
    rep.check("自带 Python 没残留本机绝对路径", not abs_hits, "; ".join(abs_hits[:4]))

    if not smoke or not py.is_file():
        return

    script = textwrap.dedent(
        """\
        import os, sys
        root = sys.argv[1]
        sys.path.insert(0, root)
        import uvicorn, starlette, faster_whisper, numpy, soundfile, av, onnxruntime, psutil, streamget
        ort_providers = onnxruntime.get_available_providers()
        from app import main as app_main, asr_ext, model_lib, audiocpp, live
        assert hasattr(app_main, "app"), "app.main 没有 app"
        assert os.path.isfile(asr_ext.CRISPASR_EXE), "crispasr.exe 路径不存在：" + asr_ext.CRISPASR_EXE
        models = {m["model"]: m for m in model_lib.inventory()}
        assert "cohere-transcribe-2" in models, "模型库缺 cohere-transcribe-2"
        assert models["cohere-transcribe-2"]["bytes"] > 2_000_000_000, "Cohere 权重大小不对"
        assert "bs-roformer" in models, "模型库缺 bs-roformer 分轨模型"
        assert models["bs-roformer"]["bytes"] == 188281088, "BS-RoFormer-SW 权重大小不对"
        assert models["bs-roformer"].get("format") == "GGUF", "BS-RoFormer-SW 不是 GGUF"
        assert "CUDAExecutionProvider" not in ort_providers, "安装版仍带 CUDA onnxruntime"
        print("imports-ok")
        """
    )
    logs = root / "logs"
    work = root / "work"
    had_logs, had_work = logs.exists(), work.exists()
    tmp = Path(tempfile.mkdtemp(prefix="subcheck-"))
    try:
        rc, out = run([str(py), "-B", "-E", "-s", "-c", script, str(root)], tmp, timeout=180)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
        # 导入 app.main 会建 logs/work；自检在 dist 上跑时不能把产物留在包里
        if not had_logs:
            shutil.rmtree(logs, ignore_errors=True)
        if not had_work:
            shutil.rmtree(work, ignore_errors=True)
    ok = rc == 0 and "imports-ok" in out
    tail = out.strip().splitlines()[-1] if out.strip() else f"rc={rc}"
    rep.check("隔离环境导入全部依赖与后端模块", ok, "imports-ok" if ok else tail[:160])

    mpv_script = textwrap.dedent(
        """\
        import ctypes, os, sys
        root = sys.argv[1]
        mpv_dir = os.path.join(root, "vendor", "mpv")
        os.add_dll_directory(root)
        os.add_dll_directory(mpv_dir)
        lib = ctypes.WinDLL(os.path.join(mpv_dir, "libmpv-2.dll"))
        lib.mpv_client_api_version.restype = ctypes.c_ulong
        v = lib.mpv_client_api_version()
        assert v > 0
        print("mpv-ok", hex(v))
        """
    )
    rc, out = run([str(py), "-B", "-E", "-s", "-c", mpv_script, str(root)], root, timeout=60)
    ok = rc == 0 and "mpv-ok" in out
    tail = out.strip().splitlines()[-1] if out.strip() else f"rc={rc}"
    rep.check("libmpv 能加载", ok, tail[:120])


def check_console_free(root: Path, rep: Report, smoke: bool) -> None:
    """后端启动的子进程必须全部隐藏控制台（Windows CREATE_NO_WINDOW），
    不能转录/翻译/波形/生成音频/录制时闪黑窗。静态扫源码 + 运行时核对实际传入的标志。"""
    import ast

    calls = 0
    missing: list[str] = []
    app_dir = root / "app"
    for p in sorted(app_dir.glob("*.py")):
        text = p.read_text(encoding="utf-8", errors="replace")
        try:
            tree = ast.parse(text)
        except SyntaxError as e:
            missing.append(f"{p.name} 语法错误: {e}")
            continue
        for n in ast.walk(tree):
            if (
                isinstance(n, ast.Call)
                and isinstance(n.func, ast.Attribute)
                and isinstance(n.func.value, ast.Name)
                and n.func.value.id == "subprocess"
                and n.func.attr in ("run", "Popen", "call", "check_call", "check_output")
            ):
                calls += 1
                kws = {k.arg for k in n.keywords}
                star = any(k.arg is None for k in n.keywords)
                # 允许 audiocpp.py 里经 **kw 透传 creationflags 的包装函数
                if "creationflags" not in kws and not (star and "creationflags" in text):
                    missing.append(f"{p.name}:{n.lineno}")
    rep.check(
        "子进程调用都隐藏控制台（静态）",
        not missing and calls > 0,
        f"检查 {calls} 处" if not missing else "; ".join(missing[:5]),
    )

    leftovers = [p.relative_to(root).as_posix() for p in app_dir.rglob("*scnet*") if p.is_file()]
    rep.check("旧 SCNet 实现与缓存已移除", not leftovers, "; ".join(leftovers[:4]))

    ort_dir = root / "vendor" / "python" / "Lib" / "site-packages" / "onnxruntime"
    gpu_files = []
    for p in ort_dir.rglob("*"):
        if not p.is_file():
            continue
        n = p.name.lower()
        if n in ("directml.dll",) or (n.startswith("onnxruntime_providers_") and
                                      ("cuda" in n or "tensorrt" in n or "rocm" in n)):
            gpu_files.append(p.name)
    gpu_dists = [p.name for p in ort_dir.parent.glob("onnxruntime_gpu-*")]
    rep.check(
        "onnxruntime 为纯 CPU 版（无 CUDA/TensorRT/DirectML）",
        not gpu_files and not gpu_dists,
        "; ".join(gpu_files[:4] + gpu_dists[:2]),
    )

    if not smoke:
        return
    py = root / "vendor" / "python" / "python.exe"
    if not py.is_file():
        return
    tmp = Path(tempfile.mkdtemp(prefix="subconsole-"))
    logs = root / "logs"
    work = root / "work"
    had_logs, had_work = logs.exists(), work.exists()
    try:
        wav = tmp / "tone.wav"
        import wave
        with wave.open(str(wav), "wb") as w:
            w.setnchannels(2)
            w.setsampwidth(2)
            w.setframerate(44100)
            w.writeframes(b"\x00\x00" * 2 * 4410)
        script = textwrap.dedent(
            """\
            import subprocess, sys
            root, wav = sys.argv[1], sys.argv[2]
            sys.path.insert(0, root)
            flags = []
            _orig_run = subprocess.run
            def _run(*a, **k):
                flags.append(int(k.get("creationflags") or 0))
                return _orig_run(*a, **k)
            subprocess.run = _run
            _orig_popen = subprocess.Popen
            def _popen(*a, **k):
                flags.append(int(k.get("creationflags") or 0))
                return _orig_popen(*a, **k)
            subprocess.Popen = _popen
            from app import jobs, waveform, translator
            jobs._probe_duration(wav)
            peaks = waveform._decode_peaks(wav)
            translator._pid_listening_on(8765)
            bad = [f for f in flags if not (f & 0x08000000)]
            assert flags, "没有观察到任何子进程调用"
            assert not bad, f"存在未隐藏控制台的子进程: {bad}"
            print("console-flags-ok", len(flags), len(peaks or []))
            """
        )
        p = subprocess.run(
            [str(py), "-B", "-E", "-s", "-c", script, str(root), str(wav)],
            cwd=str(tmp), env=isolated_env(), capture_output=True, text=True,
            encoding="utf-8", errors="replace", timeout=90,
            creationflags=0x08000000,
        )
        ok = p.returncode == 0 and "console-flags-ok" in (p.stdout or "")
        tail = ((p.stdout or "") + (p.stderr or "")).strip().splitlines()
        rep.check(
            "实际调用的 ffprobe / ffmpeg 波形 / netstat 都隐藏控制台",
            ok,
            tail[-1][:120] if tail else f"rc={p.returncode}",
        )
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
        if not had_logs:
            shutil.rmtree(logs, ignore_errors=True)
        if not had_work:
            shutil.rmtree(work, ignore_errors=True)


def check_sidecars(root: Path, rep: Report, smoke: bool) -> None:
    if not smoke:
        return
    bad: list[str] = []
    for rel, args, expect in SIDECARS:
        exe = root / rel
        if not exe.is_file():
            bad.append(f"{rel} 缺失")
            continue
        rc, out = run([str(exe), *args], exe.parent, timeout=45)
        # 有些 CLI 的 --help 正常返回 1（只打印用法）；缺 DLL 是 0xC0000135 且没有输出
        ok = rc in (0, 1) and expect in out.lower()
        if not ok:
            tail = out.strip().splitlines()[-1] if out.strip() else ""
            bad.append(f"{Path(rel).name} rc={rc} {tail[:60]}")
    rep.check(
        "侧车可执行文件都能启动",
        not bad,
        "" if not bad else "; ".join(bad[:4]),
    )


def main() -> int:
    ap = argparse.ArgumentParser(description="发布目录 / 安装目录自检")
    ap.add_argument("--dir", default=str(pack.DIST), help="要检查的目录（默认 dist\\SubPlayer）")
    ap.add_argument("--version", default="", help="期望版本号（同时核对 Cargo.toml / iss）")
    ap.add_argument("--fresh", action="store_true", help="核对 exe 与 target\\release 一致（仅 dist 用）")
    ap.add_argument("--no-smoke", action="store_true", help="跳过启动侧车 / 导入后端")
    ap.add_argument(
        "--installed",
        action="store_true",
        help="检查已安装目录：允许 logs/ work/ __pycache__ 和用户下载的模型权重",
    )
    args = ap.parse_args()

    root = Path(args.dir).resolve()
    print(f"自检目录：{root}")
    rep = Report()
    if not root.is_dir():
        print(f"  [FAIL] 目录不存在：{root}")
        return 1

    check_manifest(root, rep, installed=args.installed)
    check_version(root, rep, args.version or None)
    if args.fresh:
        check_fresh(root, rep)
    check_pe_deps(root, rep)
    check_python(root, rep, smoke=not args.no_smoke)
    check_console_free(root, rep, smoke=not args.no_smoke)
    check_sidecars(root, rep, smoke=not args.no_smoke)

    failed = rep.failed
    print("-" * 60)
    print(f"自检 {len(rep.items)} 项，{len(rep.items) - len(failed)} 通过，{len(failed)} 失败")
    for name, _ok, detail in failed:
        print(f"  FAIL  {name}" + (f"  [{detail}]" if detail else ""))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
