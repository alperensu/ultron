"""Windows TTS görev listeleri (win_tts.ps1 için). Eğitim: David, Zira, Tolga; test: Mark (tamamen ayrı ses) + Tolga (ayrı cümleler)."""
import json, random, os, sys
sys.path.insert(0, os.path.dirname(__file__))
import phrases as P
random.seed(7)
RATES = ["x-slow", "slow", "medium", "fast", "x-fast"]
PITCH = ["x-low", "low", "medium", "high", "x-high"]
out = sys.argv[1]
os.makedirs(out, exist_ok=True)

def jobs(split, name, voices_texts, n):
    items = []
    for i in range(n):
        voice, lang, texts = random.choice(voices_texts)
        items.append({"voice": voice, "lang": lang, "text": random.choice(texts), "rate": random.choice(RATES),
                      "pitch": random.choice(PITCH), "out": os.path.abspath(f"{out}/{split}_{name}/{voice}_{i:05d}.wav").replace("/", "\\")})
    os.makedirs(f"{out}/{split}_{name}", exist_ok=True)
    json.dump(items, open(f"{out}/{split}_{name}.json", "w", encoding="utf-8"), ensure_ascii=False)

en = lambda l: [t for t, v in l if v == "en-us"]
tr = lambda l: [t for t, v in l if v == "tr"]
trp, trn, trc = P.build("train"); tep, ten, tec = P.build("test")
TRAIN = lambda p: [("David", "en-US", en(p)), ("Zira", "en-US", en(p)), ("Tolga", "tr-TR", tr(p)), ("Tolga", "tr-TR", tr(p))]
jobs("train", "pos", TRAIN(trp), 900)
jobs("train", "neg", TRAIN(trn), 1400)
jobs("train", "cont", TRAIN(trc), 300)
TEST = lambda p: [("Mark", "en-US", en(p)), ("Tolga", "tr-TR", tr(p))]
jobs("test", "pos", TEST(tep), 240)
jobs("test", "neg", TEST(ten), 700)
jobs("test", "cont", TEST(tec), 120)
