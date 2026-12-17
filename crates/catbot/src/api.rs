//! A bot's turn on a chat API (OpenAI's chat-completions protocol, which OpenAI, xAI, Groq,
//! Mistral, Cerebras, DeepSeek, OpenRouter, MiniMax, Ollama and LM Studio all speak).
//!
//! Catbot keeps the conversation (the API keeps nothing), sends it with the bot's instructions
//! and its tools (`tools.rs`), streams the reply, and when the model calls tools, runs them
//! (asking first where the bot's approval level says so) and sends the results back, until the
//! model answers without calling any. The turn comes out as the same events a Claude turn
//! does, so the rest of Catbot treats both alike.
//!
//! Adapted in outline from OpenMausBot's server/drivers/openai-chat.ts (Apache-2.0).

use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::approval::{Answerer, Decision};
use crate::claude::{Event, Outcome, Running, Tokens};
use crate::engines::{Access, Engine};
use crate::tools::{self, Workspace};

/// How many rounds of tool calls a turn may take before Catbot stops it. A model on this
/// computer has no limit: it runs until it's done or the person presses Stop (stage 37.12).
const MOST_ROUNDS: usize = 40;
/// How many times one answer cut short (at the length limit, or by a dropped stream) is carried
/// on, and how many times a request that failed before anything came back is tried again
/// (stage 34.2, after MausBot 0.1.186).
const MOST_CONTINUES: usize = 3;
/// A whole outage (the API down or too busy) is the turn's to retry (`server::backups`), with a
/// note; a stream that drops partway is tried again here, so the tools already run aren't redone.
const MOST_RETRIES: usize = 2;
/// What a model whose answer was cut short is asked.
const CARRY_ON: &str = "Your last answer was cut off. Carry on exactly where it stopped, mid-sentence if need be, without repeating \
                        anything and without saying that you're carrying on.";
/// How many times in a row a model that stops mid-task is asked to go on (stage 36.30). A model
/// on this computer is asked as often as it takes (stage 37.12).
const MOST_NUDGES: usize = 3;
/// What it's asked.
const NUDGE: &str = "You stopped without calling a tool, but the task isn't finished: your last message said what you'd do next. \
                     Do it now by calling the tool. If the task is in fact finished, or you need the person, say so plainly instead.";
/// How a turn that stopped mid-task even after the nudges ends: the start of its error, which
/// `server::turns` takes as a task cut short (Continue).
pub const STALLED: &str = "The model stopped mid-task";
/// What stands where a picture was, for a model that reads only text.
const NO_PICTURE: &str = "[A picture was attached here, but this model can only read text, so it was left out. Say so if it matters.]";

/// How patient Catbot is with a model on this computer (stage 37.12, Moo: "let's tighten it up
/// so that qwen can run indefinitely"). Set in Settings › AI › On this computer.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Patience {
    /// How long it may send nothing; none: no limit.
    pub quiet: Option<std::time::Duration>,
    /// How many times in a row a step that failed (Ollama down, crashed or cut off) is tried
    /// again; none: until the person presses Stop.
    pub tries: Option<u32>,
}

/// How long to wait before trying a failed step again: 2 seconds, doubling, at most a minute.
pub fn wait_before(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_secs((2u64 << attempt.saturating_sub(1).min(5)).min(60))
}

/// A turn on a chat API.
pub struct ApiTurn {
    pub engine: &'static Engine,
    pub access: Access,
    pub model: String,
    /// The bot's standing instructions.
    pub system: String,
    /// The conversation so far, oldest first, ending with the person's new message:
    /// (true for the person, false for the bot, text).
    pub history: Vec<(bool, String)>,
    /// The stored message each line of `history` came from, where it came from one: what a
    /// summary covers is kept by these (stage 37.10).
    pub history_ids: Vec<Option<i64>>,
    /// How long a model on this computer may go quiet, and how often a failed step is tried
    /// again (stage 37.12). Online AIs keep Catbot's own limits.
    pub patience: Patience,
    /// Pictures attached to the person's newest message: (type, bytes), shown to the model.
    pub pictures: Vec<(String, Vec<u8>)>,
    pub workspace: Workspace,
    /// `reasoning_effort`, only where the model takes it (`engines::effort_levels`).
    pub effort: Option<String>,
}

/// Where a turn's model is sent under another name: a copy with room for a longer chat (an Ollama
/// model, stage 37.1), and how many tokens it holds, found before the turn's first message.
/// `None` from it sends the model as it is.
pub type Room = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Roomy, String>> + Send>>;

/// Where an Ollama turn goes (stages 37.1, 37.14): the copy of the model with more room and how
/// many tokens it holds, and the address of Catbot's own Ollama when cards were chosen.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Roomy {
    pub copy: Option<(String, u64)>,
    /// Catbot's own Ollama, with `/v1`.
    pub url: Option<String>,
}

/// What a bot on a chat API is told about working, after its own instructions.
pub fn tool_guide(folder: &std::path::Path) -> String {
    format!(
        "\n\nYou work through Catbot's tools: read_file, list_files and search_files to look, write_file and edit_file to \
         change files, and run_command for shell commands (run in {folder}). Use them rather than guessing about files. \
         Changes and commands may need the person's approval; if one is refused, don't try another way to do the same \
         thing: say what you wanted and why. Keep replies to the person plain and short.",
        folder = folder.display()
    )
}

