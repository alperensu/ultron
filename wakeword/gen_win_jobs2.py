"""Ek Windows TTS pozitifleri: ölçülü hız/perde (gerçekçi konuşma), eğitim sesleri David/Zira/Tolga."""
import json, random, os, sys
sys.path.insert(0, os.path.dirname(__file__))
import phrases as P
random.seed(11)
out = sys.argv[1]; name = "train_pos2"
RATES = ["slow", "medium", "medium", "fast"]; PITCH = ["low", "medium", "medium", "high"]
trp, _, _ = P.build("train")
en = [t for t, v in trp if v == "en-us"]; tr = [t for t, v in trp if v == "tr"]
os.makedirs(f"{out}/{name}", exist_ok=True)
items = []
for i in range(2400):
    voice, lang, texts = random.choice([("David", "en-US", en), ("Zira", "en-US", en), ("Tolga", "tr-TR", tr), ("Tolga", "tr-TR", tr), ("Tolga", "tr-TR", tr)])
    items.append({"voice": voice, "lang": lang, "text": random.choice(texts), "rate": random.choice(RATES), "pitch": random.choice(PITCH),
                  "out": os.path.abspath(f"{out}/{name}/{voice}_{i:05d}.wav").replace("/", "\\")})
json.dump(items, open(f"{out}/{name}.json", "w", encoding="utf-8"), ensure_ascii=False)
