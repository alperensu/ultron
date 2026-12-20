//! Katmanın zaman mantığı: durum geçişleri, giriş/çıkış, seviye yumuşatma,
//! etiketler. Pencereden bağımsız ve saftır (zamanı çağıran verir), bu yüzden
//! hem gerçek pencere hem de anlık görüntü örneği aynı kodu kullanır.

use std::fmt::Write as _;

use super::HudState;
use super::render::HudFrame;
use super::text::turkish_upper_into;

/// Girişin süresi (sn).
pub const ENTER_SECS: f32 = 0.42;
/// Çıkışın süresi (sn).
pub const EXIT_SECS: f32 = 0.22;
/// Notice durumunun ekranda kalma süresi (sn).
pub const NOTICE_SECS: f64 = 3.0;

/// Ses seviyesi yumuşatma: atak hızlı, bırakma yavaş.
pub const ATTACK_SECS: f32 = 0.035;
pub const RELEASE_SECS: f32 = 0.28;

/// Tek bir seviyeyi `dt` saniye boyunca hedefe doğru yumuşatır.
pub fn smooth_level(current: f32, target: f32, dt: f32) -> f32 {
    let target = target.clamp(0.0, 1.0);
    let tau = if target > current {
        ATTACK_SECS
    } else {
        RELEASE_SECS
    };
    let k = 1.0 - (-dt.max(0.0) / tau).exp();
    current + (target - current) * k
}

/// Üstel yaklaşım (durum karışımları için).
fn approach(current: f32, target: f32, dt: f32, tau: f32) -> f32 {
    let k = 1.0 - (-dt.max(0.0) / tau).exp();
    current + (target - current) * k
}

/// m:ss biçimi.
pub fn format_elapsed(secs: f64, out: &mut String) {
    out.clear();
    let s = secs.max(0.0) as u64;
    let _ = write!(out, "{}:{:02}", s / 60, s % 60);
}

pub struct Animator {
    /// İstenen durum.
    target: HudState,
    /// Ekranda çizilen durum (çıkışta son görünen durum korunur).
    shown: HudState,
    /// Giriş/çıkış ilerlemesi 0..1 (doğrusal; yumuşatma çizimde yapılır).
    appear: f32,
    exiting: bool,
    activity: f32,
    working: f32,
    loading: f32,
    error: f32,
    progress: f32,
    spin: f32,
    levels: [f32; 16],
    state_t0: f64,
    rec_t0: Option<f64>,
    rec_end: Option<f64>,
    label: String,
    right: String,
    right_dim: bool,
    last_label_key: (u8, i32),
    last_right_sec: i64,
}

impl Default for Animator {
    fn default() -> Self {
        Self::new()
    }
}

fn targets(s: &HudState) -> (f32, f32, f32, f32) {
    // (activity, working, loading, error)
    match s {
        HudState::Hidden => (0.0, 0.0, 0.0, 0.0),
        HudState::Arming => (0.32, 0.0, 0.0, 0.0),
        HudState::Listening => (1.0, 0.0, 0.0, 0.0),
        HudState::Working => (0.55, 1.0, 0.0, 0.0),
        HudState::Loading(_) => (0.45, 0.0, 1.0, 0.0),
        HudState::Notice(_) => (0.4, 0.0, 0.0, 1.0),
    }
}

impl Animator {
    pub fn new() -> Self {
        Self {
            target: HudState::Hidden,
            shown: HudState::Hidden,
            appear: 0.0,
            exiting: false,
            activity: 0.0,
            working: 0.0,
            loading: 0.0,
            error: 0.0,
            progress: 0.0,
            spin: 0.0,
            levels: [0.0; 16],
            state_t0: 0.0,
            rec_t0: None,
            rec_end: None,
            label: String::with_capacity(96),
            right: String::with_capacity(16),
            right_dim: false,
            last_label_key: (255, -1),
            last_right_sec: -1,
        }
    }

    /// Çıkış animasyonu sürüyor mu?
    pub fn is_exiting(&self) -> bool {
        self.exiting
    }

    /// Pencere görünür olmalı mı (giriş, sabit veya çıkış animasyonu sürüyor).
    pub fn is_visible(&self) -> bool {
        self.target != HudState::Hidden || self.appear > 0.0
    }

