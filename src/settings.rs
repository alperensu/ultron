//! Ayarlar penceresi: tarayıcısız, yerel Win32 denetimleriyle. Yalnız açıkken vardır.

use crate::app::Event;
use crate::config::{self, Config, OverlayPos};
use crate::sys::wide;
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_BTNFACE, CreateFontW, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, DeleteObject, GetSysColorBrush, HFONT, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{ICC_TAB_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, NMHDR, TCIF_TEXT, TCITEMW};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

pub struct Init {
    pub cfg: Config,
    pub mics: Vec<String>,
    pub models: Vec<String>,
    pub tx: Sender<Event>,
}

struct Ctl {
    hwnd: isize,
    font: isize,
    ctrl: isize,
    alt: isize,
    shift: isize,
    win: isize,
    key: isize,
    mic: isize,
    model: isize,
    dl: isize,
    lang: isize,
    idle: isize,
    pos: isize,
    theme: isize,
    wuth: isize,
    size: isize,
    opac: isize,
    opac_list: Vec<u8>,
    dens: isize,
    cdown: isize,
    sfx: isize,
    auto: isize,
    tab: isize,
    pages: Vec<(isize, usize)>,
    hint: isize,
    rules: isize,
    cdir: isize,
    wake: isize,
    launch: isize,
    wauto: isize,
    vsend: isize,
    sens: isize,
    autoend: isize,
    silence: isize,
    send: isize,
    gmode: isize,
    gprocs: isize,
    cfg: Config,
    mics: Vec<String>,
    models: Vec<String>,
    keys: Vec<String>,
    /// Her denetimin mantıksal (96 dpi) yeri: DPI değişince yeniden ölçeklemek için.
    items: Vec<Placed>,
    tx: Sender<Event>,
}

static STATE: Mutex<Option<Ctl>> = Mutex::new(None);

/// Sekme sayfasının arka plan rengi (COLORREF) ve fırçası; 0 = henüz örneklenmedi (pencere rengi kullanılır).
static PAGE_COLOR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static PAGE_BRUSH: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Sekme denetiminin boş bir sayfa köşesinden gerçek sayfa rengini okur; etiket/onay kutusu arka planları buna eşitlenir.
fn sample_page_color(hwnd: HWND, tab: HWND) {
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, GetDC, GetPixel, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RedrawWindow, ReleaseDC, UpdateWindow};
    // SAFETY: kendi pencerelerimiz; DC aşağıda bırakılır.
    unsafe {
        let _ = UpdateWindow(hwnd);
        let mut rc = RECT::default();
        let _ = GetClientRect(tab, &mut rc);
        let dc = GetDC(Some(tab));
        let px = GetPixel(dc, rc.right - 16, rc.bottom - 16);
        ReleaseDC(Some(tab), dc);
        if px.0 == 0xFFFF_FFFF {
            return;
        }
        let brush = CreateSolidBrush(px);
        PAGE_COLOR.store(px.0 | 0x0100_0000, std::sync::atomic::Ordering::SeqCst);
        let old = PAGE_BRUSH.swap(brush.0 as isize, std::sync::atomic::Ordering::SeqCst);
        if old != 0 {
            let _ = DeleteObject(HGDIOBJ(old as *mut _));
        }
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN);
    }
}

const ID_SAVE: i32 = 1; // IDOK
const ID_CANCEL: i32 = 2; // IDCANCEL
const ID_DOWNLOAD: i32 = 1003;
const ID_DICT: i32 = 1004;
const ID_TAB: i32 = 1200;

/// Seçili sayfanın denetimlerini gösterir, diğerlerini gizler.
fn show_page(pages: &[(isize, usize)], sel: usize) {
    for &(c, p) in pages {
        // SAFETY: kendi denetimlerimiz.
        unsafe {
            let _ = ShowWindow(h(c), if p == sel { SW_SHOW } else { SW_HIDE });
        }
    }
}

fn h(v: isize) -> HWND {
    HWND(v as *mut _)
}

fn hv(w: HWND) -> isize {
    w.0 as isize
}

/// Açık ayar penceresinin tutamağı (IsDialogMessage için).
pub fn current_hwnd() -> Option<HWND> {
    STATE.lock().as_ref().map(|s| h(s.hwnd))
}

fn style(bits: u32) -> WINDOW_STYLE {
    WINDOW_STYLE(bits)
}

/// (denetim tutamağı, x, y, genişlik, yükseklik) — mantıksal px.
type Placed = (isize, i32, i32, i32, i32);