/// Starts the turn; its events arrive on the returned `Running`.
pub fn start(turn: ApiTurn, room: Option<Room>) -> Running {
    let (tx, events) = mpsc::channel(256);
    let answers = Answerer::local();
    let task = tokio::spawn(run(turn, room, tx, answers.clone()));
    Running::in_process(events, task, answers)
}

async fn run(mut turn: ApiTurn, room: Option<Room>, tx: mpsc::Sender<Event>, answers: Answerer) {
    let started = std::time::Instant::now();
    let _ = tx.send(Event::Started { session_id: String::new(), model: Some(turn.model.clone()) }).await;
    let mut used = Used::default();
    let placed = match room {
        Some(room) => room.await,
        None => Ok(Roomy::default()),
    };
    let placed = match placed {
        Ok(placed) => placed,
        Err(why) => {
            let _ = tx.send(Event::Error { message: why.clone() }).await;
            let outcome = Outcome { ok: false, result: Some(why), duration_ms: Some(started.elapsed().as_millis() as u64), ..Outcome::default() };
            let _ = tx.send(Event::Finished(outcome)).await;
            return;
        }
    };
    if let Some(url) = placed.url {
        turn.access.url = url;
    }
    if let Some((copy, window)) = placed.copy {
        turn.model = copy;
        used.window = Some(window);
        let _ = tx.send(Event::Context { tokens: None, window: Some(window) }).await;
    }
    let (ok, result) = match converse(&turn, &tx, &answers, &mut used).await {
        Ok(reply) => (true, Some(reply)),
        Err(message) => {
            let _ = tx.send(Event::Error { message: message.clone() }).await;
            (false, Some(message))
        }
    };
    let outcome = Outcome {
        ok,
        result,
        duration_ms: Some(started.elapsed().as_millis() as u64),
        cost_usd: used.cost,
        tokens: (used.tokens != Tokens::default()).then_some(used.tokens),
        ..Outcome::default()
    };
    let _ = tx.send(Event::Finished(outcome)).await;
}

/// What a turn used, round by round: what the API reported, or Catbot's guess where it didn't.
#[derive(Debug, Default)]
struct Used {
    tokens: Tokens,
    /// Money, where the API says (OpenRouter does).
    cost: Option<f64>,
    /// The API turned `stream_options` away: don't ask again this turn.
    no_usage_option: bool,
    /// How many tokens the model holds, where Catbot set it (stage 37.1).
    window: Option<u64>,
}

/// Counts serialized JSON bytes without allocating intermediate strings.
#[derive(Default)]
struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_byte_len(values: &[Value]) -> usize {
    let mut counter = ByteCounter::default();
    let _ = serde_json::to_writer(&mut counter, values);
    counter.0
}

