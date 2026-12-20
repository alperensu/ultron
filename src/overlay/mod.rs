//! Holografik kayıt katmanı (HUD).
//!
//! SÖZLEŞME (değiştirmeden önce koordinatöre sor): `main.rs` ve diğer modüller
//! yalnız aşağıdaki herkese açık API'yi kullanır.
//!
//! - Katman kendi iş parçacığında, kendi Win32 mesaj döngüsüyle çalışır.
//! - Pencere: katmanlı (WS_EX_LAYERED), her zaman üstte, odak çalmaz
//!   (WS_EX_NOACTIVATE), tıklamaları geçirir (WS_EX_TRANSPARENT), görev
//!   çubuğunda görünmez (WS_EX_TOOLWINDOW). Çizim tiny-skia + UpdateLayeredWindow.
//! - Yalnız görünürken animasyon döngüsü çalışır; gizliyken iş parçacığı
//!   `GetMessageW` içinde uyur, CPU ~0.
//!
//! İç yapı: `anim` (saf zaman mantığı), `render` (saf çizim), `text` (yazı),
//! bu dosya (pencere, mesaj döngüsü, yerleşim).

pub mod anim;
pub mod render;
pub mod text;
pub mod theme;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use tiny_skia::Pixmap;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
    GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PostQuitMessage, WM_CLOSE, WM_DESTROY, GetCursorPos, GetMessageW, HTTRANSPARENT,
    HWND_TOPMOST, MA_NOACTIVATE, MSG, PM_REMOVE, PeekMessageW, PostMessageW, RegisterClassExW,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow,
    TranslateMessage, ULW_ALPHA, UPDATELAYEREDWINDOWINFO, UpdateLayeredWindowIndirect, WM_APP,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_QUIT, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use anim::Animator;
use render::Renderer;

/// Katmanın gösterdiği durum.
#[derive(Clone, Debug, PartialEq)]
pub enum HudState {
    /// Pencere gizli.
    Hidden,
    /// Kısayola basıldı, mikrofondan henüz ilk örnek gelmedi.
    Arming,
    /// Dinliyor; seviyeler `set_levels` ile gelir.
    Listening,
    /// Kayıt bitti, metne çevriliyor.
    Working,
    /// Model yükleniyor veya indiriliyor (0.0..=1.0 ilerleme, bilinmiyorsa None).
    Loading(Option<f32>),
    /// Kısa hata/uyarı; birkaç saniye görünür, sonra kendiliğinden gizlenir.
    Notice(String),
}

/// Katmanın ekrandaki yeri (ek API; varsayılan alt).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HudPosition {
    /// İmlecin bulunduğu monitörün altında, görev çubuğunun üstünde.
    #[default]
    Bottom,
    /// İmlecin bulunduğu monitörün üstünde.
    Top,
}

enum Cmd {
    State(HudState),
    Position(HudPosition),
    /// Görünüm ayarları (tema, boyut, saydamlık, yoğunluk); bir sonraki gösterimde ve saydamlık hemen uygulanır.
    Style(theme::Style),
    /// Geçici tema (ör. "Hey Ultron" tetiklemesinde Ultron); `None` = ayardaki tema.
    ThemeOverride(Option<theme::ThemeId>),
}

