// Fısıltı: Türkçe, yerel, hafif dikte aracı (Windows).
#![windows_subsystem = "windows"]

mod app;
mod audio;
mod claude_launch;
mod config;
mod dict;
mod endpoint;
mod gamemode;
mod hotkey;
mod overlay;
mod paste;
mod recovery;
mod settings;
mod sound;
mod stt;
mod sys;
mod tray;
mod ultron;
mod voice_cmd;
mod wake;

use std::path::PathBuf;

struct Args {
    transcribe_wav: Option<PathBuf>,
    fake_audio: Option<PathBuf>,
    model: Option<PathBuf>,
    out: Option<PathBuf>,
    open_settings: bool,
    stt_worker: bool,
    fake_stream: Option<PathBuf>,
    auto_press_ms: Option<u64>,
    dry_paste: bool,
    no_hook: bool,
    force_game_secs: Option<u64>,
    wake_eval: Option<PathBuf>,
    endpoint_wav: Option<PathBuf>,
    settings_shot: Option<PathBuf>,
    silence_ms: Option<u32>,
}

fn parse_args() -> Args {
    let mut a = Args {
        transcribe_wav: None,
        fake_audio: None,
        model: None,
        out: None,
        open_settings: false,
        stt_worker: false,
        fake_stream: None,
        auto_press_ms: None,
        dry_paste: false,
        no_hook: false,
        force_game_secs: None,
        wake_eval: None,
        endpoint_wav: None,
        settings_shot: None,
        silence_ms: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--transcribe-wav" => a.transcribe_wav = it.next().map(PathBuf::from),
            "--fake-audio" => a.fake_audio = it.next().map(PathBuf::from),
            "--model" => a.model = it.next().map(PathBuf::from),
            "--out" => a.out = it.next().map(PathBuf::from),
            "--open-settings" => a.open_settings = true,
            "--stt-worker" => a.stt_worker = true,
            "--fake-stream" => a.fake_stream = it.next().map(PathBuf::from),
            "--auto-press-ms" => a.auto_press_ms = it.next().and_then(|v| v.parse().ok()),
            "--dry-paste" => a.dry_paste = true,
            "--no-hook" => a.no_hook = true,
            "--force-game-secs" => a.force_game_secs = it.next().and_then(|v| v.parse().ok()),
            "--wake-eval" => a.wake_eval = it.next().map(PathBuf::from),
            "--settings-shot" => a.settings_shot = it.next().map(PathBuf::from),
            "--endpoint-wav" => a.endpoint_wav = it.next().map(PathBuf::from),
            "--silence-ms" => a.silence_ms = it.next().and_then(|v| v.parse().ok()),
            _ => {}
        }
    }
    a
}

/// Gizli tanı kipi: bir WAV'ı çevirir; sonucu (konsol olmadığından) dosyaya yazar.
fn transcribe_wav_mode(wav: &std::path::Path, args: &Args) -> anyhow::Result<()> {
    use std::fmt::Write;
    use std::time::Instant;
    let cfg = config::load_or_create();
    let model = args.model.clone().unwrap_or_else(|| config::model_path(&cfg));
    let out_path = args.out.clone().unwrap_or_else(|| config::data_dir().join("transcribe-result.txt"));
    let mut report = String::new();
    let (samples, rate) = audio::read_wav(wav)?;
    let s16 = audio::resample_to_16k(&samples, rate)?;
    let _ = writeln!(report, "wav: {:.2} sn, {} Hz", samples.len() as f32 / rate as f32, rate);
    let t = Instant::now();
    let mut m = stt::load_model(&model)?;
    let _ = writeln!(report, "model yükleme: {} ms; işlem özel belleği {:.0} MB", t.elapsed().as_millis(), sys::private_mb());
    for i in 1..=2 {
        let t = Instant::now();
        let raw = stt::transcribe(&mut m, &s16, &cfg.language, "")?;
        let _ = writeln!(report, "çeviri #{i}: {} ms", t.elapsed().as_millis());
        if i == 1 {
            let _ = writeln!(report, "ham metin: {raw}");
            let _ = writeln!(report, "süzülmüş: {:?}", stt::clean_transcript(&raw));
        }
    }
    let _ = writeln!(report, "model yüklüyken işlem özel belleği {:.0} MB", sys::private_mb());
    if let Ok(secs) = std::env::var("FISILTI_HOLD_SECS").map(|v| v.parse::<u64>().unwrap_or(0)) {
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }
    std::fs::write(&out_path, report)?;
    Ok(())
}

