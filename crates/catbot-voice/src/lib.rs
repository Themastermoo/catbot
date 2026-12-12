// SPDX-License-Identifier: Apache-2.0
//
// Catbot's live voice pipeline (voice stage V0, Moo's decision on 2026-12-04: "use Flowcat's
// pipeline … just the code itself"). Copied from Flowcat (github.com/AreevAI/flowcat, commit
// 9eb2999, v0.1.1, Apache-2.0), fixed at that version, and trimmed to what Catbot needs: the
// frame and processor runtime, pipelines, observers, the voice detector's timing and the end of
// a turn, and audio resampling. Left out: phone lines (SIP), the cloud services, Gemini Live,
// the Python bridge, the ready-made telephony chain and the benchmarks. Flowcat's licence and
// notice are in third_party/flowcat/. Every copied file says how Catbot changed it.
#![allow(clippy::double_must_use)]

pub mod audio;
pub mod codec;
pub mod error;
pub mod kokoro;
pub mod observer;
pub mod piper;
pub mod pipeline;
pub mod processor;
pub mod service;
pub mod silero;
pub mod types;
pub mod whisper;

pub use error::{FlowcatError, Result};
pub use observer::{FrameEvent, FrameObserver, FramePushEvent, Observer};
pub use pipeline::{ParallelPipeline, Pipeline, PipelineRunner, PipelineTask, PipelineTaskParams};
pub use processor::frame::{AudioFrame, CustomFrame, Direction, Frame, FrameClass, FrameMeta, Language, LlmContext, StartParams, VadParams};
pub use processor::metrics::{LlmTokenUsage, MetricsData};
pub use processor::{Envelope, FrameProcessor, Link, ProcessorSetup, StopReason};
pub use types::AudioChunk;
