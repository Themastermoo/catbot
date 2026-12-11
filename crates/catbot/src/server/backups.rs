//! Fallback AIs (once "backup AIs"): when a bot's AI is at a limit (its plan, credit or quota
//! running out, which any AI can say mid-turn, or Catbot's own token or spend limits,
//! `limits.rs`), or an error stops its turn with nothing said, its turn goes down its list in
//! order, to each that is ready and isn't at a limit too, until one answers (stage 37.6). The
//! next message starts with its own AI again. Each bot keeps its own list, in order
//! (`backups:<bot id>` in the settings), shown under its model in Details.
//!
//! A switch gets a note in the chat. The conversation's AI session is started afresh on each
//! switch (the other AI is shown the chat so far), so each AI knows everything said.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::App;
use crate::engines::{self, Kind};
use crate::store::{Bot, Store};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    pub engine: String,
    #[serde(default)]
    pub model: Option<String>,
}

fn key(bot_id: &str) -> String {
    format!("backups:{bot_id}")
}

pub fn list(store: &Store, bot_id: &str) -> Vec<Backup> {
    store.setting(&key(bot_id)).ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// Keeps a bot's backups (from a PATCH's `backups`), checking each AI exists.
pub fn set(store: &Store, bot: &Bot, wire: &Value) -> Result<(), BoxError> {
    let mut chosen: Vec<Backup> = Vec::new();
    for item in wire.as_array().ok_or("backups are a list")? {
        let id = item["engine"].as_str().unwrap_or_default();
        let engine = engines::find(id).ok_or_else(|| format!("Catbot doesn't know the AI {id}"))?;
        let model = item["model"].as_str().map(str::trim).filter(|m| !m.is_empty()).map(str::to_string);
        let backup = Backup { engine: engine.id.to_string(), model };
        if (backup.engine != bot.engine || backup.model != bot.model) && !chosen.contains(&backup) {
            chosen.push(backup);
        }
    }
    store.set_setting(&key(&bot.id), &serde_json::to_value(&chosen)?)
}

pub fn wire(store: &Store, bot_id: &str) -> Value {
    json!(list(store, bot_id))
}

/// Whether an AI can take a turn here: a key for an API, the program for an agent.
pub fn ready(app: &App, engine: &str) -> bool {
    let Some(engine) = engines::find(engine) else { return false };
    match engine.kind {
        Kind::Claude => true,
        Kind::Api => engines::access(engine, app.with_store(|store| store.engine_key(engine.id)).flatten().as_ref()).is_some(),
        Kind::Agent => engines::agent_program(engine).is_some() && engines::agent_signed_in(engine) != Some(false),
        Kind::Codex => engines::agent_program(engine).is_some() && crate::codex::signed_in(),
        Kind::Pi => engines::agent_program(engine).is_some(),
        Kind::Plan => engines::agent_program(engine).is_some() && app.chatgpt.signed_in(),
    }
}

/// The bot to run this turn as: None for the bot itself; or, when Catbot's own limits hold its
/// AI back, the bot on its first backup that can go, and why (with when the limit lifts). An
/// error when none can. Its AI being at its own limit doesn't: it's tried at every message, and
/// its backups take over when it turns the turn away (stage 37.6, Moo's choice).
pub fn choose(app: &App, bot: &Bot) -> Result<Option<(Bot, String)>, String> {
    let Some((why, until)) = super::limits::own(app, bot, &bot.engine) else { return Ok(None) };
    stand_in(app, bot, format!("{why}{}", until_words(until)), &[]).map(|(stand_in, note, _)| Some((stand_in, note)))
}

/// Why the bot's own AI turned a turn away at its limit, with when it lifts.
pub fn limit_why(app: &App, bot: &Bot) -> String {
    let name = engines::find(&bot.engine).map(|e| e.name).unwrap_or(bot.engine.as_str());
    super::limits::blocked(app, bot, &bot.engine).map(|(why, until)| format!("{why}{}", until_words(until))).unwrap_or_else(|| format!("{name} is at its usage limit"))
}

/// The first of the bot's backups that's ready, not at a limit, not in trouble and not tried
/// already this turn (`tried`), to answer instead (`why` says why the one before couldn't), with
/// the note for the chat and which backup it is.
pub fn stand_in(app: &App, bot: &Bot, why: String, done: &[Backup]) -> Result<(Bot, String, Backup), String> {
    let backups = app.with_store(|store| Ok(list(store, &bot.id))).unwrap_or_default();
    let mut tried = Vec::new();
    for backup in backups.iter().filter(|b| !done.contains(b)) {
        let name = label(backup);
        if !ready(app, &backup.engine) {
            tried.push(format!("{name} isn't set up"));
            continue;
        }
        if let Some((also, _)) = super::limits::blocked(app, bot, &backup.engine) {
            tried.push(also);
            continue;
        }
        if super::health::is_broken(app, &backup.engine) {
            tried.push(format!("{name} isn't working either"));
            continue;
        }
        let mut stand_in = bot.clone();
        stand_in.engine = backup.engine.clone();
        stand_in.model = backup.model.clone();
        return Ok((stand_in, format!("{why}, so {name} (next in line) is answering."), backup.clone()));
    }
    let tail = if backups.is_empty() {
        format!(". Add a fallback AI under {}'s model, or change the limits in Usage.", bot.name)
    } else if tried.is_empty() {
        ", and no fallback AI is left to try.".to_string()
    } else {
        format!(", and its fallback AIs can't go either ({}).", tried.join("; "))
    };
    Err(format!("{why}{tail}"))
}

/// "Grok (xAI) · grok-4".
pub fn label(backup: &Backup) -> String {
    let name = engines::find(&backup.engine).map(|e| e.name).unwrap_or(backup.engine.as_str());
    match &backup.model {
        Some(model) => format!("{name} · {model}"),
        None => name.to_string(),
    }
}

fn until_words(until: Option<DateTime<Utc>>) -> String {
    until.map(|t| format!(" until {}", clock(t))).unwrap_or_default()
}

/// "Mon 4:19 PM", by this computer's clock.
pub(super) fn clock(t: DateTime<Utc>) -> String {
    t.with_timezone(&chrono::Local).format("%a %-I:%M %p").to_string()
}

/// Whether a failed Claude turn was turned away for its usage limit (the CLI's words for it).
pub fn says_limit(text: &str) -> bool {
    let lower = text.to_lowercase();
    LIMIT_WORDS.iter().chain(RATE_WORDS).any(|w| lower.contains(w))
}

/// How AIs say they're out of usage, credit or quota (Claude, Codex, the APIs, Gemini's
/// RESOURCE_EXHAUSTED, Grok's and others' own words).
const LIMIT_WORDS: &[&str] = &[
    "usage limit",
    "limit reached",
    "hit your limit",
    "out of extra usage",
    "weekly limit",
    "session limit",
    "daily limit",
    "monthly limit",
    "quota exceeded",
    "exceeded your current quota",
    "exceeded your quota",
    "insufficient_quota",
    "insufficient quota",
    "resource_exhausted",
    "resource exhausted",
    "out of credit",
    "credit balance is too low",
    "no credits",
    "spending limit",
];

/// How they say to slow down for a while.
const RATE_WORDS: &[&str] = &["rate limit", "rate-limit", "ratelimit", "too many requests", "answered 429", "status 429", "error 429", "(429)", "says to slow down"];

/// When a limit lifts, if the AI didn't say: soon for a rate limit, in an hour otherwise.
pub fn lifts_guess(text: &str) -> DateTime<Utc> {
    let lower = text.to_lowercase();
    let rate_only = RATE_WORDS.iter().any(|w| lower.contains(w)) && !LIMIT_WORDS.iter().any(|w| lower.contains(w));
    Utc::now() + chrono::Duration::minutes(if rate_only { 5 } else { 60 })
}

/// When a limit message says the limit lifts, if it does: Claude's old `…|1763316000`, or its
/// words now ("5-hour limit reached ∙ resets 6pm", "resets Dec 9, 6:30pm (America/Chicago)"),
/// or another AI's ("try again in 2 hours 5 minutes", "try again at 4:19 PM"). Stage 36.20:
/// Catbot read only the first, so it guessed an hour for Claude's words (Moo, 2026-12-07).
pub fn lifts_at(text: &str) -> Option<DateTime<Utc>> {
    stated(text, Utc::now())
}

fn stated(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Some(secs) = text.rsplit('|').next().map(str::trim).and_then(|t| t.parse::<i64>().ok()) {
        return DateTime::from_timestamp(secs, 0);
    }
    let lower = text.to_lowercase();
    for lead in ["try again in ", "resets in ", "reset in ", "available again in "] {
        if let Some(span) = lower.find(lead).and_then(|i| span(&lower[i + lead.len()..])) {
            return Some(now + span);
        }
    }
    // The clock the time is told by: the zone it names in brackets, or this computer's.
    let zone = text.split('(').skip(1).filter_map(|t| t.split(')').next()).find_map(|z| z.trim().parse::<chrono_tz::Tz>().ok());
    for lead in ["resets at ", "resets ", "reset at ", "try again at ", "try again after ", "available again at "] {
        let Some(i) = lower.find(lead) else { continue };
        let Some((date, hour, minute)) = time_of(&lower[i + lead.len()..]) else { continue };
        return match zone {
            Some(zone) => place(&zone, now, date, hour, minute),
            None => place(&chrono::Local, now, date, hour, minute),
        };
    }
    None
}

/// "2 hours 5 minutes", "3h 20m", "45 min": how long, if it says.
fn span(text: &str) -> Option<chrono::Duration> {
    let mut words = text.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty() && *w != "and").peekable();
    let mut total = chrono::Duration::zero();
    let mut any = false;
    while let Some(word) = words.next() {
        let digits: String = word.chars().take_while(char::is_ascii_digit).collect();
        let Ok(n) = digits.parse::<i64>() else { break };
        let unit = if digits.len() < word.len() { word[digits.len()..].to_string() } else { words.next().unwrap_or("").to_string() };
        let unit = unit.trim_end_matches(['.', ';', ')']);
        let step = match unit {
            "d" | "day" | "days" => chrono::Duration::days(n),
            "h" | "hr" | "hrs" | "hour" | "hours" => chrono::Duration::hours(n),
            "m" | "min" | "mins" | "minute" | "minutes" => chrono::Duration::minutes(n),
            "s" | "sec" | "secs" | "second" | "seconds" => chrono::Duration::seconds(n),
            _ => break,
        };
        total += step;
        any = true;
    }
    any.then_some(total)
}

