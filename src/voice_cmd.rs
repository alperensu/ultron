//! Sesli gönder komutu: çevrilen metnin SONUNDA "enter'a bas", "mesajı gönder" vb. varsa ifade metinden
//! çıkarılır ve Enter gönderilir. Yalnız tek başına "gönder" tetiklemez. İfadeler/metin loglanmaz.

use unicode_normalization::UnicodeNormalization;

/// Kanonik (boşluksuz, ASCII'ye indirgenmiş, harf duyarsız) komut biçimleri.
const COMMANDS: &[&str] = &[
    "enterabas",
    "enterebas",
    "enterbas",
    "enteabas",
    "mesajigonder",
    "mesajiyolla",
    "gondermesaji",
    "gonderbunu",
    "bunugonder",
    "mesajiilet",
];

/// En çok kaç sözcükten oluşan sonek aranır ("enter a bas" = 3; pay bırak).
const MAX_WORDS: usize = 4;

fn canon_char(c: char) -> Option<char> {
    let c = match c {
        'İ' | 'I' | 'ı' => 'i',
        'Ö' | 'ö' => 'o',
        'Ü' | 'ü' => 'u',
        'Ş' | 'ş' => 's',
        'Ç' | 'ç' => 'c',
        'Ğ' | 'ğ' => 'g',
        c => c.to_lowercase().next().unwrap_or(c),
    };
    c.is_alphanumeric().then_some(c)
}

fn canon_word(w: &str) -> String {
    w.chars().filter_map(canon_char).collect()
}

