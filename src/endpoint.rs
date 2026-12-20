//! Konuşma bitişi algılama (enerji tabanlı): konuşma başladıktan sonra belirli süre sessizlikte,
//! en çok süre dolunca ya da hiç konuşma gelmezse kaydı bitirir. Saf mantık; zamanı çağıran verir.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Konuşma sürüyor ya da henüz başlamadı.
    None,
    /// Konuşma bitti (sessizlik süresi doldu): yaz.
    Silence,
    /// Üst süre doldu: yaz.
    MaxLength,
    /// Hiç konuşma gelmedi: sessizce iptal.
    NoSpeech,
}

pub struct Endpointer {
    silence_ms: u32,
    max_ms: u32,
    no_speech_ms: Option<u32>,
    /// Başlangıçtaki bu kadar ms konuşma sayılmaz (uyandırma ifadesinin kuyruğu).
    warmup_ms: u32,
    /// Gerçek geçen süre (ses gelmese de ilerler; üst sınırlar buna bağlıdır).
    total_ms: u32,
    speech_run_ms: u32,
    silence_run_ms: u32,
    started: bool,
    /// Gürültü/arka plan tabanı (dBFS): son `WIN_MS` içindeki en düşük düzey
    /// (konuşma sürerken tepeden en az 30 dB aşağıda).
    floor: Option<f32>,
    /// Son `PEAK_WIN_MS` içindeki konuşma çerçevelerinin (zaman, düzey) kaydı.
    peaks: std::collections::VecDeque<(u32, f32)>,
    /// Kayıt boyunca görülen en düşük düzey (ortam alt zarfı; tepe kaydı için).
    gmin: f32,
    /// Son `WIN_MS` içindeki tüm düzeyler (taban = en düşüğü).
    win: std::collections::VecDeque<(u32, f32)>,
    /// Kalibrasyon penceresinin başlangıcı: ilk GEÇERLİ örneğin zamanı (ton koruması gibi örneksiz aralıklar sayılmaz).
    cal_start: Option<u32>,
}

/// Konuşmanın başlaması için tabandan en az bu kadar dB yüksek (ve `START_CEIL_DB`'den yüksek olması yeter).
const MARGIN_DB: f32 = 9.0;
/// Başlama eşiği bu değeri aşamaz: tabanı şişmiş/yüksek ortamda bile -30 dBFS üstü ses konuşma sayılır.
const START_CEIL_DB: f32 = -30.0;
const ABS_MIN_DB: f32 = -56.0;
/// Konuşma başladıktan sonra "sesli" sayılma eşiği (histerezis: başlama eşiğinden düşük).
const HOLD_MARGIN_DB: f32 = 8.0;
const HOLD_ABS_DB: f32 = -60.0;
/// Sürdürme eşiği ayrıca konuşmanın son `PEAK_WIN_MS` içindeki tepesinin bu kadar altından düşük olamaz:
/// alçalan sesle süren cümle "sessizlik" sayılmasın.
const REL_DB: f32 = 25.0;
const PEAK_WIN_MS: u32 = 1500;
const PEAK_ABOVE_ENV_DB: f32 = 15.0;
/// Konuşmanın "başladığı" sayılması için gereken kesintisiz konuşma süresi.
const START_MS: u32 = 120;
/// Taban kalibrasyonu: ilk bu kadar ms'deki en düşük düzey (en çok `CAL_CLAMP_DB`); bu sürede konuşma
/// kararı yalnız mutlak eşikle (`START_CEIL_DB`) verilir, yani hemen konuşan kullanıcı kaçmaz.
const CAL_MS: u32 = 300;
const CAL_CLAMP_DB: f32 = -45.0;
const FLOOR_MIN_DB: f32 = -80.0;
/// Taban penceresi (ms).
const WIN_MS: u32 = 1200;

impl Endpointer {
    pub fn new(silence_ms: u32, max_ms: u32, no_speech_ms: Option<u32>, warmup_ms: u32) -> Endpointer {
        Endpointer {
            silence_ms,
            max_ms,
            no_speech_ms,
            warmup_ms,
            total_ms: 0,
            speech_run_ms: 0,
            silence_run_ms: 0,
            started: false,
            floor: None,
            peaks: std::collections::VecDeque::new(),
            gmin: 0.0,
            win: std::collections::VecDeque::new(),
            cal_start: None,
        }
    }

