//! "Hey Ultron" uyandırma kelimesi: openWakeWord özellik modelleri (mel + gömme) ve küçük bir
//! sınıflandırıcı, saf Rust `tract` ile çalışır (DLL/Python yok). Mikrofon akışı 16 kHz'e çevrilir,
//! 80 ms'lik çerçevelerle işlenir; sessiz ortamda gömme/sınıflandırıcı hiç çalışmaz (enerji kapısı).
//! Ham ses ve metin hiçbir yere yazılmaz; günlüğe yalnız skor ve zaman düşer.

use anyhow::{Result, anyhow};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tract_onnx::prelude::*;

pub const FRAME: usize = 1280; // 80 ms @ 16 kHz
const MEL_WIN: usize = FRAME + 480; // 1760 örnek -> 8 mel çerçevesi
const MEL_KEEP: usize = 76 + 8 * 24;
const MEL_BIN: usize = 32;
const EMB_DIM: usize = 96;
const CLS_FRAMES: usize = 16;

static MEL_ONNX: &[u8] = include_bytes!("../assets/melspectrogram.onnx");
static EMB_ONNX: &[u8] = include_bytes!("../assets/embedding_model.onnx");
static CLS_ONNX: &[u8] = include_bytes!("../assets/hey_ultron.onnx");

type Plan = RunnableModel<TypedFact, Box<dyn TypedOp>, Graph<TypedFact, Box<dyn TypedOp>>>;

fn load_plan(bytes: &[u8], shape: &[usize]) -> Result<Plan> {
    let mut r = bytes;
    tract_onnx::onnx()
        .model_for_read(&mut r)
        .and_then(|m| m.with_input_fact(0, f32::fact(shape).into()))
        .and_then(|m| m.into_optimized())
        .and_then(|m| m.into_runnable())
        .map_err(|e| anyhow!("uyandırma modeli yüklenemedi: {e}"))
}

// ---------------------------------------------------------------------------
// Duyarlılık ve tetikleme kararı (saf mantık)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensitivity {
    Low,
    Medium,
    High,
}

impl Sensitivity {
    pub fn from_name(s: &str) -> Sensitivity {
        match s {
            "dusuk" | "düşük" => Sensitivity::Low,
            "yuksek" | "yüksek" => Sensitivity::High,
            _ => Sensitivity::Medium,
        }
    }
    fn to_u8(self) -> u8 {
        self as u8
    }
    fn from_u8(v: u8) -> Sensitivity {
        match v {
            0 => Sensitivity::Low,
            2 => Sensitivity::High,
            _ => Sensitivity::Medium,
        }
    }
    /// (eşik, art arda gereken çerçeve sayısı). Değerler `wakeword/` ölçümlerinden seçilmiştir.
    pub fn params(self) -> (f32, usize) {
        match self {
            Sensitivity::Low => (0.90, 3),
            Sensitivity::Medium => (0.80, 2),
            Sensitivity::High => (0.60, 2),
        }
    }
}

/// Eşik + art arda çerçeve + yeniden tetiklenme bekleme süresi.
pub struct Trigger {
    thr: f32,
    need: usize,
    run: usize,
    refractory: usize,
    cool: usize,
}

