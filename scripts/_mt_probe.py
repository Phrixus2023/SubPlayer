"""Hy-MT3-7B 提示格式实测：编号批量 / 换行分块 / 逐条 / 带上下文，哪种能 1:1 对齐。

前置：models/hy-mt3-7b/Hy-MT3-7B-Q4_K_M.gguf 已下载。
脚本自己拉起/复用 llama-server（8090），测完自动收掉自己拉起的。
"""
import json
import subprocess
import time
import urllib.request

BASE = "http://127.0.0.1:8090"
MODEL = "models/hy-mt3-7b/Hy-MT3-7B-Q4_K_M.gguf"
LLAMA = "vendor/llama/llama-server.exe"

PROMPT = ("Translate the following text into Simplified Chinese. "
          "Note that you should only output the translated result without any additional explanation")

LINES = ["つまんないもんな。", "いや、大丈夫です。",
         "台風が近づいているし、ちょっと気付くかもしれないから、左で帰ってください。",
         "わかりました。", "本日はこれで失礼いたします。"]


def healthy() -> bool:
    try:
        with urllib.request.urlopen(BASE + "/health", timeout=2) as r:
            return b"ok" in r.read().lower()
    except Exception:
        return False


def start_server() -> subprocess.Popen | None:
    if healthy():
        return None
    flags = 0x08000000
    proc = subprocess.Popen(
        [LLAMA, "-m", MODEL, "--jinja", "-c", "4096", "-ngl", "99", "-t", "4",
         "--parallel", "1", "-fa", "auto", "--host", "127.0.0.1", "--port", "8090",
         "--no-webui"],
        stdout=open("logs/probe-llama.log", "a", encoding="utf-8"),
        stderr=subprocess.STDOUT, creationflags=flags)
    for _ in range(120):
        if healthy():
            print("llama-server ready")
            return proc
        time.sleep(2)
    raise SystemExit("llama-server 启动失败，看 logs/probe-llama.log")


def ask(text: str) -> str:
    payload = {
        "messages": [{"role": "user", "content": f"{PROMPT}\n{text}"}],
        "temperature": 0.7, "top_p": 0.6, "top_k": 20, "repeat_penalty": 1.05,
        "max_tokens": 1024, "stream": False,
    }
    r = urllib.request.Request(BASE + "/v1/chat/completions",
                               data=json.dumps(payload).encode(),
                               headers={"Content-Type": "application/json"})
    body = json.loads(urllib.request.urlopen(r, timeout=180).read())
    return (body["choices"][0]["message"].get("content") or "").strip()


def numbered(lines: list[str]) -> str:
    return "\n".join(f"{i + 1}. {t}" for i, t in enumerate(lines))


proc = start_server()
try:
    print("== A. 逐条 ==")
    for t in LINES[:3]:
        print(f"  原: {t}")
        print(f"  译: {ask(t)}")

    print("\n== B. 编号批量（看编号是否 1:1） ==")
    out = ask(numbered(LINES))
    print(out)
    got = sum(1 for l in out.splitlines() if l.strip()[:2].rstrip('.、').isdigit())

    print("\n== C. 换行分块（看行数是否 1:1） ==")
    out = ask("\n".join(LINES))
    rows = [l for l in out.splitlines() if l.strip()]
    print(out)
    print(f"  输入 {len(LINES)} 行 -> 输出 {len(rows)} 行")

    print("\n== D. 带上文前缀的编号批量 ==")
    ctx = "上文（已翻译，仅供参考，不要输出）：· わかりました。 → 我知道了。"
    out = ask(f"{ctx}\n\n{numbered(LINES)}")
    print(out)
finally:
    if proc is not None:
        subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                       capture_output=True, creationflags=0x08000000)
        print("\n(测试服务已收掉)")
