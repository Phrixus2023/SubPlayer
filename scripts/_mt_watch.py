"""用新翻译模型重翻指定任务（须已转录完成）并报告质量指标。

用法：.venv\\Scripts\\python.exe -X utf8 scripts\\_mt_watch.py <job_id>
"""
import json
import sys
import time
import urllib.request

BASE = "http://127.0.0.1:8790"
JOB = sys.argv[1]


def req(method: str, path: str, body: dict | None = None) -> dict:
    r = urllib.request.Request(
        BASE + path, method=method,
        data=json.dumps(body).encode("utf-8") if body is not None else None,
        headers={"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=60))


j = req("GET", f"/api/jobs/{JOB}")
assert j["status"] in ("transcribed", "done"), f"当前状态 {j['status']} 不能翻译"
print(f"重翻 job={JOB}（{len(j['segments'])} 条，target=zh）")

req("POST", f"/api/jobs/{JOB}/translate",
    {"target_lang": "zh", "auto_save": True, "save_kind": "bilingual", "save_fmt": "ass"})

t0 = time.time()
last = ""
while time.time() - t0 < 2400:
    j = req("GET", f"/api/jobs/{JOB}")
    line = f"{j['status']}|{j['progress']:.2f}|{j['stage']}"
    if line != last:
        print(f"  {line}", flush=True)
        last = line
    if j["status"] == "error":
        raise SystemExit(f"翻译失败: {j['error']}")
    if j["status"] == "done":
        break
    time.sleep(8)
else:
    raise SystemExit("翻译超时")

segs = j["segments"]
empty = sum(1 for s in segs if not s.get("translation", "").strip())
same = sum(1 for s in segs if s.get("translation") == s["text"] and len(s["text"]) >= 6)
tr_lens = [len(s.get("translation", "")) for s in segs]
print(f"  用时 {j['elapsed_mt']}s · 空译文 {empty} · 译文=原文(≥6字) {same} · "
      f"平均译文 {sum(tr_lens)/max(1, len(tr_lens)):.1f} 字 · 已存 {j['saved_path']}")
print("完成")
