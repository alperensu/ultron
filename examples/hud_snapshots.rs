//! Katmanın bütün durumlarını koyu ve açık masaüstü rengi üzerine PNG olarak kaydeder.
//!
//! Kullanım: `cargo run --example hud_snapshots -- [çıktı_klasörü]` (varsayılan: geçici klasör altında `fisilti-hud`)

#[allow(dead_code)]
#[path = "../src/overlay/mod.rs"]
mod overlay;

use overlay::HudState;
use overlay::anim::Animator;
use overlay::render::Renderer;
use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};


fn loud_levels(phase: f32) -> [f32; 16] {
    let mut l = [0.0; 16];
    for (i, v) in l.iter_mut().enumerate() {
        let x = i as f32 / 15.0;
        // Konuşma benzeri: alçak-orta frekanslar güçlü, tiz zayıf; biraz dalgalı.
        let formant =
            (-(x - 0.22).powi(2) / 0.03).exp() * 0.9 + (-(x - 0.55).powi(2) / 0.02).exp() * 0.55;
        *v = (formant + 0.12 * ((i as f32 * 1.9 + phase).sin() * 0.5 + 0.5)).clamp(0.0, 1.0);
    }
    l
}

struct Case {
    name: &'static str,
    state: HudState,
    levels: [f32; 16],
    /// Durumdan sonra ilerletilecek süre (sn).
    settle: f64,
}

