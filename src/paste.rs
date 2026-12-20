//! Metni odaktaki pencereye yazar: pano + Ctrl+V (gerekirse doğrudan Unicode girişi).
//!
//! Önceki pano ham Win32 ile (bütün biçimler, HGLOBAL verisi) saklanır ve bir `Drop`
//! koruyucusuyla geri konur; dikte metni pano geçmişine/buluta düşmesin diye üç dışlama
//! işaretiyle yazılır. Panonun sıra numarası değişmişse (kullanıcı ya da parola yöneticisi
//! panoyu değiştirmiş/temizlemiş) geri yükleme yapılmaz.

use std::time::{Duration, Instant};
use windows::Win32::Foundation::{GetLastError, GlobalFree, HANDLE, HGLOBAL, HWND, SetLastError, WIN32_ERROR};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber,
    OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetMessageW, GetWindowThreadProcessId,
    HWND_MESSAGE, MSG, PostThreadMessageW, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WS_POPUP,
};
use windows::core::w;

const MARKER: usize = crate::hotkey::MARKER;

/// Ctrl+V gönderildikten sonra eski panoyu geri koymadan önce beklenecek süre.
pub const RESTORE_DELAY: Duration = Duration::from_millis(350);
/// Değiştiriciler (Alt/Ctrl/Shift/Win) bu süre içinde bırakılmazsa Ctrl+V gönderilmez.
pub const MODIFIER_WAIT: Duration = Duration::from_millis(2500);
/// Pano yedeğinin üst sınırı; aşılırsa pano bozulmasın diye doğrudan yazılır.
const MAX_SNAPSHOT_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug)]
pub enum PasteError {
    /// Hedef pencere/odak değişti; metin yazılmadı.
    WindowChanged,
    /// Değiştirici tuşlar zaman aşımına kadar bırakılmadı; metin yazılmadı.
    ModifiersHeld,
    /// Metin yazıldı ama önceki pano geri konamadı.
    RestoreFailed,
    /// Pano, bizim yazımımızdan önce/sırasında başka uygulamaca değişti; metin yazılmadı, pano ezilmemeli.
    ClipboardChanged,
    Other(String),
}

impl PasteError {
    /// Katmanda gösterilecek kısa Türkçe uyarı.
    pub fn notice(&self) -> &'static str {
        match self {
            PasteError::WindowChanged => "Pencere değişti, metin yazılmadı",
            PasteError::ModifiersHeld => "Tuşlar bırakılmadı, metin yazılmadı",
            PasteError::RestoreFailed => "Pano geri konamadı",
            PasteError::ClipboardChanged => "Pano başka uygulamaca değişti, metin yazılmadı",
            PasteError::Other(_) => "Metin yazılamadı",
        }
    }
}

impl std::fmt::Display for PasteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PasteError::WindowChanged => write!(f, "hedef pencere değişti"),
            PasteError::ModifiersHeld => write!(f, "değiştirici tuşlar bırakılmadı"),
            PasteError::RestoreFailed => write!(f, "önceki pano geri konamadı"),
            PasteError::ClipboardChanged => write!(f, "pano yazım sırasında değişti"),
            PasteError::Other(m) => write!(f, "{m}"),
        }
    }
}

/// Yazılacak hedef: önde olan pencere, süreci ve o pencerenin odaktaki denetimi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub foreground: isize,
    pub pid: u32,
    pub focus: isize,
}

pub fn capture_target() -> Target {
    // SAFETY: yalnız okuma amaçlı sorgular.
    unsafe {
        let fg = GetForegroundWindow();
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(fg, Some(&mut pid));
        let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let focus = if tid != 0 && GetGUIThreadInfo(tid, &mut info).is_ok() { info.hwndFocus } else { HWND::default() };
        Target { foreground: fg.0 as isize, pid, focus: focus.0 as isize }
    }
}

// ---------------------------------------------------------------------------
// Saf mantık (birim testli)
// ---------------------------------------------------------------------------

/// Geri yüklemeye izin var mı? Yalnız pano, bizim yazdığımızdan beri değişmediyse.
pub fn should_restore(ours: u32, now: u32) -> bool {
    ours != 0 && ours == now
}

const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_DIB: u32 = 8;
const CF_PALETTE: u32 = 9;
const CF_ENHMETAFILE: u32 = 14;
const CF_DIBV5: u32 = 17;
const CF_OWNERDISPLAY: u32 = 0x80;
const CF_DSPBITMAP: u32 = 0x82;
const CF_DSPMETAFILEPICT: u32 = 0x83;
const CF_DSPENHMETAFILE: u32 = 0x8E;
const CF_UNICODETEXT: u32 = 13;