struct Inner {
    /// Düşürülünce kanal kapanır; iş parçacığı bunu görüp çıkar (PostMessage başarısız olsa da).
    tx: Mutex<Option<Sender<Cmd>>>,
    hwnd: usize,
    levels: Arc<Mutex<[f32; 16]>>,
    /// Sessizlik geri sayımı (f32 bit düzeni; NaN = yok).
    countdown: Arc<std::sync::atomic::AtomicU32>,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// Diğer iş parçacıklarından katmana komut göndermek için tutamak. Clone + Send.
/// Son tutamak düşünce pencere kapatılır ve katman iş parçacığı düzgünce sonlanır.
#[derive(Clone)]
pub struct OverlayHandle {
    inner: Arc<Inner>,
}

impl Inner {
    fn wake_raw(&self) {
        // SAFETY: yalnız ileti gönderilir.
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Kanalı düşür: gönderici kalmayınca iş parçacığı kendiliğinden çıkar.
        drop(self.tx.lock().take());
        // SAFETY: pencereye kapanış iletisi gönderilir; iş parçacığı DestroyWindow → WM_QUIT ile çıkar.
        let posted = unsafe { PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if posted.is_err() {
            // Uyandırma iletisi de denenir (kanal kapanışı görülsün).
            self.wake_raw();
        }
        if let Some(j) = self.join.lock().take() {
            // Üst süreli bekleme: iş parçacığı takılırsa sonsuza dek bekleme.
            let t = Instant::now();
            while !j.is_finished() && t.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if j.is_finished() {
                let _ = j.join();
            } else {
                log::warn!("katman iş parçacığı zamanında çıkmadı; bırakılıyor");
            }
        }
    }
}

const WM_WAKE: u32 = WM_APP + 0x31;
/// Görünür içeriğin (dış halka) altı ile çalışma alanı kenarı arası, mantıksal px.
const EDGE_GAP: f32 = 48.0;
/// Tuvalin alt kenarı ile görünür içeriğin altı arası (parlama payı), mantıksal px.
const CANVAS_PAD: f32 = render::H / 2.0 - 53.0;
const FRAME: Duration = Duration::from_nanos(16_666_667);

impl OverlayHandle {
    /// Katman iş parçacığını başlatır ve pencereyi (gizli) oluşturur.
    pub fn spawn() -> anyhow::Result<Self> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let levels = Arc::new(Mutex::new([0.0f32; 16]));
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let lv = levels.clone();
        let countdown = Arc::new(std::sync::atomic::AtomicU32::new(f32::NAN.to_bits()));
        let cd = countdown.clone();
        let handle = std::thread::Builder::new()
            .name("fisilti-katman".into())
            .spawn(move || run(rx, lv, cd, ready_tx))
            .context("katman iş parçacığı başlatılamadı")?;
        let hwnd = ready_rx
            .recv()
            .map_err(|_| anyhow!("katman iş parçacığı erken sonlandı"))??;
        Ok(Self { inner: Arc::new(Inner { tx: Mutex::new(Some(tx)), hwnd, levels, countdown, join: Mutex::new(Some(handle)) }) })
    }

    /// Durumu değiştirir (giriş/çıkış animasyonları katmanın işi).
    pub fn set_state(&self, state: HudState) {
        if self.send_cmd(Cmd::State(state)) {
            self.wake();
        }
    }

    /// Mikrofon seviyeleri: 16 frekans kovası, her biri 0.0..=1.0. ~30 Hz çağrılır.
    pub fn set_levels(&self, levels: [f32; 16]) {
        // Kare döngüsü bir sonraki karede okur; uyandırmaya gerek yok.
        *self.inner.levels.lock() = levels;
    }

    /// Katmanın konumunu değiştirir; bir sonraki gösterimde uygulanır.
    pub fn set_position(&self, position: HudPosition) {
        if self.send_cmd(Cmd::Position(position)) {
            self.wake();
        }
    }

    /// Görünüm ayarlarını değiştirir (yeniden başlatma gerekmez).
    pub fn set_style(&self, style: theme::Style) {
        if self.send_cmd(Cmd::Style(style)) {
            self.wake();
        }
    }

    /// Geçici tema; `None` = ayardaki tema.
    pub fn set_theme_override(&self, t: Option<theme::ThemeId>) {
        if self.send_cmd(Cmd::ThemeOverride(t)) {
            self.wake();
        }
    }

    /// Sessizlik geri sayımı: kalan oran 0..1 ya da `None` (gösterme). Kare döngüsü bir sonraki karede okur.
    pub fn set_countdown(&self, c: Option<f32>) {
        self.inner.countdown.store(c.unwrap_or(f32::NAN).to_bits(), std::sync::atomic::Ordering::Relaxed);
    }

    fn send_cmd(&self, c: Cmd) -> bool {
        self.inner.tx.lock().as_ref().is_some_and(|t| t.send(c).is_ok())
    }

