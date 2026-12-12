// SPDX-License-Identifier: Apache-2.0
//! Whisper in pure Rust (voice stage R1, Moo's decision 2026-12-08: the voice engines all in
//! Rust in the end). Hugging Face's Candle runs OpenAI's own Whisper files (`config.json`,
//! `tokenizer.json`, `model.safetensors`) on the CPU, with no C or C++ anywhere, so it builds the
//! same for Linux, Windows and Android. Catbot's own code; Candle is MIT or Apache-2.0.
//!
//! Kept loaded once made ([`Whisper::load`]), so a recording doesn't reload the model the way
//! the sherpa-onnx program did for every one.

use std::collections::HashMap;
use std::path::Path;

use candle_core::{D, Device, IndexOp, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::whisper::{self as m, Config, audio, model::Whisper as Model};

/// What can go wrong, in words.
pub type Result<T> = std::result::Result<T, String>;

fn said<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// A Whisper model, loaded and ready.
pub struct Whisper {
    model: Model,
    config: Config,
    filters: Vec<f32>,
    words: Words,
    /// Added to the logits before choosing a token: −∞ for the tokens Whisper must never say.
    suppress: Tensor,
    /// Also kept from the first word: the end, and a blank.
    not_first: Tensor,
    sot: u32,
    transcribe: u32,
    no_timestamps: u32,
    eot: u32,
    /// The language token for a model that speaks many (`None` for an English-only one).
    english: Option<u32>,
    device: Device,
}

impl Whisper {
    /// Loads the model from its folder: `config.json`, `tokenizer.json` and `model.safetensors`.
    pub fn load(dir: &Path) -> Result<Self> {
        let device = Device::Cpu;
        let config: Config = serde_json::from_slice(&std::fs::read(dir.join("config.json")).map_err(said("reading config.json"))?).map_err(said("config.json"))?;
        let words = Words::load(&dir.join("tokenizer.json"))?;
        // SAFETY: the model file is Catbot's own download, checked by its SHA-256, and isn't
        // changed while it's mapped.
        let vb = unsafe { VarBuilder::from_mmaped_safetensors(&[dir.join("model.safetensors")], m::DTYPE, &device) }.map_err(said("model.safetensors"))?;
        let model = Model::load(&vb, config.clone()).map_err(said("loading Whisper"))?;
        let token = |name: &str| words.id(name).ok_or_else(|| format!("tokenizer.json has no {name}"));
        let (sot, transcribe, no_timestamps, eot) = (token(m::SOT_TOKEN)?, token(m::TRANSCRIBE_TOKEN)?, token(m::NO_TIMESTAMPS_TOKEN)?, token(m::EOT_TOKEN)?);
        // A model that speaks many languages has a token for each; an English-only one doesn't.
        let english = words.id("<|en|>").filter(|_| words.id("<|fr|>").is_some());
        let suppress: Vec<f32> = (0..config.vocab_size as u32)
            .map(|i| if config.suppress_tokens.contains(&i) || i == no_timestamps { f32::NEG_INFINITY } else { 0.0 })
            .collect();
        let suppress = Tensor::new(suppress.as_slice(), &device).map_err(said("suppress"))?;
        let blank = words.id("Ġ");
        let not_first: Vec<f32> = (0..config.vocab_size as u32).map(|i| if i == eot || Some(i) == blank { f32::NEG_INFINITY } else { 0.0 }).collect();
        let not_first = Tensor::new(not_first.as_slice(), &device).map_err(said("suppress"))?;
        let filters = mel_filters(16_000, m::N_FFT, config.num_mel_bins);
        Ok(Whisper { model, config, filters, words, suppress, not_first, sot, transcribe, no_timestamps, eot, english, device })
    }

    /// Writes out what was said in 16 kHz mono audio (samples from −1 to 1).
    pub fn transcribe(&mut self, pcm: &[f32]) -> Result<String> {
        let mel = audio::pcm_to_mel(&self.config, pcm, &self.filters);
        let bins = self.config.num_mel_bins;
        let frames = mel.len() / bins;
        let mel = Tensor::from_vec(mel, (1, bins, frames), &self.device).map_err(said("mel"))?;
        // The frames that hold the recording (one every 160 samples). pcm_to_mel pads silence on
        // the end (Candle 0.11 pads at least 15 seconds, not 30: taking 30 off heard nothing in a
        // recording under 15 seconds, the stage R2b fix). Each piece is a full 30 seconds where
        // there's room, padding and all, as Whisper was trained on; the padding alone isn't heard.
        let mut text = String::new();
        for (seek, size) in pieces(pcm.len(), frames) {
            let segment = mel.narrow(2, seek, size).map_err(said("segment"))?;
            let piece = self.segment(&segment)?;
            if !piece.trim().is_empty() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(piece.trim());
            }
        }
        Ok(text)
    }

    /// One 30-second (or shorter) piece, decoded greedily, as Whisper does at temperature 0.
    fn segment(&mut self, mel: &Tensor) -> Result<String> {
        let features = self.model.encoder.forward(mel, true).map_err(said("encoder"))?;
        let mut tokens = vec![self.sot];
        tokens.extend(self.english);
        tokens.extend([self.transcribe, self.no_timestamps]);
        let start = tokens.len();
        let most = self.config.max_target_positions / 2;
        for i in 0..most {
            let input = Tensor::new(tokens.as_slice(), &self.device).and_then(|t| t.unsqueeze(0)).map_err(said("tokens"))?;
            let ys = self.model.decoder.forward(&input, &features, i == 0).map_err(said("decoder"))?;
            let (_, length, _) = ys.dims3().map_err(said("decoder"))?;
            let logits = self
                .model
                .decoder
                .final_linear(&ys.i((..1, length - 1..)).map_err(said("decoder"))?)
                .and_then(|l| l.i(0))
                .and_then(|l| l.i(0))
                .and_then(|l| l.broadcast_add(&self.suppress))
                .map_err(said("logits"))?;
            // As OpenAI's Whisper does ("suppress blank"): the first word can't be the end or a
            // blank, which otherwise now and then heard nothing in clear speech (stage R3a).
            let logits = if i == 0 { logits.broadcast_add(&self.not_first).map_err(said("logits"))? } else { logits };
            let next = logits.argmax(D::Minus1).and_then(|t| t.to_scalar::<u32>()).map_err(said("choosing"))?;
            if next == self.eot || tokens.len() > self.config.max_target_positions {
                break;
            }
            tokens.push(next);
        }
        Ok(self.words.decode(&tokens[start..], self.eot))
    }
}