/// A day of the year, as (month, day).
type Day = (u32, u32);

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// "6pm", "6:30 pm", "18:00", "dec 9, 6pm", "dec 9 at 6pm": the day (month, day) if it says one,
/// and the hour and minute.
fn time_of(text: &str) -> Option<(Option<Day>, u32, u32)> {
    let mut rest = text.trim_start();
    let mut date = None;
    if let Some(month) = MONTHS.iter().position(|m| rest.starts_with(m)) {
        let after = rest.trim_start_matches(|c: char| c.is_ascii_alphabetic()).trim_start_matches('.').trim_start();
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        let day: u32 = digits.parse().ok()?;
        date = Some((month as u32 + 1, day));
        rest = after[digits.len()..].trim_start().trim_start_matches(',').trim_start();
        rest = rest.strip_prefix("at ").unwrap_or(rest).trim_start();
    }
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let mut hour: u32 = digits.parse().ok()?;
    rest = &rest[digits.len()..];
    let mut minute = 0;
    let mut told = false;
    if let Some(after) = rest.strip_prefix(':') {
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if digits.len() != 2 {
            return None;
        }
        minute = digits.parse().ok()?;
        rest = &after[2..];
        told = true;
    }
    let rest = rest.trim_start();
    if rest.starts_with("am") || rest.starts_with("a.m") {
        hour %= 12;
        told = true;
    } else if rest.starts_with("pm") || rest.starts_with("p.m") {
        hour = hour % 12 + 12;
        told = true;
    }
    // A bare number ("resets 5 …") isn't a time.
    (told && hour < 24 && minute < 60).then_some((date, hour, minute))
}

