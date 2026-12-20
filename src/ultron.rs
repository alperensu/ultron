//! Ultron penceresi: "Hey Ultron" komutlarının yazıldığı, YALNIZ kendi penceresiyle tanınan Claude Code oturumu.
//!
//! Pencere `wt.exe -w ultron-<benzersiz> --title Ultron --suppressApplicationTitle ...` ile açılır. Hedef YALNIZ
//! Fısıltı'nın kendi başlattığı pencere olabilir: başlatma öncesi/sonrası pencere farkından bulunan yeni pencere
//! (tam başlık "Ultron", güvenilen sahip yolu) sahip süreç kimliği + oluşturulma zamanıyla
//! `%LOCALAPPDATA%\Fisilti\ultron-pencere.json`'a kaydedilir; her kullanımda yeniden doğrulanır. Başlığı "Ultron"
//! olan başka pencereler (artık sekmeler, elle adlandırılanlar) yok sayılır.
//! Çalışan başka claude.exe süreçleri (geliştirme oturumları) hiçbir şekilde sayılmaz.
//! Uyandırma metni asla başka pencereye yazılmaz: odak doğrulanamazsa komut tepsideki "Teslim edilemeyen komutlar" listesinde kalır (panoya yazılmaz).

use std::time::{Duration, Instant};

/// Pencere göründükten sonra Claude Code isteminin hazır olması için ek bekleme.
pub const READY_DELAY_MS: u64 = 6_000;
/// Başlatmadan itibaren pencerenin görünmesi için en çok bekleme.
pub const APPEAR_TIMEOUT_MS: u64 = 20_000;
/// Pencere başlığı.
pub const TITLE: &str = "Ultron";

/// Başlık tam olarak "Ultron" mu? (Büyük/küçük harf ve boşluk duyarlı.)
pub fn is_ultron_title(title: &str) -> bool {
    title == TITLE
}

/// Güvenilen terminal sahibi mi? TAM yol (küçük/büyük harf duyarsız) şunlardan biri olmalı:
/// - `<ProgramFiles>\WindowsApps\Microsoft.WindowsTerminal_<sürüm>\...\WindowsTerminal.exe` ya da `OpenConsole.exe`
/// - `<SystemRoot>\System32\conhost.exe` ya da `OpenConsole.exe`
///
/// Yalnız dosya adına güvenilmez; `..` içeren yollar reddedilir.
pub fn trusted_owner(path: &str, program_files: &str, system_root: &str) -> bool {
    let p = path.to_lowercase().replace('/', "\\");
    if p.is_empty() || p.contains("..") {
        return false;
    }
    let pf = program_files.trim_end_matches(['\\', '/']).to_lowercase();
    let sr = system_root.trim_end_matches(['\\', '/']).to_lowercase();
    let apps = format!("{pf}\\windowsapps\\microsoft.windowsterminal_");
    if p.starts_with(&apps) && (p.ends_with("\\windowsterminal.exe") || p.ends_with("\\openconsole.exe")) {
        return true;
    }
    p == format!("{sr}\\system32\\conhost.exe") || p == format!("{sr}\\system32\\openconsole.exe")
}

/// Ultron penceresi: başlık TAM "Ultron" VE sahibi güvenilen yoldaki terminal/konsol süreci.
pub fn is_ultron_window(title: &str, owner_path: &str, program_files: &str, system_root: &str) -> bool {
    is_ultron_title(title) && trusted_owner(owner_path, program_files, system_root)
}

fn is_ultron_window_env(title: &str, owner_path: &str) -> bool {
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let sr = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    is_ultron_window(title, owner_path, &pf, &sr)
}

/// Bekleyen yazımın Ultron'u öne getirmesine izin var mı? Wake anından beri kullanıcı girdisi olduysa ya da ön pencere
/// wake anındakinden (ve Ultron'dan) farklıysa kullanıcı başka işte: odak çalınmaz.
pub fn steal_allowed(input_since_wake: bool, current_fg: isize, wake_fg: isize, ultron: isize) -> bool {
    !input_since_wake && (current_fg == wake_fg || current_fg == ultron)
}

/// Başlatma sonrası bekleme kararı.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// Hazır: odakla ve yaz.
    Go,
    /// Henüz değil: beklemeye devam.
    Wait,
    /// Pencere zaman aşımı içinde görünmedi: komut teslim edilemez.
    GiveUp,
}

