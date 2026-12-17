//! Stage 36.1: Claude bots use the subscription when there is one, never a stray API key.
//! Its own test program, since it changes the environment Claude Code is started with.

use catbot::claude::{self, PermissionMode, Session, Turn};

fn turn() -> Turn {
    Turn {
        prompt: "Moo".into(),
        session: Session::New("11111111-2222-4333-8444-555555555555".into()),
        model: None,
        permission_mode: PermissionMode::Default,
        cwd: std::env::temp_dir(),
        system_prompt: None,
        cli: vec!["python3".into(), concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-claude.py").into()],
        isolated: true,
        approval_helper: None,
        extra_dirs: Vec::new(),
        read_only_dirs: Vec::new(),
        catbot_tools: None,
        effort: None,
    }
}

/// Runs a turn and says whether the stand-in saw an Anthropic key.
async fn saw_key(log: &std::path::Path) -> bool {
    let _ = std::fs::remove_file(log);
    let mut running = claude::start(&turn()).await.expect("starts");
    while running.events.recv().await.is_some() {}
    let line = std::fs::read_to_string(log).expect("the stand-in wrote its log");
    let entry: serde_json::Value = serde_json::from_str(line.lines().last().unwrap()).unwrap();
    entry["apiKey"].as_bool().unwrap()
}

#[tokio::test]
async fn the_subscription_wins_over_a_stray_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("claude");
    std::fs::create_dir_all(&config).unwrap();
    let log = dir.path().join("claude.log");
    // SAFETY: this test program is this one test.
    unsafe {
        std::env::set_var("CLAUDE_CONFIG_DIR", &config);
        std::env::set_var("FAKE_CLAUDE_LOG", &log);
        std::env::set_var("ANTHROPIC_API_KEY", "sk-ant-test");
        std::env::remove_var("CLAUDE_CODE_OAUTH_TOKEN");
    }

    // The key alone: it's the sign-in, so Claude Code gets it and turns are billed by use.
    assert!(saw_key(&log).await);
    assert!(catbot::engines::claude_uses_key());

    // A subscription as well: the key is kept from Claude Code, and turns count as the plan's.
    std::fs::write(config.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"oat-test"}}"#).unwrap();
    assert!(!saw_key(&log).await);
    assert!(!catbot::engines::claude_uses_key());

    // The same with a long-lived token instead of the credentials file.
    std::fs::remove_file(config.join(".credentials.json")).unwrap();
    unsafe { std::env::set_var("CLAUDE_CODE_OAUTH_TOKEN", "oat-long") };
    assert!(!saw_key(&log).await);
    assert!(!catbot::engines::claude_uses_key());
}
