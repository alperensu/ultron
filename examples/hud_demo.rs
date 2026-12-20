//! Gerçek katman penceresini açar ve durumları sırayla gezdirir (~12 sn).
//!
//! Kullanım:
//!   cargo run --example hud_demo                 # tam gezinti
//!   cargo run --example hud_demo -- listening 8  # tek durumu 8 sn tut (ölçüm için)
//!   cargo run --example hud_demo -- hidden 6     # gizli bekle (boşta CPU ölçümü)
//!   cargo run --example hud_demo -- --top ...    # üst konum

#[allow(dead_code)]
#[path = "../src/overlay/mod.rs"]
mod overlay;

use std::time::{Duration, Instant};

use overlay::{HudPosition, HudState, OverlayHandle};

/// Konuşmaya benzeyen sahte seviyeler: hece ritminde zarf × frekans şekli × gürültü.
fn fake_levels(t: f32, seed: &mut u32) -> [f32; 16] {
    let syll = ((t * 5.3).sin() * 0.5 + 0.5).powf(1.5);
    let phrase = ((t * 0.9).sin() * 0.5 + 0.5).max(0.15);
    let env = syll * phrase;
    let mut l = [0.0; 16];
    for (i, v) in l.iter_mut().enumerate() {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (*seed >> 8) as f32 / (1u32 << 24) as f32;
        let x = i as f32 / 15.0;
        let shape = (-(x - 0.25).powi(2) / 0.04).exp() + 0.5 * (-(x - 0.6).powi(2) / 0.02).exp();
        *v = (env * shape * (0.75 + 0.5 * noise) + 0.02 * noise).clamp(0.0, 1.0);
    }
    l
}

fn run_for(hud: &OverlayHandle, secs: f32, feed: bool, seed: &mut u32) {
    let start = Instant::now();
    while start.elapsed().as_secs_f32() < secs {
        if feed {
            hud.set_levels(fake_levels(start.elapsed().as_secs_f32(), seed));
        }
        std::thread::sleep(Duration::from_millis(33));
    }
}

fn parse_state(s: &str) -> Option<HudState> {
    Some(match s {
        "hidden" => HudState::Hidden,
        "arming" => HudState::Arming,
        "listening" => HudState::Listening,
        "working" => HudState::Working,
        "loading" => HudState::Loading(Some(0.42)),
        "notice" => HudState::Notice("Mikrofon bulunamadı".into()),
        _ => return None,
    })
}

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let top = args.iter().any(|a| a == "--top");
    args.retain(|a| a != "--top");

    let hud = OverlayHandle::spawn()?;
    if top {
        hud.set_position(HudPosition::Top);
    }
    let mut seed = 0x1234_5678u32;

    if let Some(state) = args.first().and_then(|s| parse_state(s)) {
        let secs: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(8.0);
        let feed = state == HudState::Listening;
        hud.set_state(state);
        run_for(&hud, secs, feed, &mut seed);
        hud.set_state(HudState::Hidden);
        std::thread::sleep(Duration::from_millis(400));
        return Ok(());
    }

    hud.set_state(HudState::Arming);
    run_for(&hud, 0.35, false, &mut seed);
    hud.set_state(HudState::Listening);
    run_for(&hud, 4.0, true, &mut seed);
    hud.set_state(HudState::Working);
    run_for(&hud, 2.0, false, &mut seed);
    hud.set_state(HudState::Hidden);
    run_for(&hud, 0.5, false, &mut seed);
    let start = Instant::now();
    while start.elapsed().as_secs_f32() < 2.4 {
        let p = (start.elapsed().as_secs_f32() / 2.2).min(1.0);
        hud.set_state(HudState::Loading(Some(p)));
        std::thread::sleep(Duration::from_millis(50));
    }
    hud.set_state(HudState::Notice(
        "Mikrofon bulunamadı; ayarlardan başka bir giriş seçin".into(),
    ));
    // Notice kendiliğinden ~3 sn sonra gizlenmeli.
    run_for(&hud, 3.6, false, &mut seed);
    Ok(())
}
