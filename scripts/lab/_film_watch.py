"""一次性验证链：重新转录影片 → 确认幻觉行已折叠/语种无混淆 → 提交翻译 → 确认零重试。

用法：.venv\\Scripts\\python.exe -X utf8 scripts\\_film_watch.py <视频路径> [源语言]
"""
import json
import re
import sys
import time
import urllib.request

BASE = "http://127.0.0.1:8790"
PATH = sys.argv[1]
LANG = sys.argv[2] if len(sys.argv) > 2 else "auto"
KANA = re.compile(r"[\u3040-\u30ff]")
ZH_HINT = re.compile(r"[你们吗这说谁为就都还吧呢了的]")
FILLER = re.compile(r"^[\s，,。．！!？?…～~、·嗯啊唔哦噢呀哎哟欸诶喔呜唉]+$")


def req(method: str, path: str, body: dict | None = None) -> dict:
    r = urllib.request.Request(
        BASE + path, method=method,
        data=json.dumps(body).encode("utf-8") if body is not None else None,
        headers={"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=60))


def poll(job_id: str, want: str, timeout: int) -> dict:
    t0 = time.time()
    last = ""
    while time.time() - t0 < timeout:
        j = req("GET", f"/api/jobs/{job_id}")
        line = f"{j['status']}|{j['progress']:.2f}|{j['stage']}"
        if line != last:
            print(f"  {line}", flush=True)
            last = line
        if j["status"] == "error":
            raise SystemExit(f"任务失败: {j['error']}")
        if j["status"] == want:
            return j
        time.sleep(8)
    raise SystemExit(f"等待 {want} 超时")


job = req("POST", "/api/local", {"path": PATH, "asr_engine": "qwen3",
                                 "language": LANG, "auto_save": True,
                                 "save_fmt": "ass"})["job_id"]
print(f"[1] 转录 job={job} language={LANG}")
j = poll(job, "transcribed", timeout=1800)

segs = j["segments"]
lens = [len(s["text"]) for s in segs]
long = [(i, len(s["text"]), s["text"][:24]) for i, s in enumerate(segs) if len(s["text"]) > 120]
no_kana = [t.strip() for t in (s["text"] for s in segs) if not KANA.search(t)]
confused = [t for t in no_kana if not FILLER.match(t) and ZH_HINT.search(t)]
filler = [t for t in no_kana if FILLER.match(t)]
print(f"  共 {len(segs)} 条 · 最长 {max(lens)} 字 · >120字长行 {len(long)} 条")
print(f"  无假名行: {len(no_kana)}（纯汉字日文 {len(no_kana) - len(confused) - len(filler)}"
      f" · 疑似中文混淆 {len(confused)} · 纯拟声 {len(filler)}）")
for i, n, t in long[:5]:
    print(f"    [{i}] {n}字: {t}...")
for t in confused[:6]:
    print(f"    混淆? {t[:40]}")
if long:
    print("  !! 仍有长行，折叠可能未生效")

print("[2] 提交翻译")
req("POST", f"/api/jobs/{job}/translate",
    {"target_lang": "zh", "auto_save": True, "save_kind": "bilingual", "save_fmt": "ass"})
j = poll(job, "done", timeout=2400)

tr_lens = [len(s.get("translation", "")) for s in j["segments"]]
empty = sum(1 for n in tr_lens if not n)
same = sum(1 for s in j["segments"] if s.get("translation") == s["text"] and len(s["text"]) >= 6)
print(f"  翻译用时 {j['elapsed_mt']}s · 空译文 {empty} 条 · 译文与原文相同≥6字 {same} 条 · 已存 {j['saved_path']}")
print("验证完成")