/// Where each piece of a recording of `samples` starts in its padded mel spectrogram of `frames`,
/// and how long it is: 30 seconds where there's room, until the recording's own frames are all in.
fn pieces(samples: usize, frames: usize) -> Vec<(usize, usize)> {
    let content = samples.div_ceil(m::HOP_LENGTH).min(frames);
    let mut out = Vec::new();
    let mut seek = 0;
    while seek < content {
        let size = (frames - seek).min(m::N_FRAMES);
        out.push((seek, size));
        seek += size;
    }
    out
}

/// Reads a WAV recording into 16 kHz mono samples from −1 to 1.
pub fn wav_to_pcm(wav: &[u8]) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::new(std::io::Cursor::new(wav)).map_err(said("the recording"))?;
    let spec = reader.spec();
    if spec.sample_rate != 16_000 {
        return Err(format!("the recording is {} Hz; Whisper here takes 16 kHz", spec.sample_rate));
    }
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader.samples::<i32>().map(|s| s.map(|s| s as f32 / scale)).collect::<std::result::Result<_, _>>().map_err(said("the recording"))?
        }
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<std::result::Result<_, _>>().map_err(said("the recording"))?,
    };
    let channels = usize::from(spec.channels.max(1));
    Ok(samples.chunks(channels).map(|c| c.iter().sum::<f32>() / channels as f32).collect())
}

