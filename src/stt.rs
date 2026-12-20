//! Konuşmadan metne: whisper.cpp (Vulkan), model indirme ve halüsinasyon süzgeci.

use anyhow::{Context, Result, anyhow};
use crossbeam_channel::{Receiver, Sender};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

/// Bundan kısa kayıtlar hiç çevrilmez.
pub const MIN_SECS: f32 = 0.3;

// ---------------------------------------------------------------------------
// Halüsinasyon süzgeci
// ---------------------------------------------------------------------------

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whisper'ın sessizlikte uydurduğu bilinen kalıplar (normalize edilmiş, tam eşleşme).
const EXACT_HALLUCINATIONS: &[&str] = &[
    "altyazı mk",
    "altyazı m k",
    "altyazılar mk",
    "türkçe altyazı mk",
    "izlediğiniz için teşekkürler",
    "izlediğiniz için teşekkür ederim",
    "i̇zlediğiniz için teşekkürler",
    "thanks for watching",
    "thank you for watching",
    "bir sonraki videoda görüşmek üzere",
    "abone olmayı unutmayın",
    "abone olun",
    "müzik",
    "music",
    "sessizlik",
    "silence",
    "amaraorg altyazıları topluluğu tarafından hazırlanmıştır",
    "subtitles by the amaraorg community",
];

/// Metin içinde geçince tamamen atılan parçalar.
const SUBSTRING_HALLUCINATIONS: &[&str] = &["altyazı m.k.", "altyazı m.k", "amara.org"];

/// `s`'in küçük harfli hâli ve her küçük harf baytının özgün dizgedeki karakter başlangıcı.
/// (Küçük harfe çevirme bayt uzunluğunu değiştirebilir; ofsetler bu eşlemeyle taşınır.)
fn lower_with_map(s: &str) -> (String, Vec<usize>) {
    let mut lower = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        let before = lower.len();
        lower.extend(c.to_lowercase());
        map.extend(std::iter::repeat_n(i, lower.len() - before));
    }
    (lower, map)
}

/// `pat` (küçük harfli) geçen yerleri büyük/küçük harf duyarsız siler; ofsetler karakter
/// sınırlarında kalır, panik olmaz.
fn remove_ci(t: &str, pat: &str) -> String {
    let mut cur = t.to_string();
    // Her turda en az bir bayt silinir; sonlu.
    for _ in 0..16 {
        let (lower, map) = lower_with_map(&cur);
        let Some(i) = lower.find(pat) else { break };
        let last = i + pat.len() - 1;
        let start = map[i];
        // Eşleşmenin son baytını içeren karakterin sonu.
        let end_char_start = map[last];
        let end = cur[end_char_start..].chars().next().map(|c| end_char_start + c.len_utf8()).unwrap_or(cur.len());
        cur.replace_range(start..end, "");
    }
    cur
}

/// Çıktıyı temizler; yazılmaya değer bir şey kalmazsa None.
pub fn clean_transcript(raw: &str) -> Option<String> {
    let mut t = raw.trim().to_string();
    for pat in SUBSTRING_HALLUCINATIONS {
        t = remove_ci(&t, pat);
    }
    let t = t.trim().to_string();
    if t.is_empty() {
        return None;
    }
    // Yalnızca [..] / (..) / *..* içeren etiketler (ör. "[Müzik]", "(alkış)").
    let stripped = t.trim_matches(|c: char| c.is_whitespace());
    let wrapped = |a: char, b: char| stripped.starts_with(a) && stripped.ends_with(b);
    if wrapped('[', ']') || wrapped('(', ')') || wrapped('*', '*') || wrapped('♪', '♪') {
        return None;
    }
    let norm = normalize(&t);
    if norm.is_empty() || EXACT_HALLUCINATIONS.contains(&norm.as_str()) {
        return None;
    }
    // Aynı kısa ifadenin takılıp tekrarı ("Teşekkürler. Teşekkürler. ...").
    let words: Vec<&str> = norm.split(' ').collect();
    if words.len() >= 6 {
        let distinct: std::collections::HashSet<&&str> = words.iter().collect();
        if distinct.len() == 1 {
            return None;
        }
    }
    Some(t)
}

/// Kayıt neredeyse dijital sessizse çevirmeye değmez.
pub fn is_silent(samples: &[f32]) -> bool {
    if samples.is_empty() {
        return true;
    }
    let peak = samples.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
    peak < 0.002
}

// ---------------------------------------------------------------------------
// Model indirme
// ---------------------------------------------------------------------------

/// Varsayılan modelin dosyası var ve beklenen boyutta mı? (Özet her açılışta hesaplanmaz;
/// boyut farkı bozuk/yarım dosyayı ele verir ve yeniden indirmeyi başlatır.)
pub fn default_model_ok(path: &Path) -> bool {
    if MODEL_SUSPECT.load(Ordering::Relaxed) {
        return false;
    }
    std::fs::metadata(path).map(|m| size_matches(m.len(), crate::config::MODEL_SIZE)).unwrap_or(false)
}

