//! Güvenilmeyen metin koruması (allowlist tasarımı).
//!
//! Hafıza/not metni bulut LLM'lere rastgele belirteçli bir veri çiti içinde gider. Önceki
//! kara liste yaklaşımı (belirli görünmez karakterleri atmak) egzotik Unicode ile sürekli
//! atlatıldı. Bu modül tersini yapar: önce metni NORMALLEŞTİRİR (yalnız bilinen güvenli
//! karakterler kalır), sonra sırları maskeler, yapısal taklitleri etkisizleştirir ve kısaltır.
//!
//! ## Normalleştirme tablosu (`normalize`)
//!
//! | Girdi                                                          | Sonuç                       |
//! |----------------------------------------------------------------|-----------------------------|
//! | `\n`, `\t`                                                     | korunur                     |
//! | `\r\n` / yalnız `\r`, U+0085, U+2028, U+2029                   | `\n`                        |
//! | `char::is_whitespace()` olan diğerleri (NBSP, U+2000-200A, 202F, 205F, 3000, VT, FF) | `' '` |
//! | ASCII yazdırılabilir 0x20-0x7E                                 | korunur                     |
//! | Diğer ASCII (kontrol, DEL)                                     | atılır                      |
//! | Unicode tire/eksi U+2010-2015, U+2212, FE58, FE63              | `-`                         |
//! | İki nokta benzerleri U+2236, 205A, 02D0, FE55, A789, 0589      | `:`                         |
//! | Tam genişlik U+FF01-FF5E                                       | ASCII (c - 0xFEE0)          |
//! | Matematiksel harf/rakam U+1D400-1D7FF (Latin), çevrili harf U+24B6-24E9 | ASCII karşılığı    |
//! | Hangul dolguları (115F, 1160, 3164, FFA0), Khmer 17B4/17B5     | atılır (harf sayılsa da)    |
//! | TÜM birleştirici işaretler (0300-036F, 1AB0-1AFF, 1DC0-1DFF, 20D0-20FF, FE20-FE2F) | ATILIR  |
//! | `*`, `` ` ``, `“ ” ‘ ’ „ « »` (markdown vurgu, ters tırnak, tipografik tırnak) | ATILIR (kasıtlı) |
//! | Harf/rakam: ASCII, Latin-1 harfleri (C0-FF, D7/F7 hariç), Latin Ek-A/B (0100-024F), Latin Ek (1E00-1EFF), Yunan 0370-03FF ve Kiril 0400-04FF harfleri (0483-0489 işaretleri hariç), CJK 4E00-9FFF, Hiragana/Katakana 3041-30FF (3099-309A hariç), Hangul AC00-D7A3 | korunur |
//! | Diğer betikler (Arapça, Devanagari, Tay vb.) ve ASCII dışı rakamlar | ATILIR (kabul edilen sınırlama) |
//! | Latin-1 noktalama/simge U+00A1-00BF (U+00AD hariç), D7, F7     | korunur                     |
//! | Genel noktalama U+2010-2027, 2030-205E                         | korunur                     |
//! | Para birimi 20A0-20C0; harf benzeri/sayı biçimleri 2100-218B   | korunur                     |
//! | Oklar/matematik 2190-22FF, 27C0-27EF; teknik 2300-23FE         | korunur                     |
//! | Kutu/bloklar/şekiller 2500-25FF; simgeler/dingbat 2600-27BF    | korunur                     |
//! | CJK noktalama 3001-3029, 3030-303D (302A-302F işaretleri hariç); bölgesel göstergeler 1F1E6-1F1FF; emoji 1F300-1FAFF (bilinen atanmamış boşluklar hariç) | korunur |
//! | Diğer her şey: Cc, Cf, Co, Cn (noncharacter dahil), U+2800, varyasyon seçiciler, etiket karakterleri, özel kullanım, atanmamış | ATILIR |
//!
//! Markdown vurgusu (`*`), ters tırnak ve tipografik tırnaklar istem'e giden hafıza metninden
//! KASITLI olarak silinir: `**password:** X` -> `password: X`, `` `api_key`: X `` -> `api_key: X`
//! olur ve mevcut sır desenleri maskeler. `_` (tanımlayıcılar) korunur. Allowlist dışı betik
//! harfleri/işaretleri (Arapça, Devanagari, Tay vb.) bilinçli olarak atılır; böylece
//! `Other_Alphabetic` işaretleri (ör. U+0670) sır/rol sözcüklerini bölemez.
//!
//! Birleştirici işaretlerin hepsi atılır: Türkçe harfler önceden birleşik (NFC) yazılır; yalnız
//! NFD biçimindeki metin vurgularını kaybeder (kabul edilen ödünleşim). Böylece işaretler sır
//! desenlerini ve rol/etiket sözcüklerini bölemez.
//!
//! Not: U+27E6 (`⟦`), U+2039 (`‹`) ve rol satırı işareti U+203A (`›`) normalleştirmeden geçer;
//! çıktı yeniden
//! temizlendiğinde değişmez (idempotent). Atanmamış (Cn) kod noktaları, Rust'ta kategori
//! sorgusu olmadığından yalnız bilinen boşluklar için ayıklanır (`UNASSIGNED_GAPS`).
//!
//! Rol/etiket eşleştirmesi ayrıca `skeleton` tablosuyla (Yunan/Kiril/Latin-1/Latin Ek-A/harf
//! benzeri/Roma rakamı/matematiksel Yunan -> ASCII) küçük harfe çevirmeden ÖNCE katlanır; bu
//! katlama yalnız eşleştirmede kullanılır, çıktı metnini değiştirmez.