/// Teslim yolu: pano (yedekle → yaz → geri koy) ya da panoya hiç dokunmadan Unicode girişi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    Clipboard,
    Unicode,
}

/// Panodaki biçimlerden yol seçer. Kopyalanamayan her biçim (GDI tutamaklı, owner-display,
/// özel CF_PRIVATE*/CF_GDIOBJ* aralığı) varsa panoya hiç girilmez. CF_BITMAP/CF_PALETTE, CF_DIB/
/// CF_DIBV5'ten sistemce türetilir; DIB varsa onlar atlanıp DIB kopyalanır.
pub fn choose_path(formats: &[u32]) -> Path {
    let has_dib = formats.iter().any(|&f| f == CF_DIB || f == CF_DIBV5);
    for &f in formats {
        match f {
            CF_BITMAP | CF_PALETTE => {
                if !has_dib {
                    return Path::Unicode;
                }
            }
            CF_METAFILEPICT | CF_ENHMETAFILE | CF_OWNERDISPLAY | CF_DSPBITMAP | CF_DSPMETAFILEPICT | CF_DSPENHMETAFILE => {
                return Path::Unicode;
            }
            0x0200..=0x03FF => return Path::Unicode, // CF_PRIVATEFIRST..LAST ve CF_GDIOBJFIRST..LAST
            _ => {}
        }
    }
    Path::Clipboard
}

/// `choose_path` Clipboard dediyse hangi biçimler kopyalanmaz (türetilmiş GDI biçimleri).
fn derived_format(f: u32) -> bool {
    f == CF_BITMAP || f == CF_PALETTE
}

// ---------------------------------------------------------------------------
// Pano sahibi: uygulamaya ait gizli pencere
// ---------------------------------------------------------------------------

