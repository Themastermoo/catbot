//! Fitting a request into a local model's memory (stage 37.10).
//!
//! A model on this computer (Ollama, LM Studio) holds only so many tokens, and its instructions,
//! tools, the chat so far and the turn's tool results all go with every step. Moo's choices
//! (2026-12-14): only local models are fitted; older messages are summarised, by the same
//! local model, so the chat stays on his PC; a note in the chat says so; a quarter of the
//! memory (at least 1,024 tokens) stays free for the answer.
//!
//! Before each step, `api.rs` checks the request against the room it has, and if it's over:
//! 1. older tool results from this turn give way to a line saying so (the newest stay);
//! 2. older messages are summarised (`plan_summary` picks them; `api.rs` asks the model);
//! 3. the newest tool result, if that alone is too big, loses its middle;
//! 4. if even that doesn't fit, the turn stops before sending, and says why.
//!
//! The system prompt, the tools and the person's latest message are never shortened. Tokens are
//! guessed from bytes (`Fit::per_token`, three bytes a token until the model reports its real
//! count, then from that).

use serde_json::{Value, json};

/// What stands where a tool result was left out.
pub const LEFT_OUT: &str = "(This tool result was left out to fit the model's memory. Run the tool again if you still need it.)";

/// How a request is fitted: the model's memory and how many bytes a token takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    /// How many tokens the model holds.
    pub window: u64,
    /// Bytes per token, as last measured (3.0 until then: on the safe side for English).
    pub per_token: f64,
}

impl Fit {
    pub fn new(window: u64) -> Fit {
        Fit { window, per_token: 3.0 }
    }

    /// Room kept for the answer: a quarter of the memory, at least 1,024 tokens.
    pub fn answer_room(&self) -> u64 {
        (self.window / 4).max(1024).min(self.window / 2)
    }

    /// How many tokens a request may take.
    pub fn budget(&self) -> u64 {
        self.window.saturating_sub(self.answer_room())
    }

    /// Tokens guessed for so many bytes.
    pub fn tokens(&self, bytes: usize) -> u64 {
        (bytes as f64 / self.per_token).ceil() as u64
    }

    /// Learns the real bytes per token from a step the model counted (kept between 2 and 6,
    /// so one odd count can't throw it far).
    pub fn learn(&mut self, bytes: usize, tokens: u64) {
        if tokens > 100 {
            self.per_token = (bytes as f64 / tokens as f64).clamp(2.0, 6.0);
        }
    }

    /// Whether a request of so many bytes fits.
    pub fn fits(&self, bytes: usize) -> bool {
        self.tokens(bytes) <= self.budget()
    }
}

/// The bytes a request takes: its messages and its tools, as sent.
pub fn request_bytes(messages: &[Value], tools: &Value) -> usize {
    serde_json::to_vec(messages).map_or(0, |v| v.len()) + serde_json::to_vec(tools).map_or(0, |v| v.len())
}

/// Step 1: older tool results give way, oldest first, until the request fits. Those after the
/// latest step's call stay. Returns how many gave way.
pub fn leave_out_old_results(messages: &mut [Value], tools: &Value, fit: &Fit) -> usize {
    let last_call = messages.iter().rposition(|m| m["role"] == "assistant" && m.get("tool_calls").is_some());
    let Some(last_call) = last_call else { return 0 };
    let mut left = 0;
    for i in 0..last_call {
        if fit.fits(request_bytes(messages, tools)) {
            break;
        }
        if messages[i]["role"] == "tool" && messages[i]["content"] != LEFT_OUT {
            messages[i]["content"] = json!(LEFT_OUT);
            left += 1;
        }
    }
    left
}

/// Step 2: which of the chat's earlier messages to summarise so the rest fits with a summary of
/// `summary_tokens`: messages `1..end` (after the system prompt), never the person's latest
/// (`keep_from`, the index of the newest message that must stay whole). None when summarising
/// all it may still wouldn't make room.
pub fn plan_summary(messages: &[Value], tools: &Value, fit: &Fit, keep_from: usize, summary_tokens: u64) -> Option<usize> {
    if keep_from <= 1 {
        return None;
    }
    let total = request_bytes(messages, tools);
    let room = fit.budget().saturating_sub(summary_tokens);
    let mut freed = 0usize;
    for end in 2..=keep_from {
        freed += serde_json::to_vec(&messages[end - 1]).map_or(0, |v| v.len()) + 1;
        if fit.tokens(total.saturating_sub(freed)) <= room {
            return Some(end);
        }
    }
    None
}

