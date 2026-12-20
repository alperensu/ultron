//! "Hey Ultron" için Ultron penceresi (Claude Code) yoksa yeni bir tane başlatma.
//!
//! YALNIZ uyandırma tetiğinde çalışır; Alt+Space (kısa basış ya da basılı tutma) hiçbir koşulda
//! Claude başlatmaz. Komut satırları ve metin günlüğe yazılmaz (yalnız "başlatıldı/zaten açık"). Açık oturum tespiti YALNIZ Ultron penceresiyle yapılır (bkz. `ultron`)..

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Aynı başlatmanın tekrarlanmaması için en az bekleme.
pub const THROTTLE_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Ayar kapalı ya da tetik uyandırma değil.
    Skip,
    AlreadyOpen,
    Throttled,
    Launch,
}

/// Başlatma kararı (saf). `via_wake`: tetik "Hey Ultron" mu (Alt+Space için her zaman false → asla başlatmaz).
/// `open`: Ultron penceresi şu an açık mı (başka claude.exe süreçleri sayılmaz).
pub fn plan(enabled: bool, via_wake: bool, open: bool, ms_since_last_launch: Option<u64>) -> Plan {
    if !enabled || !via_wake {
        return Plan::Skip;
    }
    if open {
        return Plan::AlreadyOpen;
    }
    if ms_since_last_launch.is_some_and(|ms| ms < THROTTLE_MS) {
        return Plan::Throttled;
    }
    Plan::Launch
}

/// Windows Terminal argümanları: ayrı, kabuk dizesi birleştirmesiz. Adlandırılmış pencere + sabit başlık "Ultron".
pub fn wt_args(window: &str, dir: &Path, claude: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-w"),
        OsString::from(window),
        OsString::from("--title"),
        OsString::from(crate::ultron::TITLE),
        OsString::from("--suppressApplicationTitle"),
        OsString::from("-d"),
        dir.as_os_str().to_os_string(),
        claude.as_os_str().to_os_string(),
    ]
}

/// Yedek: yeni konsol penceresi, başlığı STARTUPINFO ile "Ultron". Başarıyı döndürür.
fn spawn_console(claude: &Path, dir: &Path) -> bool {
    use windows::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};
    use windows::core::{PCWSTR, PWSTR};
    let app = crate::sys::wide(&claude.to_string_lossy());
    let mut cmd = crate::sys::wide(&format!("\"{}\"", claude.display()));
    let cwd = crate::sys::wide(&dir.to_string_lossy());
    let mut title = crate::sys::wide(crate::ultron::TITLE);
    // Ortam bloğu: mevcut ortam + Claude'un terminal başlığını değiştirmemesi için CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1.
    let mut env: Vec<u16> = Vec::new();
    for (k, v) in std::env::vars_os() {
        if k.to_string_lossy().eq_ignore_ascii_case("CLAUDE_CODE_DISABLE_TERMINAL_TITLE") {
            continue;
        }
        env.extend(k.to_string_lossy().encode_utf16());
        env.push('=' as u16);
        env.extend(v.to_string_lossy().encode_utf16());
        env.push(0);
    }
    env.extend("CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1".encode_utf16());
    env.push(0);
    env.push(0);
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, lpTitle: PWSTR(title.as_mut_ptr()), ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: tamponlar çağrı boyunca canlı ve NUL sonlu; tutamaklar hemen kapatılır.
    unsafe {
        match CreateProcessW(PCWSTR(app.as_ptr()), Some(PWSTR(cmd.as_mut_ptr())), None, None, false, CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT, Some(env.as_ptr() as *const core::ffi::c_void), PCWSTR(cwd.as_ptr()), &si, &mut pi) {
            Ok(()) => {
                let _ = windows::Win32::Foundation::CloseHandle(pi.hProcess);
                let _ = windows::Win32::Foundation::CloseHandle(pi.hThread);
                true
            }
            Err(e) => {
                log::warn!("claude konsolu başlatılamadı: {e}");
                false
            }
        }
    }
}

fn exe_ok(p: &Path) -> bool {
    p.is_absolute() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) && !p.to_string_lossy().contains(';')
}

/// Başlangıç klasörü güvenli mi? Mutlak olmalı ve Windows Terminal'in komut ayırıcısı `;` içermemeli.
pub fn dir_shape_ok(p: &Path) -> bool {
    p.is_absolute() && !p.to_string_lossy().contains(';')
}

/// Ayar değeri (boşsa serbest) geçerli bir başlangıç klasörü mü? Ayarlar penceresinde uyarı için.
pub fn cfg_dir_ok(cfg_dir: &str) -> bool {
    let d = cfg_dir.trim();
    d.is_empty() || (dir_shape_ok(Path::new(d)) && Path::new(d).is_dir())
}

