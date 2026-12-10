//! Voice chat's ear, on the server (stage V3b, 2026-12-09, Moo: "go ahead and build" the
//! listening stage). The app streams the microphone here in small pieces (16 kHz, 16-bit); the
//! Rust voice detector (Silero, `catbot_voice::silero`) decides when the person starts talking and
//! when they've finished, and what they said goes to Whisper. It replaces the page's loudness
//! check, which noise fooled and a thinking pause cut short.
//!
//! "Finished" is a quiet as long as Settings › Voice › Wait before answering: 0.8 seconds (the
//! default) up to 5 minutes, so a slow thinker isn't cut off. A tap on voice chat's circle says
//! "go ahead now" at any time.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

/// Samples a second.
const RATE: usize = 16_000;
/// The detector's window: 32 ms.
const WINDOW: usize = 512;
/// Windows of speech in a row that start a turn (160 ms): a click or a cough doesn't.
const START_WINDOWS: usize = 5;
/// Speech at or above this chance starts a turn; below `QUIET` counts as quiet.
const SPEECH: f32 = 0.5;
const QUIET: f32 = 0.35;
/// Kept from before the start, so the first sound of the first word isn't cut (0.4 s).
const BEFORE: usize = RATE * 2 / 5;
/// Kept after the last speech: a little breath, not the whole wait (0.3 s).
const AFTER: usize = RATE * 3 / 10;
/// The longest that's heard in one go (10 minutes); then it's written out.
const MOST: usize = RATE * 600;
/// The wait's bounds, in milliseconds.
pub const WAIT_LEAST: u32 = 800;
pub const WAIT_MOST: u32 = 300_000;
/// An ear nobody has sent to for this long is let go.
const IDLE: Duration = Duration::from_secs(120);
/// At most this many voice chats listened to at once.
const MOST_EARS: usize = 8;

/// How likely a window holds speech.
pub trait Detector: Send {
    fn chance(&mut self, window: &[f32]) -> Result<f32, String>;
    fn reset(&mut self) -> Result<(), String>;
}

impl Detector for catbot_voice::silero::Silero {
    fn chance(&mut self, window: &[f32]) -> Result<f32, String> {
        catbot_voice::silero::Silero::chance(self, window).map_err(|e| e.to_string())
    }
    fn reset(&mut self) -> Result<(), String> {
        catbot_voice::silero::Silero::reset(self).map_err(|e| e.to_string())
    }
}

/// What a piece of audio came to.
#[derive(Debug, PartialEq)]
pub enum Heard {
    /// Nobody talking.
    Quiet,
    /// Someone talking (or pausing, within the wait).
    Talking,
    /// They've finished: what they said, from just before they started to just after they
    /// stopped.
    Said(Vec<f32>),
}

/// One voice chat's ear.
pub struct Ear {
    detector: Box<dyn Detector>,
    /// Samples not yet a whole window.
    loose: Vec<f32>,
    /// The last moments before anyone talked.
    before: VecDeque<f32>,
    /// Windows of speech in a row, before a start.
    run: usize,
    /// What's being said, once started.
    speech: Vec<f32>,
    talking: bool,
    /// Quiet since the last speech, in samples.
    quiet: usize,
    /// Where the last speech ended, in `speech`.
    voiced_to: usize,
}

impl Ear {
    pub fn new(detector: Box<dyn Detector>) -> Self {
        Ear { detector, loose: Vec::new(), before: VecDeque::new(), run: 0, speech: Vec::new(), talking: false, quiet: 0, voiced_to: 0 }
    }

    /// Back to listening for a start, as after the microphone rested.
    pub fn reset(&mut self) -> Result<(), String> {
        self.detector.reset()?;
        self.loose.clear();
        self.before.clear();
        self.run = 0;
        self.speech.clear();
        self.talking = false;
        self.quiet = 0;
        self.voiced_to = 0;
        Ok(())
    }

