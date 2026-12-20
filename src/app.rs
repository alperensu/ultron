//! Denetleyici: kısayol, ses, Whisper, katman ve yapıştırma arasındaki koordinasyon.

use crate::audio::{self, MicHub, Recorder};
use crate::config::{self, Config};
use crate::endpoint::{End, Endpointer};
use crate::gamemode;
use crate::hotkey::{self, Action, HotkeyEvent, Phase, Session, TimedEvent};
use crate::wake;
use crate::overlay::{HudPosition, HudState, OverlayHandle};
use crate::paste;
use crate::stt::{self, SttCmd, SttEvent};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub enum Event {
    Hotkey(TimedEvent),
    Stt(SttEvent),
    ConfigSaved(Box<Config>),
    /// Ayarlar penceresi kaydı: (açıldığındaki config, pencerenin değerleri); yalnız değişen alanlar uygulanır.
    SettingsSaved(Box<(Config, Config)>),
    /// Tepsi: son dikteyi panoya kopyala.
    CopyLast,
    /// Tepsi menüsünden "Windows ile başlat" değişti.
    AutostartChanged(bool),
    DownloadModel,
    DownloadProgress(f32),
    DownloadFinished(Result<(), String>),
    /// Yapıştırma iş parçacığından: metin yazılamadı (katmanda uyarı göster).
    PasteNotice(String),
    /// Yapıştırma iş parçacığından: uyandırma komutu Ultron'a TESLİM EDİLEMEDİ; bellekteki kurtarma listesine eklenir
    /// (panoya yazılmaz). (metin, kısa neden)
    Undelivered(String, String),
    /// Tepsi: teslim edilemeyen komutlar listesinden biri seçildi (kimlik) → panoya kopyala (kullanıcı eylemi).
    CopyRecovery(u64),
    /// Uyandırma kelimesi algılandı (skor).
    WakeDetected(f32, u64),
    /// Test: kısa Alt+Space basışını taklit et.
    AutoPress,
    Quit,
}

/// Ana (arayüz) iş parçacığına giden istekler.
pub enum UiMsg {
    Tooltip(String),
    Autostart(bool),
    /// Yapılandırma değişti: tepsi menüsündeki işaretleri eşitle.
    Cfg(Box<Config>),
    Menu(tray_icon::menu::MenuId),
    /// Model dosyaları değişti (indirme bitti/atlandı): ayar penceresi listeyi yenilesin, indirme düğmesi güncellensin.
    ModelsChanged,
    /// Teslim edilemeyen komutlar listesi (kimlik, etiket), en yeni başta.
    Recovery(Vec<(u64, String)>),
}

/// Arayüz iş parçacığını uyandıran yardımcı.
#[derive(Clone)]
pub struct UiHandle {
    pub tx: Sender<UiMsg>,
    pub thread_id: u32,
}

impl UiHandle {
    pub fn send(&self, m: UiMsg) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
        let _ = self.tx.send(m);
        // SAFETY: yalnız bir iş parçacığına mesaj gönderilir.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_APP + 1, WPARAM(0), LPARAM(0));
        }
    }
}

/// Ayarlardan katman görünümü.
fn hud_style(cfg: &Config) -> crate::overlay::theme::Style {
    use crate::overlay::theme::{Density, Style, ThemeId};
    Style {
        theme: ThemeId::from_name(&cfg.hud_theme),
        size: match cfg.hud_size.as_str() {
            "kucuk" => 0.8,
            "buyuk" => 1.25,
            _ => 1.0,
        },
        opacity: f32::from(cfg.hud_opacity.clamp(60, 100)) / 100.0,
        density: Density::from_name(&cfg.hud_density),
    }
}

/// Katman tutamağı: başlatılamazsa (ya da çökerse) sessizce atlanır.
struct Hud(Option<OverlayHandle>);

impl Hud {
    fn spawn(pos: config::OverlayPos) -> Hud {
        let r = std::panic::catch_unwind(OverlayHandle::spawn);
        match r {
            Ok(Ok(h)) => {
                let h2 = Hud(Some(h));
                h2.position(pos);
                h2
            }
            Ok(Err(e)) => {
                log::warn!("katman başlatılamadı: {e}");
                Hud(None)
            }
            Err(_) => {
                log::warn!("katman başlatılırken beklenmeyen hata; katman kapalı");
                Hud(None)
            }
        }
    }

    fn guard<F: FnOnce(&OverlayHandle)>(&mut self, f: F) {
        if let Some(h) = &self.0
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(h))).is_err()
        {
            log::warn!("katman çağrısı çöktü; katman kapatıldı");
            self.0 = None;
        }
    }

    fn state(&mut self, s: HudState) {
        self.guard(|h| h.set_state(s));
    }

    fn levels(&mut self, l: [f32; 16]) {
        self.guard(|h| h.set_levels(l));
    }

    fn style(&mut self, s: crate::overlay::theme::Style) {
        self.guard(|h| h.set_style(s));
    }

    fn theme_override(&mut self, t: Option<crate::overlay::theme::ThemeId>) {
        self.guard(|h| h.set_theme_override(t));
    }

    fn countdown(&mut self, c: Option<f32>) {
        self.guard(|h| h.set_countdown(c));
    }

    fn position(&self, p: config::OverlayPos) {
        if let Some(h) = &self.0 {
            let hp = match p {
                config::OverlayPos::Bottom => HudPosition::Bottom,
                config::OverlayPos::Top => HudPosition::Top,
            };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.set_position(hp)));
        }
    }
}

/// Uyandırma sonrası kayda eklenen geçmiş ses (sn): "Hey Ultron"dan hemen sonraki sözler kaybolmasın.
/// Kısa basışla başlayan (eller serbest) kayıt: üst süre ve konuşmasız iptal süresi.
const SHORT_MAX_MS: u32 = 60_000;
/// Başlama eşiği aşılmasa bile bu düzeyin üstünde bir çerçeve varsa kayıt atılmaz, yazıya çevrilir.
const NO_SPEECH_KEEP_DB: f32 = -50.0;
const SHORT_NO_SPEECH_MS: u32 = 6_000;
const WAKE_PREROLL_SECS: f32 = 0.45;
const WAKE_MAX_MS: u32 = 30_000;
const WAKE_NO_SPEECH_MS: u32 = 5_000;
/// Kayıt başında ifadenin kuyruğu konuşma sayılmasın.
const WAKE_WARMUP_MS: u32 = 300;
const WAKE_RESUME_DELAY: Duration = Duration::from_millis(1500);

/// Sürekli mikrofon akışı gerekli mi? Uyandırma kapalıyken (ya da oyun modunda) akış hiç açık durmaz.
pub fn hub_wanted(wake_enabled: bool, fake_stream: bool, game_active: bool, fake_audio: bool) -> bool {
    !game_active && (wake_enabled || fake_stream) && !fake_audio
}

/// Yapıştırma iş parçacığına iş: (metin, hedef, Enter yetkisi, iş kimliği, yeni terminal bekleme bilgisi).
/// Metni panoya bırakır; sonucu HUD'da bildirir. Başarıda 2 dk sonra (pano değişmediyse) panoyu temizler.
fn copy_with_notice(t: &str, owner: Option<&paste::ClipOwner>, ev: &Sender<Event>, ok_notice: &str) {
    match paste::copy_to_clipboard(t, owner) {
        true => {
            log::info!("metin panoya kopyalandı");
            let _ = ev.send(Event::PasteNotice(ok_notice.into()));
            paste::schedule_clear(t.to_string(), 120);
        }
        false => {
            log::warn!("panoya kopyalanamadı");
            let _ = ev.send(Event::PasteNotice("Panoya kopyalanamadı (tepsi: Son dikteyi kopyala)".into()));
        }
    }
}