/// That time by `zone`'s clock: on the day given (this year, or next if it's long gone), or else
/// the next time it comes round.
fn place<Z: chrono::TimeZone>(zone: &Z, now: DateTime<Utc>, date: Option<Day>, hour: u32, minute: u32) -> Option<DateTime<Utc>> {
    use chrono::Datelike;
    let today = now.with_timezone(zone).date_naive();
    let at = |day: chrono::NaiveDate| zone.from_local_datetime(&day.and_hms_opt(hour, minute, 0)?).earliest().map(|t| t.with_timezone(&Utc));
    match date {
        Some((month, day)) => {
            let this_year = at(chrono::NaiveDate::from_ymd_opt(today.year(), month, day)?)?;
            if this_year < now - chrono::Duration::days(1) { at(chrono::NaiveDate::from_ymd_opt(today.year() + 1, month, day)?) } else { Some(this_year) }
        }
        None => {
            let first = at(today)?;
            if first > now { Some(first) } else { at(today.succ_opt()?) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_messages_are_recognised() {
        assert!(says_limit("Claude AI usage limit reached|1763316000"));
        assert!(says_limit("5-hour limit reached ∙ resets 3pm"));
        assert!(!says_limit("No conversation found with session ID: x"));
        // Every AI's way of saying it: Gemini's, OpenAI's, Grok's, an API's 429.
        for said in ["Antigravity (Google) didn't finish: RESOURCE_EXHAUSTED: Quota exceeded.", "You exceeded your current quota, please check your plan", "Grok CLI didn't finish: Rate limit exceeded.", "OpenAI says to slow down or that the account is out of credit: x"] {
            assert!(says_limit(said), "{said}");
        }
        assert!(!says_limit("The function has no limit on recursion"), "not every limit");
        let soon = lifts_guess("Rate limit exceeded") - Utc::now();
        let later = lifts_guess("Quota exceeded") - Utc::now();
        assert!(soon.num_minutes() <= 5 && later.num_minutes() >= 59);
        assert_eq!(lifts_at("Claude AI usage limit reached|1763316000").map(|t| t.timestamp()), Some(1_763_316_000));
        assert_eq!(lifts_at("5-hour limit reached"), None);
    }

    #[test]
    fn the_time_a_limit_lifts_is_read_from_its_words() {
        use chrono::TimeZone;
        let chicago: chrono_tz::Tz = "America/Chicago".parse().unwrap();
        // Mon 7 Dec 2026, 3:19 PM in Chicago.
        let now = chicago.with_ymd_and_hms(2026, 12, 7, 15, 19, 0).unwrap().with_timezone(&Utc);
        let there = |text: &str| stated(text, now).map(|t| t.with_timezone(&chicago).format("%b %-d %-I:%M %p").to_string());
        assert_eq!(there("5-hour limit reached ∙ resets 6pm (America/Chicago)").as_deref(), Some("Dec 7 6:00 PM"));
        assert_eq!(there("You've hit your limit · resets 6:30 pm (America/Chicago)").as_deref(), Some("Dec 7 6:30 PM"));
        assert_eq!(there("Weekly limit reached ∙ resets Dec 9, 6pm (America/Chicago)").as_deref(), Some("Dec 9 6:00 PM"));
        assert_eq!(there("Weekly limit reached ∙ resets Jan 2 at 9am (America/Chicago)").as_deref(), Some("Jan 2 9:00 AM"), "next year");
        assert_eq!(there("Session limit reached ∙ resets 2am (America/Chicago)").as_deref(), Some("Dec 8 2:00 AM"), "a time gone today is tomorrow's");
        assert_eq!(there("You've hit your usage limit. Try again in 2 hours 5 minutes.").as_deref(), Some("Dec 7 5:24 PM"));
        assert_eq!(there("Rate limit exceeded, try again in 45s").as_deref(), Some("Dec 7 3:19 PM"));
        assert_eq!(there("Claude AI usage limit reached|1763316000").map(|_| ()), Some(()));
        // By this computer's clock when it names none.
        let bare = stated("5-hour limit reached ∙ resets 6pm", now).unwrap().with_timezone(&chrono::Local);
        assert_eq!(bare.format("%-I:%M %p").to_string(), "6:00 PM");
        for unsaid in ["5-hour limit reached", "limit reached, resets 5 times a day", "resets soon"] {
            assert_eq!(stated(unsaid, now), None, "{unsaid}");
        }
        assert_eq!(label(&Backup { engine: "xai".into(), model: Some("grok-4".into()) }), "Grok (xAI) · grok-4");
    }
}