    /// Takes the next samples (−1 to 1); `wait` is the quiet that ends a turn.
    pub fn hear(&mut self, samples: &[f32], wait: Duration) -> Result<Heard, String> {
        let wait = (wait.as_millis() as usize).saturating_mul(RATE) / 1000;
        self.loose.extend_from_slice(samples);
        let whole = self.loose.len() / WINDOW * WINDOW;
        let windows: Vec<f32> = self.loose.drain(..whole).collect();
        for window in windows.chunks(WINDOW) {
            let chance = self.detector.chance(window)?;
            if !self.talking {
                self.before.extend(window);
                while self.before.len() > BEFORE {
                    self.before.pop_front();
                }
                self.run = if chance >= SPEECH { self.run + 1 } else { 0 };
                if self.run >= START_WINDOWS {
                    self.talking = true;
                    self.speech = self.before.drain(..).collect();
                    self.voiced_to = self.speech.len();
                    self.quiet = 0;
                    self.run = 0;
                }
                continue;
            }
            self.speech.extend_from_slice(window);
            if chance < QUIET {
                self.quiet += WINDOW;
            } else {
                self.quiet = 0;
                self.voiced_to = self.speech.len();
            }
            if self.quiet >= wait || self.speech.len() >= MOST {
                return Ok(Heard::Said(self.take()?));
            }
        }
        Ok(if self.talking { Heard::Talking } else { Heard::Quiet })
    }

    /// "Go ahead now": what's been said so far, if anything has.
    pub fn finish(&mut self) -> Result<Option<Vec<f32>>, String> {
        if !self.talking {
            return Ok(None);
        }
        Ok(Some(self.take()?))
    }

    /// The speech, without the long quiet after it, and the ear ready for the next turn.
    fn take(&mut self) -> Result<Vec<f32>, String> {
        let end = (self.voiced_to + AFTER).min(self.speech.len());
        let mut said = std::mem::take(&mut self.speech);
        said.truncate(end);
        self.reset()?;
        Ok(said)
    }
}

/// The ears of the open voice chats, by the id the app made for each.
static EARS: LazyLock<Mutex<HashMap<String, (Ear, Instant)>>> = LazyLock::new(Default::default);

/// 16-bit samples, little-endian, as the app sends them.
pub fn samples_of(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0).collect()
}

/// A 16 kHz mono WAV of `samples`, for Whisper and the online service.
pub fn wav_of(samples: &[f32]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&(RATE as u32).to_le_bytes());
    wav.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        wav.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    wav
}

/// `POST /api/voice/hear {id, pcm, fresh?, now?}`: the next piece of a voice chat's microphone
/// (`pcm`: base64 of 16 kHz 16-bit samples; `fresh`: the microphone rested before it; `now`: go
/// ahead now). Answers `{state: "quiet" | "talking" | "said", text?}`.
pub async fn hear(app: &std::sync::Arc<super::App>, body: &Value) -> Result<Value, String> {
    let id = body["id"].as_str().filter(|id| !id.is_empty() && id.len() <= 64).ok_or("which voice chat (\"id\")")?.to_string();
    let bytes = base64::engine::general_purpose::STANDARD.decode(body["pcm"].as_str().unwrap_or_default()).map_err(|_| "the audio isn't base64")?;
    let samples = samples_of(&bytes);
    let wait = Duration::from_millis(u64::from(super::voice::settings(app).listen.wait_ms.clamp(WAIT_LEAST, WAIT_MOST)));
    let heard = {
        let mut ears = EARS.lock().map_err(|_| "the ear broke")?;
        ears.retain(|_, (_, used)| used.elapsed() < IDLE);
        if !ears.contains_key(&id) {
            if ears.len() >= MOST_EARS {
                let oldest = ears.iter().min_by_key(|(_, (_, used))| *used).map(|(k, _)| k.clone());
                oldest.and_then(|k| ears.remove(&k));
            }
            let silero = catbot_voice::silero::Silero::new().map_err(|e| format!("the voice detector: {e}"))?;
            ears.insert(id.clone(), (Ear::new(Box::new(silero)), Instant::now()));
        }
        let (ear, used) = ears.get_mut(&id).expect("just put in");
        *used = Instant::now();
        if body["fresh"].as_bool() == Some(true) {
            ear.reset()?;
        }
        match ear.hear(&samples, wait)? {
            Heard::Said(said) => said,
            _ if body["now"].as_bool() == Some(true) => match ear.finish()? {
                Some(said) => said,
                None => return Ok(json!({ "state": "quiet" })),
            },
            Heard::Talking => return Ok(json!({ "state": "talking" })),
            Heard::Quiet => return Ok(json!({ "state": "quiet" })),
        }
    };
    let said = heard;
    if said.len() < RATE / 4 {
        return Ok(json!({ "state": "said", "text": "" }));
    }
    let text = super::voice::listen(app, bytes::Bytes::from(wav_of(&said))).await.map_err(|(_, why)| why)?;
    Ok(json!({ "state": "said", "text": text }))
}

