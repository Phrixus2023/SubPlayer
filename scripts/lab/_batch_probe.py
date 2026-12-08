"""Hy-MT3 编号批量格式实测：10 条 / 20 条是否 1:1 对齐（决定 batch_size 上限）。"""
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
         "わかりました。", "本日はこれで失礼いたします。",
         "怪我しちゃうで。", "病気を頼むのは。", "今後ともよろしく頼みますよ。",
         "地方では夕方頃から雷を伴った激しい雨や暴風に見舞われる恐れがあり、気象庁は土砂災害や河川の急激な増水に警戒を呼びかけています。",
         "ちょっと気付くかもしれないから、早めに帰ってください。",
         "あんた分かってるんだからね。", "終わっちゃったんですか。",
         "いっぱいちょうだい。", "さっきいたずらよくしてくれてあんたね。",
         "ちゃんと入れて。", "恥ずかしいです。",
         "こちらこそありがとうございました。", "ill be careful next time, promise.",
         "聞こえます。", "ジョーズ。はい。うん。"]


def healthy() -> bool:
    try:
        with urllib.request.urlopen(BASE + "/health", timeout=2) as r:
            return b"ok" in r.read().lower()
    except Exception:
        return False


def ask(text: str) -> str:
    payload = {
        "messages": [{"role": "user", "content": f"{PROMPT}\n{text}"}],
        "temperature": 0.7, "top_p": 0.6, "top_k": 20, "repeat_penalty": 1.05,
        "max_tokens": 2048, "stream": False,
    }
    r = urllib.request.Request(BASE + "/v1/chat/completions",
                               data=json.dumps(payload).encode(),
                               headers={"Content-Type": "application/json"})
    body = json.loads(urllib.request.urlopen(r, timeout=180).read())
    return (body["choices"][0]["message"].get("content") or "").strip()


proc = None
if not healthy():
    proc = subprocess.Popen(
        [LLAMA, "-m", MODEL, "--jinja", "-c", "4096", "-ngl", "99", "-t", "4",
         "--parallel", "1", "-fa", "auto", "--host", "127.0.0.1", "--port", "8090",
         "--no-webui"],
        stdout=open("logs/probe-llama.log", "a", encoding="utf-8"),
        stderr=subprocess.STDOUT, creationflags=0x08000000)
    for _ in range(120):
        if healthy():
            break
        time.sleep(2)
    else:
        raise SystemExit("llama-server 启动失败")

try:
    for n in (10, 20):
        lines = LINES[:n]
        t0 = time.time()
        out = ask("\n".join(f"{i + 1}. {t}" for i, t in enumerate(lines)))
        dt = time.time() - t0
        import re
        got = re.findall(r"^\s*(\d+)\s*[.、)：:]\s*", out, re.M)
        seq_ok = [int(x) for x in got] == list(range(1, n + 1))
        print(f"== {n} 条: 耗时 {dt:.1f}s · 编号完整 {seq_ok}（收到 {len(got)}/{n}）")
        if not seq_ok:
            print(out[:400])
finally:
    if proc is not None:
        subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                       capture_output=True, creationflags=0x08000000)
        print("(测试服务已收掉)")
