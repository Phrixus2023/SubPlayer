import sys
import time

sys.path.insert(0, ".")
from app.asr_ext import Qwen3Asr, read_slice  # noqa: E402

wav = sys.argv[1] if len(sys.argv) > 1 else "logs/ja30.wav"
eng = Qwen3Asr()
eng.load()

for win in [(0.0, 15.0), (15.0, 30.0), (0.0, 30.0)]:
    seg = read_slice(wav, *win)
    t0 = time.time()
    text = eng.ask_segment(seg)
    print(f"窗口 {win[0]:.0f}-{win[1]:.0f}s: {time.time() - t0:.2f}s -> {text}")