/// `POST /api/voice/hear/close {id}`: voice chat ended.
pub fn close(body: &Value) {
    if let (Some(id), Ok(mut ears)) = (body["id"].as_str(), EARS.lock()) {
        ears.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech wherever the window is loud.
    struct Loud;
    impl Detector for Loud {
        fn chance(&mut self, window: &[f32]) -> Result<f32, String> {
            Ok(if window.iter().map(|s| s.abs()).sum::<f32>() / window.len() as f32 > 0.1 { 0.9 } else { 0.05 })
        }
        fn reset(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    fn secs(s: f32, loud: bool) -> Vec<f32> {
        vec![if loud { 0.5 } else { 0.0 }; (s * RATE as f32) as usize]
    }

    #[test]
    fn a_turn_ends_after_the_wait_and_keeps_only_a_little_quiet() {
        let mut ear = Ear::new(Box::new(Loud));
        let wait = Duration::from_millis(800);
        assert_eq!(ear.hear(&secs(1.0, false), wait).unwrap(), Heard::Quiet);
        assert_eq!(ear.hear(&secs(1.0, true), wait).unwrap(), Heard::Talking);
        // A pause shorter than the wait is part of it.
        assert_eq!(ear.hear(&secs(0.5, false), wait).unwrap(), Heard::Talking);
        assert_eq!(ear.hear(&secs(1.0, true), wait).unwrap(), Heard::Talking);
        let Heard::Said(said) = ear.hear(&secs(1.0, false), wait).unwrap() else { panic!("the wait has passed") };
        // 0.4 s before, 1 + 0.5 + 1 s, and 0.3 s after (to the window).
        let seconds = said.len() as f32 / RATE as f32;
        assert!((2.8..3.3).contains(&seconds), "{seconds}");
        // Ready for the next.
        assert_eq!(ear.hear(&secs(0.5, false), wait).unwrap(), Heard::Quiet);
    }

    #[test]
    fn a_long_wait_lets_a_slow_thinker_pause() {
        let mut ear = Ear::new(Box::new(Loud));
        let wait = Duration::from_secs(10);
        ear.hear(&secs(1.0, true), wait).unwrap();
        assert_eq!(ear.hear(&secs(8.0, false), wait).unwrap(), Heard::Talking);
        ear.hear(&secs(1.0, true), wait).unwrap();
        let Heard::Said(said) = ear.hear(&secs(11.0, false), wait).unwrap() else { panic!("done") };
        let seconds = said.len() as f32 / RATE as f32;
        assert!((10.2..10.6).contains(&seconds), "1 + 8 + 1 s and 0.3 s after; the long quiet after isn't sent to Whisper: {seconds}");
    }

    #[test]
    fn a_click_does_not_start_a_turn_and_go_ahead_now_ends_one() {
        let mut ear = Ear::new(Box::new(Loud));
        let wait = Duration::from_secs(300);
        assert_eq!(ear.hear(&secs(0.1, true), wait).unwrap(), Heard::Quiet, "100 ms is a click");
        assert_eq!(ear.finish().unwrap(), None, "nothing said yet");
        ear.hear(&secs(2.0, false), wait).unwrap();
        ear.hear(&secs(1.0, true), wait).unwrap();
        ear.hear(&secs(3.0, false), wait).unwrap();
        let said = ear.finish().unwrap().expect("what's been said");
        assert!(said.len() < RATE * 2);
    }

    #[test]
    fn pieces_of_any_size_add_up() {
        let mut ear = Ear::new(Box::new(Loud));
        let wait = Duration::from_millis(800);
        let all: Vec<f32> = [secs(0.5, false), secs(1.0, true), secs(1.5, false)].concat();
        let mut said = None;
        for piece in all.chunks(1365) {
            if let Heard::Said(s) = ear.hear(piece, wait).unwrap() {
                said = Some(s);
            }
        }
        assert!(said.is_some());
    }

    #[test]
    fn audio_goes_in_and_out_as_sixteen_bit() {
        let samples = samples_of(&[0x00, 0x40, 0x00, 0xc0]);
        assert_eq!(samples, [0.5, -0.5]);
        let wav = wav_of(&samples);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav.len(), 48);
        assert_eq!(catbot_voice::whisper::wav_to_pcm(&wav).unwrap().len(), 2);
    }
}
