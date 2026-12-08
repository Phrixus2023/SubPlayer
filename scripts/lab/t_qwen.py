import logging
import sys
import time

sys.path.insert(0, ".")
logging.basicConfig(level=logging.INFO, format="%(message)s")

from app.asr_ext import Qwen3Asr, speech_segments  # noqa: E402

wav = sys.argv[1] if len(sys.argv) > 1 else "logs/ja30.wav"
t0 = time.time()
segs = speech_segments(wav)
print(f"VAD {len(segs)} 段, 用时 {time.time() - t0:.1f}s")
print([(round(s, 1), round(e, 1)) for s, e in segs][:10])

eng = Qwen3Asr()
t0 = time.time()
out = eng.transcribe(wav, duration=None)
print(f"transcribe {time.time() - t0:.1f}s, {len(out)} 条")
for s in out[:12]:
    print(f"[{s['start']:.1f}-{s['end']:.1f}] {s['text']}")
