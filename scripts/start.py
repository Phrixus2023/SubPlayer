"""一键启动：拉起本地服务并打开浏览器。"""
from __future__ import annotations

import os
import socket
import subprocess
import sys
import time
import webbrowser

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
VENV_PY = os.path.join(ROOT, ".venv", "Scripts", "python.exe")
PORT = int(os.environ.get("SUBT_PORT", "8765"))
HOST = "127.0.0.1"


def port_open(host: str, port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.settimeout(0.5)
        return s.connect_ex((host, port)) == 0


def main():
    os.chdir(ROOT)
    os.makedirs(os.path.join(ROOT, "logs"), exist_ok=True)

    if port_open(HOST, PORT):
        print(f"服务已在运行: http://{HOST}:{PORT}")
        webbrowser.open(f"http://{HOST}:{PORT}")
        return

    py = VENV_PY if os.path.exists(VENV_PY) else sys.executable
    log_path = os.path.join(ROOT, "logs", "server.log")
    logf = open(log_path, "a", encoding="utf-8")
    flags = 0x08000000 if os.name == "nt" else 0

    proc = subprocess.Popen(
        [py, "-m", "uvicorn", "app.main:app", "--host", HOST, "--port", str(PORT)],
        stdout=logf, stderr=subprocess.STDOUT, cwd=ROOT, creationflags=flags,
    )
    print("启动中，等待服务就绪…")
    for _ in range(60):
        if port_open(HOST, PORT):
            break
        if proc.poll() is not None:
            print("启动失败，详见 logs/server.log")
            return
        time.sleep(0.5)
    else:
        print("启动超时，详见 logs/server.log")
        return

    url = f"http://{HOST}:{PORT}"
    print(f"已启动: {url}")
    print("识别模型在第一次任务时加载（约 8 秒）；识别占用显卡，翻译时会自动切回。")
    webbrowser.open(url)
    print("按 Ctrl+C 可关闭服务")
    try:
        while proc.poll() is None:
            time.sleep(1)
    except KeyboardInterrupt:
        proc.terminate()


if __name__ == "__main__":
    main()