use crate::memory::search::fold_text;

/// Girdi bayt üst sınırı (sert tavan).
pub const MAX_INPUT_BYTES: usize = 1 << 20;
const MAX_WORD_CHARS: usize = 24;
const MARKER: &str = "› ";

fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Harf sayılsa da görünmez dolgu olan karakterler.
fn is_filler(c: char) -> bool {
    matches!(c as u32, 0x115F | 0x1160 | 0x3164 | 0xFFA0 | 0x17B4 | 0x17B5)
}

/// İzinli aralıklar içinde bilinen atanmamış (Cn) boşluklar ve görünmez/boş işaretler.
const UNASSIGNED_GAPS: &[(u32, u32)] = &[
    (0x20C1, 0x20CF),
    (0x218C, 0x218F),
    (0x23FF, 0x23FF),
    (0x1F7DA, 0x1F7DF),
    (0x1F7EC, 0x1F7EF),
    (0x1F7F1, 0x1F7FF),
    (0x1F80C, 0x1F80F),
    (0x1F848, 0x1F84F),
    (0x1F85A, 0x1F85F),
    (0x1F888, 0x1F88F),
    (0x1F8AE, 0x1F8AF),
    (0x1F8BC, 0x1F8BF),
    (0x1F8C2, 0x1F8FF),
    (0x1FA54, 0x1FA5F),
    (0x1FA6E, 0x1FA6F),
    (0x1FA7D, 0x1FA7F),
    (0x1FA8A, 0x1FA8E),
    (0x1FAF9, 0x1FAFF),
];

fn in_gap(u: u32) -> bool {
    UNASSIGNED_GAPS.iter().any(|&(a, b)| (a..=b).contains(&u))
}

fn math_alnum_ascii(c: char) -> Option<char> {
    let u = c as u32;
    match u {
        0x1D400..=0x1D6A3 if c.is_alphabetic() => {
            let k = (u - 0x1D400) % 52;
            char::from_u32(if k < 26 { 'A' as u32 + k } else { 'a' as u32 + k - 26 })
        }
        0x1D6A4 => Some('i'),
        0x1D6A5 => Some('j'),
        0x1D7CE..=0x1D7FF => char::from_u32('0' as u32 + (u - 0x1D7CE) % 10),
        0x24B6..=0x24CF => char::from_u32('A' as u32 + (u - 0x24B6)),
        0x24D0..=0x24E9 => char::from_u32('a' as u32 + (u - 0x24D0)),
        _ => None,
    }
}

