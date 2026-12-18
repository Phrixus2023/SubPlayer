"""把发布目录铺到 dist\\SubPlayer\\，给 Inno Setup 打包用。

以前这一步是手工敲命令铺的，结果 0.7.0 出包时漏了 vendor\\ffmpeg——装到干净机器上
转录、波形、直播录制全部报「系统找不到指定的文件」。这个脚本把该带的东西写成清单，
缺一个就当场报错，不再靠记性。

运行时也不再用 venv：uv 建的 .venv 里 python.exe 是个 trampoline，靠 pyvenv.cfg 里
打包机器上的绝对路径去找基础解释器，换台电脑直接起不来。这里改成铺一份完整的
CPython（vendor\\python）再把依赖装进它的 Lib\\site-packages，路径全在包内，拷到哪都能跑。

用法（仓库根执行）：
    python scripts\\pack.py            # 增量同步（不删目标里别的东西，比如用户自己的 models\\）
    python scripts\\pack.py --mirror   # 目标目录先整个清空，适合干净出包
    python scripts\\pack.py --venv-refresh   # 重建 vendor\\python
"""

from __future__ import annotations

import argparse
import hashlib
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIST = ROOT / "dist" / "SubPlayer"

# 必须带上的东西：(源, 目标相对路径, 说明)
ITEMS = [
    (ROOT / "rust" / "player" / "target" / "release" / "subplayer.exe", "subplayer.exe", "播放器本体"),
    (ROOT / "rust" / "player" / "target" / "release" / "yaoapp.exe", "yaoapp.exe", "yaoapp 侧车"),
    (ROOT / "app", "app", "Python 后端"),
    (ROOT / "docs", "docs", "帮助文档与截图"),
    (ROOT / "vendor" / "llama", "vendor/llama", "llama.cpp 侧车"),
    (ROOT / "vendor" / "funasr", "vendor/funasr", "FunASR llama.cpp 侧车（CPU）"),
    (ROOT / "vendor" / "mpv", "vendor/mpv", "libmpv"),
    (ROOT / "vendor" / "ffmpeg", "vendor/ffmpeg", "ffmpeg / ffprobe"),
    # OCR 权重只有 25 MB，但不随包带的话新机器上的「模型」面板也下不到它——
    # 识图会直接报「OCR 模型缺失」。ASR / 翻译权重几个 GB，仍走应用内下载。
    # 音乐生成用的 audio.cpp 服务端。分发包里必须是 Vulkan 版（体积比 CUDA 版小一半，
    # 且不依赖 cublas/cufft 那几个上百 MB 的库）；backend.txt 决定运行时用哪个后端。
    (ROOT / "tools" / "audiocpp" / "dist", "tools/audiocpp/dist", "audio.cpp 服务端（Vulkan）"),
    # Cohere Transcribe 2 的推理运行时。不带的话模型下完也会报
    # 「Cohere Transcribe 缺少文件：crispasr.exe」——0.9.6 安装包就漏了它。
    (ROOT / "tools" / "crispasr" / "vulkan", "tools/crispasr/vulkan", "Cohere Transcribe 2 运行时（crispasr Vulkan）"),
    (ROOT / "models" / "ocr", "models/ocr", "PP-OCR 权重（识图必需）"),
    (ROOT / "LICENSE", "LICENSE", ""),
    (ROOT / "requirements.txt", "requirements.txt", ""),
]
# 注意：不带仓库里的 .venv。那份是开发环境，还躺着 1.3 GB 的 nvidia 运行库；
# 发布用的解释器由 stage_python() 现铺。

