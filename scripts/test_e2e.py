"""端到端冒烟测试：起服务 → ①qwen3 转录（验证自动卸载）→ ②翻译（验证自动卸载）→ 导出/保存
→ whisper 转录回归。

用法：先起服务  .venv\\Scripts\\python.exe -m uvicorn app.main:app --host 127.0.0.1 --port 8790
再跑    .venv\\Scripts\\python.exe scripts\\test_e2e.py
"""
from __future__ import annotations

import json
import os
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BASE = "http://127.0.0.1:8790"
WAV = str(ROOT / "logs" / "ja30.wav")


def req(method: str, path: str, body: dict | None = None, timeout: int = 60):
    r = urllib.request.Request(BASE + path, method=method,
                               data=json.dumps(body).encode() if body is not None else None,
                               headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(r, timeout=timeout) as resp:
        ctype = resp.headers.get("content-type", "")
        if "json" in ctype:
            return json.loads(resp.read())
        return resp.read()


def wait_server(seconds: int = 30) -> None:
    # 两个模型服务都没起时，/api/status 的健康检查会吃 ~7s（拒连在本机有延迟）
    for _ in range(seconds):
        try:
            req("GET", "/api/status", timeout=15)
            return
        except Exception:
            time.sleep(1)
    raise RuntimeError("服务未就绪")


def poll_job(job_id: str, want_status: str, timeout: int = 420) -> dict:
    t0 = time.time()
    last = ""
    while time.time() - t0 < timeout:
        j = req("GET", f"/api/jobs/{job_id}")
        line = f"{j['status']} {j['progress'] * 100:.0f}% {j['stage']}"
        if line != last:
            print(f"    {line}")
            last = line
        if j["status"] == "error":
            raise RuntimeError(f"任务失败: {j['error']}")
        if j["status"] == want_status:
            return j
        time.sleep(2)
    raise RuntimeError(f"等待 {want_status} 超时")


def poll_any(job_id: str, statuses: set, timeout: int = 420) -> dict:
    t0 = time.time()
    while time.time() - t0 < timeout:
        j = req("GET", f"/api/jobs/{job_id}")
        if j["status"] in statuses:
            return j
        time.sleep(2)
    raise RuntimeError(f"等待 {statuses} 超时")


def check_unloaded(label: str, cond: bool) -> None:
    if not cond:
        raise AssertionError(f"{label}: 模型未卸载")
    print(f"    ✓ {label} 已卸载")


def main() -> None:
    wait_server()
    st = req("GET", "/api/status")
    engines = {e["key"]: e["available"] for e in st["engines"]}
    print(f"引擎: {engines}")
    assert engines.get("qwen3"), "qwen3-asr 模型文件缺失"

    # ---- ① qwen3 转录 ----
    print("[1] qwen3 转录")
    r = req("POST", "/api/local", {"path": WAV, "asr_engine": "qwen3",
                                   "auto_save": True, "save_fmt": "ass"})
    job = poll_job(r["job_id"], "transcribed")
    assert job["segments"], "转录结果为空"
    assert job["saved_path"] and os.path.exists(job["saved_path"]), "原文未自动保存"
    print(f"    ✓ {len(job['segments'])} 条 · 转录用时 {job['elapsed']}s · 原文已存 {job['saved_path']}")
    check_unloaded("Qwen3-ASR", req("GET", "/api/status")["asr"]["loaded"] is False)

    # ---- ② 翻译 ----
    print("[2] 提交翻译")
    segs = [{"start": s["start"], "end": s["end"], "text": s["text"], "translation": ""}
            for s in job["segments"]]
    req("POST", f"/api/jobs/{job['id']}/translate",
        {"target_lang": "zh", "segments": segs, "auto_save": True,
         "save_kind": "bilingual", "save_fmt": "ass"})
    job = poll_job(job["id"], "done")
    assert all(s.get("translation") for s in job["segments"]), "存在空译文"
    assert job["saved_path"] and os.path.exists(job["saved_path"]), "双语字幕未自动保存"
    print(f"    ✓ 翻译用时 {job['elapsed_mt']}s · 双语已存 {job['saved_path']}")
    print(f"    示例: {job['segments'][0]['text']!r} -> {job['segments'][0]['translation']!r}")
    check_unloaded("Qwen3-4B", req("GET", "/api/status")["translate_ready"] is False)

    # ---- 导出 / 保存 ----
    print("[3] 导出与保存")
    content = req("POST", f"/api/jobs/{job['id']}/export",
                  {"kind": "bilingual", "fmt": "srt", "segments": segs})
    assert "Dialogue" not in content.decode("utf-8-sig") and "-->" in content.decode("utf-8-sig")
    saved = req("POST", f"/api/jobs/{job['id']}/save",
                {"kind": "bilingual", "fmt": "ass", "segments": segs})
    assert os.path.exists(saved["path"])
    print(f"    ✓ 导出 SRT / 保存 {saved['path']}")

    # ---- whisper 回归 ----
    print("[4] whisper 转录回归")
    r = req("POST", "/api/local", {"path": WAV, "asr_engine": "whisper", "auto_save": False})
    job2 = poll_job(r["job_id"], "transcribed")
    assert job2["segments"], "whisper 转录结果为空"
    print(f"    ✓ {len(job2['segments'])} 条 · 设备 {job2['device']} · 用时 {job2['elapsed']}s")

    # ---- 取消 → 断点 → 续跑 ----
    print("[5] 取消与断点续跑（10 分钟音频）")
    wav2 = str(ROOT / "logs" / "ja10min.wav")
    r = req("POST", "/api/local", {"path": wav2, "asr_engine": "qwen3", "auto_save": False})
    cid = r["job_id"]
    # 轮询检查点文件：一旦有已识别段落立刻取消（此时余下窗口足够多，必然赶得上）
    ckpt_path = ROOT / "work" / cid / "job.json"
    deadline = time.time() + 180
    while time.time() < deadline:
        if ckpt_path.exists():
            try:
                ck = json.loads(ckpt_path.read_text(encoding="utf-8"))
                if ck.get("offset", 0) > 0:
                    break
            except Exception:
                pass
        time.sleep(0.5)
    else:
        raise RuntimeError("等检查点超时，识别可能没跑起来")
    req("POST", f"/api/jobs/{cid}/cancel")
    cj = poll_any(cid, {"cancelled"}, timeout=120)
    assert cj["resumable"], "取消后的转录任务应可续跑"
    partial = len(cj["segments"])
    ckpt = json.loads(ckpt_path.read_text(encoding="utf-8"))
    assert ckpt["offset"] > 0 and partial > 0, f"检查点为空 offset={ckpt['offset']} n={partial}"
    print(f"    ✓ 已取消于 {ckpt['offset']:.1f}s，断点 {partial} 条")
    req("POST", f"/api/jobs/{cid}/resume")
    rj = poll_job(cid, "transcribed", timeout=420)
    assert len(rj["segments"]) > partial, "续跑后段落没有增加"
    ends = [s["end"] for s in rj["segments"]]
    assert ends == sorted(ends), "续跑后时间轴乱序"
    print(f"    ✓ 续跑完成 {len(rj['segments'])} 条 · 用时 {rj['elapsed']}s")
    check_unloaded("Qwen3-ASR", req("GET", "/api/status")["asr"]["loaded"] is False)

    print("\n端到端测试全部通过")


def verify_persist() -> None:
    """服务重启后调用：验证历史从 work/*/job.json 恢复。"""
    wait_server()
    jobs = req("GET", "/api/jobs")
    assert jobs, "重启后任务列表为空，持久化失效"
    done = [j for j in jobs if j["status"] == "done"]
    assert done, f"重启后找不到 done 任务: {[j['status'] for j in jobs]}"
    detail = req("GET", f"/api/jobs/{done[0]['id']}")
    assert detail["segments"], "done 任务重启后段落丢失"
    print(f"持久化校验通过：{len(jobs)} 个任务在重启后恢复，"
          f"done 任务含 {len(detail['segments'])} 条字幕")


if __name__ == "__main__":
    try:
        if len(sys.argv) > 1 and sys.argv[1] == "verify":
            verify_persist()
        else:
            main()
    except urllib.error.HTTPError as e:
        print(f"HTTP {e.code}: {e.read().decode('utf-8', 'ignore')[:300]}")
        sys.exit(1)


if __name__ == "__main__":
    try:
        main()
    except urllib.error.HTTPError as e:
        print(f"HTTP {e.code}: {e.read().decode('utf-8', 'ignore')[:300]}")
        sys.exit(1)