/// Yapıştırma iş parçacığına özel iş kimliği: metni yalnız panoya kopyala.
const COPY_ONLY_JOB: u64 = u64::MAX;

/// Uyandırma komutu Ultron'a gitmediğinde HUD metni.
/// Kurtarma listesi dolunca en eski girdi düştüğünde eklenen metin.
const EVICTED_NOTICE: &str = "En eski teslim edilemeyen komut listeden düştü";
const WAKE_FAILED: &str = "Komut Ultron'a gitmedi; tepside duruyor";

/// "Hey Ultron" kaydının yapıştırma bilgisi: yalnız Ultron penceresine yazılır.
#[derive(Clone, Debug)]
struct WakeJob {
    /// Bu işe ÖZEL kullanıcı-girdisi tabanı (Windows tik sayısı): uyandırma anında alınır; yalnız bu işin Alt+Space
    /// durdurma olayları yeniler. Başka kayıtlar sıfırlayamaz.
    baseline: Arc<std::sync::atomic::AtomicU32>,
    /// Yazdıktan sonra Enter (ayar `wake_auto_send`).
    auto_enter: bool,
    /// Enter yetkisi nesli (kayıt başlangıcında alınır).
    epoch: u64,
    /// Uyandırma anındaki ön pencere: bekleme sırasında başka pencereye geçildiyse odak çalınmaz.
    wake_fg: isize,
}

type PasteMsg = (String, Option<paste::Target>, Option<paste::EnterAuth>, u64, Option<WakeJob>);

pub struct Options {
    /// Mikrofon yerine bu WAV'ı kullan (test).
    pub fake_audio: Option<(Vec<f32>, u32)>,
    /// Mikrofon yerine bu WAV'ı gerçek zamanlı sürekli akış olarak ver (test; ardından sessizlik).
    pub fake_stream: Option<(Vec<f32>, u32)>,
    /// Test: başlangıçtan bu kadar ms sonra kısa Alt+Space basışı taklit et.
    pub auto_press_ms: Option<u64>,
    /// Test: metni yazma, yalnız günlüğe "kuru yapıştırma" düş.
    pub dry_paste: bool,
    /// Test: klavye kancasını kurma (kurulu kopyayla çakışmasın).
    pub no_hook: bool,
    /// Test: başlangıçtan bu kadar sn boyunca oyun koşulunu varsay (oyun modu giriş/çıkış denemesi).
    pub force_game_secs: Option<u64>,
}

struct App {
    cfg: Config,
    shared_cfg: Arc<Mutex<Config>>,
    opts: Options,
    session: Session,
    recorder: Option<Recorder>,
    levels: audio::LevelState,
    hud: Hud,
    ui: UiHandle,
    stt_tx: Sender<SttCmd>,
    ev_tx: Sender<Event>,
    paste_tx: Sender<PasteMsg>,
    hub: Option<MicHub>,
    wake: Option<wake::WakeHandle>,
    /// Hub'ın açıldığı ayarlar (değişince yeniden kurulur): (mikrofon, uyandırma açık mı).
    hub_cfg: Option<(String, bool)>,
    hub_retry_at: Option<Instant>,
    /// Uyandırma iş parçacığı nesli (eski örneğin geç olayları yok sayılır).
    wake_gen: u64,
    /// Kayıt sürerken ayar değişti: akış yeniden kurulumu kayıt bitince yapılır.
    hub_dirty: bool,
    /// Son otomatik bitiş/iptal anı (hemen ardından gelen basış yeni kayıt başlatmaz).
    auto_end_at: Option<Instant>,
    /// Kayıt bitiş anının Windows tik sayısı (Enter öncesi kullanıcı girdisi denetimi).
    job_tick: u32,
    /// Kayıt başında alınan Enter yetki nesli.
    job_epoch: u64,
    /// Son Claude başlatma anı (çift tetik koruması).
    last_launch: Option<Instant>,
    /// Başlama tonu çalıyor: bu ana dek (ton + 200 ms) ses seviyesi sessizlik tabanına katılmaz.
    tone_skip_until: Option<Instant>,
    /// Başlama tonunun kayıttaki örnek aralığı (konuşma kontrolünden hariç).
    tone_samples: Option<(usize, usize)>,
    /// Son dikte metni (bellekte): pano yedeği başarısız olursa ya da tepsiden yeniden kopyalamak için.
    last_text: crate::recovery::LastDictation,
    /// Bu uyandırmada Claude başlatıldı: (başlatma anı, o andaki ön pencere). Yapıştırma yeni terminali bekler.
    /// Son başlatmanın izlenmesi (30 sn koruması sırasında tekrar kullanılır).
    /// Geçerli (son) uyandırma kaydının girdi tabanı ve durdurma tuşunun bırakılışını yenilemek için kuyruk.
    cur_baseline: Option<Arc<std::sync::atomic::AtomicU32>>,
    tail_baseline: Option<(Arc<std::sync::atomic::AtomicU32>, Instant)>,
    /// Uyandırma anındaki girdi tabanı ve ön pencere.
    /// Teslim edilemeyen son uyandırma metni (daha yeni bir dikte teslim edilene dek tepsi bunu tercih eder).
    undelivered: crate::recovery::Undelivered,
    wake_fg: isize,
    /// Çeviri işine bağlanan terminal bekleme bilgisi.
    job_launch: Option<WakeJob>,
    game: gamemode::Machine,
    dict: crate::dict::Store,
    next_probe: Instant,
    started: Instant,
    /// Kayıt uyandırma kelimesiyle mi başladı?
    rec_via_wake: bool,
    /// Çeviri işi uyandırma kaydından mı (metin başı kırpılır)?
    job_wake: bool,
    endpoint: Option<Endpointer>,
    ep_pos: usize,
    ep_last: Instant,
    job: u64,
    current_job: Option<u64>,
    /// Çeviri bitince yazılacağı pencere (kayıt bittiği anda yakalanır).
    job_target: Option<paste::Target>,
    /// Bir sonraki boşa dönüşte gösterilecek uyarı (ör. mikrofon koptu).
    pending_notice: Option<String>,
    /// Model yükleme nesli: eski nesillerin geç gelen olayları yok sayılır.
    load_gen: u64,
    /// Kancadan gelen son oturum nesli (meşgul bayrağını yalnız kendi neslinde temizlemek için).
    hook_seq: u32,
    loaded: bool,
    loading: bool,
    downloading: bool,
    listening_shown: bool,
    rec_started: Instant,
    last_activity: Instant,
    last_levels: Instant,
}

impl App {
    fn tip(&self, s: &str) {
        let mut t = format!("Fısıltı — {s}");
        if t.chars().count() > 120 {
            t = t.chars().take(120).collect();
        }
        self.ui.send(UiMsg::Tooltip(t));
    }

    fn ready_tip(&self) {
        let s = if self.game.active {
            "oyun modu (beklemede)".to_string()
        } else if self.downloading {
            return;
        } else if self.loading {
            "model yükleniyor…".to_string()
        } else if self.loaded {
            format!("hazır ({})", self.cfg.hotkey.label())
        } else {
            format!("hazır, model ilk kullanımda yüklenir ({})", self.cfg.hotkey.label())
        };
        self.tip(&s);
    }

    fn model_path(&self) -> std::path::PathBuf {
        config::model_path(&self.cfg)
    }

    /// Seçili model kullanılabilir mi? Varsayılan model için boyut da doğrulanır
    /// (yarım/bozuk dosya yeniden indirilir).
    fn model_usable(&self) -> bool {
        let p = self.model_path();
        if !p.exists() {
            return false;
        }
        self.cfg.model != config::DEFAULT_MODEL || stt::default_model_ok(&p)
    }