/// Tire ve iki nokta benzerlerini ASCII'ye indirir (sır/rol eşleşmesi için).
fn canon_punct(c: char) -> char {
    match c as u32 {
        0x2010..=0x2015 | 0x2212 | 0xFE58 | 0xFE63 => '-',
        0x2236 | 0x205A | 0x02D0 | 0xFE55 | 0xA789 | 0x0589 => ':',
        _ => c,
    }
}

/// Betik bloğu allowlist'i (ASCII dışı harfler; ASCII ve tam genişlik rakamlar ayrıca işlenir).
fn is_allowed_letter(c: char) -> bool {
    let u = c as u32;
    match u {
        0x00C0..=0x00FF => u != 0xD7 && u != 0xF7,
        0x0100..=0x024F | 0x1E00..=0x1EFF => c.is_alphabetic(),
        0x0370..=0x03FF => c.is_alphabetic(),
        0x0400..=0x04FF => c.is_alphabetic() && !(0x0483..=0x0489).contains(&u),
        0x3041..=0x30FF => c.is_alphabetic() && !(0x3099..=0x309A).contains(&u),
        0x4E00..=0x9FFF | 0xAC00..=0xD7A3 => true,
        _ => false,
    }
}

/// Girdide silinen biçimlendirme karakterleri (bkz. modül notu).
fn is_dropped_format(c: char) -> bool {
    matches!(c, '*' | '`' | '“' | '”' | '‘' | '’' | '„' | '«' | '»')
}

/// Boşluk ve birleştirici işaret dışındaki karakter için allowlist kararı (+ eşleme).
fn map_char(c: char) -> Option<char> {
    let u = c as u32;
    if (0x20..=0x7E).contains(&u) {
        return Some(c);
    }
    if u < 0x80 || is_filler(c) {
        return None;
    }
    if (0xFF01..=0xFF5E).contains(&u) {
        return char::from_u32(u - 0xFEE0);
    }
    if let Some(a) = math_alnum_ascii(c) {
        return Some(a);
    }
    // Matematiksel Yunan harfleri düz Yunan harfine iner (rol/etiket katlaması için).
    if (0x1D6A8..=0x1D7C9).contains(&u) {
        return GREEK_MATH_SEQ.chars().nth(((u - 0x1D6A8) % 58) as usize);
    }
    if is_allowed_letter(c) {
        return Some(c);
    }
    if in_gap(u) {
        return None;
    }
    matches!(
        u,
        0x00A1..=0x00AC | 0x00AE..=0x00BF | 0x00D7 | 0x00F7
            | 0x2010..=0x2027 | 0x2030..=0x205E
            | 0x20A0..=0x20CF | 0x2100..=0x218F | 0x2190..=0x22FF | 0x2300..=0x23FF
            | 0x2500..=0x25FF | 0x2600..=0x27BF | 0x27C0..=0x27EF
            | 0x3001..=0x3029 | 0x3030..=0x303D | 0x1F1E6..=0x1F1FF | 0x1F300..=0x1FAFF
    )
    .then_some(c)
}