impl Trigger {
    pub fn new(s: Sensitivity) -> Trigger {
        let (thr, need) = s.params();
        Trigger { thr, need, run: 0, refractory: 19, cool: 0 } // ~1,5 sn
    }
    /// Doğrudan eşik/çerçeve (ızgara değerlendirmesi için).
    pub fn with(thr: f32, need: usize) -> Trigger {
        Trigger { thr, need, run: 0, refractory: 19, cool: 0 }
    }
    pub fn set_sensitivity(&mut self, s: Sensitivity) {
        let (thr, need) = s.params();
        self.thr = thr;
        self.need = need;
        self.run = 0;
    }
    pub fn reset(&mut self) {
        self.run = 0;
        self.cool = 0;
    }
    /// Her çerçevede çağrılır (skor yoksa `None`: kapı kapalı). Tetiklenirse `true`.
    pub fn feed(&mut self, score: Option<f32>) -> bool {
        if self.cool > 0 {
            self.cool -= 1;
            self.run = 0;
            return false;
        }
        match score {
            Some(s) if s >= self.thr => {
                self.run += 1;
                if self.run >= self.need {
                    self.run = 0;
                    self.cool = self.refractory;
                    return true;
                }
                false
            }
            _ => {
                self.run = 0;
                false
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Enerji kapısı
// ---------------------------------------------------------------------------

/// Gürültü tabanını (kayan en küçük değer) izler; tabandan belirgin yüksek çerçeveler ve ardından
/// bir bekleme süresi "etkin" sayılır. Etkin değilken gömme/sınıflandırıcı çalışmaz.
pub struct Gate {
    hist: VecDeque<f32>,
    hang: usize,
    hang_frames: usize,
    margin_db: f32,
    abs_min_db: f32,
}

impl Gate {
    pub fn new() -> Gate {
        Gate { hist: VecDeque::new(), hang: 0, hang_frames: 32, margin_db: 8.0, abs_min_db: -58.0 }
    }
    /// Gürültü tabanı: son ~12 sn'nin %20'lik dilimi (sayısal sıfır çerçeveler tabanı çökertmesin).
    /// Son pencerenin yüzdelik düzeyi (dB): tanı günlüğü için.
    pub fn percentile_db(&self, p: usize) -> f32 {
        let mut v: Vec<f32> = self.hist.iter().cloned().collect();
        if v.is_empty() {
            return -120.0;
        }
        v.sort_by(|a, b| a.total_cmp(b));
        v[(v.len() * p / 100).min(v.len() - 1)]
    }

    pub fn floor_db(&self) -> f32 {
        if self.hist.is_empty() {
            return -90.0;
        }
        let mut v: Vec<f32> = self.hist.iter().cloned().collect();
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 5].max(-80.0)
    }
    /// Çerçeve düzeyi (dBFS). Etkinse `true`.
    pub fn feed(&mut self, db: f32) -> bool {
        // Taban: son ~12 sn'nin en küçüğü.
        self.hist.push_back(db);
        if self.hist.len() > 150 {
            self.hist.pop_front();
        }
        let floor = self.floor_db();
        if db > floor + self.margin_db && db > self.abs_min_db {
            self.hang = self.hang_frames;
        } else if self.hang > 0 {
            self.hang -= 1;
        }
        self.hang > 0
    }
    pub fn reset(&mut self) {
        self.hang = 0;
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

pub fn frame_db(x: &[f32]) -> f32 {
    if x.is_empty() {
        return -120.0;
    }
    let e = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
    10.0 * (e + 1e-12).log10()
}

// ---------------------------------------------------------------------------
// Akış yeniden örnekleyici (pencereli sinc, çok fazlı tablo)
// ---------------------------------------------------------------------------

pub struct StreamResampler {
    step: f64,
    phases: usize,
    taps: usize,
    half: usize,
    table: Vec<f32>,
    buf: Vec<f32>,
    /// `buf[0]`'ın mutlak giriş indeksi.
    start: u64,
    /// Bir sonraki çıkışın mutlak giriş konumu.
    pos: f64,
}

impl StreamResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> StreamResampler {
        let step = in_rate as f64 / out_rate as f64;
        let fc = (1.0 / step).min(1.0) * 0.96; // kesim (giriş Nyquist'ine göre)
        let half = ((8.0 / fc).ceil() as usize).max(8);
        let taps = half * 2;
        let phases = 256usize;
        let mut table = vec![0f32; (phases + 1) * taps];
        for p in 0..=phases {
            let frac = p as f64 / phases as f64;
            let mut sum = 0.0;
            let row = &mut table[p * taps..(p + 1) * taps];
            for (t, c) in row.iter_mut().enumerate() {
                let x = t as f64 - half as f64 + 1.0 - frac;
                let s = if x.abs() < 1e-9 { fc } else { (std::f64::consts::PI * fc * x).sin() / (std::f64::consts::PI * x) };
                let w = 0.5 + 0.5 * (std::f64::consts::PI * x / half as f64).cos();
                let w = if x.abs() >= half as f64 { 0.0 } else { w };
                let v = s * w;
                *c = v as f32;
                sum += v;
            }
            for c in row.iter_mut() {
                *c = (*c as f64 / sum) as f32;
            }
        }
        StreamResampler { step, phases, taps, half, table, buf: Vec::new(), start: 0, pos: 0.0 }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.buf.extend_from_slice(input);
        loop {
            let i0 = self.pos.floor();
            let first = i0 as i64 - self.half as i64 + 1;
            let last = first + self.taps as i64 - 1;
            if last >= (self.start + self.buf.len() as u64) as i64 {
                break;
            }
            let frac = self.pos - i0;
            let p = ((frac * self.phases as f64).round() as usize).min(self.phases);
            let row = &self.table[p * self.taps..(p + 1) * self.taps];
            let mut acc = 0.0f32;
            for (t, c) in row.iter().enumerate() {
                let idx = first + t as i64 - self.start as i64;
                if idx >= 0 {
                    acc += c * self.buf[idx as usize];
                }
            }
            out.push(acc);
            self.pos += self.step;
        }
        // Artık gerekmeyen başı at.
        let need_from = (self.pos.floor() as i64 - self.half as i64 + 1).max(0) as u64;
        if need_from > self.start {
            let drop = ((need_from - self.start) as usize).min(self.buf.len());
            self.buf.drain(..drop);
            self.start += drop as u64;
        }
    }
}

// ---------------------------------------------------------------------------
// Motor: mel -> gömme -> sınıflandırıcı
// ---------------------------------------------------------------------------

pub struct Engine {
    mel: Plan,
    emb: Plan,
    cls: Plan,
    raw: Vec<f32>,
    melbuf: VecDeque<[f32; MEL_BIN]>,
    feats: VecDeque<[f32; EMB_DIM]>,
    /// Gömme hattı son çerçeveye kadar kesintisiz mi?
    contiguous: bool,
    /// Sıfırlamadan beri işlenen gerçek çerçeve sayısı.
    seen: usize,
}

impl Engine {
    pub fn new() -> Result<Engine> {
        let mut e = Engine {
            mel: load_plan(MEL_ONNX, &[1, MEL_WIN])?,
            emb: load_plan(EMB_ONNX, &[1, 76, MEL_BIN, 1])?,
            cls: load_plan(CLS_ONNX, &[1, CLS_FRAMES, EMB_DIM])?,
            raw: Vec::new(),
            melbuf: VecDeque::new(),
            feats: VecDeque::new(),
            contiguous: false,
            seen: 0,
        };
        e.reset();
        Ok(e)
    }

    pub fn reset(&mut self) {
        self.raw = vec![0.0; MEL_WIN - FRAME];
        self.melbuf = VecDeque::from(vec![[1.0f32; MEL_BIN]; 76]);
        self.feats = VecDeque::from(vec![[0.0f32; EMB_DIM]; CLS_FRAMES]);
        self.contiguous = false;
        self.seen = 0;
    }

    #[allow(clippy::chunks_exact_to_as_chunks)]
    fn run_mel(&mut self, chunk: &[f32]) -> Result<()> {
        self.raw.extend_from_slice(chunk);
        let l = self.raw.len();
        let win = self.raw[l - MEL_WIN..].to_vec();
        let x = tract_ndarray::Array2::from_shape_vec((1, MEL_WIN), win)?;
        let o = self.mel.run(tvec!(x.into_tvalue()))?;
        let v = o[0].to_array_view::<f32>()?;
        let s = v.as_slice().ok_or_else(|| anyhow!("mel çıktısı bitişik değil"))?;
        for fr in s.chunks_exact(MEL_BIN) {
            let mut row = [0f32; MEL_BIN];
            for (r, x) in row.iter_mut().zip(fr) {
                *r = x / 10.0 + 2.0;
            }
            self.melbuf.push_back(row);
        }
        if self.raw.len() > MEL_WIN {
            let d = self.raw.len() - MEL_WIN;
            self.raw.drain(..d);
        }
        while self.melbuf.len() > MEL_KEEP {
            self.melbuf.pop_front();
        }
        Ok(())
    }

    /// `back` çerçeve önceki konumda biten gömmeyi hesaplar (0 = en yeni).
    fn embed_at(&mut self, back: usize) -> Result<[f32; EMB_DIM]> {
        let end = self.melbuf.len() - 8 * back;
        let mut flat = Vec::with_capacity(76 * MEL_BIN);
        for r in self.melbuf.range(end - 76..end) {
            flat.extend_from_slice(r);
        }
        let x = tract_ndarray::Array4::from_shape_vec((1, 76, MEL_BIN, 1), flat)?;
        let e = self.emb.run(tvec!(x.into_tvalue()))?;
        let ev = e[0].to_array_view::<f32>()?;
        let mut row = [0f32; EMB_DIM];
        row.copy_from_slice(ev.as_slice().ok_or_else(|| anyhow!("gömme çıktısı bitişik değil"))?);
        Ok(row)
    }

    /// Bir 80 ms'lik çerçeve (int16 ölçeğinde f32). `active=false` ise yalnız mel çalışır.
    /// Skor yalnız hat kesintisiz ve en az 16 gerçek çerçeve görüldüyse döner.
    pub fn push(&mut self, chunk: &[f32], active: bool) -> Result<Option<f32>> {
        debug_assert_eq!(chunk.len(), FRAME);
        self.run_mel(chunk)?;
        self.seen += 1;
        if !active {
            self.contiguous = false;
            return Ok(None);
        }
        if !self.contiguous {
            // Kapı yeni açıldı: son 16 çerçevenin gömmelerini mel geçmişinden yetiş.
            let n = CLS_FRAMES.min(self.seen).min((self.melbuf.len() - 76) / 8 + 1);
            self.feats.clear();
            for _ in 0..(CLS_FRAMES - n) {
                self.feats.push_back([0.0; EMB_DIM]);
            }
            for back in (0..n).rev() {
                let e = self.embed_at(back)?;
                self.feats.push_back(e);
            }
            self.contiguous = true;
        } else {
            let e = self.embed_at(0)?;
            self.feats.push_back(e);
            while self.feats.len() > CLS_FRAMES {
                self.feats.pop_front();
            }
        }
        if self.seen < CLS_FRAMES + 2 {
            return Ok(None);
        }
        let mut flat = Vec::with_capacity(CLS_FRAMES * EMB_DIM);
        for r in &self.feats {
            flat.extend_from_slice(r);
        }
        let x = tract_ndarray::Array3::from_shape_vec((1, CLS_FRAMES, EMB_DIM), flat)?;
        let s = self.cls.run(tvec!(x.into_tvalue()))?;
        let sv = s[0].to_array_view::<f32>()?;
        Ok(sv.iter().next().copied())
    }
}

// ---------------------------------------------------------------------------
// Saf akış tespitçisi (iş parçacığı ve çevrimdışı değerlendirme ortak kullanır)
// ---------------------------------------------------------------------------

pub struct Detector {
    pub engine: Engine,
    gate: Gate,
    trig: Trigger,
    acc: Vec<f32>,
    pub frames: u64,
    /// Gömme çalıştırılan çerçeve sayısı (CPU ölçümü için).
    pub active_frames: u64,
}

pub struct Detection {
    pub score: f32,
}

impl Detector {
    pub fn new(s: Sensitivity) -> Result<Detector> {
        Ok(Detector { engine: Engine::new()?, gate: Gate::new(), trig: Trigger::new(s), acc: Vec::new(), frames: 0, active_frames: 0 })
    }
    pub fn set_sensitivity(&mut self, s: Sensitivity) {
        self.trig.set_sensitivity(s);
    }
    pub fn gate_floor_db(&self) -> f32 {
        self.gate.floor_db()
    }
    pub fn gate_percentiles(&self) -> (f32, f32, f32) {
        (self.gate.percentile_db(10), self.gate.percentile_db(50), self.gate.percentile_db(90))
    }
    /// Duraklatma bittikten sonra eski sesin kalıntısı skor üretmesin.
    pub fn reset(&mut self) {
        self.engine.reset();
        self.gate.reset();
        self.trig.reset();
        self.acc.clear();
    }
    /// 16 kHz mono, [-1, 1] aralığında örnekler. Tetiklenen tespitleri `out`'a ekler.
    pub fn feed(&mut self, pcm16k: &[f32], out: &mut Vec<Detection>) -> Result<()> {
        self.acc.extend(pcm16k.iter().map(|v| v * 32768.0));
        while self.acc.len() >= FRAME {
            let chunk: Vec<f32> = self.acc.drain(..FRAME).collect();
            let db = frame_db(&chunk.iter().map(|v| v / 32768.0).collect::<Vec<_>>());
            let active = self.gate.feed(db);
            if active {
                self.active_frames += 1;
            }
            let score = self.engine.push(&chunk, active)?;
            self.frames += 1;
            if self.trig.feed(score) {
                out.push(Detection { score: score.unwrap_or(0.0) });
            }
        }
        Ok(())
    }
}

/// Çevrimdışı değerlendirme: aynı kapı + motorla üç hassasiyetin tespitlerini birlikte üretir.
pub struct EvalResult {
    pub frames: u64,
    pub active_frames: u64,
    /// (ad "t<eşik>n<çerçeve>", [(zaman sn, skor)])
    pub dets: Vec<(String, Vec<(f64, f32)>)>,
}

/// Eşik/ardışık çerçeve ızgarasını tek geçişte değerlendirir (hassasiyet seçimi için).
#[allow(clippy::chunks_exact_to_as_chunks)]
pub fn eval_all(pcm16k: &[f32]) -> Result<EvalResult> {
    let mut grid: Vec<(f32, usize)> = Vec::new();
    for thr in [0.5f32, 0.6, 0.7, 0.8, 0.9, 0.95] {
        for need in [1usize, 2, 3] {
            grid.push((thr, need));
        }
    }
    let mut trigs: Vec<Trigger> = grid.iter().map(|&(thr, need)| Trigger::with(thr, need)).collect();
    let mut dets: Vec<Vec<(f64, f32)>> = vec![Vec::new(); grid.len()];
    let mut engine = Engine::new()?;
    let mut gate = Gate::new();
    let (mut frames, mut active_frames) = (0u64, 0u64);
    for ch in pcm16k.chunks_exact(FRAME) {
        let db = frame_db(ch);
        let active = gate.feed(db);
        if active {
            active_frames += 1;
        }
        let scaled: Vec<f32> = ch.iter().map(|v| v * 32768.0).collect();
        let score = engine.push(&scaled, active)?;
        frames += 1;
        for (i, t) in trigs.iter_mut().enumerate() {
            if t.feed(score) {
                dets[i].push((frames as f64 * FRAME as f64 / 16000.0, score.unwrap_or(0.0)));
            }
        }
    }
    let names = grid.iter().map(|(t, n)| format!("t{t}n{n}"));
    Ok(EvalResult { frames, active_frames, dets: names.zip(dets).collect() })
}

// ---------------------------------------------------------------------------
// Arka plan iş parçacığı
// ---------------------------------------------------------------------------

/// Algılama duraklatıldı mı? Kayıt/işleme sürerken (`paused`) ve sonrasındaki bekleme süresinde (`now < resume_at`).
pub fn paused_now(paused: bool, now_ms: u64, resume_at_ms: u64) -> bool {
    paused || now_ms < resume_at_ms
}

static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn now_ms() -> u64 {
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Denetleyicinin uyandırma iş parçacığını yönettiği paylaşımlı durum.
pub struct Control {
    stop: AtomicBool,
    paused: AtomicBool,
    resume_at_ms: AtomicU64,
    sens: AtomicU8,
}

pub struct WakeHandle {
    ctl: Arc<Control>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl WakeHandle {
    /// Kayıt başlarken: algılama durur.
    pub fn pause(&self) {
        self.ctl.paused.store(true, Ordering::SeqCst);
    }
    /// Kayıt/işleme bitince: `after` kadar sonra algılama yeniden başlar.
    pub fn resume_after(&self, after: Duration) {
        self.ctl.resume_at_ms.store(now_ms() + after.as_millis() as u64, Ordering::SeqCst);
        self.ctl.paused.store(false, Ordering::SeqCst);
    }
    pub fn set_sensitivity(&self, s: Sensitivity) {
        self.ctl.sens.store(s.to_u8(), Ordering::SeqCst);
    }
}

impl Drop for WakeHandle {
    fn drop(&mut self) {
        self.ctl.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Mikrofondan gelen yerel hızdaki mono parçaları işler; tetiklenince `on_wake(skor)` çağrılır.
pub fn spawn(
    rx: crossbeam_channel::Receiver<Vec<f32>>,
    in_rate: u32,
    sens: Sensitivity,
    on_wake: impl Fn(f32) + Send + 'static,
) -> Result<WakeHandle> {
    let ctl = Arc::new(Control {
        stop: AtomicBool::new(false),
        paused: AtomicBool::new(false),
        resume_at_ms: AtomicU64::new(0),
        sens: AtomicU8::new(sens.to_u8()),
    });
    let c2 = ctl.clone();
    let mut det = Detector::new(sens)?;
    let join = std::thread::Builder::new().name("uyandirma".into()).spawn(move || {
        let mut rs = StreamResampler::new(in_rate, 16_000);
        let mut buf16: Vec<f32> = Vec::new();
        let mut dets = Vec::new();
        let mut was_paused = false;
        let mut cur_sens = sens;
        let mut failures = 0u32;
        let mut last_stat = Instant::now();
        while !c2.stop.load(Ordering::SeqCst) {
            let chunk = match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(c) => c,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            };
            let paused = paused_now(c2.paused.load(Ordering::SeqCst), now_ms(), c2.resume_at_ms.load(Ordering::SeqCst));
            if paused {
                was_paused = true;
                continue;
            }
            if was_paused {
                det.reset();
                rs = StreamResampler::new(in_rate, 16_000);
                was_paused = false;
            }
            let s = Sensitivity::from_u8(c2.sens.load(Ordering::SeqCst));
            if s != cur_sens {
                cur_sens = s;
                det.set_sensitivity(s);
            }
            buf16.clear();
            rs.process(&chunk, &mut buf16);
            dets.clear();
            if let Err(e) = det.feed(&buf16, &mut dets) {
                failures += 1;
                if failures <= 3 {
                    log::warn!("uyandırma işleme hatası: {e}");
                }
                det.reset();
                continue;
            }
            if let Some(d) = dets.first() {
                on_wake(d.score);
            }
            if last_stat.elapsed() >= Duration::from_secs(60) {
                last_stat = Instant::now();
                let (p10, p50, p90) = det.gate_percentiles();
                log::info!(
                    "uyandırma istatistiği: {} çerçeve, {} etkin (%{:.0}), taban {:.0} dB, düzey p10/p50/p90 {:.0}/{:.0}/{:.0} dB",
                    det.frames,
                    det.active_frames,
                    100.0 * det.active_frames as f64 / det.frames.max(1) as f64,
                    det.gate_floor_db(),
                    p10,
                    p50,
                    p90
                );
            }
        }
        log::info!("uyandırma iş parçacığı kapandı");
    })?;
    Ok(WakeHandle { ctl, join: Some(join) })
}

// ---------------------------------------------------------------------------
// Metin başındaki uyandırma ifadesini kırpma
// ---------------------------------------------------------------------------

fn norm_word(w: &str) -> String {
    w.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'ı' => 'i',
            'ü' | 'ö' => 'o',
            'ş' => 's',
            'ç' => 'c',
            'ğ' => 'g',
            c => c,
        })
        .collect()
}

fn is_hey(w: &str) -> bool {
    matches!(w, "hey" | "hay" | "he" | "hei" | "ey" | "hi" | "eyy" | "heyy" | "hayy" | "hej" | "ay")
}

fn is_ultron(w: &str) -> bool {
    // ultron, altron, ultrin, ultrun, oltron, ultrone ... ("ultra", "ultrason" kırpılmaz)
    ["ultr", "altr", "oltr"]
        .iter()
        .any(|p| w.strip_prefix(p).is_some_and(|r| matches!(r, "on" | "un" | "in" | "one" | "une" | "ine" | "n" | "an")))
}

/// Whisper çıktısının başında "Hey Ultron"/"Altron" gibi bir ifade kaldıysa onu (ve ardındaki
/// noktalama/boşluğu) kırpar.
pub fn strip_wake_phrase(text: &str) -> String {
    let t = text.trim_start();
    let mut idx = 0usize;
    let mut words: Vec<(usize, usize)> = Vec::new(); // (başlangıç, bitiş) bayt
    let bytes = t.as_bytes();
    while idx < bytes.len() && words.len() < 3 {
        while idx < t.len() && !t[idx..].chars().next().is_some_and(|c| c.is_alphanumeric()) {
            idx += t[idx..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
        if idx >= t.len() {
            break;
        }
        let st = idx;
        while idx < t.len() && t[idx..].chars().next().is_some_and(|c| c.is_alphanumeric()) {
            idx += t[idx..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
        words.push((st, idx));
    }
    let w: Vec<String> = words.iter().map(|&(a, b)| norm_word(&t[a..b])).collect();
    let cut = if w.len() >= 2 && is_hey(&w[0]) && is_ultron(&w[1]) {
        Some(words[1].1)
    } else if !w.is_empty() && is_ultron(&w[0]) {
        Some(words[0].1)
    } else {
        None
    };
    match cut {
        Some(c) => t[c..].trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '.' | '!' | '?' | ':' | ';' | '-' | '—' | '…')).to_string(),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tetikleme_esik_ve_ardisik_cerceve() {
        let mut t = Trigger::new(Sensitivity::Medium); // 0.80, 2 çerçeve
        assert!(!t.feed(Some(0.9)));
        assert!(!t.feed(Some(0.5))); // seri bozuldu
        assert!(!t.feed(Some(0.9)));
        assert!(t.feed(Some(0.95)));
        // bekleme süresinde tetiklenmez
        for _ in 0..19 {
            assert!(!t.feed(Some(0.99)));
        }
        assert!(!t.feed(Some(0.99)));
        assert!(t.feed(Some(0.99)));
    }

    #[test]
    fn kapali_kapi_skor_vermez_seriyi_keser() {
        let mut t = Trigger::new(Sensitivity::Medium);
        assert!(!t.feed(Some(0.9)));
        assert!(!t.feed(None));
        assert!(!t.feed(Some(0.9)));
        assert!(t.feed(Some(0.9)));
    }

    #[test]
    fn hassasiyet_degisince_seri_sifirlanir() {
        let mut t = Trigger::new(Sensitivity::Low);
        assert!(!t.feed(Some(0.95)));
        t.set_sensitivity(Sensitivity::High);
        assert!(!t.feed(Some(0.7)));
        assert!(t.feed(Some(0.7)));
        assert_eq!(Sensitivity::from_name("yuksek"), Sensitivity::High);
        assert_eq!(Sensitivity::from_name("saçma"), Sensitivity::Medium);
    }

    #[test]
    fn kapi_sessizlikte_kapali_konusmada_acik_ve_bekler() {
        let mut g = Gate::new();
        for _ in 0..40 {
            assert!(!g.feed(-72.0));
        }
        assert!(g.feed(-30.0)); // konuşma
        for _ in 0..31 {
            assert!(g.feed(-72.0)); // bekleme süresi (hang)
        }
        assert!(!g.feed(-72.0));
    }

    #[test]
    fn kapi_surekli_gurultuye_uyum_saglar() {
        let mut g = Gate::new();
        // Sabit -45 dB gürültü: taban yükselir, kapı kapanır.
        let mut last = true;
        for _ in 0..60 {
            last = g.feed(-45.0);
        }
        assert!(!last);
        assert!(g.feed(-25.0));
    }

    #[test]
    fn yeniden_ornekleyici_48k_ve_44k() {
        for rate in [48_000u32, 44_100, 16_000, 32_000] {
            let mut rs = StreamResampler::new(rate, 16_000);
            let n = rate as usize * 2;
            let x: Vec<f32> = (0..n).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / rate as f32).sin()).collect();
            let mut out = Vec::new();
            // parça parça besle
            for c in x.chunks(rate as usize / 100) {
                rs.process(c, &mut out);
            }
            assert!((out.len() as i64 - 32_000).abs() < 80, "{rate}: {}", out.len());
            let tail = &out[out.len() / 2..];
            let peak = tail.iter().cloned().fold(0.0f32, |a, b| a.max(b.abs()));
            assert!((peak - 0.5).abs() < 0.03, "{rate}: tepe {peak}");
        }
    }

    #[test]
    fn yeniden_ornekleyici_nyquist_ustunu_bastirir() {
        let rate = 48_000u32;
        let mut rs = StreamResampler::new(rate, 16_000);
        let x: Vec<f32> = (0..96_000).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 12_000.0 * i as f32 / rate as f32).sin()).collect();
        let mut out = Vec::new();
        rs.process(&x, &mut out);
        let peak = out[out.len() / 2..].iter().cloned().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(peak < 0.05, "{peak}");
    }

    #[test]
    fn duraklatma_kayit_sirasinda_ve_1_5_sn_sonra() {
        // kayıt sürerken
        assert!(paused_now(true, 100, 0));
        // kayıt bitti, bekleme süresi (resume_at = 1600) dolmadı
        assert!(paused_now(false, 1000, 1600));
        assert!(paused_now(false, 1599, 1600));
        // süre doldu
        assert!(!paused_now(false, 1600, 1600));
        assert!(!paused_now(false, 5000, 1600));
    }

    #[test]
    fn motor_sessizlik_ve_gurultude_tetiklemez() {
        let mut d = Detector::new(Sensitivity::High).unwrap();
        let mut out = Vec::new();
        // 6 sn sessizlik + 6 sn beyaz gürültü (basit LCG)
        d.feed(&vec![0.0f32; 16_000 * 6], &mut out).unwrap();
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..16_000 * 6)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((seed >> 16) as f32 / 65536.0 - 0.5) * 0.2
            })
            .collect();
        d.feed(&noise, &mut out).unwrap();
        assert!(out.is_empty());
        assert!(d.frames >= 140);
        // Sessizlikte gömme hattı çalışmaz (kapı kapalı), gürültüde çalışır.
        assert!(d.active_frames < d.frames);
    }

    #[test]
    fn metin_basi_kirpma() {
        assert_eq!(strip_wake_phrase("Hey Ultron, bugün hava güzel."), "bugün hava güzel.");
        assert_eq!(strip_wake_phrase("Hey Altron bugün hava güzel"), "bugün hava güzel");
        assert_eq!(strip_wake_phrase("hey, ultron! Merhaba"), "Merhaba");
        assert_eq!(strip_wake_phrase("Ultron. Selam"), "Selam");
        assert_eq!(strip_wake_phrase("Hey Ultrın, yaz"), "yaz");
        assert_eq!(strip_wake_phrase("Bugün hava güzel"), "Bugün hava güzel");
        assert_eq!(strip_wake_phrase("Hey Ultron"), "");
        // ilgisiz "hey" kırpılmaz
        assert_eq!(strip_wake_phrase("Hey arkadaşım nasılsın"), "Hey arkadaşım nasılsın");
        assert_eq!(strip_wake_phrase(""), "");
    }
}
