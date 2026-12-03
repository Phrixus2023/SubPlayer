#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""后端守护进程：让 FastAPI 服务不再「静默消失」。

为什么要有这个
--------------
以前直接用 uvicorn 起后端，进程偶尔会被外部硬杀：不是崩溃
（Windows 事件日志里查不到 Application Error 记录），stderr 里也没有
uvicorn 的 "Shutting down"。而 stdout 是块缓冲的，进程被杀时缓冲区里的
内容一起没了，所以日志里什么都看不到——这就是「后端自己退出、日志无报错」
的由来。

这个脚本做三件事：

1. 把后端拉成**无控制台、无窗口**的后台进程（DETACHED_PROCESS），
   不会被「顺手关掉控制台窗口」这类操作带走；
2. 它的 stdout/stderr **实时逐行**落到 logs/backend.log，每行带时间戳；
   进程退出时记录**退出码和存活时长**——以后再死，原因就写在日志里；
3. 它死了自动拉起来（带退避）。连续快速失败 3 次就停下来报错，不刷屏。

用法::

    python scripts/run_backend.py            # 前台跑（开发用，Ctrl+C 停）
    python scripts/run_backend.py --detach   # 扔到后台，自己脱离
    python scripts/run_backend.py --stop     # 停掉守护进程和后端
    python scripts/run_backend.py --status   # 看当前状态

