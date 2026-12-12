// SPDX-License-Identifier: MIT OR Apache-2.0
//! any-tts's supporting pieces that Kokoro uses (its error type, convolution and LSTM layers,
//! and attention), copied from any-tts 0.2.0's src/error.rs, src/layers/ and src/tensor_utils.rs.

pub mod conv;
pub mod error;
pub mod lstm;
pub mod tensor_utils;
