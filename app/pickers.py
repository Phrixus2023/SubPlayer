"""调用系统原生文件对话框取真实路径，不做任何复制。

对话框在独立子进程里跑（tkinter 需要在主线程），避免和 uvicorn 抢线程；
返回的路径是绝对路径，后端直接用它读文件，因此和「上传」相比省掉一次拷贝。
"""
from __future__ import annotations

import json
import os
import subprocess
import sys

_MARK = "SUBTRANS_PICK="

_SCRIPT = r'''
import json, os, tkinter as tk
from tkinter import filedialog

root = tk.Tk()
root.withdraw()
root.attributes("-topmost", True)

# 测试用：设置 SUBT_PICK_AUTO_CLOSE=3 时，3 秒后自动关闭对话框
_ms = int(os.environ.get("SUBT_PICK_AUTO_CLOSE", "0") or 0)


def _auto():
    print("SUBTRANS_PICK=[]")
    os._exit(0)


if _ms:
    root.after(_ms, _auto)

try:
    files = filedialog.askopenfilenames(
        parent=root,
        title="选择视频或音频文件",
        filetypes=[
            ("视频 / 音频",
             "*.mp4 *.mkv *.avi *.mov *.flv *.wmv *.webm *.ts *.m2ts *.m4v *.mpg *.mpeg "
             "*.mp3 *.wav *.flac *.m4a *.aac *.ogg *.opus *.wma *.aiff"),
            ("所有文件", "*.*"),
        ],
    )
except Exception:
    files = ()

print("SUBTRANS_PICK=" + json.dumps(list(files), ensure_ascii=False))
root.destroy()
'''


def pick_media(timeout: int = 600) -> list[str]:
    """弹出文件选择框，返回选中的绝对路径；用户取消则返回空列表。"""
    if os.name != "nt":
        raise RuntimeError("文件对话框仅支持 Windows")
    env = dict(os.environ, PYTHONIOENCODING="utf-8")
    try:
        proc = subprocess.run(
            [sys.executable, "-c", _SCRIPT],
            capture_output=True, text=True, encoding="utf-8",
            env=env, timeout=timeout, creationflags=0x08000000,
        )
    except subprocess.TimeoutExpired:
        return []

    for line in (proc.stdout or "").splitlines():
        if line.startswith(_MARK):
            raw = json.loads(line[len(_MARK):])
            out = []
            for p in raw:
                p = os.path.normpath(p)
                if os.path.isfile(p):
                    out.append(p)
            return out
    if proc.returncode != 0:
        err = (proc.stderr or "").strip()
        raise RuntimeError(err[-300:] if err else "文件对话框进程异常退出")
    return []


if __name__ == "__main__":
    print(json.dumps(pick_media(), ensure_ascii=False, indent=2))