只依赖标准库，不引新依赖。
"""
from __future__ import annotations

import argparse
import os
import signal
import socket
import subprocess
import sys
import threading
import time
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOG_DIR = ROOT / "logs"
LOG_FILE = LOG_DIR / "backend.log"

# 活不到这么久就死，算「快速失败」——多半是配置或端口有问题，
# 一直重启只会刷屏，所以快速失败几次就停下来报错。
FAST_FAIL_SECONDS = 20.0
MAX_FAST_FAIL = 3
RESTART_DELAY = 2.0

IS_WINDOWS = os.name == "nt"


# ---------------------------------------------------------------- 路径与日志


def venv_python() -> Path:
    """优先用项目自己的虚拟环境，别把依赖装到全局。"""
    if IS_WINDOWS:
        p = ROOT / ".venv" / "Scripts" / "python.exe"
    else:
        p = ROOT / ".venv" / "bin" / "python"
    return p if p.exists() else Path(sys.executable)


def data_dir() -> Path:
    """用户数据目录（和播放器的断点文件放一起）。"""
    if IS_WINDOWS:
        base = os.environ.get("APPDATA") or (Path.home() / "AppData" / "Roaming")
    else:
        base = os.environ.get("XDG_DATA_HOME") or (Path.home() / ".local" / "share")
    d = Path(base) / "subtrans"
    d.mkdir(parents=True, exist_ok=True)
    return d


PID_FILE = data_dir() / "backend.pid"


def stamp() -> str:
    return datetime.now().strftime("%Y-%m-%d %H:%M:%S")


def log(msg: str) -> None:
    """写一行到守护日志（追加，带时间戳），同时打到 stdout。"""
    line = f"{stamp()} [守护] {msg}"
    try:
        LOG_DIR.mkdir(parents=True, exist_ok=True)
        with LOG_FILE.open("a", encoding="utf-8") as f:
            f.write(line + "\n")
    except OSError:
        pass
    try:
        print(line, flush=True)
    except OSError:
        pass


def log_backend(line: str) -> None:
    """后端自己吐出来的一行，原样记下来。"""
    text = f"{stamp()} [后端] {line}"
    try:
        LOG_DIR.mkdir(parents=True, exist_ok=True)
        with LOG_FILE.open("a", encoding="utf-8") as f:
            f.write(text + "\n")
    except OSError:
        pass


def rotate_if_big(limit_mb: float = 8.0) -> None:
    """日志太大了就滚一份。

    uvicorn 的 access log 一行一个请求，播放器一直在轮询状态，
    一天下来能到几十 MB；不滚的话迟早把盘塞满。
    """
    try:
        if not LOG_FILE.exists():
            return
        if LOG_FILE.stat().st_size < limit_mb * 1024 * 1024:
            return
        old = LOG_FILE.with_suffix(LOG_FILE.suffix + ".1")
        if old.exists():
            old.unlink()
        LOG_FILE.replace(old)
        log(f"日志超过 {limit_mb:.0f}MB，已滚动到 {old.name}")
    except OSError as e:
        log(f"滚动日志失败：{e}")


# ---------------------------------------------------------------- 退出码解读

_EXIT_HINTS = {
    0: "正常退出",
    -1073741510: "STATUS_CONTROL_C_EXIT（被 Ctrl+C / 关闭控制台终止）",
    -1073741819: "STATUS_ACCESS_VIOLATION（访问冲突，段错误级）",
    -1073740791: "STATUS_STACK_BUFFER_OVERRUN（栈溢出）",
    1: "非零退出（被强杀或内部错误）",
}


def explain_code(rc: int) -> str:
    """把退出码翻译成人话。"""
    if rc in _EXIT_HINTS:
        return _EXIT_HINTS[rc]
    if rc < 0:
        return f"被信号 {(-rc)} 终止"
    return f"退出码 {rc}"


# ---------------------------------------------------------------- 小工具


def port_open(host: str, port: int, timeout: float = 0.5) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.settimeout(timeout)
        return s.connect_ex((host, port)) == 0


def pid_alive(pid: int) -> bool:
    if IS_WINDOWS:
        out = subprocess.run(
            ["tasklist", "/FI", f"PID eq {pid}", "/NH"],
            capture_output=True, text=True, errors="replace",
        )
        return str(pid) in out.stdout
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


def kill_tree(pid: int) -> None:
    """连同子进程一起干掉（Windows 用 taskkill /T）。"""
    try:
        if IS_WINDOWS:
            subprocess.run(
                ["taskkill", "/PID", str(pid), "/T", "/F"],
                capture_output=True, timeout=15,
                creationflags=0x08000000,
            )
        else:
            os.killpg(os.getpgid(pid), signal.SIGTERM)
    except Exception as e:  # noqa: BLE001
        log(f"杀进程 {pid} 失败：{e}")


# ---------------------------------------------------------------- 守护本体


class Backend:
    """管着一个 uvicorn 子进程：拉起、实时记日志、死了重来。"""

    def __init__(self, host: str, port: int) -> None:
        self.host = host
        self.port = port
        self.stop = False
        self.proc: subprocess.Popen | None = None

    # -- 子进程 ----------------------------------------------------
    def spawn(self) -> subprocess.Popen:
        cmd = [
            str(venv_python()), "-m", "uvicorn", "app.main:app",
            "--host", self.host, "--port", str(self.port),
        ]
        env = dict(os.environ, PYTHONUNBUFFERED="1")
        flags = 0
        kwargs: dict = {}
        if IS_WINDOWS:
            # DETACHED_PROCESS：没有控制台、不会被关窗口带走
            # CREATE_NEW_PROCESS_GROUP：自己成组，别被 Ctrl+C 误伤
            flags = 0x00000008 | 0x00000200
        else:
            kwargs["start_new_session"] = True
        return subprocess.Popen(
            cmd,
            cwd=str(ROOT),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            creationflags=flags,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
            **kwargs,
        )

    def pump(self) -> None:
        """把后端的输出逐行搬进日志。

        这里必须实时逐行：后端自己也是块缓冲的，等它退出再读，
        缓冲区早就跟着进程一起没了——那正是「日志无报错」的由来。
        """
        proc = self.proc
        if proc is None or proc.stdout is None:
            return
        for raw in proc.stdout:
            line = raw.rstrip("\r\n")
            if line:
                log_backend(line)

    # -- 主循环 ----------------------------------------------------
    def run(self) -> int:
        fast_fail = 0
        while not self.stop:
            started = time.time()
            try:
                rotate_if_big()
                self.proc = self.spawn()
            except OSError as e:
                log(f"拉不起后端：{e}")
                return 1

            log(f"后端已启动 pid={self.proc.pid}  http://{self.host}:{self.port}")
            threading.Thread(target=self.pump, daemon=True).start()

            rc = self.proc.wait()
            alive = time.time() - started
            self.proc = None

            if self.stop:
                break

            log(f"后端进程退出：{explain_code(rc)}，存活 {alive:.0f} 秒")

            if alive < FAST_FAIL_SECONDS:
                fast_fail += 1
            else:
                fast_fail = 0

            if fast_fail >= MAX_FAST_FAIL:
                log(
                    f"连续 {fast_fail} 次活不到 {FAST_FAIL_SECONDS:.0f} 秒就死，"
                    "不再自动重启。请看上面的日志找原因。"
                )
                return 1

            delay = min(RESTART_DELAY * (2 ** fast_fail), 60.0)
            log(f"{delay:.0f} 秒后重新拉起后端…")
            time.sleep(delay)

        log("守护进程结束")
        return 0

    def shutdown(self) -> None:
        self.stop = True
        proc = self.proc
        if proc is not None and proc.poll() is None:
            log(f"停掉后端 pid={proc.pid}")
            kill_tree(proc.pid)
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                pass


# ---------------------------------------------------------------- 子命令


def cmd_watch(args: argparse.Namespace) -> int:
    if port_open(args.host, args.port):
        log(f"{args.host}:{args.port} 已经有东西在跑了，先停掉它（--stop）")
        return 1

    backend = Backend(args.host, args.port)

    def on_signal(_sig, _frm):
        backend.stop = True

    for sig in (signal.SIGINT, signal.SIGTERM):
        try:
            signal.signal(sig, on_signal)
        except (ValueError, OSError):
            pass

    PID_FILE.write_text(str(os.getpid()), encoding="utf-8")
    log(f"守护进程 pid={os.getpid()}  日志：{LOG_FILE}")
    try:
        return backend.run()
    finally:
        try:
            if PID_FILE.exists() and PID_FILE.read_text(encoding="utf-8").strip() == str(os.getpid()):
                PID_FILE.unlink()
        except OSError:
            pass


def cmd_detach(args: argparse.Namespace) -> int:
    """把守护进程自己扔到后台。"""
    if port_open(args.host, args.port):
        print(f"{args.host}:{args.port} 已经在跑了，不用再起一个")
        return 0

    cmd = [str(venv_python()), str(Path(__file__).resolve()), "--watch",
           "--host", args.host, "--port", str(args.port)]
    kwargs: dict = {}
    if IS_WINDOWS:
        kwargs["creationflags"] = 0x00000008 | 0x00000200  # DETACHED | NEW_PROCESS_GROUP
    else:
        kwargs["start_new_session"] = True
    with open(os.devnull, "rb") as devnull:
        proc = subprocess.Popen(
            cmd, cwd=str(ROOT), stdin=devnull,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, **kwargs,
        )
    # 等它把端口占上
    for _ in range(60):
        if port_open(args.host, args.port):
            print(f"后端已在后台运行（守护 pid={proc.pid}）")
            print(f"日志：{LOG_FILE}")
            return 0
        time.sleep(0.5)
    print("启动超时，看 logs/backend.log")
    return 1


def cmd_stop(_args: argparse.Namespace) -> int:
    if not PID_FILE.exists():
        print("没有守护进程在跑")
        return 0
    try:
        pid = int(PID_FILE.read_text(encoding="utf-8").strip())
    except (OSError, ValueError):
        print("PID 文件坏了，删掉它就行")
        return 1
    if not pid_alive(pid):
        print(f"守护进程 {pid} 已经不在了")
        try:
            PID_FILE.unlink()
        except OSError:
            pass
        return 0
    print(f"停掉守护进程 {pid}（连它带的后端一起）")
    kill_tree(pid)
    try:
        PID_FILE.unlink()
    except OSError:
        pass
    return 0


def cmd_status(args: argparse.Namespace) -> int:
    pid = None
    if PID_FILE.exists():
        try:
            pid = int(PID_FILE.read_text(encoding="utf-8").strip())
        except (OSError, ValueError):
            pid = None
    alive = pid is not None and pid_alive(pid)
    print(f"守护进程：{'在跑 pid=' + str(pid) if alive else '没在跑'}")
    print(f"后端端口 {args.host}:{args.port}：{'通' if port_open(args.host, args.port) else '不通'}")
    print(f"日志：{LOG_FILE}")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="subtrans 后端守护进程")
    ap.add_argument("--host", default=os.environ.get("SUBT_HOST", "127.0.0.1"))
    ap.add_argument("--port", type=int, default=int(os.environ.get("SUBT_PORT", "8765")))
    g = ap.add_mutually_exclusive_group()
    g.add_argument("--watch", action="store_true", help="在前台守护（默认行为）")
    g.add_argument("--detach", action="store_true", help="把守护进程放到后台")
    g.add_argument("--stop", action="store_true", help="停掉守护进程和后端")
    g.add_argument("--status", action="store_true", help="看当前状态")
    args = ap.parse_args()

    if args.stop:
        return cmd_stop(args)
    if args.status:
        return cmd_status(args)
    if args.detach:
        return cmd_detach(args)
    return cmd_watch(args)


if __name__ == "__main__":
    sys.exit(main())