/// Claude yolu: ayardaki yol (varsa) → `%USERPROFILE%\.local\bin\claude.exe` → PATH'te `claude.exe`.
pub fn resolve_claude(cfg_path: &str, userprofile: Option<&Path>, path_env: &str, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let cfg_path = cfg_path.trim();
    if !cfg_path.is_empty() {
        let p = PathBuf::from(cfg_path);
        // Yalnız mutlak yol ve var olan .exe; aksi halde varsayılanlara düş.
        if exe_ok(&p) && exists(&p) {
            return Some(p);
        }
        log::warn!("claude_path geçersiz (mutlak, var olan .exe olmalı); varsayılan kullanılıyor");
    }
    if let Some(up) = userprofile {
        let p = up.join(".local").join("bin").join("claude.exe");
        if exe_ok(&p) && exists(&p) {
            return Some(p);
        }
    }
    path_env.split(';').filter(|d| !d.trim().is_empty()).map(|d| Path::new(d.trim()).join("claude.exe")).find(|p| exe_ok(p) && exists(p))
}

/// Başlangıç klasörü: ayar (varsa ve mevcutsa) → `%USERPROFILE%\Documents` → `%USERPROFILE%`.
pub fn resolve_dir(cfg_dir: &str, userprofile: Option<&Path>, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let cfg_dir = cfg_dir.trim();
    if !cfg_dir.is_empty() {
        let p = Path::new(cfg_dir);
        if dir_shape_ok(p) && exists(p) {
            return Some(PathBuf::from(cfg_dir));
        }
        log::warn!("claude_start_dir geçersiz (mutlak, var olan, ';' içermeyen klasör olmalı); varsayılan kullanılıyor");
    }
    let up = userprofile?;
    let docs = up.join("Documents");
    let d = if exists(&docs) { docs } else { up.to_path_buf() };
    dir_shape_ok(&d).then_some(d)
}