/// Başlatmanın hazırlık kuralının geçerli olduğu süre: bu süreden eski başlatmalar bekleme gerektirmez.
pub const LAUNCH_RELEVANT_MS: u64 = 120_000;

/// Saf karar (probe durumundan bağımsız). `launched_ms_ago`: son başlatmadan beri süre (hiç yoksa `None`),
/// `seen_ms_ago`: pencerenin ilk görüldüğü andan beri süre (henüz görülmediyse `None`).
/// Başlatmadan beri 120 sn'den fazla geçtiyse ya da hiç başlatma yoksa `Go`; pencere görüldüyse görüldüğü andan
/// 6 sn sonra `Go`; görülmediyse 20 sn'ye kadar `Wait`, sonra `GiveUp`.
pub fn ready(launched_ms_ago: Option<u64>, seen_ms_ago: Option<u64>) -> Ready {
    match (launched_ms_ago, seen_ms_ago) {
        (None, _) => Ready::Go,
        (Some(l), _) if l >= LAUNCH_RELEVANT_MS => Ready::Go,
        (Some(_), Some(s)) if s >= READY_DELAY_MS => Ready::Go,
        (Some(_), Some(_)) => Ready::Wait,
        (Some(l), None) if l >= APPEAR_TIMEOUT_MS => Ready::GiveUp,
        (Some(_), None) => Ready::Wait,
    }
}

#[derive(Clone)]
struct LaunchState {
    launched_at: Instant,
    first_seen: Option<Instant>,
    /// Başlatmadan ÖNCEKİ TÜM üst düzey pencereler (başlık/sahip fark etmez): yalnız bunların DIŞINDAKİ yeni pencere aday olur.
    pre: std::collections::HashSet<isize>,
    /// Başlattığımız claude.exe'nin mutlak yolu ve başlatma anı (FILETIME): süreç bağı için.
    claude: std::path::PathBuf,
    launch_ft: u64,
    /// Kayıt yapılamayan kesin başarısızlık (0 ya da birden çok yeni aday, belirsiz claude süreci): GiveUp.
    failed: bool,
}

/// Son başlatma (genel): hangi uyandırma olursa olsun (yeni/AlreadyOpen/Throttled) aynı kayıttan beklenir.
static LAUNCH: parking_lot::Mutex<Option<LaunchState>> = parking_lot::Mutex::new(None);

