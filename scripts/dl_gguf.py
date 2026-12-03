"""多线程分段下载 GGUF 权重（支持断点续传）。

hf-mirror 单线程只有 200-300KB/s，靠并发分段把带宽拉起来。
用法: python scripts/dl_gguf.py <url> <out> [threads]
"""
from __future__ import annotations

import concurrent.futures as cf
import json
import os
import sys
import threading
import time
import urllib.request

CHUNK = 8 * 1024 * 1024
UA = {"User-Agent": "Mozilla/5.0"}


def head_size(url: str) -> int:
    """HEAD 拿不到 Content-Length 时，用 Range: bytes=0-0 读 Content-Range。"""
    try:
        req = urllib.request.Request(url, headers=UA, method="HEAD")
        with urllib.request.urlopen(req, timeout=30) as r:
            cl = r.headers.get("Content-Length")
            if cl:
                return int(cl)
    except Exception:  # noqa: BLE001
        pass
    req = urllib.request.Request(url, headers={**UA, "Range": "bytes=0-0"})
    with urllib.request.urlopen(req, timeout=30) as r:
        cr = r.headers.get("Content-Range") or ""
        if "/" in cr:
            return int(cr.rsplit("/", 1)[1])
        cl = r.headers.get("Content-Length")
        if cl:
            return int(cl)
    raise RuntimeError("拿不到文件大小")


def fetch_range(url: str, start: int, end: int, dst: str, retries: int = 4) -> int:
    for attempt in range(retries):
        try:
            req = urllib.request.Request(url, headers={**UA, "Range": f"bytes={start}-{end}"})
            with urllib.request.urlopen(req, timeout=60) as r:
                data = r.read()
            if len(data) != end - start + 1:
                raise IOError(f"short read {len(data)} != {end - start + 1}")
            with open(dst, "wb") as f:
                f.write(data)
            return len(data)
        except Exception as e:  # noqa: BLE001
            if attempt == retries - 1:
                raise
            time.sleep(2 * (attempt + 1))
    return 0


def download(url: str, out: str, threads: int = 12) -> None:
    total = head_size(url)
    print(f"size: {total / 1e9:.2f} GB -> {out}", flush=True)
    part_dir = out + ".parts"
    os.makedirs(part_dir, exist_ok=True)
    meta_path = out + ".meta.json"
    n = (total + CHUNK - 1) // CHUNK
    if os.path.exists(meta_path):
        with open(meta_path, encoding="utf-8") as f:
            meta = json.load(f)
    else:
        meta = {"total": total, "chunk": CHUNK, "n": n, "done": []}
        with open(meta_path, "w", encoding="utf-8") as f:
            json.dump(meta, f)

    done = set(meta["done"])
    todo = [i for i in range(n) if i not in done]
    lock = threading.Lock()
    t0 = time.time()
    finished = 0

    def one(i: int) -> None:
        nonlocal finished
        start = i * CHUNK
        end = min(total - 1, start + CHUNK - 1)
        fetch_range(url, start, end, os.path.join(part_dir, f"{i:05d}.part"))
        with lock:
            done.add(i)
            finished += 1
            if finished % 8 == 0 or finished == len(todo):
                got = sum(os.path.getsize(os.path.join(part_dir, f"{j:05d}.part"))
                          for j in done if os.path.exists(os.path.join(part_dir, f"{j:05d}.part")))
                sp = got / max(0.1, time.time() - t0) / 1e6
                print(f"{got / 1e6:.0f} MB of {total / 1e6:.0f} MB  ({sp:.2f} MB/s)", flush=True)

    with cf.ThreadPoolExecutor(max_workers=threads) as pool:
        list(pool.map(one, todo))

    with open(meta_path, "w", encoding="utf-8") as f:
        json.dump({"total": total, "chunk": CHUNK, "n": n, "done": sorted(done)}, f)

    with open(out, "wb") as fo:
        for i in range(n):
            with open(os.path.join(part_dir, f"{i:05d}.part"), "rb") as fi:
                fo.write(fi.read())
    size = os.path.getsize(out)
    assert size == total, f"合并后大小不符 {size} != {total}"
    for f in os.listdir(part_dir):
        os.remove(os.path.join(part_dir, f))
    os.rmdir(part_dir)
    os.remove(meta_path)
    print(f"OK {out} {size / 1e9:.2f} GB in {(time.time() - t0) / 60:.1f} min", flush=True)


if __name__ == "__main__":
    download(sys.argv[1], sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 12)