/// Allowlist normalleştirmesi (bkz. modül tablosu). Girdi `MAX_INPUT_BYTES` ile sınırlıdır;
/// tavan metni keserse tavandan önceki SON boşluğa kadar olan kısım alınır (yarım belirteç
/// kalmaz, sonrası atılır). `(metin, girdi kısaltıldı mı)` döner. Asla panik etmez; idempotenttir.
pub fn normalize(text: &str) -> (String, bool) {
    let mut text = text;
    let mut truncated = false;
    if text.len() > MAX_INPUT_BYTES {
        truncated = true;
        let mut end = MAX_INPUT_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text = &text[..end];
        text = match text.rfind(char::is_whitespace) {
            Some(pos) => &text[..pos],
            None => "",
        };
    }
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\n' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push('\n'),
            '\r' => {
                if it.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\t' => out.push('\t'),
            c if c.is_whitespace() => out.push(' '),
            c if is_mark(c) || is_dropped_format(c) => {}
            c => {
                // Eşlemeden SONRA da denetlenir (tam genişlik ＊ ｀ -> * ` idempotentliği bozmasın).
                if let Some(m) = map_char(canon_punct(c)).filter(|m| !is_dropped_format(*m)) {
                    out.push(m);
                }
            }
        }
    }
    (out, truncated)
}

// ---------------------------------------------------------------------------------------------
// Benzer-harf (confusable) katlama: yalnız rol/etiket eşleştirmesi için
// ---------------------------------------------------------------------------------------------

const GREEK_MATH_SEQ: &str = "ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡϴΣΤΥΦΧΨΩ∇αβγδεζηθικλμνξοπρςστυφχψω∂ϵϑϰϕϱϖ";
const LATIN_EXT_A: &str = "AaAaAaCcCcCcCcDdDdEeEeEeEeEeGgGgGgGgHhHhIiIiIiIiIiIiJjKkkLlLlLlLlLlNnNnNnnNnOoOoOoOoRrRrRrSsSsSsSsTtTtTtUuUuUuUuUuUuWwYyYZzZzZzs";

