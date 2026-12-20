//! Mikrofon yakalama (cpal), 16 kHz mono'ya çevirme (rubato), seviye kovaları ve WAV okuma.

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const TARGET_RATE: u32 = 16_000;
/// Tek kayıt için üst sınır (dakika).
pub const MAX_RECORD_SECS: u64 = 5 * 60;

// ---------------------------------------------------------------------------
// Seviye kovaları (16 frekans kovası, 0..1)
// ---------------------------------------------------------------------------

pub const BANDS: usize = 16;
const FFT_N: usize = 1024;

pub struct LevelState {
    floor_db: [f32; BANDS],
    window: Vec<f32>,
    primed: bool,
}

impl Default for LevelState {
    fn default() -> Self {
        let window = (0..FFT_N)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FFT_N as f32).cos())
            .collect();
        Self { floor_db: [-90.0; BANDS], window, primed: false }
    }
}

fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f32::consts::PI / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        let mut i = 0;
        while i < n {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (a, b) = (i + k, i + k + len / 2);
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let ncr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = ncr;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// Kovanın bin aralıkları: 90 Hz–7 kHz arası logaritmik.
fn band_edges(rate: u32) -> [usize; BANDS + 1] {
    let nyq = rate as f32 / 2.0;
    let (lo, hi) = (90.0f32, 7000.0f32.min(nyq * 0.95));
    let bin_hz = rate as f32 / FFT_N as f32;
    let mut e = [0usize; BANDS + 1];
    let mut prev = 1usize;
    for (i, slot) in e.iter_mut().enumerate() {
        let f = lo * (hi / lo).powf(i as f32 / BANDS as f32);
        let b = ((f / bin_hz).round() as usize).clamp(1, FFT_N / 2 - 1);
        *slot = b.max(prev);
        prev = *slot;
    }
    e
}

/// Son `FFT_N` örnekten 16 kova hesaplar (gürültü tabanı uyarlamalı, logaritmik).
pub fn compute_levels(samples: &[f32], rate: u32, st: &mut LevelState) -> [f32; BANDS] {
    let mut re = vec![0.0f32; FFT_N];
    let mut im = vec![0.0f32; FFT_N];
    let n = samples.len().min(FFT_N);
    let tail = &samples[samples.len() - n..];
    for (i, s) in tail.iter().enumerate() {
        re[FFT_N - n + i] = s * st.window[FFT_N - n + i];
    }
    fft(&mut re, &mut im);
    let edges = band_edges(rate);
    let mut out = [0.0f32; BANDS];
    for b in 0..BANDS {
        let (lo, hi) = (edges[b], edges[b + 1].max(edges[b] + 1));
        let mut peak = 0.0f32;
        for k in lo..hi.min(FFT_N / 2) {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt();
            peak = peak.max(mag);
        }
        // Hann pencereli tam ölçekli sinüs ≈ FFT_N/4 genlik verir.
        let amp = peak / (FFT_N as f32 / 4.0);
        let db = (20.0 * (amp + 1e-7).log10()).max(-80.0);
        if !st.primed || db < st.floor_db[b] {
            st.floor_db[b] = db;
        } else {
            st.floor_db[b] += 0.03; // taban yavaşça yükselir (dB/çağrı)
        }
        let rel = db - (st.floor_db[b] + 8.0);
        out[b] = (rel / 32.0).clamp(0.0, 1.0);
    }
    st.primed = true;
    out
}

// ---------------------------------------------------------------------------
// WAV okuma/yazma (PCM16/24/32, float32; her kanal sayısı)
// ---------------------------------------------------------------------------

/// (biçim etiketi, kanal, hız, bit derinliği)
type WavFmt = (u16, u16, u32, u16);

/// WAV dosyasını mono f32'ye çevirir; (örnekler, örnekleme hızı) döner.
pub fn read_wav(path: &std::path::Path) -> Result<(Vec<f32>, u32)> {
    let data = std::fs::read(path).with_context(|| format!("WAV okunamadı: {}", path.display()))?;
    parse_wav(&data)
}

pub fn parse_wav(data: &[u8]) -> Result<(Vec<f32>, u32)> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(anyhow!("geçerli bir WAV değil"));
    }
    let mut fmt: Option<WavFmt> = None;
    let mut pcm: Option<&[u8]> = None;
    let mut pos = 12;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]) as usize;
        let body = pos + 8;
        let end = (body + size).min(data.len());
        if id == b"fmt " && end - body >= 16 {
            let b = &data[body..end];
            let mut tag = u16::from_le_bytes([b[0], b[1]]);
            let ch = u16::from_le_bytes([b[2], b[3]]);
            let rate = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            if rate == 0 {
                return Err(anyhow!("WAV örnekleme hızı geçersiz (0)"));
            }
            let bits = u16::from_le_bytes([b[14], b[15]]);
            if tag == 0xFFFE && b.len() >= 26 {
                tag = u16::from_le_bytes([b[24], b[25]]);
            }
            fmt = Some((tag, ch, rate, bits));
        } else if id == b"data" {
            pcm = Some(&data[body..end]);
        }
        pos = body + size + (size & 1);
    }
    let (tag, ch, rate, bits) = fmt.ok_or_else(|| anyhow!("fmt bölümü yok"))?;
    let pcm = pcm.ok_or_else(|| anyhow!("data bölümü yok"))?;
    let ch = ch.max(1) as usize;
    let bps = (bits / 8) as usize;
    if bps == 0 {
        return Err(anyhow!("desteklenmeyen bit derinliği"));
    }
    let frames = pcm.len() / (bps * ch);
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut acc = 0.0f32;
        for c in 0..ch {
            let o = (f * ch + c) * bps;
            let s = &pcm[o..o + bps];
            let v = match (tag, bits) {
                (1, 8) => (s[0] as f32 - 128.0) / 128.0,
                (1, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
                (1, 24) => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
                (1, 32) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
                (3, 32) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                _ => return Err(anyhow!("desteklenmeyen WAV biçimi (tag {tag}, {bits} bit)")),
            };
            acc += v;
        }
        out.push(acc / ch as f32);
    }
    Ok((out, rate))
}

