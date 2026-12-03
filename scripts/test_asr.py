"""试探 llama.cpp server 的音频输入格式并跑一次识别。"""
import base64
import json
import sys
import time
import urllib.request

BASE = "http://127.0.0.1:8091"
wav = sys.argv[1] if len(sys.argv) > 1 else "logs/ja30.wav"
b64 = base64.b64encode(open(wav, "rb").read()).decode()

variants = {
    "input_audio": {
        "model": "asr",
        "messages": [{"role": "user", "content": [
            {"type": "input_audio", "input_audio": {"data": b64, "format": "wav"}}]}],
        "max_tokens": 256, "temperature": 0.0, "stream": False,
    },
    "audio_url": {
        "model": "asr",
        "messages": [{"role": "user", "content": [
            {"type": "audio_url", "audio_url": {"url": "data:audio/wav;base64," + b64}}]}],
        "max_tokens": 256, "temperature": 0.0, "stream": False,
    },
    "plain_prompt": {
        "model": "asr",
        "messages": [{"role": "user", "content": "请转写这段语音"}],
        "max_tokens": 256, "temperature": 0.0, "stream": False,
    },
}


def post(path: str, payload: dict, timeout: int = 180) -> tuple[int, str]:
    req = urllib.request.Request(
        BASE + path, data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, r.read().decode("utf-8", "ignore")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", "ignore")[:800]


for name, payload in variants.items():
    t0 = time.time()
    try:
        code, body = post("/v1/chat/completions", payload)
    except Exception as e:  # noqa: BLE001
        code, body = -1, f"{type(e).__name__}: {e}"
    print(f"--- {name}: HTTP {code}  {time.time() - t0:.1f}s")
    print(body[:600].replace("\n", " "))
    if code == 200:
        try:
            j = json.loads(body)
            print("CONTENT:", j["choices"][0]["message"]["content"][:500])
            break
        except Exception:  # noqa: BLE001
            pass