async fn converse(turn: &ApiTurn, tx: &mpsc::Sender<Event>, answers: &Answerer, used: &mut Used) -> Result<String, String> {
    if turn.model.trim().is_empty() {
        return Err(format!("Pick a model for this bot: {} has no default one.", turn.engine.name));
    }
    // An AI on this computer may be slow to say anything: it waits as long as the person set
    // (stage 37.11, 37.12).
    let client = match crate::engines::on_this_computer(turn.engine) {
        true => crate::http::local_stream_client(turn.patience.quiet),
        false => crate::http::stream_client().clone(),
    };
    let client = &client;
    let mut messages = vec![json!({ "role": "system", "content": turn.system })];
    for (person, text) in &turn.history {
        messages.push(json!({ "role": if *person { "user" } else { "assistant" }, "content": text }));
    }
    if !turn.pictures.is_empty()
        && let Some(last) = messages.iter_mut().rev().find(|m| m["role"] == "user")
    {
        use base64::Engine as _;
        let mut parts = vec![json!({ "type": "text", "text": last["content"] })];
        for (mime, bytes) in &turn.pictures {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            parts.push(json!({ "type": "image_url", "image_url": { "url": format!("data:{mime};base64,{data}") } }));
        }
        last["content"] = json!(parts);
    }
    // A model on this computer is fitted into its memory before each step (stage 37.10).
    let local = crate::engines::on_this_computer(turn.engine);
    let mut fitting = Fitting {
        fit: used.window.filter(|_| local).map(crate::fit::Fit::new),
        history_end: 1 + turn.history.len(),
        ids: turn.history_ids.clone(),
        retried: false,
    };
    fitting.ids.resize(turn.history.len(), None);
    let mut use_tools = true;
    let mut reply = String::new();
    // The answer so far when it was cut short and is being carried on, and how many times.
    let mut carried = String::new();
    let mut continues = 0;
    let mut nudges = 0;
    // Steps that failed in a row, for a model on this computer (stage 37.12).
    let mut failed: u32 = 0;
    let mut rounds = 0;
    loop {
        if !local && rounds >= MOST_ROUNDS {
            return Err(format!("The bot took more than {MOST_ROUNDS} rounds of tool calls, so Catbot stopped it here."));
        }
        rounds += 1;
        // Providers can reject either option first. Each rejection removes one
        // option for the remainder of the turn, so at most two retries are needed.
        let mut retries = 0;
        if fitting.fit.is_some() {
            make_room(client, turn, &mut messages, &mut fitting, use_tools, tx).await?;
        }
        let mut round = loop {
            match ask(client, turn, &messages, use_tools, used, tx).await {
                // Longer than a model on this computer holds: fitted to what it says it holds, once.
                Err(Failure::TooLong { holds, why }) if local && !fitting.retried => {
                    fitting.retried = true;
                    let fit = match (holds, fitting.fit) {
                        (Some(holds), Some(fit)) => crate::fit::Fit { window: holds.min(fit.window), per_token: fit.per_token },
                        (Some(holds), None) => crate::fit::Fit::new(holds),
                        // It didn't say how much: the guess of bytes per token was too high.
                        (None, Some(fit)) => crate::fit::Fit { window: fit.window, per_token: (fit.per_token * 0.75).max(2.0) },
                        (None, None) => return Err(why),
                    };
                    fitting.fit = Some(fit);
                    make_room(client, turn, &mut messages, &mut fitting, use_tools, tx).await?;
                }
                Err(Failure::NoUsageOption) if !used.no_usage_option => used.no_usage_option = true,
                Err(Failure::NoTools) if use_tools => use_tools = false,
                // A model that reads only text: the pictures give way to a note (MausBot 0.1.186).
                Err(Failure::NoPictures) if leave_out_pictures(&mut messages) => {}
                // Nothing came back yet: the same again, after a moment.
                Err(Failure::Cut { partial, .. }) if !local && partial.text.trim().is_empty() && retries < MOST_RETRIES => {
                    retries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(800 * retries as u64)).await;
                }
                // Some of the answer came: kept, and carried on below. Its tool calls may be
                // cut too, so they're left.
                Err(Failure::Cut { partial, .. }) if !partial.text.trim().is_empty() && (local || continues < MOST_CONTINUES) => {
                    break Round { text: partial.text, calls: Vec::new(), usage: partial.usage, finish: Some("cut".into()) };
                }
                // A model on this computer that failed (Ollama down, crashed, cut off): tried
                // again, waiting longer each time, as often as the person set, or until Stop.
                Err(failure @ (Failure::Down(_) | Failure::Cut { .. })) if local && turn.patience.tries.is_none_or(|most| failed < most) => {
                    failed += 1;
                    let wait = wait_before(failed);
                    let of = turn.patience.tries.map(|most| format!(" of {most}")).unwrap_or_default();
                    let _ = tx.send(Event::Notice { text: format!("{failure} Trying again in {} seconds (try {failed}{of}).", wait.as_secs()) }).await;
                    tokio::time::sleep(wait).await;
                }
                result => break result.map_err(|failure| failure.to_string())?,
            }
        };
        failed = 0;
        // Cut short with no tools to call: kept, and the model asked to carry on.
        if round.calls.is_empty() && matches!(round.finish.as_deref(), Some("length" | "cut")) && (local || continues < MOST_CONTINUES) {
            continues += 1;
            if !carried.is_empty() {
                // The last ask to carry on, and the part it answered, make way for the whole.
                messages.truncate(messages.len() - 2);
            }
            carried.push_str(&round.text);
            messages.push(json!({ "role": "assistant", "content": carried }));
            messages.push(json!({ "role": "user", "content": CARRY_ON }));
            account(used, &round, &messages);
            continue;
        }
        if !carried.is_empty() {
            messages.truncate(messages.len() - 2);
            round.text = std::mem::take(&mut carried) + &round.text;
            continues = 0;
        }
        account(used, &round, &messages);
        // How full the model's context was this round, for `/context` (stage 34.5).
        if let Some((tokens, _)) = round.usage {
            if let Some(fit) = fitting.fit.as_mut() {
                let tools = if use_tools { tool_list(turn) } else { json!([]) };
                fit.learn(crate::fit::request_bytes(&messages, &tools), tokens.input + tokens.cache_read);
            }
            let _ = tx.send(Event::Context { tokens: Some(tokens.input + tokens.cache_read), window: used.window }).await;
        }
        if !round.text.trim().is_empty() {
            let _ = tx.send(Event::Text { text: round.text.clone() }).await;
            if !reply.is_empty() {
                reply.push_str("\n\n");
            }
            reply.push_str(round.text.trim_end());
        }
        let mut said = json!({ "role": "assistant", "content": round.text });
        if round.calls.is_empty() {
            // Stopped mid-task: an empty answer, or one that only says what it'll do next ("Let me
            // check…") without calling the tool. A local model does this often, and the turn
            // ended there (stage 36.30, Moo: "Why is my qwen model not finishing its task before
            // it stops the turn?"). It's told to go on, a few times; then the turn stops with
            // Continue under it.
            if use_tools && stalled(&round.text) {
                if local || nudges < MOST_NUDGES {
                    nudges += 1;
                    let count = if local { format!("{nudges}") } else { format!("{nudges} of {MOST_NUDGES}") };
                    let _ = tx.send(Event::Notice { text: format!("It stopped mid-task, so Catbot told it to carry on ({count}).") }).await;
                    messages.push(said);
                    messages.push(json!({ "role": "user", "content": NUDGE }));
                    continue;
                }
                return Err(format!("{STALLED} {MOST_NUDGES} times in a row without calling a tool, so Catbot stopped here."));
            }
            return Ok(reply);
        }
        // It called a tool: the nudges in a row start again.
        nudges = 0;
        said["tool_calls"] = Value::Array(
            round.calls.iter().map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments } })).collect(),
        );
        messages.push(said);
        for call in &round.calls {
            let output = use_tool(turn, call, tx, answers).await;
            messages.push(json!({ "role": "tool", "tool_call_id": call.id, "content": output }));
        }
    }
}

