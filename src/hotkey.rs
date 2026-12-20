//! Düşük seviye klavye kancası (WH_KEYBOARD_LL) ve kısayol eşleştirme mantığı.
//!
//! Saf mantık (`Matcher`) Windows'a bağlı değildir ve birim testlidir.

use crate::config::Hotkey;
use crossbeam_channel::Sender;
use std::sync::atomic::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// Kısayol basıldı.
    Down,
    /// Kısayol bırakıldı (tuş ya da değiştiricilerden biri).
    Up,
    /// Kayıt sırasında Esc.
    Esc,
}

/// Kancada alınan zaman damgasıyla bir olay (ms; `KBDLLHOOKSTRUCT.time`, 49 günde sarar).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedEvent {
    pub ev: HotkeyEvent,
    pub ms: u32,
    /// Oturum nesli: kancadaki Down sayacı (`BusyFlag`); bayrağı yalnız kendi neslinde temizlemek için.
    pub seq: u32,
}

/// Kanca ile denetleyici arasındaki "oturum meşgul" bayrağı; yüksek 32 bit nesil, en düşük bit meşgul.
/// Denetleyici eski bir oturumun bitişini yazarken yeni bir Down'ın bayrağını silemez.
pub struct BusyFlag(std::sync::atomic::AtomicU64);

impl Default for BusyFlag {
    fn default() -> Self {
        Self::new()
    }
}

impl BusyFlag {
    pub const fn new() -> Self {
        Self(std::sync::atomic::AtomicU64::new(0))
    }

    /// Yeni Down: nesli artırır, meşgul yapar; yeni nesli döndürür.
    pub fn on_down(&self) -> u32 {
        use std::sync::atomic::Ordering::SeqCst;
        let mut cur = self.0.load(SeqCst);
        loop {
            let seq = ((cur >> 1) as u32).wrapping_add(1);
            let new = ((seq as u64) << 1) | 1;
            match self.0.compare_exchange(cur, new, SeqCst, SeqCst) {
                Ok(_) => return seq,
                Err(c) => cur = c,
            }
        }
    }

    pub fn seq(&self) -> u32 {
        (self.0.load(std::sync::atomic::Ordering::SeqCst) >> 1) as u32
    }

