"""Eğitim/test özellik kümelerini üretir. Kullanım: python build_features.py <split: train|test> <çıktı_klasörü>
Pozitif pencere: 16 gömmelik pencerenin sonu, ifade bitişinden 0,08–0,5 sn sonrasındaysa 1."""
import sys, os, numpy as np, random
from multiprocessing import Pool
sys.path.insert(0, os.path.dirname(__file__))
from common import *

DATA = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data")
split, outdir = sys.argv[1], sys.argv[2]
os.makedirs(outdir, exist_ok=True)
POS_WIN = (0.08, 0.5)

_BC = {}
def _babble(p):
    if p not in _BC:
        _BC[p] = load(p)
    return _BC[p]

def pool_files(name):
    return list_wavs(f"{DATA}/pw/{split}_{name}") + list_wavs(f"{DATA}/win/{split}_{name}")

def windows(E, mask_fn, stride):
    xs, ys = [], []
    for k in range(15, len(E), stride):
        y = mask_fn(k)
        if y is None: continue
        xs.append(E[k - 15:k + 1]); ys.append(y)
    return xs, ys

def task(args):
    kind, wpath, cpath, bpaths, seed = args
    rng = np.random.default_rng(seed)
    babble = [_babble(p) for p in bpaths] if bpaths else None
    if kind == "pos":
        w = speed(load(wpath, trim=True), rng)
        lead = int(rng.uniform(0.5, 1.2) * SR)
        gap = int(rng.uniform(0.05, 0.35) * SR)
        if cpath is not None and rng.random() < 0.55:
            c = load(cpath, trim=True)[: int(rng.uniform(1.0, 3.0) * SR)]
            tail = np.concatenate([np.zeros(gap, np.float32), c * rng.uniform(0.6, 1.2), np.zeros(int(0.4 * SR), np.float32)])
        else:
            tail = np.zeros(int(1.0 * SR), np.float32)
        sp = np.concatenate([np.zeros(lead, np.float32), w, tail])
        sp = np.concatenate([sp, np.zeros(max(0, int(3.2 * SR) - len(sp)), np.float32)])
        x = augment(sp, rng, babble)
        end_t = (lead + len(w)) / SR
        E = embed(x)
        def lab(k):
            d = emb_end_time(k) - end_t
            if POS_WIN[0] <= d <= POS_WIN[1]: return 1
            if d < -0.25 or d > 0.9: return 0
            return None
        xs, ys = windows(E, lab, 1)
    else:  # neg: TTS cümlesi/ifadesi ya da konuşma kırpığı
        w = speed(load(wpath, trim=True), rng)
        lead = int(rng.uniform(0.2, 0.9) * SR)
        sp = np.concatenate([np.zeros(lead, np.float32), w, np.zeros(int(rng.uniform(0.3, 1.0) * SR), np.float32)])
        sp = np.concatenate([sp, np.zeros(max(0, int(2.4 * SR) - len(sp)), np.float32)])
        x = augment(sp, rng, babble)
        E = embed(x)
        xs, ys = windows(E, lambda k: 0, 2)
    if not xs: return np.zeros((0, 16, 96), np.float16), np.zeros(0, np.int8)
    return np.stack(xs).astype(np.float16), np.array(ys, np.int8)

def noise_task(args):
    n, seed = args
    rng = np.random.default_rng(seed)
    x = augment(np.zeros(n, np.float32) + 1e-3, rng, None, p_noise=1.0)
    x = x * 10 ** (rng.uniform(-30, -10) / 20) / (np.abs(x).max() + 1e-9)
    E = embed(x); xs, ys = windows(E, lambda k: 0, 3)
    return np.stack(xs).astype(np.float16), np.array(ys, np.int8)

if __name__ == "__main__":
    rng = random.Random(1)
    fl = list_wavs(f"{DATA}/fleurs/{'train' if split == 'train' else 'dev'}")
    if split == "test": fl += list_wavs(f"{DATA}/fleurs/test")
    babble_pool = fl[:400] if split == "train" else fl[:150]
    pos, neg, cont = pool_files("pos"), pool_files("neg"), pool_files("cont")
    extra = os.environ.get("EXTRA_POS")  # ek pozitif klasörü (win/<ad>): yalnız pozitif pencereler üretilir
    if extra:
        pos = list_wavs(f"{DATA}/win/{extra}")
    mult = 2 if split == "train" else 1
    jobs = []
    sd = 0
    for rep in range(mult):
        for p in pos:
            sd += 1; jobs.append(("pos", p, rng.choice(cont + fl[:200]), rng.sample(babble_pool, 3), sd))
    for p in ([] if extra else neg + cont):
        sd += 1; jobs.append(("neg", p, None, rng.sample(babble_pool, 3), sd))
    # FLEURS konuşma kırpıkları (gerçek insan Türkçesi) — negatif
    nspeech = 0 if extra else (2500 if split == "train" else 0)
    spl = fl[:] if split == "train" else []
    for p in spl[:nspeech]:
        sd += 1; jobs.append(("neg", p, None, rng.sample(babble_pool, 3), sd))
    rng.shuffle(jobs)
    xs, ys = [], []
    with Pool(10) as pl:
        for i, (a, b) in enumerate(pl.imap_unordered(task, jobs, chunksize=16)):
            xs.append(a); ys.append(b)
            if i % 2000 == 0: print(i, len(jobs), flush=True)
        nz = [] if extra else list(pl.imap_unordered(noise_task, [(int(rng.uniform(3, 8) * SR), 10_000 + i) for i in range(1500 if split == "train" else 300)]))
    for a, b in nz: xs.append(a); ys.append(b)
    X = np.concatenate(xs); Y = np.concatenate(ys)
    print("pencere", X.shape, "pozitif", int(Y.sum()))
    tag = f"{split}_{extra}" if extra else split
    np.save(f"{outdir}/{tag}_X.npy", X); np.save(f"{outdir}/{tag}_Y.npy", Y)