    fn wake(&self) {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.inner.hwnd as *mut _)),
                WM_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_CLOSE => {
            // SAFETY: kendi penceremiz.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: bu iş parçacığının mesaj döngüsünü bitirir.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 32 bit, yukarıdan aşağı DIB + bellek DC. Ölçek değişene kadar yeniden kullanılır.
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: u32,
    h: u32,
}

impl Surface {
    fn new(w: u32, h: u32) -> anyhow::Result<Self> {
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if dc.is_invalid() {
                return Err(anyhow!("CreateCompatibleDC başarısız"));
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(anyhow!("CreateDIBSection: {e}"));
                }
            };
            let old = SelectObject(dc, bmp.into());
            Ok(Self {
                dc,
                bmp,
                old,
                bits: bits as *mut u8,
                w,
                h,
            })
        }
    }

    /// Önceden çarpılmış RGBA → BGRA kopyası ve pencereyi günceller.
    /// `dirty`: değişen fiziksel sütun aralığı; `None` = bütün yüzey.
    fn present(&mut self, hwnd: HWND, pm: &Pixmap, x: i32, y: i32, dirty: Option<(u32, u32)>, opacity: f32) {
        let len = (self.w * self.h * 4) as usize;
        let src = pm.data();
        debug_assert_eq!(src.len(), len);
        // SAFETY: DIB `w*h*4` baytlık, bu iş parçacığına ait.
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, len) };
        let (c0, c1) = match dirty {
            Some((a, b)) => (a.min(self.w), b.min(self.w).max(a.min(self.w))),
            None => (0, self.w),
        };
        let stride = (self.w * 4) as usize;
        let (b0, b1) = ((c0 * 4) as usize, (c1 * 4) as usize);
        for (drow, srow) in dst.chunks_exact_mut(stride).zip(src.chunks_exact(stride)) {
            swap_rb(&mut drow[b0..b1], &srow[b0..b1]);
        }
        let dirty_rect = RECT {
            left: c0 as i32,
            top: 0,
            right: c1 as i32,
            bottom: self.h as i32,
        };
        let pt = POINT { x, y };
        let size = SIZE {
            cx: self.w as i32,
            cy: self.h as i32,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (opacity.clamp(0.3, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &pt,
            psize: &size,
            hdcSrc: self.dc,
            pptSrc: &src_pt,
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: if dirty.is_some() {
                &dirty_rect
            } else {
                std::ptr::null()
            },
        };
        unsafe {
            if !UpdateLayeredWindowIndirect(hwnd, &info).as_bool() {
                log::warn!("UpdateLayeredWindowIndirect başarısız");
            }
        }
    }
}

/// Önceden çarpılmış RGBA → BGRA.
fn swap_rb(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0.iter())
    {
        *d = [s[2], s[1], s[0], s[3]];
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// İmlecin monitörüne göre ölçek ve tuvalin sol üst köşesi (fiziksel px).
fn placement() -> (f32, i32, i32, i32, i32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() {
            dx = 96;
        }
        let w = mi.rcWork;
        (dx as f32 / 96.0, w.left, w.top, w.right, w.bottom)
    }
}

fn origin(
    position: HudPosition,
    scale: f32,
    work: (i32, i32, i32, i32),
    size: (u32, u32),
) -> (i32, i32) {
    let (l, t, r, b) = work;
    let (pw, ph) = (size.0 as i32, size.1 as i32);
    let x = l + (r - l - pw) / 2;
    let gap = ((EDGE_GAP - CANVAS_PAD) * scale).round() as i32;
    let y = match position {
        HudPosition::Bottom => b - gap - ph,
        HudPosition::Top => t + gap,
    };
    (x, y)
}

