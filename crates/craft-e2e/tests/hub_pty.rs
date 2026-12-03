//! Two agent hubs (`craft agents`) in real pseudo-terminals against the real
//! daemon: the hub follows the daemon-wide feed, so an approval decided in
//! one hub clears the other hub's `Needs you` row without polling, and a pin
//! made in one hub (the principal's hub preferences) appears in the other.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Stdio;
use std::time::Duration;

use craft_config::{PermissionPolicy, PermissionRuleConfig};
use craft_e2e::CraftHome;
use craft_e2e::bins::binaries;
use craft_e2e::provider::{ScriptedProvider, ToolCall, script};
use craft_e2e::pty::{Terminal, TerminalOptions, keys};
use serde_json::json;

/// Generous: the machine running the suite may be loaded.
const WAIT: Duration = Duration::from_secs(60);
/// The first option of the approval prompt (approve once), as it is drawn.
const APPROVE_OPTION: &str = "1. Yes";
/// `Alt+p` as a terminal sends it.
const ALT_P: &str = "\x1bp";

fn rules() -> Vec<PermissionRuleConfig> {
    vec![PermissionRuleConfig {
        tool: Some("shell_run".to_owned()),
        effect: PermissionPolicy::Ask,
        ..PermissionRuleConfig::default()
    }]
}

/// `craft agents` in a pty.
fn hub(home: &CraftHome, name: &str) -> Terminal {
    Terminal::spawn(
        name,
        &binaries().craft,
        &["agents"],
        &home.env(),
        &CraftHome::scrubbed_env(),
        &home.repo,
        TerminalOptions::new(100, 30),
    )
}

fn quit(mut term: Terminal) {
    term.send(keys::CTRL_Q);
    let code = term.wait_exit(WAIT);
    assert_eq!(code, Some(0), "exit status of the hub:\n{}", term.screen());
    term.assert_restored();
}

#[test]
fn two_hubs_share_pins_and_an_approval_in_one_clears_the_others_attention() {
    let provider = ScriptedProvider::start(
        script()
            .stream_tool_calls([ToolCall::new("call_1", "shell_run").arguments(json!({
                "argv": ["sh", "-c", "echo hub > hub.txt"]
            }))])
            .stream_text("Hub approval finished."),
    );
    let home = CraftHome::new();
    home.write_config(&home.provider_config(provider.base_url(), rules()));
    home.start_daemon();
    let (_, _, session) = home.scenario("Hub approval");

    let alice = hub(&home, "hub-alice");
    let bob = hub(&home, "hub-bob");
    for term in [&alice, &bob] {
        term.wait_for("the hub", WAIT, |s| s.contains("Hub approval"));
    }
    // The turn asks for an approval; both hubs learn it from the feed.
    let mut send = home
        .command(["session", "send", session.as_str(), "Run it."])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("craft session send");
    for term in [&alice, &bob] {
        term.wait_for("the row to need the user", WAIT, |s| {
            s.contains("1 need you") && s.contains("approval")
        });
    }
    // Alice approves from the peek: number, then Enter. The attention can
    // arrive before the approval itself is listed: peek until the request
    // is there; if the prompt did not open with it, Space closes the panel
    // and Space again opens it with the prompt.
    alice.send(" ");
    alice.wait_for("the request in the peek", WAIT, |s| {
        s.contains(APPROVE_OPTION) || s.contains("Space again shows the approval prompt")
    });
    if !alice.screen().contains(APPROVE_OPTION) {
        alice.send(" ");
        alice.send(" ");
    }
    alice.wait_for("the approval prompt", WAIT, |s| s.contains(APPROVE_OPTION));
    alice.send("1");
    alice.send(keys::ENTER);
    alice.wait_for("the prompt to close", WAIT, |s| !s.contains(APPROVE_OPTION));
    // Bob's hub follows without any action of his.
    bob.wait_for("the other hub to clear the attention", WAIT, |s| {
        !s.contains("need you")
    });
    // Bob pins the row; Alice's hub shows it pinned.
    bob.send(ALT_P);
    bob.wait_for("the pin", WAIT, |s| s.contains("Pinned"));
    alice.wait_for("the pin made in the other hub", WAIT, |s| {
        s.contains("Pinned")
    });
    let _ = send.wait();
    quit(alice);
    quit(bob);
}
