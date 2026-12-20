//! Katman temaları: renk paleti + biçim parametreleri (çizgi kalınlığı, parıltı, tik/çizgi sayısı, uç stili).
//! Saf veri; çizim kodu (`render`) bu parametreleri kullanır. Hiçbir şey dosyadan yüklenmez.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThemeId {
    #[default]
    Jarvis,
    Ultron,
    Minimal,
    Neon,
}

impl ThemeId {
    pub fn from_name(s: &str) -> ThemeId {
        match s {
            "ultron" => ThemeId::Ultron,
            "minimal" => ThemeId::Minimal,
            "neon" => ThemeId::Neon,
            _ => ThemeId::Jarvis,
        }
    }
}

/// Animasyon yoğunluğu: parıltı ve veri noktası miktarı (Sade = en az CPU).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Density {
    Sade,
    #[default]
    Normal,
    Canli,
}

impl Density {
    pub fn from_name(s: &str) -> Density {
        match s {
            "sade" => Density::Sade,
            "canli" => Density::Canli,
            _ => Density::Normal,
        }
    }
    /// Parıltı çarpanı.
    pub fn glow(self) -> f32 {
        match self {
            Density::Sade => 0.5,
            Density::Normal => 1.0,
            Density::Canli => 1.35,
        }
    }
    /// İşleniyor sırasında yan çizgilerde akan veri noktası sayısı.
    pub fn dots(self) -> usize {
        match self {
            Density::Sade => 1,
            Density::Normal => 3,
            Density::Canli => 6,
        }
    }
}

/// Dışarıdan (ayarlardan) gelen görünüm ayarları.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub theme: ThemeId,
    /// Boyut çarpanı (0.8 / 1.0 / 1.25).
    pub size: f32,
    /// 0.6..=1.0
    pub opacity: f32,
    pub density: Density,
}

impl Default for Style {
    fn default() -> Self {
        Style { theme: ThemeId::Jarvis, size: 1.0, opacity: 1.0, density: Density::Normal }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub col: [f32; 3],
    pub hot: [f32; 3],
    pub err: [f32; 3],
    pub err_hot: [f32; 3],
    pub text: [f32; 3],
    pub text_err: [f32; 3],
    pub backdrop: [f32; 3],
    /// Zemin kapsülünün alfası (0..255).
    pub backdrop_a: f32,
    /// Tüm çizgi kalınlıklarının çarpanı.
    pub line_w: f32,
    /// Parıltı gücü çarpanı.
    pub glow: f32,
    /// Ölçek halkasının tik sayısı.
    pub tick_n: usize,
    /// Kesikli halkanın parça sayısı ve parça açısı (derece).
    pub dash_n: usize,
    pub dash_deg: f32,
    /// Yuvarlak çizgi uçları (Neon) / köşeli (diğerleri).
    pub round: bool,
}

pub fn palette(t: ThemeId) -> Palette {
    match t {
        ThemeId::Jarvis => Palette {
            col: [0.36, 0.88, 1.0],
            hot: [0.88, 0.985, 1.0],
            err: [1.0, 0.353, 0.306],
            err_hot: [1.0, 0.86, 0.80],
            text: [0.84, 0.965, 1.0],
            text_err: [1.0, 0.80, 0.76],
            backdrop: [0.016, 0.035, 0.05],
            backdrop_a: 200.0,
            line_w: 1.0,
            glow: 0.95,
            tick_n: 72,
            dash_n: 36,
            dash_deg: 5.5,
            round: false,
        },
        // Kırmızı/turuncu, daha kalın ve keskin: az ama iri tikler, uzun kesikler, güçlü parıltı.
        ThemeId::Ultron => Palette {
            col: [1.0, 0.25, 0.12],
            hot: [1.0, 0.80, 0.55],
            err: [1.0, 0.82, 0.25],
            err_hot: [1.0, 0.95, 0.70],
            text: [1.0, 0.86, 0.80],
            text_err: [1.0, 0.93, 0.70],
            backdrop: [0.055, 0.012, 0.01],
            backdrop_a: 214.0,
            line_w: 1.3,
            glow: 1.2,
            tick_n: 36,
            dash_n: 24,
            dash_deg: 9.5,
            round: false,
        },
        // Beyaz/gri, ince çizgi, neredeyse parıltısız, sade.
        ThemeId::Minimal => Palette {
            col: [0.88, 0.90, 0.93],
            hot: [1.0, 1.0, 1.0],
            err: [1.0, 0.46, 0.42],
            err_hot: [1.0, 0.85, 0.82],
            text: [0.95, 0.96, 0.98],
            text_err: [1.0, 0.84, 0.82],
            backdrop: [0.07, 0.075, 0.08],
            backdrop_a: 186.0,
            line_w: 0.72,
            glow: 0.22,
            tick_n: 60,
            dash_n: 18,
            dash_deg: 3.0,
            round: false,
        },
        // Mor/camgöbeği, yuvarlak uçlar, noktalı halka, güçlü parıltı.
        ThemeId::Neon => Palette {
            col: [0.74, 0.38, 1.0],
            hot: [0.42, 1.0, 0.95],
            err: [1.0, 0.30, 0.58],
            err_hot: [1.0, 0.80, 0.90],
            text: [0.93, 0.86, 1.0],
            text_err: [1.0, 0.82, 0.90],
            backdrop: [0.03, 0.01, 0.06],
            backdrop_a: 206.0,
            line_w: 1.15,
            glow: 1.55,
            tick_n: 90,
            dash_n: 54,
            dash_deg: 2.6,
            round: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isimler_ve_varsayilanlar() {
        assert_eq!(ThemeId::from_name("ultron"), ThemeId::Ultron);
        assert_eq!(ThemeId::from_name("bilinmeyen"), ThemeId::Jarvis);
        assert_eq!(Density::from_name("sade"), Density::Sade);
        assert_eq!(Density::from_name(""), Density::Normal);
        assert!(Density::Sade.dots() < Density::Canli.dots());
    }

    #[test]
    fn temalar_birbirinden_farkli() {
        let all = [ThemeId::Jarvis, ThemeId::Ultron, ThemeId::Minimal, ThemeId::Neon].map(palette);
        for i in 0..4 {
            for j in i + 1..4 {
                assert_ne!(all[i].col, all[j].col);
                assert!((all[i].line_w - all[j].line_w).abs() > 0.0 || all[i].tick_n != all[j].tick_n);
            }
        }
    }
}