fn run(rx: Receiver<Cmd>, levels: Arc<Mutex<[f32; 16]>>, countdown: Arc<std::sync::atomic::AtomicU32>, ready: Sender<anyhow::Result<usize>>) {
    let hwnd = unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(anyhow!("GetModuleHandleW: {e}")));
                return;
            }
        };
        let class = w!("FisiltiHudKatmani");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW,
            class,
            w!("Fısıltı"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(anyhow!("CreateWindowExW: {e}")));
                return;
            }
        }
    };
    let _ = ready.send(Ok(hwnd.0 as usize));

    let clock = Instant::now();
    let mut anim = Animator::new();
    let mut renderer: Option<Renderer> = None;
    let mut canvas: Option<Pixmap> = None;
    let mut surface: Option<Surface> = None;
    let mut position = HudPosition::default();
    let mut style = theme::Style::default();
    let mut theme_override: Option<theme::ThemeId> = None;
    let mut origin_xy = (0, 0);
    let mut shown = false;
    let mut last = 0.0f64;
    let mut next_frame = Instant::now();
    let mut msg = MSG::default();

    loop {
        unsafe {
            if !anim.is_visible() {
                // Gizli: mesaj gelene kadar uyu (CPU ~0).
                let r = GetMessageW(&mut msg, None, 0, 0);
                if r.0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let now = clock.elapsed().as_secs_f64();
        let mut disconnected = false;
        loop {
            let cmd = match rx.try_recv() {
                Ok(c) => c,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            };
            match cmd {
                Cmd::State(s) => {
                    // Çıkış animasyonu sürerken yeni kayıt başlarsa da (başka monitör olabilir)
                    // yerleşim yeniden hesaplanır.
                    let was = anim.is_visible() && !anim.is_exiting();
                    if !matches!(s, HudState::Listening) {
                        countdown.store(f32::NAN.to_bits(), std::sync::atomic::Ordering::Relaxed);
                    }
                    // Yeni kayıt başlangıcında etkin tema HER ZAMAN yeniden belirlenir (önceki bildirim görünürken de).
                    if matches!(s, HudState::Arming)
                        && let Some(rend) = renderer.as_mut()
                    {
                        rend.set_theme(theme_override.unwrap_or(style.theme), style.density);
                    }
                    anim.set_state(s, now);
                    if !was && anim.is_visible() {
                        // Yeni gösterim: monitör, ölçek ve konumu şimdi belirle.
                        let (scale, l, t, r, b) = placement();
                        let rend = renderer.get_or_insert_with(|| {
                            let r = Renderer::new(scale);
                            if !r.has_font() {
                                log::warn!("katman: yazı tipi yok, yalnız grafik çizilecek");
                            }
                            r
                        });
                        rend.set_scale(scale * style.size);
                        rend.set_theme(theme_override.unwrap_or(style.theme), style.density);
                        let size = rend.size();
                        // Tuval ve yüzey birlikte doğrulanır; biri eksik/yanlış boyutluysa ikisi de
                        // yeniden kurulur (geçici GDI hatası sonraki gösterimlerde onarılır).
                        let canvas_ok = canvas.as_ref().map(|c| (c.width(), c.height())) == Some(size);
                        let surface_ok = surface.as_ref().map(|s| (s.w, s.h)) == Some(size);
                        if !(canvas_ok && surface_ok) {
                            canvas = Pixmap::new(size.0, size.1);
                            surface = match Surface::new(size.0, size.1) {
                                Ok(s) => Some(s),
                                Err(e) => {
                                    log::error!("katman yüzeyi: {e}");
                                    canvas = None;
                                    None
                                }
                            };
                        }
                        origin_xy = origin(position, (scale * style.size).clamp(0.5, 4.0), (l, t, r, b), size);
                        last = now;
                        next_frame = Instant::now();
                    }
                }
                Cmd::Position(p) => position = p,
                Cmd::Style(s) => style = s,
                Cmd::ThemeOverride(t) => theme_override = t,
            }
        }
        if disconnected {
            // Bütün tutamaklar düştü: pencereyi yok et, iş parçacığı çıksın.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }

        if !anim.is_visible() {
            continue;
        }

        let dt = ((now - last) as f32).clamp(0.0, 0.1);
        last = now;
        let raw = *levels.lock();
        anim.step(now, dt, &raw);

        if let (Some(rend), Some(pm), Some(surf)) =
            (renderer.as_mut(), canvas.as_mut(), surface.as_mut())
        {
            let frame = anim.frame(now);
            let cd = f32::from_bits(countdown.load(std::sync::atomic::Ordering::Relaxed));
            rend.set_countdown(if cd.is_nan() { None } else { Some(cd) });
            let dirty = rend.render(pm, &frame);
            surf.present(hwnd, pm, origin_xy.0, origin_xy.1, dirty, style.opacity);
            if !shown {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                    );
                }
                shown = true;
            }
        }

        if !anim.is_visible() {
            if shown {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                shown = false;
            }
            continue;
        }

        // Kare temposu: std::thread::sleep Windows'ta yüksek çözünürlüklü zamanlayıcı kullanır.
        next_frame += if anim.wants_full_rate() && style.density != theme::Density::Sade {
            FRAME
        } else {
            FRAME * 2
        };
        let now_i = Instant::now();
        if next_frame > now_i {
            std::thread::sleep(next_frame - now_i);
        } else if now_i - next_frame > FRAME * 4 {
            next_frame = now_i;
        }
    }
}