struct Maker {
    parent: HWND,
    scale: f32,
    font: HFONT,
    items: std::cell::RefCell<Vec<Placed>>,
    /// Şu an oluşturulan denetimlerin sayfası (`usize::MAX`: sayfasız).
    page: std::cell::Cell<usize>,
    /// (denetim, sayfa): sekme değişince göster/gizle.
    pages: std::cell::RefCell<Vec<(isize, usize)>>,
}

impl Maker {
    fn px(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }

    #[allow(clippy::too_many_arguments)]
    fn make(&self, class: PCWSTR, text: &str, extra: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32) -> HWND {
        let t = wide(text);
        let base = WS_CHILD.0 | WS_VISIBLE.0;
        // SAFETY: geçerli üst pencere ve NUL sonlu dizgeler.
        let c = unsafe {
            let inst = GetModuleHandleW(None).ok();
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR(t.as_ptr()),
                style(base | extra),
                self.px(x),
                self.px(y),
                self.px(wd),
                self.px(ht),
                Some(self.parent),
                Some(HMENU(id as isize as *mut _)),
                inst.map(|m| m.into()),
                None,
            )
            .unwrap_or_default()
        };
        // SAFETY: yazı tipi tutamağı geçerli.
        unsafe {
            SendMessageW(c, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
        }
        self.items.borrow_mut().push((hv(c), x, y, wd, ht));
        if self.page.get() != usize::MAX {
            self.pages.borrow_mut().push((hv(c), self.page.get()));
        }
        c
    }

    fn label(&self, text: &str, x: i32, y: i32, wd: i32) -> HWND {
        self.make(w!("STATIC"), text, 0x200u32, x, y, wd, 22, -1)
    }

    fn check(&self, text: &str, x: i32, y: i32, wd: i32, id: i32) -> HWND {
        self.make(w!("BUTTON"), text, WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32, x, y, wd, 22, id)
    }

    fn combo(&self, x: i32, y: i32, wd: i32, id: i32) -> HWND {
        self.make(
            w!("COMBOBOX"),
            "",
            WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
            x,
            y,
            wd,
            240,
            id,
        )
    }
}

fn combo_add(c: HWND, text: &str) {
    let t = wide(text);
    // SAFETY: t yaşadığı sürece geçerli.
    unsafe {
        SendMessageW(c, CB_ADDSTRING, None, Some(LPARAM(t.as_ptr() as isize)));
    }
}

fn combo_sel(c: HWND, i: usize) {
    // SAFETY: basit ileti.
    unsafe {
        SendMessageW(c, CB_SETCURSEL, Some(WPARAM(i)), None);
    }
}

fn combo_get(c: HWND) -> Option<usize> {
    // SAFETY: basit ileti.
    let r = unsafe { SendMessageW(c, CB_GETCURSEL, None, None) }.0;
    if r < 0 { None } else { Some(r as usize) }
}

fn set_check(c: HWND, on: bool) {
    // SAFETY: basit ileti.
    unsafe {
        SendMessageW(c, BM_SETCHECK, Some(WPARAM(if on { 1 } else { 0 })), None);
    }
}

fn get_check(c: HWND) -> bool {
    // SAFETY: basit ileti.
    unsafe { SendMessageW(c, BM_GETCHECK, None, None) }.0 == 1
}

