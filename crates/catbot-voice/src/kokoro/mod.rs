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