/// Whisper's mel filters, as `librosa.filters.mel(sr, n_fft, n_mels)` makes them (Slaney's mel
/// scale and area normalisation), which is how OpenAI made the table Whisper ships: one row of
/// `n_fft / 2 + 1` weights per mel band.
pub fn mel_filters(sample_rate: usize, n_fft: usize, n_mels: usize) -> Vec<f32> {
    // Slaney: linear below 1 kHz (200/3 Hz a mel), logarithmic above.
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    const MIN_LOG_MEL: f64 = MIN_LOG_HZ / F_SP;
    let log_step = 6.4_f64.ln() / 27.0;
    let to_mel = |hz: f64| if hz >= MIN_LOG_HZ { MIN_LOG_MEL + (hz / MIN_LOG_HZ).ln() / log_step } else { hz / F_SP };
    let to_hz = |mel: f64| if mel >= MIN_LOG_MEL { MIN_LOG_HZ * (log_step * (mel - MIN_LOG_MEL)).exp() } else { F_SP * mel };
    let bins = n_fft / 2 + 1;
    let top = sample_rate as f64 / 2.0;
    let fft_freqs: Vec<f64> = (0..bins).map(|i| top * i as f64 / (bins - 1) as f64).collect();
    let (low, high) = (to_mel(0.0), to_mel(top));
    let mel_freqs: Vec<f64> = (0..n_mels + 2).map(|i| to_hz(low + (high - low) * i as f64 / (n_mels + 1) as f64)).collect();
    let mut weights = vec![0f32; n_mels * bins];
    for band in 0..n_mels {
        let (left, centre, right) = (mel_freqs[band], mel_freqs[band + 1], mel_freqs[band + 2]);
        let area = 2.0 / (right - left);
        for (k, &f) in fft_freqs.iter().enumerate() {
            let rising = (f - left) / (centre - left);
            let falling = (right - f) / (right - centre);
            weights[band * bins + k] = (rising.min(falling).max(0.0) * area) as f32;
        }
    }
    weights
}

/// Whisper's words: GPT-2's byte-level pieces, read straight from `tokenizer.json` (no
/// tokenizer library is needed only to turn tokens back into text).
struct Words {
    pieces: Vec<String>,
    ids: HashMap<String, u32>,
    bytes: HashMap<char, u8>,
}

impl Words {
    fn load(path: &Path) -> Result<Self> {
        let file: serde_json::Value = serde_json::from_slice(&std::fs::read(path).map_err(said("reading tokenizer.json"))?).map_err(said("tokenizer.json"))?;
        let mut ids: HashMap<String, u32> = HashMap::new();
        for (piece, id) in file["model"]["vocab"].as_object().ok_or("tokenizer.json has no vocabulary")? {
            if let Some(id) = id.as_u64() {
                ids.insert(piece.clone(), id as u32);
            }
        }
        for added in file["added_tokens"].as_array().into_iter().flatten() {
            if let (Some(piece), Some(id)) = (added["content"].as_str(), added["id"].as_u64()) {
                ids.insert(piece.to_string(), id as u32);
            }
        }
        let size = ids.values().max().map_or(0, |m| *m as usize + 1);
        let mut pieces = vec![String::new(); size];
        for (piece, id) in &ids {
            pieces[*id as usize] = piece.clone();
        }
        Ok(Words { pieces, ids, bytes: byte_letters() })
    }

    fn id(&self, piece: &str) -> Option<u32> {
        self.ids.get(piece).copied()
    }

    /// The text of tokens, leaving out the special ones (`<|…|>`) and everything from the end.
    fn decode(&self, tokens: &[u32], eot: u32) -> String {
        let mut raw = Vec::new();
        for &t in tokens {
            if t >= eot {
                continue;
            }
            let Some(piece) = self.pieces.get(t as usize) else { continue };
            if piece.starts_with("<|") && piece.ends_with("|>") {
                continue;
            }
            raw.extend(piece.chars().filter_map(|c| self.bytes.get(&c).copied()));
        }
        String::from_utf8_lossy(&raw).into_owned()
    }
}

