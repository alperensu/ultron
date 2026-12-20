//! Kısa, yumuşak başlama/bitiş tonları: kodda sentezlenen PCM (dosya yok), `PlaySoundW` bellekten, eşzamansız.
//! Ses düşük seviyededir. Tonlar yalnız ilk çalışmada üretilir (tembel); kapalıyken hiç bellek tutulmaz.

use std::sync::OnceLock;

const RATE: u32 = 22_050;
/// En yüksek genlik (tam ölçeğin oranı): düşük ses.
const AMP: f32 = 0.16;
/// Başlama tonunun süresi (ms); kayıt tarafı tabanı bundan 200 ms sonra hesaplar.
pub const START_MS: u32 = 150;

/// (frekans Hz, süre ms) notalarından mono 16 bit WAV üretir. Yumuşak atak + üstel sönüm, hafif 2. harmonik.
pub fn synth(notes: &[(f32, u32)], amp: f32) -> Vec<u8> {
    let mut pcm: Vec<i16> = Vec::new();
    for &(f, ms) in notes {
        let n = (RATE as u64 * ms as u64 / 1000) as usize;
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            let total = n as f32 / RATE as f32;
            let attack = (t / 0.012).min(1.0);
            let decay = (-(t / total) * 3.2).exp();
            let tail = ((n - i) as f32 / (RATE as f32 * 0.02)).min(1.0);
            let s = ((std::f32::consts::TAU * f * t).sin() + 0.25 * (std::f32::consts::TAU * 2.0 * f * t).sin()) / 1.25;
            pcm.push((s * attack * decay * tail * amp * i16::MAX as f32) as i16);
        }
    }
    let data_len = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + pcm.len() * 2);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    w
}

static START: OnceLock<Vec<u8>> = OnceLock::new();
static END: OnceLock<Vec<u8>> = OnceLock::new();

fn play(buf: &'static [u8]) {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    // SAFETY: tampon 'static (OnceLock); SND_MEMORY ile eşzamansız çalarken geçerli kalır.
    unsafe {
        let _ = PlaySoundW(windows::core::PCWSTR(buf.as_ptr() as *const u16), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

/// Yükselen iki nota (başlama).
pub fn play_start() {
    play(START.get_or_init(|| synth(&[(660.0, 70), (880.0, START_MS - 70)], AMP)));
}

/// Alçalan iki nota (bitiş).
pub fn play_end() {
    play(END.get_or_init(|| synth(&[(880.0, 70), (587.0, 100)], AMP)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_basligi_ve_genlik() {
        let w = synth(&[(660.0, 70), (880.0, 80)], AMP);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
        let data_len = u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize;
        assert_eq!(w.len(), 44 + data_len);
        assert_eq!(data_len / 2, (RATE as usize * 70 / 1000) + (RATE as usize * 80 / 1000));
        let peak = w[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs()).max().unwrap();
        assert!(peak > 500, "ses var");
        assert!(peak as f32 <= AMP * i16::MAX as f32 * 1.01, "düşük seviye: {peak}");
    }
}