pub fn size_matches(actual: u64, expected: u64) -> bool {
    actual == expected
}

/// Yarım `.part` dosyasını, başarı ile bitmedikçe siler.
struct PartGuard<'a> {
    path: &'a Path,
    keep: bool,
}

impl Drop for PartGuard<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

/// Modeli geçici dosyaya indirir; boyutu ve SHA-256'yı doğrular, ancak doğruysa yeniden
/// adlandırır (doğrulanmayan `.part` silinir). `progress(0..1)` çağrılır.
pub fn download_model(url: &str, dest: &Path, expected_size: u64, expected_sha256: &str, mut progress: impl FnMut(f32)) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = dest.with_extension("bin.part");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(Duration::from_secs(3600)))
        .build()
        .into();
    let resp = agent.get(url).call().map_err(|e| anyhow!("indirme başlatılamadı: {e}"))?;
    if let Some(t) = resp.body().content_length()
        && t != expected_size
    {
        return Err(anyhow!("sunucu beklenmeyen boyut bildirdi ({t} bayt, beklenen {expected_size})"));
    }
    // Boyut sınırı: beklenenden bir bayt fazlasını okur; fazlası hata.
    let mut reader = resp.into_body().into_reader().take(expected_size + 1);
    let mut guard = PartGuard { path: &tmp, keep: false };
    let mut file = std::fs::File::create(&tmp).context("geçici dosya oluşturulamadı")?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done: u64 = 0;
    let mut last = Instant::now();
    loop {
        let n = reader.read(&mut buf).map_err(|e| anyhow!("indirme kesildi: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if done > expected_size {
            return Err(anyhow!("indirme beklenen boyutu aştı"));
        }
        if last.elapsed() > Duration::from_millis(250) {
            last = Instant::now();
            progress((done as f64 / expected_size as f64) as f32);
        }
    }
    file.flush()?;
    drop(file);
    if done != expected_size {
        return Err(anyhow!("indirme eksik kaldı ({done}/{expected_size} bayt)"));
    }
    let got = format!("{:x}", hasher.finalize());
    if !got.eq_ignore_ascii_case(expected_sha256) {
        return Err(anyhow!("indirilen modelin SHA-256 özeti beklenenle uyuşmuyor"));
    }
    std::fs::rename(&tmp, dest).context("model dosyası yerine konamadı")?;
    guard.keep = true; // rename sonrası .part yok
    MODEL_SUSPECT.store(false, Ordering::Relaxed);
    progress(1.0);
    Ok(())
}

// ---------------------------------------------------------------------------
// Whisper motoru
// ---------------------------------------------------------------------------

impl Loaded {
    /// Metnin Whisper jeton sayısı (sığmıyorsa/başarısızsa `usize::MAX`).
    fn count_tokens(&self, s: &str) -> usize {
        self._ctx.tokenize(s, 512).map(|v| v.len()).unwrap_or(usize::MAX)
    }
}

pub struct Loaded {
    // `state`, `ctx`'ten önce düşürülmeli (alan sırası: önce state).
    state: WhisperState,
    _ctx: WhisperContext,
}

pub fn load_model(path: &Path) -> Result<Loaded> {
    let p = path.to_str().ok_or_else(|| anyhow!("model yolu geçersiz"))?;
    let mut params = WhisperContextParameters::default();
    params.use_gpu(true);
    let ctx = WhisperContext::new_with_params(p, params).map_err(|e| anyhow!("model yüklenemedi: {e}"))?;
    let state = ctx.create_state().map_err(|e| anyhow!("whisper durumu oluşturulamadı: {e}"))?;
    let mut loaded = Loaded { state, _ctx: ctx };
    // Vulkan boru hatları ilk çalıştırmada derlenir (saniyeler sürer); ısınma turu bunu yükleme
    // sırasında yaptırır ki ilk gerçek dikte yavaş olmasın.
    let t = Instant::now();
    let silence = vec![0.0f32; 16_000];
    let _ = transcribe(&mut loaded, &silence, "tr", "");
    log::info!("ısınma turu: {} ms", t.elapsed().as_millis());
    Ok(loaded)
}

/// Çalışan işin kimliği ve iptal sınırı: `CANCEL_UPTO >= CURRENT_JOB` ise çeviri yarıda kesilir.
/// (Işın kimlikleri 1'den başlar; ısınma turu `u64::MAX` kullanır, hiç iptal edilmez.)
static CURRENT_JOB: AtomicU64 = AtomicU64::new(u64::MAX);
static CANCEL_UPTO: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn abort_cb(_data: *mut std::ffi::c_void) -> bool {
    CANCEL_UPTO.load(Ordering::Relaxed) >= CURRENT_JOB.load(Ordering::Relaxed)
}

