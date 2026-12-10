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

1. 把后端拉成**无控制台、无窗口**的后台进程（`pythonw.exe` + `CREATE_NO_WINDOW`），
   不会被「顺手关掉控制台窗口」这类操作带走；
2. 它的 stdout/stderr **实时逐行**落到 logs/backend.log，每行带时间戳；
   进程退出时记录**退出码和存活时长**——以后再死，原因就写在日志里；
3. 它死了自动拉起来（带退避）。连续快速失败 3 次就停下来报错，不刷屏。

用法::

    python scripts/run_backend.py            # 前台跑（开发用，Ctrl+C 停）
    python scripts/run_backend.py --detach   # 扔到后台，自己脱离
    python scripts/run_backend.py --stop     # 停掉守护进程和后端
    python scripts/run_backend.py --status   # 看当前状态

只依赖标准库，不引新依赖。后端固定监听 127.0.0.1，不向局域网开放；
普通桌面启动无需运行本守护，Rust 播放器会按需拉起并托管后端。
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


def quiet_python() -> Path:
    """跑后台进程专用：**不带控制台**的解释器。

    为什么不能用 `Scripts\\python.exe`：uv 建的 venv 里，`python.exe` 是个
    跳板（trampoline），它自己会再 CreateProcess 一层真实解释器，而那一层
    **会新建一个控制台窗口**——即使父进程用的是 DETACHED_PROCESS。

    实测（同一个 DETACHED 参数，看子进程的 `GetConsoleWindow()`）：

    | 启动用哪个                       | 控制台窗口        |
    |----------------------------------|-------------------|
    | `.venv\\Scripts\\python.exe`       | 有（hwnd 非 0）   |
    | venv 背后的真实解释器            | 无（hwnd = 0）    |
    | `.venv\\Scripts\\pythonw.exe`      | 无（hwnd = 0）    |

    所以后台进程一律走 `pythonw.exe`：它本身就是 GUI 子系统、不分配控制台，
    同时还在 venv 里，依赖一个不少。之前那个「关掉黑窗口→后端死→守护进程
    又拉起一个新的黑窗口」的循环，根因就在这里。
    """
    if IS_WINDOWS:
        p = ROOT / ".venv" / "Scripts" / "pythonw.exe"
        if p.exists():
            return p
    return venv_python()


def data_dir() -> Path:
    """用户数据目录（和播放器的断点文件放一起）。"""
    if IS_WINDOWS:
        base = os.environ.get("APPDATA") or (Path.home() / "AppData" / "Roaming")
    else:
        base = os.environ.get("XDG_DATA_HOME") or (Path.home() / ".local" / "share")
    d = Path(base) / "SubPlayer"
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
        if sys.stdout is not None:  # pythonw 下 sys.stdout 可能是 None
            print(line, flush=True)
    except (OSError, ValueError):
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
    """把退出码翻译成人话。

    Windows 上 `Popen.returncode` 给的是**无符号** 32 位（0xC000013A →
    3221225786），而 NTSTATUS 习惯按有符号写（-1073741510）。不归一化的话
    表里永远查不到，日志就只剩一串看不懂的数字——之前「后端被杀」查不出
    原因，一半是被这个坑住的。
    """
    if IS_WINDOWS and rc >= 0x80000000:
        rc -= 0x100000000
    if rc in _EXIT_HINTS:
        return _EXIT_HINTS[rc]
    if rc < 0:
        return f"退出码 0x{rc & 0xFFFFFFFF:08X}（{rc}，被信号/系统终止）"
    return f"退出码 {rc}"


# ---------------------------------------------------------------- 小工具


def port_open(host: str, port: int, timeout: float = 0.5) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.settimeout(timeout)
        return s.connect_ex((host, port)) == 0


