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

/// How the list of a task's folded steps starts (stage 37.13).
pub const FOLDED: &str = "[Your earlier steps in this task, as a short list.";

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

    /// How far a request is cut back once it no longer fits (stage 37.13): to six tenths of
    /// what it may take. Cutting changes the start of what the model has read, so it reads it
    /// all again; cut well back, that happens once in many steps, not at every other one.
    pub fn settled(&self) -> u64 {
        self.budget() * 6 / 10
    }
}

/// The bytes a request takes: its messages and its tools, as sent.
pub fn request_bytes(messages: &[Value], tools: &Value) -> usize {
    serde_json::to_vec(messages).map_or(0, |v| v.len()) + serde_json::to_vec(tools).map_or(0, |v| v.len())
}

/// One line of text, at most `most` characters, with an ellipsis where it was cut.
fn gist(text: &str, most: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

/// What a tool call was, in a line: its command or its file where it has one, else its arguments.
fn call_gist(call: &Value) -> String {
    let name = call["function"]["name"].as_str().unwrap_or("tool");
    let raw = call["function"]["arguments"].as_str().unwrap_or_default();
    let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    let what = ["command", "file_path", "path", "pattern", "query", "url"].iter().find_map(|key| parsed[*key].as_str()).unwrap_or(raw);
    format!("{name}: {}", gist(what, 160))
}

/// The lines for some of a task's steps: what the bot wrote, and each tool call with how its
/// result began. Catbot's own asks to carry on aren't steps.
fn step_lines(steps: &[Value]) -> (Vec<String>, usize) {
    let mut lines = Vec::new();
    let mut calls = 0;
    for (i, message) in steps.iter().enumerate() {
        if message["role"] != "assistant" {
            continue;
        }
        let wrote = message["content"].as_str().unwrap_or_default().trim();
        if !wrote.is_empty() {
            lines.push(format!("- You wrote: {}", gist(wrote, 240)));
        }
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            calls += 1;
            let result = steps[i + 1..].iter().take_while(|m| m["role"] == "tool").find(|m| m["tool_call_id"] == call["id"]).and_then(|m| m["content"].as_str());
            lines.push(match result.map(|r| gist(r, 120)).filter(|r| !r.is_empty()) {
                Some(result) => format!("- {} → {result}", call_gist(call)),
                None => format!("- {}", call_gist(call)),
            });
        }
    }
    (lines, calls)
}

/// The message that stands in for a task's folded steps: the list, oldest first, and how many
/// older ones aren't in it any more.
fn folded_message(dropped: usize, lines: &[String]) -> Value {
    let before = if dropped > 0 { format!("(… and {dropped} lines before these.)\n") } else { String::new() };
    json!({ "role": "user", "content": format!(
        "{FOLDED} Catbot folded them to fit the model's memory; the steps after this list follow in full. \
         Don't repeat a step that is listed here unless you need its whole result again. What you have found out is only in this list \
         and in the files you wrote, so write findings you'll need to a file.]\n{before}{}",
        lines.join("\n")
    ) })
}

/// What a folded message holds: how many lines were dropped from it before, and its lines.
fn unfold(message: &Value) -> Option<(usize, Vec<String>)> {
    let text = message["content"].as_str().filter(|t| message["role"] == "user" && t.starts_with(FOLDED))?;
    let mut lines = text.lines().skip(1).map(str::to_string).peekable();
    let dropped = lines.peek().and_then(|l| l.strip_prefix("(… and ")?.strip_suffix(" lines before these.)")?.parse().ok());
    if dropped.is_some() {
        lines.next();
    }
    Some((dropped.unwrap_or(0), lines.collect()))
}

