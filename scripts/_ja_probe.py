"""JA 版 ASR 提示喂法对比：用户消息提示 / 系统消息提示 / 无提示。

目标：找出能保住标点的喂法（标点丢失会伤分句流水线）。
"""
import base64
import json
import subprocess
import sys
import tempfile
import time
import urllib.request

sys.path.insert(0, ".")

FFMPEG = r"C:\ffmpeg-master-latest-win64-gpl\bin\ffmpeg.exe"
FILM = r"E:\天川空\DSOD-028\hhd800.com@DSOD-028.mp4"
JOB = "work/566662425416/job.json"
JA_DIR = "models/qwen3-asr-ja"
PORT = 8092

WINDOWS = {"丢标点1": "あんと分かってるの", "丢标点2": "こちらこそありがとうございました", "对照": "本日はこれで失礼"}
VARIANTS = {
    "用户消息提示": ("user", "请将音频中的语音逐字转录为日语原文，不要翻译成其他语言。"),
    "系统消息提示": ("system", "Language: Japanese. Transcribe the audio verbatim in Japanese with punctuation."),
    "无提示": (None, None),
}


def healthy(port: int) -> bool:
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=2) as r:
            return b"ok" in r.read().lower()
    except Exception:
        return False


def ask(wav_b64: bytes, role: str | None, hint: str | None) -> str:
    content = [{"type": "input_audio",
                "input_audio": {"data": base64.b64encode(wav_b64).decode(), "format": "wav"}}]
    if role == "user":
        content = [{"type": "text", "text": hint}] + content
    messages = []
    if role == "system":
        messages.append({"role": "system", "content": hint})
    messages.append({"role": "user", "content": content})
    payload = {"messages": messages, "max_tokens": 512, "temperature": 0.0, "stream": False}
    r = urllib.request.Request(f"http://127.0.0.1:{PORT}/v1/chat/completions",
                               data=json.dumps(payload).encode(),
                               headers={"Content-Type": "application/json"})
    body = json.loads(urllib.request.urlopen(r, timeout=120).read())
    text = (body["choices"][0]["message"].get("content") or "").strip()
    if "<asr_text>" in text:
        text = text.split("<asr_text>", 1)[1].strip()
    return text


def main() -> None:
    from app.asr_ext import read_slice, to_wav_bytes

    data = json.load(open(JOB, encoding="utf-8"))
    ja_proc = None
    if not healthy(PORT):
        log = open("logs/probe-ja.log", "a", encoding="utf-8")
        ja_proc = subprocess.Popen(
            ["vendor/llama/llama-server.exe",
             "-m", f"{JA_DIR}/Qwen3-ASR-1.7B-JA-Q8_0.gguf",
             "--mmproj", f"{JA_DIR}/mmproj-Qwen3-ASR-1.7B-JA-Q8_0.gguf",
             "--jinja", "-ngl", "99", "-c", "4096", "-t", "4",
             "--host", "127.0.0.1", "--port", str(PORT), "--no-webui"],
            stdout=log, stderr=subprocess.STDOUT, creationflags=0x08000000)
        for _ in range(120):
            if healthy(PORT):
                break
            time.sleep(2)
        else:
            raise SystemExit("JA 侧车启动失败")

    try:
        for label, key in WINDOWS.items():
            s = next(s for s in data["segments"] if key in s["text"])
            tmp = tempfile.NamedTemporaryFile(suffix=".wav", delete=False)
            tmp.close()
            dur = s["end"] - s["start"]
            subprocess.run([FFMPEG, "-y", "-ss", str(max(0, s["start"] - 0.3)),
                            "-t", str(dur + 0.6), "-i", FILM, "-vn",
                            "-ac", "1", "-ar", "16000", "-acodec", "pcm_s16le", tmp.name],
                           capture_output=True, creationflags=0x08000000)
            wav = to_wav_bytes(read_slice(tmp.name, 0, dur + 0.6))
            print(f"[{label}] 现库: {s['text'][:40]}")
            for vname, (role, hint) in VARIANTS.items():
                out = ask(wav, role, hint)
                print(f"  {vname}: {out[:70]}")
            print()
    finally:
        if ja_proc is not None:
            subprocess.run(["taskkill", "/PID", str(ja_proc.pid), "/T", "/F"],
                           capture_output=True, creationflags=0x08000000)
            print("(JA 侧车已收掉)")


if __name__ == "__main__":
    main()