/// Yeni bir başlatmayı kaydeder (`pre`: başlatmadan önceki TÜM pencereler, bkz. `snapshot`; `claude`: başlattığımız
/// claude.exe yolu) ve yeni pencereyi arka planda izler. Önceki kayıt silinir: yeni başlatma yalnız kendi penceresini
/// hedef alır.
pub fn note_launch(pre: std::collections::HashSet<isize>, claude: std::path::PathBuf) {
    clear_record();
    *LAUNCH.lock() = Some(LaunchState { launched_at: Instant::now(), first_seen: None, pre, claude, launch_ft: now_filetime(), failed: false });
    let started = Instant::now();
    let _ = std::thread::Builder::new().name("ultron-izle".into()).spawn(move || {
        while started.elapsed() < Duration::from_millis(APPEAR_TIMEOUT_MS + 2_000) {
            observe();
            if LAUNCH.lock().as_ref().is_some_and(|s| s.first_seen.is_some() || s.failed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

fn now_filetime() -> u64 {
    // 1601'den bu yana 100 ns; UNIX_EPOCH farkı 11644473600 sn.
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.as_secs() + 11_644_473_600) * 10_000_000 + (d.subsec_nanos() / 100) as u64)
}

/// Yeni pencere + başlattığımız claude süreci bulunursa kaydeder. Tam olarak BİR yeni aday yoksa ya da claude süreci tek
/// ve belirgin değilse hiçbir şey kaydedilmez (0 aday: beklenir; birden çok aday: kesin başarısızlık).
fn observe() {
    let snap = {
        let g = LAUNCH.lock();
        match g.as_ref() {
            Some(s) if s.first_seen.is_none() && !s.failed && s.launched_at.elapsed().as_millis() < LAUNCH_RELEVANT_MS as u128 => {
                Some((s.pre.clone(), s.claude.clone(), s.launch_ft))
            }
            _ => None,
        }
    };
    let Some((pre, claude, launch_ft)) = snap else { return };
    let mut seen = find_window().is_some();
    let mut failed = false;
    if !seen {
        let new: Vec<isize> = candidates().into_iter().filter(|h| !pre.contains(h)).collect();
        match new.as_slice() {
            [] => {}
            [h] => {
                let base = live_basic(*h);
                let procs = enumerate_procs(&claude);
                match pick_claude(&procs, &claude, launch_ft, base.pid, std::process::id()) {
                    Pick::One(c) if base.proc_start != 0 => {
                        set_record(Record { hwnd: *h, tid: base.tid, pid: base.pid, proc_start: base.proc_start, claude_pid: c.pid, claude_start: c.start });
                        seen = true;
                    }
                    Pick::None => {} // claude henüz başlamadı olabilir: beklenir
                    _ => failed = true,
                }
            }
            _ => {
                log::warn!("birden çok yeni Ultron adayı; hiçbiri kaydedilmedi");
                failed = true;
            }
        }
    }
    let mut g = LAUNCH.lock();
    if let Some(st) = g.as_mut() {
        if seen && st.first_seen.is_none() {
            st.first_seen = Some(Instant::now());
        }
        if failed {
            st.failed = true;
        }
    }
}

/// Şu anki hazırlık durumu (her çağrıda yeni pencereyi görmeye çalışır).
pub fn readiness() -> Ready {
    observe();
    let s = LAUNCH.lock().clone();
    if s.as_ref().is_some_and(|s| s.failed && s.first_seen.is_none() && s.launched_at.elapsed().as_millis() < LAUNCH_RELEVANT_MS as u128) {
        return Ready::GiveUp;
    }
    ready(
        s.as_ref().map(|s| s.launched_at.elapsed().as_millis() as u64),
        s.and_then(|s| s.first_seen).map(|t| t.elapsed().as_millis() as u64),
    )
}

// ---------------------------------------------------------------------------
// Kayıtlı pencere: yalnız Fısıltı'nın KENDİ başlattığı pencere + claude süreci hedef olabilir
// ---------------------------------------------------------------------------

/// Kendi başlattığımız oturumun kanıtı: pencere tutamağı + sahip iş parçacığı + sahip süreç (kimlik ve oluşturulma
/// zamanı) + başlattığımız claude.exe (kimlik ve oluşturulma zamanı). `ultron-pencere.json` içinde saklanır.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub hwnd: isize,
    pub tid: u32,
    pub pid: u32,
    pub proc_start: u64,
    pub claude_pid: u32,
    pub claude_start: u64,
}

pub fn record_to_json(r: &Record) -> String {
    format!(
        "{{\"hwnd\":{},\"tid\":{},\"pid\":{},\"proc_start\":{},\"claude_pid\":{},\"claude_start\":{}}}",
        r.hwnd, r.tid, r.pid, r.proc_start, r.claude_pid, r.claude_start
    )
}

const KEYS: [&str; 6] = ["hwnd", "tid", "pid", "proc_start", "claude_pid", "claude_start"];

/// Katı ayrıştırma: tek bir `{...}` nesnesi, yalnız bilinen 6 anahtar (her biri tam bir kez), değerler işaretsiz ondalık
/// tamsayı; fazlalık/eksik parantez, sondaki çöp, tekrarlı/bilinmeyen anahtar, boş alan reddedilir.
pub fn record_from_json(s: &str) -> Option<Record> {
    let t = s.trim();
    let inner = t.strip_prefix('{')?.strip_suffix('}')?;
    let mut vals: [Option<u64>; 6] = [None; 6];
    for part in inner.split(',') {
        let (k, v) = part.split_once(':')?;
        let k = k.trim().strip_prefix('"')?.strip_suffix('"')?;
        let idx = KEYS.iter().position(|x| *x == k)?;
        let v = v.trim();
        if v.is_empty() || !v.bytes().all(|c| c.is_ascii_digit()) || vals[idx].is_some() {
            return None;
        }
        vals[idx] = Some(v.parse().ok()?);
    }
    let [h, tid, pid, ps, cp, cs] = vals;
    Some(Record {
        hwnd: isize::try_from(h?).ok()?,
        tid: u32::try_from(tid?).ok()?,
        pid: u32::try_from(pid?).ok()?,
        proc_start: ps?,
        claude_pid: u32::try_from(cp?).ok()?,
        claude_start: cs?,
    })
}

/// Bir pencerenin ve bağlı claude sürecinin şu anki durumu (doğrulama girdisi).
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub alive: bool,
    pub tid: u32,
    pub pid: u32,
    pub proc_start: u64,
    pub title: String,
    pub owner_path: String,
    /// Kayıtlı claude sürecinin oluşturulma zamanı; süreç çıkmışsa/yoksa 0.
    pub claude_start: u64,
}

/// Kayıt hâlâ aynı oturumu mu gösteriyor? Pencere canlı, aynı sahip iş parçacığı + süreç (kimlik + oluşturulma zamanı),
/// tam başlık "Ultron", güvenilen sahip yolu VE başlattığımız claude süreci hâlâ yaşıyor (aynı oluşturulma zamanı).
/// Aksi hâlde kayıt atılır (claude çıktıysa sekme kabuk/çıkış ekranında kalmış olabilir).
pub fn record_valid(r: &Record, live: &Live, program_files: &str, system_root: &str) -> bool {
    live.alive
        && r.proc_start != 0
        && r.claude_start != 0
        && live.tid == r.tid
        && live.pid == r.pid
        && live.proc_start == r.proc_start
        && live.claude_start == r.claude_start
        && is_ultron_window(&live.title, &live.owner_path, program_files, system_root)
}

/// Süreç bilgisi (claude seçimi için).
#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    /// Tam görüntü yolu (okunamazsa boş).
    pub path: String,
    pub start: u64,
}