/// Where a local model's request stands against its memory (stage 37.10).
struct Fitting {
    /// Its memory and bytes per token, when Catbot knows how much it holds.
    fit: Option<crate::fit::Fit>,
    /// One past the chat's last message in the request (the turn's own come after).
    history_end: usize,
    /// The stored message behind each of the chat's messages in the request (`1..history_end`).
    ids: Vec<Option<i64>>,
    /// Whether a refusal for length was fitted and tried again already.
    retried: bool,
}

/// Fits the request into the model's memory (`fit.rs`): the task's own older steps are folded into
/// a short list (stage 37.13), then the chat's older messages are summarised by the model itself,
/// then all but the task's last step is folded, then the newest tool result loses its middle.
/// Each says so in the chat. An error when even that doesn't fit.
async fn make_room(client: &reqwest::Client, turn: &ApiTurn, messages: &mut Vec<Value>, fitting: &mut Fitting, use_tools: bool, tx: &mpsc::Sender<Event>) -> Result<(), String> {
    use crate::fit;
    let Some(f) = fitting.fit else { return Ok(()) };
    let tools = if use_tools { tool_list(turn) } else { json!([]) };
    let fits = |messages: &[Value]| f.fits(fit::request_bytes(messages, &tools));
    if fits(messages) {
        return Ok(());
    }
    let memory = format!("{}'s memory ({} tokens)", turn.model.strip_prefix(crate::engines::ROOMY).unwrap_or(&turn.model), f.window);
    // The task's own older steps become a short list: a line or two each for what took whole
    // scripts and their output. Cut well back, so it is many steps before it's needed again.
    let folded = |n: usize| format!("Folded {n} of this task's earlier step{} into a short list to fit {memory}.", if n == 1 { "" } else { "s" });
    let n = fit::fold_old_steps(messages, &tools, &f, fitting.history_end, 3);
    if n > 0 {
        let _ = tx.send(Event::Notice { text: folded(n) }).await;
    }
    if fits(messages) {
        return Ok(());
    }
    let keep_from = fitting.history_end.saturating_sub(1);
    let summary_tokens = (f.window / 8).clamp(256, 2048);
    let end = fit::plan_summary(messages, &tools, &f, keep_from, summary_tokens).or((keep_from > 1).then_some(keep_from));
    if let Some(end) = end {
        match summarise(client, turn, &f, &messages[1..end], summary_tokens).await {
            Ok(summary) => {
                let covered = end - 1;
                let through = fitting.ids.iter().take(covered).flatten().max().copied();
                messages.splice(1..end, [fit::summary_message(&summary)]);
                fitting.ids.splice(0..covered.min(fitting.ids.len()), [None]);
                fitting.history_end -= covered - 1;
                if let Some(through) = through {
                    let _ = tx.send(Event::Compacted { summary, through }).await;
                }
                let _ = tx.send(Event::Notice {
                    text: format!("Summarised {covered} earlier message{} to fit {memory}. The model on this computer wrote the summary; the chat carries on from it.", if covered == 1 { "" } else { "s" }),
                }).await;
            }
            Err(why) => {
                let _ = tx.send(Event::Notice { text: format!("Couldn't summarise the earlier messages to fit {memory}: {why}") }).await;
            }
        }
    }
    if fits(messages) {
        return Ok(());
    }
    // Still too long: all but the task's last step goes into the list.
    let n = fit::fold_old_steps(messages, &tools, &f, fitting.history_end, 1);
    if n > 0 {
        let _ = tx.send(Event::Notice { text: folded(n) }).await;
        if fits(messages) {
            return Ok(());
        }
    }
    if fit::cut_newest_result(messages, &tools, &f) {
        let _ = tx.send(Event::Notice { text: format!("Left out the middle of the last tool result to fit {memory}.") }).await;
        if fits(messages) {
            return Ok(());
        }
    }
    let need = f.tokens(fit::request_bytes(messages, &tools));
    Err(format!(
        "This doesn't fit in {memory}, even shortened: its instructions, its tools, your last message and the step it is on take about \
         {need} tokens, and a request may take {} (a quarter is kept for the answer). Give the model more memory per chat (Settings › AI › \
         On this computer, or the bot's side panel), pick a smaller model, or send a shorter message.",
        f.budget()
    ))
}

/// The model's own summary of some of the chat's earlier messages, a piece at a time so each
/// request fits its memory.
async fn summarise(client: &reqwest::Client, turn: &ApiTurn, f: &crate::fit::Fit, older: &[Value], summary_tokens: u64) -> Result<String, String> {
    use crate::fit;
    let words = summary_tokens * 3 / 4;
    let room = f.budget().saturating_sub(summary_tokens + 300);
    let piece_bytes = (room as f64 * f.per_token * 0.9) as usize;
    let mut so_far: Option<String> = None;
    for piece in fit::pieces(&fit::transcript(older, "Assistant"), piece_bytes) {
        let request = fit::summary_request(so_far.as_deref(), &piece, words);
        so_far = Some(complete(client, turn, &request).await?);
    }
    so_far.ok_or_else(|| "there was nothing to summarise".to_string())
}