    #[cfg(test)]
    pub fn started(&self) -> bool {
        self.started
    }

    /// Konuşma bittikten sonra kalan sessizlik oranı (1 → 0); konuşma başlamadıysa ya da ara çok kısaysa `None`.
    pub fn silence_fraction(&self) -> Option<f32> {
        if !self.started || self.silence_run_ms < 200 || self.silence_ms == 0 {
            return None;
        }
        Some((1.0 - self.silence_run_ms as f32 / self.silence_ms as f32).clamp(0.0, 1.0))
    }

    pub fn floor_db(&self) -> f32 {
        self.floor.unwrap_or(-90.0)
    }

    /// `db`: son kısa dilimin düzeyi (dBFS; `None`: bu aralıkta örnek gelmedi), `dt_ms`: gerçek geçen süre.
    pub fn feed(&mut self, db: Option<f32>, dt_ms: u32) -> End {
        let prev_total = self.total_ms;
        self.total_ms += dt_ms;
        if let Some(db) = db {
            self.classify(db, dt_ms, prev_total);
        }
        if self.started && self.silence_run_ms >= self.silence_ms {
            return End::Silence;
        }
        if self.total_ms >= self.max_ms {
            return if self.started { End::MaxLength } else { End::NoSpeech };
        }
        if !self.started && self.no_speech_ms.is_some_and(|n| self.total_ms >= n) {
            return End::NoSpeech;
        }
        End::None
    }

    fn recent_peak(&self) -> f32 {
        self.peaks.iter().map(|&(_, d)| d).fold(-120.0, f32::max)
    }

    fn classify(&mut self, db: f32, dt_ms: u32, prev_total: u32) {
        let cal0 = *self.cal_start.get_or_insert(prev_total);
        let calibrating = prev_total < cal0 + CAL_MS;
        while self.peaks.front().is_some_and(|&(t, _)| self.total_ms.saturating_sub(t) > PEAK_WIN_MS) {
            self.peaks.pop_front();
        }
        // Taban: son `WIN_MS` içindeki en düşük düzey (ortamın alt zarfı). Böylece müzik/gürültüye hızlı
        // uyum sağlanır, sürekli yükselen gürültü kaydı uzatmaz.
        self.win.push_back((self.total_ms, db));
        while self.win.front().is_some_and(|&(t, _)| self.total_ms.saturating_sub(t) > WIN_MS) {
            self.win.pop_front();
        }
        let wmin = self.win.iter().map(|&(_, d)| d).fold(f32::INFINITY, f32::min);
        let peak = self.recent_peak();
        let floor = if self.started {
            // Konuşma sürerken (sürekli sesli) taban, konuşmanın tepesinden en az 30 dB aşağıda kalır:
            // aralıksız konuşma tabanı kendi seviyesine çekemez.
            if self.peaks.is_empty() { wmin } else { wmin.min(peak - 30.0) }
        } else if calibrating {
            // İlk 300 ms: taban en çok -45 dBFS (hemen konuşan kullanıcı tabanı şişirmesin).
            wmin.min(CAL_CLAMP_DB)
        } else {
            wmin
        }
        .max(FLOOR_MIN_DB);
        let loud = if self.started {
            db > (floor + HOLD_MARGIN_DB).max(peak - REL_DB) && db > HOLD_ABS_DB
        } else if calibrating {
            // Kalibrasyon penceresinde karar yalnız mutlak eşikle verilir (hemen başlayan konuşma kaçmaz).
            db > START_CEIL_DB
        } else {
            db > (floor + MARGIN_DB).min(START_CEIL_DB) && db > ABS_MIN_DB
        };
        // Tepe kaydı yalnız ortamın alt zarfından belirgin (15 dB) yüksek çerçevelerle tutulur: sürekli müzik/gürültü
        // kendi kendini "konuşma tepesi" yapıp bitişi engellemesin.
        self.gmin = self.gmin.min(db);
        if loud && db > self.gmin.min(CAL_CLAMP_DB) + PEAK_ABOVE_ENV_DB {
            self.peaks.push_back((self.total_ms, db));
        }
        self.floor = Some(floor.max(FLOOR_MIN_DB));
        if self.total_ms <= self.warmup_ms {
            return;
        }
        if loud {
            self.speech_run_ms += dt_ms;
            self.silence_run_ms = 0;
            if self.speech_run_ms >= START_MS {
                self.started = true;
            }
        } else {
            self.speech_run_ms = 0;
            if self.started {
                self.silence_run_ms += dt_ms;
            }
        }
    }
}

