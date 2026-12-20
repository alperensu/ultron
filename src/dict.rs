//! Kişisel sözlük: `%APPDATA%/Fisilti/sozluk.txt`.
//!
//! Satır başına bir kelime/ifade (Whisper'a ipucu olarak verilir). `yanlış => doğru` satırları
//! çeviriden sonra kelime sınırına duyarlı, büyük/küçük harf duyarsız (Türkçe İ/ı doğru) uygulanır.
//! `#` ile başlayan satırlar yorumdur. Dosya içeriği günlüğe yazılmaz (yalnız satır sayısı).

use std::path::PathBuf;
use std::time::SystemTime;

/// Whisper istemi en çok ~224 jeton alır; worker içinde gerçek tokenizer ile bu kadara kadar doldurulur.
pub const PROMPT_MAX_TOKENS: usize = 200;
/// Tokenizer'sız ek güvenlik: ham istem (satırlar) bu kadar bayttan uzun gönderilmez.
const RAW_MAX_BYTES: usize = 8000;

const INTRO_TR: &str = "Claude Code'a Türkçe yazıyorum; teknik terimler:";

const TEMPLATE: &str = "# Fısıltı kişisel sözlüğü (UTF-8).\r\n\
# Satır başına bir kelime ya da ifade yazın; Whisper bunları doğru yazmaya çalışır.\r\n\
# Önemli olanları üste koyun (istem uzunluğu sınırlıdır, alttakiler kesilebilir).\r\n\
#\r\n\
# Düzeltme kuralı: yanlış => doğru\r\n\
# (kelime sınırına duyarlıdır, büyük/küçük harf fark etmez)\r\n\
#\r\n\
# Örnekler (başındaki # işaretini kaldırın):\r\n\
# Fısıltı\r\n\
# Claude Code\r\n\
# klod => Claude\r\n";

pub fn path() -> PathBuf {
    crate::config::config_path().with_file_name("sozluk.txt")
}

/// Dosya yoksa şablonla oluşturur (var olana dokunmaz).
pub fn ensure_template() {
    let p = path();
    if !p.exists() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&p, TEMPLATE.as_bytes());
    }
}

/// Giriş cümlesi + ifadeleri (virgülle) istem metnine birleştirir.
pub fn assemble(intro: &str, terms: &[&str]) -> String {
    let mut out = String::from(intro);
    if !terms.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&terms.join(", "));
        out.push('.');
    }
    out
}

/// Ham istemi (bkz. `Dict::prompt_lines`) `count` (jeton sayacı) ölçüsüyle `limit` jetona kadar doldurur;
/// öncelik dosya sırasıdır. Hiç ifade sığmazsa boş döner.
pub fn fit(raw: &str, count: &dyn Fn(&str) -> usize, limit: usize) -> String {
    let mut lines = raw.split('\n');
    let intro = lines.next().unwrap_or("");
    let terms: Vec<&str> = lines.map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut best = String::new();
    for n in 1..=terms.len() {
        let cand = assemble(intro, &terms[..n]);
        if count(&cand) > limit {
            break;
        }
        best = cand;
    }
    best
}

/// Dosyayı Not Defteri'nde açar (yoksa şablonla oluşturur).
pub fn open_in_notepad() {
    ensure_template();
    if let Err(e) = std::process::Command::new("notepad.exe").arg(path()).spawn() {
        log::warn!("sözlük Not Defteri'nde açılamadı: {e}");
    }
}

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Dict {
    /// Whisper ipucu ifadeleri (dosya sırası).
    pub terms: Vec<String>,
    /// (yanlış, doğru)
    pub rules: Vec<(String, String)>,
}