/// Claude Code'u yeni bir terminalde başlatır (wt.exe; yoksa yeni konsol). Başarıyı döndürür.
pub fn launch(cfg_claude_path: &str, cfg_dir: &str) -> Option<PathBuf> {
    use std::process::{Command, Stdio};
    let userprofile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let path_env = std::env::var("PATH").unwrap_or_default();
    let exists = |p: &Path| p.exists();
    let Some(claude) = resolve_claude(cfg_claude_path, userprofile.as_deref(), &path_env, &exists) else {
        log::warn!("claude bulunamadı; başlatılamadı");
        return None;
    };
    let Some(dir) = resolve_dir(cfg_dir, userprofile.as_deref(), &exists) else {
        log::warn!("claude başlangıç klasörü bulunamadı; başlatılamadı");
        return None;
    };
    // Her başlatma BENZERSİZ adlı yeni pencere açar: eski "ultron" adlı pencerenin (artık sekmeler) içine sekme eklenmez;
    // yeni pencere önce/sonra farkıyla bulunur.
    let window = format!("ultron-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()));
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let wt = local
        .map(|l| l.join("Microsoft").join("WindowsApps").join("wt.exe"))
        .filter(|p| p.exists());
    // Yalnız App Execution Alias (%LOCALAPPDATA%\\Microsoft\\WindowsApps\\wt.exe): penceresinin sahibi güvenilen Program Files\\WindowsApps
    // WindowsTerminal.exe olur. PATH'teki rastgele wt.exe kullanılmaz; yoksa güvenilen konsol (conhost) yedeği.
    let started = match wt {
        Some(wt) => match Command::new(wt).args(wt_args(&window, &dir, &claude)).env("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(_) => true,
            Err(e) => {
                log::warn!("wt başlatılamadı: {e}; konsol yedeği deneniyor");
                spawn_console(&claude, &dir)
            }
        },
        None => spawn_console(&claude, &dir),
    };
    started.then_some(claude)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_space_hicbir_kosulda_baslatmaz() {
        for open in [false, true] {
            for last in [None, Some(100_000)] {
                assert_eq!(plan(true, false, open, last), Plan::Skip);
            }
        }
    }

    #[test]
    fn karar_tablosu() {
        assert_eq!(plan(false, true, false, None), Plan::Skip, "ayar kapalı");
        assert_eq!(plan(true, true, true, None), Plan::AlreadyOpen);
        assert_eq!(plan(true, true, false, None), Plan::Launch);
        assert_eq!(plan(true, true, false, Some(5_000)), Plan::Throttled, "30 sn içinde ikinci başlatma yok");
        assert_eq!(plan(true, true, false, Some(30_000)), Plan::Launch);
    }

    #[test]
    fn argumanlar_ayri_ve_kabuksuz() {
        let a = wt_args("ultron-1", Path::new(r"C:\Users\A B\Documents"), Path::new(r"C:\Users\A B\.local\bin\claude.exe"));
        assert_eq!(a.len(), 8);
        assert_eq!(&a[..5], ["-w", "ultron-1", "--title", "Ultron", "--suppressApplicationTitle"]);
        assert_eq!(a[5], "-d");
        assert_eq!(a[6], r"C:\Users\A B\Documents");
        assert_eq!(a[7], r"C:\Users\A B\.local\bin\claude.exe");
    }

    #[test]
    fn guvensiz_yollar_reddedilir() {
        let up = PathBuf::from(r"C:\Users\A");
        let all = |_: &Path| true;
        // `;` wt'de komut ayırıcıdır: varsayılana düşer.
        assert_eq!(resolve_dir(r"C:\work;calc.exe", Some(&up), &all), Some(PathBuf::from(r"C:\Users\A\Documents")));
        // Göreli klasör reddedilir.
        assert_eq!(resolve_dir(r"work", Some(&up), &all), Some(PathBuf::from(r"C:\Users\A\Documents")));
        assert_eq!(resolve_dir(r"D:\proje", Some(&up), &all), Some(PathBuf::from(r"D:\proje")));
        // Varsayılan klasörün kendisi `;` içeriyorsa başlatma yok.
        assert_eq!(resolve_dir("", Some(Path::new(r"C:\a;b")), &all), None);
        // claude yolu: göreli, .exe olmayan ve `;` içeren yol reddedilir.
        for bad in [r"claude.exe", r"C:\x\claude.cmd", r"C:\x;y\claude.exe"] {
            assert_eq!(resolve_claude(bad, Some(&up), "", &|p| p.ends_with("claude.exe") && p.starts_with(r"C:\Users\A")), Some(PathBuf::from(r"C:\Users\A\.local\bin\claude.exe")), "{bad}");
        }
        // Varsayılan profil yolu ya da PATH girdisi `;` içeremez (zaten PATH `;` ile bölünür) ve mutlak olmalı.
        assert_eq!(resolve_claude("", Some(Path::new(r"C:\a;b")), "", &|_| true), None);
        assert_eq!(resolve_claude("", None, r"rel\bin", &|_| true), None);
        assert!(cfg_dir_ok(""));
        assert!(!cfg_dir_ok(r"C:\a;b"));
    }

    #[test]
    fn yol_cozumleme_sirasi() {
        let up = PathBuf::from(r"C:\Users\A");
        let exists = |p: &Path| {
            let s = p.to_string_lossy().to_string();
            s == r"C:\Users\A\.local\bin\claude.exe" || s == r"D:\bin\claude.exe" || s == r"C:\Users\A\Documents" || s == r"E:\custom\claude.exe"
        };
        assert_eq!(resolve_claude(r"E:\custom\claude.exe", Some(&up), "", &exists), Some(PathBuf::from(r"E:\custom\claude.exe")));
        assert_eq!(resolve_claude("", Some(&up), "", &exists), Some(PathBuf::from(r"C:\Users\A\.local\bin\claude.exe")));
        assert_eq!(resolve_claude(r"Z:\yok\claude.exe", None, r"C:\x;D:\bin;", &exists), Some(PathBuf::from(r"D:\bin\claude.exe")));
        assert_eq!(resolve_claude("", None, r"C:\x", &exists), None);
        assert_eq!(resolve_dir("", Some(&up), &exists), Some(PathBuf::from(r"C:\Users\A\Documents")));
        assert_eq!(resolve_dir(r"Q:\yok", Some(&up), &|_| false), Some(up.clone()));
    }

    /// `fn <ad>(` ile başlayan işlevin gövde aralığı (sonraki `\n    fn ` ya da dosya sonuna kadar).
    fn body<'a>(src: &'a str, name: &str) -> (usize, usize, &'a str) {
        let start = src.find(&format!("fn {name}(")).expect("işlev var");
        let end = src[start + 1..].find("\n    fn ").map(|e| start + 1 + e).unwrap_or(src.len());
        (start, end, &src[start..end])
    }

    #[test]
    fn yalniz_on_wake_baslatir() {
        // Kaynak denetimi: gerçek başlatma çağrısı yalnız `maybe_launch_claude` içinde, o da yalnız `on_wake`'ten çağrılır.
        // (Alt+Space yolları — on_hotkey/begin_recording — Claude başlatamaz.)
        let src = include_str!("app.rs");
        assert_eq!(src.matches("claude_launch::launch(").count(), 1);
        let (ls, le, _) = body(src, "maybe_launch_claude");
        let call = src.find("claude_launch::launch(").unwrap();
        assert!(call > ls && call < le);
        assert_eq!(src.matches("self.maybe_launch_claude()").count(), 1, "tek çağrı noktası");
        let (_, _, wake_body) = body(src, "on_wake");
        assert!(wake_body.contains("self.maybe_launch_claude()"));
        // Ve içeride tetik uyandırma değilse hiçbir şey yapılmaz.
        let (_, _, mb) = body(src, "maybe_launch_claude");
        assert!(mb.contains("!self.rec_via_wake"));
    }
}