/// GPT-2's map from the letters its pieces are written in back to the bytes they stand for.
fn byte_letters() -> HashMap<char, u8> {
    let mut plain: Vec<u32> = ('!' as u32..='~' as u32).chain('¡' as u32..='¬' as u32).chain('®' as u32..='ÿ' as u32).collect();
    let mut letters = plain.clone();
    let mut extra = 0;
    for b in 0..=255u32 {
        if !plain.contains(&b) {
            plain.push(b);
            letters.push(256 + extra);
            extra += 1;
        }
    }
    plain.into_iter().zip(letters).filter_map(|(b, c)| Some((char::from_u32(c)?, b as u8))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_recording_is_heard_in_one_full_piece() {
        // Candle pads at least 15 seconds (1,500 frames) up to a multiple of it: a 5-second
        // recording (500 frames) has 3,000, and once heard nothing at all (R2b's fix).
        assert_eq!(pieces(5 * 16_000, 3_000), vec![(0, 3_000)]);
        // 40 seconds (4,000 frames) has 6,000: two full pieces, and none of padding alone.
        assert_eq!(pieces(40 * 16_000, 6_000), vec![(0, 3_000), (3_000, 3_000)]);
        // 20 seconds: one piece; silence: none.
        assert_eq!(pieces(20 * 16_000, 4_500), vec![(0, 3_000)]);
        assert_eq!(pieces(0, 1_500), vec![]);
    }

    #[test]
    fn the_mel_filters_match_whispers_table() {
        let f = mel_filters(16_000, 400, 80);
        assert_eq!(f.len(), 80 * 201);
        // Band 0 runs 0 to 74.5 Hz, peaking at 37.2 Hz; bin 1 is 40 Hz, on its falling side:
        // (74.48 − 40) / 37.24 × 2 / 74.48 ≈ 0.02486, worked by hand from librosa's formula.
        let at = |band: usize, bin: usize| f[band * 201 + bin];
        assert!((at(0, 1) - 0.024_862).abs() < 1e-5, "{}", at(0, 1));
        assert!(at(0, 0).abs() < 1e-9 && at(0, 2).abs() < 1e-9);
        // Every band has some weight, and the top one reaches the last bins.
        assert!((0..80).all(|b| (0..201).any(|k| at(b, k) > 0.0)));
        assert!((190..201).any(|k| at(79, k) > 0.0));
    }

    #[test]
    fn gpt2_letters_come_back_as_bytes() {
        let letters = byte_letters();
        assert_eq!(letters.len(), 256);
        assert_eq!(letters.get(&'Ġ'), Some(&b' '));
        assert_eq!(letters.get(&'A'), Some(&b'A'));
        let words = Words { pieces: vec!["ĠHello".into(), ",".into(), "Ġworld".into(), "<|endoftext|>".into()], ids: HashMap::new(), bytes: letters };
        assert_eq!(words.decode(&[0, 1, 2, 3], 3), " Hello, world");
    }

    #[test]
    fn a_wav_becomes_samples() {
        let mut wav = std::io::Cursor::new(Vec::new());
        let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut writer = hound::WavWriter::new(&mut wav, spec).unwrap();
        for s in [0i16, 16_384, -32_768] {
            writer.write_sample(s).unwrap();
        }
        writer.finalize().unwrap();
        assert_eq!(wav_to_pcm(wav.get_ref()).unwrap(), vec![0.0, 0.5, -1.0]);
        let mut other = std::io::Cursor::new(Vec::new());
        hound::WavWriter::new(&mut other, hound::WavSpec { sample_rate: 44_100, ..spec }).unwrap().finalize().unwrap();
        assert!(wav_to_pcm(other.get_ref()).unwrap_err().contains("44100"));
    }
}
