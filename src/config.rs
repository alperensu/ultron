//! Yapılandırma: `%APPDATA%/Fisilti/config.toml`, yollar ve kısayol adları.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_MODEL: &str = "ggml-large-v3-turbo.bin";
/// Değişmez Hugging Face revizyonu (commit); `main` kaymasın diye sabitlendi.
#[cfg(test)]
pub const MODEL_REVISION: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";
pub const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo.bin";
/// Beklenen boyut ve SHA-256 (HF API: lfs.oid, bu revizyonda).
pub const MODEL_SIZE: u64 = 1_624_555_275;
pub const MODEL_SHA256: &str = "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69";

/// Kısayol: değiştiriciler + tek tuş (ad olarak, ör. "Space", "F9", "A").
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: String,
}

impl Default for Hotkey {
    fn default() -> Self {
        Self { ctrl: false, alt: true, shift: false, win: false, key: "Space".into() }
    }
}

impl Hotkey {
    /// Tuşun sanal tuş kodu; bilinmeyen addaysa None.
    pub fn vk(&self) -> Option<u32> {
        vk_from_name(&self.key)
    }

    /// Okunabilir ad, ör. "Alt+Space".
    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        let mut s = parts.join("+");
        if !s.is_empty() {
            s.push('+');
        }
        s.push_str(&self.key);
        s
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OverlayPos {
    #[default]
    Bottom,
    Top,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub hotkey: Hotkey,
    /// Boş = varsayılan mikrofon.
    pub microphone: String,
    /// Modeller klasöründeki dosya adı.
    pub model: String,
    /// "tr", "en" ya da "auto".
    pub language: String,
    /// Bu kadar dakika kullanılmazsa model bellekten çıkar; 0 = hiç çıkarma.
    pub idle_unload_minutes: u32,
    pub overlay_position: OverlayPos,
    pub start_with_windows: bool,
    /// "Hey Ultron" uyandırma kelimesi (mikrofon akışı sürekli açık kalır).
    pub wake_word_enabled: bool,
    /// "dusuk" | "orta" | "yuksek".
    pub wake_sensitivity: String,
    /// Kısa basışta/uyandırmada konuşma bitince kaydı kendiliğinden bitir.
    pub auto_end: bool,
    /// Konuşma sonrası sessizlik süresi (sn, 0,8–3).
    pub silence_secs: f32,
    /// Yapıştırdıktan sonra Enter gönder (varsayılan kapalı: Enter'a kullanıcı basar).
    pub auto_send: bool,
    /// "otomatik" | "acik" | "kapali".
    pub game_mode: String,
    /// Oyun sayılan süreç adları (küçük/büyük harf duyarsız).
    pub game_processes: Vec<String>,
    /// "Hey Ultron" algılanınca açık Claude Code oturumu yoksa yeni bir tane başlat (yalnız uyandırmada).
    pub wake_launch_claude: bool,
    /// Claude yürütülebilir yolu; boşsa `%USERPROFILE%\\.local\\bin\\claude.exe`, yoksa PATH.
    pub claude_path: String,
    /// Claude başlangıç klasörü; boşsa `%USERPROFILE%\\Documents`.
    pub claude_start_dir: String,
    /// Sesli "gönder" komutu: metin sonunda "enter'a bas", "mesajı gönder" vb. varsa Enter gönderilir.
    pub voice_send: bool,
    /// Kişisel sözlük: ifadeleri Whisper'a ipucu olarak ver.
    pub dict_hint: bool,
    /// Kişisel sözlük: "yanlış => doğru" düzeltme kurallarını uygula.
    pub dict_rules: bool,
    /// Gösterge teması: "jarvis" | "ultron" | "minimal" | "neon".
    pub hud_theme: String,
    /// "Hey Ultron" ile tetiklenen kayıtta seçili temadan bağımsız Ultron teması.
    pub wake_ultron_theme: bool,
    /// "kucuk" (0,8) | "orta" (1,0) | "buyuk" (1,25).
    pub hud_size: String,
    /// Gösterge saydamlığı, yüzde (60–100).
    pub hud_opacity: u8,
    /// Otomatik bitişte konuşma sonrası kalan sessizlik süresini halka olarak göster.
    pub countdown_ring: bool,
    /// Başlama/bitiş için kısa ses efektleri (oyun modunda çalmaz).
    pub sound_effects: bool,
    /// "sade" | "normal" | "canli": parıltı ve veri noktası miktarı.
    pub hud_density: String,
    /// Hey Ultron ile Ultron penceresine yazılan metinden sonra Enter'a kendiliğinden bas.
    pub wake_auto_send: bool,
}

/// Ayarlar penceresi kaydı: yalnız pencerede DEĞİŞEN alanları (`orig` → `new`) güncel config'e (`base`) uygular;
/// pencere açıkken tepsiden yapılan değişiklikler ezilmez.
pub fn merge_changes(base: &Config, orig: &Config, new: &Config) -> Config {
    let mut m = base.clone();
    macro_rules! f {
        ($($x:ident),*) => { $( if new.$x != orig.$x { m.$x = new.$x.clone(); } )* };
    }
    f!(
        hotkey, microphone, model, language, idle_unload_minutes, overlay_position, start_with_windows, wake_word_enabled,
        wake_sensitivity, auto_end, silence_secs, auto_send, game_mode, game_processes, wake_launch_claude, claude_path,
        claude_start_dir, voice_send, dict_hint, dict_rules, hud_theme, wake_ultron_theme, hud_size, hud_opacity, countdown_ring,
        sound_effects, hud_density, wake_auto_send
    );
    m
}

pub fn default_game_processes() -> Vec<String> {
    [
        "VALORANT-Win64-Shipping.exe",
        "cs2.exe",
        "League of Legends.exe",
        "FortniteClient-Win64-Shipping.exe",
        "RobloxPlayerBeta.exe",
        "GTA5.exe",
        "r5apex.exe",
        "eldenring.exe",
        "Overwatch.exe",
        "Cyberpunk2077.exe",
        "RocketLeague.exe",
        "javaw.exe",
        "destiny2.exe",
        "Dota2.exe",
        "RainbowSix.exe",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: Hotkey::default(),
            microphone: String::new(),
            model: DEFAULT_MODEL.into(),
            language: "tr".into(),
            idle_unload_minutes: 15,
            overlay_position: OverlayPos::Bottom,
            start_with_windows: false,
            wake_word_enabled: false, // ara sürüm: Hey Ultron henüz varsayılan kapalı
            wake_sensitivity: "orta".into(),
            auto_end: true,
            silence_secs: 1.2,
            auto_send: false,
            game_mode: "kapali".into(), // ara sürüm: oyun modu varsayılan kapalı
            game_processes: default_game_processes(),
            wake_launch_claude: true,
            claude_path: String::new(),
            claude_start_dir: String::new(),
            voice_send: true,
            dict_hint: true,
            dict_rules: true,
            hud_theme: "jarvis".into(),
            wake_ultron_theme: true,
            hud_size: "orta".into(),
            hud_opacity: 100,
            countdown_ring: true,
            sound_effects: false,
            hud_density: "normal".into(),
            wake_auto_send: true,
        }
    }
}