/// Message-only gizli pencere (kendi iş parçacığında ileti döngüsüyle): pano sahibi olarak
/// kullanılır; WM_DESTROYCLIPBOARD gibi gönderilen iletiler işlenir, başka uygulamalar bloklanmaz.
pub struct ClipOwner {
    hwnd: isize,
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

const WM_OWNER_QUIT: u32 = WM_APP + 9;

impl ClipOwner {
    pub fn new() -> Option<ClipOwner> {
        let (tx, rx) = crossbeam_channel::bounded::<Option<(isize, u32)>>(1);
        let join = std::thread::Builder::new()
            .name("pano-sahibi".into())
            .spawn(move || {
                // SAFETY: standart pencere oluşturma ve ileti döngüsü; pencere bu iş parçacığında yıkılır.
                unsafe {
                    let hwnd = CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        w!("STATIC"),
                        w!("FisiltiPanoSahibi"),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        Some(HWND_MESSAGE),
                        None,
                        None,
                        None,
                    );
                    let Ok(hwnd) = hwnd else {
                        let _ = tx.send(None);
                        return;
                    };
                    let tid = windows::Win32::System::Threading::GetCurrentThreadId();
                    let _ = tx.send(Some((hwnd.0 as isize, tid)));
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        if msg.message == WM_OWNER_QUIT {
                            break;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = DestroyWindow(hwnd);
                }
            })
            .ok()?;
        match rx.recv() {
            Ok(Some((hwnd, thread_id))) => Some(ClipOwner { hwnd, thread_id, join: Some(join) }),
            _ => None,
        }
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }
}

impl Drop for ClipOwner {
    fn drop(&mut self) {
        // SAFETY: yalnız iş parçacığına kapanış iletisi.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_OWNER_QUIT, Default::default(), Default::default());
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Ham pano
// ---------------------------------------------------------------------------

struct Clip;

impl Clip {
    /// Panoyu `owner` ile açar (başkası tutuyorsa kısa aralıklarla yeniden dener).
    fn open(owner: HWND) -> Option<Clip> {
        for _ in 0..40 {
            // SAFETY: Drop'ta kapatılır.
            if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
                return Some(Clip);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        // SAFETY: bu iş parçacığı panoyu açmıştı.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct Snapshot {
    formats: Vec<(u32, Vec<u8>)>,
}

/// Yedek alınamadıysa neden: çağıran Unicode yoluna geçer.
#[derive(Debug)]
enum Unsupported {
    Format,
    Read,
}

/// Panodaki bütün biçim kimlikleri; sayım hatası (normal bitişten ayrı) `None`.
fn list_formats(_c: &Clip) -> Option<Vec<u32>> {
    let mut v = Vec::new();
    let mut fmt = 0u32;
    // SAFETY: pano açık; hata kodu normal bitişten ayırt edilir.
    unsafe {
        SetLastError(WIN32_ERROR(0));
        loop {
            fmt = EnumClipboardFormats(fmt);
            if fmt == 0 {
                break;
            }
            v.push(fmt);
            if v.len() > 4096 {
                return None;
            }
        }
        if GetLastError() != WIN32_ERROR(0) {
            return None;
        }
    }
    Some(v)
}

fn take_snapshot(c: &Clip) -> Result<Snapshot, Unsupported> {
    let all = list_formats(c).ok_or(Unsupported::Read)?;
    if choose_path(&all) == Path::Unicode {
        return Err(Unsupported::Format);
    }
    let mut formats = Vec::new();
    let mut total = 0usize;
    for &fmt in &all {
        if derived_format(fmt) {
            continue;
        }
        // SAFETY: pano açık; tutamak HGLOBAL'dır (kopyalanamayan biçimler yukarıda elendi).
        let h = match unsafe { GetClipboardData(fmt) } {
            Ok(h) if !h.is_invalid() => h,
            _ => return Err(Unsupported::Read),
        };
        let hg = HGLOBAL(h.0);
        // SAFETY: HGLOBAL; boyut kopyalamadan ÖNCE sınırlanır.
        let data = unsafe {
            let size = GlobalSize(hg);
            if size == 0 && fmt != CF_UNICODETEXT {
                Vec::new()
            } else {
                if total.saturating_add(size) > MAX_SNAPSHOT_BYTES {
                    return Err(Unsupported::Read);
                }
                let p = GlobalLock(hg) as *const u8;
                if p.is_null() {
                    return Err(Unsupported::Read);
                }
                let v = std::slice::from_raw_parts(p, size).to_vec();
                let _ = GlobalUnlock(hg);
                v
            }
        };
        total += data.len();
        formats.push((fmt, data));
    }
    Ok(Snapshot { formats })
}

/// HGLOBAL tahsis edip doldurur.
fn alloc_global(data: &[u8]) -> Option<HGLOBAL> {
    // SAFETY: tahsis, kilit, kopya; hata durumunda serbest bırakılır.
    unsafe {
        let hg = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)).ok()?;
        let p = GlobalLock(hg) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(hg));
            return None;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        let _ = GlobalUnlock(hg);
        Some(hg)
    }
}

/// Panoya verir. Başarıda sahiplik panoya geçer; başarısızlıkta serbest bırakılır.
fn give(fmt: u32, hg: HGLOBAL) -> bool {
    // SAFETY: pano açık ve boşaltılmış; hg geçerli HGLOBAL.
    unsafe {
        if SetClipboardData(fmt, Some(HANDLE(hg.0))).is_err() {
            let _ = GlobalFree(Some(hg));
            return false;
        }
    }
    true
}

fn free_all(v: &mut Vec<(u32, HGLOBAL)>) {
    for (_, h) in v.drain(..) {
        // SAFETY: panoya verilmemiş tahsis.
        unsafe {
            let _ = GlobalFree(Some(h));
        }
    }
}

/// `items`'i (önceden tahsis edilmiş) panoya yazar; pano açık ve boş olmalı. Hepsi başarılıysa true.
fn give_all(mut items: Vec<(u32, HGLOBAL)>) -> bool {
    let mut ok = true;
    for (fmt, hg) in items.drain(..) {
        if ok {
            ok = give(fmt, hg);
            if !ok {
                log::warn!("pano biçimi {fmt} yazılamadı");
            }
        } else {
            // SAFETY: panoya verilmemiş tahsis.
            unsafe {
                let _ = GlobalFree(Some(hg));
            }
        }
    }
    ok
}

/// Açık panoyu yedekten kurar (tahsisler EmptyClipboard'dan önce). Pano açık olmalı.
fn restore_locked(snap: &Snapshot) -> bool {
    let mut items: Vec<(u32, HGLOBAL)> = Vec::with_capacity(snap.formats.len());
    let mut alloc_ok = true;
    for (fmt, data) in &snap.formats {
        match alloc_global(data) {
            Some(h) => items.push((*fmt, h)),
            None => {
                alloc_ok = false;
                break;
            }
        }
    }
    if !alloc_ok {
        free_all(&mut items);
        // Yedek kurulamadı: en azından dikte metni panoda kalmasın.
        // SAFETY: pano açık.
        unsafe {
            let _ = EmptyClipboard();
        }
        return false;
    }
    // SAFETY: pano açık.
    if unsafe { EmptyClipboard() }.is_err() {
        free_all(&mut items);
        return false;
    }
    give_all(items)
}

fn text_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16().chain(std::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect()
}

/// Tek kilit oturumunda: yedekle → (tahsisler) → boşalt → geçici metni + üç gizlilik işaretini yaz.
/// Herhangi bir adım başarısızsa pano yedekten kurulur ve `Err` döner. (Sıra numarası, Windows
/// CloseClipboard'da da arttığı için kilit KAPANDIKTAN sonra kaydedilir; sahiplik de doğrulanır.)
fn stage_text(owner: HWND, text: &str) -> Result<Snapshot, Unsupported> {
    let clip = Clip::open(owner).ok_or(Unsupported::Read)?;
    let snap = take_snapshot(&clip)?;
    // SAFETY: NUL sonlu sabit dizgeler.
    let marker_ids = unsafe {
        [
            RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
            RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
            RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")),
        ]
    };
    if marker_ids.contains(&0) {
        return Err(Unsupported::Read);
    }
    // Bütün tahsisler EmptyClipboard'dan ÖNCE.
    let mut items: Vec<(u32, HGLOBAL)> = Vec::with_capacity(4);
    let mut ok = true;
    match alloc_global(&text_bytes(text)) {
        Some(h) => items.push((CF_UNICODETEXT, h)),
        None => ok = false,
    }
    for id in marker_ids {
        match alloc_global(&0u32.to_le_bytes()) {
            Some(h) => items.push((id, h)),
            None => ok = false,
        }
    }
    if !ok {
        free_all(&mut items);
        return Err(Unsupported::Read);
    }
    // SAFETY: pano açık.
    if unsafe { EmptyClipboard() }.is_err() {
        free_all(&mut items);
        return Err(Unsupported::Read);
    }
    if !give_all(items) {
        // Yazım ya da gizlilik işareti başarısız: hassas metin korumasız kalmasın, yedeği kur.
        restore_locked(&snap);
        return Err(Unsupported::Read);
    }
    Ok(snap)
}

#[derive(Debug, PartialEq, Eq)]
enum Restored {
    Done,
    /// Pano başkasınca değişmişti: dokunulmadı.
    Skipped,
    Failed,
}

/// Aynı kilit altında: sıra numarası hâlâ bizimkiyse yedeği geri kurar.
fn restore_if_ours(owner: HWND, snap: &Snapshot, ours_seq: u32) -> Restored {
    let Some(_clip) = Clip::open(owner) else { return Restored::Failed };
    // SAFETY: yalnız sayaç okunur.
    let now = unsafe { GetClipboardSequenceNumber() };
    if !should_restore(ours_seq, now) {
        log::info!("pano başkası tarafından değiştirilmiş; geri yüklenmedi");
        return Restored::Skipped;
    }
    if restore_locked(snap) { Restored::Done } else { Restored::Failed }
}

/// Geri yükleme koruyucusu: her çıkış yolunda (erken dönüş, hata, panik) çalışır.
struct RestoreGuard {
    owner: HWND,
    snap: Option<Snapshot>,
    ours_seq: u32,
    /// Ctrl+V gönderildiyse zaman; yoksa gecikmeye gerek yok.
    sent_at: Option<Instant>,
}

impl RestoreGuard {
    fn finish(&mut self) -> Restored {
        let Some(snap) = self.snap.take() else { return Restored::Done };
        if let Some(t) = self.sent_at {
            let wait = RESTORE_DELAY.saturating_sub(t.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
        restore_if_ours(self.owner, &snap, self.ours_seq)
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        if self.finish() == Restored::Failed {
            log::warn!("pano geri yüklenemedi");
        }
    }
}

// ---------------------------------------------------------------------------
// Tuş girişi
// ---------------------------------------------------------------------------

fn pressed(vk: u16) -> bool {
    // SAFETY: yalnız tuş durumu okunur.
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn modifiers_down() -> bool {
    [0x12u16, 0x11, 0x10, 0x5B, 0x5C].iter().any(|&v| pressed(v))
}

fn key(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: MARKER,
            },
        },
    }
}

fn send_n(inputs: &[INPUT]) -> usize {
    // SAFETY: geçerli INPUT dizisi.
    unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) as usize }
}