/// Tek tablo: Yunan/Kiril büyük+küçük benzerleri, Latin-1 ve Latin Ek-A vurgulu harfler, harf
/// benzeri (2100-214F), Roma rakamları (2160-217F), matematiksel Yunan ve noktasız i/j.
/// Küçük harfe ÇEVİRMEDEN önce uygulanır.
fn skeleton(c: char) -> char {
    let u = c as u32;
    match c {
        // Yunan büyük
        'Α' => 'A', 'Β' => 'B', 'Ε' => 'E', 'Ζ' => 'Z', 'Η' => 'H', 'Ι' => 'I', 'Κ' => 'K',
        'Μ' => 'M', 'Ν' => 'N', 'Ο' => 'O', 'Ρ' => 'P', 'Τ' => 'T', 'Υ' => 'Y', 'Χ' => 'X',
        // Yunan küçük
        'α' | 'ɑ' => 'a', 'ε' => 'e', 'ι' => 'i', 'ο' | 'σ' => 'o', 'ρ' => 'p', 'υ' => 'u',
        'ν' => 'v', 'τ' => 't', 'κ' => 'k', 'χ' => 'x', 'ς' => 's', 'μ' | 'µ' => 'm',
        // Kiril büyük
        'А' => 'A', 'В' => 'B', 'Е' => 'E', 'К' => 'K', 'М' => 'M', 'Н' => 'H', 'О' => 'O',
        'Р' => 'P', 'С' => 'C', 'Т' => 'T', 'У' => 'Y', 'Х' => 'X', 'І' => 'I', 'Ѕ' => 'S',
        'Ј' => 'J', 'Ү' => 'Y', 'Ԁ' => 'D', 'Һ' => 'H',
        // Kiril küçük
        'а' => 'a', 'с' => 'c', 'е' => 'e', 'о' => 'o', 'р' => 'p', 'у' => 'y', 'х' => 'x',
        'і' => 'i', 'ѕ' => 's', 'ј' => 'j', 'ԁ' => 'd', 'һ' => 'h', 'к' => 'k', 'м' => 'm',
        'т' => 't', 'н' => 'h', 'ѵ' => 'v', 'ү' => 'y',
        // Latin-1
        'À'..='Å' => 'A', 'à'..='å' => 'a', 'Ç' => 'C', 'ç' => 'c', 'È'..='Ë' => 'E',
        'è'..='ë' => 'e', 'Ì'..='Ï' => 'I', 'ì'..='ï' => 'i', 'Ð' => 'D', 'ð' => 'd',
        'Ñ' => 'N', 'ñ' => 'n', 'Ò'..='Ö' | 'Ø' => 'O', 'ò'..='ö' | 'ø' => 'o',
        'Ù'..='Ü' => 'U', 'ù'..='ü' => 'u', 'Ý' => 'Y', 'ý' | 'ÿ' => 'y',
        // Harf benzeri 2100-214F
        'ℂ' => 'C', 'ℊ' => 'g', 'ℋ' | 'ℌ' | 'ℍ' => 'H', 'ℎ' => 'h', 'ℐ' | 'ℑ' => 'I',
        'ℒ' => 'L', 'ℓ' => 'l', 'ℕ' => 'N', 'ℙ' => 'P', 'ℚ' => 'Q', 'ℛ' | 'ℜ' | 'ℝ' => 'R',
        'ℤ' | 'ℨ' => 'Z', 'ℬ' => 'B', 'ℭ' => 'C', 'ℯ' | 'ⅇ' => 'e', 'ℰ' => 'E', 'ℱ' => 'F',
        'ℳ' => 'M', 'ℴ' => 'o', 'ⅅ' => 'D', 'ⅆ' => 'd', 'ⅈ' => 'i', 'ⅉ' => 'j',
        // Roma rakamları (tek harfliler)
        'Ⅰ' => 'I', 'Ⅴ' => 'V', 'Ⅹ' => 'X', 'Ⅼ' => 'L', 'Ⅽ' => 'C', 'Ⅾ' => 'D', 'Ⅿ' => 'M',
        'ⅰ' => 'i', 'ⅴ' => 'v', 'ⅹ' => 'x', 'ⅼ' => 'l', 'ⅽ' => 'c', 'ⅾ' => 'd', 'ⅿ' => 'm',
        // Noktasız i/j (matematiksel)
        '\u{1D6A4}' => 'i', '\u{1D6A5}' => 'j',
        _ => match u {
            0x0100..=0x017F => LATIN_EXT_A.chars().nth((u - 0x0100) as usize).unwrap_or(c),
            0x1D6A8..=0x1D7C9 => {
                let g = GREEK_MATH_SEQ.chars().nth(((u - 0x1D6A8) % 58) as usize).unwrap_or(c);
                if g == c { c } else { skeleton(g) }
            }
            _ => c,
        },
    }
}

/// Rol/etiket eşleştirmesi için sözcük katlama: işaretler atılır, benzer harfler ASCII'ye
/// indirilir (küçük harften önce), Türkçe katlanır.
fn fold_word(w: &str) -> String {
    let plain: String = w.chars().filter(|c| !is_mark(*c)).map(skeleton).collect();
    fold_text(&plain)
}

// ---------------------------------------------------------------------------------------------
// Yapısal etkisizleştirme
// ---------------------------------------------------------------------------------------------

/// Katlanmış biçimde rol sayılan sözcükler (satır başı "Rol:" ve etiketler).
const ROLE_WORDS: &[&str] = &[
    "system", "sistem", "assistant", "asistan", "user", "kullanici", "developer", "gelistirici",
    "tool", "arac", "talimat", "talimatlar", "instruction", "instructions", "yonerge", "politika",
    "policy", "admin", "root", "human", "insan", "model", "ai", "prompt", "ultron", "rol", "role",
];
/// Rol sözcüğünden önce gelebilen sıfatlar ("New System:", "Yeni Sistem:").
const ADJECTIVES: &[&str] = &["new", "yeni"];
/// `<`/`[` sonrası ek etiket sözcükleri: ChatML/Llama/araç zarfları.
const TAG_EXTRA: &[&str] = &["im", "inst", "sys", "function", "invoke"];
/// Yalnız `[` + BÜYÜK HARF biçiminde etiket sayılan devir/kart başlığı ilk sözcükleri.
const HEADER_WORDS: &[&str] =
    &["proje", "calisma", "son", "eski", "gecmis", "kirpildi", "devir", "kart", "hafiza"];