impl Config {
    /// Geçersiz değerleri güvenli varsayılana çeker.
    pub fn sanitize(&mut self) {
        if self.hotkey.vk().is_none() {
            self.hotkey = Hotkey::default();
        }
        // Değiştirici olmayan tek tuş yazmayı bozar; Alt'a çevir.
        let h = &mut self.hotkey;
        if !(h.ctrl || h.alt || h.shift || h.win) && !is_function_key(&h.key) {
            h.alt = true;
        }
        if !matches!(self.language.as_str(), "tr" | "en" | "auto") {
            self.language = "tr".into();
        }
        if !valid_model_name(&self.model) {
            self.model = DEFAULT_MODEL.into();
        }
        self.idle_unload_minutes = self.idle_unload_minutes.min(24 * 60);
        if !matches!(self.wake_sensitivity.as_str(), "dusuk" | "orta" | "yuksek") {
            self.wake_sensitivity = "orta".into();
        }
        if !matches!(self.game_mode.as_str(), "otomatik" | "acik" | "kapali") {
            self.game_mode = "otomatik".into();
        }
        self.silence_secs = if self.silence_secs.is_finite() { self.silence_secs.clamp(0.8, 3.0) } else { 1.2 };
        self.game_processes.retain(|p| !p.trim().is_empty());
        for p in &mut self.game_processes {
            *p = p.trim().to_string();
        }
        self.game_processes.truncate(200);
        if !matches!(self.hud_theme.as_str(), "jarvis" | "ultron" | "minimal" | "neon") {
            self.hud_theme = "jarvis".into();
        }
        if !matches!(self.hud_size.as_str(), "kucuk" | "orta" | "buyuk") {
            self.hud_size = "orta".into();
        }
        if !matches!(self.hud_density.as_str(), "sade" | "normal" | "canli") {
            self.hud_density = "normal".into();
        }
        self.hud_opacity = self.hud_opacity.clamp(60, 100);
        self.claude_path = self.claude_path.trim().chars().take(400).collect();
        self.claude_start_dir = self.claude_start_dir.trim().chars().take(400).collect();
    }