    /// Tam kare hızı (60 FPS) gerekli mi? Yalnız giriş/çıkış ve renk geçişlerinde.
    /// Yerleşmiş durumlarda 30 FPS yeterli: seviyeler zaten ~30 Hz gelir (CPU tasarrufu).
    pub fn wants_full_rate(&self) -> bool {
        self.appear < 1.0 || self.exiting || (self.error > 0.01 && self.error < 0.99)
    }

    /// Durumu değiştirir; gizliyken gelen görünür durum yeni bir gösterim başlatır.
    pub fn set_state(&mut self, s: HudState, now: f64) {
        if s == self.target {
            if let HudState::Notice(_) = s {
                self.state_t0 = now; // aynı uyarı yeniden geldi: süreyi uzat
            }
            return;
        }
        let was_hidden = !self.is_visible();
        let recording = |x: &HudState| matches!(x, HudState::Arming | HudState::Listening);
        if recording(&s) && !recording(&self.target) {
            self.rec_t0 = Some(now);
            self.rec_end = None;
        }
        if !recording(&s) && recording(&self.target) {
            self.rec_end = Some(now);
        }
        if !matches!(s, HudState::Hidden) {
            self.shown = s.clone();
            self.exiting = false;
            if was_hidden {
                // Yeni gösterim: karışımları bayat değerlerden değil, hedeften başlat.
                let (a, w, l, e) = targets(&s);
                self.activity = a;
                self.working = w;
                self.loading = l;
                self.error = e;
                self.levels = [0.0; 16];
                self.progress = 0.0;
                self.appear = 0.0;
            }
        } else {
            self.exiting = true;
        }
        self.target = s;
        self.state_t0 = now;
        self.last_label_key = (255, -1);
        self.last_right_sec = -1;
    }

    /// Bir kare ilerletir. `raw` son mikrofon seviyeleri.
    pub fn step(&mut self, now: f64, dt: f32, raw: &[f32; 16]) {
        if let HudState::Notice(_) = self.target
            && now - self.state_t0 > NOTICE_SECS
        {
            self.set_state(HudState::Hidden, now);
        }
        if self.target == HudState::Hidden {
            self.appear = (self.appear - dt / EXIT_SECS).max(0.0);
        } else {
            self.appear = (self.appear + dt / ENTER_SECS).min(1.0);
        }

        let (a, w, l, e) = targets(&self.shown);
        self.activity = approach(self.activity, a, dt, 0.18);
        self.working = approach(self.working, w, dt, 0.16);
        self.loading = approach(self.loading, l, dt, 0.2);
        self.error = approach(self.error, e, dt, 0.08);
        if let HudState::Loading(Some(p)) = self.shown {
            self.progress = approach(self.progress, p.clamp(0.0, 1.0), dt, 0.12);
        }

        self.spin += dt * (0.5 + 0.7 * self.activity + 4.0 * self.working + 1.5 * self.loading);
        if self.spin > 36_000.0 {
            self.spin -= 36_000.0; // 360°'nin katı: görünür sıçrama yok
        }

        let listening = matches!(self.shown, HudState::Listening) && !self.exiting;
        for (cur, &r) in self.levels.iter_mut().zip(raw.iter()) {
            let t = if listening && r.is_finite() { r } else { 0.0 };
            *cur = smooth_level(*cur, t, dt);
        }
        self.update_texts(now);
    }

    fn update_texts(&mut self, now: f64) {
        // Etiket yalnız değiştiğinde yeniden yazılır.
        let key = match &self.shown {
            HudState::Hidden => (0, 0),
            HudState::Arming | HudState::Listening => (1, 0),
            HudState::Working => (2, 0),
            HudState::Loading(Some(p)) => (3, (p.clamp(0.0, 1.0) * 100.0).round() as i32),
            HudState::Loading(None) => (4, 0),
            HudState::Notice(_) => (5, 0),
        };
        if key != self.last_label_key {
            self.last_label_key = key;
            self.label.clear();
            match &self.shown {
                HudState::Hidden => {}
                HudState::Arming | HudState::Listening => self.label.push_str("DİNLİYORUM"),
                HudState::Working => self.label.push_str("İŞLENİYOR"),
                HudState::Loading(_) => self.label.push_str("MODEL YÜKLENİYOR"),
                HudState::Notice(msg) => turkish_upper_into(msg.trim(), &mut self.label),
            }
        }
        let (secs, dim) = match (&self.shown, self.rec_t0) {
            (HudState::Arming | HudState::Listening, Some(t0)) => {
                (Some(self.rec_end.unwrap_or(now) - t0), false)
            }
            (HudState::Working, Some(t0)) => (self.rec_end.map(|e| e - t0), true),
            _ => (None, false),
        };
        // Sağ metin: kayıtta geçen süre, yüklemede yüzde.
        let pct = match self.shown {
            HudState::Loading(Some(p)) => Some((p.clamp(0.0, 1.0) * 100.0).round() as i64),
            _ => None,
        };
        let right_key = match (secs, pct) {
            (Some(s), _) => s as i64,
            (None, Some(p)) => 1_000_000 + p,
            _ => -2,
        };
        if right_key != self.last_right_sec {
            self.last_right_sec = right_key;
            match (secs, pct) {
                (Some(s), _) => format_elapsed(s, &mut self.right),
                (None, Some(p)) => {
                    self.right.clear();
                    let _ = write!(self.right, "%{p}");
                }
                _ => self.right.clear(),
            }
        }
        self.right_dim = dim;
    }