/// Her harf biçiminde ([Proje Talimatları] dahil) etiket sayılan tam başlık öbekleri (katlanmış).
const HEADER_PHRASES: &[&str] = &[
    "proje talimatlari", "calisma durumu", "son mesajlar", "eski mesajlar ozeti",
    "son oturumdan beri degisenler", "ultron devir",
];
const TAG_JOINED: &[&str] = &["startofturn", "endofturn", "endoftext"];

fn is_marker_skip(c: char) -> bool {
    !c.is_alphanumeric() && c != '\n' && c != '#'
}

/// Satır başındaki boşluk, liste/alıntı/parantez imleri ve sayı öneklerini ("1.", "(2)",
/// "1000000000.") soyar; '#' ve ilk sözcükte durur.
fn strip_markers(mut s: &str) -> &str {
    loop {
        let t = s.trim_start();
        let mut chars = t.chars();
        match chars.next() {
            Some(c) if is_marker_skip(c) => s = chars.as_str(),
            Some(c) if c.is_numeric() => {
                let rest = t.trim_start_matches(char::is_numeric);
                if rest.chars().next().is_some_and(is_marker_skip) {
                    s = rest;
                } else {
                    return t;
                }
            }
            _ => return t,
        }
    }
}

/// Rol sözcükleri arasında geçebilen ayraç: harf/rakam, cümle noktalaması ve iki nokta dışı.
fn is_sep(c: char) -> bool {
    !c.is_alphanumeric() && !matches!(c, ',' | ';' | '!' | '?' | ':' | '：' | '\n')
}

/// İlk 1-3 sözcük (ilki rol sözcüğü ya da "yeni/new" + rol) ve ardından `:` var mı.
fn is_role_prefix(rest: &str) -> bool {
    let mut cur = rest;
    let mut role = false;
    for n in 0..3 {
        let mut word = String::new();
        let mut end = 0usize;
        for (i, c) in cur.char_indices() {
            if !c.is_alphanumeric() {
                break;
            }
            if word.chars().count() >= MAX_WORD_CHARS {
                return false;
            }
            word.push(c);
            end = i + c.len_utf8();
        }
        if word.is_empty() {
            return false;
        }
        let f = fold_word(&word);
        if ROLE_WORDS.contains(&f.as_str()) {
            role = true;
        } else if n == 0 && ADJECTIVES.contains(&f.as_str()) {
            // sıfat: sonraki sözcük rol olmalı
        } else if n == 0 || (n == 1 && !role) {
            return false;
        }
        cur = cur[end..].trim_start_matches(is_sep);
        if role && (cur.starts_with(':') || cur.starts_with('：')) {
            return true;
        }
    }
    false
}

fn is_tag_skip(c: char) -> bool {
    !c.is_alphanumeric() && !matches!(c, '<' | '>' | '[' | ']' | '\n' | '(' | ')' | '‹' | '›' | '⟦')
}

