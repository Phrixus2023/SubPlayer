"""工作台联动端到端验收用的临时台架。

起一个真的后端（uvicorn），再模拟「转录在流式出字幕」：
字幕一条条多出来 → 译文后补上 → 状态从 running 变 transcribed。
用来验证 Rust 播放器能不能：
  ① 拉后端的 /api/media/{id} 播视频
  ② 轮询 /api/jobs/{id}/subtitles.ass，字幕新了就热重载
  ③ 顶栏显示工作台状态

用法： .venv\\Scripts\\python.exe scripts\\_wb_e2e.py
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

JOB_ID = "wbtest000001"
PORT = int(os.environ.get("WB_PORT", "8790"))

# 视频：真实素材剪出来的 60 秒短片（不动用户原文件）
CLIP = ROOT / "work" / JOB_ID / "clip.mp4"

# 模拟转录产出的字幕（原文 + 译文）
STAGE1 = [
    {"start": 2.0, "end": 6.5, "text": "You know what, I never thought of it that way.",
     "translation": "你知道吗，我以前从没这么想过。"},
    {"start": 7.0, "end": 12.0, "text": "Maybe that is exactly why it worked.",
     "translation": "也许正因为如此它才奏效。"},
]
STAGE2 = [
    {"start": 13.0, "end": 18.0, "text": "Give it a few minutes, it will settle down.",
     "translation": "给它几分钟，它会安定下来的。"},
    {"start": 19.0, "end": 24.0, "text": "That is not what happened last time.",
     "translation": "上次不是这样的。"},
]


def find_ffmpeg() -> str:
    """找 ffmpeg（不 import app.jobs——那会提前触发任务恢复）。"""
    exe = os.environ.get("FFMPEG_BIN") or shutil.which("ffmpeg")
    if exe:
        return exe
    for p in (r"C:\ffmpeg-master-latest-win64-gpl\bin\ffmpeg.exe",
              r"C:\ffmpeg\bin\ffmpeg.exe"):
        if os.path.exists(p):
            return p
    return "ffmpeg"


def make_clip(dst: Path) -> None:
    """没有测试短片就剪一段出来（不动用户的原文件）。"""
    if dst.exists():
        return
    src = Path(os.environ.get("WB_SOURCE", r"D:\迅雷下载\EKDV-826\EKDV-826.mp4"))
    if not src.exists():
        print(f"[台架] 找不到源片 {src}，用 WB_SOURCE 指一个")
        return
    dst.parent.mkdir(parents=True, exist_ok=True)
    cmd = [find_ffmpeg(), "-y", "-ss", "0", "-t", "60", "-i", str(src),
           "-c:v", "libx264", "-preset", "veryfast", "-crf", "30",
           "-c:a", "aac", "-b:a", "64k", str(dst)]
    print(f"[台架] 剪测试短片 -> {dst}", flush=True)
    subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                   check=False)


def write_job(job_dir: Path, segments: list[dict], status: str, stage: str) -> None:
    """写一份 job.json：服务启动时靠它恢复任务。"""
    job_dir.mkdir(parents=True, exist_ok=True)
    data = {
        "id": JOB_ID,
        "source_name": "EKDV-826-60s.mp4",
        "source_path": str(CLIP),
        "status": status,
        "stage": stage,
        "phase": "transcribe",
        "created": time.time(),
        "duration": 60.0,
        "segments": segments,
    }
    (job_dir / "job.json").write_text(
        json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")


def main() -> None:
    job_dir = ROOT / "work" / JOB_ID
    job_dir.mkdir(parents=True, exist_ok=True)
    make_clip(CLIP)

    # 先落一份「只有前两条字幕」的 job.json，服务启动就能恢复
    # （注意：app.jobs 一 import 就会 load_persisted_jobs，所以必须先写文件再 import）
    write_job(job_dir, STAGE1, "transcribed", "等待验收")

    from app import jobs as jobs_mod

    # 起 uvicorn
    import uvicorn
    cfg = uvicorn.Config("app.main:app", host="127.0.0.1", port=PORT,
                          log_level="warning")
    server = uvicorn.Server(cfg)
    t = threading.Thread(target=server.run, daemon=True)
    t.start()
    time.sleep(3.0)
    print(f"[台架] 服务已起 http://127.0.0.1:{PORT}  任务 {JOB_ID}", flush=True)

    # ---- 模拟流式转录：字幕一条条多出来 ----
    job = jobs_mod.get_job(JOB_ID)
    if job is None:
        print("[台架] 任务没恢复出来，检查 job.json", flush=True)
        return
    job.status = "running"
    job.stage = "转录中"
    print("[台架] 阶段 1：转录中（2 句）", flush=True)
    time.sleep(8)

    job.segments = STAGE1 + STAGE2
    job.stage = "转录中"
    jobs_mod.persist_meta(job)
    print("[台架] 阶段 2：字幕涨到 4 句", flush=True)
    time.sleep(8)

    # ---- 阶段 3：译文补上 ----
    for s in job.segments:
        s["translation"] = s.get("translation", "") + "（改）"
    jobs_mod.persist_meta(job)
    print("[台架] 阶段 3：译文更新（内容变了，ETag 也变）", flush=True)
    time.sleep(10)

    # ---- 阶段 4：偏移改一下，时间轴整体挪 2 秒 ----
    job.sub_offset = 2.0
    jobs_mod.persist_meta(job)
    print("[台架] 阶段 4：偏移 +2.0s", flush=True)
    time.sleep(10)

    job.status = "transcribed"
    job.stage = "转录完成"
    jobs_mod.persist_meta(job)
    print("[台架] 阶段 5：转录完成", flush=True)

    # 服务一直留着，方便手动看
    while True:
        time.sleep(5)


if __name__ == "__main__":
    main()