/// Her tema × (Dinliyor, İşleniyor, Dinliyor + geri sayım) × (Küçük, Orta, Büyük): koyu | açık yan yana PNG.
fn theme_snapshots(dir: &str) -> anyhow::Result<()> {
    use overlay::theme::{Density, ThemeId};
    std::fs::create_dir_all(dir)?;
    let themes = [
        ("jarvis", ThemeId::Jarvis),
        ("ultron", ThemeId::Ultron),
        ("minimal", ThemeId::Minimal),
        ("neon", ThemeId::Neon),
    ];
    let sizes = [("kucuk", 0.8f32), ("orta", 1.0), ("buyuk", 1.25)];
    let cases: [(&str, bool, Option<f32>); 4] = [
        ("dinliyor", false, None),
        ("isleniyor", true, None),
        ("geri_sayim", false, Some(0.6)),
        ("hata", false, None),
    ];
    let backgrounds: [[u8; 3]; 2] = [[0x1e, 0x1e, 0x1e], [0xf3, 0xf3, 0xf3]];
    for (tname, theme) in themes {
        for (sname, size) in sizes {
            let scale = 2.0 * size; // 2x DPI ekranda net görüntü
            let mut renderer = Renderer::new(scale);
            renderer.set_theme(theme, Density::Normal);
            let (w, h) = renderer.size();
            for (cname, working, countdown) in cases {
                let mut anim = Animator::new();
                let start = 100.0;
                let quiet = [0.015f32; 16];
                let state = if cname == "hata" {
                    HudState::Notice("Panoya kopyalanamadı".into())
                } else if working {
                    anim.set_state(HudState::Listening, start - 7.4);
                    anim.step(start - 7.0, 0.4, &quiet);
                    HudState::Working
                } else {
                    HudState::Listening
                };
                let t0 = if matches!(state, HudState::Listening) { start - 6.0 } else { start };
                anim.set_state(state.clone(), t0);
                let settle = if matches!(state, HudState::Notice(_)) { 0.9 } else { 1.4 };
                let (mut t, dt, end) = (t0, 1.0 / 60.0, start + settle);
                let mut hud = Pixmap::new(w, h).unwrap();
                renderer.set_countdown(countdown);
                while t + dt <= end + 1e-9 {
                    t += dt;
                    let lv = if matches!(state, HudState::Listening) { loud_levels(t as f32 * 2.0) } else { quiet };
                    anim.step(t, dt as f32, &lv);
                    renderer.render(&mut hud, &anim.frame(t));
                }
                renderer.set_countdown(None);
                let mut sheet = Pixmap::new(w * 2, h).unwrap();
                for (col, bg) in backgrounds.iter().enumerate() {
                    let mut img = Pixmap::new(w, h).unwrap();
                    img.fill(Color::from_rgba8(bg[0], bg[1], bg[2], 255));
                    img.draw_pixmap(0, 0, hud.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                    sheet.draw_pixmap((col as u32 * w) as i32, 0, img.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                }
                sheet.save_png(format!("{dir}/{tname}_{cname}_{sname}.png"))?;
            }
        }
    }
    println!("tema görüntüleri: {dir}");
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let out_dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| std::env::temp_dir().join("fisilti-hud").to_string_lossy().replace('\\', "/"));
    std::fs::create_dir_all(&out_dir)?;
    theme_snapshots(&format!("{out_dir}/../hud-temalar"))?;
    let quiet = [0.015f32; 16];
    let cases = [
        Case {
            name: "01_arming",
            state: HudState::Arming,
            levels: quiet,
            settle: 1.2,
        },
        Case {
            name: "02_listening_sessiz",
            state: HudState::Listening,
            levels: quiet,
            settle: 1.6,
        },
        Case {
            name: "03_listening_yuksek",
            state: HudState::Listening,
            levels: loud_levels(0.0),
            settle: 1.6,
        },
        Case {
            name: "04_working",
            state: HudState::Working,
            levels: quiet,
            settle: 1.3,
        },
        Case {
            name: "05_loading_42",
            state: HudState::Loading(Some(0.42)),
            levels: quiet,
            settle: 1.6,
        },
        Case {
            name: "06_notice_hata",
            state: HudState::Notice("Mikrofon bulunamadı; ayarlardan başka bir giriş seçin".into()),
            levels: quiet,
            settle: 0.9,
        },
        Case {
            name: "07_giris_30",
            state: HudState::Listening,
            levels: loud_levels(1.0),
            settle: 0.3 * 0.42,
        },
        Case {
            name: "08_giris_70",
            state: HudState::Listening,
            levels: loud_levels(2.0),
            settle: 0.7 * 0.42,
        },
        Case {
            name: "09_notice_kisa",
            state: HudState::Notice("Panoya kopyalanamadı".into()),
            levels: quiet,
            settle: 0.9,
        },
        // Çekirdeğin (src/app.rs) gerçekten gönderdiği en uzun uyarılar.
        Case {
            name: "10_notice_model_indiriliyor",
            state: HudState::Notice("Model indiriliyor, lütfen bekleyin".into()),
            levels: quiet,
            settle: 0.9,
        },
        Case {
            name: "11_notice_model_dosyasi",
            state: HudState::Notice("Model dosyası bulunamadı".into()),
            levels: quiet,
            settle: 0.9,
        },
        Case {
            name: "12_notice_konusma",
            state: HudState::Notice("Konuşma algılanmadı".into()),
            levels: quiet,
            settle: 0.9,
        },
    ];
    let backgrounds: [(&str, [u8; 3]); 2] =
        [("koyu", [0x1e, 0x1e, 0x1e]), ("acik", [0xf3, 0xf3, 0xf3])];

    for scale in [1.0f32, 2.0] {
        let mut renderer = Renderer::new(scale);
        if !renderer.has_font() {
            eprintln!("uyarı: yazı tipi bulunamadı");
        }
        let (w, h) = renderer.size();
        let mut hud = Pixmap::new(w, h).unwrap();
        // Toplu sayfa: her satır bir durum, sol koyu, sağ açık.
        let mut sheet = Pixmap::new(w * 2, h * cases.len() as u32).unwrap();
        for (row, case) in cases.iter().enumerate() {
            let mut anim = Animator::new();
            // Kayıt süresi örnekte 0:07 görünsün diye kayıt 7 sn önce başlamış gibi.
            let start = 100.0;
            let rec_lead = if matches!(case.state, HudState::Working) {
                7.4
            } else {
                0.0
            };
            if rec_lead > 0.0 {
                anim.set_state(HudState::Listening, start - rec_lead);
                anim.step(start - rec_lead + 0.5, 0.5, &quiet);
            }
            let t0 = if matches!(case.state, HudState::Listening | HudState::Arming)
                && case.settle > 1.0
            {
                start - 6.0
            } else {
                start
            };
            anim.set_state(case.state.clone(), t0);
            let dt = 1.0 / 60.0;
            let mut t = t0;
            let end = start + case.settle;
            // Yerleşmiş durumlar için önce 6 sn'lik kayıt süresi biriksin, girişler hariç.
            while t + dt <= end + 1e-9 {
                t += dt;
                anim.step(t, dt as f32, &case.levels);
            }
            let frame = anim.frame(t);
            renderer.render(&mut hud, &frame);
            for (col, (bg_name, bg)) in backgrounds.iter().enumerate() {
                let mut img = Pixmap::new(w, h).unwrap();
                img.fill(Color::from_rgba8(bg[0], bg[1], bg[2], 255));
                img.draw_pixmap(
                    0,
                    0,
                    hud.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
                let path = format!("{out_dir}/{}_{}_{}x.png", case.name, bg_name, scale as u32);
                img.save_png(&path)?;
                sheet.draw_pixmap(
                    (col as u32 * w) as i32,
                    (row as u32 * h) as i32,
                    img.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            }
        }
        // Çizim süresi ölçümü: her durum 2 sn yerleşir, sonra 300 kare ölçülür.
        let bench: [(&str, HudState); 5] = [
            ("Arming", HudState::Arming),
            ("Listening", HudState::Listening),
            ("Working", HudState::Working),
            ("Loading", HudState::Loading(Some(0.42))),
            ("Notice", HudState::Notice("Konuşma algılanmadı".into())),
        ];
        for (name, st) in bench {
            let mut anim = Animator::new();
            anim.set_state(st, 0.0);
            let mut t = 0.0;
            while t < 2.0 {
                t += 1.0 / 60.0;
                anim.step(t, 1.0 / 60.0, &loud_levels(t as f32 * 3.0));
                let _ = renderer.render(&mut hud, &anim.frame(t));
            }
            let n = 300;
            let mut partial = 0;
            let t_start = std::time::Instant::now();
            for _ in 0..n {
                t += 1.0 / 60.0;
                anim.step(t, 1.0 / 60.0, &loud_levels(t as f32 * 3.0));
                if renderer.render(&mut hud, &anim.frame(t)).is_some() {
                    partial += 1;
                }
            }
            let ms = t_start.elapsed().as_secs_f64() * 1000.0 / n as f64;
            println!(
                "{scale}x {name:<9}: kare başına çizim {ms:.3} ms, kısmi güncelleme {partial}/{n}"
            );
        }
        let path = format!("{out_dir}/sayfa_{}x.png", scale as u32);
        sheet.save_png(&path)?;
        println!("kaydedildi: {path}");
    }
    Ok(())
}