#[derive(Debug)]
pub enum Pick<'a> {
    None,
    One(&'a ProcInfo),
    /// Birden çok / belirsiz.
    Ambiguous,
}

fn same_path(a: &str, b: &str) -> bool {
    !a.is_empty() && a.replace('/', "\\").to_lowercase() == b.replace('/', "\\").to_lowercase()
}

/// Başlattığımız claude.exe'yi seçer: yolu yapılandırılan mutlak yolla aynı, başlatmadan SONRA oluşmuş ve ata zinciri
/// (en çok 10 basamak) pencere sahibi sürecini ya da bizim sürecimizi (konsol yedeği) içeren süreçler arasından,
/// başka bir adayın çocuğu OLMAYAN (kök) tam olarak biri. Birden çok kök: belirsiz → kayıt yok.
pub fn pick_claude<'a>(procs: &'a [ProcInfo], claude: &std::path::Path, launch_ft: u64, owner_pid: u32, our_pid: u32) -> Pick<'a> {
    let cpath = claude.to_string_lossy();
    let by_pid: std::collections::HashMap<u32, &ProcInfo> = procs.iter().map(|p| (p.pid, p)).collect();
    let descends = |p: &ProcInfo| {
        let mut cur = p.ppid;
        for _ in 0..10 {
            if cur == 0 {
                return false;
            }
            if cur == owner_pid || cur == our_pid {
                return true;
            }
            match by_pid.get(&cur) {
                Some(n) => cur = n.ppid,
                None => return false,
            }
        }
        false
    };
    let cands: Vec<&ProcInfo> = procs.iter().filter(|p| same_path(&p.path, &cpath) && p.start >= launch_ft && p.start != 0 && descends(p)).collect();
    let cand_pids: std::collections::HashSet<u32> = cands.iter().map(|p| p.pid).collect();
    let roots: Vec<&ProcInfo> = cands.into_iter().filter(|p| !cand_pids.contains(&p.ppid)).collect();
    match roots.as_slice() {
        [] => Pick::None,
        [one] => Pick::One(one),
        _ => Pick::Ambiguous,
    }
}

fn enumerate_procs(claude: &std::path::Path) -> Vec<ProcInfo> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    let want = claude.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut out = Vec::new();
    // SAFETY: anlık görüntü tutamağı aşağıda kapatılır; yapı boyutu bildirilir.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase();
            // Yol/oluşturulma zamanı yalnız claude.exe adlı süreçler için sorgulanır; ata zinciri için diğerleri yalnız kimlikle tutulur.
            let (path, start) = if name == want { (crate::paste::process_path_of(e.th32ProcessID), process_start(e.th32ProcessID)) } else { (String::new(), 0) };
            out.push(ProcInfo { pid: e.th32ProcessID, ppid: e.th32ParentProcessID, path, start });
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    out
}

/// Kayıt deposu: bellek + disk TEK kilit altında. Bellek yalnız başarılı disk yazımından sonra esas alınır; yazım
/// başarısızsa kayıt bu çalışma için bellekte tutulur, günlüğe yazılır ve bayat dosya asla yüklenmesin diye dosya geçersiz kılınır.
struct Store {
    rec: Option<Record>,
    loaded: bool,
}