/// Mono 16 bit WAV yazar (yalnız testler için).
#[cfg(test)]
pub fn write_wav_i16(path: &std::path::Path, samples: &[f32], rate: u32) -> Result<()> {
    let mut b = Vec::with_capacity(44 + samples.len() * 2);
    let data_len = (samples.len() * 2) as u32;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    std::fs::write(path, b)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 16 kHz'e çevirme
// ---------------------------------------------------------------------------

pub fn resample_to_16k(samples: &[f32], rate: u32) -> Result<Vec<f32>> {
    if rate == TARGET_RATE || samples.is_empty() {
        return Ok(samples.to_vec());
    }
    use audioadapter_buffers::direct::InterleavedSlice;
    use rubato::{Fft, FixedSync, Resampler, WindowFunction};
    let mut r = Fft::<f32>::new_custom(
        rate as usize,
        TARGET_RATE as usize,
        1024,
        1,
        1,
        WindowFunction::BlackmanHarris2,
        FixedSync::Both,
    )
    .map_err(|e| anyhow!("yeniden örnekleyici kurulamadı: {e}"))?;
    let input = InterleavedSlice::new(samples, 1, samples.len()).map_err(|e| anyhow!("{e}"))?;
    let out = r
        .process_all(&input, samples.len(), None)
        .map_err(|e| anyhow!("yeniden örnekleme hatası: {e}"))?;
    Ok(out.take_data())
}

// ---------------------------------------------------------------------------
// Kaydedici
// ---------------------------------------------------------------------------

/// Gerçek örnekleme hızına göre örnek üst sınırı (kayıt süre sınırı + 10 sn pay).
pub fn max_samples(rate: u32) -> usize {
    (MAX_RECORD_SECS as usize + 10) * rate as usize
}

#[derive(Default)]
struct Shared {
    /// Bu kadar örnekten sonra gelenler atılır (`max_samples`).
    cap: std::sync::atomic::AtomicUsize,
    samples: Mutex<Vec<f32>>,
    got_first: AtomicBool,
    error: Mutex<Option<String>>,
    /// Ortak (sürekli açık) akışta kayıt yokken `true`: örnekler birikmez, yalnız halkaya/uyandırmaya gider.
    idle: AtomicBool,
    /// Son ~1 sn (ön tampon): kayıt başlarken uyandırma ifadesinden sonrası buradan alınır.
    ring: Mutex<Vec<f32>>,
    ring_cap: std::sync::atomic::AtomicUsize,
    /// Uyandırma iş parçacığına giden yerel hızdaki mono parçalar.
    wake_tx: Mutex<Option<crossbeam_channel::Sender<Vec<f32>>>>,
}

enum Source {
    Mic(#[allow(dead_code)] cpal::Stream),
    Fake,
    /// Ortak akıştan yapılan kayıt: düşünce kayıt durur, örnekler atılır.
    Hub(HubGuard),
}

struct HubGuard(Arc<Shared>);

impl Drop for HubGuard {
    fn drop(&mut self) {
        self.0.idle.store(true, Ordering::SeqCst);
        self.0.samples.lock().clear();
    }
}

pub struct Recorder {
    _src: Source,
    shared: Arc<Shared>,
    pub rate: u32,
}

/// Seçili mikrofon adı (boş = varsayılan) için cihazı bulur.
fn pick_device(name: &str) -> Result<cpal::Device> {
    let host = cpal::default_host();
    if !name.is_empty()
        && let Ok(devs) = host.input_devices()
    {
        for d in devs {
            if d.description().map(|x| x.name() == name).unwrap_or(false) {
                return Ok(d);
            }
        }
        log::warn!("seçili mikrofon bulunamadı, varsayılan kullanılacak");
    }
    host.default_input_device().ok_or_else(|| anyhow!("mikrofon bulunamadı"))
}

pub fn list_microphones() -> Vec<String> {
    let host = cpal::default_host();
    let mut v: Vec<String> = host
        .input_devices()
        .map(|it| it.filter_map(|d| d.description().ok().map(|x| x.name().to_string())).collect())
        .unwrap_or_default();
    v.sort();
    v.dedup();
    v
}

fn push_mono<T: Copy>(shared: &Shared, data: &[T], channels: usize, conv: impl Fn(T) -> f32) {
    let idle = shared.idle.load(Ordering::Acquire);
    let ring_cap = shared.ring_cap.load(Ordering::Relaxed);
    let tx = shared.wake_tx.lock().clone();
    if idle && ring_cap == 0 && tx.is_none() {
        return;
    }
    let mono: Vec<f32> = if channels <= 1 {
        data.iter().map(|&s| conv(s)).collect()
    } else {
        data.chunks_exact(channels).map(|f| f.iter().map(|&s| conv(s)).sum::<f32>() / channels as f32).collect()
    };
    if let Some(tx) = tx {
        let _ = tx.try_send(mono.clone());
    }
    if ring_cap > 0 {
        // Halka kilidi altında kayıt durumu yeniden okunur: `begin_capture` ile atomik (örnek kaybı/çiftlenmesi yok).
        let mut r = shared.ring.lock();
        r.extend_from_slice(&mono);
        if r.len() > ring_cap {
            let d = r.len() - ring_cap;
            r.drain(..d);
        }
        if shared.idle.load(Ordering::SeqCst) {
            return;
        }
        let mut buf = shared.samples.lock();
        if buf.len() >= shared.cap.load(Ordering::Relaxed) {
            return;
        }
        buf.extend_from_slice(&mono);
        drop(buf);
        drop(r);
        shared.got_first.store(true, Ordering::Release);
        return;
    }
    if idle {
        return;
    }
    let mut buf = shared.samples.lock();
    if buf.len() >= shared.cap.load(Ordering::Relaxed) {
        return;
    }
    buf.extend_from_slice(&mono);
    drop(buf);
    shared.got_first.store(true, Ordering::Release);
}


/// cpal giriş akışını açar. `shared_idle`: ortak (sürekli açık) akış için başta kayıt dışı.
fn open_stream(device_name: &str, shared_idle: bool) -> Result<(cpal::Stream, Arc<Shared>, u32)> {
    use cpal::SampleFormat as F;
    let dev = pick_device(device_name)?;
    let cfg = dev.default_input_config().context("mikrofon ayarı alınamadı")?;
    let rate = cfg.sample_rate();
    let ch = cfg.channels() as usize;
    let fmt = cfg.sample_format();
    let shared = Arc::new(Shared::default());
    shared.cap.store(max_samples(rate), Ordering::Relaxed);
    shared.idle.store(shared_idle, Ordering::SeqCst);
    let sc: cpal::StreamConfig = cfg.into();
    let err_shared = shared.clone();
    let on_err = move |e: cpal::Error| {
        // Xrun (tampon taşması/boşalması) yalnız kısa bir ses aksamasıdır;
        // WASAPI bunu akış açılırken de bildirir. Kaydı bitirmez.
        if is_benign_stream_error(e.kind()) {
            log::debug!("ses akışı uyarısı (yoksayıldı): {e}");
            return;
        }
        log::warn!("ses akışı hatası: {e}");
        *err_shared.error.lock() = Some(e.to_string());
    };
    let s = shared.clone();
    let stream = match fmt {
        F::F32 => dev.build_input_stream(sc, move |d: &[f32], _: &_| push_mono(&s, d, ch, |x| x), on_err, None),
        F::I16 => dev.build_input_stream(
            sc,
            move |d: &[i16], _: &_| push_mono(&s, d, ch, |x| x as f32 / 32768.0),
            on_err,
            None,
        ),
        F::I32 => dev.build_input_stream(
            sc,
            move |d: &[i32], _: &_| push_mono(&s, d, ch, |x| x as f32 / 2_147_483_648.0),
            on_err,
            None,
        ),
        F::U16 => dev.build_input_stream(
            sc,
            move |d: &[u16], _: &_| push_mono(&s, d, ch, |x| (x as f32 - 32768.0) / 32768.0),
            on_err,
            None,
        ),
        other => return Err(anyhow!("desteklenmeyen örnek biçimi: {other}")),
    }
    .map_err(|e| anyhow!("mikrofon açılamadı: {e}"))?;
    stream.play().map_err(|e| anyhow!("mikrofon başlatılamadı: {e}"))?;
    Ok((stream, shared, rate))
}

/// Sürekli açık ortak mikrofon akışı: uyandırma iş parçacığını besler, kayıtlar buradan başlar.
pub struct MicHub {
    shared: Arc<Shared>,
    _src: HubSrc,
    pub rate: u32,
}

#[allow(dead_code)]
enum HubSrc {
    Mic(cpal::Stream),
    Fake(Arc<AtomicBool>),
}

impl Drop for HubSrc {
    fn drop(&mut self) {
        if let HubSrc::Fake(stop) = self {
            stop.store(true, Ordering::SeqCst);
        }
    }
}

impl MicHub {
    pub fn open(device_name: &str, wake_tx: Option<crossbeam_channel::Sender<Vec<f32>>>) -> Result<MicHub> {
        let (stream, shared, rate) = open_stream(device_name, true)?;
        shared.ring_cap.store(rate as usize, Ordering::Relaxed);
        *shared.wake_tx.lock() = wake_tx;
        Ok(MicHub { shared, _src: HubSrc::Mic(stream), rate })
    }

    /// Test: WAV'ı gerçek zamanlı sürekli akış olarak besler; bitince sessizlik gönderir.
    pub fn open_fake(samples: Vec<f32>, rate: u32, wake_tx: Option<crossbeam_channel::Sender<Vec<f32>>>) -> MicHub {
        let shared = Arc::new(Shared::default());
        shared.cap.store(max_samples(rate), Ordering::Relaxed);
        shared.idle.store(true, Ordering::SeqCst);
        shared.ring_cap.store(rate as usize, Ordering::Relaxed);
        *shared.wake_tx.lock() = wake_tx;
        let stop = Arc::new(AtomicBool::new(false));
        let (sh, st) = (shared.clone(), stop.clone());
        std::thread::spawn(move || {
            let step = (rate / 100) as usize; // 10 ms
            let t0 = std::time::Instant::now();
            let mut i = 0usize;
            let zeros = vec![0.0f32; step];
            while !st.load(Ordering::SeqCst) {
                let due = (t0.elapsed().as_secs_f64() * rate as f64) as usize;
                while i + step <= due && !st.load(Ordering::SeqCst) {
                    if i + step <= samples.len() {
                        push_mono(&sh, &samples[i..i + step], 1, |x| x);
                    } else {
                        push_mono(&sh, &zeros, 1, |x| x);
                    }
                    i += step;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        MicHub { shared, _src: HubSrc::Fake(stop), rate }
    }

    pub fn take_error(&self) -> Option<String> {
        self.shared.error.lock().take()
    }

    /// Kaydı ortak akıştan başlatır; `preroll_secs` kadar geçmiş ses kayda dahil edilir.
    pub fn begin_capture(&self, preroll_secs: f32) -> Recorder {
        let sh = self.shared.clone();
        {
            // Kilit sırası geri çağrıyla aynı (halka → örnekler); `idle` kilitler altında kapatılır.
            let ring = sh.ring.lock();
            let mut buf = sh.samples.lock();
            buf.clear();
            let n = ((preroll_secs * self.rate as f32) as usize).min(ring.len());
            buf.extend_from_slice(&ring[ring.len() - n..]);
            sh.idle.store(false, Ordering::SeqCst);
        }
        sh.got_first.store(true, Ordering::Release);
        Recorder { _src: Source::Hub(HubGuard(sh.clone())), shared: sh, rate: self.rate }
    }
}

impl Recorder {
    /// Mikrofonu açar ve kaydı başlatır.
    pub fn start_mic(device_name: &str) -> Result<Recorder> {
        let (stream, shared, rate) = open_stream(device_name, false)?;
        shared.samples.lock().reserve(rate as usize * 30);
        Ok(Recorder { _src: Source::Mic(stream), shared, rate })
    }


    /// Test için: sesi bir WAV'dan sağlar (kayıt başlar başlamaz tüm örnekler hazırdır).
    pub fn start_fake(samples: &[f32], rate: u32) -> Recorder {
        let shared = Arc::new(Shared::default());
        shared.cap.store(usize::MAX, Ordering::Relaxed);
        shared.samples.lock().extend_from_slice(samples);
        shared.got_first.store(true, Ordering::Release);
        Recorder { _src: Source::Fake, shared, rate }
    }

    pub fn got_first_sample(&self) -> bool {
        self.shared.got_first.load(Ordering::Acquire)
    }

    pub fn take_error(&self) -> Option<String> {
        self.shared.error.lock().take()
    }

    pub fn duration_secs(&self) -> f32 {
        self.shared.samples.lock().len() as f32 / self.rate.max(1) as f32
    }

    /// Kayıttaki toplam örnek sayısı (yerel hızda).
    pub fn len(&self) -> usize {
        self.shared.samples.lock().len()
    }

    /// `from` örneğinden sonra gelenlerin düzeyi (dBFS, RMS); örnek yoksa `None`.
    pub fn level_db_since(&self, from: usize) -> Option<f32> {
        let b = self.shared.samples.lock();
        if b.len() <= from {
            return None;
        }
        let x = &b[from..];
        let e = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
        Some(10.0 * (e + 1e-12).log10())
    }

    /// Bir örnek aralığı (başlama tonu) hariç, kayıttaki en yüksek ~30 ms çerçevenin düzeyi.
    pub fn max_frame_db_excluding(&self, skip: Option<(usize, usize)>) -> f32 {
        let b = self.shared.samples.lock();
        let n = (self.rate as usize / 33).max(1);
        b.chunks(n)
            .enumerate()
            .filter(|(i, c)| match skip {
                Some((s, e)) => {
                    let (c0, c1) = (i * n, i * n + c.len());
                    c1 <= s || c0 >= e
                }
                None => true,
            })
            .map(|(_, c)| 10.0 * (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32 + 1e-12).log10())
            .fold(-120.0, f32::max)
    }

    /// Son `FFT_N` örnek (seviye ölçümü için).
    pub fn tail(&self) -> Vec<f32> {
        let b = self.shared.samples.lock();
        b[b.len().saturating_sub(FFT_N)..].to_vec()
    }

    /// Akışı kapatır, tüm kaydı 16 kHz mono olarak verir.
    pub fn finish(self) -> Result<Vec<f32>> {
        let rate = self.rate;
        // Önce akışı durdur (son geri çağrının örnekleri kaybolmasın), sonra örnekleri al.
        let samples = match self._src {
            Source::Hub(g) => {
                let s = std::mem::take(&mut *self.shared.samples.lock());
                drop(g);
                s
            }
            other => {
                drop(other);
                std::mem::take(&mut *self.shared.samples.lock())
            }
        };
        resample_to_16k(&samples, rate)
    }
}

/// Kaydı sonlandırmaması gereken, geçici akış uyarıları.
fn is_benign_stream_error(kind: cpal::ErrorKind) -> bool {
    matches!(kind, cpal::ErrorKind::Xrun)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xrun_kaydi_bitirmez_cihaz_kaybi_bitirir() {
        assert!(is_benign_stream_error(cpal::ErrorKind::Xrun));
        assert!(!is_benign_stream_error(cpal::ErrorKind::DeviceNotAvailable));
    }

    fn sine(freq: f32, rate: u32, n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin()).collect()
    }

    #[test]
    fn sessizlik_sifira_yakin() {
        let mut st = LevelState::default();
        let silence = vec![0.0001f32; 2048];
        let mut l = [0.0; BANDS];
        for _ in 0..5 {
            l = compute_levels(&silence, 48_000, &mut st);
        }
        assert!(l.iter().all(|&x| x < 0.05), "{l:?}");
    }

    #[test]
    fn ton_dogru_kovayi_yakar() {
        let mut st = LevelState::default();
        let mut seed = 12345u32;
        let quiet: Vec<f32> = (0..2048)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((seed >> 16) as f32 / 65536.0 - 0.5) * 0.001
            })
            .collect();
        for _ in 0..10 {
            compute_levels(&quiet, 48_000, &mut st);
        }
        let tone = sine(1000.0, 48_000, 2048, 0.5);
        let l = compute_levels(&tone, 48_000, &mut st);
        let (imax, vmax) = l.iter().cloned().enumerate().fold((0, 0.0), |a, (i, v)| if v > a.1 { (i, v) } else { a });
        let edges = band_edges(48_000);
        let bin = (1000.0 / (48_000.0 / FFT_N as f32)).round() as usize;
        assert!(edges[imax] <= bin + 1 && bin <= edges[imax + 1] + 1, "kova {imax}, değer {vmax}");
        assert!(vmax > 0.6, "{l:?}");
        assert!(l.iter().all(|&x| (0.0..=1.0).contains(&x)));
    }

    #[test]
    fn ornek_siniri_gercek_hizdan_hesaplanir() {
        assert_eq!(max_samples(48_000), 310 * 48_000);
        assert_eq!(max_samples(96_000), 310 * 96_000); // 96 kHz mikrofon 155 sn'de kesilmez
        assert!(max_samples(96_000) as u64 / 96_000 >= MAX_RECORD_SECS);
        let sh = Shared::default();
        sh.cap.store(10, Ordering::Relaxed);
        push_mono(&sh, &[0.5f32; 8], 1, |x| x);
        push_mono(&sh, &[0.5f32; 8], 1, |x| x);
        push_mono(&sh, &[0.5f32; 8], 1, |x| x);
        assert_eq!(sh.samples.lock().len(), 16); // sınıra ulaşınca durur
    }

    #[test]
    fn kisa_girdi_cokmez() {
        let mut st = LevelState::default();
        let l = compute_levels(&[0.1, 0.2, 0.3], 16_000, &mut st);
        assert_eq!(l.len(), BANDS);
        let l = compute_levels(&[], 44_100, &mut st);
        assert_eq!(l.len(), BANDS);
    }

    #[test]
    fn wav_gidis_donus() {
        let s = sine(440.0, 16_000, 1600, 0.5);
        let p = std::env::temp_dir().join("fisilti-test.wav");
        write_wav_i16(&p, &s, 16_000).unwrap();
        let (r, rate) = read_wav(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(rate, 16_000);
        assert_eq!(r.len(), 1600);
        assert!((r[10] - s[10]).abs() < 0.001);
    }

    #[test]
    fn yeniden_ornekleme_uzunlugu() {
        let s = sine(300.0, 48_000, 48_000, 0.5);
        let r = resample_to_16k(&s, 48_000).unwrap();
        assert!((r.len() as i64 - 16_000).abs() < 40, "{}", r.len());
        let s2 = sine(300.0, 44_100, 44_100, 0.5);
        let r2 = resample_to_16k(&s2, 44_100).unwrap();
        assert!((r2.len() as i64 - 16_000).abs() < 40, "{}", r2.len());
    }

    #[test]
    fn bozuk_wav_hata_verir() {
        assert!(parse_wav(b"nope").is_err());
    }
}
