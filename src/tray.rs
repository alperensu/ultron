//! Arayüz iş parçacığı: tepsi simgesi, menü, ayar penceresi ve Win32 mesaj döngüsü.

use crate::app::{self, Event, Options, UiHandle, UiMsg};
use crate::config::{self, Config};
use crate::{hotkey, settings, sys};
use anyhow::{Result, anyhow};
use parking_lot::Mutex;
use std::sync::Arc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIconBuilder};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, IsDialogMessageW, MSG, PM_NOREMOVE, PeekMessageW, TranslateMessage, WM_APP,
};

/// Küçük camgöbeği daire; dosya gerektirmez.
fn make_icon() -> Result<Icon> {
    const N: u32 = 32;
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    let c = (N as f32 - 1.0) / 2.0;
    for y in 0..N {
        for x in 0..N {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let r = 13.0;
            let a = (r + 0.5 - d).clamp(0.0, 1.0);
            // iç parlaklık: merkezde açık camgöbeği, kenarda koyu
            let t = (d / r).clamp(0.0, 1.0);
            let (rr, gg, bb) = (
                (40.0 + 60.0 * (1.0 - t)) as u8,
                (200.0 + 55.0 * (1.0 - t)) as u8,
                (230.0 + 25.0 * (1.0 - t)) as u8,
            );
            rgba.extend_from_slice(&[rr, gg, bb, (a * 255.0) as u8]);
        }
    }
    Icon::from_rgba(rgba, N, N).map_err(|e| anyhow!("simge oluşturulamadı: {e}"))
}