/// Tek seferlik çeviri. Ham metni (süzülmemiş) döndürür.
pub fn transcribe(m: &mut Loaded, samples: &[f32], language: &str, prompt: &str) -> Result<String> {
    let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    match language {
        "auto" => {
            p.set_language(None);
            p.set_detect_language(true);
        }
        l => p.set_language(Some(l)),
    }
    p.set_translate(false);
    p.set_no_context(true);
    // Ham istem (giriş + ifade satırları) gerçek tokenizer ile ~200 jetona kadar doldurulur.
    let fitted = if prompt.is_empty() || prompt.contains('\0') {
        String::new()
    } else {
        crate::dict::fit(prompt, &|s| m.count_tokens(s), crate::dict::PROMPT_MAX_TOKENS)
    };
    if !fitted.is_empty() {
        p.set_initial_prompt(&fitted);
    }
    p.set_single_segment(true);
    p.set_print_special(false);
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_timestamps(false);
    p.set_suppress_blank(true);
    p.set_suppress_nst(true);
    let threads = std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(4).clamp(2, 6);
    p.set_n_threads(threads);
    // SAFETY: geri çağrı yalnız atomik okur; kullanıcı verisi yok.
    unsafe { p.set_abort_callback(Some(abort_cb)) };
    m.state.full(p, samples).map_err(|e| anyhow!("çeviri başarısız: {e}"))?;
    let mut out = String::new();
    for seg in m.state.as_iter() {
        let s = seg.to_str_lossy().map_err(|e| anyhow!("segment okunamadı: {e}"))?;
        if !out.is_empty() && !out.ends_with(' ') && !s.starts_with(' ') {
            out.push(' ');
        }
        out.push_str(&s);
    }
    Ok(out.trim().to_string())
}

// ---------------------------------------------------------------------------
// Whisper ayrı süreçte
// ---------------------------------------------------------------------------
//
// Vulkan sürücüsü ve ggml arka ucu, model bırakıldıktan sonra bile ~80 MB özel bellek tutar ve
// süreç bitene kadar bırakmaz. Bu yüzden Whisper, `fisilti.exe --stt-worker` alt sürecinde çalışır:
// model boşta bellekten çıkarılınca alt süreç kapanır ve ana süreç ~20 MB'ta kalır.

pub enum SttCmd {
    /// `generation`: yükleme nesil kimliği; eski nesillerin geç gelen sonuçları denetleyicide atılır.
    Load { path: PathBuf, generation: u64 },
    Unload,
    Transcribe { id: u64, samples: Vec<f32>, language: String, prompt: String },
    /// Kimliği `up_to` ve altındaki bütün işleri iptal et (kuyruktakileri at, çalışanı kes).
    Cancel { up_to: u64 },
    Quit,
}

pub enum SttEvent {
    Loaded { ms: u128, generation: u64 },
    LoadFailed { err: String, generation: u64 },
    Unloaded,
    /// `text`: süzülmüş sonuç (None = yazılacak bir şey yok).
    Done { id: u64, text: Option<String>, raw_len: usize, ms: u128 },
    Failed { id: u64, error: String, timed_out: bool },
    /// Çalışan alt süreç beklenmedik biçimde öldü (çöktü/zaman aşımı): model artık yüklü değil.
    WorkerLost,
}

const REQ_LOAD: u8 = 1;
const REQ_TRANSCRIBE: u8 = 2;
const REQ_QUIT: u8 = 3;
const REQ_CANCEL: u8 = 4;
const RES_LOADED: u8 = 1;
const RES_LOAD_FAILED: u8 = 2;
const RES_DONE: u8 = 3;
const RES_FAILED: u8 = 4;
/// Worker çeviri paniğinden sonra modelini bıraktı.
const RES_MODEL_LOST: u8 = 5;

/// Model yükleme (ısınma turu dahil) için en uzun bekleme.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// Çeviri için en uzun bekleme: ses süresi × 2 + 30 sn.
pub fn transcribe_timeout(samples: usize) -> Duration {
    Duration::from_secs_f64(samples as f64 / 16_000.0 * 2.0 + 30.0)
}

