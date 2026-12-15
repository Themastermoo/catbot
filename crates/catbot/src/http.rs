//! Shared HTTP clients for outbound requests, keeping TLS roots and connection pools alive
//! instead of rebuilding a fresh `reqwest::Client` on every request.

use std::sync::OnceLock;
use std::time::Duration;

/// Shared pooled HTTP client for standard JSON/API requests. Callers attach per-request
/// `.timeout(...)` on the `RequestBuilder` when needed.
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(8)
            .user_agent(concat!("Catbot/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// How long a stream may go quiet before it's given up on.
pub const QUIET: Duration = Duration::from_secs(90);

/// Shared pooled HTTP client for streaming responses (SSE, model pulls, release downloads),
/// enforcing a connect timeout and a per-chunk read idle timeout so stalled streams cannot hang
/// tasks forever.
pub fn stream_client() -> &'static reqwest::Client {
    static STREAM: OnceLock<reqwest::Client> = OnceLock::new();
    STREAM.get_or_init(|| quiet_for(QUIET))
}

/// `stream_client`, for AIs on this computer: a big model that doesn't fit on the graphics card
/// can think, or write a long tool call, for minutes without sending a byte, so it waits as long
/// as the person set (Settings › AI › On this computer), or with no limit (stage 37.12).
pub fn local_stream_client(quiet: Option<Duration>) -> reqwest::Client {
    static LOCAL: OnceLock<std::sync::Mutex<std::collections::HashMap<Option<u64>, reqwest::Client>>> = OnceLock::new();
    let key = quiet.map(|q| q.as_secs());
    let mut kept = LOCAL.get_or_init(Default::default).lock().expect("clients lock");
    kept.entry(key).or_insert_with(|| quiet_for(quiet)).clone()
}

fn quiet_for(quiet: impl Into<Option<Duration>>) -> reqwest::Client {
    let builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(15));
    let builder = match quiet.into() {
        Some(quiet) => builder.read_timeout(quiet),
        None => builder,
    };
    {
        builder
            .pool_max_idle_per_host(8)
            .user_agent(concat!("Catbot/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    }
}