    pub fn parse(text: &str) -> Config {
        // Alan düzeyinde hoşgörülü: geçersiz tek bir alan kendi varsayılanına düşer, diğerleri korunur.
        let mut c = match toml::from_str::<Config>(text) {
            Ok(c) => c,
            Err(_) => Self::parse_lenient(text),
        };
        c.sanitize();
        c
    }

    /// Alan alan ayrıştırır (yalnız tam ayrıştırma başarısızsa kullanılır). Günlüğe yalnız alan adı yazılır.
    fn parse_lenient(text: &str) -> Config {
        let default = Config::default();
        let Ok(table) = toml::from_str::<toml::Table>(text) else {
            log::warn!("config.toml okunamadı (TOML hatası); varsayılanlar kullanılıyor");
            return default;
        };
        let mut acc = default.clone();
        for (k, v) in table {
            let mut one = toml::Table::new();
            one.insert(k.clone(), v);
            match one.try_into::<Config>() {
                Ok(c) => acc = merge_changes(&acc, &default, &c),
                Err(_) => log::warn!("config.toml: '{k}' alanı geçersiz; varsayılan kullanılıyor"),
            }
        }
        acc
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

/// Model adı yalnız models klasöründeki bir `.bin` dosya adı olabilir: ayırıcı, `:` (sürücüye
/// göreli `C:x.bin`), `..`, mutlak yol, aygıt adı ve geçersiz karakterler reddedilir.
pub fn valid_model_name(name: &str) -> bool {
    if name.is_empty() || name != name.trim() || name.len() > 128 {
        return false;
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')) {
        return false;
    }
    if name == "." || name == ".." || name.ends_with('.') || !name.to_ascii_lowercase().ends_with(".bin") {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return false;
    }
    let p = std::path::Path::new(name);
    p.components().count() == 1 && p.file_name().is_some_and(|f| f == std::ffi::OsStr::new(name))
}

fn is_function_key(name: &str) -> bool {
    name.len() >= 2 && name.starts_with('F') && name[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n))
}

/// Ayar penceresinde sunulan tuş adları.
pub fn key_choices() -> Vec<String> {
    let mut v: Vec<String> = vec!["Space".into()];
    v.extend(('A'..='Z').map(|c| c.to_string()));
    v.extend(('0'..='9').map(|c| c.to_string()));
    v.extend((1..=12).map(|n| format!("F{n}")));
    v.extend(["Enter", "Tab", "Backquote", "CapsLock"].map(String::from));
    v
}

pub fn vk_from_name(name: &str) -> Option<u32> {
    let n = name.trim();
    if n.eq_ignore_ascii_case("space") {
        return Some(0x20);
    }
    if n.len() == 1 {
        let c = n.chars().next()?.to_ascii_uppercase();
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(c as u32);
        }
    }
    if let Some(rest) = n.strip_prefix(['F', 'f'])
        && let Ok(k) = rest.parse::<u32>()
        && (1..=24).contains(&k)
    {
        return Some(0x70 + k - 1);
    }
    match n.to_ascii_lowercase().as_str() {
        "enter" => Some(0x0D),
        "tab" => Some(0x09),
        "backquote" => Some(0xC0),
        "capslock" => Some(0x14),
        _ => None,
    }
}

