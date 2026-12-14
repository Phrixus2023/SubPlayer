"""画面文字识别（OCR）。

两种入口：

- 单帧手动：播放器按「识图」抓一帧发过来（`recognize`，PNG 进、文本行出）。
- 按时间点取帧：全片识图时播放器一格一格往前问（`frame_at` + `recognize_frame`），
  这里直接从片源解码，不经过 mpv、不打断播放。

实现刻意绕开 rapidocr/opencv/paddle 那一整串依赖（装下来近 100MB），
只用项目里本来就有的 onnxruntime + numpy + av：

  det  → PP-OCRv5 mobile 检测模型，只用来算「哪里像文字」的概率图；
         行/列切分直接用投影，字幕这种横排文本足够，省掉 DB 的轮廓后处理
         （那一步要 pyclipper + shapely，而它们只为真斜框服务）。
  rec  → PP-OCRv4 japan mobile 识别模型，CTC 贪心解码，字典存在 onnx 元数据里。
         识别没有跟着换成 v5 mobile：v5 的多语种 rec 在动画日文上实测更差
         （「飛鳥ケンジ」认成「飛鳥ケンン」、「地球防衛軍基地」三个字错），
         v4 japan 是专为日文训的；v5 只保留了检测那半（误检少、速度也快）。
"""
from __future__ import annotations

import io
import logging
import os
import threading

import numpy as np

log = logging.getLogger("subplayer.ocr")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MODEL_DIR = os.path.join(ROOT, "models", "ocr")
DET_PATH = os.path.join(MODEL_DIR, "det.onnx")
REC_PATH = os.path.join(MODEL_DIR, "rec.onnx")

# 单帧识别的上限：别让一张 4K 截图把一帧卡到几百毫秒
DET_LIMIT = 736
DET_MAX_SIDE = 1600

_lock = threading.Lock()
_det = None
_rec = None
_keys: list[str] = []


def available() -> bool:
    return os.path.isfile(DET_PATH) and os.path.isfile(REC_PATH)


def _sessions():
    """懒加载；模型只读，多线程里共用一份推理会话。"""
    global _det, _rec, _keys
    with _lock:
        if _det is None:
            import onnxruntime as ort

            opts = ort.SessionOptions()
            opts.log_severity_level = 3
            opts.intra_op_num_threads = 4
            _det = ort.InferenceSession(
                DET_PATH, opts, providers=["CPUExecutionProvider"]
            )
            _rec = ort.InferenceSession(
                REC_PATH, opts, providers=["CPUExecutionProvider"]
            )
            # PaddleOCR 导出的 rec 模型把字典写进 onnx 元数据：一行一个字。
            chars = _rec.get_modelmeta().custom_metadata_map.get("character", "")
            _keys = ["blank"] + chars.split("\n") + [" "]
            log.info("OCR 模型已加载（%d 字）", len(_keys))
    return _det, _rec, _keys


def _decode_png(data: bytes) -> np.ndarray:
    """PNG → RGB ndarray。用 av（项目里本来就有）解码，不引 Pillow/OpenCV。"""
    import av

    with av.open(io.BytesIO(data)) as container:
        frame = next(container.decode(video=0))
        return frame.to_ndarray(format="rgb24")


def _resize(img: np.ndarray, width: int, height: int) -> np.ndarray:
    import av

    frame = av.VideoFrame.from_ndarray(np.ascontiguousarray(img), format="rgb24")
    return frame.reformat(width=int(width), height=int(height)).to_ndarray(
        format="rgb24"
    )


def _runs(mask: np.ndarray, min_len: int) -> list[tuple[int, int]]:
    """一维 bool 里连续 True 的段（起、止都含）。"""
    idx = np.flatnonzero(mask)
    if idx.size == 0:
        return []
    gaps = np.flatnonzero(np.diff(idx) > 1)
    starts = np.r_[idx[0], idx[gaps + 1]]
    ends = np.r_[idx[gaps], idx[-1]]
    return [
        (int(a), int(b)) for a, b in zip(starts, ends) if b - a + 1 >= min_len
    ]


def _text_boxes(img: np.ndarray, max_side: int | None = None) -> list[tuple[int, int, int, int, float]]:
    """返回原图坐标系里的文本行框：(x0, y0, x1, y1, 概率均值)，自上而下。"""
    h, w = img.shape[:2]
    ratio = 1.0
    if min(h, w) < DET_LIMIT:
        ratio = DET_LIMIT / float(min(h, w))
    side_limit = max_side or DET_MAX_SIDE
    if max(h, w) * ratio > side_limit:
        ratio = side_limit / float(max(h, w))
    rw = max(32, int(round(w * ratio / 32) * 32))
    rh = max(32, int(round(h * ratio / 32) * 32))

    small = _resize(img, rw, rh)
    x = small.astype(np.float32) / 255.0
    x = (x - 0.5) / 0.5
    x = x.transpose(2, 0, 1)[None]

    det, _, _keys_unused = _sessions()
    prob = det.run(None, {det.get_inputs()[0].name: x})[0][0, 0]

    sx = w / float(rw)
    sy = h / float(rh)
    mask = prob > 0.3

    boxes = []
    for r0, r1 in _runs(mask.max(axis=1), 3):
        band = mask[r0 : r1 + 1]
        cols = band.max(axis=0)
        # 同一行里字与字之间有空隙：间距小于一个行高的段并成一行
        gap = max(4.0, (r1 - r0) * 0.9)
        merged: list[tuple[int, int]] = []
        for c0, c1 in _runs(cols, 2):
            if merged and c0 - merged[-1][1] <= gap:
                merged[-1] = (merged[-1][0], c1)
            else:
                merged.append((c0, c1))
        for c0, c1 in merged:
            if c1 - c0 < 6:
                continue
            score = float(band[:, c0 : c1 + 1].mean())
            if score < 0.25:
                continue
            x0 = max(0, int(c0 * sx) - 2)
            y0 = max(0, int(r0 * sy) - 2)
            x1 = min(w, int((c1 + 1) * sx) + 2)
            y1 = min(h, int((r1 + 1) * sy) + 2)
            if y1 - y0 < 8 or x1 - x0 < 12:
                continue
            boxes.append((x0, y0, x1, y1, score))
    boxes.sort(key=lambda b: (b[1], b[0]))
    return boxes