fn get_text(c: HWND) -> String {
    // SAFETY: uzunluk sorgulanır, tampon ona göre ayrılır.
    let len = unsafe { GetWindowTextLengthW(c) }.max(0) as usize;
    let mut buf = vec![0u16; len + 1];
    // SAFETY: tampon `len + 1` birim.
    let n = unsafe { GetWindowTextW(c, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn get_text_big(c: HWND) -> String {
    let mut buf = vec![0u16; 8192];
    // SAFETY: tampon yeterli.
    let n = unsafe { GetWindowTextW(c, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

const THEMES: [(&str, &str); 4] = [("JARVIS (mavi)", "jarvis"), ("Ultron (kırmızı)", "ultron"), ("Minimal (beyaz/gri)", "minimal"), ("Neon (mor/camgöbeği)", "neon")];
const SIZES: [(&str, &str); 3] = [("Küçük", "kucuk"), ("Orta", "orta"), ("Büyük", "buyuk")];
const OPACITIES: [u8; 5] = [60, 70, 80, 90, 100];
const DENSITIES: [(&str, &str); 3] = [("Sade (düşük CPU)", "sade"), ("Normal", "normal"), ("Canlı", "canli")];
const SENS: [(&str, &str); 3] = [("Düşük", "dusuk"), ("Orta", "orta"), ("Yüksek", "yuksek")];
const GMODES: [(&str, &str); 3] = [("Otomatik", "otomatik"), ("Her zaman açık", "acik"), ("Kapalı", "kapali")];

const LANGS: [(&str, &str); 3] = [("Türkçe (tr)", "tr"), ("İngilizce (en)", "en"), ("Otomatik algıla", "auto")];

/// Pencereyi açar; zaten açıksa öne getirir.
pub fn open(init: Init) {
    if let Some(s) = STATE.lock().as_ref() {
        // SAFETY: açık pencere öne getirilir.
        unsafe {
            let _ = ShowWindow(h(s.hwnd), SW_RESTORE);
            let _ = SetForegroundWindow(h(s.hwnd));
        }
        return;
    }
    if let Err(e) = create(init) {
        log::error!("ayar penceresi açılamadı: {e}");
    }
}

fn create(init: Init) -> anyhow::Result<()> {
    // SAFETY: standart pencere sınıfı kaydı ve oluşturma.
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = w!("FisiltiAyarlar");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            ..Default::default()
        };
        RegisterClassW(&wc); // zaten kayıtlıysa hata verir, önemsiz

        let title = wide("Fısıltı — Ayarlar");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            0,
            0,
            400,
            300,
            None,
            None,
            Some(inst.into()),
            None,
        )?;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let scale = dpi as f32 / 96.0;
        let font = make_font(dpi);
        let m = Maker { parent: hwnd, scale, font, items: Default::default(), page: std::cell::Cell::new(usize::MAX), pages: Default::default() };
        let cfg = &init.cfg;
        let keys = config::key_choices();

        let lx = 16;
        let cx = 132;
        const Y0: i32 = 48;
        const TAB_H: i32 = 410;

        // Sekme denetimi (sayfa dışı; en altta kalır, denetimler üstüne gelir).
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_TAB_CLASSES };
        let _ = InitCommonControlsEx(&icc);
        let c_tab = m.make(w!("SysTabControl32"), "", WS_TABSTOP.0 | WS_CLIPSIBLINGS.0, 8, 8, 424, TAB_H, ID_TAB);
        for (i, name) in ["Dikte", "Uyandırma", "Oyun modu", "Görünüm", "Genel"].iter().enumerate() {
            let mut t = wide(name);
            let item = TCITEMW { mask: TCIF_TEXT, pszText: windows::core::PWSTR(t.as_mut_ptr()), ..Default::default() };
            SendMessageW(c_tab, 0x133E, Some(WPARAM(i)), Some(LPARAM(&item as *const _ as isize)));
        }

        // ---- Sayfa 0: Dikte
        m.page.set(0);
        let mut y = Y0;
        m.label("Kısayol:", lx, y, 112);
        let c_ctrl = m.check("Ctrl", cx, y, 48, 1101);
        let c_alt = m.check("Alt", cx + 50, y, 44, 1102);
        let c_shift = m.check("Shift", cx + 96, y, 54, 1103);
        let c_win = m.check("Win", cx + 152, y, 48, 1104);
        let c_key = m.combo(cx + 202, y, 84, 1105);
        set_check(c_ctrl, cfg.hotkey.ctrl);
        set_check(c_alt, cfg.hotkey.alt);
        set_check(c_shift, cfg.hotkey.shift);
        set_check(c_win, cfg.hotkey.win);
        for k in &keys {
            combo_add(c_key, k);
        }
        combo_sel(c_key, keys.iter().position(|k| k.eq_ignore_ascii_case(&cfg.hotkey.key)).unwrap_or(0));

        y += 38;
        m.label("Mikrofon:", lx, y, 112);
        let c_mic = m.combo(cx, y, 286, 1106);
        combo_add(c_mic, "(Varsayılan mikrofon)");
        for d in &init.mics {
            combo_add(c_mic, d);
        }
        combo_sel(c_mic, init.mics.iter().position(|d| *d == cfg.microphone).map(|i| i + 1).unwrap_or(0));

        y += 38;
        m.label("Model:", lx, y, 112);
        let c_model = m.combo(cx, y, 162, 1107);
        let mut models = init.models.clone();
        if !models.contains(&cfg.model) {
            models.insert(0, cfg.model.clone());
        }
        for d in &models {
            combo_add(c_model, d);
        }
        combo_sel(c_model, models.iter().position(|d| *d == cfg.model).unwrap_or(0));
        let c_dl = m.make(w!("BUTTON"), "Turbo'yu indir", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, cx + 168, y - 1, 118, 24, ID_DOWNLOAD);
        if crate::stt::default_model_ok(&config::models_dir().join(config::DEFAULT_MODEL)) {
            let _ = EnableWindow(c_dl, false);
        }

        y += 38;
        m.label("Dil:", lx, y, 112);
        let c_lang = m.combo(cx, y, 286, 1108);
        for (label, _) in LANGS {
            combo_add(c_lang, label);
        }
        combo_sel(c_lang, LANGS.iter().position(|(_, c)| *c == cfg.language).unwrap_or(0));

        y += 38;
        m.label("Boşta bekleme (dk):", lx, y, 116);
        let c_idle = m.make(w!("EDIT"), &cfg.idle_unload_minutes.to_string(), WS_TABSTOP.0 | WS_BORDER.0 | ES_NUMBER as u32 | ES_AUTOHSCROLL as u32, cx, y, 60, 22, 1109);
        SendMessageW(c_idle, 0xC5u32, Some(WPARAM(4)), None);
        m.label("(0 = modeli hiç çıkarma)", cx + 68, y, 200);

        y += 36;
        let c_autoend = m.check("Konuşma bitince kendiliğinden yaz", lx, y, 250, 1114);
        set_check(c_autoend, cfg.auto_end);
        m.label("Sessizlik (sn):", cx + 140, y, 90);
        let c_silence = m.make(w!("EDIT"), &format!("{:.1}", cfg.silence_secs), WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32, cx + 234, y, 52, 22, 1115);
        SendMessageW(c_silence, 0xC5u32, Some(WPARAM(4)), None);

        y += 31;
        let c_send = m.check("Yazdıktan sonra Enter gönder (otomatik Enter)", lx, y, 400, 1116);
        set_check(c_send, cfg.auto_send);

        y += 31;
        let c_vsend = m.check("Sesli 'gönder' komutu (\"gönder\", \"mesajı gönder\", \"enter'a bas\")", lx, y, 400, 1120);
        set_check(c_vsend, cfg.voice_send);

        y += 31;
        let c_hint = m.check("Kişisel sözlük ipucu (Whisper'a kelime ipucu ver)", lx, y, 400, 1121);
        set_check(c_hint, cfg.dict_hint);

        y += 31;
        let c_rules = m.check("Sözlük düzeltme kuralları (yanlış => doğru)", lx, y, 290, 1122);
        set_check(c_rules, cfg.dict_rules);
        m.make(w!("BUTTON"), "Sözlüğü düzenle", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, lx + 296, y - 2, 112, 26, ID_DICT);

        // ---- Sayfa 1: Uyandırma
        m.page.set(1);
        let mut y = Y0;
        let c_wake = m.check("Hey Ultron ile dinle", lx, y, 200, 1112);
        set_check(c_wake, cfg.wake_word_enabled);
        m.label("Hassasiyet:", cx + 110, y, 70);
        let c_sens = m.combo(cx + 184, y, 102, 1113);
        for (label, _) in SENS {
            combo_add(c_sens, label);
        }
        combo_sel(c_sens, SENS.iter().position(|(_, c)| *c == cfg.wake_sensitivity).unwrap_or(1));

        y += 38;
        let c_launch = m.check("Hey Ultron: Ultron penceresi yoksa aç", lx, y, 408, 1119);
        set_check(c_launch, cfg.wake_launch_claude);
        y += 22;
        m.label("Kapalıysa yalnız açık Ultron penceresine yazar; yoksa tepsiden alınır.", lx + 18, y, 390);

        y += 30;
        let c_wauto = m.check("Hey Ultron metninden sonra Enter'a bas", lx, y, 408, 1131);
        set_check(c_wauto, cfg.wake_auto_send);

        y += 34;
        m.label("Claude başlangıç klasörü (boşsa Belgelerim):", lx, y, 400);
        y += 24;
        let c_cdir = m.make(w!("EDIT"), &cfg.claude_start_dir, WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32, lx, y, 408, 22, 1123);
        y += 34;
        m.label("Hey Ultron yalnız mikrofon açıkken çalışır; oyun modunda kapanır.", lx, y, 408);

        // ---- Sayfa 2: Oyun modu
        m.page.set(2);
        let mut y = Y0;
        m.label("Oyun modu:", lx, y, 112);
        let c_gmode = m.combo(cx, y, 286, 1117);
        for (label, _) in GMODES {
            combo_add(c_gmode, label);
        }
        combo_sel(c_gmode, GMODES.iter().position(|(_, c)| *c == cfg.game_mode).unwrap_or(0));

        y += 34;
        m.label("Oyun süreçleri (her satıra bir .exe):", lx, y, 400);
        y += 24;
        let gp = cfg.game_processes.join("\r\n");
        let c_gprocs = m.make(
            w!("EDIT"),
            &gp,
            WS_TABSTOP.0 | WS_BORDER.0 | WS_VSCROLL.0 | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_WANTRETURN as u32,
            lx,
            y,
            408,
            200,
            1118,
        );

        // ---- Sayfa 3: Görünüm (konuşurken çıkan gösterge)
        m.page.set(3);
        let mut y = Y0;
        m.label("Tema:", lx, y, 112);
        let c_theme = m.combo(cx, y, 286, 1124);
        for (label, _) in THEMES {
            combo_add(c_theme, label);
        }
        combo_sel(c_theme, THEMES.iter().position(|(_, c)| *c == cfg.hud_theme).unwrap_or(0));

        y += 34;
        let c_wuth = m.check("Hey Ultron ile tetiklenince Ultron teması", lx, y, 400, 1125);
        set_check(c_wuth, cfg.wake_ultron_theme);

        y += 38;
        m.label("Boyut:", lx, y, 112);
        let c_size = m.combo(cx, y, 286, 1126);
        for (label, _) in SIZES {
            combo_add(c_size, label);
        }
        combo_sel(c_size, SIZES.iter().position(|(_, c)| *c == cfg.hud_size).unwrap_or(1));

        y += 38;
        m.label("Saydamlık:", lx, y, 112);
        let c_opac = m.combo(cx, y, 286, 1127);
        // Listede olmayan geçerli değer (ör. elle yazılmış %75) korunur: seçeneğe eklenir.
        let mut opac_list: Vec<u8> = OPACITIES.to_vec();
        if !opac_list.contains(&cfg.hud_opacity) {
            opac_list.push(cfg.hud_opacity);
            opac_list.sort_unstable();
        }
        for p in &opac_list {
            combo_add(c_opac, &format!("%{p}"));
        }
        combo_sel(c_opac, opac_list.iter().position(|p| *p == cfg.hud_opacity).unwrap_or(opac_list.len() - 1));

        y += 38;
        m.label("Animasyon:", lx, y, 112);
        let c_dens = m.combo(cx, y, 286, 1128);
        for (label, _) in DENSITIES {
            combo_add(c_dens, label);
        }
        combo_sel(c_dens, DENSITIES.iter().position(|(_, c)| *c == cfg.hud_density).unwrap_or(1));

        y += 38;
        m.label("Katman konumu:", lx, y, 112);
        let c_pos = m.combo(cx, y, 286, 1110);
        combo_add(c_pos, "Altta");
        combo_add(c_pos, "Üstte");
        combo_sel(c_pos, if cfg.overlay_position == OverlayPos::Top { 1 } else { 0 });

        y += 34;
        let c_cdown = m.check("Sessizlik geri sayımı (otomatik bitişte kalan süre halkası)", lx, y, 408, 1129);
        set_check(c_cdown, cfg.countdown_ring);

        y += 31;
        let c_sfx = m.check("Ses efektleri (başlama/bitiş tonu; oyun modunda çalmaz)", lx, y, 408, 1130);
        set_check(c_sfx, cfg.sound_effects);

        // ---- Sayfa 4: Genel
        m.page.set(4);
        let y = Y0;
        let c_auto = m.check("Windows ile başlat", cx, y, 286, 1111);
        set_check(c_auto, cfg.start_with_windows);

        // ---- Düğmeler (sayfalardan bağımsız)
        m.page.set(usize::MAX);
        let y = 8 + TAB_H + 12;
        m.make(w!("BUTTON"), "Kaydet", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, cx + 110, y, 84, 26, ID_SAVE);
        m.make(w!("BUTTON"), "İptal", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, cx + 202, y, 84, 26, ID_CANCEL);
        let y = y + 26 + 16;
        show_page(&m.pages.borrow(), 0);

        // İstemci alanı 440 x y (96 dpi) olacak şekilde pencereyi boyutlandır ve ortala.
        let mut rc = RECT { left: 0, top: 0, right: m.px(440), bottom: m.px(y) };
        let _ = AdjustWindowRectExForDpi(&mut rc, WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, false, WINDOW_EX_STYLE(0), dpi);
        let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let _ = SetWindowPos(hwnd, None, (sw - ww) / 2, (sh - wh) / 3, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);

        *STATE.lock() = Some(Ctl {
            hwnd: hv(hwnd),
            font: font.0 as isize,
            ctrl: hv(c_ctrl),
            alt: hv(c_alt),
            shift: hv(c_shift),
            win: hv(c_win),
            key: hv(c_key),
            mic: hv(c_mic),
            model: hv(c_model),
            dl: hv(c_dl),
            lang: hv(c_lang),
            idle: hv(c_idle),
            pos: hv(c_pos),
            theme: hv(c_theme),
            wuth: hv(c_wuth),
            size: hv(c_size),
            opac: hv(c_opac),
            opac_list,
            dens: hv(c_dens),
            cdown: hv(c_cdown),
            sfx: hv(c_sfx),
            auto: hv(c_auto),
            tab: hv(c_tab),
            pages: m.pages.take(),
            hint: hv(c_hint),
            rules: hv(c_rules),
            cdir: hv(c_cdir),
            wake: hv(c_wake),
            launch: hv(c_launch),
            wauto: hv(c_wauto),
            vsend: hv(c_vsend),
            sens: hv(c_sens),
            autoend: hv(c_autoend),
            silence: hv(c_silence),
            send: hv(c_send),
            gmode: hv(c_gmode),
            gprocs: hv(c_gprocs),
            cfg: init.cfg,
            mics: init.mics,
            models,
            keys,
            items: m.items.into_inner(),
            tx: init.tx,
        });
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        sample_page_color(hwnd, c_tab);
    }
    Ok(())
}

fn make_font(dpi: u32) -> HFONT {
    // SAFETY: yazı tipi oluşturma; sonuç çağıran tarafından silinir.
    unsafe {
        CreateFontW(
            -((9 * dpi as i32 + 36) / 72),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        )
    }
}

/// Pencere başka DPI'lı monitöre taşınınca: yazı tipini ve bütün denetimleri yeniden ölçekler.
fn on_dpi_changed(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
    let dpi = ((wparam.0 & 0xFFFF) as u32).max(96);
    let scale = dpi as f32 / 96.0;
    // Kilidi tutarken ileti gönderme: gerekenleri kopyala.
    let (items, old_font) = match STATE.lock().as_ref() {
        Some(s) => (s.items.clone(), s.font),
        None => return,
    };
    let font = make_font(dpi);
    // SAFETY: lparam, sistemin önerdiği geçerli RECT'e işaret eder; denetimler bu pencerenindir.
    unsafe {
        let r = &*(lparam.0 as *const RECT);
        let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        let px = |v: i32| (v as f32 * scale).round() as i32;
        for (c, x, y, w, ht) in items {
            let c = h(c);
            let _ = SetWindowPos(c, None, px(x), px(y), px(w), px(ht), SWP_NOZORDER | SWP_NOACTIVATE);
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
    }
    if let Some(s) = STATE.lock().as_mut() {
        s.font = font.0 as isize;
    }
    // SAFETY: eski yazı tipi artık hiçbir denetimde kullanılmıyor.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(old_font as *mut _));
    }
}

/// Model indirmesi bitti: model listesini yeniler, indirme düğmesini duruma göre açar/kapatır.
pub fn download_result() {
    let mut g = STATE.lock();
    let Some(s) = g.as_mut() else { return };
    let selected = combo_get(h(s.model)).and_then(|i| s.models.get(i).cloned()).unwrap_or_else(|| s.cfg.model.clone());
    let mut models = config::list_models();
    if !models.contains(&selected) {
        models.insert(0, selected.clone());
    }
    // SAFETY: kendi denetimlerimiz.
    unsafe {
        SendMessageW(h(s.model), CB_RESETCONTENT, None, None);
    }
    for d in &models {
        combo_add(h(s.model), d);
    }
    combo_sel(h(s.model), models.iter().position(|d| *d == selected).unwrap_or(0));
    s.models = models;
    let have = crate::stt::default_model_ok(&config::models_dir().join(config::DEFAULT_MODEL));
    // SAFETY: kendi denetimimiz.
    unsafe {
        let _ = EnableWindow(h(s.dl), !have);
    }
}

fn collect() -> Option<(Config, Config, Sender<Event>)> {
    let g = STATE.lock();
    let s = g.as_ref()?;
    let mut c = s.cfg.clone();
    c.hotkey.ctrl = get_check(h(s.ctrl));
    c.hotkey.alt = get_check(h(s.alt));
    c.hotkey.shift = get_check(h(s.shift));
    c.hotkey.win = get_check(h(s.win));
    if let Some(i) = combo_get(h(s.key)) {
        c.hotkey.key = s.keys.get(i).cloned().unwrap_or_else(|| "Space".into());
    }
    c.microphone = match combo_get(h(s.mic)) {
        Some(i) if i > 0 => s.mics.get(i - 1).cloned().unwrap_or_default(),
        _ => String::new(),
    };
    if let Some(i) = combo_get(h(s.model))
        && let Some(m) = s.models.get(i)
    {
        c.model = m.clone();
    }
    if let Some(i) = combo_get(h(s.lang)) {
        c.language = LANGS[i.min(LANGS.len() - 1)].1.to_string();
    }
    c.idle_unload_minutes = get_text(h(s.idle)).trim().parse().unwrap_or(c.idle_unload_minutes);
    c.overlay_position = if combo_get(h(s.pos)) == Some(1) { OverlayPos::Top } else { OverlayPos::Bottom };
    c.start_with_windows = get_check(h(s.auto));
    if let Some(i) = combo_get(h(s.theme)) {
        c.hud_theme = THEMES[i.min(THEMES.len() - 1)].1.to_string();
    }
    c.wake_ultron_theme = get_check(h(s.wuth));
    if let Some(i) = combo_get(h(s.size)) {
        c.hud_size = SIZES[i.min(SIZES.len() - 1)].1.to_string();
    }
    if let Some(i) = combo_get(h(s.opac)) {
        c.hud_opacity = s.opac_list[i.min(s.opac_list.len() - 1)];
    }
    if let Some(i) = combo_get(h(s.dens)) {
        c.hud_density = DENSITIES[i.min(DENSITIES.len() - 1)].1.to_string();
    }
    c.countdown_ring = get_check(h(s.cdown));
    c.sound_effects = get_check(h(s.sfx));
    c.wake_word_enabled = get_check(h(s.wake));
    c.wake_launch_claude = get_check(h(s.launch));
    c.wake_auto_send = get_check(h(s.wauto));
    c.dict_hint = get_check(h(s.hint));
    c.dict_rules = get_check(h(s.rules));
    c.claude_start_dir = get_text(h(s.cdir)).trim().to_string();
    c.voice_send = get_check(h(s.vsend));
    if let Some(i) = combo_get(h(s.sens)) {
        c.wake_sensitivity = SENS[i.min(SENS.len() - 1)].1.to_string();
    }
    c.auto_end = get_check(h(s.autoend));
    c.silence_secs = get_text(h(s.silence)).trim().replace(',', ".").parse().unwrap_or(c.silence_secs);
    c.auto_send = get_check(h(s.send));
    if let Some(i) = combo_get(h(s.gmode)) {
        c.game_mode = GMODES[i.min(GMODES.len() - 1)].1.to_string();
    }
    c.game_processes = get_text_big(h(s.gprocs)).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    Some((c, s.cfg.clone(), s.tx.clone()))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            match id {
                ID_SAVE => {
                    if let Some((mut cfg, orig, tx)) = collect() {
                        let dir_relevant = cfg.claude_start_dir != orig.claude_start_dir || cfg.wake_launch_claude;
                        if dir_relevant && !crate::claude_launch::cfg_dir_ok(&cfg.claude_start_dir) {
                            // SAFETY: kendi penceremiz sahip.
                            unsafe {
                                let _ = MessageBoxW(
                                    Some(hwnd),
                                    w!("Claude başlangıç klasörü geçersiz (mutlak, var olan ve ';' içermeyen bir klasör olmalı). Alan boş (Belgelerim) olarak kaydediliyor."),
                                    w!("Fısıltı — Ayarlar"),
                                    MB_OK | MB_ICONWARNING,
                                );
                            }
                            cfg.claude_start_dir.clear();
                        }
                        let _ = tx.send(Event::SettingsSaved(Box::new((orig, cfg))));
                    }
                    // SAFETY: kendi penceremiz.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
                ID_CANCEL => {
                    // SAFETY: kendi penceremiz.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
                ID_DICT => {
                    crate::dict::open_in_notepad();
                    return LRESULT(0);
                }
                ID_DOWNLOAD => {
                    let g = STATE.lock();
                    if let Some(s) = g.as_ref() {
                        let _ = s.tx.send(Event::DownloadModel);
                        // SAFETY: kendi denetimimiz.
                        unsafe {
                            let _ = EnableWindow(h(s.dl), false);
                        }
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            use std::sync::atomic::Ordering::SeqCst;
            let brush = PAGE_BRUSH.load(SeqCst);
            if brush != 0 {
                use windows::Win32::Foundation::COLORREF;
                use windows::Win32::Graphics::Gdi::{HDC, SetBkColor};
                let hdc = HDC(wparam.0 as *mut _);
                // SAFETY: wparam bu ileti için geçerli HDC'dir.
                unsafe {
                    SetBkColor(hdc, COLORREF(PAGE_COLOR.load(SeqCst) & 0x00FF_FFFF));
                }
                return LRESULT(brush);
            }
        }
        WM_NOTIFY => {
            // SAFETY: WM_NOTIFY'da lparam geçerli NMHDR'a işaret eder.
            let (code, from) = unsafe {
                let n = &*(lparam.0 as *const NMHDR);
                (n.code, n.idFrom)
            };
            if from == ID_TAB as usize && code == (-551i32) as u32 {
                let (tab, pages) = match STATE.lock().as_ref() {
                    Some(s) => (s.tab, s.pages.clone()),
                    None => return LRESULT(0),
                };
                // SAFETY: kendi sekme denetimimiz.
                let sel = unsafe { SendMessageW(h(tab), 0x130B, None, None).0 };
                show_page(&pages, sel.max(0) as usize);
                return LRESULT(0);
            }
        }
        WM_DPICHANGED => {
            on_dpi_changed(hwnd, wparam, lparam);
            return LRESULT(0);
        }
        WM_CLOSE => {
            // SAFETY: kendi penceremiz.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            if let Some(s) = STATE.lock().take() {
                // SAFETY: oluşturduğumuz yazı tipi.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(s.font as *mut _));
                    let b = PAGE_BRUSH.swap(0, std::sync::atomic::Ordering::SeqCst);
                    PAGE_COLOR.store(0, std::sync::atomic::Ordering::SeqCst);
                    if b != 0 {
                        let _ = DeleteObject(HGDIOBJ(b as *mut _));
                    }
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: standart varsayılan işlem.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Tanı: ayar penceresini açar, her sekmeyi PrintWindow ile (yalnız kendi pencere) 24-bit BMP olarak kaydeder.
/// Klavye/fare girdisi üretmez. Dosyalar: `<ön ad>-0.bmp` … `<ön ad>-3.bmp`.
pub fn shoot(prefix: &std::path::Path) -> anyhow::Result<()> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, GetDC, GetDIBits, ReleaseDC, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    let (tx, _rx) = crossbeam_channel::unbounded();
    create(Init { cfg: Config::default(), mics: vec![], models: config::list_models(), tx })?;
    let (hwnd, tab, pages) = match STATE.lock().as_ref() {
        Some(s) => (h(s.hwnd), s.tab, s.pages.clone()),
        None => anyhow::bail!("pencere yok"),
    };
    // SAFETY: kendi pencerem; yalnız çizim/okuma.
    unsafe {
        let mut msg = MSG::default();
        for page in 0..5usize {
            SendMessageW(h(tab), 0x130C, Some(WPARAM(page)), None);
            show_page(&pages, page);
            for _ in 0..20 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            let (w, hgt) = (rc.right - rc.left, rc.bottom - rc.top);
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, hgt);
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            let _ = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(2));
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -hgt,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; (w * hgt * 4) as usize];
            GetDIBits(mem, bmp, 0, hgt as u32, Some(px.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            // Üstten alta 32-bit BMP (BITMAPINFOHEADER, negatif yükseklik).
            let mut out = Vec::with_capacity(54 + px.len());
            out.extend_from_slice(b"BM");
            out.extend_from_slice(&((54 + px.len()) as u32).to_le_bytes());
            out.extend_from_slice(&[0, 0, 0, 0]);
            out.extend_from_slice(&54u32.to_le_bytes());
            out.extend_from_slice(&40u32.to_le_bytes());
            out.extend_from_slice(&w.to_le_bytes());
            out.extend_from_slice(&(-hgt).to_le_bytes());
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&32u16.to_le_bytes());
            out.extend_from_slice(&[0; 24]);
            out.extend_from_slice(&px);
            let name = format!("{}-{page}.bmp", prefix.display());
            std::fs::write(name, out)?;
        }
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}