fn write_frame(w: &mut impl std::io::Write, tag: u8, payload: &[u8]) -> std::io::Result<()> {
    w.write_all(&[tag])?;
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

fn read_frame(r: &mut impl std::io::Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut h = [0u8; 5];
    r.read_exact(&mut h)?;
    let len = u32::from_le_bytes([h[1], h[2], h[3], h[4]]) as usize;
    if len > 256 * 1024 * 1024 {
        return Err(std::io::Error::other("çerçeve çok büyük"));
    }
    let mut p = vec![0u8; len];
    r.read_exact(&mut p)?;
    Ok((h[0], p))
}

/// `--stt-worker` kipi: stdin'den istek okur, stdout'a yanıt yazar. Model yalnız bu süreçte yaşar.
/// stdin ayrı bir iş parçacığında okunur: iptal çerçevesi çeviri sürerken bile işlenir.
pub fn worker_main() {
    let (req_tx, req_rx) = crossbeam_channel::unbounded::<(u8, Vec<u8>)>();
    std::thread::spawn(move || {
        let mut inp = std::io::stdin().lock();
        while let Ok((tag, payload)) = read_frame(&mut inp) {
            if tag == REQ_CANCEL {
                let up_to = payload.get(0..8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).unwrap_or(0);
                CANCEL_UPTO.fetch_max(up_to, Ordering::Relaxed);
            } else if req_tx.send((tag, payload)).is_err() {
                return;
            }
        }
        // Ana süreç gitti: sürüyorsa çeviriyi kes.
        CANCEL_UPTO.store(u64::MAX - 1, Ordering::Relaxed);
    });
    let mut out = std::io::stdout().lock();
    let mut model: Option<Loaded> = None;
    while let Ok((tag, payload)) = req_rx.recv() {
        match tag {
            REQ_QUIT => break,
            REQ_LOAD => {
                let path = PathBuf::from(String::from_utf8_lossy(&payload).into_owned());
                let t = Instant::now();
                model = None;
                CURRENT_JOB.store(u64::MAX, Ordering::Relaxed);
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load_model(&path)));
                let res = match r {
                    Ok(Ok(m)) => {
                        model = Some(m);
                        write_frame(&mut out, RES_LOADED, &(t.elapsed().as_millis() as u64).to_le_bytes())
                    }
                    Ok(Err(e)) => write_frame(&mut out, RES_LOAD_FAILED, e.to_string().as_bytes()),
                    Err(_) => write_frame(&mut out, RES_LOAD_FAILED, "model yüklenirken beklenmeyen hata".as_bytes()),
                };
                if res.is_err() {
                    break;
                }
            }
            REQ_TRANSCRIBE => {
                let Some(m) = model.as_mut() else {
                    if write_frame(&mut out, RES_FAILED, "model yüklü değil".as_bytes()).is_err() {
                        break;
                    }
                    continue;
                };
                let id = payload.get(0..8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).unwrap_or(0);
                let ll = payload.get(8).copied().unwrap_or(0) as usize;
                let lang = String::from_utf8_lossy(payload.get(9..9 + ll).unwrap_or(b"tr")).into_owned();
                let pl = payload.get(9 + ll..11 + ll).and_then(|b| b.try_into().ok()).map(u16::from_le_bytes).unwrap_or(0) as usize;
                let prompt = String::from_utf8_lossy(payload.get(11 + ll..11 + ll + pl).unwrap_or(b"")).into_owned();
                let samples: Vec<f32> = payload
                    .get(11 + ll + pl..)
                    .unwrap_or(&[])
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect();
                CURRENT_JOB.store(id, Ordering::Relaxed);
                let t = Instant::now();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| transcribe(m, &samples, &lang, &prompt)));
                CURRENT_JOB.store(u64::MAX, Ordering::Relaxed);
                let res = match r {
                    Ok(Ok(raw)) => {
                        let raw_len = raw.chars().count() as u32;
                        let text = clean_transcript(&raw);
                        let mut p = Vec::new();
                        p.extend_from_slice(&(t.elapsed().as_millis() as u64).to_le_bytes());
                        p.extend_from_slice(&raw_len.to_le_bytes());
                        p.push(text.is_some() as u8);
                        p.extend_from_slice(text.unwrap_or_default().as_bytes());
                        write_frame(&mut out, RES_DONE, &p)
                    }
                    Ok(Err(e)) => write_frame(&mut out, RES_FAILED, e.to_string().as_bytes()),
                    Err(_) => {
                        model = None;
                        write_frame(&mut out, RES_MODEL_LOST, "çeviride beklenmeyen hata".as_bytes())
                    }
                };
                if res.is_err() {
                    break;
                }
            }
            _ => {}
        }
    }
}

type Frame = std::io::Result<(u8, Vec<u8>)>;

