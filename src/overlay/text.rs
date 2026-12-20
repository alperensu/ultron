//! Katman yazıları: Windows yazı tipini çalışma anında okur, glifleri bir kez
//! rasterleştirip önbelleğe alır, sonra doğrudan önceden çarpılmış RGBA
//! piksellere karıştırır (kare başına bellek ayırma yok).

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, VariableFont};
use tiny_skia::Pixmap;

/// Türkçe kurallarına uygun büyük harf dönüşümü (i → İ, ı → I).
#[cfg(test)]
pub fn turkish_upper(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    turkish_upper_into(s, &mut out);
    out
}

/// `turkish_upper` ile aynı, ama var olan arabelleği yeniden kullanır.
pub fn turkish_upper_into(s: &str, out: &mut String) {
    out.clear();
    for c in s.chars() {
        match c {
            'i' => out.push('İ'),
            'ı' => out.push('I'),
            _ => out.extend(c.to_uppercase()),
        }
    }
}

struct Glyph {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    cov: Vec<u8>,
    advance: f32,
}

/// Önbellekli glif çizici. Yazı tipi bulunamazsa sessizce hiçbir şey çizmez.
pub struct TextRenderer {
    font: Option<FontVec>,
    cache: HashMap<(char, u32), Glyph>,
}

/// Denenecek yazı tipleri (sırayla). Bahnschrift, Windows 10/11 ile gelen DIN
/// benzeri teknik bir yazı tipidir; yoksa Segoe UI'ye düşülür.
const FONT_CANDIDATES: &[&str] = &[
    "C:/Windows/Fonts/bahnschrift.ttf",
    "C:/Windows/Fonts/seguisb.ttf",
    "C:/Windows/Fonts/segoeui.ttf",
];

impl TextRenderer {
    pub fn new() -> Self {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:/Windows".into());
        let mut font = None;
        for cand in FONT_CANDIDATES {
            let path = cand.replacen("C:/Windows", &windir, 1);
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            match FontVec::try_from_vec(bytes) {
                Ok(mut f) => {
                    // Bahnschrift değişken yazı tipidir: yarı kalın, hafif dar.
                    f.set_variation(b"wght", 560.0);
                    f.set_variation(b"wdth", 88.0);
                    font = Some(f);
                    break;
                }
                Err(e) => log::warn!("katman yazı tipi okunamadı {path}: {e}"),
            }
        }
        if font.is_none() {
            log::warn!("katman için yazı tipi bulunamadı; yazılar çizilmeyecek");
        }
        Self {
            font,
            cache: HashMap::new(),
        }
    }

    pub fn has_font(&self) -> bool {
        self.font.is_some()
    }

    fn glyph(&mut self, c: char, px: f32) -> Option<&Glyph> {
        let font = self.font.as_ref()?;
        let key = (c, (px * 8.0).round() as u32);
        if let Entry::Vacant(slot) = self.cache.entry(key) {
            let scale = PxScale::from(px);
            let sf = font.as_scaled(scale);
            let id = font.glyph_id(c);
            let advance = sf.h_advance(id);
            let g = id.with_scale_and_position(scale, ab_glyph::point(0.0, 0.0));
            let glyph = match font.outline_glyph(g) {
                Some(og) => {
                    let b = og.px_bounds();
                    let w = b.width().max(0.0) as usize;
                    let h = b.height().max(0.0) as usize;
                    let mut cov = vec![0u8; w * h];
                    og.draw(|x, y, v| {
                        let (x, y) = (x as usize, y as usize);
                        if x < w && y < h {
                            cov[y * w + x] = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        }
                    });
                    Glyph {
                        left: b.min.x as i32,
                        top: b.min.y as i32,
                        w,
                        h,
                        cov,
                        advance,
                    }
                }
                None => Glyph {
                    left: 0,
                    top: 0,
                    w: 0,
                    h: 0,
                    cov: Vec::new(),
                    advance,
                },
            };
            slot.insert(glyph);
        }
        self.cache.get(&key)
    }

    /// Metnin fiziksel piksel genişliği (son harften sonraki aralık hariç).
    pub fn measure(&mut self, text: &str, px: f32, tracking: f32) -> f32 {
        let mut w = 0.0;
        let mut n = 0;
        for c in text.chars() {
            if let Some(g) = self.glyph(c, px) {
                w += g.advance + tracking;
                n += 1;
            }
        }
        if n > 0 { w - tracking } else { 0.0 }
    }

    /// Metni `x` (sol) ve `baseline` konumuna çizer; renk düz RGB, `alpha` 0..1.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        pm: &mut Pixmap,
        text: &str,
        x: f32,
        baseline: f32,
        px: f32,
        tracking: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.003 || self.font.is_none() {
            return;
        }
        let pw = pm.width() as i32;
        let ph = pm.height() as i32;
        let by = baseline.round() as i32;
        let mut pen = x;
        for c in text.chars() {
            let Some(g) = self.glyph(c, px) else { return };
            let gx = pen.round() as i32 + g.left;
            let gy = by + g.top;
            let a = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
            let data = pm.data_mut();
            for row in 0..g.h as i32 {
                let yy = gy + row;
                if yy < 0 || yy >= ph {
                    continue;
                }
                for col in 0..g.w as i32 {
                    let xx = gx + col;
                    if xx < 0 || xx >= pw {
                        continue;
                    }
                    let cov = g.cov[(row as usize) * g.w + col as usize] as u32;
                    if cov == 0 {
                        continue;
                    }
                    let sa = cov * a / 255;
                    let i = ((yy * pw + xx) * 4) as usize;
                    let inv = 255 - sa;
                    for (k, &ch) in rgb.iter().enumerate() {
                        let d = data[i + k] as u32;
                        data[i + k] = ((ch as u32 * sa + d * inv) / 255) as u8;
                    }
                    let da = data[i + 3] as u32;
                    data[i + 3] = (sa + da * inv / 255) as u8;
                }
            }
            pen += g.advance + tracking;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkce_buyuk_harf() {
        assert_eq!(turkish_upper("dinliyorum"), "DİNLİYORUM");
        assert_eq!(turkish_upper("ışık ılık"), "IŞIK ILIK");
        assert_eq!(turkish_upper("şeker ğüöç"), "ŞEKER ĞÜÖÇ");
        assert_eq!(turkish_upper("Model İndirilemedi"), "MODEL İNDİRİLEMEDİ");
    }

    #[test]
    fn yeniden_kullanilan_arabellek() {
        let mut s = String::from("eski");
        turkish_upper_into("işlem", &mut s);
        assert_eq!(s, "İŞLEM");
    }
}