/// Gizli tanı kipi: bir WAV'ı uyandırma hattından geçirir; her hassasiyet için tespit zamanlarını yazar.
fn wake_eval_mode(wav: &std::path::Path) -> anyhow::Result<String> {
    use std::fmt::Write;
    let (samples, rate) = audio::read_wav(wav)?;
    let t0 = std::time::Instant::now();
    let mut rs = wake::StreamResampler::new(rate, 16_000);
    let mut pcm = Vec::with_capacity(samples.len() / (rate as usize / 16_000).max(1) + 64);
    for c in samples.chunks(4800) {
        rs.process(c, &mut pcm);
    }
    let r = wake::eval_all(&pcm)?;
    let mut out = String::new();
    let _ = writeln!(out, "sure_sn {:.2}", pcm.len() as f64 / 16000.0);
    let _ = writeln!(out, "cerceve {} etkin {} islem_sn {:.2}", r.frames, r.active_frames, t0.elapsed().as_secs_f64());
    for (name, dets) in &r.dets {
        for (t, s) in dets {
            let _ = writeln!(out, "tespit {name} {t:.2} {s:.3}");
        }
    }
    Ok(out)
}

fn main() {
    let args = parse_args();
    sys::init_logging(!args.stt_worker);
    whisper_rs::install_logging_hooks();
    if args.stt_worker {
        // Alt süreç: yalnız Whisper çalıştırır (bkz. stt.rs).
        stt::worker_main();
        return;
    }
    log::info!("Fısıltı başlıyor (sürüm {})", env!("CARGO_PKG_VERSION"));

    if let Some(wav) = &args.transcribe_wav {
        if let Err(e) = transcribe_wav_mode(wav, &args) {
            log::error!("--transcribe-wav hatası: {e}");
            let out = args.out.clone().unwrap_or_else(|| config::data_dir().join("transcribe-result.txt"));
            let _ = std::fs::write(out, format!("HATA: {e}\n"));
        }
        return;
    }

    if let Some(prefix) = &args.settings_shot {
        if let Err(e) = settings::shoot(prefix) {
            log::error!("ayar ekran görüntüsü alınamadı: {e}");
        }
        return;
    }

    if let Some(wav) = &args.endpoint_wav {
        // Tanı: her ~90 ms'de "t_ms seviye_db taban_db durum" ve son satırda bitiş zamanı (metin/ses yazılmaz).
        let out = args.out.clone().unwrap_or_else(|| config::data_dir().join("endpoint.txt"));
        let r = audio::read_wav(wav).and_then(|(s, rate)| {
            let s16 = audio::resample_to_16k(&s, rate)?;
            let (end, t, lines) = endpoint::analyze_pcm(&s16, args.silence_ms.unwrap_or(1200), 60_000, Some(6000));
            Ok(format!("{}\nbitis {end:?} {t} ms (sure {:.1} sn)\n", lines.join("\n"), s16.len() as f32 / 16000.0))
        });
        let _ = std::fs::write(out, r.unwrap_or_else(|e| format!("HATA: {e}\n")));
        return;
    }

    if let Some(wav) = &args.wake_eval {
        let out = args.out.clone().unwrap_or_else(|| config::data_dir().join("wake-eval.txt"));
        let r = wake_eval_mode(wav);
        let _ = std::fs::write(out, r.unwrap_or_else(|e| format!("HATA: {e}\n")));
        return;
    }

    if !sys::acquire_single_instance() {
        log::info!("başka bir örnek zaten çalışıyor; çıkılıyor");
        return;
    }

    let fake = match &args.fake_audio {
        Some(p) => match audio::read_wav(p) {
            Ok(v) => Some(v),
            Err(e) => {
                log::error!("--fake-audio okunamadı: {e}");
                return;
            }
        },
        None => None,
    };

    let fake_stream = match &args.fake_stream {
        Some(p) => match audio::read_wav(p) {
            Ok(v) => Some(v),
            Err(e) => {
                log::error!("--fake-stream okunamadı: {e}");
                return;
            }
        },
        None => None,
    };
    let opts = app::Options {
        fake_audio: fake,
        fake_stream,
        auto_press_ms: args.auto_press_ms,
        dry_paste: args.dry_paste,
        no_hook: args.no_hook,
        force_game_secs: args.force_game_secs,
    };
    if let Err(e) = tray::run(opts, args.open_settings) {
        log::error!("çalışma hatası: {e}");
    }
    log::info!("Fısıltı kapandı");
}
