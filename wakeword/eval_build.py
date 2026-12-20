"""Rust hattından (kapı + tract) geçirilecek değerlendirme sesleri üretir (ayrılmış test seti: eğitimde olmayan konuşmacılar).
Çıktılar: <klasör>/pos_eval.wav + pos_truth.json (ifade bitiş zamanları), neg_eval.wav (+ süre), e2e.wav."""
import sys, os, json, numpy as np, soundfile as sf, random
sys.path.insert(0, os.path.dirname(__file__))
from common import *
DATA = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data")
out = sys.argv[1]; os.makedirs(out, exist_ok=True)
rng = np.random.default_rng(2024); R = random.Random(5)
fl_test = list_wavs(f"{DATA}/fleurs/test") + list_wavs(f"{DATA}/fleurs/dev")
babble = [load(p) for p in R.sample(fl_test, 40)]

def write(path, chunks):
    x = np.concatenate(chunks); sf.write(path, (np.clip(x, -1, 1) * 32767).astype(np.int16), SR, subtype="PCM_16"); return len(x) / SR

# ---- pozitifler ----
if os.environ.get("POS_ONLY2"):  # ölçülü hız/perde Windows test seti (gerçekçi konuşma)
    pos = list_wavs(f"{DATA}/win/test_pos2")
else:
    pos = list_wavs(f"{DATA}/pw/test_pos") + list_wavs(f"{DATA}/win/test_pos")
cont = list_wavs(f"{DATA}/pw/test_cont") + list_wavs(f"{DATA}/win/test_cont")
R.shuffle(pos)
chunks, truth, t = [], [], 0.0
for p in pos:
    w = speed(load(p, trim=True), rng)
    lead = int(rng.uniform(1.5, 3.0) * SR)
    tail = np.zeros(int(rng.uniform(0.8, 1.5) * SR), np.float32)
    if rng.random() < 0.5:
        c = load(R.choice(cont), trim=True)[: int(rng.uniform(1.0, 3.0) * SR)]
        tail = np.concatenate([np.zeros(int(rng.uniform(0.05, 0.3) * SR), np.float32), c, tail])
    sp = np.concatenate([np.zeros(lead, np.float32), w, tail, np.zeros(int(1.0 * SR), np.float32)])
    x = augment(sp, rng, babble)
    truth.append({"file": os.path.basename(p), "end": t + (lead + len(w)) / SR})
    chunks.append(x); t += len(x) / SR
sfx = "2" if os.environ.get("POS_ONLY2") else ""
dur = write(f"{out}/pos{sfx}_eval.wav", chunks)
json.dump(truth, open(f"{out}/pos{sfx}_truth.json", "w"))
if sfx: print("poz2 klip", len(truth)); raise SystemExit
print("poz klip", len(truth), "sure_sn", dur)

# ---- negatifler: insan Türkçesi (FLEURS dev+test) + TTS negatifleri + gürültü ----
chunks = []
def gap(): return np.zeros(int(rng.uniform(0.3, 1.2) * SR), np.float32)
segs = []  # (tür, başlangıç sn, bitiş sn, dosya)
def mark(kind, name, start_chunk):
    segs.append((kind, sum(len(c) for c in chunks[:start_chunk]) / SR, sum(len(c) for c in chunks) / SR, name))
for p in fl_test:   # gerçek insan konuşması, hafif artırma
    i0 = len(chunks); x = load(p); chunks += [augment(x, rng, babble, p_noise=0.4), gap()]; mark("fleurs", os.path.basename(p), i0)
negs = list_wavs(f"{DATA}/pw/test_neg") + list_wavs(f"{DATA}/win/test_neg")
for p in negs:
    i0 = len(chunks); x = speed(load(p, trim=True), rng); chunks += [augment(np.concatenate([x, np.zeros(SR // 2, np.float32)]), rng, babble), gap()]; mark("tts", os.path.basename(p), i0)
for _ in range(240):  # gürültü/uğultu/klik (müzik yok: yerel müzik kaynağı kullanılmadı)
    n = int(rng.uniform(10, 40) * SR)
    i0 = len(chunks); chunks.append(augment(np.zeros(n, np.float32) + 1e-3, rng, None, p_noise=1.0)); mark("noise", "noise", i0)
json.dump(segs, open(f"{out}/neg_segments.json", "w"))
dur = write(f"{out}/neg_eval.wav", chunks)
open(f"{out}/neg_dur.txt", "w").write(str(dur))
print("neg sure_sn", dur, "saat", dur / 3600)