    /// Çizilecek kareyi üretir.
    pub fn frame(&self, now: f64) -> HudFrame<'_> {
        let since = (now - self.state_t0) as f32;
        let shake = if matches!(self.shown, HudState::Notice(_)) && !self.exiting {
            (1.0 - since / 0.45).clamp(0.0, 1.0)
        } else {
            0.0
        };
        HudFrame {
            t: (now % 3600.0) as f32,
            appear: self.appear,
            exiting: self.exiting,
            activity: self.activity,
            working: self.working,
            loading: self.loading,
            progress: match self.shown {
                HudState::Loading(None) => None,
                _ => Some(self.progress),
            },
            error: self.error,
            shake,
            spin: self.spin,
            levels: self.levels,
            label: &self.label,
            right: &self.right,
            right_dim: self.right_dim,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atak_hizli_birakma_yavas() {
        let up = smooth_level(0.0, 1.0, 1.0 / 60.0);
        let down = 1.0 - smooth_level(1.0, 0.0, 1.0 / 60.0);
        assert!(up > 0.3, "atak {up}");
        assert!(down < 0.08, "bırakma {down}");
        assert!(up > down * 4.0);
    }

    #[test]
    fn seviye_sinirlanir() {
        let mut v = 0.0;
        for _ in 0..200 {
            v = smooth_level(v, 5.0, 0.016);
        }
        assert!(v <= 1.0 && v > 0.99);
        assert_eq!(smooth_level(0.5, -1.0, 0.0), 0.5);
    }

    #[test]
    fn sure_bicimi() {
        let mut s = String::new();
        format_elapsed(7.9, &mut s);
        assert_eq!(s, "0:07");
        format_elapsed(125.0, &mut s);
        assert_eq!(s, "2:05");
    }

    #[test]
    fn notice_kendiliginden_gizlenir() {
        let mut a = Animator::new();
        a.set_state(HudState::Notice("mikrofon yok".into()), 0.0);
        let z = [0.0; 16];
        let mut t = 0.0;
        while t < 3.5 {
            t += 1.0 / 60.0;
            a.step(t, 1.0 / 60.0, &z);
        }
        assert!(!a.is_visible(), "3 sn + çıkıştan sonra gizlenmeli");
        assert_eq!(a.frame(t).label, "MİKROFON YOK");
    }

    #[test]
    fn giris_ve_cikis_suresi() {
        let mut a = Animator::new();
        let z = [0.0; 16];
        a.set_state(HudState::Listening, 0.0);
        a.step(0.5, 0.5, &z);
        assert_eq!(a.frame(0.5).appear, 1.0);
        a.set_state(HudState::Hidden, 0.5);
        a.step(0.6, 0.1, &z);
        assert!(a.is_visible());
        a.step(0.75, 0.15, &z);
        assert!(!a.is_visible(), "çıkış 250 ms içinde bitmeli");
    }

    #[test]
    fn etiketler() {
        let mut a = Animator::new();
        let z = [0.0; 16];
        a.set_state(HudState::Loading(Some(0.42)), 0.0);
        a.step(0.016, 0.016, &z);
        assert_eq!(a.frame(0.016).label, "MODEL YÜKLENİYOR");
        assert_eq!(a.frame(0.016).right, "%42");
        a.set_state(HudState::Listening, 1.0);
        a.step(8.2, 0.016, &z);
        assert_eq!(a.frame(8.2).label, "DİNLİYORUM");
        assert_eq!(a.frame(8.2).right, "0:07");
    }
}