/// One answer to `messages`, whole (not streamed), with no tools and no thinking shown.
async fn complete(client: &reqwest::Client, turn: &ApiTurn, messages: &[Value]) -> Result<String, String> {
    let body = json!({ "model": turn.model, "messages": messages, "stream": false });
    let mut request = client.post(format!("{}/chat/completions", turn.access.url)).json(&body);
    if let Some(key) = &turn.access.key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|e| reach_error(turn.engine, &turn.access.url, &e, turn.patience.quiet))?;
    let status = response.status();
    let text = response.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("{} answered {status}: {}", turn.engine.name, text.chars().take(300).collect::<String>()));
    }
    let said: Value = serde_json::from_str(&text).map_err(|_| format!("{} gave an answer Catbot couldn't read", turn.engine.name))?;
    let content = said["choices"][0]["message"]["content"].as_str().unwrap_or_default();
    let content = match (content.find("<think>"), content.find("</think>")) {
        (Some(_), Some(end)) => &content[end + "</think>".len()..],
        _ => content,
    };
    let content = content.trim();
    if content.is_empty() { Err(format!("{} wrote nothing", turn.engine.name)) } else { Ok(content.to_string()) }
}

/// Whether an answer with no tool calls stopped mid-task: nothing in it, or its last sentence
/// only says what it'll do next ("Let me check the data.", "Now I'll write the script:").
pub fn stalled(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return true;
    }
    if text.ends_with('?') {
        return false;
    }
    let body = text.trim_end_matches(['.', ':', '…', ' ', '\n']);
    let last = body.rsplit(['\n', '.', '!']).map(str::trim).find(|s| !s.is_empty()).unwrap_or(body);
    let last = last.trim_start_matches(['-', '*', '#', ' ']).to_lowercase();
    let last = ["now, ", "now ", "next, ", "next ", "first, ", "first ", "ok, ", "okay, ", "so "].iter().fold(last, |l, lead| l.strip_prefix(lead).map(str::to_string).unwrap_or(l));
    if ["let me know", "if you", "you can", "when you"].iter().any(|w| last.contains(w)) {
        return false;
    }
    ["let me ", "let's ", "i'll ", "i will ", "i'm going to ", "i am going to ", "going to "].iter().any(|w| last.starts_with(w))
}

/// What a round used, as the API said or as Catbot guesses.
fn account(used: &mut Used, round: &Round, messages: &[Value]) {
    match round.usage {
        Some((tokens, cost)) => {
            used.tokens.add(tokens);
            if let Some(cost) = cost {
                *used.cost.get_or_insert(0.0) += cost;
            }
        }
        None => {
            let sent = json_byte_len(messages);
            let written = round.text.len() + round.calls.iter().map(|c| c.arguments.len() + c.name.len()).sum::<usize>();
            used.tokens.add(Tokens::guess(sent, written));
        }
    }
}

/// Swaps every picture in the conversation for a note saying it was left out. False when there
/// were none, so a refusal that wasn't about pictures isn't taken for one.
fn leave_out_pictures(messages: &mut [Value]) -> bool {
    let mut any = false;
    for message in messages.iter_mut() {
        let Some(parts) = message["content"].as_array_mut() else { continue };
        for part in parts.iter_mut() {
            if part["type"] == "image_url" {
                *part = json!({ "type": "text", "text": NO_PICTURE });
                any = true;
            }
        }
    }
    any
}

/// Runs one tool call, with its step and any approval shown, and returns what the model reads.
async fn use_tool(turn: &ApiTurn, call: &Call, tx: &mpsc::Sender<Event>, answers: &Answerer) -> String {
    let args: Value = if call.arguments.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(err) => {
                let problem = format!("invalid JSON arguments for {}: {err}", call.name);
                let _ = tx.send(Event::ToolStarted { id: call.id.clone(), name: call.name.clone(), input: json!({ "raw": call.arguments }) }).await;
                let _ = tx.send(Event::ToolFinished { id: call.id.clone(), ok: false, output: problem.clone() }).await;
                return format!("Error: {problem}");
            }
        }
    };
    let planned = match tools::plan(&turn.workspace, &call.name, &args) {
        Ok(planned) => planned,
        Err(problem) => {
            let _ = tx.send(Event::ToolStarted { id: call.id.clone(), name: call.name.clone(), input: args.clone() }).await;
            let _ = tx.send(Event::ToolFinished { id: call.id.clone(), ok: false, output: problem.clone() }).await;
            return format!("Error: {problem}");
        }
    };
    let _ = tx.send(Event::ToolStarted { id: call.id.clone(), name: planned.shown.to_string(), input: planned.input.clone() }).await;
    if planned.ask {
        let question = format!("ask-{}", uuid::Uuid::new_v4());
        let waiting = answers.expect(&question);
        if tx.send(Event::ApprovalRequested { id: question.clone(), tool: planned.shown.to_string(), input: planned.input.clone() }).await.is_err() {
            answers.cancel(&question);
            return "Refused: turn ended before approval could be asked.".into();
        }
        if let Decision::Deny(why) = waiting.await {
            let _ = tx.send(Event::ToolFinished { id: call.id.clone(), ok: false, output: "Refused".into() }).await;
            return format!("Refused: {why}");
        }
    }
    match tools::run(&planned, &turn.workspace).await {
        Ok(output) => {
            let _ = tx.send(Event::ToolFinished { id: call.id.clone(), ok: true, output: output.clone() }).await;
            output
        }
        Err(problem) => {
            let _ = tx.send(Event::ToolFinished { id: call.id.clone(), ok: false, output: problem.clone() }).await;
            format!("Error: {problem}")
        }
    }
}

