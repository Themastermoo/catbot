// SPDX-License-Identifier: Apache-2.0
//! Silero's voice detector in pure Rust (voice stage V3, Moo's decision 2026-12-08: the voice
//! engines all in Rust). Tells, 32 ms at a time, how likely it is that someone is speaking, in
//! place of the loudness-only check, so noise doesn't pass for talking.
//!
//! The network is Silero VAD v5's 16 kHz model, written out here layer by layer as Silero's own
//! tinygrad reference (`src/silero_vad/tinygrad_model.py`) does it, and run with Candle. Its
//! weights are Silero's `silero_vad_16k.safetensors` (1.2 MB, MIT; github.com/snakers4/silero-vad
//! at 446da2a), carried inside Catbot, so there's nothing to download. Licence in
//! third_party/silero-vad/.
//!
//! [`SileroVad`] puts it under Flowcat's start/stop timing ([`VadStateMachine`]).

use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;

use crate::audio::vad::{VadStateMachine, VolumeSmoother, window_volume};
use crate::processor::frame::{AudioFrame, VadParams};
use crate::service::{VadAnalyzer, VadState};

/// Silero's 16 kHz weights, carried in Catbot (SHA-256 64cf7fec…591797d).
const WEIGHTS: &[u8] = include_bytes!("../models/silero_vad_16k.safetensors");

/// New samples per step: 32 ms at 16 kHz.
pub const WINDOW: usize = 512;
/// Samples carried over from the step before, in front of the new ones.
const CONTEXT: usize = 64;
/// The STFT's reflected padding on the right.
const PAD: usize = 64;
const CUTOFF: usize = 129;
const HIDDEN: usize = 128;

pub type Result<T> = std::result::Result<T, String>;

fn said<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> String {
    move |e| format!("Silero ({what}): {e}")
}

/// The model, with what it remembers between steps.
pub struct Silero {
    stft: Tensor,
    convs: [(Tensor, Tensor, usize); 4],
    w_ih: Tensor,
    w_hh: Tensor,
    b: Tensor,
    final_w: Tensor,
    final_b: Tensor,
    h: Tensor,
    c: Tensor,
    context: Vec<f32>,
    device: Device,
}

impl Silero {
    pub fn new() -> Result<Self> {
        let device = Device::Cpu;
        let vb = VarBuilder::from_buffered_safetensors(WEIGHTS.to_vec(), DType::F32, &device).map_err(said("weights"))?;
        let get = |name: &str, shape: &[usize]| vb.get(shape, name).map_err(said("weights"));
        let conv = |n: usize, out: usize, inp: usize, stride: usize| -> Result<(Tensor, Tensor, usize)> {
            let bias = get(&format!("conv{n}.bias"), &[out])?.reshape((1, out, 1)).map_err(said("bias"))?;
            Ok((get(&format!("conv{n}.weight"), &[out, inp, 3])?, bias, stride))
        };
        let b = (get("lstm_cell.bias_ih", &[4 * HIDDEN])? + get("lstm_cell.bias_hh", &[4 * HIDDEN])?).map_err(said("bias"))?;
        let zeros = Tensor::zeros((1, HIDDEN), DType::F32, &device).map_err(said("state"))?;
        Ok(Silero {
            stft: get("stft_conv.weight", &[2 * CUTOFF, 1, 256])?,
            convs: [conv(1, 128, CUTOFF, 1)?, conv(2, 64, 128, 2)?, conv(3, 64, 64, 2)?, conv(4, 128, 64, 1)?],
            w_ih: get("lstm_cell.weight_ih", &[4 * HIDDEN, HIDDEN])?.t().map_err(said("lstm"))?,
            w_hh: get("lstm_cell.weight_hh", &[4 * HIDDEN, HIDDEN])?.t().map_err(said("lstm"))?,
            b,
            final_w: get("final_conv.weight", &[1, HIDDEN, 1])?.reshape((1, HIDDEN)).and_then(|w| w.t()).map_err(said("final"))?,
            final_b: get("final_conv.bias", &[1])?,
            h: zeros.clone(),
            c: zeros,
            context: vec![0.0; CONTEXT],
            device,
        })
    }

    /// Forgets what it heard before (a new conversation).
    pub fn reset(&mut self) -> Result<()> {
        self.h = self.h.zeros_like().map_err(said("state"))?;
        self.c = self.c.zeros_like().map_err(said("state"))?;
        self.context = vec![0.0; CONTEXT];
        Ok(())
    }

