//! Oyun modu: oyun/tam ekran algılanınca arka plan işi durur (model, mikrofon, kanca, katman).
//! Karar mantığı saf fonksiyonlardır; Windows yoklaması `probe` içindedir.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Auto,
    On,
    Off,
}

impl Mode {
    pub fn from_name(s: &str) -> Mode {
        match s {
            "acik" => Mode::On,
            "kapali" => Mode::Off,
            _ => Mode::Auto,
        }
    }
}

/// Oyundan çıkıldıktan sonra bu kadar süre koşul yoksa normale dönülür.
pub const EXIT_AFTER: Duration = Duration::from_secs(10);
pub const POLL_EVERY: Duration = Duration::from_secs(5);

/// Süreç adı oyun listesinde mi (büyük/küçük harf duyarsız)?
pub fn is_listed(name: &str, list: &[String]) -> bool {
    list.iter().any(|g| g.eq_ignore_ascii_case(name))
}

/// Yol bir Steam oyununa mı ait (`steamapps\common` altında)? Bilinen arka plan araçları hariç.
pub fn is_steam_game_path(path: &str) -> bool {
    let p = path.replace('/', "\\").to_ascii_lowercase();
    if !p.contains("\\steamapps\\common\\") {
        return false;
    }
    let file = p.rsplit('\\').next().unwrap_or("");
    !(file.starts_with("wallpaper") || file.contains("crashhandler") || file.contains("crashreport") || file.contains("redist") || file.starts_with("vc_") || file.starts_with("dxsetup") || file.starts_with("unitycrash"))
}

/// Oyun modu durum makinesi: Otomatik kipte girişte hemen, çıkışta `EXIT_AFTER` sonra döner.
pub struct Machine {
    pub active: bool,
    last_true: Option<Instant>,
}

impl Machine {
    pub fn new() -> Machine {
        Machine { active: false, last_true: None }
    }

    /// Yeni durum değiştiyse `Some(yeni)`.
    pub fn update(&mut self, mode: Mode, cond_now: bool, now: Instant) -> Option<bool> {
        let want = match mode {
            Mode::On => true,
            Mode::Off => false,
            Mode::Auto => {
                if cond_now {
                    self.last_true = Some(now);
                    true
                } else {
                    // Çıkış gecikmesi: son koşuldan beri EXIT_AFTER dolmadıysa oyunda say.
                    self.active && self.last_true.is_some_and(|t| now.duration_since(t) < EXIT_AFTER)
                }
            }
        };
        if mode != Mode::Auto {
            self.last_true = None;
        }
        if want != self.active {
            self.active = want;
            Some(want)
        } else {
            None
        }
    }
}

impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}

/// Windows yoklaması: (D3D tam ekran/meşgul/sunum kipi mi, çalışan oyun süreci var mı).
#[cfg(windows)]
pub fn probe(list: &[String]) -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    };
    // SAFETY: yalnız sorgu.
    let state_hit = unsafe {
        match SHQueryUserNotificationState() {
            Ok(s) => s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_BUSY || s == QUNS_PRESENTATION_MODE,
            Err(_) => false,
        }
    };
    if state_hit {
        return true;
    }
    let mut hit = false;
    // SAFETY: anlık görüntü tutamağı aşağıda kapatılır; yapı boyutu ayarlı.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        let mut steam_check: Vec<u32> = Vec::new();
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            if is_listed(&name, list) {
                hit = true;
                break;
            }
            // Steam oyunları: yalnız "bilinen oyun klasörü" kontrolü için aday süreç kimlikleri.
            if name.to_ascii_lowercase().ends_with(".exe") && e.th32ProcessID > 4 {
                steam_check.push(e.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
        if !hit {
            hit = steam_check.into_iter().any(|pid| exe_path(pid).is_some_and(|p| is_steam_game_path(&p)));
        }
    }
    hit
}

#[cfg(windows)]
fn exe_path(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    use windows::core::PWSTR;
    // SAFETY: tutamak kapatılır; tampon yeterli büyüklükte.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kosul_ve_liste() {
        let l = vec!["cs2.exe".to_string(), "GTA5.exe".to_string()];
        assert!(is_listed("CS2.EXE", &l) && is_listed("gta5.exe", &l) && !is_listed("notepad.exe", &l));
    }

    #[test]
    fn steam_yolu() {
        assert!(is_steam_game_path("C:\\Program Files (x86)\\Steam\\steamapps\\common\\Half-Life\\hl.exe"));
        assert!(is_steam_game_path("D:/SteamLibrary/steamapps/common/Game/Game.exe"));
        assert!(!is_steam_game_path("C:\\Program Files (x86)\\Steam\\steam.exe"));
        assert!(!is_steam_game_path("C:\\Program Files (x86)\\Steam\\steamapps\\common\\Wallpaper Engine\\bin\\wallpaper32.exe"));
        assert!(!is_steam_game_path("C:\\x\\steamapps\\common\\G\\UnityCrashHandler64.exe"));
    }

    #[test]
    fn otomatik_giris_hemen_cikis_10_sn_sonra() {
        let mut m = Machine::new();
        let t0 = Instant::now();
        assert_eq!(m.update(Mode::Auto, false, t0), None);
        assert_eq!(m.update(Mode::Auto, true, t0 + Duration::from_secs(5)), Some(true));
        assert_eq!(m.update(Mode::Auto, false, t0 + Duration::from_secs(10)), None); // 5 sn
        assert_eq!(m.update(Mode::Auto, false, t0 + Duration::from_secs(14)), None); // 9 sn
        assert_eq!(m.update(Mode::Auto, true, t0 + Duration::from_secs(15)), None); // koşul geri geldi
        assert_eq!(m.update(Mode::Auto, false, t0 + Duration::from_secs(24)), None); // 9 sn
        assert_eq!(m.update(Mode::Auto, false, t0 + Duration::from_secs(26)), Some(false));
    }

    #[test]
    fn her_zaman_acik_ve_kapali() {
        let mut m = Machine::new();
        let t0 = Instant::now();
        assert_eq!(m.update(Mode::On, false, t0), Some(true));
        assert_eq!(m.update(Mode::On, false, t0 + Duration::from_secs(60)), None);
        assert_eq!(m.update(Mode::Off, true, t0 + Duration::from_secs(61)), Some(false));
        assert_eq!(m.update(Mode::Off, true, t0 + Duration::from_secs(66)), None);
        // Kapalıdan otomatiğe: koşul yoksa girmez
        assert_eq!(m.update(Mode::Auto, false, t0 + Duration::from_secs(70)), None);
    }

    #[test]
    fn acik_kipten_otomatige_gecince_10_sn_bekler_degil_hemen_cikar() {
        // Açık kipte oyunda sayıldı; otomatiğe dönünce koşul yoksa (last_true yok) çıkılır.
        let mut m = Machine::new();
        let t0 = Instant::now();
        m.update(Mode::On, false, t0);
        assert_eq!(m.update(Mode::Auto, false, t0 + Duration::from_secs(1)), Some(false));
    }
}