/// Step 1 (stage 37.13): the task's own older steps are folded into a short list, oldest first,
/// until the request is down to [`Fit::settled`], or as far as it goes. A step is what the bot
/// wrote, its tool calls and their results; in the list it is a line or two. The task's steps
/// are the messages from `from` on (after the chat's own); the last `keep` steps stay whole, and
/// so does anything after them. A list from an earlier fold is added to; past a fifth of what a
/// request may take, its oldest lines are dropped. Returns how many tool calls were folded.
pub fn fold_old_steps(messages: &mut Vec<Value>, tools: &Value, fit: &Fit, from: usize, keep: usize) -> usize {
    if from >= messages.len() {
        return 0;
    }
    let (dropped, old_lines) = unfold(&messages[from]).unwrap_or_default();
    let start = if unfold(&messages[from]).is_some() { from + 1 } else { from };
    // Where each step starts: the bot's message that calls a tool.
    let steps: Vec<usize> = (start..messages.len()).filter(|&i| messages[i]["role"] == "assistant" && messages[i]["tool_calls"].as_array().is_some_and(|c| !c.is_empty())).collect();
    if steps.len() <= keep {
        return 0;
    }
    let most_list = (fit.budget() as f64 / 5.0 * fit.per_token) as usize;
    let build = |cut: usize| {
        let (new_lines, calls) = step_lines(&messages[start..cut]);
        let mut lines = old_lines.clone();
        lines.extend(new_lines);
        let mut gone = dropped;
        while lines.len() > 1 && lines.iter().map(|l| l.len() + 1).sum::<usize>() > most_list {
            lines.remove(0);
            gone += 1;
        }
        (folded_message(gone, &lines), calls)
    };
    let total = request_bytes(messages, tools);
    let size_of = |m: &[Value]| m.iter().map(|m| serde_json::to_vec(m).map_or(0, |v| v.len()) + 1).sum::<usize>();
    // The fewest steps that bring it down far enough; all that may go, where none does.
    let cuts = &steps[1..steps.len() - keep + 1];
    let mut chosen = None;
    for &cut in cuts {
        let (message, calls) = build(cut);
        let after = total.saturating_sub(size_of(&messages[from..cut])) + size_of(std::slice::from_ref(&message));
        chosen = Some((cut, message, calls));
        if fit.tokens(after) <= fit.settled() {
            break;
        }
    }
    let Some((cut, message, calls)) = chosen else { return 0 };
    messages.splice(from..cut, [message]);
    calls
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

    /// A step of a task: what the bot wrote, a tool call with so many bytes of command, and its
    /// result of so many bytes.
    fn step(n: usize, command: usize, result: usize) -> [Value; 2] {
        [
            json!({ "role": "assistant", "content": format!("Step {n}: found value {n}."), "tool_calls": [{ "id": format!("c{n}"), "type": "function", "function": { "name": "Bash", "arguments": json!({ "command": format!("echo {n} {}", "x".repeat(command)) }).to_string() } }] }),
            json!({ "role": "tool", "tool_call_id": format!("c{n}"), "content": format!("result {n}\n{}", "y".repeat(result)) }),
        ]
    }

    #[test]
    fn a_tasks_older_steps_fold_into_a_short_list_and_the_newest_stay_whole() {
        let fit = Fit::new(8192); // 6,144 tokens may go: 18,432 bytes; cut back to 3,686: 11,058 bytes
        let tools = json!([]);
        let mut messages = chat(&[("system", 1000), ("user", 500)]);
        for n in 1..=8 {
            messages.extend(step(n, 1000, 1000));
        }
        assert!(!fit.fits(request_bytes(&messages, &tools)));
        // The oldest steps go, as few as bring it down to the settled size; the last three stay.
        let folded = fold_old_steps(&mut messages, &tools, &fit, 2, 3);
        assert!((4..=5).contains(&folded), "{folded}");
        assert!(fit.tokens(request_bytes(&messages, &tools)) <= fit.settled());
        let list = messages[2]["content"].as_str().unwrap();
        assert!(messages[2]["role"] == "user" && list.starts_with(FOLDED), "{list}");
        // A step is two lines: what the bot wrote, and its call with how the result began.
        assert!(list.contains("- You wrote: Step 1: found value 1.") && list.contains("- Bash: echo 1 xxx") && list.contains("… → result 1 yyy"), "{list}");
        assert!(!list.contains("Step 8"), "{list}");
        let whole = messages.iter().filter(|m| m["role"] == "tool").count();
        assert_eq!(whole, 8 - folded);
        assert!(messages.last().unwrap()["content"].as_str().unwrap().starts_with("result 8"), "the newest stay whole");
        // What follows the list is a step from its start: a call, then its result.
        assert!(messages[3]["tool_calls"].is_array() && messages[4]["tool_call_id"] == messages[3]["tool_calls"][0]["id"]);

        // More steps, and it is over again: the list is added to, not started again.
        for n in 9..=16 {
            messages.extend(step(n, 1000, 1000));
        }
        assert!(!fit.fits(request_bytes(&messages, &tools)));
        let more = fold_old_steps(&mut messages, &tools, &fit, 2, 3);
        assert!(more >= 4, "{more}");
        let list = messages[2]["content"].as_str().unwrap();
        assert!(list.contains(&format!("Step {}: found", folded + more)), "{list}");
        let (gone, lines) = unfold(&messages[2]).unwrap();
        assert_eq!(gone + lines.len(), (folded + more) * 2, "every step is in the list or counted as gone from it");
        assert_eq!(messages.iter().filter(|m| m["content"].as_str().is_some_and(|c| c.starts_with(FOLDED))).count(), 1);
        assert!(fit.fits(request_bytes(&messages, &tools)));

        // Fewer steps than it keeps: nothing to fold. And Catbot's asks to carry on aren't steps.
        let mut short = chat(&[("system", 30_000), ("user", 500)]);
        short.extend(step(1, 10, 10));
        assert_eq!(fold_old_steps(&mut short, &tools, &fit, 2, 3), 0);
        let mut nudged = chat(&[("system", 1000), ("user", 500), ("assistant", 9000), ("user", 20)]);
        for n in 1..=4 {
            nudged.extend(step(n, 3000, 3000));
        }
        assert_eq!(fold_old_steps(&mut nudged, &tools, &fit, 2, 1), 3);
        let list = nudged[2]["content"].as_str().unwrap();
        assert!(list.contains("- You wrote: xxx") && list.lines().filter(|l| l.starts_with("- ")).count() == 1 + 3 * 2, "{list}");
    }

    #[test]
    fn a_long_list_of_folded_steps_loses_its_oldest_lines() {
        let fit = Fit::new(8192); // a fifth of 6,144 tokens for the list: 3,686 bytes
        let tools = json!([]);
        let mut messages = chat(&[("system", 1000), ("user", 500)]);
        let mut folded = 0;
        for round in 0..12 {
            for n in 1..=6 {
                messages.extend(step(round * 6 + n, 1500, 1500));
            }
            folded += fold_old_steps(&mut messages, &tools, &fit, 2, 2);
            assert!(fit.fits(request_bytes(&messages, &tools)), "round {round}");
        }
        assert!(folded >= 60, "{folded}");
        let list = messages[2]["content"].as_str().unwrap();
        assert!(list.len() < 3_686 + 700, "{}", list.len());
        let said = list.lines().nth(1).unwrap();
        assert!(said.starts_with("(… and ") && said.ends_with(" lines before these.)"), "{said}");
        assert!(!list.contains("Step 1: found") && list.contains(&format!("Step {folded}: found")), "{list}");
        // It says how many are gone, and counts on from that the next time.
        let (gone, lines) = unfold(&messages[2]).unwrap();
        assert_eq!(gone + lines.len(), folded * 2);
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