def pid_listening(port: int, host: str = "127.0.0.1") -> int | None:
    """谁占着这个端口（Windows 上问 netstat，不引第三方库）。

    用途：守护进程被硬杀、但 uvicorn 还活着的时候，端口仍然通，
    光看 PID 文件会以为「没在跑」，于是永远重启不了、也停不掉。
    """
    if not IS_WINDOWS:
        return None
    try:
        out = subprocess.run(
            ["netstat", "-ano", "-p", "TCP"],
            capture_output=True, text=True, errors="replace", timeout=8,
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return None
    want = f"{host}:{port}"
    for line in out.splitlines():
        parts = line.split()
        if len(parts) < 5 or parts[0].upper() != "TCP":
            continue
        # 本地地址形如 127.0.0.1:8765 / [::1]:8765
        if not parts[1].endswith(":" + str(port)):
            continue
        if not (want in parts[1] or parts[1].startswith("0.0.0.0")):
            continue
        if parts[3].upper() != "LISTENING":
            continue
        try:
            return int(parts[4])
        except ValueError:
            return None
    return None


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
            str(quiet_python()), "-m", "uvicorn", "app.main:app",
            "--host", self.host, "--port", str(self.port),
        ]
        env = dict(os.environ, PYTHONUNBUFFERED="1")
        flags = 0
        kwargs: dict = {}
        if IS_WINDOWS:
            # CREATE_NO_WINDOW：给一个**隐藏**的控制台（不是继承我们自己的），
            #   所以关掉任何窗口都带不走它；万一 quiet_python 退回跳板版
            #   python.exe，这里也能兜住它新建的那个控制台，不会冒窗。
            # CREATE_NEW_PROCESS_GROUP：自己成组，别被 Ctrl+C 误伤
            flags = 0x20000000 | 0x00000200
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

    cmd = [str(quiet_python()), str(Path(__file__).resolve()), "--watch",
           "--host", args.host, "--port", str(args.port)]
    kwargs: dict = {}
    if IS_WINDOWS:
        # CREATE_NO_WINDOW | NEW_PROCESS_GROUP：给守护进程一个隐藏控制台，
        # 双击/关窗口都不会把它带走（见 quiet_python 的实测表）
        kwargs["creationflags"] = 0x20000000 | 0x00000200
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


def cmd_stop(args: argparse.Namespace) -> int:
    pid = None
    if PID_FILE.exists():
        try:
            pid = int(PID_FILE.read_text(encoding="utf-8").strip())
        except (OSError, ValueError):
            print("PID 文件坏了，按端口找后端")
    if pid is not None:
        if pid_alive(pid):
            print(f"停掉守护进程 {pid}（连它带的后端一起）")
            kill_tree(pid)
        else:
            print(f"守护进程 {pid} 已经不在了")
    else:
        print("没有守护进程记录")
    try:
        PID_FILE.unlink()
    except OSError:
        pass

    # 守护进程被硬杀、uvicorn 还活着时会这样：PID 文件没了但端口仍然通。
    # 只按 PID 文件停就会留下一只占着端口的进程，之后既起不来也停不掉。
    if port_open(args.host, args.port):
        port_pid = pid_listening(args.port, args.host)
        if port_pid is not None and pid_alive(port_pid):
            print(f"后端还在跑（pid={port_pid}），一起停掉")
            kill_tree(port_pid)
            for _ in range(20):
                if not port_open(args.host, args.port):
                    break
                time.sleep(0.5)
        if port_open(args.host, args.port):
            print(f"端口 {args.port} 仍被占用，可能不是本项目的进程，请手动确认")
            return 1
    print(f"后端已停，{args.host}:{args.port} 已释放")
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
    open_ = port_open(args.host, args.port)
    owner = pid_listening(args.port, args.host) if open_ else None
    print(f"后端端口 {args.host}:{args.port}：{'通' + (f'（pid={owner}）' if owner else '') if open_ else '不通'}")
    if open_ and not alive:
        print("  注意：守护进程不在，但端口还通——uvicorn 成了孤儿，用 --stop 收掉")
    print(f"日志：{LOG_FILE}")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="SubPlayer 后端守护进程")
    ap.add_argument(
        "--host", default="127.0.0.1", choices=["127.0.0.1"],
        help="仅允许本机回环地址（固定为 127.0.0.1）",
    )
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