    /// Varsayılan model dosyası var ama yüklenemedi (bozuk olabilir): otomatik indirme yok, ayarlardan yeniden indirilir.
    fn model_suspect(&self) -> bool {
        self.cfg.model == config::DEFAULT_MODEL && stt::MODEL_SUSPECT.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Seçili model şu an indiriliyor mu (kayıt onu bekler)? Başka model seçiliyken Turbo indirmesi kaydı engellemez.
    fn downloading_selected(&self) -> bool {
        self.downloading && self.cfg.model == config::DEFAULT_MODEL
    }

    fn start_load(&mut self) {
        if self.loading || self.loaded || self.game.active {
            return;
        }
        let p = self.model_path();
        if !self.model_usable() {
            if self.model_suspect() {
                self.hud_if_idle(HudState::Notice("Model bozuk olabilir; ayarlardan yeniden indirin".into()));
            } else if self.cfg.model == config::DEFAULT_MODEL {
                self.start_download();
            } else {
                self.hud.state(HudState::Notice("Model dosyası bulunamadı".into()));
            }
            return;
        }
        self.loading = true;
        self.load_gen += 1;
        let _ = self.stt_tx.send(SttCmd::Load { path: p, generation: self.load_gen });
        self.ready_tip();
    }

    /// Varsayılan (Turbo) modeli indirir; seçili modelden bağımsızdır.
    fn start_download(&mut self) {
        if self.downloading {
            return;
        }
        self.downloading = true;
        let dest = config::models_dir().join(config::DEFAULT_MODEL);
        let tx = self.ev_tx.clone();
        log::info!("model indirmesi başlıyor");
        // İlerleme aktif kaydın katmanını ezmez; yalnız tepside ve kayıt yokken katmanda gösterilir.
        self.hud_if_idle(HudState::Loading(Some(0.0)));
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let r = stt::download_model(config::MODEL_URL, &dest, config::MODEL_SIZE, config::MODEL_SHA256, move |p| {
                let _ = tx2.send(Event::DownloadProgress(p));
            });
            let _ = tx.send(Event::DownloadFinished(r.map_err(|e| e.to_string())));
        });
    }

    /// Katmanı yalnız oturum (kayıt/çeviri) yokken günceller.
    /// Tepsideki "Teslim edilemeyen komutlar" alt menüsünü kurtarma listesiyle eşitler.
    fn sync_recovery_menu(&self) {
        let items: Vec<(u64, String)> = self.undelivered.items().map(|e| (e.id, e.label())).collect();
        self.ui.send(UiMsg::Recovery(items));
    }

    fn hud_if_idle(&mut self, s: HudState) {
        if !self.session.is_busy() {
            self.hud.state(s);
        }
    }

    fn sync_hook_flag(&self) {
        hotkey::set_recording(self.session.is_busy(), self.hook_seq);
    }

    fn begin_recording(&mut self) {
        if !self.model_usable() {
            self.rec_via_wake = false;
            self.session = Session::default();
            self.sync_hook_flag();
            if self.downloading_selected() {
                self.hud.state(HudState::Notice("Model indiriliyor, lütfen bekleyin".into()));
            } else if self.model_suspect() {
                self.hud.state(HudState::Notice("Model bozuk olabilir; ayarlardan yeniden indirin".into()));
            } else if self.cfg.model == config::DEFAULT_MODEL {
                self.start_download();
            } else {
                self.hud.state(HudState::Notice("Model dosyası bulunamadı".into()));
            }
            return;
        }
        // "Hey Ultron" tetiklemesinde (ayar açıksa) seçili temadan bağımsız Ultron teması.
        let ov = (self.rec_via_wake && self.cfg.wake_ultron_theme).then_some(crate::overlay::theme::ThemeId::Ultron);
        self.hud.theme_override(ov);
        self.hud.state(HudState::Arming);
        self.sync_hook_flag();
        self.start_load();
        if let Some(w) = &self.wake {
            w.pause();
        }
        let t = Instant::now();
        let via_wake = self.rec_via_wake;
        let rec = match (&self.opts.fake_audio, &self.hub) {
            (Some((s, r)), _) => Ok(Recorder::start_fake(s, *r)),
            // Sürekli açık ortak akış: ikinci akış açılmaz; uyandırmada ~0,45 sn ön tampon dahil edilir.
            (None, Some(h)) => Ok(h.begin_capture(if via_wake { WAKE_PREROLL_SECS } else { 0.0 })),
            (None, None) => Recorder::start_mic(&self.cfg.microphone),
        };
        match rec {
            Ok(r) => {
                log::info!("kayıt başladı: {} ms ({} Hz{})", t.elapsed().as_millis(), r.rate, if via_wake { ", uyandırma" } else { "" });
                self.job_epoch = paste::current_epoch();
                self.ep_pos = r.len();
                self.ep_last = Instant::now();
                self.endpoint = if via_wake && self.cfg.auto_end {
                    Some(Endpointer::new(self.silence_ms(), WAKE_MAX_MS, Some(WAKE_NO_SPEECH_MS), WAKE_WARMUP_MS))
                } else {
                    None
                };
                self.recorder = Some(r);
                self.rec_started = Instant::now();
                self.tone_skip_until = None;
                self.tone_samples = None;
                if self.sound_on() {
                    let from = self.recorder.as_ref().map(|r| r.len()).unwrap_or(0);
                    let rate = self.recorder.as_ref().map(|r| r.rate as usize).unwrap_or(16_000);
                    self.tone_samples = Some((from, from + rate * (crate::sound::START_MS as usize + 200) / 1000));
                    crate::sound::play_start();
                    self.tone_skip_until = Some(Instant::now() + Duration::from_millis(u64::from(crate::sound::START_MS) + 200));
                }
                self.listening_shown = false;
                self.levels = audio::LevelState::default();
                self.tip("dinliyor");
            }
            Err(e) => {
                log::warn!("kayıt başlatılamadı: {e}");
                self.session = Session::default();
                self.rec_via_wake = false;
                self.sync_hook_flag();
                self.hud.state(HudState::Notice("Mikrofon açılamadı".into()));
                self.resume_wake();
                self.ready_tip();
            }
        }
    }

    /// Ses efektleri açık mı: ayar açık, oyun modu etkin değil, test kipinde değil.
    fn sound_on(&self) -> bool {
        self.cfg.sound_effects && !self.game.active && self.opts.fake_audio.is_none() && !self.opts.dry_paste
    }

    fn silence_ms(&self) -> u32 {
        (self.cfg.silence_secs.clamp(0.8, 3.0) * 1000.0) as u32
    }

    /// Oturum bitti: uyandırma algılaması 1,5 sn sonra yeniden başlar (kendi sesini tekrar duymasın).
    fn resume_wake(&mut self) {
        self.rec_via_wake = false;
        if self.hub_dirty && self.recorder.is_none() {
            self.hub_dirty = false;
            self.sync_hub();
        }
        if let Some(w) = &self.wake {
            w.resume_after(WAKE_RESUME_DELAY);
        }
    }

    fn stop_and_transcribe(&mut self) {
        self.endpoint = None;
        self.hud.countdown(None);
        let play_end = self.recorder.is_some() && self.sound_on();
        self.job_wake = self.rec_via_wake;
        // Terminal bekleme yalnız "Hey Ultron" kaydında ve yeni başlatma varsa; Alt+Space asla beklemez.
        // Uyandırma kaydı: metin YALNIZ doğrulanmış Ultron penceresine gider (Alt+Space asla); pencere yoksa komut tepsideki kurtarma listesinde kalır.
        self.job_launch = self.rec_via_wake.then(|| WakeJob {
            baseline: self.cur_baseline.clone().unwrap_or_else(|| Arc::new(std::sync::atomic::AtomicU32::new(paste::now_tick().max(1)))),
            auto_enter: self.cfg.wake_auto_send,
            epoch: self.job_epoch,
            wake_fg: self.wake_fg,
        });
        let Some(rec) = self.recorder.take() else {
            self.session.on_finished();
            self.sync_hook_flag();
            self.resume_wake();
            return;
        };
        self.job_tick = paste::now_tick();
        let secs = rec.duration_secs();
        let finished = rec.finish();
        // Bitiş tonu mikrofon akışı kapandıktan SONRA çalınır: kayda karışmaz.
        if play_end {
            crate::sound::play_end();
        }
        let samples = match finished {
            Ok(s) => s,
            Err(e) => {
                log::warn!("kayıt işlenemedi: {e}");
                self.finish_idle(Some("Ses işlenemedi"));
                return;
            }
        };
        log::info!(
            "kayıt bitti: {:.2} sn, {} örnek (16 kHz); kanca en uzun {} µs",
            secs,
            samples.len(),
            hotkey::max_hook_us()
        );
        if secs < stt::MIN_SECS || stt::is_silent(&samples) {
            self.finish_idle(Some(if secs < stt::MIN_SECS { "Çok kısa" } else { "Ses algılanmadı" }));
            return;
        }
        self.job += 1;
        self.current_job = Some(self.job);
        // Yazılacak pencere, kayıt bittiği anda belirlenir; yapıştırmadan önce yeniden doğrulanır.
        self.job_target = Some(paste::capture_target());
        self.hud.state(HudState::Working);
        self.tip("yazıya çeviriyor");
        self.dict.refresh();
        let prompt = if self.cfg.dict_hint { self.dict.dict().prompt_lines(&self.cfg.language) } else { String::new() };
        let _ = self.stt_tx.send(SttCmd::Transcribe {
            id: self.job,
            samples,
            language: self.cfg.language.clone(),
            prompt,
        });
    }

    fn finish_idle(&mut self, notice: Option<&str>) {
        self.session.on_finished();
        self.current_job = None;
        self.job_target = None;
        self.sync_hook_flag();
        self.resume_wake();
        self.last_activity = Instant::now();
        // Bekleyen uyarı (ör. mikrofon koptu) sıradan uyarıdan önceliklidir.
        let pending = self.pending_notice.take();
        match pending.as_deref().or(notice) {
            Some(n) => self.hud.state(HudState::Notice(n.into())),
            None => self.hud.state(HudState::Hidden),
        }
        self.ready_tip();
    }

    fn cancel(&mut self) {
        self.job_launch = None;
        paste::revoke_enter();
        paste::cancel_pastes_upto(self.job);
        self.recorder = None;
        self.endpoint = None;
        self.resume_wake();
        if self.current_job.is_some() {
            // Çalışan çeviriyi kes, kuyruktaki eski işleri at.
            let _ = self.stt_tx.send(SttCmd::Cancel { up_to: self.job });
        }
        self.current_job = None;
        self.job_target = None;
        self.pending_notice = None;
        self.sync_hook_flag();
        self.hud.state(HudState::Hidden);
        log::info!("iptal edildi");
        self.ready_tip();
    }

    fn handle_action(&mut self, a: Action) {
        match a {
            Action::None => {}
            Action::Start => self.begin_recording(),
            Action::Stop => self.stop_and_transcribe(),
            Action::Cancel => self.cancel(),
        }
    }

    fn on_hotkey(&mut self, e: TimedEvent) {
        self.hook_seq = e.seq;
        // Otomatik bitiş/iptalin hemen ardından gelen basış (kullanıcı "durdur" demek istemişti) yeni kayıt başlatmaz.
        if matches!(e.ev, HotkeyEvent::Down) && self.auto_end_at.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            log::info!("otomatik bitişten hemen sonraki basış yok sayıldı");
            return;
        }
        // Kısa/uzun basış kararı kancada alınan zaman damgalarıyla verilir (mikrofon açılış
        // süresi ve denetleyici gecikmesi etkilemez).
        let a = match e.ev {
            HotkeyEvent::Down => self.session.on_down(e.ms),
            HotkeyEvent::Up => self.session.on_up(e.ms),
            HotkeyEvent::Esc => self.session.on_esc(),
        };
        // Kendi kısayolumuz kullanıcı girdisi sayılmaz, ama bir işin girdi tabanını YALNIZ o işin kaydını gerçekten
        // durduran olay (ve onun hemen ardından gelen bırakışı) yeniler. STT sürerken yok sayılan basışlar yenilemez.
        let now = paste::now_tick().max(1);
        if a == Action::Stop && self.rec_via_wake {
            if let Some(b) = &self.cur_baseline {
                b.store(now, std::sync::atomic::Ordering::SeqCst);
                self.tail_baseline = matches!(e.ev, HotkeyEvent::Down).then(|| (b.clone(), Instant::now()));
            }
        } else if matches!(e.ev, HotkeyEvent::Up)
            && let Some((b, at)) = self.tail_baseline.take()
            && at.elapsed() < Duration::from_secs(5)
        {
            b.store(now, std::sync::atomic::Ordering::SeqCst);
        } else if matches!(e.ev, HotkeyEvent::Down) {
            self.tail_baseline = None;
        }
        self.handle_action(a);
        self.sync_hook_flag();
    }

    fn on_stt(&mut self, e: SttEvent) {
        match e {
            SttEvent::Loaded { ms, generation } => {
                if generation != self.load_gen {
                    log::info!("eski nesil model yüklemesi yok sayıldı");
                    return;
                }
                self.loading = false;
                self.loaded = true;
                self.last_activity = Instant::now();
                log::info!("model yüklendi: {ms} ms; işlem belleği {:.0} MB", crate::sys::private_mb());
                self.ready_tip();
            }
            SttEvent::LoadFailed { err, generation } => {
                if generation != self.load_gen {
                    log::info!("eski nesil model yükleme hatası yok sayıldı");
                    return;
                }
                self.loading = false;
                self.loaded = false;
                log::error!("model yüklenemedi: {err}");
                // Boyutu doğru ama yüklenemeyen varsayılan model bozuk sayılır: ayarlarda indirme düğmesi açılır.
                if self.cfg.model == config::DEFAULT_MODEL && self.model_path().exists() {
                    stt::MODEL_SUSPECT.store(true, std::sync::atomic::Ordering::Relaxed);
                    self.ui.send(UiMsg::ModelsChanged);
                }
                // Etkin kayıt/çeviri sürerken katmanı ezme (kayıt görünmez olurdu).
                if !self.session.is_busy() {
                    self.hud.state(HudState::Notice("Model yüklenemedi".into()));
                }
                self.tip("model yüklenemedi (günlüğe bakın)");
            }
            SttEvent::Unloaded => {
                self.loaded = false;
                self.loading = false;
                log::info!("model bellekten çıkarıldı; işlem belleği {:.0} MB", crate::sys::private_mb());
                self.ready_tip();
            }
            SttEvent::WorkerLost => {
                log::warn!("whisper alt süreci kayboldu; model yüklü değil sayılıyor");
                self.loaded = false;
                self.loading = false;
                self.ready_tip();
            }
            SttEvent::Done { id, text, raw_len, ms } => {
                self.loaded = true;
                self.last_activity = Instant::now();
                if self.current_job != Some(id) {
                    log::info!("iptal edilmiş işin sonucu atıldı");
                    return;
                }
                log::info!("çeviri bitti: {ms} ms, ham {raw_len} karakter, yazılacak {} karakter",
                    text.as_ref().map(|t| t.chars().count()).unwrap_or(0));
                // Sıra: uyandırma ifadesi kırpma → sesli "gönder" komutu (HAM metinde) → sözlük düzeltmeleri (kalan metne).
                let mut voice_send = false;
                let dict_on = self.cfg.dict_rules;
                let text = text
                    .map(|t| if self.job_wake { wake::strip_wake_phrase(&t) } else { t })
                    .map(|t| match self.cfg.voice_send.then(|| crate::voice_cmd::strip_send_command(&t)).flatten() {
                        Some(rest) => {
                            voice_send = true;
                            rest
                        }
                        None => t,
                    })
                    .map(|t| if dict_on { self.dict.dict().apply(&t) } else { t })
                    .filter(|t| !t.trim().is_empty() || voice_send);
                // Son dikte (herhangi bir tür) STT bitiminde, iş kimliğiyle kaydedilir; teslim kuyruğundan bağımsızdır ve
                // daha eski bir işin sonucu onu ezemez. Teslim edilemeyen uyandırma komutları ayrıca kurtarma listesindedir.
                if let Some(t) = &text
                    && !t.trim().is_empty()
                {
                    self.last_text.set(id, t.clone());
                }
                match text {
                    Some(t) => {
                        let target = self.job_target.take();
                        let enter = if voice_send {
                            log::info!("sesli gönder: evet");
                            Some(paste::enter_auth_forced(self.job_epoch, self.job_tick))
                        } else if self.job_wake {
                            // Uyandırma diktesinde genel auto_send geçerli değildir: yalnız wake_auto_send ya da sesli komut.
                            None
                        } else {
                            paste::enter_auth_for(self.cfg.auto_send, self.job_epoch, self.job_tick)
                        };
                        let _ = self.paste_tx.send((t, target, enter, id, self.job_launch.take()));
                        self.finish_idle(None);
                    }
                    None => self.finish_idle(Some("Konuşma algılanmadı")),
                }
            }
            SttEvent::Failed { id, error, timed_out } => {
                log::error!("çeviri hatası: {error}");
                if self.current_job == Some(id) {
                    self.finish_idle(Some(if timed_out { "Çeviri zaman aşımına uğradı" } else { "Çeviri başarısız" }));
                }
            }
        }
    }

    fn on_config(&mut self, mut new: Config) {
        new.sanitize();
        let old = self.cfg.clone();
        if new == old {
            return;
        }
        if let Err(e) = config::save(&new) {
            log::warn!("yapılandırma kaydedilemedi: {e}");
        }
        if new.hotkey != old.hotkey {
            hotkey::set_hotkey(new.hotkey.clone());
        }
        if new.overlay_position != old.overlay_position {
            self.hud.position(new.overlay_position);
        }
        if new.start_with_windows != old.start_with_windows
            && let Err(e) = crate::sys::set_autostart(new.start_with_windows)
        {
            log::warn!("{e}");
        }
        if (old.voice_send && !new.voice_send) || (old.wake_auto_send && !new.wake_auto_send) {
            paste::revoke_enter();
        }
        self.cfg = new.clone();
        if hud_style(&new) != hud_style(&old) {
            self.hud.style(hud_style(&new));
        }
        paste::set_auto_send(new.auto_send);
        *self.shared_cfg.lock() = new.clone();
        if let Some(w) = &self.wake {
            w.set_sensitivity(wake::Sensitivity::from_name(&new.wake_sensitivity));
        }
        self.sync_hub();
        self.game_update(true);
        self.ui.send(UiMsg::Autostart(new.start_with_windows));
        self.ui.send(UiMsg::Cfg(Box::new(new.clone())));
        if new.model != old.model {
            self.loaded = false;
            self.loading = false;
            self.load_gen += 1; // uçuştaki eski yükleme sonuçları yok sayılsın
            let _ = self.stt_tx.send(SttCmd::Unload);
            self.start_load();
        }
        log::info!("ayarlar uygulandı (kısayol {})", self.cfg.hotkey.label());
        self.ready_tip();
    }

    fn tick_recording(&mut self) {
        let Some(rec) = &self.recorder else { return };
        if let Some(err) = rec.take_error() {
            // Akış hatası (ör. USB mikrofon çıkarıldı): kaydı bitir, eldeki sesi çevir, kullanıcıya bildir.
            log::warn!("kayıt sırasında hata: {err}");
            self.pending_notice = Some("Mikrofon bağlantısı koptu".into());
            let a = self.session.force_stop();
            if a == Action::None {
                self.pending_notice = None;
            }
            self.handle_action(a);
            self.sync_hook_flag();
            // Ortak akış hatası kayıt tarafından tüketildi: akışı kapat, kısa süre sonra yeniden kur.
            if self.hub.is_some() && self.recorder.is_none() {
                log::warn!("ortak mikrofon akışı yeniden kurulacak");
                self.drop_hub();
                self.hub_retry_at = Some(Instant::now() + Duration::from_secs(3));
            }
            return;
        }
        if !self.listening_shown && rec.got_first_sample() {
            self.listening_shown = true;
            log::info!("ilk örnek {} ms sonra geldi", self.rec_started.elapsed().as_millis());
            self.hud.state(HudState::Listening);
        }
        if self.listening_shown && self.last_levels.elapsed() >= Duration::from_millis(30) {
            self.last_levels = Instant::now();
            let tail = rec.tail();
            let l = audio::compute_levels(&tail, rec.rate, &mut self.levels);
            self.hud.levels(l);
        }
        self.tick_endpoint();
        if self.rec_started.elapsed().as_secs() >= audio::MAX_RECORD_SECS {
            log::info!("kayıt süre sınırına ulaştı");
            let a = self.session.force_stop();
            self.handle_action(a);
            self.sync_hook_flag();
        }
    }

    /// Konuşma bitişi: uyandırma kaydında hemen, kısa basışla başlayan (eller serbest) kayıtta
    /// kısa basış bırakıldıktan sonra devreye girer. Basılı tutma kipine dokunmaz.
    fn tick_endpoint(&mut self) {
        if !self.cfg.auto_end {
            self.hud.countdown(None);
            return;
        }
        let hands_free = matches!(self.session.phase, Phase::Recording { held: false, .. });
        if self.endpoint.is_none() && hands_free && self.recorder.is_some() {
            let n = self.recorder.as_ref().map(|r| r.len()).unwrap_or(0);
            self.ep_pos = n;
            self.ep_last = Instant::now();
            self.endpoint = Some(Endpointer::new(self.silence_ms(), SHORT_MAX_MS, Some(SHORT_NO_SPEECH_MS), 0));
        }
        let dt = self.ep_last.elapsed().as_millis() as u32;
        if dt < 30 {
            return;
        }
        let (Some(rec), Some(ep)) = (&self.recorder, &mut self.endpoint) else { return };
        // Süre gerçek geçen zamana bağlıdır: örnek gelmese de üst sınırlar ilerler.
        let n = rec.len();
        let db = rec.level_db_since(self.ep_pos);
        if db.is_some() {
            self.ep_pos = n;
        }
        self.ep_last = Instant::now();
        // Başlama tonu (+200 ms) tabana karışmasın: o aralıkta ses seviyesi beslenmez, yalnız süre ilerler.
        let db = if self.tone_skip_until.is_some_and(|t| Instant::now() < t) { None } else { db };
        let verdict = ep.feed(db, dt);
        let frac = if self.cfg.countdown_ring { ep.silence_fraction() } else { None };
        self.hud.countdown(frac);
        match verdict {
            End::None => {}
            End::Silence | End::MaxLength => {
                log::info!("konuşma bitti (sessizlik/süre); kayıt kendiliğinden bitiriliyor");
                self.auto_end_at = Some(Instant::now());
                let a = self.session.force_stop();
                self.handle_action(a);
                self.sync_hook_flag();
            }
            End::NoSpeech => {
                self.auto_end_at = Some(Instant::now());
                // Konuşma asla atılmaz: kayıtta konuşma-benzeri ses (tepe > -50 dBFS) varsa yazıya çevrilir;
                // yalnız gerçekten sessiz kayıt sessizce iptal edilir (Whisper'ın boşluktaki uydurma metni de süzülür).
                let peak = self.recorder.as_ref().map(|r| r.max_frame_db_excluding(self.tone_samples)).unwrap_or(-120.0);
                let a = if peak > NO_SPEECH_KEEP_DB {
                    log::info!("başlangıç eşiği aşılmadı ama kayıtta ses var (tepe {peak:.0} dB); yazıya çevriliyor");
                    self.session.force_stop()
                } else {
                    log::info!("konuşma gelmedi (tepe {peak:.0} dB); kayıt sessizce iptal edildi");
                    self.session.on_esc()
                };
                self.handle_action(a);
                self.sync_hook_flag();
            }
        }
    }

    /// Ortak akış hata verdiyse (mikrofon çıkarıldı) kapat; `sync_hub` 10 sn sonra yeniden dener.
    fn hub_health(&mut self) {
        // Hata yalnız kayıt yokken tüketilir (kayıt sürerken kayıt tarafı ele alır; yoksa hata kaybolur).
        if self.recorder.is_none()
            && let Some(h) = &self.hub
            && let Some(err) = h.take_error()
        {
            log::warn!("sürekli akış hatası: {err}; akış kapatılıp yeniden denenecek");
            self.drop_hub();
            self.hub_retry_at = Some(Instant::now() + Duration::from_secs(10));
        }
        if self.hub.is_none() && self.hub_retry_at.is_some_and(|t| Instant::now() >= t) {
            self.sync_hub();
        }
    }

    fn on_wake(&mut self, score: f32, wgen: u64) {
        if wgen != self.wake_gen
            || self.wake.is_none()
            || !self.cfg.wake_word_enabled
            || self.game.active
            || self.session.is_busy()
            || self.opts.fake_audio.is_some()
        {
            return;
        }
        log::info!("uyandırma algılandı: skor {score:.2}");
        // Girdi tabanı ve ön pencere: bekleme sırasında kullanıcı etkileşimi olursa odak çalınmaz.
        self.cur_baseline = Some(Arc::new(std::sync::atomic::AtomicU32::new(paste::now_tick().max(1))));
        self.tail_baseline = None;
        self.wake_fg = paste::capture_target().foreground;
        self.hook_seq = hotkey::current_seq();
        if self.session.start_hands_free() == Action::Start {
            self.rec_via_wake = true;
            self.begin_recording();
            self.sync_hook_flag();
            self.maybe_launch_claude();
        }
    }

    /// YALNIZ "Hey Ultron" tetiğinde: Ultron penceresi (başlığı "Ultron") yoksa yeni bir tane başlatır.
    /// Başka claude.exe süreçleri hiçbir şekilde sayılmaz. Metin sonra YALNIZ Ultron penceresine yazılır.
    fn maybe_launch_claude(&mut self) {
        if !self.rec_via_wake {
            return;
        }
        // Başlatma kapalıysa yalnız zaten açık bir Ultron penceresine yazılır (yoksa komut tepside kalır).
        let open = crate::ultron::find_window().is_some();
        if !self.cfg.wake_launch_claude {
            return;
        }
        let since = self.last_launch.map(|t| t.elapsed().as_millis() as u64);
        match crate::claude_launch::plan(true, true, open, since) {
            // Hazırlık beklemesi son başlatmanın GENEL kaydından okunur (ultron::readiness); her uyandırma aynı kuralı izler.
            crate::claude_launch::Plan::AlreadyOpen => log::info!("ultron penceresi açık"),
            crate::claude_launch::Plan::Throttled => log::info!("az önce başlatıldı; pencere bekleniyor"),
            crate::claude_launch::Plan::Launch => {
                if self.opts.dry_paste || self.opts.fake_stream.is_some() {
                    log::info!("claude başlatılmadı (test kipi)");
                    return;
                }
                // Başlatma öncesi pencere kümesi: yeni pencere önce/sonra farkıyla bulunur ve yalnız o hedef olur.
                let pre = crate::ultron::snapshot();
                if let Some(claude) = crate::claude_launch::launch(&self.cfg.claude_path, &self.cfg.claude_start_dir) {
                    log::info!("claude başlatıldı (ultron penceresi)");
                    self.last_launch = Some(Instant::now());
                    crate::ultron::note_launch(pre, claude);
                }
            }
            crate::claude_launch::Plan::Skip => {}
        }
    }

    /// Uyandırma iş parçacığı + ortak akışı kapatır (önce iş parçacığı, sonra akış); nesil artar.
    fn drop_hub(&mut self) {
        self.wake = None;
        self.hub = None;
        self.hub_cfg = None;
        self.wake_gen += 1;
    }

    /// Ortak mikrofon akışı + uyandırma iş parçacığı: ayarlara göre aç/kapat.
    fn sync_hub(&mut self) {
        if self.recorder.is_some() {
            // Kayıt akışı kullanıyor olabilir: yeniden kurulum kayıt bitince.
            self.hub_dirty = true;
            return;
        }
        let fake = self.opts.fake_stream.is_some();
        let want_wake = self.cfg.wake_word_enabled;
        let want = hub_wanted(want_wake, fake, self.game.active, self.opts.fake_audio.is_some());
        let desired = (self.cfg.microphone.clone(), want_wake);
        if !want || (self.hub.is_some() && self.hub_cfg.as_ref() != Some(&desired)) {
            if self.hub.is_some() {
                log::info!("sürekli mikrofon akışı kapatılıyor");
            }
            self.drop_hub();
        }
        if !want || self.hub.is_some() {
            return;
        }
        if self.hub_retry_at.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded::<Vec<f32>>(256);
        let tx_opt = if want_wake { Some(tx) } else { None };
        let hub = match &self.opts.fake_stream {
            Some((s, r)) => Ok(MicHub::open_fake(s.clone(), *r, tx_opt)),
            None => MicHub::open(&self.cfg.microphone, tx_opt),
        };
        match hub {
            Ok(h) => {
                log::info!("sürekli mikrofon akışı açıldı ({} Hz)", h.rate);
                let mut wake_failed = false;
                if want_wake {
                    self.wake_gen += 1;
                    let wgen = self.wake_gen;
                    let ev = self.ev_tx.clone();
                    let sens = wake::Sensitivity::from_name(&self.cfg.wake_sensitivity);
                    match wake::spawn(rx, h.rate, sens, move |score| {
                        let _ = ev.send(Event::WakeDetected(score, wgen));
                    }) {
                        Ok(w) => self.wake = Some(w),
                        Err(e) => {
                            log::error!("uyandırma başlatılamadı: {e}; mikrofon akışı kapatıldı, 10 sn sonra yeniden denenecek");
                            wake_failed = true;
                        }
                    }
                }
                if wake_failed {
                    // `h` burada düşer: mikrofon, çalışmayan bir algılayıcı için açık kalmaz.
                    self.hub_retry_at = Some(Instant::now() + Duration::from_secs(10));
                    return;
                }
                self.hub = Some(h);
                self.hub_cfg = Some(desired);
                self.hub_retry_at = None;
            }
            Err(e) => {
                log::warn!("sürekli mikrofon akışı açılamadı: {e}; 10 sn sonra yeniden denenecek");
                self.hub_retry_at = Some(Instant::now() + Duration::from_secs(10));
            }
        }
    }

    /// Oyun modu kararı. `force`: ayar değişti, hemen yokla.
    fn game_update(&mut self, force: bool) {
        let mode = gamemode::Mode::from_name(&self.cfg.game_mode);
        let now = Instant::now();
        if !force && now < self.next_probe {
            return;
        }
        self.next_probe = now + gamemode::POLL_EVERY;
        let forced = self.opts.force_game_secs.is_some_and(|s| self.started.elapsed() < Duration::from_secs(s));
        let cond = mode == gamemode::Mode::Auto && (forced || gamemode::probe(&self.cfg.game_processes));
        match self.game.update(mode, cond, now) {
            Some(true) => self.enter_game(),
            Some(false) => self.exit_game(),
            None => {}
        }
    }

    fn enter_game(&mut self) {
        log::info!("oyun modu: başladı (model, mikrofon, kanca ve katman kapatılıyor)");
        if self.session.is_busy() {
            self.session = Session::default();
            self.cancel();
        }
        self.drop_hub();
        log::info!("oyun modu: mikrofon akışı ve uyandırma iş parçacığı kapatıldı");
        self.loaded = false;
        self.loading = false;
        self.load_gen += 1;
        let _ = self.stt_tx.send(SttCmd::Unload);
        if !self.opts.no_hook {
            hotkey::suspend();
            log::info!("oyun modu: klavye kancası söküldü");
        }
        self.hud = Hud(None);
        self.tip("oyun modu (beklemede)");
        crate::sys::trim_working_set();
        log::info!("oyun modu: çalışma kümesi küçültüldü ({:.1} MB)", crate::sys::working_set_mb());
    }

    fn exit_game(&mut self) {
        log::info!("oyun modu: bitti (kanca, uyandırma ve model geri geliyor)");
        if !self.opts.no_hook
            && let Err(e) = hotkey::resume(self.cfg.hotkey.clone())
        {
            log::error!("kanca yeniden kurulamadı: {e}");
        }
        self.hud = Hud::spawn(self.cfg.overlay_position);
        self.sync_hub();
        self.start_load();
        self.ready_tip();
    }

    fn idle_check(&mut self) {
        let mins = self.cfg.idle_unload_minutes;
        if mins == 0 || !self.loaded || self.session.is_busy() {
            return;
        }
        if self.last_activity.elapsed() >= Duration::from_secs(mins as u64 * 60) {
            log::info!("boşta bekleme süresi doldu; model çıkarılıyor");
            self.loaded = false;
            let _ = self.stt_tx.send(SttCmd::Unload);
        }
    }
}

