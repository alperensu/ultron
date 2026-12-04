//! Çözümlenmiş (decoded) ön bilgi + gövde sır taraması (Aşama 5a, Task 6 düzeltme turu 3).
//!
//! Ham YAML metnini maskelemek yetmez: `summary: "Bearer\t<belirteç>"` gibi kaçışlı değerler ham
//! metinde desene uymaz, ama ayrıştırılınca gerçek sekmeli sır olur. Bu yardımcı ÇÖZÜMLENMİŞ
//! değerlerin (başlık, özet, proje, etiket, takma ad, gövde, `facts` ve `extra` anahtar ve
//! değerleri; iç içe) hepsini `mask_secrets` ile denetler. Kasa yazımı, anlık görüntü yazımı ve
//! indeksleme öncesi tek ortak kapıdır.

use serde_json::Value;

use super::contracts::FrontMatter;
use crate::text_guard::has_secret;

fn dirty(s: &str) -> bool {
    has_secret(s)
}

/// `path`: değere giden anahtar yolu. Her çözümlenmiş metin değeri hem tek başına hem
/// `"anahtar: değer"` (hemen üstteki anahtar ve tam yol) birleşimi olarak taranır; böylece kaçışlı
/// anahtar (YAML `password`) veya çok satırlı eşleme yakalanır.
fn value_dirty(key: &str, path: &str, v: &Value) -> bool {
    match v {
        // Çok satırlı değer: her satır ayrıca anahtarla birleştirilir (satır sonu kaçışı atlatmasın).
        Value::String(s) => {
            dirty(s)
                || dirty(&format!("{key}: {s}"))
                || dirty(&format!("{path}: {s}"))
                || s.lines().any(|l| dirty(&format!("{key}: {l}")) || dirty(&format!("{path}: {l}")))
        }
        Value::Number(n) => dirty(&format!("{key}: {n}")) || dirty(&format!("{path}: {n}")),
        Value::Array(a) => a.iter().any(|x| value_dirty(key, path, x)),
        Value::Object(m) => m.iter().any(|(k, x)| dirty(k) || value_dirty(k, &format!("{path}.{k}"), x)),
        _ => false,
    }
}

/// Makbuz kaynağındaki serbest metin (`Import::record_key`) maskelenmemiş sır içeriyorsa `true`.
pub fn source_has_unmasked_secret(source: &super::contracts::SourceRef) -> bool {
    match source {
        super::contracts::SourceRef::Import { importer, record_key, .. } => dirty(importer) || dirty(record_key),
        _ => false,
    }
}

/// Çözümlenmiş ön bilgi veya gövdede maskelenmemiş sır deseni varsa `true`.
pub fn front_has_unmasked_secret(front: &FrontMatter, body: &str) -> bool {
    [front.title.as_str(), front.summary.as_str(), body].into_iter().any(dirty)
        || front.project.as_deref().is_some_and(dirty)
        || front.tags.iter().any(|t| dirty(t))
        || front.aliases.iter().any(|a| dirty(a))
        || front.facts.iter().any(|(k, v)| dirty(k) || value_dirty(k, k, v))
        || front.extra.iter().any(|(k, v)| dirty(k) || value_dirty(k, k, v))
}