/// One answer from the model: its text, and the tools it wants called.
#[derive(Debug, Default, PartialEq)]
struct Round {
    text: String,
    calls: Vec<Call>,
    /// The tokens (and any cost) the API reported for this round.
    usage: Option<(Tokens, Option<f64>)>,
    /// Why the answer ended, as the API said (`stop`, `tool_calls`, `length` when it hit the
    /// length limit), or `cut` when the stream dropped partway.
    finish: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug)]
enum Failure {
    /// The model or API doesn't take tools.
    NoTools,
    /// The API doesn't take `stream_options` (asking for the usage at the end).
    NoUsageOption,
    /// The model can't take pictures.
    NoPictures,
    /// The answer stopped partway (the stream broke, or ended without saying it was done), with
    /// what came before it.
    Cut { partial: Round, why: String },
    /// Not reached, or it failed on its side (5xx): a model on this computer is tried again
    /// (stage 37.12).
    Down(String),
    /// The request is longer than the model holds, with how much it holds if the API said
    /// (stage 37.10), and the words to show if it can't be fitted.
    TooLong { holds: Option<u64>, why: String },
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::NoTools => f.write_str("This model can't use tools."),
            Failure::NoUsageOption => f.write_str("This API doesn't report usage."),
            Failure::NoPictures => f.write_str("This model can't look at pictures."),
            Failure::Cut { why, .. } => f.write_str(why),
            Failure::TooLong { why, .. } => f.write_str(why),
            Failure::Down(why) => f.write_str(why),
            Failure::Other(text) => f.write_str(text),
        }
    }
}

/// The tools as the API is told about them. A model on this computer has short memory:
/// Catbot's tools come on demand (stage 37.9).
fn tool_list(turn: &ApiTurn) -> Value {
    match crate::engines::on_this_computer(turn.engine) {
        true => tools::definitions_on_demand(&turn.workspace),
        false => tools::definitions(&turn.workspace),
    }
}

/// Sends the conversation and streams the answer, passing its text on as it comes.
async fn ask(client: &reqwest::Client, turn: &ApiTurn, messages: &[Value], with_tools: bool, used: &Used, tx: &mpsc::Sender<Event>) -> Result<Round, Failure> {
    let mut body = json!({ "model": turn.model, "messages": messages, "stream": true });
    if let Some(effort) = turn.effort.as_deref().and_then(crate::engines::effort_sent) {
        body["reasoning_effort"] = json!(effort);
    }
    if turn.engine.id == "anthropic" {
        // Claude's own API wants a limit on the answer's length; the compatible endpoint may too.
        body["max_tokens"] = json!(16_000);
    }
    if !used.no_usage_option {
        // The usage comes in a last chunk of the stream.
        body["stream_options"] = json!({ "include_usage": true });
    }
    if with_tools {
        body["tools"] = tool_list(turn);
    }
    let mut request = client.post(format!("{}/chat/completions", turn.access.url)).json(&body);
    if let Some(key) = &turn.access.key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|e| Failure::Down(reach_error(turn.engine, &turn.access.url, &e, turn.patience.quiet)))?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        let said = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"]["message"].as_str().or(v["error"].as_str()).or(v["message"].as_str()).map(str::to_string))
            .unwrap_or_else(|| text.chars().take(300).collect());
        if status.as_u16() == 400 && !used.no_usage_option && said.to_lowercase().contains("stream_options") {
            return Err(Failure::NoUsageOption);
        }
        let lower = said.to_lowercase();
        let pictures = messages.iter().any(|m| m["content"].as_array().is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url")));
        if pictures && matches!(status.as_u16(), 400 | 415 | 422) && ["image", "vision", "picture", "multimodal", "multi-modal"].iter().any(|w| lower.contains(w)) {
            return Err(Failure::NoPictures);
        }
        if let Some(holds) = crate::fit::too_long(&said) {
            return Err(Failure::TooLong { holds, why: format!("{} answered {status}: {said}", turn.engine.name) });
        }
        if with_tools && status.as_u16() == 400 && lower.contains("tool") {
            return Err(Failure::NoTools);
        }
        return Err(Failure::Other(match status.as_u16() {
            401 | 403 => format!("{} turned the key away ({status}): {said} Check the key in the bot's settings.", turn.engine.name),
            404 => format!("{} doesn't know the model {} ({said}). Pick another in the bot's settings.", turn.engine.name, turn.model),
            429 => format!("{} says to slow down or that the account is out of credit: {said}", turn.engine.name),
            500..=599 => return Err(Failure::Down(format!("{} answered {status}: {said}", turn.engine.name))),
            _ => format!("{} answered {status}: {said}", turn.engine.name),
        }));
    }
    let mut round = Round::default();
    let mut calls: BTreeMap<u64, Call> = BTreeMap::new();
    let mut stream = response.bytes_stream();
    let mut lines = crate::stream_lines::StreamLines::default();
    let stopped = |round: Round, calls: BTreeMap<u64, Call>, why: String| {
        let mut partial = round;
        partial.calls = calls.into_values().collect();
        Failure::Cut { partial, why }
    };
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(e) if e.is_timeout() => return Err(stopped(round, calls, went_quiet(turn.engine, true, turn.patience.quiet))),
            Err(e) => return Err(stopped(round, calls, format!("{} stopped answering partway: {e}", turn.engine.name))),
        };
        for line in lines.push(&chunk) {
            let line = String::from_utf8_lossy(&line);
            if apply_line(line.trim(), &mut round, &mut calls, tx).await.map_err(Failure::Other)? {
                round.calls = calls.into_values().collect();
                return Ok(round);
            }
        }
    }
    if let Some(tail) = lines.finish() {
        let line = String::from_utf8_lossy(&tail);
        if apply_line(line.trim(), &mut round, &mut calls, tx).await.map_err(Failure::Other)? {
            round.calls = calls.into_values().collect();
            return Ok(round);
        }
    }
    // It ended without `[DONE]` and without saying why it stopped: it was cut.
    if round.finish.is_none() {
        return Err(stopped(round, calls, format!("{} stopped answering partway.", turn.engine.name)));
    }
    round.calls = calls.into_values().collect();
    Ok(round)
}