pub fn run(opts: Options, open_settings_at_start: bool) -> Result<()> {
    let cfg = config::load_or_create();
    log::info!("yapılandırma yüklendi; kısayol {}", cfg.hotkey.label());
    let shared_cfg = Arc::new(Mutex::new(cfg.clone()));

    // Bu iş parçacığında mesaj kuyruğu oluşsun (PostThreadMessage için).
    let mut msg = MSG::default();
    // SAFETY: yalnız kuyruk oluşturur.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, WM_APP, WM_APP, PM_NOREMOVE);
    }
    // SAFETY: basit sorgu.
    let ui_thread = unsafe { GetCurrentThreadId() };

    let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<Event>();
    let (ui_tx, ui_rx) = crossbeam_channel::unbounded::<UiMsg>();
    let ui = UiHandle { tx: ui_tx, thread_id: ui_thread };

    // Klavye kancası.
    let (hk_tx, hk_rx) = crossbeam_channel::unbounded();
    if !opts.no_hook {
        hotkey::install(cfg.hotkey.clone(), hk_tx)?;
    }
    {
        let ev_tx = ev_tx.clone();
        std::thread::spawn(move || {
            while let Ok(e) = hk_rx.recv() {
                if ev_tx.send(Event::Hotkey(e)).is_err() {
                    break;
                }
            }
        });
    }

    // Tepsi.
    let menu = Menu::new();
    let m_settings = MenuItem::new("Ayarlar…", true, None);
    let autostart_now = sys::autostart_enabled();
    let m_auto = CheckMenuItem::new("Windows ile başlat", true, autostart_now, None);
    let m_log = MenuItem::new("Günlüğü aç", true, None);
    let m_dict = MenuItem::new("Sözlüğü düzenle", true, None);
    let m_copy = MenuItem::new("Son dikteyi kopyala", true, None);
    let m_quit = MenuItem::new("Çıkış", true, None);
    // Teslim edilemeyen komutlar: tıklanınca o komut panoya kopyalanır (kullanıcı eylemi).
    let m_rec = Submenu::new("Teslim edilemeyen komutlar", true);
    let m_rec_empty = MenuItem::new("(yok)", false, None);
    m_rec.append(&m_rec_empty).map_err(|e| anyhow!("menü kurulamadı: {e}"))?;
    let mut rec_items: Vec<(MenuItem, u64)> = Vec::new();
    let m_wake = CheckMenuItem::new("Hey Ultron ile dinle", true, cfg.wake_word_enabled, None);
    let m_send = CheckMenuItem::new("Otomatik gönder (Enter)", true, cfg.auto_send, None);
    let m_opts = Submenu::new("Dikte seçenekleri", true);
    let m_aend = CheckMenuItem::new("Konuşma bitince kendiliğinden yaz", true, cfg.auto_end, None);
    let m_vsend = CheckMenuItem::new("Sesli 'gönder' komutu", true, cfg.voice_send, None);
    let m_hint = CheckMenuItem::new("Sözlük ipucu", true, cfg.dict_hint, None);
    let m_rules = CheckMenuItem::new("Sözlük düzeltme kuralları", true, cfg.dict_rules, None);
    let m_launch = CheckMenuItem::new("Hey Ultron: Ultron penceresi yoksa aç", true, cfg.wake_launch_claude, None);
    for it in [&m_aend, &m_vsend, &m_hint, &m_rules, &m_launch] {
        m_opts.append(it).map_err(|e| anyhow!("menü kurulamadı: {e}"))?;
    }
    let m_game = Submenu::new("Oyun modu", true);
    let gm: Vec<(CheckMenuItem, &str)> = [("Otomatik", "otomatik"), ("Her zaman açık", "acik"), ("Kapalı", "kapali")]
        .iter()
        .map(|(l, v)| (CheckMenuItem::new(*l, true, cfg.game_mode == *v, None), *v))
        .collect();
    for (it, _) in &gm {
        m_game.append(it).map_err(|e| anyhow!("menü kurulamadı: {e}"))?;
    }
    menu.append_items(&[&m_settings, &m_wake, &m_send, &m_opts, &m_game, &m_auto, &m_dict, &m_copy, &m_rec, &m_log, &PredefinedMenuItem::separator(), &m_quit])
        .map_err(|e| anyhow!("menü kurulamadı: {e}"))?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Fısıltı — başlıyor")
        .with_icon(make_icon()?)
        .build()
        .map_err(|e| anyhow!("tepsi simgesi oluşturulamadı: {e}"))?;
    {
        let ui = ui.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| ui.send(UiMsg::Menu(e.id)))));
    }

    // Kayıt defteri ile yapılandırma tutarsızsa kayıt defteri esas alınır.
    if autostart_now != cfg.start_with_windows {
        let _ = ev_tx.send(Event::AutostartChanged(autostart_now));
    }

    let ctrl = app::spawn(cfg, shared_cfg.clone(), opts, ui.clone(), ev_rx, ev_tx.clone())?;
    if open_settings_at_start {
        open_settings(&shared_cfg, &ev_tx);
    }

    // Mesaj döngüsü.
    let mut quit = false;
    loop {
        // SAFETY: standart mesaj döngüsü.
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if !got.as_bool() {
            break;
        }
        if msg.message == WM_APP + 1 {
            while let Ok(m) = ui_rx.try_recv() {
                match m {
                    UiMsg::Tooltip(t) => {
                        let _ = tray.set_tooltip(Some(t));
                    }
                    UiMsg::Autostart(on) => m_auto.set_checked(on),
                    UiMsg::Cfg(c) => {
                        m_wake.set_checked(c.wake_word_enabled);
                        m_send.set_checked(c.auto_send);
                        m_aend.set_checked(c.auto_end);
                        m_vsend.set_checked(c.voice_send);
                        m_hint.set_checked(c.dict_hint);
                        m_rules.set_checked(c.dict_rules);
                        m_launch.set_checked(c.wake_launch_claude);
                        for (it, v) in &gm {
                            it.set_checked(c.game_mode == *v);
                        }
                    }
                    UiMsg::ModelsChanged => settings::download_result(),
                    UiMsg::Recovery(list) => {
                        for (it, _) in rec_items.drain(..) {
                            let _ = m_rec.remove(&it);
                        }
                        let _ = m_rec.remove(&m_rec_empty);
                        if list.is_empty() {
                            let _ = m_rec.append(&m_rec_empty);
                        }
                        for (id, label) in list {
                            let it = MenuItem::new(label, true, None);
                            if m_rec.append(&it).is_ok() {
                                rec_items.push((it, id));
                            }
                        }
                    }
                    UiMsg::Menu(id) => {
                        if id == *m_settings.id() {
                            open_settings(&shared_cfg, &ev_tx);
                        } else if id == *m_auto.id() {
                            // CheckMenuItem tıklamada kendiliğinden işaret değiştirir.
                            let on = m_auto.is_checked();
                            match sys::set_autostart(on) {
                                Ok(()) => {
                                    let _ = ev_tx.send(Event::AutostartChanged(on));
                                }
                                Err(e) => {
                                    log::warn!("{e}");
                                    m_auto.set_checked(!on);
                                }
                            }
                        } else if id == *m_wake.id() {
                            let mut c = shared_cfg.lock().clone();
                            c.wake_word_enabled = m_wake.is_checked();
                            let _ = ev_tx.send(Event::ConfigSaved(Box::new(c)));
                        } else if id == *m_aend.id() || id == *m_vsend.id() || id == *m_hint.id() || id == *m_rules.id() || id == *m_launch.id() {
                            let mut c = shared_cfg.lock().clone();
                            c.auto_end = m_aend.is_checked();
                            c.voice_send = m_vsend.is_checked();
                            c.dict_hint = m_hint.is_checked();
                            c.dict_rules = m_rules.is_checked();
                            c.wake_launch_claude = m_launch.is_checked();
                            let _ = ev_tx.send(Event::ConfigSaved(Box::new(c)));
                        } else if id == *m_send.id() {
                            let mut c = shared_cfg.lock().clone();
                            c.auto_send = m_send.is_checked();
                            let _ = ev_tx.send(Event::ConfigSaved(Box::new(c)));
                        } else if let Some((_, v)) = gm.iter().find(|(it, _)| id == *it.id()) {
                            let mut c = shared_cfg.lock().clone();
                            c.game_mode = (*v).to_string();
                            let _ = ev_tx.send(Event::ConfigSaved(Box::new(c)));
                        } else if let Some((_, rid)) = rec_items.iter().find(|(it, _)| id == *it.id()) {
                            let _ = ev_tx.send(Event::CopyRecovery(*rid));
                        } else if id == *m_copy.id() {
                            let _ = ev_tx.send(Event::CopyLast);
                        } else if id == *m_dict.id() {
                            crate::dict::open_in_notepad();
                        } else if id == *m_log.id() {
                            sys::open_path(&config::log_path());
                        } else if id == *m_quit.id() {
                            quit = true;
                        }
                    }
                }
            }
            if quit {
                break;
            }
            continue;
        }
        // SAFETY: standart mesaj dağıtımı; ayar penceresi için sekme/Enter işlemi.
        unsafe {
            if let Some(h) = settings::current_hwnd()
                && IsDialogMessageW(h, &msg).as_bool()
            {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let _ = ev_tx.send(Event::Quit);
    let _ = ctrl.join();
    drop(tray);
    Ok(())
}

fn open_settings(shared_cfg: &Arc<Mutex<Config>>, ev_tx: &crossbeam_channel::Sender<Event>) {
    let cfg = shared_cfg.lock().clone();
    // Mikrofon listesi ayrı iş parçacığında (COM) alınır.
    let mics = std::thread::spawn(crate::audio::list_microphones).join().unwrap_or_default();
    settings::open(settings::Init { cfg, mics, models: config::list_models(), tx: ev_tx.clone() });
}
