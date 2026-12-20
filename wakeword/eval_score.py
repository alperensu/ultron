"""Rust --wake-eval ızgara çıktılarından tabloyu çıkarır (tüm eşik/ardışık çerçeve çiftleri).
Kullanım: python eval_score.py <pos_grid.txt> <pos_truth.json> <pos2_grid.txt> <pos2_truth.json> <neg_grid.txt> <neg_dur.txt>"""
import sys, json, collections
def parse(p):
    d = collections.defaultdict(list); meta = {}
    for l in open(p, encoding="utf-8"):
        t = l.split()
        if not t: continue
        if t[0] == "tespit": d[t[1]].append(float(t[2]))
        elif t[0] == "sure_sn": meta["sure"] = float(t[1])
        elif t[0] == "cerceve": meta.update(frames=int(t[1]), active=int(t[3]), sec=float(t[5]))
        elif t[0] == "HATA": raise SystemExit(l)
    return d, meta
def recall(d, truth, name):
    dets = sorted(d[name]); hit = 0; used = set()
    for tr in truth:
        m = [i for i, t in enumerate(dets) if tr["end"] - 0.1 <= t <= tr["end"] + 1.6]
        if m: hit += 1; used.update(m)
    return hit, len(dets) - len(used)
def by_src(d, truth, name):
    dets = sorted(d[name]); c = collections.Counter(); n = collections.Counter()
    for tr in truth:
        k = tr["file"].split("_")[0] if "_" in tr["file"] else "piper"
        n[k] += 1
        if any(tr["end"] - 0.1 <= t <= tr["end"] + 1.6 for t in dets): c[k] += 1
    return {k: f"{c[k]}/{n[k]}" for k in n}
pd, pm = parse(sys.argv[1]); t1 = json.load(open(sys.argv[2]))
p2, _ = parse(sys.argv[3]); t2 = json.load(open(sys.argv[4]))
nd, nm = parse(sys.argv[5]); hours = float(open(sys.argv[6]).read()) / 3600
print(f"negatif {hours:.2f} saat; etkin çerçeve oranı {nm['active']/nm['frames']:.2%}; Rust işlem süresi neg {nm['sec']:.0f}s")
print("| eşik/ardışık | tanıma (zor set, 840) | tanıma (ölçülü Windows seti, 300) | yanlış tetik/saat | fazladan tetik (poz) |")
print("|---|---|---|---|---|")
for name in sorted(nd.keys() | pd.keys(), key=lambda s: (float(s[1:].split("n")[0]), int(s.split("n")[1]))):
    h1, e1 = recall(pd, t1, name); h2, _ = recall(p2, t2, name)
    print(f"| {name} | {h1/len(t1):.1%} | {h2/len(t2):.1%} | {len(nd[name])} = {len(nd[name])/hours:.2f}/sa | {e1} |")
