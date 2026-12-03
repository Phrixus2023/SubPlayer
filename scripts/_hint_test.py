"""验证 qwen3-asr 是否接受「文字语言提示 + 音频」混合输入。

从原片抽几段被混淆成中文的窗口，对比有无日语提示时的转录结果。
"""
import base64
import json
import subprocess
import sys
import tempfile
import urllib.request

sys.path.insert(0, ".")
from app.asr_ext import read_slice, to_wav_bytes  # noqa: E402

FILM = r"E:\天川空\DSOD-028\hhd800.com@DSOD-028.mp4"
FFMPEG = r"C:\ffmpeg-master-latest-win64-gpl\bin\ffmpeg.exe"
WINDOWS = [(370.0, 372.0, "你说，你说的"), (982.5, 986.5, "就是，哎，对一个"),
           (1878.0, 1879.5, "摸着呢？"), (514.5, 518.6, "嗯，嗯，嗯，嗯，啊！")]
HINT = "请将音频中的语音逐字转录为日语原文，不要翻译成其他语言。"


def ask(samples: bytes, hint: str | None) -> str:
    b64 = base64.b64encode(samples).decode()
    content = []
    if hint:
        content.append({"type": "text", "text": hint})
    content.append({"type": "input_audio", "input_audio": {"data": b64, "format": "wav"}})
    payload = {"messages": [{"role": "user", "content": content}],
               "max_tokens": 512, "temperature": 0.0, "stream": False}
    r = urllib.request.Request("http://127.0.0.1:8091/v1/chat/completions",
                               data=json.dumps(payload).encode(),
                               headers={"Content-Type": "application/json"})
    body = json.loads(urllib.request.urlopen(r, timeout=120).read())
    return (body["choices"][0]["message"].get("content") or "").strip()


for t0, t1, old in WINDOWS:
    tmp = tempfile.NamedTemporaryFile(suffix=".wav", delete=False)
    tmp.close()
    subprocess.run([FFMPEG, "-y", "-ss", str(t0), "-t", str(t1 - t0), "-i", FILM,
                    "-vn", "-ac", "1", "-ar", "16000", "-acodec", "pcm_s16le", tmp.name],
                   capture_output=True, creationflags=0x08000000)
    samples = to_wav_bytes(read_slice(tmp.name, 0, t1 - t0))
    a = ask(samples, None)
    b = ask(samples, HINT)
    print(f"[{t0:.0f}s] 旧识别: {old}")
    print(f"  无提示: {a[:50]}")
    print(f"  有提示: {b[:50]}")
    print()
