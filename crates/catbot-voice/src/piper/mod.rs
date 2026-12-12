// SPDX-License-Identifier: Apache-2.0
//! Piper in pure Rust (voice stage R3a, Moo's decision of 2026-12-12: the voice engines all in
//! Rust). No Rust version of Piper ran on Candle, so Catbot writes its own: `vits.rs` is the
//! model, `onnx.rs` reads its weights out of the voice's own `.onnx` file (the one Settings ›
//! Voice already downloads for Piper), and `phonemes.rs` turns text into its phoneme numbers.

pub mod onnx;
pub mod phonemes;
pub mod vits;

use std::path::Path;

pub use vits::Scales;

/// A Piper voice, loaded.
pub struct Piper {
    vits: vits::Vits,
    phonemes: phonemes::Phonemes,
    sample_rate: u32,
}

/// The pause put between sentences, in seconds.
const BETWEEN_SENTENCES: f32 = 0.15;

impl Piper {
    /// Loads a voice: its model (`.onnx`), `tokens.txt` and word list.
    pub fn load(model: &Path, tokens: &Path, lexicon: &Path) -> Result<Self, String> {
        let read = |p: &Path| std::fs::read(p).map_err(|e| format!("couldn't read {}: {e}", p.display()));
        let voice = onnx::read(&read(model)?)?;
        let sample_rate = voice.metadata.get("sample_rate").and_then(|r| r.parse().ok()).unwrap_or(22_050);
        let text = |p: &Path| String::from_utf8(read(p)?).map_err(|_| format!("{} isn't text", p.display()));
        let phonemes = phonemes::Phonemes::load(&text(tokens)?, &text(lexicon)?)?;
        Ok(Piper { vits: vits::Vits::load(voice)?, phonemes, sample_rate })
    }

    /// Samples a second (Piper's low voices 16,000, the others 22,050).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The words spoken, a sentence at a time. `speed` 1 is normal, 2 twice as fast.
    pub fn speak(&self, text: &str, speed: Option<f32>) -> Result<Vec<f32>, String> {
        let scales = Scales { length: 1.0 / speed.unwrap_or(1.0).clamp(0.25, 4.0), ..Scales::default() };
        // The same noise for the same words, so a line sounds the same each time it's read.
        let seed = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
        let mut noise = vits::Noise::new(seed);
        let gap = vec![0.0; (BETWEEN_SENTENCES * self.sample_rate as f32) as usize];
        let mut out = Vec::new();
        for ids in self.phonemes.sentences(text) {
            if !out.is_empty() {
                out.extend_from_slice(&gap);
            }
            out.extend(self.vits.speak(&ids, scales, &mut noise)?);
        }
        Ok(out)
    }

    /// One sentence in the IPA Piper is given (for checking).
    pub fn ipa(&self, sentence: &str) -> String {
        self.phonemes.ipa(sentence)
    }
}

#[cfg(test)]
mod tests {
    /// Speaks with a real Piper voice (the folder in CATBOT_PIPER_DIR, as Settings › Voice
    /// downloads it): `cargo test -p catbot-voice real_piper -- --ignored`.
    #[test]
    #[ignore = "needs a Piper voice, about 70 MB"]
    fn real_piper_speaks() {
        let dir = std::path::PathBuf::from(std::env::var("CATBOT_PIPER_DIR").expect("CATBOT_PIPER_DIR"));
        let started = std::time::Instant::now();
        let piper = super::Piper::load(&dir.join("model.onnx"), &dir.join("tokens.txt"), &dir.join("lexicon-en-us.txt")).expect("loads");
        let loaded = started.elapsed();
        let line = "Hello! This is how replies will sound.";
        eprintln!("{}", piper.ipa(line));
        let started = std::time::Instant::now();
        let samples = piper.speak(line, None).expect("speaks");
        let seconds = samples.len() as f64 / piper.sample_rate() as f64;
        eprintln!("loaded in {loaded:?}; {seconds:.2} s of speech made in {:?}", started.elapsed());
        assert!(seconds > 1.0 && seconds < 6.0, "{seconds} s");
        assert!(samples.iter().fold(0f32, |m, s| m.max(s.abs())) > 0.05, "it made sound");
        if let Ok(out) = std::env::var("CATBOT_PIPER_OUT") {
            std::fs::write(out, crate::kokoro::wav(&samples, piper.sample_rate())).expect("written");
        }
    }
}
