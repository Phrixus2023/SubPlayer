"""ASR A/B：原版 Qwen3-ASR-1.7B vs 日语优化版（minimalcorp JA 微调）。

对影片里已知的怪行/混淆行 + 正常对照行，同一窗口两版各识别一次对比。

前置：
- 8091 = 原版侧车（app.asr_ext.Qwen3Asr.load()）
- 8092 = JA 版侧车（本脚本用 models/qwen3-asr-ja/ 手动拉起）
- 抽音轨需要源片在 E 盘路径可用

用法：.venv\\Scripts\\python.exe -X utf8 scripts\\_asr_ab.py
"""
import base64
import json
import re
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
HINT = "请将音频中的语音逐字转录为日语原文，不要翻译成其他语言。"

# 已知问题行（从上一轮验证挑出）+ 正常对照
PICK = {
    "怪行": ["病気を頼むのは", "あんと分かってるの", "地方では夕方頃から"],
    "混淆": ["就是，哎，对。", "这样呢？", "不见了。", "哦，是的。", "嗯，可爱呢。"],
    "对照": ["いやいや、こちらこそ", "本日はこれで失礼", "今後ともよろしく"],
}


def req_json(url: str, payload: dict, timeout: int = 120) -> dict:
    r = urllib.request.Request(url, data=json.dumps(payload).encode(),
                               headers={"Content-Type": "application/json"})
    return json.loads(urllib.request.urlopen(r, timeout=timeout).read())


def healthy(port: int) -> bool:
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=2) as r:
            return b"ok" in r.read().lower()
    except Exception:
        return False


def ask(port: int, wav_b64: bytes) -> str:
    payload = {
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": HINT},
            {"type": "input_audio", "input_audio": {"data": base64.b64encode(wav_b64).decode(), "format": "wav"}}]}],
        "max_tokens": 512, "temperature": 0.0, "stream": False,
    }
    return (req_json(f"http://127.0.0.1:{port}/v1/chat/completions", payload)
            ["choices"][0]["message"].get("content") or "").strip()


def main() -> None:
    from app.asr_ext import read_slice, to_wav_bytes

    data = json.load(open(JOB, encoding="utf-8"))
    segs = data["segments"]

    # 选出要测的窗口
    picks = []
    for cat, keys in PICK.items():
        for key in keys:
            for s in segs:
                if key in s["text"]:
                    picks.append((cat, s))
                    break

    # 拉起 JA 侧车（8092）
    ja_proc = None
    if not healthy(8092):
        log = open("logs/probe-ja.log", "a", encoding="utf-8")
        flags = 0x08000000
        ja_proc = subprocess.Popen(
            ["vendor/llama/llama-server.exe",
             "-m", f"{JA_DIR}/Qwen3-ASR-1.7B-JA-Q8_0.gguf",
             "--mmproj", f"{JA_DIR}/mmproj-Qwen3-ASR-1.7B-JA-Q8_0.gguf",
             "--jinja", "-ngl", "99", "-c", "4096", "-t", "4",
             "--host", "127.0.0.1", "--port", "8092", "--no-webui"],
            stdout=log, stderr=subprocess.STDOUT, creationflags=flags)
        for _ in range(120):
            if healthy(8092):
                break
            time.sleep(2)
        else:
            raise SystemExit("JA 侧车启动失败，看 logs/probe-ja.log")
    print("两个侧车就绪（8091 原版 / 8092 JA 版）\n")

    try:
        for cat, s in picks:
            tmp = tempfile.NamedTemporaryFile(suffix=".wav", delete=False)
            tmp.close()
            dur = s["end"] - s["start"]
            subprocess.run([FFMPEG, "-y", "-ss", str(max(0, s["start"] - 0.3)),
                            "-t", str(dur + 0.6), "-i", FILM, "-vn",
                            "-ac", "1", "-ar", "16000", "-acodec", "pcm_s16le", tmp.name],
                           capture_output=True, creationflags=0x08000000)
            wav = to_wav_bytes(read_slice(tmp.name, 0, dur + 0.6))
            a = ask(8091, wav)
            b = ask(8092, wav)
            print(f"[{cat}] 现: {s['text'][:44]}")
            print(f"  原版: {a[:60]}")
            print(f"  JA版: {b[:60]}")
            print()
    finally:
        if ja_proc is not None:
            subprocess.run(["taskkill", "/PID", str(ja_proc.pid), "/T", "/F"],
                           capture_output=True, creationflags=0x08000000)
            print("(JA 侧车已收掉；原版侧车 8091 保留)")


if __name__ == "__main__":
    main()
