//! The soft "I corrected that" chime, synthesised in memory: no sound file to ship.
//!
//! Two notes (G5 then C6) with a short fade-in, an exponential decay and a quiet second
//! harmonic. `PlaySoundW` with `SND_ASYNC` keeps reading the buffer after the call returns,
//! so the WAV lives in a `static`.

use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

const RATE: u32 = 44_100;
/// (frequency in Hz, length in seconds)
const NOTES: [(f64, f64); 2] = [(783.99, 0.075), (1046.50, 0.140)];
const LEVEL: f64 = 0.28;

/// A complete 16-bit mono PCM WAV file.
pub fn chime_wav() -> Vec<u8> {
    let mut pcm: Vec<i16> = Vec::new();
    for (freq, secs) in NOTES {
        let n = (f64::from(RATE) * secs) as usize;
        let tail = (f64::from(RATE) * 0.003) as usize; // 3 ms fade-out: no click at the end of a note
        for i in 0..n {
            let t = i as f64 / f64::from(RATE);
            let attack = (t / 0.004).min(1.0);
            let decay = (-4.0 * t / secs).exp();
            let release = ((n - i) as f64 / tail as f64).min(1.0);
            let tone = ((std::f64::consts::TAU * freq * t).sin() + 0.25 * (std::f64::consts::TAU * 2.0 * freq * t).sin()) / 1.25;
            pcm.push((tone * attack * decay * release * LEVEL * f64::from(i16::MAX)) as i16);
        }
    }
    let data_len = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes()); // byte rate
    w.extend_from_slice(&2u16.to_le_bytes()); // block align
    w.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    w
}

static WAV: OnceLock<Vec<u8>> = OnceLock::new();

/// A silent 20 ms clip, played once at start-up so that loading winmm and opening the audio
/// device happens now and not inside the first automatic correction.
pub fn warm_up() {
    static SILENCE: OnceLock<Vec<u8>> = OnceLock::new();
    let wav = SILENCE.get_or_init(|| {
        let mut w = chime_wav();
        for b in &mut w[44..] {
            *b = 0;
        }
        w.truncate(44 + 2 * 882); // 20 ms at 44.1 kHz
        let data = (w.len() - 44) as u32;
        w[40..44].copy_from_slice(&data.to_le_bytes());
        w[4..8].copy_from_slice(&(data + 36).to_le_bytes());
        w
    });
    unsafe {
        let _ = PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

/// Play the chime without waiting for it.
pub fn chime() {
    let wav = WAV.get_or_init(chime_wav);
    unsafe {
        let _ = PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_is_a_well_formed_mono_16_bit_file() {
        let w = chime_wav();
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        let riff_len = u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_len + 8, w.len());
        let data_len = u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize;
        assert_eq!(&w[36..40], b"data");
        assert_eq!(w.len(), 44 + data_len);
        // 75 ms + 140 ms at 44.1 kHz
        let samples = data_len / 2;
        assert_eq!(samples, (44_100.0 * 0.075) as usize + (44_100.0 * 0.140) as usize);
    }

    #[test]
    fn chime_is_quiet_and_does_not_clip_or_click() {
        let w = chime_wav();
        let s: Vec<i16> = w[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        let peak = s.iter().map(|v| i32::from(*v).abs()).max().unwrap();
        assert!(peak > 3000 && peak < 12_000, "peak {peak} should be audible but soft");
        assert!(s[0].abs() < 200, "starts near zero");
        assert!(s[s.len() - 1].abs() < 200, "ends near zero");
    }
}