/// Step 3: the newest tool result loses its middle so the request fits, keeping its start and
/// end. False when there's no tool result to cut, or cutting it all wouldn't do.
pub fn cut_newest_result(messages: &mut [Value], tools: &Value, fit: &Fit) -> bool {
    let Some(i) = messages.iter().rposition(|m| m["role"] == "tool") else { return false };
    let Some(text) = messages[i]["content"].as_str().map(str::to_string) else { return false };
    let over = fit.tokens(request_bytes(messages, tools)).saturating_sub(fit.budget());
    let cut_bytes = (over as f64 * fit.per_token).ceil() as usize + 200;
    if cut_bytes >= text.len() {
        return false;
    }
    let keep = text.len() - cut_bytes;
    let head = floor_char(&text, keep * 2 / 3);
    let tail_from = ceil_char(&text, text.len() - (keep - head.len()));
    let lines_cut = text[head.len()..tail_from].lines().count();
    messages[i]["content"] = json!(format!(
        "{head}\n… ({lines_cut} lines from the middle left out to fit the model's memory; ask for that part on its own if you need it) …\n{}",
        &text[tail_from..]
    ));
    true
}

fn floor_char(text: &str, mut at: usize) -> &str {
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    &text[..at]
}

fn ceil_char(text: &str, mut at: usize) -> usize {
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// The chat's earlier messages as the summariser reads them.
pub fn transcript(messages: &[Value], bot: &str) -> String {
    let mut out = String::new();
    for m in messages {
        let who = match m["role"].as_str() {
            Some("user") => "Person",
            Some("assistant") => bot,
            _ => continue,
        };
        let text = match &m["content"] {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
            _ => continue,
        };
        if !text.trim().is_empty() {
            out.push_str(&format!("{who}: {}\n\n", text.trim()));
        }
    }
    out
}

/// The transcript in pieces that each fit in one summarising request.
pub fn pieces(transcript: &str, most_bytes: usize) -> Vec<String> {
    let most_bytes = most_bytes.max(1_000);
    let mut out = Vec::new();
    let mut piece = String::new();
    for block in transcript.split_inclusive("\n\n") {
        let mut block = block;
        while !block.is_empty() {
            let room = most_bytes.saturating_sub(piece.len());
            if block.len() <= room {
                piece.push_str(block);
                break;
            }
            if !piece.is_empty() {
                out.push(std::mem::take(&mut piece));
                continue;
            }
            let part = floor_char(block, most_bytes);
            let part = if part.is_empty() { &block[..ceil_char(block, 1)] } else { part };
            out.push(part.to_string());
            block = &block[part.len()..];
        }
    }
    if !piece.trim().is_empty() {
        out.push(piece);
    }
    out
}

/// What the model is asked, to summarise a piece of the chat into the summary so far.
pub fn summary_request(so_far: Option<&str>, piece: &str, words: u64) -> Vec<Value> {
    let system = "You summarise a conversation between a person and an AI assistant so the assistant can carry on from the summary. \
                  Keep what matters for carrying on: what the person wants, decisions, facts, names, file paths, and what's done and left. \
                  Plain sentences or short bullets. Write only the summary.";
    let ask = match so_far {
        Some(so_far) => format!("The summary so far:\n{so_far}\n\nThe conversation after it:\n{piece}\nWrite one summary of all of it, at most {words} words."),
        None => format!("The conversation:\n{piece}\nSummarise it in at most {words} words."),
    };
    vec![json!({ "role": "system", "content": system }), json!({ "role": "user", "content": ask })]
}

/// How the summary stands in for the messages it covers.
pub fn summary_message(summary: &str) -> Value {
    json!({ "role": "user", "content": format!("[Summary of this chat up to here, written when it got too long for the model's memory; the messages after it follow in full.]\n{}", summary.trim()) })
}

/// Whether an API's refusal says the request is longer than the model holds, and how many tokens
/// it holds if it says. Ollama: "the input length exceeds the context length"; LM Studio: "…
/// loaded with context length of only 4096 tokens"; others "maximum context length is 8192".
pub fn too_long(said: &str) -> Option<Option<u64>> {
    let lower = said.to_lowercase();
    let about_room = ["context length", "context window", "context size", "maximum context", "max context", "n_ctx", "num_ctx"].iter().any(|w| lower.contains(w));
    let too = ["exceed", "too long", "too large", "longer than", "overflow", "only", "greater than", "more than"].iter().any(|w| lower.contains(w));
    if !(about_room && too) && !lower.contains("prompt is too long") {
        return None;
    }
    // The smallest number that isn't how far over ("by 642 tokens").
    let mut numbers = Vec::new();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    for (i, word) in words.iter().enumerate() {
        if let Ok(n) = word.parse::<u64>()
            && n >= 256
            && !(i > 0 && words[i - 1] == "by")
        {
            numbers.push(n);
        }
    }
    Some(numbers.into_iter().min())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(sizes: &[(&str, usize)]) -> Vec<Value> {
        sizes.iter().map(|(role, n)| json!({ "role": role, "content": "x".repeat(*n) })).collect()
    }

    #[test]
    fn the_room_leaves_a_quarter_for_the_answer() {
        assert_eq!((Fit::new(8192).answer_room(), Fit::new(8192).budget()), (2048, 6144));
        assert_eq!(Fit::new(2048).answer_room(), 1024, "at least 1,024");
        assert_eq!(Fit::new(1500).answer_room(), 750, "never more than half");
        let mut fit = Fit::new(8192);
        assert_eq!(fit.tokens(3000), 1000);
        fit.learn(4000, 1000);
        assert_eq!(fit.tokens(4000), 1000);
        fit.learn(100_000, 1000);
        assert_eq!(fit.per_token, 6.0, "one odd count can't throw it far");
    }

    #[test]
    fn older_tool_results_give_way_first_and_the_newest_stay() {
        let fit = Fit::new(8192); // 6,144 tokens of room: 18,432 bytes
        let tools = json!([]);
        let mut messages = chat(&[("system", 1000), ("user", 500), ("assistant", 10), ("tool", 8000), ("tool", 8000), ("assistant", 10), ("tool", 6000)]);
        messages[2]["tool_calls"] = json!([]);
        messages[5]["tool_calls"] = json!([]);
        assert!(!fit.fits(request_bytes(&messages, &tools)));
        assert_eq!(leave_out_old_results(&mut messages, &tools, &fit), 1);
        assert_eq!(messages[3]["content"], LEFT_OUT);
        assert_ne!(messages[4]["content"], LEFT_OUT, "only as many as it takes");
        assert_eq!(messages[6]["content"].as_str().unwrap().len(), 6000, "the newest step's result stays");
        assert!(fit.fits(request_bytes(&messages, &tools)));
    }

    #[test]
    fn a_summary_takes_the_oldest_messages_it_must_and_never_the_latest() {
        let fit = Fit::new(8192);
        let tools = json!([]);
        let messages = chat(&[("system", 1000), ("user", 6000), ("assistant", 6000), ("user", 6000), ("assistant", 3000), ("user", 2000)]);
        // 24,000+ bytes: the two oldest go into a summary of up to 1,000 tokens.
        assert_eq!(plan_summary(&messages, &tools, &fit, 5, 1000), Some(3));
        assert_eq!(plan_summary(&messages, &tools, &fit, 1, 1000), None, "nothing it may summarise");
        let huge = chat(&[("system", 1000), ("user", 6000), ("user", 30_000)]);
        assert_eq!(plan_summary(&huge, &tools, &fit, 2, 1000), None, "the latest alone is too big");
    }

    #[test]
    fn the_newest_result_loses_its_middle() {
        let fit = Fit::new(8192);
        let tools = json!([]);
        let result: String = (1..=2000).map(|n| format!("line {n}\n")).collect();
        let mut messages = chat(&[("system", 1000), ("user", 500), ("assistant", 10)]);
        messages.push(json!({ "role": "tool", "content": result }));
        assert!(cut_newest_result(&mut messages, &tools, &fit));
        let cut = messages[3]["content"].as_str().unwrap();
        assert!(cut.starts_with("line 1\n") && cut.trim_end().ends_with("line 2000"), "start and end kept");
        assert!(cut.contains("lines from the middle left out"));
        assert!(fit.fits(request_bytes(&messages, &tools)));
        let mut too_big = chat(&[("system", 30_000), ("tool", 100)]);
        assert!(!cut_newest_result(&mut too_big, &tools, &fit), "cutting it all wouldn't do");
    }

    #[test]
    fn the_chat_is_summarised_in_pieces_that_fit() {
        let messages = vec![json!({ "role": "system", "content": "rules" }), json!({ "role": "user", "content": "Plant beans." }), json!({ "role": "assistant", "content": "Done." })];
        assert_eq!(transcript(&messages, "Batkol"), "Person: Plant beans.\n\nBatkol: Done.\n\n");
        let long = "Person: ".to_string() + &"word ".repeat(1000) + "\n\nBatkol: ok\n\n";
        let parts = pieces(&long, 1500);
        assert!(parts.len() >= 4 && parts.iter().all(|p| p.len() <= 1500), "{:?}", parts.iter().map(String::len).collect::<Vec<_>>());
        assert_eq!(parts.concat(), long);
        let ask = summary_request(Some("Beans planted."), "Person: water them", 300);
        assert!(ask[1]["content"].as_str().unwrap().starts_with("The summary so far:\nBeans planted."));
        assert!(summary_message("  Beans.  ")["content"].as_str().unwrap().ends_with("follow in full.]\nBeans."));
    }

    #[test]
    fn refusals_for_length_are_known_with_the_room_they_name() {
        assert_eq!(too_long("the input length exceeds the context length"), Some(None));
        assert_eq!(too_long("requested 8834 tokens, which exceeds the context length of 8192"), Some(Some(8192)));
        assert_eq!(too_long("Trying to keep the first 9000 tokens when context the overflows. However, the model is loaded with context length of only 4096 tokens"), Some(Some(4096)));
        assert_eq!(too_long("This model's maximum context length is 8192 tokens, you requested 9000 (exceeded by 808)"), Some(Some(8192)));
        assert_eq!(too_long("model 'x' not found"), None);
        assert_eq!(too_long("tool calls aren't supported"), None);
    }
}