def _recognize(img: np.ndarray, boxes) -> list[dict]:
    _det_unused, rec, keys = _sessions()
    lines = []
    for x0, y0, x1, y1, det_score in boxes:
        crop = img[y0:y1, x0:x1]
        ch, cw = crop.shape[:2]
        if ch < 8 or cw < 8:
            continue
        rh = 48
        rw = int(round(cw * rh / float(ch)))
        rw = max(48, min(720, rw))
        small = _resize(crop, rw, rh)

        x = small.astype(np.float32) / 255.0
        x = (x - 0.5) / 0.5
        x = x.transpose(2, 0, 1)[None]
        pred = rec.run(None, {rec.get_inputs()[0].name: x})[0][0]

        idx = pred.argmax(axis=1)
        prob = pred.max(axis=1)
        chars: list[str] = []
        confs: list[float] = []
        prev = -1
        for i, p in zip(idx.tolist(), prob.tolist()):
            if i != prev and i != 0:
                if 0 <= i < len(keys):
                    ch = keys[i]
                    if ch and ch != "blank":
                        chars.append(ch)
                        confs.append(p)
            prev = i
        text = "".join(chars).strip()
        if not text:
            continue
        conf = float(np.mean(confs)) if confs else 0.0
        # 字幕认字的置信度一般能到 0.8 以上；太低的多半是水印/噪点
        if conf < 0.5:
            continue
        lines.append(
            {
                "text": text,
                "score": round(conf, 3),
                "box": [x0, y0, x1, y1],
            }
        )
    return lines


def recognize(png: bytes, max_lines: int = 8, max_side: int | None = None) -> list[dict]:
    """一帧里能认出来的文本行，按从上到下。

    行数上限是防呆：字幕场景通常 1~2 行，多出来的多半是片头字卡/台标。
    """
    if not available():
        raise RuntimeError("OCR 模型缺失（models/ocr/det.onnx、rec.onnx）")
    img = _decode_png(png)
    return recognize_frame(img, max_lines=max_lines, max_side=max_side)


def recognize_frame(
    img: np.ndarray, max_lines: int = 8, max_side: int | None = None
) -> list[dict]:
    """已经解好的 RGB 帧 → 文本行。全片识图走这条，省掉一次 PNG 往返。"""
    if img.ndim != 3 or img.shape[0] < 16 or img.shape[1] < 16:
        return []
    boxes = _text_boxes(img, max_side=max_side)
    return _recognize(img, boxes[:max_lines])


# ---------------------------------------------------------------- 按时间点取帧
#
# 全片识图每 2 秒问一次「这一秒画面上写着什么」。每次重新 open + seek 一条 1080p
# 的片子要几十上百毫秒，还可能落在关键帧错位的地方；所以这里留一份**顺序读**的
# 句柄：时间点往后走就接着往下解码，只有往回跳才重新 seek。

_readers: dict[str, tuple] = {}
_reader_lock = threading.Lock()


def frame_at(path: str, t: float) -> np.ndarray | None:
    """解码 `path` 在 `t` 秒处的一帧（RGB）。到片尾返回 None。"""
    import av

    t = max(0.0, float(t))
    with _reader_lock:
        cur = _readers.get(path)
        if cur is None or cur[2] > t - 0.35 or cur[3]:
            cont = av.open(path)
            vs = cont.streams.video[0]
            vs.thread_type = "AUTO"
            if t > 0.0:
                cont.seek(int(t * 1e6))
            cur = (cont, vs, -1.0, False)
            _readers[path] = cur
        cont, vs, _pos, _eof = cur

        got = None
        try:
            for frame in cont.decode(vs):
                pts = float(frame.pts * vs.time_base) if frame.pts is not None else -1.0
                if pts + 1e-3 >= t:
                    got = frame
                    break
        except (EOFError, StopIteration, av.error.EOFError):
            got = None

        if got is None:
            # 到片尾了：重新开一次，下一次请求从头来
            try:
                cont.close()
            except Exception:
                pass
            _readers.pop(path, None)
            return None

        img = got.to_ndarray(format="rgb24")
        _readers[path] = (cont, vs, t, False)
        return img


def close_reader(path: str | None = None) -> None:
    """丢开缓存的解码句柄（换片、扫描结束）。"""
    with _reader_lock:
        keys = [path] if path else list(_readers)
        for k in keys:
            cur = _readers.pop(k, None)
            if cur is not None:
                try:
                    cur[0].close()
                except Exception:
                    pass