    pub fn is_busy(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst) & 1 == 1
    }

    pub fn set_busy(&self) {
        self.0.fetch_or(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Meşgul bayrağını yalnız şu anki nesil `seq` ise temizler (daha yeni Down varsa dokunmaz).
    pub fn clear_if_seq(&self, seq: u32) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        let mut cur = self.0.load(SeqCst);
        loop {
            if (cur >> 1) as u32 != seq {
                return false;
            }
            match self.0.compare_exchange(cur, cur & !1, SeqCst, SeqCst) {
                Ok(_) => return true,
                Err(c) => cur = c,
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

/// Bir tuş olayına verilen karar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub swallow: bool,
    pub event: Option<HotkeyEvent>,
    /// Alt/Win bırakışı yutulmalı ve "sahte tuş + bırakış" birlikte enjekte edilmeli: böylece menü/Başlat
    /// tetiklenmez ve sahte tuşun Alt bırakışından ÖNCE geldiği garanti olur.
    pub inject_dummy: bool,
}

pub const VK_ESCAPE: u32 = 0x1B;

/// Kendi enjekte ettiğimiz olayları ayırt etmek için işaret.
pub const MARKER: usize = 0x4649_5349; // "FISI"

pub fn is_mod_vk(vk: u32) -> Option<&'static str> {
    match vk {
        0x10 | 0xA0 | 0xA1 => Some("shift"),
        0x11 | 0xA2 | 0xA3 => Some("ctrl"),
        0x12 | 0xA4 | 0xA5 => Some("alt"),
        0x5B | 0x5C => Some("win"),
        _ => None,
    }
}

/// Eşleştiricinin kullandığı sade kısayol (kilitsiz paketlenebilir).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
}

impl Combo {
    pub fn from_hotkey(h: &Hotkey) -> Combo {
        Combo { ctrl: h.ctrl, alt: h.alt, shift: h.shift, win: h.win, vk: h.vk().unwrap_or(0x20) }
    }

    /// Atomik aktarım için tek sayıya paketler (bit 63 = geçerli).
    pub fn pack(self) -> u64 {
        (1u64 << 63)
            | ((self.vk as u64) << 8)
            | (self.ctrl as u64)
            | ((self.alt as u64) << 1)
            | ((self.shift as u64) << 2)
            | ((self.win as u64) << 3)
    }

    pub fn unpack(v: u64) -> Option<Combo> {
        (v >> 63 == 1).then_some(Combo {
            ctrl: v & 1 != 0,
            alt: v & 2 != 0,
            shift: v & 4 != 0,
            win: v & 8 != 0,
            vk: ((v >> 8) & 0xFFFF_FFFF) as u32,
        })
    }
}

pub struct Matcher {
    combo: Combo,
    /// Bir basış sürerken gelen kısayol değişikliği, basış bitene kadar bekler.
    pending: Option<Combo>,
    /// Kısayol şu an basılı sayılıyor (Up olayı henüz gönderilmedi).
    active: bool,
    /// Ana tuş fiziksel olarak basılı; karar basıldığı anda verildi.
    key_down: bool,
    /// O basışın kararı: yutuldu mu? (bırakışa kadar değişmez)
    key_swallowed: bool,
    esc_swallowed: bool,
    /// Alt/Win'li kısayol yutuldu; bırakışından önce sahte tuş gerekir.
    dummy_pending: bool,
}

impl Matcher {
    pub fn new(hotkey: Hotkey) -> Self {
        Self::from_combo(Combo::from_hotkey(&hotkey))
    }

    pub fn from_combo(combo: Combo) -> Self {
        Self { combo, pending: None, active: false, key_down: false, key_swallowed: false, esc_swallowed: false, dummy_pending: false }
    }

    #[cfg(test)]
    pub fn set_hotkey(&mut self, hotkey: Hotkey) {
        self.set_combo(Combo::from_hotkey(&hotkey));
    }

    /// Basış sürüyorsa değişiklik ertelenir (eski bırakış olayı kaybolmasın).
    pub fn set_combo(&mut self, c: Combo) {
        if self.key_down || self.active {
            self.pending = Some(c);
        } else {
            self.pending = None;
            self.combo = c;
        }
    }

    #[cfg(test)]
    pub fn combo(&self) -> Combo {
        self.combo
    }

    fn apply_pending_if_idle(&mut self) {
        if !self.key_down
            && !self.active
            && let Some(c) = self.pending.take()
        {
            self.combo = c;
        }
    }

    fn mods_match(&self, m: Mods) -> bool {
        let h = &self.combo;
        h.ctrl == m.ctrl && h.alt == m.alt && h.shift == m.shift && h.win == m.win
    }

    /// Kısayolun parçası olmayan bir değiştirici basılı mı?
    fn extra_mods(&self, m: Mods) -> bool {
        let h = &self.combo;
        (m.ctrl && !h.ctrl) || (m.alt && !h.alt) || (m.shift && !h.shift) || (m.win && !h.win)
    }

    /// `mods`: olay sırasında gerçekten basılı değiştiriciler. `busy`: oturum kayıt/işlem
    /// aşamasında mı (Esc yalnız o zaman yutulur ve iptal eder).
    pub fn process(&mut self, vk: u32, down: bool, mods: Mods, busy: bool) -> Verdict {
        self.apply_pending_if_idle();
        let v = self.process_inner(vk, down, mods, busy);
        self.apply_pending_if_idle();
        v
    }

    fn process_inner(&mut self, vk: u32, down: bool, mods: Mods, busy: bool) -> Verdict {
        let mut v = Verdict::default();

        if vk == VK_ESCAPE {
            if self.esc_swallowed {
                v.swallow = true; // tekrar ya da bırakış
                if !down {
                    self.esc_swallowed = false;
                }
            } else if down && busy && !self.extra_mods(mods) {
                // Kısayolun değiştiricileri (ör. Alt) hâlâ basılıyken de iptal eder.
                self.esc_swallowed = true;
                v.swallow = true;
                v.event = Some(HotkeyEvent::Esc);
            }
            return v;
        }

        if vk == self.combo.vk {
            if down {
                if !self.key_down {
                    // Yeni fiziksel basış: yutma kararı şimdi verilir, bırakışa kadar tutarlıdır.
                    self.key_down = true;
                    if self.mods_match(mods) {
                        self.key_swallowed = true;
                        self.active = true;
                        v.swallow = true;
                        v.event = Some(HotkeyEvent::Down);
                        self.dummy_pending = self.combo.alt || self.combo.win;
                    } else {
                        self.key_swallowed = false;
                    }
                } else if self.key_swallowed {
                    v.swallow = true; // otomatik tekrar
                }
                // Geçirilen basışın tekrarı da geçer (ör. önce Space, sonra Alt).
            } else {
                let was = self.key_swallowed;
                self.key_down = false;
                self.key_swallowed = false;
                if was {
                    v.swallow = true;
                    if self.active {
                        self.active = false;
                        v.event = Some(HotkeyEvent::Up);
                    }
                }
            }
            return v;
        }

        // Kısayolun değiştiricilerinden biri bırakıldı.
        if !down && let Some(m) = is_mod_vk(vk) {
            let part_of = match m {
                "ctrl" => self.combo.ctrl,
                "alt" => self.combo.alt,
                "shift" => self.combo.shift,
                _ => self.combo.win,
            };
            if part_of {
                if self.dummy_pending && (m == "alt" || m == "win") {
                    // Bırakışı yut; kanca dışı iş parçacığı sahte tuş + bırakışı sırayla enjekte eder.
                    self.dummy_pending = false;
                    v.swallow = true;
                    v.inject_dummy = true;
                }
                if self.active {
                    self.active = false;
                    v.event = Some(HotkeyEvent::Up);
                }
            }
        }
        v
    }
}

// ---------------------------------------------------------------------------
// Oturum durum makinesi: kısa/uzun basış (kancadaki zaman damgalarıyla).
// ---------------------------------------------------------------------------

/// Bu süre ya da daha uzun basılı tutmak "bas-konuş", daha kısası "aç/kapa" sayılır.
pub const HOLD_THRESHOLD_MS: u32 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    /// `since`: Down olayının kanca zaman damgası (ms).
    Recording { since: u32, held: bool },
    Processing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Start,
    /// Kaydı bitir ve çevir.
    Stop,
    /// Kaydı at.
    Cancel,
}

