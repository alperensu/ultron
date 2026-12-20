"""Ortak: ses okuma, artırma (gürültü/yankı/hız), openWakeWord özellik çıkarımı (onnxruntime)."""
import os, glob, random
import numpy as np, soundfile as sf, scipy.signal as ss, onnxruntime as ort

SR = 16000
WW_DIR = os.environ.get("WW_DIR", os.path.join(os.path.expanduser("~"), "ww"))  # çalışma klasörü (venv, modeller, veri)
MODELS = os.environ.get("OWW_MODELS", os.path.join(WW_DIR, "venv", "Lib", "site-packages", "openwakeword", "resources", "models").replace("\\", "/"))
_sess = {}

def sessions():
    if not _sess:
        o = ort.SessionOptions(); o.intra_op_num_threads = 1; o.inter_op_num_threads = 1
        _sess["mel"] = ort.InferenceSession(f"{MODELS}/melspectrogram.onnx", o, providers=["CPUExecutionProvider"])
        _sess["emb"] = ort.InferenceSession(f"{MODELS}/embedding_model.onnx", o, providers=["CPUExecutionProvider"])
    return _sess

def load(path, trim=False):
    a, r = sf.read(path, dtype="float32")
    if a.ndim > 1: a = a.mean(1)
    if r != SR:
        g = np.gcd(int(r), SR); a = ss.resample_poly(a, SR // g, int(r) // g).astype(np.float32)
    if trim:
        idx = np.where(np.abs(a) > 0.01 * max(np.abs(a).max(), 1e-6))[0]
        if len(idx): a = a[max(0, idx[0] - 800): idx[-1] + 800]
    return a

def embed(x):
    """x: float32 [-1,1] mono 16k -> (N,96) embedding dizisi (oww AudioFeatures ile aynı: 76 çerçeve pencere, adım 8)."""
    s = sessions()
    pcm = np.clip(x, -1, 1) * 32767.0
    pcm = np.round(pcm).astype(np.float32)
    mel = s["mel"].run(None, {"input": pcm[None]})[0]
    mel = np.squeeze(mel).astype(np.float32) / 10.0 + 2.0
    if mel.shape[0] < 76: return np.zeros((0, 96), np.float32)
    wins = np.stack([mel[i:i + 76] for i in range(0, mel.shape[0] - 75, 8)])[..., None]
    out = []
    for i in range(0, len(wins), 64):
        out.append(s["emb"].run(None, {"input_1": wins[i:i + 64]})[0].reshape(-1, 96))
    return np.concatenate(out).astype(np.float32)

def emb_end_time(k):
    """k. gömmenin kapsadığı son örneğin saniye cinsinden zamanı (yaklaşık)."""
    return ((8 * k + 75) * 160 + 400) / SR

# ---- artırma ----
def rms(x): return float(np.sqrt(np.mean(x ** 2) + 1e-12))

def colored_noise(n, rng):
    kind = rng.choice(["white", "pink", "brown", "hum", "click", "band"])
    w = rng.standard_normal(n).astype(np.float32)
    if kind == "white": return w
    if kind == "pink":
        b, a = [0.049922035, -0.095993537, 0.050612699, -0.004408786], [1, -2.494956002, 2.017265875, -0.522189400]
        return ss.lfilter(b, a, w).astype(np.float32)
    if kind == "brown": return np.cumsum(w).astype(np.float32) * 0.02
    if kind == "hum":
        t = np.arange(n) / SR; f = rng.choice([50.0, 100.0, 60.0])
        return (np.sin(2 * np.pi * f * t) + 0.5 * np.sin(2 * np.pi * 2 * f * t) + 0.1 * w).astype(np.float32)
    if kind == "click":
        x = np.zeros(n, np.float32)
        for _ in range(int(rng.integers(3, 30))):
            p = int(rng.integers(0, max(1, n - 400))); x[p:p + 200] += (rng.standard_normal(200) * np.exp(-np.arange(200) / 30)).astype(np.float32)
        return x + 0.02 * w
    lo = rng.uniform(100, 3000); hi = min(7900, lo + rng.uniform(300, 4000))
    sos = ss.butter(4, [lo, hi], btype="band", fs=SR, output="sos")
    return ss.sosfilt(sos, w).astype(np.float32)

def make_rir(rng):
    rt = rng.uniform(0.08, 0.7); n = int(rt * SR)
    h = rng.standard_normal(n) * np.exp(-6.9 * np.arange(n) / n)
    h[0] = 1.0 if rng.random() < 0.7 else h[0]
    return (h / np.abs(h).max()).astype(np.float32)

def augment(sp, rng, babble, p_rev=0.4, p_noise=0.9, p_band=0.15):
    """sp: konuşma + sessizlik dizisi. Yankı, bant sınırı, arka plan (gürültü/mırıltı) ve seviye uygular."""
    x = sp.copy()
    if rng.random() < p_rev:
        h = make_rir(rng); wet = ss.fftconvolve(x, h)[:len(x)].astype(np.float32)
        m = rng.uniform(0.3, 1.0); x = (1 - m) * x + m * wet * (rms(x) / (rms(wet) + 1e-9))
    if rng.random() < p_band:
        hi = rng.uniform(3000, 7000); lo = rng.uniform(60, 300)
        x = ss.sosfilt(ss.butter(4, [lo, hi], btype="band", fs=SR, output="sos"), x).astype(np.float32)
    if rng.random() < p_noise:
        if babble is not None and rng.random() < 0.45:
            b = babble[int(rng.integers(0, len(babble)))]
            if len(b) < len(x): b = np.tile(b, len(x) // len(b) + 1)
            o = int(rng.integers(0, len(b) - len(x) + 1)); n = b[o:o + len(x)]
            snr = rng.uniform(3, 22)
        else:
            n = colored_noise(len(x), rng); snr = rng.uniform(0, 32)
        sig = rms(x[np.abs(x) > 0.02 * (np.abs(x).max() + 1e-9)]) if np.abs(x).max() > 0 else 1e-3
        x = x + n * (sig / (rms(n) + 1e-9)) * 10 ** (-snr / 20)
    pk = np.abs(x).max()
    if pk > 0: x = x / pk * 10 ** (rng.uniform(-24, -2) / 20)
    return np.clip(x, -1, 1).astype(np.float32)

def speed(a, rng, p=0.3):
    if rng.random() < p:
        f = rng.uniform(0.9, 1.1); u = int(round(f * 100)); return ss.resample_poly(a, 100, u).astype(np.float32)
    return a

def list_wavs(d): return sorted(glob.glob(os.path.join(d, "**", "*.wav"), recursive=True))
