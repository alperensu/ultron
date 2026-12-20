"""Piper (libritts_r, çok konuşmacılı) ile pozitif/negatif ifade üretir.
Kullanım: python gen_piper.py <çıktı_klasörü> <ifade_dosyası(json: [[metin, espeak_sesi], ...])> <adet> <konuşmacı_aralığı a-b> [tohum]
Her klip rastgele iki konuşmacının SLERP karışımıdır (piper-sample-generator, MIT)."""
import sys, os, json, random, wave
sys.path.insert(0, os.environ.get("PSG", os.path.join(os.environ.get("WW_DIR", os.path.join(os.path.expanduser("~"), "ww")), "psg")))
import numpy as np, torch
import piper_sample_generator.__main__ as psg

out, phrases_file, n, spk_range = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
seed = int(sys.argv[5]) if len(sys.argv) > 5 else 0
lo, hi = map(int, spk_range.split("-"))
random.seed(seed); torch.manual_seed(seed)
phrases = json.load(open(phrases_file, encoding="utf-8"))
model_path = os.environ["PIPER_MODEL"]
cfg = json.load(open(model_path + ".json", encoding="utf-8"))
m = torch.load(model_path, weights_only=False).eval().cuda()
os.makedirs(out, exist_ok=True)
sr = cfg["audio"]["sample_rate"]
B = 16
i = 0
while i < n:
    batch = []
    for _ in range(B):
        t, voice = random.choice(phrases)
        batch.append(psg.get_phonemes(voice, cfg, t))
    L = max(len(b) for b in batch)
    batch = [b + [1] * (L - len(b)) for b in batch]
    s1 = torch.LongTensor([random.randint(lo, hi) for _ in range(B)])
    s2 = torch.LongTensor([random.randint(lo, hi) for _ in range(B)])
    with torch.no_grad():
        audio, ps = psg.generate_audio(m, s1, s2, batch, random.choice([0.2, 0.5, 0.8]),
                                       random.choice([0.5, 0.667, 0.85, 1.0, 1.3]), random.choice([0.6, 0.8, 1.0]),
                                       random.choice([0.8, 0.9, 1.0, 1.1, 1.25, 1.4]), None)
    for k in range(audio.shape[0]):
        last = int(ps[k].flatten().sum().item())
        audio[k, 0, last + 1:] = 0
        a = psg.audio_float_to_int16(audio[k:k+1].cpu().numpy()).flatten()
        a = np.trim_zeros(a)
        if len(a) < 2000: continue
        with wave.open(os.path.join(out, f"{i:06d}.wav"), "wb") as w:
            w.setframerate(sr); w.setsampwidth(2); w.setnchannels(1); w.writeframes(a.tobytes())
        i += 1
        if i >= n: break
print("bitti", i)