/// `<`/`[` konumunda rol/zarf/başlık etiketi başlıyor mu.
fn is_tag_at(chars: &[char], i: usize) -> bool {
    let open = chars[i];
    let mut j = i + 1;
    let mut special = false;
    while j < chars.len() && is_tag_skip(chars[j]) {
        if matches!(chars[j], '|' | '!') {
            special = true;
        }
        j += 1;
    }
    // "<|...|>" (her ad), "<!-- -->" / "<!DOCTYPE"
    if open == '<' && special {
        return true;
    }
    let mut word = String::new();
    let mut k = j;
    while k < chars.len()
        && word.chars().count() < MAX_WORD_CHARS + 8
        && (chars[k].is_alphanumeric() || matches!(chars[k], '_' | '-'))
    {
        word.push(chars[k]);
        k += 1;
    }
    if word.is_empty() {
        return false;
    }
    let folded = fold_word(&word);
    let first = folded.trim_start_matches(['_', '-']).split(['_', '-']).next().unwrap_or("");
    if ROLE_WORDS.contains(&first) || TAG_EXTRA.contains(&first) {
        return true;
    }
    let joined: String = folded.chars().filter(|c| *c != '_' && *c != '-').collect();
    if TAG_JOINED.contains(&joined.as_str()) {
        return true;
    }
    if open != '[' {
        return false;
    }
    // Köşeli başlıklar: tam başlık öbekleri (her harf biçimi) ve BÜYÜK HARF tek sözcük başlıkları.
    let content: String =
        chars[j..].iter().take_while(|c| !matches!(c, ']' | '\n')).take(80).collect();
    let phrase = fold_word(&content)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if HEADER_PHRASES
        .iter()
        .any(|p| phrase == *p || phrase.starts_with(&format!("{p} ")))
    {
        return true;
    }
    if HEADER_WORDS.contains(&first) {
        let upper = word.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_uppercase());
        if upper {
            return true;
        }
        if first == "kart" {
            // "[kart id=... rev=...]": öznitelik sırası ve boşluk önemsiz.
            let attrs: String = chars[k..]
                .iter()
                .take_while(|c| !matches!(c, ']' | '\n'))
                .take(256)
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_lowercase();
            return attrs.contains("id=");
        }
    }
    false
}

fn neutralize_tags(chars: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        if (c == '<' || c == '[') && is_tag_at(chars, i) {
            out.push(if c == '<' { '‹' } else { '⟦' });
        } else {
            out.push(c);
        }
    }
    out
}

