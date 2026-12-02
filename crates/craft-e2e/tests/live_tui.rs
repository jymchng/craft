//! Live smoke tests: the real daemon configured with a real model endpoint,
//! driven through the real TUI in a pseudo-terminal. One test per provider
//! adapter:
//!
//! | Test | Adapter | Gate |
//! |---|---|---|
//! | `live_tui_turn_anthropic` | `anthropic` (Messages API) | `CRAFT_LIVE_ANTHROPIC_BASE_URL` |
//! | `live_tui_turn_openai_compatible` | `openai_compatible` (chat completions) | `CRAFT_LIVE_OPENAI_BASE_URL` |
//!
//! Double gate (as the other live suites, `docs/development/live-testing.md`):
//! `#[ignore]`, and skipped unless the variable is set.
//!
//! ```text
//! CRAFT_LIVE_ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
//! CRAFT_LIVE_OPENAI_BASE_URL=http://127.0.0.1:4000/v1 \
//!   cargo test -p craft-e2e --test live_tui -- --ignored --nocapture
//! ```
//!
//! One tiny, harmless turn; structural assertions only (the model is not
//! deterministic). The provider traffic is **not** recorded: the daemon builds
//! its own reqwest transport from configuration and has no switch for
//! `craft_provider_testing::recording::RecordingTransport`, and adding one
//! would be a production change made only for a test.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use craft_config::{CraftConfig, CredentialRef, PermissionPolicy, ProviderConfig};
use craft_e2e::CraftHome;
use craft_e2e::bins::binaries;
use craft_e2e::pty::{Terminal, TerminalOptions, keys};

const ANTHROPIC_URL_ENV: &str = "CRAFT_LIVE_ANTHROPIC_BASE_URL";
const OPENAI_URL_ENV: &str = "CRAFT_LIVE_OPENAI_BASE_URL";
const MODEL_ENV: &str = "CRAFT_LIVE_MODEL";
const KEY_ENV: &str = "CRAFT_LIVE_API_KEY";
const WAIT: Duration = Duration::from_secs(120);

fn loopback(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    matches!(host, "127.0.0.1" | "localhost" | "[")
        || rest.starts_with("[::1]")
        || std::env::var("CRAFT_LIVE_ALLOW_NON_LOOPBACK").as_deref() == Ok("1")
}

#[test]
#[ignore = "live: needs CRAFT_LIVE_ANTHROPIC_BASE_URL (see docs/development/live-testing.md)"]
fn live_tui_turn_anthropic() {
    live_tui_turn(ANTHROPIC_URL_ENV, "anthropic");
}

#[test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL (see docs/development/live-testing.md)"]
fn live_tui_turn_openai_compatible() {
    live_tui_turn(OPENAI_URL_ENV, "openai_compatible");
}

/// Both adapters take the base URL with the `/v1` suffix.
fn live_tui_turn(url_env: &str, kind: &str) {
    let Ok(base_url) = std::env::var(url_env) else {
        eprintln!("skipped: set {url_env} to run this live test");
        return;
    };
    assert!(
        loopback(&base_url),
        "{url_env} is not a loopback address; set CRAFT_LIVE_ALLOW_NON_LOOPBACK=1 to allow it"
    );
    let base_url = if base_url.trim_end_matches('/').ends_with("/v1") {
        base_url.trim_end_matches('/').to_owned()
    } else {
        format!("{}/v1", base_url.trim_end_matches('/'))
    };
    let model = std::env::var(MODEL_ENV).unwrap_or_else(|_| "gpt-6-luna".to_owned());
    let key = std::env::var(KEY_ENV).unwrap_or_else(|_| "unused".to_owned());

    let home = CraftHome::new();
    let key_file = home.root().join("live-key");
    std::fs::write(&key_file, key).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut config = CraftConfig::default();
    config.providers.push(ProviderConfig {
        name: "live".to_owned(),
        kind: kind.to_owned(),
        base_url: Some(base_url),
        api_key: Some(CredentialRef::File(key_file)),
        default_model: Some(model.clone()),
        ..ProviderConfig::default()
    });
    config.agent.default_provider = Some("live".to_owned());
    config.agent.default_model = Some(model);
    // Nothing may run without a decision; the prompt asks for no tools.
    config.permissions.default_policy = PermissionPolicy::Deny;
    config.retry.max_attempts = 1;
    home.write_config(&config);
    home.start_daemon();
    let (_, _, session) = home.scenario("Live smoke");

    let mut term = Terminal::spawn(
        "tui-live",
        &binaries().craft,
        &[],
        &home.env(),
        &CraftHome::scrubbed_env(),
        &home.repo,
        TerminalOptions::new(100, 30),
    );
    term.wait_for_text("No session open", Duration::from_secs(30));
    term.send(keys::CTRL_S);
    term.wait_for_text("Live smoke", Duration::from_secs(30));
    term.send(keys::ENTER);
    term.wait_for("the conversation", Duration::from_secs(30), |s| {
        !s.contains("╭ Sessions") && s.contains("Live smoke")
    });
    let prompt = "Reply with one short friendly sentence. Do not use any tools.";
    term.type_text(prompt);
    term.send(keys::ENTER);

    // The turn ends: completed (or failed, which is reported with its events).
    let ended = |kind: &str| {
        home.json(&["session", "events", &session, "--type", kind])["data"]["events"]
            .as_array()
            .is_some_and(|events| !events.is_empty())
    };
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        if ended("turn.completed") {
            break;
        }
        assert!(
            !ended("turn.failed"),
            "the live turn failed: {:#}",
            home.json(&["session", "events", &session, "--type", "turn.failed"])
        );
        assert!(
            std::time::Instant::now() < deadline,
            "the live turn did not finish: {:#}",
            home.json(&["session", "inspect", &session])
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    let transcript = home.json(&["session", "transcript", &session]);
    let text = transcript.to_string();
    assert!(
        text.contains("Reply with one short friendly sentence"),
        "{transcript:#}"
    );
    assert!(
        transcript["data"]["entries"]
            .as_array()
            .is_some_and(|entries| entries.len() >= 2),
        "a user message and an answer: {transcript:#}"
    );
    // Some assistant text reached the screen.
    term.wait_for("assistant text", Duration::from_secs(30), |s| {
        s.lines().filter(|l| !l.trim().is_empty()).count() > 4
    });
    term.send(keys::CTRL_Q);
    assert_eq!(term.wait_exit(Duration::from_secs(30)), Some(0));
    term.assert_restored();
}