fn send(inputs: &[INPUT]) -> Result<(), PasteError> {
    let n = send_n(inputs);
    if n != inputs.len() {
        return Err(PasteError::Other(format!("SendInput yalnız {n}/{} olay gönderebildi", inputs.len())));
    }
    Ok(())
}

/// Ctrl+V. Başarısızlıkta (kısmi dahil) basılı kalmış olabilecek V/Ctrl bırakışları gönderilir
/// ve sonuçları denetlenir (yeniden denenir).
fn send_ctrl_v() -> Result<(), PasteError> {
    let r = send(&[key(0x11, false), key(0x56, false), key(0x56, true), key(0x11, true)]);
    if r.is_err() {
        let up = [key(0x56, true), key(0x11, true)];
        let mut released = false;
        for _ in 0..3 {
            if send_n(&up) == up.len() {
                released = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if !released {
            log::error!("sentetik Ctrl/V bırakışı gönderilemedi; tuş basılı kalmış olabilir");
        }
    }
    r
}

/// Metni doğrudan Unicode olarak yazar (panoya dokunmaz). Her parçadan önce hedef doğrulanır.
fn type_unicode(text: &str, target: Option<Target>) -> Result<(), PasteError> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut i = 0;
    while i < units.len() {
        let mut end = (i + 100).min(units.len());
        // Vekil çiftini bölme.
        if end < units.len() && (0xD800..0xDC00).contains(&units[end - 1]) {
            end += 1;
        }
        let mut inputs = Vec::with_capacity((end - i) * 2);
        for &u in &units[i..end] {
            for up in [false, true] {
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: u,
                            dwFlags: KEYEVENTF_UNICODE | if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                            time: 0,
                            dwExtraInfo: MARKER,
                        },
                    },
                });
            }
        }
        // Hedef (sıkı kipte başlık + güvenilir sahip dahil) tek SendInput grubundan hemen önce doğrulanır.
        if guard_failed(target) {
            log::info!("hedef değişti (Unicode, parça {i})");
            return Err(PasteError::WindowChanged);
        }
        send(&inputs)?;
        i = end;
    }
    Ok(())
}

