"""启动 Rust 桌面播放器；本机 Python 后端由播放器按需托管。"""
from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PLAYER_DIR = ROOT / "rust" / "player"
PLAYER_NAME = "subtrans-player.exe"


def find_player() -> Path | None:
    """优先 release，其次 debug。"""
    for profile in ("release", "debug"):
        exe = PLAYER_DIR / "target" / profile / PLAYER_NAME
        if exe.is_file():
            return exe
    return None


def player_arguments(args: list[str]) -> list[str]:
    """保留所有播放器参数，并兼容旧的 SUBT_PORT 设置。"""
    forwarded = list(args)
    port = os.environ.get("SUBT_PORT")
    if port and "--workbench-url" not in forwarded:
        try:
            port_num = int(port)
            if not 1 <= port_num <= 65535:
                raise ValueError
        except ValueError:
            raise SystemExit(f"SUBT_PORT 不是有效端口：{port!r}")
        forwarded.extend(["--workbench-url", f"127.0.0.1:{port_num}"])
    return forwarded


def main(argv: list[str] | None = None) -> int:
    os.chdir(ROOT)
    args = player_arguments(list(sys.argv[1:] if argv is None else argv))
    exe = find_player()
    if exe is None:
        print(
            "未找到 Rust 播放器 subtrans-player.exe。\n"
            "已检查：\n"
            f"  {PLAYER_DIR / 'target' / 'release' / PLAYER_NAME}\n"
            f"  {PLAYER_DIR / 'target' / 'debug' / PLAYER_NAME}\n\n"
            "请先在 rust/player 目录构建：\n"
            f"  cd {PLAYER_DIR}\n"
            "  cargo build --release --bin subtrans-player\n\n"
            "也可以使用调试构建：cargo build --bin subtrans-player。\n"
            "本启动器不会安装 npm、启动 Electron 或打开浏览器。",
            file=sys.stderr,
        )
        return 1

    try:
        proc = subprocess.Popen([str(exe), *args], cwd=ROOT)
    except OSError as exc:
        print(f"启动播放器失败：{exc}", file=sys.stderr)
        return 1

    try:
        return proc.wait()
    except KeyboardInterrupt:
        # 控制台 Ctrl+C 通常也会送达播放器；先让它正常收尾并关闭托管的后端。
        try:
            return proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.terminate()
            try:
                return proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                return 130


if __name__ == "__main__":
    raise SystemExit(main())
