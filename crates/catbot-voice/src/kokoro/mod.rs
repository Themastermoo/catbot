// SPDX-License-Identifier: Apache-2.0
//! Kokoro-82M in pure Rust (voice stage R2a, Moo's decisions 2026-12-08 and 2026-12-12: the voice
//! engines all in Rust, and "Copy any-tts's code in"). Copied from any-tts 0.2.0 (crates.io,
//! MIT OR Apache-2.0, github.com/TM9657/any-tts), fixed at that version and ours to fix, as with
//! Flowcat's pipeline. Its English pronunciation comes from voice-g2p (MIT) and Misaki (Apache-2.0)
//! word lists, kept compressed; no espeak. Each copied file says how Catbot changed it. Licences
//! and notices: third_party/any-tts.
//!
//! It reads the original Kokoro release (hexgrad/Kokoro-82M): `config.json`, the weights, and a
//! `voices/<name>.pt` per voice. Japanese and Chinese aren't brought in yet.

pub mod albert;
pub mod config;
pub mod decoder;
mod english_g2p;
pub mod espeak_compat;
mod g2p;
pub mod model;
pub mod phonemizer;
pub mod prosody;
pub mod text_encoder;
mod text_normalization;
pub mod support;

pub use model::KokoroModel;
pub use support::error::{TtsError, TtsResult};

/// American English pronunciation in Misaki's symbols, numbers said as words, for Piper's words
/// that aren't in its own word list (Catbot's own code, R3a).
pub(crate) fn english(text: &str) -> String {
    g2p::engine(false).convert(&text_normalization::normalize_numbers(text, "en-us"))
}

/// Loads Kokoro from its folder to run on the processor (Catbot's own code, R2b).
pub fn load(dir: &std::path::Path) -> TtsResult<KokoroModel> {
    KokoroModel::load(dir, candle_core::Device::Cpu)
}

/// Kokoro's samples as a 16-bit mono WAV file, as the window plays it (Catbot's own code, R2b).
pub fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // plain samples
    out.extend_from_slice(&1u16.to_le_bytes()); // one channel
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod catbot_tests {
    use super::*;

    #[test]
    fn samples_become_a_wav_file() {
        let made = wav(&[0.0, 1.0, -1.0, 2.0], 24_000);
        assert_eq!(&made[..4], b"RIFF");
        assert_eq!(made.len(), 44 + 8);
        assert_eq!(u32::from_le_bytes(made[24..28].try_into().unwrap()), 24_000);
        assert_eq!(i16::from_le_bytes([made[46], made[47]]), 32767);
        assert_eq!(i16::from_le_bytes([made[50], made[51]]), 32767, "louder than full is held at full");
    }

    /// Speaks with the real Kokoro files (the folder in CATBOT_KOKORO_DIR, as Settings › Voice
    /// downloads it): run by hand, `cargo test -p catbot-voice real_kokoro -- --ignored`.
    #[test]
    #[ignore = "needs Kokoro's files, about 340 MB"]
    fn real_kokoro_speaks() {
        let dir = std::env::var("CATBOT_KOKORO_DIR").expect("CATBOT_KOKORO_DIR");
        let started = std::time::Instant::now();
        let model = KokoroModel::load(std::path::Path::new(&dir), candle_core::Device::Cpu).expect("loads");
        let loaded = started.elapsed();
        let started = std::time::Instant::now();
        let samples = model.speak("Hello! This is how replies will sound.", "af_heart", None, None).expect("speaks");
        let seconds = samples.len() as f64 / model.sample_rate() as f64;
        eprintln!("loaded in {loaded:?}; {seconds:.2} s of speech made in {:?}", started.elapsed());
        assert!(seconds > 1.0 && seconds < 6.0, "{seconds} s");
        let loudest = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(loudest > 0.05, "it made sound: {loudest}");
        if let Ok(out) = std::env::var("CATBOT_KOKORO_OUT") {
            std::fs::write(out, wav(&samples, model.sample_rate())).expect("written");
        }
    }
}