static STORE: parking_lot::Mutex<Store> = parking_lot::Mutex::new(Store { rec: None, loaded: false });

fn record_path() -> std::path::PathBuf {
    crate::config::data_dir().join("ultron-pencere.json")
}

/// Atomik yazım: aynı klasörde geçici dosya + yeniden adlandırma.
fn write_atomic(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Dosyayı sil; silinemezse geçersiz bir işaretle üzerine yaz (bayat kayıt yeniden yüklenmesin).
fn invalidate_file(path: &std::path::Path) {
    if path.exists()
        && let Err(e) = std::fs::remove_file(path)
    {
        log::warn!("ultron-pencere.json silinemedi ({e}); geçersiz işaretle üzerine yazılıyor");
        if let Err(e2) = write_atomic(path, "{}") {
            log::error!("ultron-pencere.json geçersiz kılınamadı: {e2}");
        }
    }
}

fn set_record(r: Record) {
    let mut st = STORE.lock();
    st.loaded = true;
    let path = record_path();
    match write_atomic(&path, &record_to_json(&r)) {
        Ok(()) => {}
        Err(e) => {
            log::warn!("ultron-pencere.json yazılamadı ({e}); kayıt yalnız bu çalışma için bellekte");
            invalidate_file(&path);
        }
    }
    st.rec = Some(r);
}

fn clear_record_locked(st: &mut Store) {
    st.rec = None;
    st.loaded = true;
    invalidate_file(&record_path());
}

fn clear_record() {
    clear_record_locked(&mut STORE.lock());
}

/// Geçerli kaydı döndürür (gerekirse diskten yükler). Doğrulama KİLİT ALTINDA yapılır; geçersizse kayıt silinir.
fn validated_record() -> Option<Record> {
    let mut st = STORE.lock();
    if !st.loaded {
        st.loaded = true;
        st.rec = std::fs::read_to_string(record_path()).ok().and_then(|s| record_from_json(&s));
    }
    let r = st.rec?;
    if record_valid_env(&r, &live_of(&r)) {
        Some(r)
    } else {
        log::info!("kayıtlı ultron oturumu artık geçerli değil; kayıt silindi");
        clear_record_locked(&mut st);
        None
    }
}

/// Sürecin oluşturulma zamanı (FILETIME); süreç yoksa ya da ÇIKMIŞSA 0.
fn process_start(pid: u32) -> u64 {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid == 0 {
        return 0;
    }
    // SAFETY: tutamak kapatılır; yalnız sorgu.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return 0 };
        let mut code = 0u32;
        let active = GetExitCodeProcess(h, &mut code).is_ok() && code == 259; // STILL_ACTIVE
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = active && GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok();
        let _ = CloseHandle(h);
        if ok { ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64 } else { 0 }
    }
}

/// Pencere ve sahip bilgisi (claude hariç).
fn live_basic(hwnd: isize) -> Live {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};
    let h = HWND(hwnd as *mut _);
    // SAFETY: yalnız sorgu.
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            return Live::default();
        }
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(h, Some(&mut pid));
        Live { alive: true, tid, pid, proc_start: process_start(pid), title: window_title(h), owner_path: crate::paste::process_path_of(pid), claude_start: 0 }
    }
}

fn live_of(r: &Record) -> Live {
    let mut l = live_basic(r.hwnd);
    l.claude_start = process_start(r.claude_pid);
    l
}

fn record_valid_env(r: &Record, live: &Live) -> bool {
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let sr = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    record_valid(r, live, &pf, &sr)
}

fn enum_windows(only_ultron: bool) -> Vec<isize> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};
    use windows::core::BOOL;
    struct Ctx {
        only_ultron: bool,
        out: Vec<isize>,
    }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: lp canlı `Ctx`'e işaret eder.
        let ctx = unsafe { &mut *(lp.0 as *mut Ctx) };
        if !ctx.only_ultron {
            ctx.out.push(h.0 as isize);
        } else if unsafe { IsWindowVisible(h) }.as_bool() {
            let title = window_title(h);
            if is_ultron_title(&title) && is_ultron_window_env(&title, &owner_path(h)) {
                ctx.out.push(h.0 as isize);
            }
        }
        BOOL(1)
    }
    let mut ctx = Ctx { only_ultron, out: Vec::new() };
    // SAFETY: geri çağrı EnumWindows dönmeden biter.
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.out
}