/// Takes one line of the event stream into the round. `Ok(true)` at `[DONE]`, `Err` on an inline
/// stream error payload (e.g. HTTP 200 SSE `data: {"error": ...}`).
async fn apply_line(line: &str, round: &mut Round, calls: &mut BTreeMap<u64, Call>, tx: &mpsc::Sender<Event>) -> Result<bool, String> {
    let Some(data) = line.strip_prefix("data:").map(str::trim) else { return Ok(false) };
    if data == "[DONE]" {
        return Ok(true);
    }
    let Ok(chunk) = serde_json::from_str::<Value>(data) else { return Ok(false) };
    if chunk.get("error").is_some_and(|e| !e.is_null()) && chunk["choices"].as_array().is_none_or(Vec::is_empty) {
        let msg = chunk["error"]["message"]
            .as_str()
            .or_else(|| chunk["error"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| chunk["error"].to_string());
        return Err(msg);
    }
    if let Some(usage) = chunk["usage"].as_object().filter(|u| u.contains_key("prompt_tokens") || u.contains_key("completion_tokens")) {
        let cached = usage.get("prompt_tokens_details").and_then(|d| d["cached_tokens"].as_u64()).unwrap_or(0);
        let prompt = usage.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
        let tokens = Tokens {
            input: prompt.saturating_sub(cached),
            output: usage.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0),
            cache_read: cached,
            ..Tokens::default()
        };
        round.usage = Some((tokens, usage.get("cost").and_then(Value::as_f64)));
    }
    if let Some(why) = chunk["choices"][0]["finish_reason"].as_str().filter(|w| !w.is_empty()) {
        round.finish = Some(why.to_string());
    }
    let delta = &chunk["choices"][0]["delta"];
    if let Some(text) = delta["content"].as_str().filter(|t| !t.is_empty()) {
        round.text.push_str(text);
        let _ = tx.send(Event::TextDelta { text: text.to_string() }).await;
    }
    if let Some(text) = delta["reasoning_content"].as_str().or(delta["reasoning"].as_str()).filter(|t| !t.is_empty()) {
        let _ = tx.send(Event::ThinkingDelta { text: text.to_string() }).await;
    }
    if let Some(list) = delta["tool_calls"].as_array() {
        for (n, piece) in list.iter().enumerate() {
            let piece_id = piece["id"].as_str().filter(|id| !id.is_empty());
            let index = match piece["index"].as_u64() {
                Some(i) => i,
                None => {
                    if let Some(id) = piece_id {
                        calls
                            .iter()
                            .find(|(_, c)| c.id == id)
                            .map(|(&k, _)| k)
                            .unwrap_or_else(|| calls.keys().next_back().map_or(0, |k| k + 1))
                    } else if n == 0 && !calls.is_empty() {
                        *calls.keys().next_back().unwrap()
                    } else {
                        n as u64
                    }
                }
            };
            let call = calls.entry(index).or_default();
            if let Some(id) = piece_id {
                call.id = id.to_string();
            }
            if let Some(name) = piece["function"]["name"].as_str() {
                call.name.push_str(name);
            }
            if let Some(arguments) = piece["function"]["arguments"].as_str() {
                call.arguments.push_str(arguments);
            }
            if call.id.is_empty() {
                call.id = format!("call-{index}");
            }
        }
    }
    Ok(false)
}

fn reach_error(engine: &Engine, url: &str, err: &reqwest::Error, quiet: Option<std::time::Duration>) -> String {
    if err.is_timeout() && !err.is_connect() {
        return went_quiet(engine, false, quiet);
    }
    if engine.needs_key {
        format!("Couldn't reach {} at {url}: {err}", engine.name)
    } else {
        format!("Couldn't reach {} at {url}. Is it running on this computer? ({err})", engine.name)
    }
}