thread_local! {
    /// Sıkı kip: şu anki ön pencerenin başlığı tam "Ultron" ve sahibi güvenilen terminal olmalı (Hey Ultron yolu).
    static STRICT_ULTRON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Gönderimden hemen önceki hedef denetimi başarısız mı? (HWND/PID/odak eşitliği + sıkı kipte tam kimlik.)
fn guard_failed(target: Option<Target>) -> bool {
    if let Some(t) = target {
        let now = capture_target();
        if now != t {
            log::info!("hedef değişti: önce {t:?}, şimdi {now:?}");
            return true;
        }
    }
    if STRICT_ULTRON.with(|s| s.get()) && !crate::ultron::foreground_is_ultron() {
        log::info!("ön pencere artık doğrulanmış Ultron penceresi değil");
        return true;
    }
    false
}

/// Alt/Ctrl/Shift/Win bırakılana kadar (en çok `max`) bekler; bırakıldıysa true.
pub fn wait_modifiers_released(max: Duration) -> bool {
    let t = Instant::now();
    while modifiers_down() {
        if t.elapsed() >= max {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// `text`'i hedef pencereye yazar. Hedef değiştiyse ya da değiştiriciler bırakılmadıysa hiçbir şey
/// yazılmaz (metin panoda da bırakılmaz). Pano yolunda önceki pano bütün biçimleriyle geri konur;
/// kopyalanamayan biçim varsa ya da pano yedeklenemezse panoya dokunmadan Unicode girişi kullanılır.
/// Yapıştırma başarılı olduktan sonra Enter gönderir; hedef pencere değiştiyse göndermez.
/// `Ok(false)`: yetki/girdi nedeniyle gönderilmedi. SendInput'tan hemen önce (bekleme döngüsünden SONRA)
/// yetki, hedef ve yapıştırmadan beri kullanıcı girdisi yeniden denetlenir.
fn send_enter(target: Option<Target>, auth: &EnterAuth, after_paste: u32) -> Result<bool, PasteError> {
    if !wait_modifiers_released(MODIFIER_WAIT) {
        return Err(PasteError::ModifiersHeld);
    }
    if !auth_valid(auth) || user_input_since(after_paste, 30) {
        log::info!("Enter atlandı (son denetim: yetki iptal/kullanıcı girdisi)");
        return Ok(false);
    }
    // Hedef doğrulaması gönderimden HEMEN önce (tek SendInput grubu); kalan mikrosaniyelik aralık Windows'ta kaçınılmazdır.
    if guard_failed(target) {
        return Err(PasteError::WindowChanged);
    }
    send(&[key(0x0D, false), key(0x0D, true)])?;
    Ok(true)
}

/// Otomatik Enter yetkisi: güncel ayar + nesil. Ayar kapatılınca ya da iş iptal edilince eski yetkiler geçersizdir.
static AUTO_SEND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SEND_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub struct EnterAuth {
    epoch: u64,
    /// Sesli "gönder" komutu: `auto_send` ayarından bağımsız, yalnız bu iş için izinli.
    forced: bool,
    /// Kayıt bitiş anındaki Windows tik sayısı.
    tick: u32,
}

pub fn set_auto_send(on: bool) {
    use std::sync::atomic::Ordering::SeqCst;
    if AUTO_SEND.swap(on, SeqCst) && !on {
        SEND_EPOCH.fetch_add(1, SeqCst);
    }
}

/// Bekleyen/çalışan işlerin Enter yetkisini geçersiz kılar.
pub fn revoke_enter() {
    SEND_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

pub fn now_tick() -> u32 {
    // SAFETY: basit sistem sorgusu.
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() }
}

/// Şu anki yetki nesli (kayıt başında alınır).
pub fn current_epoch() -> u64 {
    SEND_EPOCH.load(std::sync::atomic::Ordering::SeqCst)
}

/// Ayar açıksa, kayıt başında alınan nesille Enter yetkisi verir (ayar sonradan kapanıp açılırsa eski iş yetkisiz kalır).
pub fn enter_auth_for(setting: bool, epoch: u64, tick: u32) -> Option<EnterAuth> {
    setting.then_some(EnterAuth { epoch, forced: false, tick })
}

/// Sesli "gönder" komutu için yetki (ayar kapalı olsa da bu iş için geçerli; iptal/nesil yine denetlenir).
pub fn enter_auth_forced(epoch: u64, tick: u32) -> EnterAuth {
    EnterAuth { epoch, forced: true, tick }
}

static PASTE_CANCEL_UPTO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Kuyruktaki, kimliği `id` ve altındaki yapıştırmaları iptal eder.
pub fn cancel_pastes_upto(id: u64) {
    PASTE_CANCEL_UPTO.fetch_max(id, std::sync::atomic::Ordering::SeqCst);
}

pub fn paste_cancelled(id: u64) -> bool {
    id <= PASTE_CANCEL_UPTO.load(std::sync::atomic::Ordering::SeqCst)
}

fn auth_valid(a: &EnterAuth) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    (a.forced || AUTO_SEND.load(SeqCst)) && SEND_EPOCH.load(SeqCst) == a.epoch
}

/// Kayıt bitiminden bu yana kullanıcı girdisi (klavye/fare) oldu mu? (Kendi sentetik girdimizden ÖNCE sorulur.)
pub fn user_input_since(tick: u32, margin_ms: i32) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: geçerli yapı.
    if unsafe { GetLastInputInfo(&mut li) }.as_bool() {
        // Durdurma tuşunun bırakılışı birkaç ms sonra gelebilir: pay bırak.
        (li.dwTime.wrapping_sub(tick) as i32) > margin_ms
    } else {
        true
    }
}

/// Süreç kimliğinin TAM görüntü dosyası yolu; okunamazsa boş.
pub fn process_path_of(pid: u32) -> String {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    if pid == 0 {
        return String::new();
    }
    // SAFETY: tutamak aşağıda kapatılır; tampon boyutu bildirilir.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 1040];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(h);
        if !ok {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// Temizlik bekleyen panoya bırakılmış dikte metinleri (kapanışta hâlâ panodaysa silinir).
static PENDING_CLEAR: parking_lot::Mutex<Vec<String>> = parking_lot::Mutex::new(Vec::new());

/// Metni panoya bırakır (geri yükleme yok): hedef hazır olmadığında kullanıcı kendisi yapıştırsın. Başarıda true.
/// Metin temizlik listesine alınır; `schedule_clear` ya da kapanışta `clear_pending_now` panodan siler.
pub fn copy_to_clipboard(text: &str, owner: Option<&ClipOwner>) -> bool {
    let Some(o) = owner else { return false };
    let hwnd = o.hwnd();
    if stage_text(hwnd, text).is_err() {
        return false;
    }
    PENDING_CLEAR.lock().push(text.to_string());
    true
}

/// Pano metni (CF_UNICODETEXT) şu anki panoda `text` ise (içerik karşılaştırması, tek pano kilidi altında) panoyu temizler.
fn clear_if_text(text: &str) -> bool {
    let Some(_clip) = Clip::open(HWND::default()) else { return false };
    // SAFETY: pano açık; HGLOBAL kilitlenip okunur ve bırakılır.
    unsafe {
        let Ok(h) = GetClipboardData(CF_UNICODETEXT) else { return false };
        if h.is_invalid() {
            return false;
        }
        let hg = HGLOBAL(h.0);
        let size = GlobalSize(hg);
        let p = GlobalLock(hg) as *const u16;
        if p.is_null() {
            return false;
        }
        let units = std::slice::from_raw_parts(p, size / 2);
        let n = units.iter().position(|&c| c == 0).unwrap_or(units.len());
        let same = String::from_utf16_lossy(&units[..n]) == text;
        let _ = GlobalUnlock(hg);
        same && EmptyClipboard().is_ok()
    }
}

/// `secs` sonra (ayrı iş parçacığında) bu metin hâlâ panodaysa panoyu temizler.
pub fn schedule_clear(text: String, secs: u64) {
    let _ = std::thread::Builder::new().name("pano-temizle".into()).spawn(move || {
        std::thread::sleep(Duration::from_secs(secs));
        if clear_if_text(&text) {
            log::info!("pano temizlendi (yedek metin hâlâ panodaydı)");
        }
        let mut p = PENDING_CLEAR.lock();
        if let Some(i) = p.iter().position(|t| *t == text) {
            p.remove(i);
        }
    });
}

/// Kapanışta: bekleyen yedek metinler hâlâ panodaysa temizle.
pub fn clear_pending_now() {
    let all: Vec<String> = std::mem::take(&mut *PENDING_CLEAR.lock());
    for t in all {
        clear_if_text(&t);
    }
}

/// Saf karar: Enter gönderilebilir mi?
pub fn enter_allowed(valid: bool, focus_known: bool, user_input: bool) -> bool {
    valid && focus_known && !user_input
}

/// Metni yapıştırır; yetki varsa başarıdan sonra Enter da gönderir. Enter yalnız: ayar hâlâ açıksa, iş
/// iptal edilmediyse, odaktaki denetim bilinebiliyorsa, hedef değişmediyse ve kayıt bitiminden beri
/// kullanıcı girdisi olmadıysa gider (aynı pencere içindeki başka alana gitme riskini azaltır).
/// Dönüş: Enter gerçekten gönderildi mi.
pub fn paste_text(text: &str, target: Option<Target>, owner: Option<&ClipOwner>, enter: Option<EnterAuth>, strict_ultron: bool) -> Result<bool, PasteError> {
    STRICT_ULTRON.with(|s| s.set(strict_ultron));
    let r = paste_text_inner(text, target, owner, enter);
    STRICT_ULTRON.with(|s| s.set(false));
    r
}

fn paste_text_inner(text: &str, target: Option<Target>, owner: Option<&ClipOwner>, enter: Option<EnterAuth>) -> Result<bool, PasteError> {
    let mut sent = false;
    let enter = enter.filter(|a| {
        let ok = enter_allowed(auth_valid(a), target.is_some_and(|t| t.focus != 0), user_input_since(a.tick, 250));
        if !ok {
            log::info!("Enter atlandı (yetki/odak/kullanıcı girdisi)");
        }
        ok
    });
    if !text.is_empty() {
        paste_inner(text, target, owner)?;
    }
    if let Some(a) = enter {
        let after_paste = now_tick();
        // Hedef uygulama yapıştırmayı işlesin diye kısa bekleme.
        std::thread::sleep(Duration::from_millis(60));
        // Enter hatası (hedef değişti vb.) metnin kendisini geçersiz kılmaz: metin yapıştırıldı, Enter gitmedi.
        match send_enter(target, &a, after_paste) {
            Ok(true) => {
                log::info!("Enter gönderildi");
                sent = true;
            }
            Ok(false) => {}
            Err(e) => log::info!("Enter gönderilemedi: {e}"),
        }
    }
    Ok(sent)
}

fn paste_inner(text: &str, target: Option<Target>, owner: Option<&ClipOwner>) -> Result<(), PasteError> {
    if !wait_modifiers_released(MODIFIER_WAIT) {
        return Err(PasteError::ModifiersHeld);
    }
    let changed = || guard_failed(target);
    if changed() {
        return Err(PasteError::WindowChanged);
    }
    let Some(owner) = owner else {
        log::info!("pano sahibi pencere yok; doğrudan yazılıyor");
        return type_unicode(text, target);
    };
    let owner = owner.hwnd();
    let snap = match stage_text(owner, text) {
        Ok(v) => v,
        Err(why) => {
            log::info!("pano yolu kullanılamadı ({why:?}); doğrudan yazılıyor");
            return type_unicode(text, target);
        }
    };
    // Kilit kapandı: bizim durumumuzun sıra numarası. Sahip hâlâ bizsek arada kimse yazmamıştır.
    // SAFETY: yalnız sorgular.
    let (ours_seq, still_ours) = unsafe {
        let seq = GetClipboardSequenceNumber();
        (seq, GetClipboardOwner().is_ok_and(|h| h == owner))
    };
    let mut guard = RestoreGuard { owner, snap: Some(snap), ours_seq: if still_ours { ours_seq } else { 0 }, sent_at: None };
    if !still_ours {
        // Başkası araya girdi: onun içeriğini yapıştırma, geri yükleme de yapma.
        return Err(PasteError::ClipboardChanged);
    }
    // Gönderimden hemen önce hedefi bir kez daha doğrula.
    if changed() {
        return Err(PasteError::WindowChanged); // guard hemen geri yükler
    }
    send_ctrl_v()?;
    guard.sent_at = Some(Instant::now());
    match guard.finish() {
        Restored::Failed => Err(PasteError::RestoreFailed),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sira_numarasi_degistiyse_geri_yukleme_yok() {
        assert!(should_restore(42, 42));
        assert!(!should_restore(42, 43)); // kullanıcı/parola yöneticisi panoyu değiştirdi
        assert!(!should_restore(42, 44));
        assert!(!should_restore(0, 0)); // sayaç okunamadı
    }

    #[test]
    fn pano_yolu_secimi() {
        // metin + resim (DIB/DIBV5 ile türetilmiş CF_BITMAP/PALETTE) -> pano yolu
        assert_eq!(choose_path(&[13, 1, 7, 2, 8, 17, 9]), Path::Clipboard);
        assert_eq!(choose_path(&[]), Path::Clipboard);
        assert_eq!(choose_path(&[15, 0xC123, 0xC001]), Path::Clipboard); // dosya listesi, kayıtlı biçimler
        // kopyalanamayanlar -> Unicode yolu
        assert_eq!(choose_path(&[13, 0x0200]), Path::Unicode); // CF_PRIVATEFIRST
        assert_eq!(choose_path(&[13, 0x02FF]), Path::Unicode);
        assert_eq!(choose_path(&[13, 0x0300]), Path::Unicode); // GDIOBJ
        assert_eq!(choose_path(&[13, 0x80]), Path::Unicode); // OWNERDISPLAY
        assert_eq!(choose_path(&[3, 14]), Path::Unicode); // metafile
        assert_eq!(choose_path(&[2]), Path::Unicode); // DIB'siz bitmap
        assert_eq!(choose_path(&[13, 0x0400]), Path::Clipboard); // aralık dışı
    }

    #[test]
    fn hata_iletileri_turkce() {
        assert_eq!(PasteError::WindowChanged.notice(), "Pencere değişti, metin yazılmadı");
        assert!(PasteError::ModifiersHeld.to_string().contains("tuş"));
        assert!(PasteError::ClipboardChanged.notice().contains("Pano"));
        // Yapıştırma zaten oldu: kullanıcıya "tekrar yapıştır" denmez.
        assert!(!PasteError::RestoreFailed.notice().to_lowercase().contains("yapıştır"));
    }

    #[test]
    fn enter_karari() {
        assert!(enter_allowed(true, true, false));
        assert!(!enter_allowed(false, true, false), "ayar kapandı/iptal");
        assert!(!enter_allowed(true, false, false), "odak denetimi bilinmiyor");
        assert!(!enter_allowed(true, true, true), "kayıttan sonra kullanıcı girdisi");
    }

    /// Enter yetkisi küresel durumdur: onu değiştiren testler seri çalışır.
    static ENTER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn enter_yetkisi_ayar_kapaninca_ve_iptalde_gecersiz() {
        let _g = ENTER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_auto_send(true);
        let a = enter_auth_for(true, current_epoch(), 0).unwrap();
        assert!(auth_valid(&a));
        revoke_enter();
        assert!(!auth_valid(&a));
        let b = enter_auth_for(true, current_epoch(), 0).unwrap();
        assert!(auth_valid(&b));
        set_auto_send(false);
        assert!(!auth_valid(&b));
        assert!(enter_auth_for(false, 0, 0).is_none());
    }

    #[test]
    fn sesli_gonder_yetkisi_ayardan_bagimsiz_ama_iptale_baglı() {
        let _g = ENTER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_auto_send(false);
        let f = enter_auth_forced(current_epoch(), 0);
        assert!(auth_valid(&f), "auto_send kapalıyken de sesli komut geçerli");
        let n = enter_auth_for(false, current_epoch(), 0);
        assert!(n.is_none());
        revoke_enter();
        assert!(!auth_valid(&f), "iptalde geçersiz");
    }
}
