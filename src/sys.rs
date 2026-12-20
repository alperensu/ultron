//! Sistem yardımcıları: günlük, tek örnek, Windows ile başlat, dosya açma.

use anyhow::{Result, anyhow};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SAM_FLAGS, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Günlüğü kurar; açılışta 1 MB'tan büyükse siler. Kullanıcı metni asla yazılmaz.
pub fn init_logging(truncate_big: bool) {
    let path = crate::config::log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if truncate_big && std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let mut b = simplelog::ConfigBuilder::new();
        b.set_time_format_rfc3339();
        let _ = b.set_time_offset_to_local();
        b.set_target_level(simplelog::LevelFilter::Off);
        let cfg = b.build();
        let _ = simplelog::WriteLogger::init(simplelog::LevelFilter::Info, cfg, file);
    }
    std::panic::set_hook(Box::new(|info| {
        let loc = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        log::error!("PANİK ({loc})");
    }));
}

/// Aynı anda tek örnek: ikinci kopya false alır. Tutamak süreç bitene dek açık kalır.
pub fn acquire_single_instance() -> bool {
    // SAFETY: standart mutex oluşturma; tutamak bilerek sızdırılır.
    unsafe {
        let name = wide(&match crate::config::instance_suffix() {
            Some(s) => format!("Local\\Fisilti-tek-ornek-{s}"),
            None => "Local\\Fisilti-tek-ornek".to_string(),
        });
        match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(h) => {
                let already = GetLastError() == ERROR_ALREADY_EXISTS;
                let _ = h; // tutamak süreç bitene dek açık kalır (Drop yok)
                !already
            }
            Err(_) => true,
        }
    }
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("Fisilti");

/// Açık kayıt defteri anahtarı; düşünce (her yolda) kapatılır.
struct RegKey(HKEY);

impl RegKey {
    fn open(access: REG_SAM_FLAGS) -> Result<RegKey> {
        let mut key = HKEY::default();
        // SAFETY: geçerli işaretçiler.
        let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, access, &mut key) };
        if r.is_err() {
            return Err(anyhow!("kayıt defteri anahtarı açılamadı ({:?})", r));
        }
        Ok(RegKey(key))
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: açılmış anahtar kapatılır.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

pub fn autostart_enabled() -> bool {
    let Ok(key) = RegKey::open(KEY_READ) else { return false };
    let mut size = 0u32;
    // SAFETY: yalnız boyut sorgulanır.
    let r = unsafe { RegQueryValueExW(key.0, RUN_NAME, None, None, None, Some(&mut size)) };
    r.is_ok()
}

pub fn set_autostart(on: bool) -> Result<()> {
    let key = RegKey::open(KEY_SET_VALUE)?;
    let res = if on {
        // Anahtar `key` düşerken kapanır; `current_exe` hata verse de sızıntı olmaz.
        let exe = std::env::current_exe()?;
        let val = wide(&format!("\"{}\"", exe.display()));
        // SAFETY: val bellekte geçerli UTF-16 (sonu NUL).
        let bytes = unsafe { std::slice::from_raw_parts(val.as_ptr() as *const u8, val.len() * 2) };
        unsafe { RegSetValueExW(key.0, RUN_NAME, None, REG_SZ, Some(bytes)) }
    } else {
        // SAFETY: değer yoksa hata döner, sorun değil.
        let r = unsafe { RegDeleteValueW(key.0, RUN_NAME) };
        if r.is_err() && !autostart_enabled() { windows::Win32::Foundation::WIN32_ERROR(0) } else { r }
    };
    if res.is_err() {
        return Err(anyhow!("başlangıç kaydı güncellenemedi ({:?})", res));
    }
    Ok(())
}

/// Bir dosyayı/klasörü varsayılan uygulamayla açar.
pub fn open_path(p: &std::path::Path) {
    let w = wide(&p.to_string_lossy());
    // SAFETY: geçerli NUL sonlu dizgeler.
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(w.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

/// Sürecin özel belleği (MB) — günlük/tanı için.
pub fn private_mb() -> f32 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: c doğru boyutla başlatıldı.
    let ok = unsafe {
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, c.cb).is_ok()
    };
    if ok { c.PrivateUsage as f32 / 1_048_576.0 } else { 0.0 }
}

/// Çalışma kümesini küçültür (oyun modunda arka plan ayak izini düşürmek için).
pub fn trim_working_set() {
    use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: yalnız kendi süreç tutamağı.
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Çalışma kümesi (MB).
pub fn working_set_mb() -> f32 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: c doğru boyutla başlatıldı.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, c.cb).is_ok() };
    if ok { c.WorkingSetSize as f32 / 1_048_576.0 } else { 0.0 }
}