/// Metnin sonunda gönder komutu varsa komutsuz kalanı (sondaki virgül/nokta/boşluk atılmış) döner.
/// Kalan boş olabilir (yalnız komut). Komut yoksa `None`.
pub fn strip_send_command(text: &str) -> Option<String> {
    let text: String = text.nfc().collect();
    // Yalnız boşluk ve cümle sonu noktalaması kırpılır (`_`, tırnak vb. kırpılmaz → komutu bozar).
    let body = text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | '!' | '?' | '…' | ';' | ':'));
    // Alıntı: tırnak (çift, Türkçe, tek) içindeki komut tetiklenmez. Kesme işareti (harf arası) tırnak değildir.
    const QUOTES: [char; 8] = ['"', '“', '”', '«', '»', '‘', '’', '\''];
    let chars: Vec<char> = body.chars().collect();
    let quote_count = (0..chars.len())
        .filter(|&i| {
            let c = chars[i];
            if !QUOTES.contains(&c) {
                return false;
            }
            if matches!(c, '\'' | '’') {
                let letter = |j: Option<usize>| j.and_then(|j| chars.get(j)).is_some_and(|c| c.is_alphanumeric());
                return !(letter(i.checked_sub(1)) && letter(Some(i + 1)));
            }
            true
        })
        .count();
    if quote_count % 2 == 1 {
        return None;
    }
    // Sözcük başlangıçları (bayt konumu) ve kanonik biçimleri.
    let mut words: Vec<(usize, String)> = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in body.char_indices() {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                words.push((s, canon_word(&body[s..i])));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        words.push((s, canon_word(&body[s..])));
    }
    // Yalnız noktalama olan (kanonik boş) sözcükleri atla.
    words.retain(|(_, w)| !w.is_empty());
    // Son ham sözcük (boşlukla ayrılmış) komutun parçası olmalı: "Gönder ()" gibi sondaki boş/noktalama sözcükleri reddedilir.
    let last_tok = body.rfind(char::is_whitespace).map_or(0, |i| i + body[i..].chars().next().map_or(1, char::len_utf8));
    if words.last().is_none_or(|(s, _)| *s != last_tok) {
        return None;
    }
    // Tanımlayıcı/kod görünümlü sözcükler (`mesajı_gönder`, `a-b`) komut parçası olamaz: ham sözcük yalnız harf/rakam,
    // kesme işareti ve sondaki noktalama içerebilir.
    let raw_ok = |s: usize| {
        let end = body[s..].find(char::is_whitespace).map_or(body.len(), |e| s + e);
        let w = body[s..end].trim_end_matches([',', '.', ';', ':', '!', '?', '…']);
        let cs: Vec<char> = w.chars().collect();
        cs.iter().enumerate().all(|(i, &c)| {
            c.is_alphanumeric()
                || (matches!(c, '\'' | '’') && i > 0 && i + 1 < cs.len() && cs[i - 1].is_alphanumeric() && cs[i + 1].is_alphanumeric())
        })
    };
    for k in 1..=MAX_WORDS.min(words.len()) {
        let tail = &words[words.len() - k..];
        let joined: String = tail.iter().map(|(_, w)| w.as_str()).collect();
        if COMMANDS.contains(&joined.as_str()) && tail.iter().all(|(s, _)| raw_ok(*s)) {
            let cut = tail[0].0;
            let rest = body[..cut].trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ':' | '-' | '–' | '—' | '…'));
            return Some(rest.to_string());
        }
    }
    // Tek kelime "gönder"/"yolla": yalnız AYRI söz olarak — metnin tamamıysa ya da hemen öncesinde noktalama varsa
    // (Whisper duraklamayı noktalamayla yazar). "dosyayı bana gönder" gibi noktalamasız cümle sonu tetiklemez.
    if let Some((s, w)) = words.last()
        && matches!(w.as_str(), "gonder" | "yolla")
        && raw_ok(*s)
    {
        let before = body[..*s].trim_end_matches(char::is_whitespace);
        // Yalnız önceki cümle bitmişse (. ! ? …) ya da metnin tamamıysa; virgül/;/: ile tetiklemez.
        if before.is_empty() || before.ends_with(['.', '!', '?', '…']) {
            let rest = before.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ':' | '-' | '–' | '—' | '…'));
            return Some(rest.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temel_komutlar() {
        for (inp, rest) in [
            ("Merhaba nasılsın, enter'a bas", "Merhaba nasılsın"),
            ("Merhaba nasılsın. Mesajı gönder.", "Merhaba nasılsın"),
            ("Toplantı yarın, mesajı yolla", "Toplantı yarın"),
            ("Tamam, gönder mesajı!", "Tamam"),
            ("Bak şunu, gönder bunu", "Bak şunu"),
            ("Okey bunu gönder", "Okey"),
            ("Yarın görüşürüz, mesajı ilet.", "Yarın görüşürüz"),
        ] {
            assert_eq!(strip_send_command(inp).as_deref(), Some(rest), "{inp}");
        }
    }

    #[test]
    fn whisper_varyasyonlari() {
        for inp in ["Selam enter a bas", "Selam, Enter’a bas.", "Selam entere bas", "Selam enter bas", "Selam ente'a bas", "Selam ENTER'A BAS"] {
            assert_eq!(strip_send_command(inp).as_deref(), Some("Selam"), "{inp}");
        }
    }

    #[test]
    fn buyuk_harf_ve_turkce_karakterler() {
        assert_eq!(strip_send_command("Tamam MESAJI GÖNDER").as_deref(), Some("Tamam"));
        assert_eq!(strip_send_command("Tamam mesajı gonder").as_deref(), Some("Tamam"));
        assert_eq!(strip_send_command("Tamam MESAJİ GÖNDER.").as_deref(), Some("Tamam"));
        assert_eq!(strip_send_command("Tamam gönder bunu…").as_deref(), Some("Tamam"));
    }

    #[test]
    fn yalniz_komut() {
        assert_eq!(strip_send_command("Mesajı gönder").as_deref(), Some(""));
        assert_eq!(strip_send_command("Enter'a bas.").as_deref(), Some(""));
        assert_eq!(strip_send_command("  enter a bas  ").as_deref(), Some(""));
    }

    #[test]
    fn tek_gonder_ve_ortada_gecen_tetiklemez() {
        for inp in [
            "Dosyayı bana gönder",
            "Lütfen gönder.",
            "Mesajı gönder ve sonra bekle",
            "Enter'a bas sonra devam et",
            "Bunu gönderdim",
            "Mesajı gönderdi",
            "Bu bir test",
            "",
            "...",
        ] {
            assert_eq!(strip_send_command(inp), None, "{inp}");
        }
    }

    #[test]
    fn nfc_ayrisik_karakterler() {
        // "mesajı gönder" içindeki ö ayrışık (o + U+0308) olsa da eşleşir.
        assert_eq!(strip_send_command("Tamam mesajı go\u{308}nder").as_deref(), Some("Tamam"));
    }

    #[test]
    fn kalan_metin_degismez() {
        assert_eq!(strip_send_command("API'yi test et, 15 dk sonra; enter'a bas").as_deref(), Some("API'yi test et, 15 dk sonra"));
    }

    #[test]
    fn tek_kelime_gonder_yalniz_ayri_soz() {
        // Tetikler:
        assert_eq!(strip_send_command("Gönder"), Some(String::new()));
        assert_eq!(strip_send_command("Gönder."), Some(String::new()));
        assert_eq!(strip_send_command("yolla!"), Some(String::new()));
        assert_eq!(strip_send_command("Bugün geliyorum. Gönder."), Some("Bugün geliyorum".into()));
        assert_eq!(strip_send_command("Tamam mı? Yolla"), Some("Tamam mı?".into()));
        // Tetiklemez (noktalamasız cümle sonu, tırnak, kod):
        for t in ["bugün geliyorum, gönder", "Dosyayı bana, lütfen, gönder", "Tamam; gönder", "Tamam: yolla", "Gönder ()", "Mesajı gönder ()", "Gönder -", "dosyayı bana gönder", "Bunu ona yolla.", "Ahmet'e gönder", "\"gönder\"", "'gönder'", "bugün, \"gönder\"", "x. gönder_", "Bugün geliyorum. “Gönder"] {
            assert_eq!(strip_send_command(t), None, "{t}");
        }
    }

    #[test]
    fn kod_tanimlayicisi_ve_alinti_tetiklemez() {
        for t in ["mesajı_gönder", "bunu şöyle yaz: mesajı_gönder", "x enter-a-bas", "Butonda \"mesajı gönder\"", "\"mesajı gönder\"", "O dedi ki \"tamam mesajı gönder", "dedi \"gönder bunu” diye"] {
            assert_eq!(strip_send_command(t), None, "{t}");
        }
        for t in ["mesajı gönder_", "Butonda 'mesajı gönder'", "‘mesajı gönder’", "«mesajı gönder»", "“mesajı gönder”", "tamam “şu mesajı gönder"] {
            assert_eq!(strip_send_command(t), None, "{t}");
        }
        assert_eq!(strip_send_command("Tamam, enter’a bas!"), Some("Tamam".into()));
        assert_eq!(strip_send_command("Tamam, mesajı gönder."), Some("Tamam".into()));
        assert_eq!(strip_send_command("Bak \"şu\" yazı, enter'a bas"), Some("Bak \"şu\" yazı".into()));
    }
}