/// Test için yalıtım: `FISILTI_INSTANCE=ad` ise yapılandırma/günlük `Fisilti-ad` altına gider,
/// tek örnek kilidi de ayrı adı kullanır (kurulu kopyaya dokunulmaz). Modeller ortak kalır.
pub fn instance_suffix() -> Option<String> {
    std::env::var("FISILTI_INSTANCE").ok().filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

fn base(dir: Option<PathBuf>) -> PathBuf {
    let name = match instance_suffix() {
        Some(s) => format!("Fisilti-{s}"),
        None => "Fisilti".to_string(),
    };
    dir.unwrap_or_else(|| PathBuf::from(".")).join(name)
}

pub fn config_path() -> PathBuf {
    base(dirs::config_dir()).join("config.toml")
}

pub fn data_dir() -> PathBuf {
    base(dirs::data_local_dir())
}

pub fn models_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("Fisilti").join("models")
}

pub fn log_path() -> PathBuf {
    data_dir().join("fisilti.log")
}

pub fn model_path(cfg: &Config) -> PathBuf {
    // Geçersiz ad (elle bozulmuş yapılandırma) asla dizin dışına çıkamaz.
    if valid_model_name(&cfg.model) { models_dir().join(&cfg.model) } else { models_dir().join(DEFAULT_MODEL) }
}

/// Yapılandırmayı okur; yoksa varsayılanla oluşturur.
pub fn load_or_create() -> Config {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => Config::parse(&text),
        Err(_) => {
            let c = Config::default();
            if let Err(e) = save(&c) {
                log::warn!("yapılandırma yazılamadı: {e}");
            }
            c
        }
    }
}