/// Çevrimdışı tanı: 16 kHz PCM'i 30 ms dilimlerle besler; (bitiş, ms, tanı satırları) döner.
/// Satır: `t_ms seviye_db taban_db durum` (her 100 ms'de bir).
pub fn analyze_pcm(pcm16k: &[f32], silence_ms: u32, max_ms: u32, no_speech_ms: Option<u32>) -> (End, u32, Vec<String>) {
    let mut ep = Endpointer::new(silence_ms, max_ms, no_speech_ms, 0);
    let mut lines = Vec::new();
    let mut t = 0u32;
    for ch in pcm16k.chunks(480) {
        let e = ch.iter().map(|v| v * v).sum::<f32>() / ch.len() as f32;
        let db = 10.0 * (e + 1e-12).log10();
        t += 30;
        let r = ep.feed(Some(db), 30);
        if t.is_multiple_of(90) {
            lines.push(format!("{t} {db:.1} {:.1} {}", ep.floor_db(), if ep.started { "konusma" } else { "bekle" }));
        }
        if r != End::None {
            return (r, t, lines);
        }
    }
    (End::None, t, lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(ep: &mut Endpointer, levels: &[(f32, u32)]) -> (End, u32) {
        let mut t = 0;
        for &(db, ms) in levels {
            // 30 ms'lik dilimler
            let mut left = ms;
            while left > 0 {
                let d = left.min(30);
                t += d;
                let r = ep.feed(Some(db), d);
                if r != End::None {
                    return (r, t);
                }
                left -= d;
            }
        }
        (End::None, t)
    }

    #[test]
    fn konusma_sonrasi_sessizlikte_biter() {
        let mut ep = Endpointer::new(1200, 30_000, Some(5000), 0);
        let (r, t) = run(&mut ep, &[(-70.0, 600), (-25.0, 1500), (-70.0, 3000)]);
        assert_eq!(r, End::Silence);
        // konuşma 600+1500=2100 ms'de bitti; ~1,2 sn sonra (±bir dilim)
        assert!((3250..=3400).contains(&t), "{t}");
    }

    #[test]
    fn hic_konusma_yoksa_5_snde_iptal() {
        let mut ep = Endpointer::new(1200, 30_000, Some(5000), 0);
        let (r, t) = run(&mut ep, &[(-70.0, 9000)]);
        assert_eq!(r, End::NoSpeech);
        assert!((5000..=5030).contains(&t), "{t}");
    }

    #[test]
    fn en_cok_sure_dolunca_biter() {
        let mut ep = Endpointer::new(1200, 30_000, Some(5000), 0);
        // Gerçekçi konuşma: sözcükler arası kısa çukurlar tabanı düşük tutar.
        let mut pat = vec![(-70.0, 300)];
        for _ in 0..80 {
            pat.push((-25.0, 600));
            pat.push((-58.0, 90));
        }
        let (r, t) = run(&mut ep, &pat);
        assert_eq!(r, End::MaxLength);
        assert!((30_000..=30_030).contains(&t), "{t}");
    }

    #[test]
    fn kisa_duraksama_bitirmez() {
        let mut ep = Endpointer::new(1200, 30_000, Some(5000), 0);
        let (r, _) = run(&mut ep, &[(-70.0, 300), (-25.0, 800), (-70.0, 900), (-25.0, 800), (-70.0, 600)]);
        assert_eq!(r, End::None);
        assert!(ep.started());
    }

    #[test]
    fn gurultu_tabani_konusma_sayilmaz() {
        // Sabit -40 dB gürültü: taban = -40, +9 dB eşiğinin altında: konuşma sayılmaz.
        let mut ep = Endpointer::new(1200, 30_000, Some(5000), 0);
        let (r, _) = run(&mut ep, &[(-40.0, 6000)]);
        assert_eq!(r, End::NoSpeech);
    }

    #[test]
    fn isinma_suresi_uyandirma_kuyrugunu_yoksayar() {
        // İlk 300 ms yüksek (ifadenin kuyruğu), sonra sessizlik: konuşma başlamış sayılmaz.
        let mut ep = Endpointer::new(1200, 30_000, Some(5000), 300);
        let (r, _) = run(&mut ep, &[(-25.0, 300), (-70.0, 6000)]);
        assert_eq!(r, End::NoSpeech);
    }

    /// Deterministik sahte rastgelelik [0,1).
    fn rnd(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (*seed >> 8) as f32 / 16_777_216.0
    }

    #[test]
    fn muzikli_arka_planda_konusma_boyunca_kesmez_bitince_biter() {
        // Arka planda sabit müzik (-38 dB, ±1,5), üstüne 25 sn konuşma (-24 ±6 dB) ve 80–250 ms'lik
        // sözcük arası/nefes çukurları (müzik düzeyine iner), sonra yalnız müzik.
        let mut seed = 7u32;
        let mut ep = Endpointer::new(1200, 60_000, Some(6000), 0);
        let mut t = 0u32;
        let mut end = None;
        let speech_start = 800u32;
        let speech_end = speech_start + 25_000;
        let mut dip_left = 0u32;
        while t < 40_000 {
            let in_speech = (speech_start..speech_end).contains(&t);
            if in_speech && dip_left == 0 && rnd(&mut seed) < 0.04 {
                dip_left = 80 + (rnd(&mut seed) * 170.0) as u32;
            }
            let db = if in_speech && dip_left == 0 { -24.0 + (rnd(&mut seed) - 0.5) * 12.0 } else { -38.0 + (rnd(&mut seed) - 0.5) * 3.0 };
            dip_left = dip_left.saturating_sub(30);
            t += 30;
            let r = ep.feed(Some(db), 30);
            if r != End::None {
                end = Some((r, t));
                break;
            }
        }
        let (r, t) = end.expect("bitmeliydi");
        assert_eq!(r, End::Silence);
        assert!(t > speech_end, "konuşma sürerken kesildi: {t}");
        assert!(t <= speech_end + 3000, "geç bitti: {t}");
    }

    #[test]
    fn taban_konusma_sirasinda_yukselmez() {
        let mut ep = Endpointer::new(1200, 60_000, Some(6000), 0);
        let (_, _) = run(&mut ep, &[(-60.0, 400), (-20.0, 20_000)]);
        assert!(ep.floor_db() <= -49.0, "taban {}", ep.floor_db());
        assert!(ep.started());
    }

    #[test]
    fn hemen_konusan_kayit_atilmaz() {
        // İlk çerçeveden itibaren -25 dB konuşma, sonra sessizlik: konuşma sayılır ve ~1,2 sn sonra biter.
        let mut ep = Endpointer::new(1200, 60_000, Some(6000), 0);
        let (r, t) = run(&mut ep, &[(-25.0, 3000), (-70.0, 4000)]);
        assert_eq!(r, End::Silence);
        assert!((4150..=4350).contains(&t), "{t}");
        assert!(ep.started());
    }

    #[test]
    fn hemen_konusan_sessiz_konusmaci_da_baslar() {
        // -34 dB (sessiz konuşmacı), ilk çerçeveden; sözcükler arası kısa çukurlar -46 dB.
        let mut ep = Endpointer::new(1200, 60_000, Some(6000), 0);
        let mut pat = Vec::new();
        for _ in 0..5 {
            pat.push((-34.0, 500));
            pat.push((-46.0, 60));
        }
        pat.push((-70.0, 3000));
        let (r, _) = run(&mut ep, &pat);
        assert_eq!(r, End::Silence);
        assert!(ep.started());
    }

    #[test]
    fn alcalan_sesle_suren_cumle_kesilmez() {
        // Güçlü başlar (-15), ardından 15 dB alçalıp (-30) sürer, sonra biter.
        let mut ep = Endpointer::new(1200, 60_000, Some(6000), 0);
        let mut pat = vec![(-70.0, 400), (-15.0, 2000)];
        for _ in 0..8 {
            pat.push((-28.0, 610));
            pat.push((-48.0, 90)); // sözcük arası çukur
        }
        pat.push((-70.0, 3000));
        let speech_end = 2400 + 8 * 700;
        let (r, t) = run(&mut ep, &pat);
        assert_eq!(r, End::Silence);
        assert!(t >= speech_end + 1100, "cümle ortasında kesildi: {t}");
        assert!(t <= speech_end + 1500, "{t}");
    }

    #[test]
    fn yukselen_gurultude_konusma_bitince_3_snde_biter() {
        // Ortam gürültüsü 0,3 dB/sn yükselir (-50 → ...); 5–12 sn arası konuşma (-22 ±5).
        let mut seed = 11u32;
        let mut ep = Endpointer::new(1200, 60_000, Some(6000), 0);
        let mut t = 0u32;
        let mut end = None;
        while t < 40_000 {
            let noise = -50.0 + 0.3 * t as f32 / 1000.0 + (rnd(&mut seed) - 0.5) * 2.0;
            let db = if (5000..12_000).contains(&t) { -22.0 + (rnd(&mut seed) - 0.5) * 10.0 } else { noise };
            t += 30;
            let r = ep.feed(Some(db), 30);
            if r != End::None {
                end = Some((r, t));
                break;
            }
        }
        let (r, t) = end.expect("bitmeliydi");
        assert_eq!(r, End::Silence);
        assert!(t > 12_000, "konuşma sürerken kesildi: {t}");
        assert!(t <= 15_000, "3 sn içinde bitmedi: {t}");
    }

    #[test]
    fn ses_gelmese_de_gercek_sure_ilerler() {
        let mut ep = Endpointer::new(1200, 60_000, Some(6000), 0);
        let mut r = End::None;
        for _ in 0..250 {
            r = ep.feed(None, 30);
            if r != End::None {
                break;
            }
        }
        assert_eq!(r, End::NoSpeech);
    }

    #[test]
    fn pcm_tani_muzik_ve_konusma() {
        // 16 kHz: 1 sn müzik + 4 sn (müzik + gürültü benzeri güçlü konuşma) + 3 sn müzik.
        let mut seed = 3u32;
        let mut pcm = Vec::new();
        for n in 0..(8 * 16_000) {
            let tt = n as f32 / 16_000.0;
            let music = 0.012 * ((tt * 2.0 * std::f32::consts::PI * 220.0).sin() + (tt * 2.0 * std::f32::consts::PI * 330.0).sin());
            let speech = if (1.0..5.0).contains(&tt) { (rnd(&mut seed) - 0.5) * 0.3 } else { 0.0 };
            pcm.push(music + speech);
        }
        let (r, t, lines) = analyze_pcm(&pcm, 1200, 60_000, Some(6000));
        assert_eq!(r, End::Silence);
        assert!((6000..=8000).contains(&t), "{t}");
        assert!(!lines.is_empty());
    }

    #[test]
    fn cok_kisa_patlama_konusma_baslatmaz() {
        let mut ep = Endpointer::new(1200, 30_000, None, 0);
        let (r, _) = run(&mut ep, &[(-70.0, 500), (-25.0, 60), (-70.0, 3000)]);
        assert_eq!(r, End::None);
        assert!(!ep.started());
    }

    #[test]
    fn kalibrasyon_ilk_gecerli_ornekten_baslar() {
        // 340 ms örneksiz (ton koruması), sonra hemen konuşma: kalibrasyon penceresi konuşmayı kaçırmamalı ve
        // tabanı şişirmemeli (mutlak eşik).
        let mut ep = Endpointer::new(1200, 60_000, None, 0);
        for _ in 0..11 {
            ep.feed(None, 30);
        }
        for _ in 0..6 {
            ep.feed(Some(-20.0), 30);
        }
        assert!(ep.started(), "konuşma başladı");
        assert!(ep.floor_db() <= -45.0, "taban şişmedi: {}", ep.floor_db());
    }
}