# 装完必须能在目标目录里找到这些文件，少一个就不算成功
REQUIRED = [
    "subplayer.exe",
    "yaoapp.exe",
    "app/main.py",
    "vendor/python/python.exe",
    "vendor/python/pythonw.exe",
    "vendor/python/Lib/site-packages/uvicorn/__init__.py",
    "vendor/python/Lib/site-packages/onnxruntime/__init__.py",
    "vendor/python/Lib/site-packages/av/__init__.py",
    "vendor/llama/llama-server.exe",
    "vendor/funasr/llama-funasr-cli.exe",
    "vendor/mpv/libmpv-2.dll",
    "vendor/ffmpeg/bin/ffmpeg.exe",
    "vendor/ffmpeg/bin/ffprobe.exe",
    "models/ocr/det.onnx",
    "models/ocr/rec.onnx",
    "tools/audiocpp/dist/audiocpp_server.exe",
    "tools/audiocpp/dist/backend.txt",
    "tools/audiocpp/dist/vulkan-1.dll",
    # portable 版 Vulkan 运行时是拆开的：主程序要配 ggml*.dll 和 model_specs 才能加载 ACE Music
    "tools/audiocpp/dist/ggml-vulkan.dll",
    "tools/audiocpp/dist/ggml.dll",
    "tools/audiocpp/dist/model_specs/ace_music.json",
    "tools/audiocpp/dist/model_specs/htdemucs_6stems.json",
    "tools/audiocpp/dist/model_specs/bs_roformer.json",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/crispasr.exe",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/crispasr.dll",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/ggml-vulkan.dll",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/ggml-cpu.dll",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/vulkan-1.dll",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/msvcp140.dll",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/vcruntime140.dll",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/vcruntime140_1.dll",
    "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan/vcomp140.dll",
    "vendor/llama/llama-server.exe",
    "vendor/llama/msvcp140.dll",
    "vendor/llama/vcruntime140.dll",
    "vendor/llama/vcruntime140_1.dll",
    "vendor/llama/vulkan-1.dll",
    "vendor/funasr/llama-funasr-cli.exe",
    "vendor/funasr/msvcp140.dll",
    "vendor/funasr/vcruntime140.dll",
    "vendor/funasr/vcruntime140_1.dll",
    "vendor/funasr/vcomp140.dll",
    "vendor/mpv/libmpv-2.dll",
    "vendor/mpv/vulkan-1.dll",
    "vulkan-1.dll",
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "concrt140.dll",
    "vendor/python/python313.dll",
    "vendor/python/msvcp140.dll",
    "vendor/python/vcruntime140.dll",
    "vendor/python/concrt140.dll",
    "vendor/python/Lib/site-packages/uvicorn/__init__.py",
    "vendor/python/Lib/site-packages/starlette/__init__.py",
    "vendor/python/Lib/site-packages/onnxruntime/__init__.py",
    "vendor/python/Lib/site-packages/av/__init__.py",
    "vendor/python/Lib/site-packages/faster_whisper/__init__.py",
    "docs/help-zh.html",
    "docs/help-en.html",
]

# 目录里这些不该带：运行产物和缓存
IGNORE = shutil.ignore_patterns("__pycache__", "*.pyc", "logs", "work")

# C++ 运行库：onnxruntime / ctranslate2 是 MSVC 编的，干净的 Win10/11 不一定带
MSVC_DLLS = ["msvcp140.dll", "msvcp140_1.dll", "msvcp140_2.dll", "concrt140.dll"]

# subplayer.exe 本身是 MSVC 目标编的，默认动态链接 vcruntime140(_1).dll。
# 干净系统（Windows 沙盒、全新装机、没装过任何 VC++ 软件的机器）里没有这几个，
# 会直接弹“缺少 vcruntime140.dll”起不来，所以必须 app-local 摆在 exe 旁边。
VC_RUNTIME_DLLS = ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "concrt140.dll"]