    /// How likely it is that the next 32 ms (`WINDOW` samples, −1 to 1) hold speech, 0 to 1.
    pub fn chance(&mut self, window: &[f32]) -> Result<f32> {
        if window.len() != WINDOW {
            return Err(format!("Silero takes {WINDOW} samples at a time, not {}", window.len()));
        }
        // The last 64 samples before, the 512 new ones, then 64 reflected from the end.
        let mut x = Vec::with_capacity(CONTEXT + WINDOW + PAD);
        x.extend_from_slice(&self.context);
        x.extend_from_slice(window);
        let n = x.len();
        self.context = x[n - CONTEXT..].to_vec();
        for i in 0..PAD {
            x.push(x[n - 2 - i]);
        }
        let x = Tensor::from_vec(x, (1, 1, n + PAD), &self.device).map_err(said("input"))?;
        // A short-time Fourier transform as a convolution, then each frequency's strength.
        let spec = x.conv1d(&self.stft, 0, 128, 1, 1).map_err(said("stft"))?;
        let re = spec.narrow(1, 0, CUTOFF).map_err(said("stft"))?;
        let im = spec.narrow(1, CUTOFF, CUTOFF).map_err(said("stft"))?;
        let mut x = (re.sqr().map_err(said("stft"))? + im.sqr().map_err(said("stft"))?).and_then(|m| m.sqrt()).map_err(said("stft"))?;
        for (w, b, stride) in &self.convs {
            x = x.conv1d(w, 1, *stride, 1, 1).and_then(|y| y.broadcast_add(b)).and_then(|y| y.relu()).map_err(said("encoder"))?;
        }
        // One time step is left: [1, 128].
        let x = x.squeeze(2).map_err(said("encoder"))?;
        // An LSTM cell, PyTorch's gate order (input, forget, cell, output).
        let gates = (x.matmul(&self.w_ih).map_err(said("lstm"))? + self.h.matmul(&self.w_hh).map_err(said("lstm"))?)
            .and_then(|g| g.broadcast_add(&self.b))
            .map_err(said("lstm"))?;
        let gate = |k: usize| gates.narrow(1, k * HIDDEN, HIDDEN).map_err(said("lstm"));
        let sigmoid = |t: Tensor| candle_nn::ops::sigmoid(&t).map_err(said("lstm"));
        let (i, f, g, o) = (sigmoid(gate(0)?)?, sigmoid(gate(1)?)?, gate(2)?.tanh().map_err(said("lstm"))?, sigmoid(gate(3)?)?);
        let c = ((f * &self.c).map_err(said("lstm"))? + (i * g).map_err(said("lstm"))?).map_err(said("lstm"))?;
        let h = (o * c.tanh().map_err(said("lstm"))?).map_err(said("lstm"))?;
        self.h = h.clone();
        self.c = c;
        let out = h.relu().and_then(|h| h.matmul(&self.final_w)).and_then(|y| y.broadcast_add(&self.final_b)).map_err(said("final"))?;
        let out = candle_nn::ops::sigmoid(&out).map_err(said("final"))?;
        out.flatten_all().and_then(|t| t.to_vec1::<f32>()).map(|v| v[0]).map_err(said("final"))
    }
}

/// Silero under Flowcat's start/stop timing: a [`VadAnalyzer`] for the voice pipeline.
pub struct SileroVad {
    model: Silero,
    timing: VadStateMachine,
    volume: VolumeSmoother,
    /// Samples waiting for a full window.
    pending: Vec<f32>,
    state: VadState,
}

impl SileroVad {
    pub fn new(params: VadParams) -> Result<Self> {
        Ok(SileroVad { model: Silero::new()?, timing: VadStateMachine::new(16_000, WINDOW, params), volume: VolumeSmoother::default(), pending: Vec::new(), state: VadState::Quiet })
    }
}

impl VadAnalyzer for SileroVad {
    fn sample_rate(&self) -> u32 {
        16_000
    }

    fn analyze(&mut self, audio: &AudioFrame) -> VadState {
        self.pending.extend(audio.pcm.iter().map(|s| f32::from(*s) / 32_768.0));
        while self.pending.len() >= WINDOW {
            let window: Vec<f32> = self.pending.drain(..WINDOW).collect();
            let pcm: Vec<i16> = window.iter().map(|s| (s * 32_768.0) as i16).collect();
            let volume = self.volume.smooth(window_volume(&pcm));
            // If the model fails, it counts as no speech rather than stopping the pipeline.
            let confidence = self.model.chance(&window).unwrap_or(0.0);
            self.state = self.timing.advance(confidence, volume);
        }
        self.state
    }

    fn set_params(&mut self, params: VadParams) {
        self.timing.set_params(params);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chances(samples: &[f32]) -> Vec<f32> {
        let mut model = Silero::new().unwrap();
        samples.chunks_exact(WINDOW).map(|w| model.chance(w).unwrap()).collect()
    }

    #[test]
    fn silence_and_a_steady_hum_are_not_speech() {
        assert!(chances(&vec![0.0; WINDOW * 20]).iter().all(|c| *c < 0.1));
        let hum: Vec<f32> = (0..WINDOW * 40).map(|i| 0.3 * (i as f32 * 2.0 * std::f32::consts::PI * 120.0 / 16_000.0).sin()).collect();
        let c = chances(&hum);
        assert!(c[10..].iter().all(|c| *c < 0.5), "{c:?}");
    }

    /// Silero's own test recording (tests/data/test.wav in its repo, a minute of speech with
    /// pauses): `CATBOT_SILERO_WAV=…/test.wav cargo test -p catbot-voice -- --ignored`.
    #[test]
    #[ignore]
    fn silero_s_recording_is_heard_as_speech_with_pauses() {
        let path = std::env::var("CATBOT_SILERO_WAV").expect("CATBOT_SILERO_WAV");
        let pcm = crate::whisper::wav_to_pcm(&std::fs::read(path).unwrap()).unwrap();
        let c = chances(&pcm);
        let speech = c.iter().filter(|c| **c > 0.5).count() as f32 / c.len() as f32;
        let line: String = c.chunks(16).map(|w| if w.iter().sum::<f32>() / w.len() as f32 > 0.5 { '#' } else { '.' }).collect();
        println!("speech in {:.0}% of windows; each mark is half a second:\n{line}", speech * 100.0);
        assert!(speech > 0.3 && speech < 0.95, "{speech}");
        assert!(c.iter().any(|c| *c > 0.9) && c.iter().any(|c| *c < 0.1));
    }

    #[test]
    fn it_takes_32_ms_at_a_time() {
        let mut model = Silero::new().unwrap();
        assert!(model.chance(&[0.0; 100]).is_err());
        assert!(model.chance(&[0.0; WINDOW]).is_ok());
    }
}