/// Denetleyici iş parçacığını başlatır.
pub fn spawn(
    cfg: Config,
    shared_cfg: Arc<Mutex<Config>>,
    opts: Options,
    ui: UiHandle,
    rx: Receiver<Event>,
    ev_tx: Sender<Event>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("denetleyici".into()).spawn(move || {
        let (stt_tx, stt_rx) = crossbeam_channel::unbounded();
        let (stt_ev_tx, stt_ev_rx) = crossbeam_channel::unbounded();
        let stt_handle = match stt::spawn(stt_rx, stt_ev_tx) {
            Ok(h) => h,
            Err(e) => {
                log::error!("whisper iş parçacığı başlatılamadı: {e}");
                return;
            }
        };
        // Whisper olaylarını denetleyici kuyruğuna aktar.
        let fwd = ev_tx.clone();
        std::thread::spawn(move || {
            while let Ok(e) = stt_ev_rx.recv() {
                if fwd.send(Event::Stt(e)).is_err() {
                    break;
                }
            }
        });
        let (paste_tx, paste_rx) = crossbeam_channel::unbounded::<PasteMsg>();
        let paste_ev = ev_tx.clone();
        let dry = opts.dry_paste;
        // Kapanırken bekleyen pano geri yüklemesi bitsin diye iş parçacığı sonunda beklenir.
        let paste_handle = std::thread::spawn(move || {
            // Uygulamaya ait gizli pano sahibi pencere (kendi ileti döngüsüyle).
            let owner = paste::ClipOwner::new();
            if owner.is_none() {
                log::warn!("pano sahibi pencere oluşturulamadı; metin doğrudan Unicode ile yazılacak");
            }
            while let Ok((t, mut target, enter, jid, wait)) = paste_rx.recv() {
                if jid == COPY_ONLY_JOB {
                    copy_with_notice(&t, owner.as_ref(), &paste_ev, "Panoya kopyalandı");
                    continue;
                }
                if paste::paste_cancelled(jid) {
                    log::info!("iptal edilen yapıştırma atlandı");
                    continue;
                }
                let n = t.chars().count();
                // Teslim edilemeyen uyandırma komutu: panoya YAZILMAZ; bellekteki kurtarma listesine eklenir + HUD.
                let undelivered = |s: &str, why: &str| {
                    if !s.trim().is_empty() {
                        let _ = paste_ev.send(Event::Undelivered(s.to_string(), why.to_string()));
                    }
                };
                if dry {
                    log::info!("kuru yapıştırma: {n} karakter{}", if enter.is_some() { " + Enter" } else { "" });
                    continue;
                }
                let mut enter = enter;
                let is_wake = wait.is_some();
                if let Some(job) = wait {
                    // "Hey Ultron": metin YALNIZ Ultron penceresine yazılır. Pencere yeni açıldıysa görünmesini ve isteminin
                    // hazır olmasını bekle; öne getir ve odağı doğrula. Olmazsa başka pencereye ASLA yazma; panoya da yazma: kurtarma listesine ekle.
                    let hwnd = loop {
                        if paste::paste_cancelled(jid) {
                            break None;
                        }
                        match crate::ultron::readiness() {
                            crate::ultron::Ready::Go => break crate::ultron::find_window(),
                            crate::ultron::Ready::Wait => std::thread::sleep(Duration::from_millis(100)),
                            crate::ultron::Ready::GiveUp => break None,
                        }
                    };
                    if paste::paste_cancelled(jid) {
                        continue;
                    }
                    // Bekleme sırasında kullanıcı girdisi/pencere değişimi olduysa odak ÇALINMAZ (taban uyandırma anında alındı).
                    let steal_ok = hwnd.is_some_and(|h| {
                        let input = paste::user_input_since(job.baseline.load(std::sync::atomic::Ordering::SeqCst), 250);
                        crate::ultron::steal_allowed(input, paste::capture_target().foreground, job.wake_fg, h)
                    });
                    // Odaklama denemeleri (~1,2 sn) sürerken de kullanıcı girdisi/pencere değişimi denetlenir.
                    let abort = |h: isize| {
                        paste::user_input_since(job.baseline.load(std::sync::atomic::Ordering::SeqCst), 250) || {
                            let fg = paste::capture_target().foreground;
                            fg != job.wake_fg && fg != h
                        }
                    };
                    if hwnd.is_some() && !steal_ok {
                        log::info!("bekleme sırasında kullanıcı girdisi/pencere değişimi; odak çalınmadı");
                    }
                    let resolved = hwnd.filter(|_| steal_ok).filter(|h| crate::ultron::focus_window(*h, &|| abort(*h))).and_then(|h| {
                        let nt = paste::capture_target();
                        (nt.foreground == h).then_some(nt)
                    });
                    let Some(nt) = resolved else {
                        log::info!("ultron penceresi hazır/odaklanabilir değil; komut teslim edilemedi");
                        let why = if hwnd.is_none() { "pencere bulunamadı" } else if !steal_ok { "başka işlem yapıldı" } else { "odaklanamadı" };
                        if t.is_empty() {
                            let _ = paste_ev.send(Event::PasteNotice("Ultron penceresi hazır değil; Enter gönderilemedi".into()));
                        } else {
                            undelivered(&t, why);
                        }
                        continue;
                    };
                    target = Some(nt);
                    // Odak doğrulandı: Enter (sesli "gönder" ya da wake_auto_send) güvenli yoldan, taze girdi tabanıyla.
                    if enter.is_some() || job.auto_enter {
                        enter = Some(paste::enter_auth_forced(job.epoch, paste::now_tick()));
                    }
                }
                let want_enter = enter.is_some();
                match paste::paste_text(&t, target, owner.as_ref(), enter, is_wake) {
                    Ok(sent) => {
                        log::info!("yapıştırıldı: {n} karakter");
                        if want_enter && !sent {
                            // Enter gönderilemedi (odak/yetki/kullanıcı girdisi/hedef değişti).
                            let _ = paste_ev.send(Event::PasteNotice("Enter gönderilemedi".into()));
                        }
                    }
                    Err(paste::PasteError::RestoreFailed) => {
                        // Metin zaten yapıştırıldı; yeniden yapıştırmayı söyleme.
                        log::warn!("pano geri konamadı (metin yapıştırıldı)");
                        let _ = paste_ev.send(Event::PasteNotice(paste::PasteError::RestoreFailed.notice().to_string()));
                    }
                    Err(e) => {
                        log::warn!("yapıştırılamadı: {e}");
                        if is_wake && !t.is_empty() {
                            undelivered(&t, "yazılamadı");
                        } else {
                            let _ = paste_ev.send(Event::PasteNotice(e.notice().to_string()));
                        }
                    }
                }
            }
        });

        paste::set_auto_send(cfg.auto_send);
        let mut hud = Hud::spawn(cfg.overlay_position);
        hud.style(hud_style(&cfg));
        let mut app = App {
            cfg,
            shared_cfg,
            opts,
            session: Session::default(),
            recorder: None,
            levels: audio::LevelState::default(),
            hud,
            ui,
            stt_tx: stt_tx.clone(),
            ev_tx,
            paste_tx,
            hub: None,
            wake: None,
            hub_cfg: None,
            hub_retry_at: None,
            wake_gen: 0,
            hub_dirty: false,
            auto_end_at: None,
            job_tick: 0,
            job_epoch: 0,
            last_launch: None,
            tone_skip_until: None,
            tone_samples: None,
            last_text: Default::default(),
            cur_baseline: None,
            tail_baseline: None,
            undelivered: Default::default(),
            wake_fg: 0,
            job_launch: None,
            game: gamemode::Machine::new(),
            next_probe: Instant::now(),
            started: Instant::now(),
            dict: {
                let mut d = crate::dict::Store::new();
                d.refresh();
                d
            },
            rec_via_wake: false,
            job_wake: false,
            endpoint: None,
            ep_pos: 0,
            ep_last: Instant::now(),
            job: 0,
            current_job: None,
            job_target: None,
            pending_notice: None,
            load_gen: 0,
            hook_seq: 0,
            loaded: false,
            loading: false,
            downloading: false,
            listening_shown: false,
            rec_started: Instant::now(),
            last_activity: Instant::now(),
            last_levels: Instant::now(),
        };
        // Oyun modu ilk yoklaması; oyundaysak model/mikrofon hiç açılmaz.
        app.game_update(true);
        if !app.game.active {
            // Model açılışta arka planda yüklenir (yoksa indirilir).
            app.start_load();
            app.sync_hub();
        }
        app.ready_tip();
        if let Some(ms) = app.opts.auto_press_ms {
            let tx = app.ev_tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(ms));
                let _ = tx.send(Event::AutoPress);
            });
        }

        loop {
            let timeout = if app.recorder.is_some() {
                Duration::from_millis(15)
            } else if app.game.active {
                Duration::from_millis(2500)
            } else {
                Duration::from_millis(500)
            };
            match rx.recv_timeout(timeout) {
                Ok(Event::Quit) => break,
                Ok(Event::AutoPress) => {
                    // Kısa basış: Down + (100 ms sonra) Up.
                    let t = app.hook_seq.wrapping_add(1);
                    app.on_hotkey(TimedEvent { ev: HotkeyEvent::Down, ms: 1000, seq: t });
                    app.on_hotkey(TimedEvent { ev: HotkeyEvent::Up, ms: 1100, seq: t });
                }
                Ok(Event::WakeDetected(score, wgen)) => app.on_wake(score, wgen),
                Ok(Event::Hotkey(e)) => {
                    if !app.game.active {
                        app.on_hotkey(e)
                    }
                }
                Ok(Event::Stt(e)) => app.on_stt(e),
                Ok(Event::ConfigSaved(c)) => app.on_config(*c),
                Ok(Event::SettingsSaved(b)) => {
                    let (orig, new) = *b;
                    let merged = config::merge_changes(&app.cfg, &orig, &new);
                    app.on_config(merged);
                }
                Ok(Event::CopyLast) => match app.last_text.text().map(str::to_string) {
                    Some(t) => {
                        let _ = app.paste_tx.send((t, None, None, COPY_ONLY_JOB, None));
                    }
                    None => app.hud_if_idle(HudState::Notice("Kopyalanacak dikte yok".into())),
                },
                Ok(Event::AutostartChanged(on)) => {
                    let mut c = app.cfg.clone();
                    c.start_with_windows = on;
                    app.on_config(c);
                }
                Ok(Event::DownloadModel) => {
                    let p = config::models_dir().join(config::DEFAULT_MODEL);
                    if !stt::default_model_ok(&p) {
                        app.start_download();
                    } else {
                        app.ui.send(UiMsg::ModelsChanged);
                    }
                }
                Ok(Event::Undelivered(t, why)) => {
                    let (_, evicted) = app.undelivered.push(t, crate::recovery::local_hhmm(), why);
                    app.sync_recovery_menu();
                    // Başarısızlık bildirimi burada (listeye eklendikten sonra) üretilir; düşen girdi sessiz kalmaz.
                    let msg = if evicted { format!("{WAKE_FAILED}. {EVICTED_NOTICE}") } else { WAKE_FAILED.to_string() };
                    let _ = app.ev_tx.send(Event::PasteNotice(msg));
                }
                Ok(Event::CopyRecovery(id)) => match app.undelivered.get(id).map(|e| e.text.clone()) {
                    Some(t) => {
                        let _ = app.paste_tx.send((t, None, None, COPY_ONLY_JOB, None));
                    }
                    None => app.hud_if_idle(HudState::Notice("Bu komut artık listede yok".into())),
                },
                Ok(Event::PasteNotice(m)) => {
                    // Yeni kayıt/çeviri sürerken katmanı ezme; uyarı kaybolmasın diye sıraya alınır ve katman boşalınca gösterilir.
                    if !app.session.is_busy() {
                        app.hud.state(HudState::Notice(m));
                    } else if app.pending_notice.is_none() || m.starts_with(WAKE_FAILED) {
                        app.pending_notice = Some(m);
                    }
                }
                Ok(Event::DownloadProgress(p)) => {
                    app.hud_if_idle(HudState::Loading(Some(p)));
                    app.tip(&format!("model indiriliyor %{}", (p * 100.0) as u32));
                }
                Ok(Event::DownloadFinished(r)) => {
                    app.downloading = false;
                    match r {
                        Ok(()) => {
                            log::info!("model indirildi ve doğrulandı");
                            app.hud_if_idle(HudState::Hidden);
                            // Seçili model varsayılansa yükle; değilse yalnız dosya hazır olur.
                            app.start_load();
                            app.ready_tip();
                        }
                        Err(e) => {
                            log::error!("model indirilemedi: {e}");
                            app.hud_if_idle(HudState::Notice("Model indirilemedi".into()));
                            app.tip("model indirilemedi (günlüğe bakın)");
                        }
                    }
                    app.ui.send(UiMsg::ModelsChanged);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            app.tick_recording();
            app.idle_check();
            app.game_update(false);
            app.hub_health();
        }
        let _ = stt_tx.send(SttCmd::Quit);
        let _ = stt_handle.join();
        // Bekleyen yapıştırma/pano geri yüklemesi tamamlansın.
        drop(app);
        let _ = paste_handle.join();
        paste::clear_pending_now();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mikrofon_akisi_yalniz_gerektiginde_acik() {
        // uyandırma kapalı: akış yok (eski davranış); açık: var
        assert!(!hub_wanted(false, false, false, false));
        assert!(hub_wanted(true, false, false, false));
        // oyun modunda uyandırma açık olsa bile akış kapalı
        assert!(!hub_wanted(true, false, true, false));
        // test: sahte sürekli akış uyandırma kapalıyken de kurulur; --fake-audio akışı gerektirmez
        assert!(hub_wanted(false, true, false, false));
        assert!(!hub_wanted(true, true, false, true));
    }
}