impl Dict {
    pub fn parse(text: &str) -> Dict {
        use unicode_normalization::UnicodeNormalization;
        let mut d = Dict::default();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line: String = line.trim().nfc().collect();
            let line = line.as_str();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((a, b)) = line.split_once("=>") {
                let (a, b) = (a.trim(), b.trim());
                if !a.is_empty() && !b.is_empty() {
                    d.rules.push((a.to_string(), b.to_string()));
                    if !d.terms.iter().any(|t| t == b) {
                        d.terms.push(b.to_string());
                    }
                }
            } else if !d.terms.iter().any(|t| t == line) {
                d.terms.push(line.to_string());
            }
        }
        d
    }

    /// Whisper'a gidecek ham istem: ilk satır giriş cümlesi (boş olabilir), sonraki her satır bir ifade
    /// (dosya sırası). Jeton sınırına worker içinde `fit` ile sığdırılır. İfade yoksa boş.
    pub fn prompt_lines(&self, language: &str) -> String {
        if self.terms.is_empty() {
            return String::new();
        }
        let mut out = String::from(if language == "tr" || language == "auto" { INTRO_TR } else { "" });
        for t in &self.terms {
            if out.len() + t.len() + 1 > RAW_MAX_BYTES {
                break;
            }
            out.push('\n');
            out.push_str(t);
        }
        out
    }

    /// Düzeltme kurallarını sırayla uygular.
    pub fn apply(&self, text: &str) -> String {
        let mut cur = text.to_string();
        for (from, to) in &self.rules {
            cur = replace_word(&cur, from, to);
        }
        cur
    }
}