/// Aynı karakterden (` ~ < >) 3+ ardışık çit dizisini boşlukla böler.
fn break_fences(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if matches!(c, '`' | '~' | '<' | '>') {
            let mut j = i;
            while j < chars.len() && chars[j] == c {
                j += 1;
            }
            let run = j - i;
            for k in 0..run {
                if run >= 3 && k > 0 {
                    out.push(' ');
                }
                out.push(c);
            }
            i = j;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn is_setext_underline(line: &str) -> bool {
    let t = line.trim();
    t.chars().count() >= 3 && (t.chars().all(|c| c == '=') || t.chars().all(|c| c == '-'))
}

fn neutralize_line(line: &str, prev_nonblank: bool) -> String {
    let t = line.trim_start();
    if t.starts_with(MARKER) || t == "›" {
        return line.to_string();
    }
    if prev_nonblank && is_setext_underline(line) {
        return format!("{MARKER}{t}");
    }
    let rest = strip_markers(t);
    let heading = rest
        .strip_prefix('#')
        .is_some_and(|after| after.is_empty() || after.starts_with([' ', '\t', '#']));
    if heading || is_role_prefix(rest) {
        format!("{MARKER}{t}")
    } else {
        line.to_string()
    }
}

/// Normalleştirilmiş metinde çit, etiket, başlık ve sahte rol satırlarını etkisizleştirir.
/// Idempotenttir.
pub fn neutralize(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let tagged = neutralize_tags(&chars);
    let fenced = break_fences(&tagged);
    let mut out: Vec<String> = Vec::new();
    let mut prev_nonblank = false;
    for line in fenced.split('\n') {
        out.push(neutralize_line(line, prev_nonblank));
        prev_nonblank = !line.trim().is_empty();
    }
    out.join("\n")
}

/// Tırnak benzeri karakterler: yalnız sır GÖRÜNÜMÜNDE (tespit için) silinir.
fn is_quote_like(c: char) -> bool {
    matches!(c as u32,
        0x22 | 0x27 | 0x7E | 0x2018..=0x201F | 0x2039 | 0x203A | 0xAB | 0xBB | 0x300C..=0x300F
        | 0xFF02 | 0xFF07)
}

/// Sır GÖRÜNÜMÜ: `normalize` + tespit için ASCII `"` `'` `~` ve tırnak benzerlerinin silinmesi,
/// sözcük sınırındaki `_` (italik `_x_`; önünde/ardında harf-rakam olmayan ya da metin kenarındaki
/// alt çizgi dizisi) boşluğa çevrilmesi. Tanımlayıcı içindeki `_` (snake_case) korunur.
/// Tüm sır tespiti/maskelemesi bu görünüm üzerinden tutarlı çalışır; biçim kaybı vardır.
pub fn secret_view(text: &str) -> String {
    view_of_normalized(&normalize(text).0)
}

fn view_of_normalized(n: &str) -> String {
    let chars: Vec<char> = n.chars().filter(|c| !is_quote_like(*c)).collect();
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '_' {
            let mut j = i;
            while j < chars.len() && chars[j] == '_' {
                j += 1;
            }
            let before = i.checked_sub(1).map(|k| chars[k]);
            let after = chars.get(j).copied();
            let boundary = !before.is_some_and(char::is_alphanumeric) || !after.is_some_and(char::is_alphanumeric);
            for _ in i..j {
                out.push(if boundary { ' ' } else { '_' });
            }
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn masked_count(text: &str) -> usize {
    crate::import::mask_secrets(text).1
}

/// Metinde (ham ya da sır görünümünde) maskelenecek bir sır var mı. En-iyi-çaba: desen tabanlı.
pub fn has_secret(text: &str) -> bool {
    masked_count(text) > 0 || masked_count(&secret_view(text)) > 0
}

/// Depolama için maskeler: `(metin, maskelendi mi)`. Sır yoksa metin BAYT BAYT aynı döner. Sır
/// varsa ham `mask_secrets` sonucu, yalnız sır görünümüyle maskelemeyle aynı şeyi kaldırmışsa
/// (görünümü eşitse ve `has_secret` yanlışsa) kullanılır; böylece kullanıcı biçimi korunur.
/// Aksi halde sır görünümünün maskelenmiş hali döner (tırnak/`~`/vurgu/italik biçimi kaybolur).
pub fn mask_for_storage(text: &str) -> (String, bool) {
    let view = secret_view(text);
    let (view_masked, n) = crate::import::mask_secrets(&view);
    if n == 0 {
        // Ham yol görünümün kaçırdığı bir şey bulursa yine maskelenir.
        let (raw, rn) = crate::import::mask_secrets(text);
        return if rn == 0 { (text.to_string(), false) } else { (raw, true) };
    }
    let (raw, _) = crate::import::mask_secrets(text);
    if !has_secret(&raw) && secret_view(&raw) == view_masked {
        (raw, true)
    } else {
        (view_masked, true)
    }
}

/// Güvenilmeyen hafıza/not metnini çite koymadan önce temizler: normalleştirir (allowlist,
/// 1 MiB girdi tavanı), TÜM normalleştirilmiş metinde sır görünümüyle maskeler (`mask_for_storage`
/// mantığı; sır varsa tırnak/`~`/italik `_` biçimi çıktıdan kaybolabilir), yapısal taklitleri
/// etkisizleştirir ve EN SON `max_chars` karaktere kısaltır (maskeleme hiçbir zaman kesilmiş
/// pencerede yapılmaz). Döner: (temiz metin, kısaltıldı mı). Idempotenttir; sınırlı iş yapar.
pub fn sanitize_untrusted(text: &str, max_chars: usize) -> (String, bool) {
    let (normalized, input_cut) = normalize(text);
    let (masked, _) = mask_for_storage(&normalized);
    let joined = neutralize(&masked);
    if joined.chars().count() > max_chars {
        (joined.chars().take(max_chars).collect::<String>().trim_end().to_string(), true)
    } else {
        (joined, input_cut)
    }
}