# 侧车（llama-server / FunASR / crispasr / libmpv）同样是 MSVC 或 Vulkan 编的。
# 只摆在 exe 根目录不够：Windows 找依赖先看「当前 exe 所在目录」，侧车在子目录里，
# 干净机器没装 VC++ 运行库 / 没有 GPU 驱动带来的 vulkan-1.dll 时，
# 它们会以 0xc0000135 直接起不来。每个目录按 PE 导入表把缺的 DLL 摆到同目录。
RUNTIME_DLL_PLACEMENTS = [
    # (目标目录相对 DIST, 需要的 DLL, 说明)
    ("", VC_RUNTIME_DLLS + ["vulkan-1.dll"], "subplayer.exe 同目录（libmpv 也在这里找 vulkan-1）"),
    ("vendor/mpv", ["vulkan-1.dll"], "libmpv-2.dll 同目录"),
    ("vendor/llama", ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll", "vulkan-1.dll"], "llama-server 侧车"),
    ("vendor/funasr", ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll", "vcomp140.dll"], "FunASR 侧车"),
    (
        "tools/crispasr/vulkan/crispasr-windows-x86_64-vulkan",
        ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll", "vcomp140.dll", "vulkan-1.dll"],
        "crispasr 运行时",
    ),
]

# 运行库 DLL 的来源：先看已经随包的 tools/audiocpp/dist（里面自带整套），
# 再退回打包机的 System32。两边都没有就报错——静默跳过正是新机起不来的根因。
DLL_SOURCE_DIRS = [ROOT / "tools" / "audiocpp" / "dist", Path("C:/Windows/System32")]


def size_of(path: Path) -> int:
    if path.is_file():
        return path.stat().st_size
    return sum(p.stat().st_size for p in path.rglob("*") if p.is_file())


def mb(n: int) -> str:
    return f"{n / 1024 / 1024:,.0f} MB"


def run(cmd: list[str]) -> None:
    print("  $", " ".join(cmd))
    subprocess.run(cmd, check=True)


def uv_exe() -> str:
    uv = shutil.which("uv") or str(Path.home() / ".local" / "bin" / "uv.exe")
    if not Path(uv).exists():
        raise SystemExit("找不到 uv，先装一个：winget install astral-sh.uv")
    return uv


def base_python() -> Path:
    """找一个 uv 托管的真解释器目录。

    不能用 `uv python find`：它会顺着当前目录的项目找到仓库里的 .venv，
    那里面是 trampoline 壳子（python.exe 只有 46 KB，靠 pyvenv.cfg 找真身），
    抄到包里换台电脑就「uv trampoline failed to spawn」。这里直接翻
    `uv python dir` 下的 cpython-3.13-*，挑带 python313.dll 的那份。
    """
    uv = uv_exe()
    pdir = Path(subprocess.check_output([uv, "python", "dir"], text=True).strip().strip('"'))
    cands = [
        p for p in pdir.glob("cpython-3.13-*")
        if (p / "python.exe").is_file() and (p / "python313.dll").is_file()
    ]
    if not cands:
        raise SystemExit(f"{pdir} 下没找到完整的 CPython 3.13（先跑 uv python install 3.13）")
    return max(cands, key=lambda p: p.stat().st_mtime)


def move_aside(path: Path, label: str) -> None:
    """把旧目录改名挪到 .tmp 下，不在打包流程里递归删除（批量删除容易被拦截）。"""
    if not path.exists():
        return
    old = ROOT / ".tmp" / f"{label}-{int(time.time())}"
    old.parent.mkdir(parents=True, exist_ok=True)
    try:
        path.rename(old)
        print(f"  {path} 已挪到 {old}（稍后可手动清理）")
    except OSError as e:
        print(f"  ! 挪走 {path} 失败（{e}），继续覆盖")


def stage_python(refresh: bool) -> Path:
    """铺一份完整、可搬家的 CPython：基础解释器 + 依赖 + C++ 运行库。"""
    dst = DIST / "vendor" / "python"
    py = dst / "python.exe"
    # pyvenv.cfg 在就说明这份是从 venv 抄来的壳子，必须重铺
    broken = (dst / "pyvenv.cfg").exists() or not (dst / "python313.dll").exists()
    if (refresh or broken) and dst.exists():
        print(f"重铺旧运行时 {dst}")
        move_aside(dst, "python-old")
    if not (py.exists() and (dst / "Lib" / "site-packages" / "uvicorn").exists()):
        uv = uv_exe()
        # 1) 基础解释器：整目录抄过来
        base = base_python()
        print(f"  基础解释器 {base}")
        shutil.copytree(
            base,
            dst,
            dirs_exist_ok=True,
            ignore=shutil.ignore_patterns("Scripts", "__pycache__", "*.pyc"),
        )
        # 2) 依赖装进缓存 venv（requirements 没变就复用），再把 site-packages 搬进自带解释器。
        #    缓存目录不递归删除，旧缓存只改名挪走——打包流程里不做批量删除。
        req_hash = hashlib.sha256((ROOT / "requirements.txt").read_bytes()).hexdigest()
        cache = ROOT / ".tmp" / "packvenv"
        stamp = cache / ".requirements.sha256"
        sp_cache = cache / "Lib" / "site-packages"
        cached = stamp.is_file() and stamp.read_text(encoding="utf-8").strip() == req_hash \
            and (sp_cache / "uvicorn").is_dir()
        if not cached:
            build = ROOT / ".tmp" / f"packvenv-build-{int(time.time())}"
            run([uv, "venv", str(build), "--python", "3.13"])
            run([uv, "pip", "install", "--python", str(build / "Scripts" / "python.exe"),
                 "-r", str(ROOT / "requirements.txt")])
            if cache.exists():
                move_aside(cache, "packvenv-old")
            cache.mkdir(parents=True, exist_ok=True)
            shutil.copytree(
                build / "Lib" / "site-packages",
                sp_cache,
                dirs_exist_ok=True,
                ignore=shutil.ignore_patterns("__pycache__", "*.pyc"),
            )
            stamp.write_text(req_hash, encoding="utf-8")
            print(f"  ! 临时 venv 留在 {build}，可手动清理")
        else:
            print(f"  复用依赖缓存 {cache}")
        sp_dst = dst / "Lib" / "site-packages"
        sp_dst.mkdir(parents=True, exist_ok=True)
        shutil.copytree(
            sp_cache,
            sp_dst,
            dirs_exist_ok=True,
            ignore=shutil.ignore_patterns("__pycache__", "*.pyc"),
        )
        # 3) MSVC 运行库放在 python.exe 旁边，DLL 搜索会先看这里
        for name in MSVC_DLLS:
            try:
                shutil.copy2(find_runtime_dll(name), dst / name)
            except SystemExit as e:
                print(f"  ! {e}")
    return py


def find_runtime_dll(name: str) -> Path:
    """找一个运行库 DLL：包内 audiocpp/dist 优先，其次打包机 System32。"""
    for d in DLL_SOURCE_DIRS:
        p = d / name
        if p.is_file():
            return p
    raise SystemExit(
        f"找不到运行库 {name}（找过：{', '.join(str(d) for d in DLL_SOURCE_DIRS)}）；"
        "它必须随包带上，否则干净机器上对应侧车起不来"
    )


def stage_vc_runtime() -> None:
    """把 VC 运行库摆到 subplayer.exe 旁边（app-local 部署）。"""
    for name in VC_RUNTIME_DLLS:
        shutil.copy2(find_runtime_dll(name), DIST / name)


def stage_sidecar_dlls() -> None:
    """给每个侧车目录补上它导入表里要的 VC 运行库 / Vulkan 加载器。"""
    for rel, names, note in RUNTIME_DLL_PLACEMENTS:
        target = DIST / rel if rel else DIST
        target.mkdir(parents=True, exist_ok=True)
        copied = 0
        for name in names:
            src = find_runtime_dll(name)
            dst = target / name
            if dst.exists() and dst.stat().st_size == src.stat().st_size:
                continue
            shutil.copy2(src, dst)
            copied += 1
        print(f"  {note:<44} +{copied} 个 DLL")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mirror", action="store_true", help="先清空目标目录再铺")
    ap.add_argument("--venv-refresh", action="store_true", help="重建 vendor\\python")
    args = ap.parse_args()

    missing_src = [str(src) for src, _dst, _in in ITEMS if not src.exists()]
    if missing_src:
        print("缺源文件，先编译/补齐再打包：")
        for m in missing_src:
            print(f"  - {m}")
        return 2

    if args.mirror and DIST.exists():
        # 不直接 rmtree 七千个文件（慢，而且会被一些环境的批量删除拦截）：
        # 整目录改名挪到 .tmp 下，再新建空目录。旧目录留给人工或系统清理，
        # 不在打包流程里删——删不掉就会把整个出包流程卡死。
        old = ROOT / ".tmp" / f"dist-old-{int(time.time())}"
        old.parent.mkdir(parents=True, exist_ok=True)
        try:
            DIST.rename(old)
            print(f"旧发布目录移到 {old}（稍后可手动清理）")
        except OSError as e:
            print(f"  ! 移走旧发布目录失败（{e}），改为直接覆盖")
    DIST.mkdir(parents=True, exist_ok=True)

    total = 0
    for src, rel, note in ITEMS:
        dst = DIST / rel
        if src.is_dir():
            shutil.copytree(src, dst, dirs_exist_ok=True, ignore=IGNORE)
        else:
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
        n = size_of(dst)
        total += n
        label = rel if not note else f"{rel}  ({note})"
        print(f"  {label:<44} {mb(n):>9}")

    stage_vc_runtime()
    n = size_of(DIST / "vcruntime140.dll") + size_of(DIST / "vcruntime140_1.dll")
    total += n
    print(f"  {'VC 运行库  (exe 同目录，干净机器必需)':<44} {mb(n):>9}")

    stage_sidecar_dlls()

    stage_python(args.venv_refresh)
    n = size_of(DIST / "vendor" / "python")
    total += n
    print(f"  {'vendor/python  (自带解释器 + 依赖 + 运行库)':<44} {mb(n):>9}")

    # 运行产物/缓存不该出现在包里
    for junk in ("logs", "work", ".venv"):
        p = DIST / junk
        if p.exists():
            print(f" 清理 {junk}\\（不该进包）")
            shutil.rmtree(p, ignore_errors=True)

    print("-" * 60)
    bad = [r for r in REQUIRED if not (DIST / r).exists()]
    if bad:
        print("打包失败，目标目录里缺这些文件：")
        for b in bad:
            print(f"  - {b}")
        return 1

    print(f"目录合计 {mb(total)}，关键文件全部就位：")
    for r in REQUIRED:
        print(f"  ok  {r}")
    print(f"\n下一步：.tools\\inno6\\ISCC.exe installer\\subplayer.iss")
    return 0


if __name__ == "__main__":
    sys.exit(main())
