//! Kurtarma: son dikte ve Ultron'a teslim edilemeyen komutlar. Saf veri; panoya hiç dokunmaz
//! (kopyalama yalnızca kullanıcının tepsideki tıklamasıyla yapılır).

use std::collections::VecDeque;

/// Tepsi listesinde tutulan en çok teslim edilemeyen komut sayısı.
pub const MAX_ENTRIES: usize = 20;
/// Tepsi etiketinde gösterilen en çok karakter.
pub const LABEL_CHARS: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub text: String,
    /// Kısa saat metni (ör. "14:32").
    pub when: String,
    /// Kısa neden (ör. "pencere bulunamadı").
    pub reason: String,
}

impl Entry {
    /// Tepsi etiketi: "14:32 · ilk 40 karakter… (neden)". Satır sonları boşluğa çevrilir.
    pub fn label(&self) -> String {
        let flat: String = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut short: String = flat.chars().take(LABEL_CHARS).collect();
        if flat.chars().count() > LABEL_CHARS {
            short.push('…');
        }
        format!("{} · {} ({})", self.when, short, self.reason)
    }
}

/// Teslim edilemeyen komutlar: en yeni başta, en çok `MAX_ENTRIES`. Başka bir işin teslim edilmesi hiçbir girdiyi silmez.
#[derive(Default, Debug)]
pub struct Undelivered {
    items: VecDeque<Entry>,
    next_id: u64,
}

impl Undelivered {
    /// Girdiyi ekler; (kimlik, en eski girdi listeden düştü mü) döndürür.
    pub fn push(&mut self, text: String, when: String, reason: String) -> (u64, bool) {
        self.next_id += 1;
        let id = self.next_id;
        self.items.push_front(Entry { id, text, when, reason });
        let mut evicted = false;
        while self.items.len() > MAX_ENTRIES {
            self.items.pop_back();
            evicted = true;
        }
        (id, evicted)
    }

    /// En yeniden en eskiye.
    pub fn items(&self) -> impl Iterator<Item = &Entry> {
        self.items.iter()
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.items.iter().find(|e| e.id == id)
    }
}

/// Son dikte (herhangi bir türde): STT tamamlanınca kimlikle yazılır; yalnız daha yeni kimlik eskisinin yerine geçer.
#[derive(Default, Debug)]
pub struct LastDictation {
    cur: Option<(u64, String)>,
}

impl LastDictation {
    pub fn set(&mut self, id: u64, text: String) {
        if self.cur.as_ref().is_none_or(|(old, _)| id >= *old) {
            self.cur = Some((id, text));
        }
    }

    pub fn text(&self) -> Option<&str> {
        self.cur.as_ref().map(|(_, t)| t.as_str())
    }
}

/// Yerel saat "SS:DD".
pub fn local_hhmm() -> String {
    // SAFETY: yalnız sistem saatini okur.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liste_en_yeni_basta_ve_en_cok_yirmi() {
        let mut u = Undelivered::default();
        for i in 1..=MAX_ENTRIES {
            let (_, ev) = u.push(format!("komut {i}"), "10:00".into(), "x".into());
            assert!(!ev, "sınıra kadar düşme yok ({i})");
        }
        let (_, ev) = u.push("komut yeni".into(), "10:01".into(), "x".into());
        assert!(ev, "21. girdi en eskisini düşürür");
        assert_eq!(u.items().count(), MAX_ENTRIES);
        assert_eq!(u.items().next().unwrap().text, "komut yeni");
        assert!(u.items().all(|e| e.text != "komut 1"));
        assert!(u.items().any(|e| e.text == "komut 2"));
    }

    #[test]
    fn ikinci_basarisizlik_birinciyi_ezmez() {
        let mut u = Undelivered::default();
        let (a, _) = u.push("A".into(), "10:00".into(), "pencere yok".into());
        let (b, _) = u.push("B".into(), "10:01".into(), "pencere yok".into());
        assert_ne!(a, b);
        assert_eq!(u.get(a).unwrap().text, "A");
        assert_eq!(u.items().next().unwrap().text, "B");
    }

    #[test]
    fn etiket_kisaltir_ve_satiri_duzlestirir() {
        let e = Entry { id: 1, text: "Instagram'ı aç\nve  şunu yap ".repeat(5), when: "14:32".into(), reason: "pencere yok".into() };
        let l = e.label();
        assert!(l.starts_with("14:32 · Instagram'ı aç ve şunu yap Instagram'ı"), "{l}");
        assert!(l.contains('…') && l.ends_with("(pencere yok)") && !l.contains('\n'));
        let kisa = Entry { id: 2, text: "merhaba".into(), when: "09:05".into(), reason: "r".into() };
        assert_eq!(kisa.label(), "09:05 · merhaba (r)");
    }

    #[test]
    fn son_dikte_yalniz_daha_yeni_kimlikle_degisir() {
        let mut l = LastDictation::default();
        assert!(l.text().is_none());
        l.set(5, "yeni".into());
        l.set(3, "eski wake".into()); // geç gelen eski iş yenisini ezemez
        assert_eq!(l.text(), Some("yeni"));
        l.set(6, "daha yeni".into());
        assert_eq!(l.text(), Some("daha yeni"));
    }
}