fn frame_bytes(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(5 + payload.len());
    v.push(tag);
    v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

/// Seçili Turbo dosyası yüklenemedi (boyut doğru ama içerik bozuk olabilir): ayarlarda yeniden indirme açılır.
pub static MODEL_SUSPECT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Child {
    proc: std::process::Child,
    /// Alt sürece yazılacak çerçeveler; ayrı bir yazıcı iş parçacığı boruya yazar (vekil asla bloklanmaz).
    w_tx: Sender<Vec<u8>>,
    /// Alt sürecin yanıtları; ayrı bir okuyucu iş parçacığı doldurur (zaman aşımı için).
    rx: Receiver<Frame>,
    path: PathBuf,
}

impl Child {
    /// Alt süreci başlatır ve modeli yüklemesini ister (yanıt `Proxy::wait_frame` ile beklenir).
    fn spawn(path: &Path) -> Result<Child> {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let exe = std::env::current_exe().context("çalıştırılabilir yol bulunamadı")?;
        let mut proc = Command::new(exe)
            .arg("--stt-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn()
            .context("whisper alt süreci başlatılamadı")?;
        let mut stdin = proc.stdin.take().ok_or_else(|| anyhow!("stdin alınamadı"))?;
        let mut stdout = proc.stdout.take().ok_or_else(|| anyhow!("stdout alınamadı"))?;
        let (tx, rx) = crossbeam_channel::unbounded::<Frame>();
        let (w_tx, w_rx) = crossbeam_channel::unbounded::<Vec<u8>>();
        let started = (|| -> std::io::Result<()> {
            std::thread::Builder::new().name("whisper-okuyucu".into()).spawn(move || {
                loop {
                    let f = read_frame(&mut stdout);
                    let end = f.is_err();
                    if tx.send(f).is_err() || end {
                        break;
                    }
                }
            })?;
            std::thread::Builder::new().name("whisper-yazici".into()).spawn(move || {
                use std::io::Write;
                while let Ok(buf) = w_rx.recv() {
                    if stdin.write_all(&buf).and_then(|_| stdin.flush()).is_err() {
                        break; // alt süreç öldürülünce boru kırılır, iş parçacığı çıkar
                    }
                }
            })?;
            Ok(())
        })();
        let c = Child { proc, w_tx, rx, path: path.to_path_buf() };
        if let Err(e) = started {
            let mut c = c;
            c.kill();
            return Err(anyhow!("iş parçacığı başlatılamadı: {e}"));
        }
        if !c.send(REQ_LOAD, path.to_string_lossy().as_bytes()) {
            let mut c = c;
            c.kill();
            return Err(anyhow!("alt sürece yazılamadı"));
        }
        Ok(c)
    }

    #[cfg(test)]
    fn for_test(proc: std::process::Child, path: PathBuf) -> Child {
        Child { proc, w_tx: crossbeam_channel::unbounded().0, rx: crossbeam_channel::unbounded().1, path }
    }

    fn send(&self, tag: u8, payload: &[u8]) -> bool {
        self.w_tx.send(frame_bytes(tag, payload)).is_ok()
    }

    /// Süreç sona erdi mi (ör. boştayken öldü)?
    fn is_dead(&mut self) -> bool {
        !matches!(self.proc.try_wait(), Ok(None))
    }

    fn kill(&mut self) {
        let _ = self.proc.kill();
        let _ = self.proc.wait();
    }

    /// Kibarca kapatır.
    fn shutdown(mut self) {
        let _ = self.send(REQ_QUIT, &[]);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) {
            if matches!(self.proc.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.kill();
    }
}

fn transcribe_request(id: u64, samples: &[f32], lang: &str, prompt: &str) -> Vec<u8> {
    let prompt = &prompt[..prompt.floor_char_boundary(8200)];
    let mut p = Vec::with_capacity(11 + lang.len() + prompt.len() + samples.len() * 4);
    p.extend_from_slice(&id.to_le_bytes());
    p.push(lang.len() as u8);
    p.extend_from_slice(lang.as_bytes());
    p.extend_from_slice(&(prompt.len() as u16).to_le_bytes());
    p.extend_from_slice(prompt.as_bytes());
    for s in samples {
        p.extend_from_slice(&s.to_le_bytes());
    }
    p
}

/// Bekleyen komutlar: en çok bir bekleyen çeviri tutulur (en yenisi), iptaller eskileri atar.
/// İptal üst sınırı kalıcıdır: model yüklenirken gelen iptal de kaybolmaz.
#[derive(Default)]
pub struct Backlog {
    q: std::collections::VecDeque<SttCmd>,
    cancel_upto: u64,
}

impl Backlog {
    /// Komutu kuyruğa alır. İptalse `Some(up_to)` döner (çalışan iş için de uygulanmalı).
    pub fn push(&mut self, cmd: SttCmd) -> Option<u64> {
        match cmd {
            SttCmd::Transcribe { .. } => {
                self.q.retain(|c| !matches!(c, SttCmd::Transcribe { .. }));
                self.q.push_back(cmd);
                None
            }
            SttCmd::Cancel { up_to } => {
                self.cancel_upto = self.cancel_upto.max(up_to);
                self.q.retain(|c| !matches!(c, SttCmd::Transcribe { id, .. } if *id <= up_to));
                Some(up_to)
            }
            other => {
                self.q.push_back(other);
                None
            }
        }
    }

    /// Bu iş iptal edildi mi (kuyruktan çıkmış olsa da)?
    pub fn is_cancelled(&self, id: u64) -> bool {
        id <= self.cancel_upto
    }

    pub fn pop(&mut self) -> Option<SttCmd> {
        self.q.pop_front()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.q.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }
}

enum Wait {
    Frame(u8, Vec<u8>),
    Died,
    Timeout,
    Quit,
}

struct Proxy {
    cmd_rx: Receiver<SttCmd>,
    tx: Sender<SttEvent>,
    backlog: Backlog,
    child: Option<Child>,
    want: Option<(PathBuf, u64)>,
    quit: bool,
    /// Çalışan çeviri ve iptal edildi mi?
    running: Option<u64>,
    cancelled: bool,
}

impl Proxy {
    fn new(cmd_rx: Receiver<SttCmd>, tx: Sender<SttEvent>) -> Proxy {
        Proxy { cmd_rx, tx, backlog: Backlog::default(), child: None, want: None, quit: false, running: None, cancelled: false }
    }

    fn ingest(&mut self, cmd: SttCmd) {
        if matches!(cmd, SttCmd::Quit) {
            self.quit = true;
            return;
        }
        if let Some(up_to) = self.backlog.push(cmd)
            && let Some(id) = self.running
            && id <= up_to
            && !self.cancelled
        {
            self.cancelled = true;
            if let Some(c) = self.child.as_ref() {
                let _ = c.send(REQ_CANCEL, &up_to.to_le_bytes());
            }
        }
    }

    /// Alt sürecin bir yanıtını bekler; bu sırada gelen komutları kuyruğa alır.
    fn wait_frame(&mut self, timeout: Duration) -> Wait {
        let deadline = Instant::now() + timeout;
        loop {
            if self.quit {
                return Wait::Quit;
            }
            let Some(child_rx) = self.child.as_ref().map(|c| c.rx.clone()) else { return Wait::Died };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Wait::Timeout;
            }
            crossbeam_channel::select! {
                recv(child_rx) -> f => return match f {
                    Ok(Ok((tag, p))) => Wait::Frame(tag, p),
                    _ => Wait::Died,
                },
                recv(self.cmd_rx.clone()) -> c => match c {
                    Ok(cmd) => self.ingest(cmd),
                    Err(_) => self.quit = true,
                },
                default(remaining) => return Wait::Timeout,
            }
        }
    }

    /// Alt süreci öldürür (kill + tutamaklar düşer: borular da çözülür) ve kaybı bildirir.
    fn drop_child_lost(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.kill();
        }
        let _ = self.tx.send(SttEvent::WorkerLost);
    }

    /// Boştayken ölmüş alt süreci temizce düşürür; sonraki istek yeniden yükler.
    fn reap_dead(&mut self) {
        if self.child.as_mut().is_some_and(|c| c.is_dead()) {
            log::warn!("whisper alt süreci kendiliğinden sona ermiş; yeniden başlatılacak");
            self.drop_child_lost();
        }
    }

    /// Alt süreç yoksa istenen modelle başlatır ve yüklenmesini bekler.
    fn ensure(&mut self) {
        if self.child.is_some() {
            return;
        }
        let Some((path, generation)) = self.want.clone() else { return };
        let started = Instant::now();
        match Child::spawn(&path) {
            Ok(c) => self.child = Some(c),
            Err(e) => {
                let _ = self.tx.send(SttEvent::LoadFailed { err: e.to_string(), generation });
                return;
            }
        }
        match self.wait_frame(LOAD_TIMEOUT) {
            Wait::Frame(RES_LOADED, _) => {
                let _ = self.tx.send(SttEvent::Loaded { ms: started.elapsed().as_millis(), generation });
            }
            Wait::Frame(RES_LOAD_FAILED, m) => {
                if let Some(mut c) = self.child.take() {
                    c.kill();
                }
                let _ = self.tx.send(SttEvent::LoadFailed { err: String::from_utf8_lossy(&m).into_owned(), generation });
            }
            Wait::Quit => {}
            Wait::Timeout => {
                if let Some(mut c) = self.child.take() {
                    c.kill();
                }
                let _ = self.tx.send(SttEvent::LoadFailed { err: "model yüklemesi zaman aşımına uğradı".into(), generation });
            }
            Wait::Frame(..) | Wait::Died => {
                if let Some(mut c) = self.child.take() {
                    c.kill();
                }
                let _ = self.tx.send(SttEvent::LoadFailed {
                    err: "whisper alt süreci yanıt vermedi (çöktü mü?)".into(),
                    generation,
                });
            }
        }
    }

    fn transcribe(&mut self, id: u64, samples: Vec<f32>, language: String, prompt: String) {
        if self.backlog.is_cancelled(id) {
            return;
        }
        self.reap_dead();
        self.ensure();
        if self.quit {
            return;
        }
        // Yükleme sırasında gelen iptal kaybolmaz: kalıcı üst sınır yeniden denetlenir.
        if self.backlog.is_cancelled(id) {
            log::info!("iptal edilen çeviri yüklemeden sonra başlatılmadı");
            return;
        }
        let Some(c) = self.child.as_ref() else {
            let _ = self.tx.send(SttEvent::Failed { id, error: "model yüklü değil".into(), timed_out: false });
            return;
        };
        let timeout = transcribe_timeout(samples.len());
        self.running = Some(id);
        self.cancelled = false;
        if !c.send(REQ_TRANSCRIBE, &transcribe_request(id, &samples, &language, &prompt)) {
            self.running = None;
            self.drop_child_lost();
            let _ = self.tx.send(SttEvent::Failed { id, error: "alt sürece yazılamadı".into(), timed_out: false });
            return;
        }
        drop(samples);
        let w = self.wait_frame(timeout);
        let cancelled = std::mem::replace(&mut self.cancelled, false);
        self.running = None;
        match w {
            Wait::Frame(RES_DONE, d) if d.len() >= 13 => {
                if !cancelled {
                    let ms = u64::from_le_bytes(d[0..8].try_into().unwrap_or([0; 8])) as u128;
                    let raw_len = u32::from_le_bytes(d[8..12].try_into().unwrap_or([0; 4])) as usize;
                    let text = (d[12] == 1).then(|| String::from_utf8_lossy(&d[13..]).into_owned());
                    let _ = self.tx.send(SttEvent::Done { id, text, raw_len, ms });
                }
            }
            Wait::Frame(RES_FAILED, m) => {
                if !cancelled {
                    let _ = self.tx.send(SttEvent::Failed { id, error: String::from_utf8_lossy(&m).into_owned(), timed_out: false });
                }
            }
            Wait::Frame(RES_MODEL_LOST, _) => {
                // Worker çeviri paniğinden sonra modelini bıraktı: süreci düşür, sonraki istek yeniden yükler.
                self.drop_child_lost();
                if !cancelled {
                    let _ = self.tx.send(SttEvent::Failed { id, error: "çeviride beklenmeyen hata (model yeniden yüklenecek)".into(), timed_out: false });
                }
            }
            Wait::Quit => {}
            Wait::Timeout => {
                self.drop_child_lost();
                let _ = self.tx.send(SttEvent::Failed { id, error: "çeviri zaman aşımına uğradı".into(), timed_out: true });
            }
            Wait::Frame(..) | Wait::Died => {
                self.drop_child_lost();
                let _ = self.tx.send(SttEvent::Failed {
                    id,
                    error: "whisper alt süreci yanıt vermedi (çöktü mü?)".into(),
                    timed_out: false,
                });
            }
        }
    }

    fn run(&mut self) {
        loop {
            // Bekleyen komutları al: eski çeviriler atılır, en çok bir bekleyen kalır.
            while let Ok(c) = self.cmd_rx.try_recv() {
                self.ingest(c);
            }
            if self.quit {
                break;
            }
            let Some(cmd) = self.backlog.pop() else {
                match self.cmd_rx.recv() {
                    Ok(c) => self.ingest(c),
                    Err(_) => break,
                }
                continue;
            };
            match cmd {
                SttCmd::Quit | SttCmd::Cancel { .. } => {}
                SttCmd::Unload => {
                    self.want = None;
                    if let Some(c) = self.child.take() {
                        c.shutdown();
                    }
                    let _ = self.tx.send(SttEvent::Unloaded);
                }
                SttCmd::Load { path, generation } => {
                    self.want = Some((path.clone(), generation));
                    self.reap_dead();
                    if self.child.as_ref().is_some_and(|c| c.path == path) {
                        let _ = self.tx.send(SttEvent::Loaded { ms: 0, generation });
                        continue;
                    }
                    if let Some(c) = self.child.take() {
                        c.shutdown();
                    }
                    self.ensure();
                }
                SttCmd::Transcribe { id, samples, language, prompt } => self.transcribe(id, samples, language, prompt),
            }
        }
        if let Some(c) = self.child.take() {
            c.shutdown();
        }
    }
}

/// Whisper vekil iş parçacığını başlatır: komutları alt sürece aktarır.
pub fn spawn(rx: Receiver<SttCmd>, tx: Sender<SttEvent>) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("whisper-vekil".into()).spawn(move || {
        Proxy::new(rx, tx).run();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilinen_kaliplar_atilir() {
        for s in [
            "Altyazı M.K.",
            " Altyazı M.K. ",
            "İzlediğiniz için teşekkürler.",
            "Thanks for watching!",
            "[Müzik]",
            "(alkışlar)",
            "♪ ♪",
            "",
            "   ",
            "...",
            "Altyazı M.K",
        ] {
            assert_eq!(clean_transcript(s), None, "{s:?}");
        }
    }

    #[test]
    fn gercek_cumle_korunur() {
        assert_eq!(clean_transcript("  Merhaba dünya, bugün hava güzel.  ").as_deref(), Some("Merhaba dünya, bugün hava güzel."));
        assert_eq!(clean_transcript("Teşekkürler hocam, çok yardımcı oldunuz.").as_deref(), Some("Teşekkürler hocam, çok yardımcı oldunuz."));
    }

    #[test]
    fn cumle_sonundaki_imza_kesilir() {
        assert_eq!(clean_transcript("Toplantı yarın. Altyazı M.K.").as_deref(), Some("Toplantı yarın."));
    }

    #[test]
    fn takili_tekrar_atilir() {
        assert_eq!(clean_transcript("Teşekkürler. Teşekkürler. Teşekkürler. Teşekkürler. Teşekkürler. Teşekkürler."), None);
    }

    #[test]
    fn unicode_kucuk_harf_ofseti_panik_yapmaz() {
        // 'İ' küçük harfe 2 → 3 bayt olur; ofsetler özgün karakter sınırlarında kalmalı.
        assert_eq!(clean_transcript("Kamara.orgİİ").as_deref(), Some("Kİİ"));
        // Toplam bayt uzunluğu eşit kalan ('İ' +1, 'ẞ' −1) ama ofseti kayan girdi.
        assert_eq!(clean_transcript("İamara.orgẞ").as_deref(), Some("İẞ"));
        assert_eq!(clean_transcript("ẞİ amara.org İẞ").as_deref(), Some("ẞİ  İẞ"));
        // Büyük harfli ve birden çok geçiş.
        assert_eq!(clean_transcript("Merhaba AMARA.ORG dünya Amara.org").as_deref(), Some("Merhaba  dünya"));
        assert_eq!(clean_transcript("altyazı M.K. İİİ").as_deref(), Some("İİİ"));
    }

    #[test]
    fn kuyruk_en_cok_bir_bekleyen_ceviri_tutar() {
        let tr = |id: u64| SttCmd::Transcribe { id, samples: vec![0.0; 4], language: "tr".into(), prompt: String::new() };
        let mut b = Backlog::default();
        for i in 1..=5 {
            b.push(tr(i));
        }
        assert_eq!(b.len(), 1);
        match b.pop() {
            Some(SttCmd::Transcribe { id, .. }) => assert_eq!(id, 5),
            _ => panic!("beklenen çeviri yok"),
        }
        // İptal, kuyruktaki eski işleri atar ve çalışan iş için sınırı bildirir.
        b.push(tr(6));
        b.push(SttCmd::Unload);
        assert_eq!(b.push(SttCmd::Cancel { up_to: 6 }), Some(6));
        assert_eq!(b.len(), 1); // yalnız Unload kaldı
        b.push(tr(7)); // iptalden sonraki iş atılmaz
        assert_eq!(b.len(), 2);
        assert!(!b.is_empty());
    }

    #[test]
    fn iptal_siniri_kalicidir_kuyruktan_cikmis_is_de_iptaldir() {
        let mut b = Backlog::default();
        assert!(!b.is_cancelled(1));
        // iş kuyruktan çıkıp model yüklenirken iptal gelir
        b.push(SttCmd::Cancel { up_to: 4 });
        assert!(b.is_cancelled(3) && b.is_cancelled(4));
        assert!(!b.is_cancelled(5)); // sonraki iş etkilenmez
        b.push(SttCmd::Cancel { up_to: 2 }); // geriye gitmez
        assert!(b.is_cancelled(4));
    }

    #[test]
    fn bostaki_olu_alt_surec_temiz_dusurulur() {
        use std::os::windows::process::CommandExt;
        let (_ctx, crx) = crossbeam_channel::unbounded();
        let (etx, erx) = crossbeam_channel::unbounded();
        let mut p = Proxy::new(crx, etx);
        let proc = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"])
            .creation_flags(0x0800_0000)
            .spawn()
            .expect("cmd başlamadı");
        p.child = Some(Child::for_test(proc, PathBuf::from("x.bin")));
        std::thread::sleep(Duration::from_millis(800));
        p.reap_dead();
        assert!(p.child.is_none(), "ölü alt süreç düşürülmeli");
        assert!(matches!(erx.try_recv(), Ok(SttEvent::WorkerLost)));
        // canlı süreç düşürülmez
        let live = std::process::Command::new("cmd")
            .args(["/C", "ping -n 6 127.0.0.1 >nul"])
            .creation_flags(0x0800_0000)
            .spawn()
            .expect("cmd başlamadı");
        p.child = Some(Child::for_test(live, PathBuf::from("y.bin")));
        p.reap_dead();
        assert!(p.child.is_some());
        p.child.take().unwrap().kill();
        assert!(erx.try_recv().is_err());
    }

    #[test]
    fn zaman_asimi_ses_suresine_gore() {
        assert_eq!(transcribe_timeout(0), Duration::from_secs(30));
        assert_eq!(transcribe_timeout(16_000 * 10), Duration::from_secs(50));
        assert!(LOAD_TIMEOUT >= Duration::from_secs(120));
    }

    #[test]
    fn model_boyutu_ve_ozet_sabitleri_tutarli() {
        assert!(size_matches(crate::config::MODEL_SIZE, 1_624_555_275));
        assert!(!size_matches(1_000, crate::config::MODEL_SIZE));
        assert_eq!(crate::config::MODEL_SHA256.len(), 64);
        assert!(crate::config::MODEL_URL.starts_with("https://"));
        assert!(crate::config::MODEL_URL.contains(crate::config::MODEL_REVISION));
        assert!(!crate::config::MODEL_URL.contains("/main/"));
    }

    #[test]
    fn indirme_yalniz_https_ve_dogrulanmis_ozetle_kabul() {
        // Yerel http sunucusuna indirme reddedilir (https_only), .part bırakılmaz.
        let dir = std::env::temp_dir().join("fisilti-dl-test");
        let _ = std::fs::create_dir_all(&dir);
        let dest = dir.join("m.bin");
        let r = download_model("http://127.0.0.1:9/m.bin", &dest, 10, &"0".repeat(64), |_| {});
        assert!(r.is_err());
        assert!(!dest.exists() && !dest.with_extension("bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sessizlik_algilama() {
        assert!(is_silent(&[]));
        assert!(is_silent(&vec![0.0005; 1000]));
        assert!(!is_silent(&[0.0, 0.2, -0.3]));
    }
}
