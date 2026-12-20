"""hey_ultron sınıflandırıcısını eğitir ve ONNX olarak dışa aktarır.
Girdi: build_features.py çıktıları (TTS pencereleri) + ACAV100M özellik penceresi (negatif) + doğrulama özellikleri (yalnız FP/saat ölçümü).
Kullanım: python train.py <özellik_klasörü> <çıktı.onnx>"""
import sys, os, numpy as np, torch, torch.nn as nn, time
feat, out_onnx = sys.argv[1], sys.argv[2]
DATA = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data")
dev = "cuda"
torch.manual_seed(0); np.random.seed(0)

import glob
_xs = sorted(glob.glob(f"{feat}/train*_X.npy"))
X = np.concatenate([np.load(f) for f in _xs]); Y = np.concatenate([np.load(f.replace("_X.npy", "_Y.npy")) for f in _xs])
print("özellik dosyaları", [os.path.basename(f) for f in _xs], flush=True)
pos = torch.from_numpy(X[Y == 1]); tneg = torch.from_numpy(X[Y == 0])
print("poz", len(pos), "TTS/konuşma neg", len(tneg), flush=True)
# ACAV: .npy başlığı 128 bayt, float16, (N,16,96)
def _slice(name, off):
    n = (os.path.getsize(f"{DATA}/dl/{name}") - off) // (16 * 96 * 2)  # dosya kesik: tam pencereler
    return np.fromfile(f"{DATA}/dl/{name}", dtype=np.float16, count=n * 16 * 96, offset=off).reshape(n, 16, 96)
# Üç ayrı dilim (baş/orta/son): daha çeşitli negatif ses
acav = np.concatenate([_slice("acav_head.bin", 128)] + [_slice(f, 0) for f in ("acav_mid.bin", "acav_tail.bin") if os.path.exists(f"{DATA}/dl/{f}")])
n_acav = len(acav)
print("ACAV pencere", n_acav, flush=True)
val_all = np.load(f"{DATA}/dl/validation_set_features.npy").astype(np.float32)  # (481345,96) ~10.7 sa
half = len(val_all) // 2
# İlk yarı: ek sert negatif havuzu (eğitim). İkinci yarı: tamamen ayrılmış FP/saat ölçümü.
valtrain = torch.from_numpy(val_all[:half]).unfold(0, 16, 2).permute(0, 2, 1).contiguous().half()
val = val_all[half:]
val_hours = len(val) * 0.08 / 3600
print("val eğitim penceresi", len(valtrain), "ayrılmış saat", round(val_hours, 2), flush=True)

class Net(nn.Module):
    def __init__(s, h=96):
        super().__init__()
        s.f = nn.Sequential(nn.Flatten(), nn.Linear(16 * 96, h), nn.LayerNorm(h), nn.ReLU(), nn.Dropout(0.25),
                            nn.Linear(h, h), nn.LayerNorm(h), nn.ReLU(), nn.Linear(h, 1), nn.Sigmoid())
    def forward(s, x): return s.f(x)

net = Net().to(dev)
opt = torch.optim.AdamW(net.parameters(), lr=2e-3, weight_decay=1e-2)
STEPS = int(os.environ.get("STEPS", 30000))
NEGW = float(os.environ.get("NEGW", 8))
sched = torch.optim.lr_scheduler.OneCycleLR(opt, max_lr=3e-3, total_steps=STEPS)
bce = nn.BCELoss(reduction="none")
hard = torch.zeros(0, 16, 96, dtype=torch.float16)

def jitter(x):
    # küçük gömme gürültüsü ve rastgele ölçek: aşırı uyumu azaltır
    return x * (1 + 0.03 * torch.randn(x.shape[0], 1, 1, device=x.device)) + 0.02 * torch.randn_like(x)

def batch():
    ip = torch.randint(0, len(pos), (256,)); it = torch.randint(0, len(tneg), (256,))
    ia = np.sort(np.random.randint(0, n_acav, 320))
    iv = torch.randint(0, len(valtrain), (128,))
    parts = [pos[ip], tneg[it], torch.from_numpy(acav[ia]), valtrain[iv]]
    if len(hard):
        parts.append(hard[torch.randint(0, len(hard), (192,))])
    x = torch.cat(parts).float().to(dev)
    y = torch.cat([torch.ones(256), torch.zeros(len(x) - 256)]).to(dev)
    return jitter(x), y

@torch.no_grad()
def score(arr, bs=8192):
    net.eval(); out = []
    for i in range(0, len(arr), bs):
        out.append(net(torch.as_tensor(np.asarray(arr[i:i + bs])).float().to(dev)).squeeze(1).cpu())
    net.train(); return torch.cat(out).numpy()

def val_scores():
    # (N,96) dizisinde kayan 16'lık pencereler
    v = torch.from_numpy(val)
    w = v.unfold(0, 16, 1).permute(0, 2, 1)  # (N-15,16,96)
    return score(w)

def fp_per_hour(s, thr, need=2, refractory=19):
    cnt, run, cool = 0, 0, 0
    for x in s:
        if cool > 0: cool -= 1; run = 0; continue
        if x >= thr:
            run += 1
            if run >= need: cnt += 1; run = 0; cool = refractory
        else: run = 0
    return cnt / val_hours

t0 = time.time()
for step in range(1, STEPS + 1):
    x, y = batch()
    p = net(x).squeeze(1)
    w = torch.ones_like(y); w[y == 0] = 1.0 + (step / STEPS) * NEGW  # negatiflere giderek daha çok ağırlık
    loss = (bce(p.clamp(1e-6, 1 - 1e-6), y) * w).mean()
    opt.zero_grad(); loss.backward(); opt.step(); sched.step()
    if step % 5000 == 0 or step == STEPS:
        # sert negatif madenciliği (TTS negatifleri + ACAV örneklemi)
        sa = score(acav); ta = score(tneg.numpy())
        ha = acav[sa > 0.05]; ht = tneg.numpy()[ta > 0.05]
        sv_ = score(valtrain.numpy()); hv_ = valtrain.numpy()[sv_ > 0.05]
        parts_h = [x for x in (ha, ht, hv_) if len(x)]
        if parts_h:
            hard = torch.from_numpy(np.concatenate(parts_h)[:300000])
        sv = val_scores()
        sp = score(pos.numpy()[::10])
        print(f"adım {step} kayıp {loss.item():.4f} sert {len(hard)} poz>0.8 {np.mean(sp>0.8):.3f} "
              + " ".join(f"FP/sa({t},{n})={fp_per_hour(sv,t,n):.2f}" for t, n in ((0.6, 2), (0.8, 2), (0.9, 3), (0.95, 3)))
              + f" süre {time.time()-t0:.0f}s", flush=True)

net.eval().cpu()
torch.save(net.state_dict(), out_onnx + ".pt")
torch.onnx.export(net, torch.zeros(1, 16, 96), out_onnx, input_names=["x"], output_names=["score"], opset_version=13, dynamo=False)
print("kaydedildi", out_onnx)
