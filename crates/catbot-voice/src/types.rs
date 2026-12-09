// SPDX-License-Identifier: Apache-2.0
// Copied from Flowcat (github.com/AreevAI/flowcat, commit 9eb2999, v0.1.1, flowcat-core/src/types.rs).
// Changed for Catbot (voice stage V0, 2026-12-08): trimmed to AudioChunk and ToolDecl (the phone-line, realtime and agent shapes left out).
//
//! Shared data types that flow across the trait seams.
//!
//! Audio is **16-bit little-endian mono PCM** internally; the sample rate is
//! carried explicitly on every buffer (see DESIGN.md "Trait contracts" and
//! "Audio path"). These type shapes are CONTRACTS other agents build against —
//! their names and fields are fixed; only `todo!()` bodies elsewhere get filled.
//!
//! Module-rename housekeeping (PROCESSOR-DESIGN §8.4, step M0): this module was
//! `frame.rs`; it holds *data shapes* (`AudioChunk`, `RealtimeEvent`, …), **not**
//! pipeline frames. It was renamed `types.rs` to avoid colliding with the new
//! [`crate::processor::frame`] module (the `Frame` enum). `crate::frame` remains
//! a deprecated re-export shim for one release (see `lib.rs`).

use serde::{Deserialize, Serialize};

/// A buffer of mono PCM audio with an explicit sample rate.
///
/// `pcm` is 16-bit signed little-endian samples, one channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioChunk {
    /// Mono 16-bit signed PCM samples.
    pub pcm: Vec<i16>,
    /// Sample rate of `pcm` in Hz (e.g. 8000 carrier, 16000 Gemini-in, 24000 Gemini-out).
    pub sample_rate: u32,
}

impl AudioChunk {
    /// Construct an `AudioChunk` from raw samples + rate.
    pub fn new(pcm: Vec<i16>, sample_rate: u32) -> Self {
        Self { pcm, sample_rate }
    }

    /// Number of samples (frames, since mono) in this chunk.
    pub fn len(&self) -> usize {
        self.pcm.len()
    }

    /// Whether this chunk carries no samples.
    pub fn is_empty(&self) -> bool {
        self.pcm.is_empty()
    }
}

/// A tool declaration for an LLM service.
///
/// `params` is a JSON-Schema object describing the function arguments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDecl {
    /// Function name (must be a valid identifier for the model's tool calling).
    pub name: String,
    /// Human/LLM-facing description of when to call it.
    pub description: String,
    /// JSON-Schema for the function parameters.
    pub params: serde_json::Value,
}
