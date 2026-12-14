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
/// How long an AI on this computer may go quiet (stage 37.11): a big model that doesn't fit on
/// the graphics card can think, or write a long tool call, for minutes without sending a byte.
pub const LOCAL_QUIET: Duration = Duration::from_secs(600);

/// Shared pooled HTTP client for streaming responses (SSE, model pulls, release downloads),
/// enforcing a connect timeout and a per-chunk read idle timeout so stalled streams cannot hang
/// tasks forever.
pub fn stream_client() -> &'static reqwest::Client {
    static STREAM: OnceLock<reqwest::Client> = OnceLock::new();
    STREAM.get_or_init(|| quiet_for(QUIET))
}

/// `stream_client`, for AIs on this computer: it waits `LOCAL_QUIET` before giving up.
pub fn local_stream_client() -> &'static reqwest::Client {
    static LOCAL: OnceLock<reqwest::Client> = OnceLock::new();
    LOCAL.get_or_init(|| quiet_for(LOCAL_QUIET))
}

fn quiet_for(quiet: Duration) -> reqwest::Client {
    {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(quiet)
            .pool_max_idle_per_host(8)
            .user_agent(concat!("Catbot/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    }
}