/// Bas-konuş (≥ 300 ms basılı tut) ve aç/kapa (kısa basış) kiplerini birlikte yürütür.
/// Kararlar yalnız kancadaki zaman damgalarına bağlıdır; mikrofonun açılış süresi etkilemez.
#[derive(Debug)]
pub struct Session {
    pub phase: Phase,
    /// Aç/kapa kipinde durdurmak için basılan tuşun bırakılışını yok say.
    ignore_next_up: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self { phase: Phase::Idle, ignore_next_up: false }
    }
}

impl Session {
    pub fn is_recording(&self) -> bool {
        matches!(self.phase, Phase::Recording { .. })
    }

    pub fn is_busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    pub fn on_down(&mut self, now_ms: u32) -> Action {
        match self.phase {
            Phase::Idle => {
                self.phase = Phase::Recording { since: now_ms, held: true };
                self.ignore_next_up = false;
                Action::Start
            }
            Phase::Recording { held: false, .. } => {
                // Aç/kapa kipinde ikinci basış: bitir.
                self.phase = Phase::Processing;
                self.ignore_next_up = true;
                Action::Stop
            }
            _ => Action::None,
        }
    }

    /// Uyandırma kelimesi: eller serbest (aç/kapa) kayıt başlatır; bir sonraki Alt+Space bitirir.
    pub fn start_hands_free(&mut self) -> Action {
        if self.phase == Phase::Idle {
            self.phase = Phase::Recording { since: 0, held: false };
            self.ignore_next_up = false;
            Action::Start
        } else {
            Action::None
        }
    }

    pub fn on_up(&mut self, now_ms: u32) -> Action {
        if self.ignore_next_up {
            self.ignore_next_up = false;
            return Action::None;
        }
        match self.phase {
            Phase::Recording { since, held: true } => {
                if now_ms.wrapping_sub(since) >= HOLD_THRESHOLD_MS {
                    self.phase = Phase::Processing;
                    Action::Stop
                } else {
                    self.phase = Phase::Recording { since, held: false };
                    Action::None
                }
            }
            _ => Action::None,
        }
    }

    pub fn on_esc(&mut self) -> Action {
        match self.phase {
            Phase::Recording { .. } => {
                self.phase = Phase::Idle;
                self.ignore_next_up = false;
                Action::Cancel
            }
            Phase::Processing => {
                self.phase = Phase::Idle;
                Action::Cancel
            }
            Phase::Idle => Action::None,
        }
    }

    /// Süre sınırı vb. nedenle kayıt dışarıdan durdurulur.
    pub fn force_stop(&mut self) -> Action {
        if self.is_recording() {
            self.phase = Phase::Processing;
            self.ignore_next_up = true;
            Action::Stop
        } else {
            Action::None
        }
    }

    pub fn on_finished(&mut self) {
        if self.phase == Phase::Processing {
            self.phase = Phase::Idle;
        }
    }
}