pub fn save(cfg: &Config) -> anyhow::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, cfg.to_toml())?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Modeller klasöründeki .bin dosyaları.
pub fn list_models() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(models_dir())
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.to_ascii_lowercase().ends_with(".bin"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varsayilan_degerler() {
        let c = Config::default();
        assert_eq!(c.hotkey.label(), "Alt+Space");
        assert_eq!(c.language, "tr");
        assert!(c.wake_auto_send);
        assert!(Config::parse("wake_auto_send = false\nhud_opacity = 999\n").wake_auto_send == false, "geçersiz alan wake_auto_send'i bozmaz");
        assert!(c.hud_theme == "jarvis" && c.wake_ultron_theme && c.hud_size == "orta" && c.hud_opacity == 100 && c.countdown_ring && !c.sound_effects && c.hud_density == "normal");
        let bad = Config::parse("hud_theme = \"x\"\nhud_opacity = 5\nhud_size = \"y\"\n");
        assert!(bad.hud_theme == "jarvis" && bad.hud_opacity == 60 && bad.hud_size == "orta");
        assert!(c.dict_hint && c.dict_rules && c.wake_launch_claude && c.voice_send && c.claude_path.is_empty() && c.claude_start_dir.is_empty());
        let p = Config::parse("language = \"tr\"\n");
        assert!(p.wake_launch_claude && p.voice_send && p.dict_hint && p.dict_rules, "alan yoksa açık");
        assert!(!c.auto_send, "otomatik Enter varsayılan kapalı");
        assert!(!Config::parse("language = \"tr\"\n").auto_send, "alan yoksa kapalı");
        assert!(!c.wake_word_enabled && c.auto_end);
        assert_eq!(c.model, DEFAULT_MODEL);
        assert_eq!(c.idle_unload_minutes, 15);
        assert_eq!(c.overlay_position, OverlayPos::Bottom);
        assert_eq!(c.hotkey.vk(), Some(0x20));
    }

    #[test]
    fn bos_dosya_varsayilan_verir() {
        assert_eq!(Config::parse(""), Config::default());
    }

    #[test]
    fn eksik_alanlar_tamamlanir() {
        let c = Config::parse("language = \"en\"\nidle_unload_minutes = 3\n");
        assert_eq!(c.language, "en");
        assert_eq!(c.idle_unload_minutes, 3);
        assert_eq!(c.hotkey, Hotkey::default());
    }

    #[test]
    fn gecersiz_degerler_duzeltilir() {
        let c = Config::parse("language = \"xx\"\nmodel = \"..\\\\x.bin\"\n[hotkey]\nkey = \"Nope\"\n");
        assert_eq!(c.language, "tr");
        assert_eq!(c.model, DEFAULT_MODEL);
        assert_eq!(c.hotkey, Hotkey::default());
    }

    #[test]
    fn toml_gidis_donus() {
        let mut c = Config::default();
        c.hotkey = Hotkey { ctrl: true, alt: false, shift: true, win: false, key: "F9".into() };
        c.microphone = "Mikrofon (USB)".into();
        c.overlay_position = OverlayPos::Top;
        let text = c.to_toml();
        assert_eq!(Config::parse(&text), c);
    }

    #[test]
    fn model_adi_dizin_disina_cikamaz() {
        for ok in ["ggml-large-v3-turbo.bin", "kucuk.BIN", "a b.bin"] {
            assert!(valid_model_name(ok), "{ok}");
        }
        for bad in [
            "", " ", "..", ".", "C:x.bin", "C:\\x.bin", "\\\\sunucu\\p\\x.bin", "/etc/x.bin", "a/b.bin", "a\\b.bin",
            "..\\x.bin", "x.bin.", "x.txt", "NUL.bin", "con.bin", "COM1.bin", "x:y.bin", "x\0.bin", "x?.bin", " x.bin",
        ] {
            assert!(!valid_model_name(bad), "{bad:?}");
        }
        let mut c = Config { model: "C:x.bin".into(), ..Config::default() };
        c.sanitize();
        assert_eq!(c.model, DEFAULT_MODEL);
        let c = Config { model: "..\\..\\x.bin".into(), ..Config::default() };
        assert_eq!(model_path(&c), models_dir().join(DEFAULT_MODEL));
    }

    #[test]
    fn tuş_adlari() {
        assert_eq!(vk_from_name("a"), Some(0x41));
        assert_eq!(vk_from_name("F12"), Some(0x7B));
        assert_eq!(vk_from_name("Enter"), Some(0x0D));
        assert_eq!(vk_from_name("???"), None);
        assert!(key_choices().iter().all(|k| vk_from_name(k).is_some()));
    }

    #[test]
    fn ayar_kaydi_yalniz_degisen_alanlari_uygular() {
        let orig = Config::default();
        // Pencere açıkken tepsiden sesli gönder kapatıldı:
        let mut base = orig.clone();
        base.voice_send = false;
        // Pencerede yalnız sessizlik süresi değişti:
        let mut new = orig.clone();
        new.silence_secs = 2.0;
        let m = merge_changes(&base, &orig, &new);
        assert!(!m.voice_send, "tepsi değişikliği ezilmedi");
        assert_eq!(m.silence_secs, 2.0);
    }

    #[test]
    fn gecersiz_tek_alan_digerlerini_bozmaz() {
        let c = Config::parse("hud_opacity = 256\nvoice_send = false\nauto_send = true\nwake_word_enabled = true\nsilence_secs = 2.0\n");
        assert!(!c.voice_send, "voice_send korundu");
        assert!(c.auto_send && c.wake_word_enabled);
        assert_eq!(c.silence_secs, 2.0);
        assert_eq!(c.hud_opacity, 100, "geçersiz alan kendi varsayılanına düştü");
        // Tür hatası (metin yerine sayı) ve bilinmeyen alan da diğerlerini bozmaz.
        let d = Config::parse("language = 5\nbilinmeyen = 1\nvoice_send = false\n");
        assert!(!d.voice_send);
        assert_eq!(d.language, "tr");
    }
}