/// Başlığı tam "Ultron" ve sahibi güvenilen görünür üst düzey pencereler (yalnız yeni pencere adayı için).
fn candidates() -> Vec<isize> {
    enum_windows(true)
}

/// Başlatmadan önce çağrılır: o an var olan TÜM üst düzey pencereler (başlık/sahip fark etmez).
pub fn snapshot() -> std::collections::HashSet<isize> {
    enum_windows(false).into_iter().collect()
}

/// Ultron penceresi: YALNIZ Fısıltı'nın kendi başlattığı ve kaydettiği pencere (+ yaşayan claude süreci). Kayıt her
/// çağrıda yeniden doğrulanır; geçersizse silinir. Başlığı "Ultron" olan diğer pencereler hiçbir koşulda hedef olmaz.
pub fn find_window() -> Option<isize> {
    validated_record().map(|r| r.hwnd)
}

fn window_title(h: windows::Win32::Foundation::HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
    // SAFETY: yalnız sorgu; tampon uzunluğa göre ayrılır.
    unsafe {
        let len = GetWindowTextLengthW(h).max(0) as usize;
        if len == 0 || len > 512 {
            return String::new();
        }
        let mut buf = vec![0u16; len + 1];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn owner_path(h: windows::Win32::Foundation::HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    // SAFETY: yalnız sorgu.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    crate::paste::process_path_of(pid)
}

/// Şu anki ön pencere doğrulanmış (kayıtlı, kendi başlattığımız) Ultron penceresi mi?
pub fn foreground_is_ultron() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: yalnız sorgu.
    let h = unsafe { GetForegroundWindow() };
    !h.0.is_null() && find_window() == Some(h.0 as isize)
}

/// Pencereyi (simge durumundaysa geri yükleyip) öne getirir ve `GetForegroundWindow() == hwnd` olduğunu doğrular.
/// Uygulama ön planda olmayabilir: AttachThreadInput yöntemi kullanılır. Klavye girdisi üretilmez.
pub fn focus_window(hwnd: isize, abort: &dyn Fn() -> bool) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindow, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    let h = HWND(hwnd as *mut _);
    // SAFETY: yalnız pencere/iş parçacığı sorguları ve ön plana getirme istekleri.
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            return false;
        }
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        for _ in 0..4 {
            if abort() {
                return false;
            }
            if GetForegroundWindow() == h {
                return !abort();
            }
            let me = GetCurrentThreadId();
            let fg_tid = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let attached = fg_tid != 0 && fg_tid != me && AttachThreadInput(me, fg_tid, true).as_bool();
            let _ = BringWindowToTop(h);
            let _ = SetForegroundWindow(h);
            if attached {
                let _ = AttachThreadInput(me, fg_tid, false);
            }
            // Yerleşmesi için kısa bekleme ve doğrulama.
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(60));
                if GetForegroundWindow() == h {
                    return !abort();
                }
                if abort() {
                    return false;
                }
            }
        }
        GetForegroundWindow() == h && !abort()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baslik_tam_eslesme() {
        assert!(is_ultron_title("Ultron"));
        for t in ["ultron", "Ultron ", " Ultron", "Ultron - claude", "✳ Claude Code", ""] {
            assert!(!is_ultron_title(t), "{t:?}");
        }
    }

    const PF: &str = r"C:\Program Files";
    const SR: &str = r"C:\Windows";

    #[test]
    fn guvenilen_sahip_yolu() {
        let wt = r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.22.3232.0_x64__8wekyb3d8bbwe\WindowsTerminal.exe";
        let oc = r"c:\program files\windowsapps\microsoft.windowsterminal_1.23.0.0_x64__8wekyb3d8bbwe\openconsole.exe";
        assert!(is_ultron_window("Ultron", wt, PF, SR));
        assert!(is_ultron_window("Ultron", oc, PF, SR));
        assert!(is_ultron_window("Ultron", r"C:\Windows\System32\conhost.exe", PF, SR));
        assert!(is_ultron_window("Ultron", r"C:\WINDOWS\system32\OpenConsole.exe", PF, SR));
        // Aynı dosya adı, güvenilmeyen yol / başlık: reddedilir.
        for bad in [
            r"C:\Users\x\Downloads\WindowsTerminal.exe",
            r"C:\Program Files\WindowsApps\Evil.App_1\WindowsTerminal.exe",
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1\..\..\evil\WindowsTerminal.exe",
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1\cmd.exe",
            r"C:\Windows\Temp\conhost.exe",
            r"C:\Windows\System32\cmd.exe",
            r"D:\Windows\System32\conhost.exe",
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminalPreview_1\WindowsTerminal.exe",
            "",
        ] {
            assert!(!is_ultron_window("Ultron", bad, PF, SR), "{bad}");
        }
        assert!(!is_ultron_window("Ultron - başka", wt, PF, SR), "başlık tam eşleşmeli");
        assert!(!is_ultron_window("", wt, PF, SR));
    }

    fn rec() -> Record {
        Record { hwnd: 0x1234, tid: 9, pid: 777, proc_start: 133_800_000_000_000_000, claude_pid: 888, claude_start: 133_800_000_100_000_000 }
    }

    #[test]
    fn kayit_json_gidis_donus() {
        assert_eq!(record_from_json(&record_to_json(&rec())), Some(rec()));
        let spaced = r#" { "hwnd": 5 , "tid":1,"pid": 6, "proc_start": 7,"claude_pid":8 ,"claude_start":9 } "#;
        assert_eq!(record_from_json(spaced), Some(Record { hwnd: 5, tid: 1, pid: 6, proc_start: 7, claude_pid: 8, claude_start: 9 }));
    }

    #[test]
    fn kayit_json_katı_ayrıştırma() {
        let good = record_to_json(&rec());
        let bad = [
            String::new(),
            "{}".into(),
            "çöp".into(),
            good.trim_end_matches('}').to_string(),                 // kapanış parantezi yok
            format!("{good}}}"),                                      // fazladan kapanış
            format!("{good} x"),                                      // sondaki çöp
            format!("{good}{good}"),                                  // iki belge
            good.replace("\"pid\":777,", ""),                         // eksik alan
            good.replace("\"pid\":777", "\"pid\":777,\"pid\":778"),   // tekrarlı anahtar
            good.replace("\"tid\"", "\"xid\""),                       // bilinmeyen anahtar
            good.replace("\"pid\":777", "\"pid\":\"777\""),           // sayı değil
            good.replace("\"pid\":777", "\"pid\":-1"),                // işaretli
            good.replace("\"pid\":777", "\"pid\":+7"),                // işaretli
            good.replace("\"pid\":777", "\"pid\":7.5"),               // kesirli
            good.replace("\"pid\":777", "\"pid\":"),                  // boş değer
            good.replace("\"pid\":777", "\"pid\":99999999999"),       // u32 taşması
            good.replace("}", ",}"),                                  // sondaki virgül
            good.replace("{", "{\"a\":{"),                            // iç içe yapı
        ];
        for b in &bad {
            assert_eq!(record_from_json(b), None, "{b}");
        }
    }

    #[test]
    fn kayit_dogrulamasi() {
        let wt = r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.22_x64__8wekyb3d8bbwe\WindowsTerminal.exe";
        let r = rec();
        let ok = Live { alive: true, tid: 9, pid: 777, proc_start: r.proc_start, title: "Ultron".into(), owner_path: wt.into(), claude_start: r.claude_start };
        assert!(record_valid(&r, &ok, PF, SR));
        // Her koşul tek başına bozulunca kayıt geçersiz olmalı.
        assert!(!record_valid(&r, &Live { alive: false, ..ok.clone() }, PF, SR), "pencere kapandı");
        assert!(!record_valid(&r, &Live { pid: 778, ..ok.clone() }, PF, SR), "başka sahip süreç");
        assert!(!record_valid(&r, &Live { tid: 10, ..ok.clone() }, PF, SR), "başka sahip iş parçacığı (HWND yeniden kullanımı)");
        assert!(!record_valid(&r, &Live { proc_start: r.proc_start + 1, ..ok.clone() }, PF, SR), "kimlik yeniden kullanıldı");
        assert!(!record_valid(&r, &Live { claude_start: 0, ..ok.clone() }, PF, SR), "claude çıktı");
        assert!(!record_valid(&r, &Live { claude_start: r.claude_start + 1, ..ok.clone() }, PF, SR), "claude kimliği yeniden kullanıldı");
        assert!(!record_valid(&r, &Live { title: "Ultron ".into(), ..ok.clone() }, PF, SR), "başlık değişti");
        assert!(!record_valid(&r, &Live { owner_path: r"C:\Temp\WindowsTerminal.exe".into(), ..ok.clone() }, PF, SR), "güvenilmeyen sahip");
        assert!(!record_valid(&Record { claude_start: 0, ..r }, &Live { claude_start: 0, ..ok.clone() }, PF, SR), "claude kanıtı yok");
    }

    fn p(pid: u32, ppid: u32, path: &str, start: u64) -> ProcInfo {
        ProcInfo { pid, ppid, path: path.into(), start }
    }

    #[test]
    fn claude_secimi() {
        let claude = std::path::Path::new(r"C:\Users\A\.local\bin\claude.exe");
        let c = r"c:\users\a\.local\bin\CLAUDE.exe";
        let launch = 1000;
        let owner = 50; // WindowsTerminal.exe
        let our = 1;
        // wt: claude → OpenConsole(60) → WindowsTerminal(50)
        let procs = vec![p(50, 4, "", 0), p(60, 50, "", 0), p(70, 60, c, 1500)];
        assert!(matches!(pick_claude(&procs, claude, launch, owner, our), Pick::One(x) if x.pid == 70));
        // Başlatmadan ÖNCE oluşmuş claude (eski geliştirme oturumu) seçilmez.
        let old = vec![p(50, 4, "", 0), p(60, 50, "", 0), p(70, 60, c, 900)];
        assert!(matches!(pick_claude(&old, claude, launch, owner, our), Pick::None));
        // Ata zinciri pencere sahibini içermiyorsa (başka terminalde claude) seçilmez.
        let other = vec![p(50, 4, "", 0), p(90, 80, "", 0), p(70, 90, c, 1500)];
        assert!(matches!(pick_claude(&other, claude, launch, owner, our), Pick::None));
        // Yol farklıysa seçilmez.
        let wrong = vec![p(60, 50, "", 0), p(70, 60, r"C:\Temp\claude.exe", 1500)];
        assert!(matches!(pick_claude(&wrong, claude, launch, owner, our), Pick::None));
        // Konsol yedeği: claude'un atası bizim sürecimiz.
        let fallback = vec![p(our, 4, "", 0), p(70, our, c, 1500)];
        assert!(matches!(pick_claude(&fallback, claude, launch, 999, our), Pick::One(x) if x.pid == 70));
        // claude kendi alt claude sürecini başlatırsa yalnız kök seçilir.
        let child = vec![p(60, 50, "", 0), p(70, 60, c, 1500), p(71, 70, c, 1600)];
        assert!(matches!(pick_claude(&child, claude, launch, owner, our), Pick::One(x) if x.pid == 70));
        // İki bağımsız aday: belirsiz.
        let two = vec![p(60, 50, "", 0), p(70, 60, c, 1500), p(80, 60, c, 1600)];
        assert!(matches!(pick_claude(&two, claude, launch, owner, our), Pick::Ambiguous));
    }

    #[test]
    fn odak_calma_kurali() {
        // Girdi yok, ön pencere wake anındakiyle aynı ya da Ultron'un kendisi: izin.
        assert!(steal_allowed(false, 10, 10, 20));
        assert!(steal_allowed(false, 20, 10, 20));
        // Kullanıcı girdisi ya da başka pencereye geçiş: izin yok.
        assert!(!steal_allowed(true, 10, 10, 20));
        assert!(!steal_allowed(false, 30, 10, 20));
        assert!(!steal_allowed(false, 0, 10, 20));
    }

    #[test]
    fn hazirlik_karari() {
        // Hiç başlatma yok ya da çok eski: bekleme yok (probe durumu ne olursa olsun).
        assert_eq!(ready(None, None), Ready::Go);
        assert_eq!(ready(Some(120_000), None), Ready::Go);
        assert_eq!(ready(Some(500_000), Some(0)), Ready::Go);
        // Yeni başlatma, pencere görülmedi: 20 sn'ye kadar bekle, sonra vazgeç.
        assert_eq!(ready(Some(0), None), Ready::Wait);
        assert_eq!(ready(Some(19_999), None), Ready::Wait);
        assert_eq!(ready(Some(20_000), None), Ready::GiveUp);
        // Pencere T anında görüldü: T+6 sn'ye kadar bekle (ikinci uyandırma, ölü izleme, geç görülme dahil).
        assert_eq!(ready(Some(3_000), Some(0)), Ready::Wait);
        assert_eq!(ready(Some(30_000), Some(5_999)), Ready::Wait);
        assert_eq!(ready(Some(30_000), Some(6_000)), Ready::Go);
        assert_eq!(ready(Some(25_000), Some(1_000)), Ready::Wait, "20 sn sonra görülen pencere de 6 sn bekletir");
    }
}