// ---------------------------------------------------------------------------
// Windows kancası
// ---------------------------------------------------------------------------
//
// Kanca geri çağrısı hızlı kalmalıdır (Windows yavaş kancayı sessizce söker): içinde kilit
// beklemesi, SendInput ya da bloklayan kanal yoktur. Eşleştirici yalnız kanca iş parçacığında
// yaşar (thread_local); diğer iş parçacıklarıyla yalnız atomikler ve sınırsız kanalın
// `try_send`'i üzerinden konuşulur. Sahte tuş enjeksiyonu ve olay aktarımı ayrı iş parçacığındadır.

#[cfg(windows)]
pub use hook::{current_seq, install, max_hook_us, resume, set_hotkey, set_recording, suspend};

#[cfg(windows)]
mod hook {
    use super::*;
    use std::cell::RefCell;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, AtomicU64};
    use std::time::Instant;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
        WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    enum Work {
        Event(TimedEvent),
        /// Sahte tuş (basış+bırakış), ardından yutulan Alt/Win bırakışı.
        DummyThenUp { vk: u32, scan: u32, extended: bool },
    }

    struct Shared {
        work: Sender<Work>,
        /// Oturum meşgul (kayıt/işleme): Esc yalnız o zaman iptal eder; nesilli.
        busy: BusyFlag,
        /// Kısayol değişikliği (paketlenmiş `Combo`, 0 = yok).
        pending: AtomicU64,
        /// Kanca geri çağrısının görülen en uzun süresi (µs).
        max_us: AtomicU32,
        /// Çalışan kanca iş parçacığı (oyun modunda sökmek için).
        thread: parking_lot::Mutex<Option<(u32, std::thread::JoinHandle<()>)>>,
    }

    static SHARED: OnceLock<Shared> = OnceLock::new();

    thread_local! {
        static MATCHER: RefCell<Option<Matcher>> = const { RefCell::new(None) };
    }

    pub fn set_hotkey(h: Hotkey) {
        if let Some(s) = SHARED.get() {
            s.pending.store(Combo::from_hotkey(&h).pack(), Ordering::SeqCst);
        }
    }

    /// Denetleyici oturum durumunu yazar. Temizleme yalnız `seq` hâlâ güncel nesilse etkilidir.
    pub fn set_recording(on: bool, seq: u32) {
        if let Some(s) = SHARED.get() {
            if on {
                s.busy.set_busy();
            } else {
                s.busy.clear_if_seq(seq);
            }
        }
    }

    /// Kancadaki güncel oturum nesli (kanca yoksa 0).
    pub fn current_seq() -> u32 {
        SHARED.get().map(|s| s.busy.seq()).unwrap_or(0)
    }

    /// Kanca geri çağrısının görülen en uzun süresi (µs).
    pub fn max_hook_us() -> u32 {
        SHARED.get().map(|s| s.max_us.load(Ordering::Relaxed)).unwrap_or(0)
    }

    fn pressed(vk: u16) -> bool {
        // SAFETY: yalnız tuş durumu okunur.
        unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
    }

    fn current_mods() -> Mods {
        Mods {
            ctrl: pressed(0x11),
            alt: pressed(0x12),
            shift: pressed(0x10),
            win: pressed(0x5B) || pressed(0x5C),
        }
    }

    /// Yalnız iş parçacığında çağrılır (kancada değil): sahte tuş, sonra yutulan bırakış.
    fn inject_dummy_then_up(vk: u32, scan: u32, extended: bool) {
        use windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_EXTENDEDKEY;
        let mk = |vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: MARKER },
            },
        };
        let ext = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
        let inputs = [
            mk(0xE8, 0, KEYBD_EVENT_FLAGS(0)),
            mk(0xE8, 0, KEYEVENTF_KEYUP),
            mk(vk as u16, scan as u16, KEYEVENTF_KEYUP | ext),
        ];
        // Alt/Win bırakışı asla kaybolmasın: tam gönderilene kadar (kısa) yeniden dene.
        let mut sent = 0usize;
        for _ in 0..5 {
            // SAFETY: geçerli INPUT dizisi.
            let n = unsafe { SendInput(&inputs[sent..], std::mem::size_of::<INPUT>() as i32) } as usize;
            sent += n;
            if sent >= inputs.len() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        log::error!("Alt/Win bırakışı enjekte edilemedi");
    }

    unsafe extern "system" fn proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0
            && let Some(s) = SHARED.get()
        {
            let started = Instant::now();
            // SAFETY: HC_ACTION için lparam geçerli bir KBDLLHOOKSTRUCT'a işaret eder.
            let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            if info.dwExtraInfo != MARKER {
                let msg = wparam.0 as u32;
                let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                let up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
                if down || up {
                    let verdict = MATCHER.with(|cell| {
                        let mut b = cell.borrow_mut();
                        let m = b.as_mut()?;
                        let p = s.pending.swap(0, Ordering::SeqCst);
                        if let Some(c) = Combo::unpack(p) {
                            m.set_combo(c);
                        }
                        Some(m.process(info.vkCode, down, current_mods(), s.busy.is_busy()))
                    });
                    if let Some(verdict) = verdict {
                        let mut swallow = verdict.swallow;
                        if verdict.inject_dummy
                            && s.work
                                .try_send(Work::DummyThenUp {
                                    vk: info.vkCode,
                                    scan: info.scanCode,
                                    extended: info.flags.0 & 1 != 0,
                                })
                                .is_err()
                        {
                            swallow = false; // yeniden enjekte edilemiyorsa bırakışı yutma
                        }
                        if let Some(ev) = verdict.event {
                            // Esc, denetleyici Down'ı işlemeden önce de iptal edebilsin (nesilli bayrak).
                            let seq = if ev == HotkeyEvent::Down { s.busy.on_down() } else { s.busy.seq() };
                            let _ = s.work.try_send(Work::Event(TimedEvent { ev, ms: info.time, seq }));
                        }
                        if swallow {
                            let us = started.elapsed().as_micros().min(u32::MAX as u128) as u32;
                            s.max_us.fetch_max(us, Ordering::Relaxed);
                            return LRESULT(1);
                        }
                    }
                }
            }
            let us = started.elapsed().as_micros().min(u32::MAX as u128) as u32;
            s.max_us.fetch_max(us, Ordering::Relaxed);
        }
        // SAFETY: standart zincirleme.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    /// Kancayı kendi iş parçacığında (mesaj döngüsüyle) kurar; olaylar `tx`'e aktarılır.
    pub fn install(hotkey: Hotkey, tx: Sender<TimedEvent>) -> anyhow::Result<()> {
        let (work_tx, work_rx) = crossbeam_channel::unbounded::<Work>();
        let shared = Shared {
            work: work_tx,
            busy: BusyFlag::new(),
            pending: AtomicU64::new(0),
            max_us: AtomicU32::new(0),
            thread: parking_lot::Mutex::new(None),
        };
        if SHARED.set(shared).is_err() {
            anyhow::bail!("kanca zaten kurulu");
        }
        // Ağır iş (sahte tuş, olay aktarımı) kancadan ayrı iş parçacığında.
        std::thread::Builder::new().name("kanca-is".into()).spawn(move || {
            let mut logged_max = 0u32;
            while let Ok(w) = work_rx.recv() {
                match w {
                    Work::DummyThenUp { vk, scan, extended } => inject_dummy_then_up(vk, scan, extended),
                    Work::Event(e) => {
                        let _ = tx.send(e);
                        let m = max_hook_us();
                        if m > logged_max.saturating_mul(2).max(500) {
                            logged_max = m;
                            log::info!("kanca geri çağrısı en uzun: {m} µs");
                        }
                    }
                }
            }
        })?;
        start_hook(hotkey)
    }

    /// Kanca iş parçacığını (mesaj döngüsüyle) başlatır.
    fn start_hook(hotkey: Hotkey) -> anyhow::Result<()> {
        let Some(shared) = SHARED.get() else { anyhow::bail!("kanca başlatılmadı") };
        if shared.thread.lock().is_some() {
            return Ok(());
        }
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<u32, String>>(1);
        let join = std::thread::Builder::new().name("kanca".into()).spawn(move || {
            MATCHER.with(|m| *m.borrow_mut() = Some(Matcher::new(hotkey)));
            // SAFETY: kanca bu iş parçacığında kalır ve aşağıdaki döngü mesajları işler.
            let hook: Result<HHOOK, _> = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), None, 0) };
            match hook {
                Ok(hk) => {
                    // SAFETY: yalnız kendi iş parçacığı kimliği.
                    let tid = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
                    let _ = ready_tx.send(Ok(tid));
                    let mut msg = MSG::default();
                    // SAFETY: standart mesaj döngüsü; WM_QUIT gelince çıkılır ve kanca sökülür.
                    unsafe {
                        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        let _ = UnhookWindowsHookEx(hk);
                    }
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                }
            }
        })?;
        let tid = ready_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("kanca iş parçacığı başlamadı"))?
            .map_err(|e| anyhow::anyhow!("kanca kurulamadı: {e}"))?;
        *shared.thread.lock() = Some((tid, join));
        Ok(())
    }

    /// Kancayı söker (oyun modu): oyun girdisine/hile korumalarına dokunulmaz.
    pub fn suspend() {
        let Some(shared) = SHARED.get() else { return };
        let t = shared.thread.lock().take();
        if let Some((tid, join)) = t {
            // SAFETY: kanca iş parçacığına WM_QUIT gönderilir.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            let _ = join.join();
            shared.busy.clear_if_seq(shared.busy.seq());
        }
    }

    /// Kancayı yeniden kurar.
    pub fn resume(hotkey: Hotkey) -> anyhow::Result<()> {
        start_hook(hotkey)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALT: Mods = Mods { ctrl: false, alt: true, shift: false, win: false };
    const NONE: Mods = Mods { ctrl: false, alt: false, shift: false, win: false };

    fn m() -> Matcher {
        Matcher::new(Hotkey::default())
    }

    #[test]
    fn alt_space_yutulur_ve_olay_uretir() {
        let mut k = m();
        let d = k.process(0x20, true, ALT, false);
        assert!(d.swallow && !d.inject_dummy);
        assert_eq!(d.event, Some(HotkeyEvent::Down));
        // tekrar
        let r = k.process(0x20, true, ALT, false);
        assert!(r.swallow && r.event.is_none());
        let u = k.process(0x20, false, ALT, false);
        assert!(u.swallow);
        assert_eq!(u.event, Some(HotkeyEvent::Up));
    }

    #[test]
    fn eller_serbest_kayit_alt_space_ile_biter() {
        let mut s = Session::default();
        assert_eq!(s.start_hands_free(), Action::Start);
        assert_eq!(s.start_hands_free(), Action::None); // zaten meşgul
        assert_eq!(s.on_down(5000), Action::Stop);
        assert_eq!(s.on_up(5050), Action::None);
        s.on_finished();
        assert!(!s.is_busy());
        // Esc iptal eder
        assert_eq!(s.start_hands_free(), Action::Start);
        assert_eq!(s.on_esc(), Action::Cancel);
        assert!(!s.is_busy());
        // süre/sessizlik bitişi
        assert_eq!(s.start_hands_free(), Action::Start);
        assert_eq!(s.force_stop(), Action::Stop);
    }

    #[test]
    fn yalniz_space_gecer() {
        let mut k = m();
        let d = k.process(0x20, true, NONE, false);
        assert!(!d.swallow && d.event.is_none());
        let u = k.process(0x20, false, NONE, false);
        assert!(!u.swallow);
    }

    #[test]
    fn alt_once_birakilirsa_up_gelir_tus_birakisi_yutulur() {
        let mut k = m();
        k.process(0x20, true, ALT, false);
        let a = k.process(0xA4, false, NONE, false);
        // Alt bırakışı yutulur ve sahte tuş + bırakış birlikte enjekte edilir (menü açılmasın).
        assert!(a.swallow && a.inject_dummy);
        assert_eq!(a.event, Some(HotkeyEvent::Up));
        let u = k.process(0x20, false, NONE, false);
        assert!(u.swallow);
        assert!(u.event.is_none());
    }

    #[test]
    fn esc_yalniz_kayitta_yutulur() {
        let mut k = m();
        let e = k.process(VK_ESCAPE, true, NONE, false);
        assert!(!e.swallow && e.event.is_none());
        let e = k.process(VK_ESCAPE, true, NONE, true);
        assert!(e.swallow);
        assert_eq!(e.event, Some(HotkeyEvent::Esc));
        let e = k.process(VK_ESCAPE, false, NONE, false);
        assert!(e.swallow);
        let e = k.process(VK_ESCAPE, false, NONE, false);
        assert!(!e.swallow);
    }

    #[test]
    fn baska_tus_etkilenmez() {
        let mut k = m();
        let d = k.process(0x41, true, ALT, true);
        assert!(!d.swallow && d.event.is_none());
    }

    #[test]
    fn ozel_kisayol_ctrl_shift_f9() {
        let mut k = Matcher::new(Hotkey { ctrl: true, alt: false, shift: true, win: false, key: "F9".into() });
        let mods = Mods { ctrl: true, alt: false, shift: true, win: false };
        assert!(!k.process(0x78, true, ALT, false).swallow);
        assert!(!k.process(0x78, false, ALT, false).swallow); // gerçek bırakış, sonra yeni basış
        let d = k.process(0x78, true, mods, false);
        assert!(d.swallow && !d.inject_dummy);
    }

    #[test]
    fn uzun_basis_birakinca_biter() {
        let mut s = Session::default();
        assert_eq!(s.on_down(1000), Action::Start);
        assert_eq!(s.on_up(1450), Action::Stop);
        assert_eq!(s.phase, Phase::Processing);
        s.on_finished();
        assert_eq!(s.phase, Phase::Idle);
    }

    #[test]
    fn kisa_basis_acik_kalir_ikinci_basista_biter() {
        let mut s = Session::default();
        assert_eq!(s.on_down(1000), Action::Start);
        assert_eq!(s.on_up(1120), Action::None);
        assert!(s.is_recording());
        assert_eq!(s.on_down(6000), Action::Stop);
        // ikinci basışın bırakılışı yok sayılır
        assert_eq!(s.on_up(6100), Action::None);
        s.on_finished();
        assert_eq!(s.on_down(9000), Action::Start);
    }

    #[test]
    fn tam_esik_uzun_sayilir() {
        let mut s = Session::default();
        s.on_down(5000);
        assert_eq!(s.on_up(5000 + HOLD_THRESHOLD_MS), Action::Stop);
        let mut s = Session::default();
        s.on_down(5000);
        assert_eq!(s.on_up(5000 + HOLD_THRESHOLD_MS - 1), Action::None);
    }

    #[test]
    fn karar_kanca_damgalarina_baglidir_isleme_gecikmesine_degil() {
        // Fiziksel basış 100 ms sürdü; denetleyici olayları 400 ms geç işlese de (mikrofon açılışı)
        // damgalar kullanıldığından kısa basış sayılır.
        let mut s = Session::default();
        assert_eq!(s.on_down(10_000), Action::Start);
        // (denetleyici burada 400 ms mikrofon açıyormuş gibi bekler; saat okunmaz)
        assert_eq!(s.on_up(10_100), Action::None);
        assert!(matches!(s.phase, Phase::Recording { held: false, .. }));
    }

    #[test]
    fn zaman_damgasi_tasmasi_dogru_hesaplanir() {
        let mut s = Session::default();
        s.on_down(u32::MAX - 50);
        assert_eq!(s.on_up(100), Action::None); // 151 ms: kısa
        let mut s = Session::default();
        s.on_down(u32::MAX - 50);
        assert_eq!(s.on_up(400), Action::Stop); // 451 ms: uzun
    }

    #[test]
    fn esc_kaydi_iptal_eder() {
        let mut s = Session::default();
        s.on_down(0);
        s.on_up(100);
        assert_eq!(s.on_esc(), Action::Cancel);
        assert_eq!(s.phase, Phase::Idle);
        assert_eq!(s.on_esc(), Action::None);
    }

    #[test]
    fn esc_basili_tutarken_iptal_sonrasi_up_zararsiz() {
        let mut s = Session::default();
        s.on_down(0);
        assert_eq!(s.on_esc(), Action::Cancel);
        assert_eq!(s.on_up(1000), Action::None);
        assert_eq!(s.phase, Phase::Idle);
    }

    #[test]
    fn islem_sirasinda_basis_yok_sayilir() {
        let mut s = Session::default();
        s.on_down(0);
        s.on_up(1000);
        assert_eq!(s.on_down(2000), Action::None);
    }

    #[test]
    fn zorla_durdurma() {
        let mut s = Session::default();
        s.on_down(0);
        assert_eq!(s.force_stop(), Action::Stop);
        assert_eq!(s.force_stop(), Action::None);
    }

    #[test]
    fn once_space_sonra_alt_tekrari_yakalamaz() {
        // Space (Alt'sız) uygulamaya geçti; sonra Alt basılıp Space otomatik tekrarı gelirse
        // basışın kararı değişmez: geçer, olay yok, bırakış da geçer.
        let mut k = m();
        let d = k.process(0x20, true, NONE, false);
        assert!(!d.swallow && d.event.is_none());
        let r = k.process(0x20, true, ALT, false);
        assert!(!r.swallow && r.event.is_none() && !r.inject_dummy);
        let u = k.process(0x20, false, ALT, false);
        assert!(!u.swallow && u.event.is_none());
        // sonraki gerçek basış normal çalışır
        let d = k.process(0x20, true, ALT, false);
        assert!(d.swallow);
        assert_eq!(d.event, Some(HotkeyEvent::Down));
    }

    #[test]
    fn yutulan_basisin_birakisi_modifiyer_degisse_de_yutulur() {
        let mut k = m();
        k.process(0x20, true, ALT, false);
        // Alt, Space'ten önce bırakıldı: Up gelir, Space bırakışı yine yutulur.
        let a = k.process(0xA4, false, NONE, false);
        assert_eq!(a.event, Some(HotkeyEvent::Up));
        let u = k.process(0x20, false, NONE, false);
        assert!(u.swallow && u.event.is_none());
    }

    #[test]
    fn kisayol_degisikligi_basis_bitene_kadar_ertelenir() {
        let mut k = m();
        k.process(0x20, true, ALT, false);
        k.set_hotkey(Hotkey { ctrl: true, alt: false, shift: true, win: false, key: "F9".into() });
        // basış sürerken eski kısayol geçerli: bırakış Up üretir
        let u = k.process(0x20, false, ALT, false);
        assert!(u.swallow);
        assert_eq!(u.event, Some(HotkeyEvent::Up));
        // şimdi yenisi geçerli
        let mods = Mods { ctrl: true, alt: false, shift: true, win: false };
        let d = k.process(0x78, true, mods, false);
        assert!(d.swallow);
        assert_eq!(d.event, Some(HotkeyEvent::Down));
        // eski kısayol artık tetiklemez
        let mut k2 = m();
        k2.set_hotkey(Hotkey { ctrl: true, alt: false, shift: true, win: false, key: "F9".into() });
        assert!(!k2.process(0x20, true, ALT, false).swallow);
    }

    #[test]
    fn esc_kisayolun_alti_basiliyken_de_iptal_eder() {
        let mut k = m();
        k.process(0x20, true, ALT, false);
        // Alt hâlâ basılı + kayıt aktif: Esc iptal eder ve yutulur (Alt+Esc geçiş yapmaz)
        let e = k.process(VK_ESCAPE, true, ALT, true);
        assert!(e.swallow);
        assert_eq!(e.event, Some(HotkeyEvent::Esc));
        // otomatik tekrar yeni olay üretmez
        let r = k.process(VK_ESCAPE, true, ALT, true);
        assert!(r.swallow && r.event.is_none());
        // Ctrl gibi kısayol dışı değiştirici varsa dokunma
        let mut k = m();
        let c = Mods { ctrl: true, ..NONE };
        let e = k.process(VK_ESCAPE, true, c, true);
        assert!(!e.swallow && e.event.is_none());
    }

    #[test]
    fn alt_birakisi_yalniz_bir_kez_yutulur_ve_ctrl_kisayolunda_hic() {
        let mut k = m();
        k.process(0x20, true, ALT, false);
        assert!(k.process(0xA4, false, NONE, false).inject_dummy);
        // aynı basışta ikinci Alt bırakışı (ör. sağ Alt) yeniden yutulmaz
        assert!(!k.process(0xA5, false, NONE, false).swallow);
        // Alt'sız kısayolda hiç yutma yok
        let mut c = Matcher::new(Hotkey { ctrl: true, alt: false, shift: false, win: false, key: "F9".into() });
        c.process(0x78, true, Mods { ctrl: true, ..NONE }, false);
        let u = c.process(0xA2, false, NONE, false);
        assert!(!u.swallow && !u.inject_dummy);
        assert_eq!(u.event, Some(HotkeyEvent::Up));
    }

    #[test]
    fn busy_bayragi_yeni_oturumu_eski_temizlemeyle_silmez() {
        let b = BusyFlag::new();
        let s1 = b.on_down();
        assert!(b.is_busy());
        assert!(b.clear_if_seq(s1)); // oturum 1 normal biter
        assert!(!b.is_busy());
        let s1_stale = s1;
        let s2 = b.on_down(); // yeni Down, denetleyici henüz işlemedi
        assert_ne!(s1_stale, s2);
        assert!(!b.clear_if_seq(s1_stale)); // eski oturumun bitişi yeni bayrağı silemez
        assert!(b.is_busy());
        assert!(b.clear_if_seq(s2));
        assert!(!b.is_busy());
        b.set_busy();
        assert!(b.is_busy());
    }

    #[test]
    fn kombinasyon_paketleme_gidis_donus() {
        let c = Combo { ctrl: true, alt: false, shift: true, win: true, vk: 0x78 };
        assert_eq!(Combo::unpack(c.pack()), Some(c));
        assert_eq!(Combo::unpack(0), None);
    }
}