/// Türkçe'ye duyarlı, karakter sayısını koruyan küçük harfe indirme (İ→i, I→ı).
fn fold_tr(c: char) -> char {
    match c {
        'İ' => 'i',
        'I' => 'ı',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

/// Standart (İngilizce) küçük harfe indirme: I→i (API ↔ api).
fn fold_en(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `from` ifadesini kelime sınırına duyarlı ve harf duyarsız olarak `to` ile değiştirir.
pub fn replace_word(text: &str, from: &str, to: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let orig: Vec<char> = text.nfc().collect();
    let from: String = from.nfc().collect();
    // İki katlama da denenir: Türkçe (İ↔i, I↔ı) ve standart (I↔i); biri eşleşirse yeterli.
    let hay_tr: Vec<char> = orig.iter().map(|&c| fold_tr(c)).collect();
    let hay_en: Vec<char> = orig.iter().map(|&c| fold_en(c)).collect();
    let pat_tr: Vec<char> = from.chars().map(fold_tr).collect();
    let pat_en: Vec<char> = from.chars().map(fold_en).collect();
    let pat = &pat_tr;
    if pat.is_empty() {
        return text.nfc().collect();
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < orig.len() {
        let end = i + pat.len();
        let hit = end <= orig.len()
            && (hay_tr[i..end] == pat_tr[..] || hay_en[i..end] == pat_en[..])
            && (i == 0 || !is_word(orig[i - 1]) || !is_word(orig[i]))
            && (end == orig.len() || !is_word(orig[end]) || !is_word(orig[end - 1]));
        if hit {
            out.push_str(to);
            i = end;
        } else {
            out.push(orig[i]);
            i += 1;
        }
    }
    out
}

/// Dosyayı mtime değişince yeniden okuyan önbellek.
pub struct Store {
    dict: Dict,
    mtime: Option<SystemTime>,
    loaded_once: bool,
}

impl Store {
    pub fn new() -> Store {
        Store { dict: Dict::default(), mtime: None, loaded_once: false }
    }

    /// Dosya değiştiyse okur. Değişiklik olduysa `true`.
    pub fn refresh(&mut self) -> bool {
        let m = std::fs::metadata(path()).and_then(|m| m.modified()).ok();
        if self.loaded_once && m == self.mtime {
            return false;
        }
        match m {
            Some(_) => match std::fs::read(path()) {
                Ok(b) => self.dict = Dict::parse(&String::from_utf8_lossy(&b)),
                Err(e) => {
                    // Geçici okuma hatası: eski sözlük korunur, mtime kaydedilmez (sonraki işte yeniden denenir).
                    log::warn!("sözlük okunamadı ({e}); önceki sözlük korunuyor");
                    return false;
                }
            },
            None => self.dict = Dict::default(),
        }
        self.loaded_once = true;
        self.mtime = m;
        log::info!("sözlük yüklendi: {} ifade, {} düzeltme kuralı", self.dict.terms.len(), self.dict.rules.len());
        true
    }

    pub fn dict(&self) -> &Dict {
        &self.dict
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ayristirma_yorum_bos_satir_ve_kural() {
        let d = Dict::parse("\u{feff}# yorum\n\nFısıltı\r\nklod => Claude\n  Claude Code  \n=> x\nfoo =>\nFısıltı\n");
        assert_eq!(d.terms, vec!["Fısıltı", "Claude", "Claude Code"]);
        assert_eq!(d.rules, vec![("klod".to_string(), "Claude".to_string())]);
    }

    #[test]
    fn kelime_siniri_ve_buyuk_kucuk_harf() {
        assert_eq!(replace_word("Klod bir şey. klod, KLOD!", "klod", "Claude"), "Claude bir şey. Claude, Claude!");
        // Başka kelimenin parçası değiştirilmez.
        assert_eq!(replace_word("klodcu ve oklod", "klod", "Claude"), "klodcu ve oklod");
        // Sözcük sonu/başı noktalama ve sınır.
        assert_eq!(replace_word("klod", "klod", "Claude"), "Claude");
    }

    #[test]
    fn ascii_buyuk_kucuk_ve_unicode_normallestirme() {
        assert_eq!(replace_word("API ve api", "api", "A.P.I."), "A.P.I. ve A.P.I.");
        assert_eq!(replace_word("OPENAI ile", "openai", "OpenAI"), "OpenAI ile");
        // Ayrışık İ (I + U+0307) normalleştirilir ve eşleşir.
        assert_eq!(replace_word("I\u{307}stanbul", "İstanbul", "X"), "X");
        assert_eq!(replace_word("istanbul", "I\u{307}stanbul", "X"), "X");
    }

    #[test]
    fn turkce_i_ve_dotless_i() {
        // İ ↔ i, I ↔ ı eşleşir.
        assert_eq!(replace_word("IŞIK yandı", "ışık", "lamba"), "lamba yandı");
        assert_eq!(replace_word("İstanbul'a gittim", "istanbul", "Ankara"), "Ankara'a gittim");
        assert_eq!(replace_word("ISPARTA", "ısparta", "X"), "X");
    }

    #[test]
    fn cok_sozcuklu_kural_ve_siralama() {
        let d = Dict::parse("kod claude => Claude Code\nklod => Claude\n");
        assert_eq!(d.apply("Bugün Kod Claude kullandım, klod iyi."), "Bugün Claude Code kullandım, Claude iyi.");
    }

    /// Sahte jeton sayacı: karakter/2 (yukarı yuvarla).
    fn fake_count(s: &str) -> usize {
        s.chars().count().div_ceil(2)
    }

    #[test]
    fn istem_jeton_sinirina_sigar_ve_sira_korunur() {
        let mut s = String::new();
        for i in 0..400 {
            s.push_str(&format!("kelime{i}\n"));
        }
        let d = Dict::parse(&s);
        let raw = d.prompt_lines("tr");
        assert!(raw.starts_with(INTRO_TR));
        let p = fit(&raw, &fake_count, PROMPT_MAX_TOKENS);
        assert!(fake_count(&p) <= PROMPT_MAX_TOKENS);
        assert!(p.starts_with(INTRO_TR));
        assert!(p.contains("kelime0, kelime1,"));
        assert!(!p.contains("kelime399"));
        assert!(p.ends_with('.'));
        // Eski 360 karakter sınırından belirgin geniş (200 jeton ≈ 400 sahte karakter).
        assert!(p.chars().count() > 360, "{}", p.chars().count());
    }

    #[test]
    fn bos_sozluk_istem_uretmez() {
        assert_eq!(Dict::parse("# yalnız yorum\n").prompt_lines("tr"), "");
        assert_eq!(fit("", &fake_count, 200), "");
        assert_eq!(Dict::default().apply("aynen"), "aynen");
    }

    #[test]
    fn hicbir_ifade_sigmazsa_bos() {
        assert_eq!(fit("giriş\nçok-uzun-bir-ifade", &|_| 999, 200), "");
    }

    #[test]
    fn yabanci_dilde_giris_cumlesi_yok() {
        let d = Dict::parse("Claude\nOpenAI\n");
        let raw = d.prompt_lines("en");
        assert_eq!(fit(&raw, &fake_count, 200), "Claude, OpenAI.");
    }
}