/// Why a turn stopped when the AI sent nothing for too long: reached, but quiet (stage 37.11).
fn went_quiet(engine: &Engine, partway: bool, local_quiet: Option<std::time::Duration>) -> String {
    let local = crate::engines::on_this_computer(engine);
    let quiet = match local {
        true => local_quiet.unwrap_or(crate::http::QUIET),
        false => crate::http::QUIET,
    };
    let how_long = match quiet.as_secs() {
        s if s >= 120 => format!("{} minutes", s / 60),
        s => format!("{s} seconds"),
    };
    let when = if partway { "partway through its answer" } else { "before it started answering" };
    match local {
        true => format!(
            "{} went quiet for {how_long} {when}, so Catbot stopped waiting. It's running, but the model is slow: one that fits on \
             the graphics card answers much faster, and a task done in smaller pieces (a scene or a file at a time) keeps each step short.",
            engine.name
        ),
        false => format!("{} went quiet for {how_long} {when}, so Catbot stopped waiting. Try again in a moment.", engine.name),
    }
}

/// The models an API offers (`GET /models`), for the picker. Chat models only, as best it can tell.
pub async fn models(access: &Access) -> Result<Vec<String>, String> {
    let mut request = crate::http::client().get(format!("{}/models", access.url)).timeout(std::time::Duration::from_secs(15));
    if let Some(key) = &access.key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    let body: Value = response.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(body["error"]["message"].as_str().unwrap_or("the API refused").to_string());
    }
    let not_chat = ["embed", "whisper", "tts", "dall-e", "image", "moderation", "audio", "transcribe", "realtime", "guard", "rerank"];
    let mut ids: Vec<String> = body["data"]
        .as_array()
        .map(|list| list.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    ids.retain(|id| !not_chat.iter().any(|word| id.to_lowercase().contains(word)) && !id.starts_with(crate::engines::ROOMY));
    ids.sort();
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_quiet_is_told_apart_from_not_running() {
        let ollama = crate::engines::find("ollama").unwrap();
        let said = went_quiet(ollama, true, Some(std::time::Duration::from_secs(600)));
        assert!(said.starts_with("Ollama (this computer) went quiet for 10 minutes partway through its answer"), "{said}");
        assert!(said.contains("smaller pieces") && !said.contains("Is it running"));
        let openai = crate::engines::find("openai").unwrap();
        assert!(went_quiet(openai, false, None).contains("went quiet for 90 seconds before it started answering"));
    }

    #[test]
    fn a_failed_step_waits_longer_each_time_up_to_a_minute() {
        let waits: Vec<u64> = (1..=8).map(|n| wait_before(n).as_secs()).collect();
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn a_model_that_stops_mid_task_is_told_apart_from_one_that_finished() {
        for stopped in [
            "",
            "  ",
            "TypeScript installs fine, so I'll write real TS and compile with tsc. Let me build the data-index script first.",
            "Data lives in my own workspace. Let me confirm its exact shape.",
            "Everything's verified. Now I'll build the repo for real:",
            "The folder is writable.\n\nNext, let me write the index.",
            "I'm going to check the tests…",
        ] {
            assert!(stalled(stopped), "{stopped:?}");
        }
        for finished in [
            "Done: the viewer is built and the tests pass.",
            "I built it. Let me know if you want the verse numbers bigger.",
            "Should I build it now?",
            "Let me know what you think.",
            "I'll leave the styling to you if you want to change it.",
            "Here's what I found: 39 books, 6 versions.",
        ] {
            assert!(!stalled(finished), "{finished:?}");
        }
    }

    #[tokio::test]
    async fn streamed_text_and_tool_calls_are_put_together() {
        let (tx, mut rx) = mpsc::channel(64);
        let mut round = Round::default();
        let mut calls = BTreeMap::new();
        let lines = [
            r#"data: {"choices":[{"delta":{"content":"Let me "}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"look."}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read_","arguments":"{\"pa"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"file","arguments":"th\":\"a.md\"}"}}]}}]}"#,
            ": keep-alive",
            "",
        ];
        for line in lines {
            assert!(!apply_line(line, &mut round, &mut calls, &tx).await.unwrap());
        }
        assert!(apply_line("data: [DONE]", &mut round, &mut calls, &tx).await.unwrap());
        assert_eq!(round.text, "Let me look.");
        let call = calls.get(&0).unwrap();
        assert_eq!((call.id.as_str(), call.name.as_str(), call.arguments.as_str()), ("c1", "read_file", r#"{"path":"a.md"}"#));
        drop(tx);
        let mut deltas = String::new();
        while let Some(event) = rx.recv().await {
            if let Event::TextDelta { text } = event {
                deltas.push_str(&text);
            }
        }
        assert_eq!(deltas, "Let me look.");
    }

    #[tokio::test]
    async fn stream_errors_and_unindexed_tool_calls_are_handled() {
        let (tx, _rx) = mpsc::channel(16);
        let mut round = Round::default();
        let mut calls = BTreeMap::new();
        let err = apply_line(r#"data: {"error":{"message":"overloaded"}}"#, &mut round, &mut calls, &tx).await.unwrap_err();
        assert_eq!(err, "overloaded");

        assert!(!apply_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"c1","function":{"name":"read_file","arguments":"{\"path\":\"a\"}"}}]}}]}"#, &mut round, &mut calls, &tx).await.unwrap());
        assert!(!apply_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"c2","function":{"name":"list_files","arguments":"{}"}}]}}]}"#, &mut round, &mut calls, &tx).await.unwrap());
        assert_eq!(calls.len(), 2);
        assert_eq!(calls.get(&0).unwrap().id, "c1");
        assert_eq!(calls.get(&1).unwrap().id, "c2");
    }
}
