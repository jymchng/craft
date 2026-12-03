//! The real TUI (`craft` without arguments) in a real pseudo-terminal,
//! against the real daemon.
//!
//! Each test starts the daemon with `craft daemon start`, prepares a session
//! with `craft` commands, and drives one or more TUI processes through the
//! keyboard, reading the screen through a `vt100` emulator. The LLM is a
//! scripted provider; replies stream slowly where a test needs something to
//! happen while a turn runs.
//!
//! Proves: the TUI's real run path (first frame, typing, streaming, approval,
//! quit) at 80x24 and 60x20; terminal restoration on a normal exit and on
//! SIGTERM; AC-017 and the PRD 01 Phase 4 exit criterion (the TUI *process*
//! is killed with SIGKILL mid-turn, the daemon and the turn carry on, a new
//! TUI process reattaches and shows the missed events and the result); the
//! same for a `craft session attach --follow` process; two TUIs on one
//! session (PRD 01 §17.2, §25.3).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use craft_config::{PermissionPolicy, PermissionRuleConfig};
use craft_e2e::CraftHome;
use craft_e2e::bins::binaries;
use craft_e2e::provider::{ScriptedProvider, ToolCall, script, slow};
use craft_e2e::pty::{Terminal, TerminalOptions, keys};
use nix::sys::signal::Signal;
use serde_json::{Value, json};

/// Generous: the machine running the suite may be loaded.
const WAIT: Duration = Duration::from_secs(60);
/// The first option of the approval prompt (approve once), as it is drawn.
const APPROVE_OPTION: &str = "1. Yes";

fn rule(tool: &str, effect: PermissionPolicy) -> PermissionRuleConfig {
    PermissionRuleConfig {
        tool: Some(tool.to_owned()),
        effect,
        ..PermissionRuleConfig::default()
    }
}

fn rules() -> Vec<PermissionRuleConfig> {
    vec![
        rule("fs_read", PermissionPolicy::Allow),
        rule("shell_run", PermissionPolicy::Ask),
    ]
}

fn shell_call(id: &str, marker: &str) -> ToolCall {
    ToolCall::new(id, "shell_run").arguments(json!({
        "argv": ["sh", "-c", format!("echo {marker} > {marker}.txt")]
    }))
}

/// `craft` (the TUI) in a pty of `cols` x `rows`.
fn tui(home: &CraftHome, name: &str, cols: u16, rows: u16) -> Terminal {
    Terminal::spawn(
        name,
        &binaries().craft,
        &[],
        &home.env(),
        &CraftHome::scrubbed_env(),
        &home.repo,
        TerminalOptions::new(cols, rows),
    )
}

/// Waits for the first frame: the empty conversation and the status line,
/// which ends with the help hint (`? for shortcuts` while the composer is
/// empty, `? help` when the row is narrow, else `F1 help`).
fn first_frame(term: &Terminal) {
    term.wait_for("the first frame", WAIT, |s| {
        s.contains("No session open")
            && (s.contains("? for shortcuts") || s.contains("? help") || s.contains("F1 help"))
    });
}

/// Opens the session titled `title` through the session browser (Ctrl+S,
/// Enter), the way a user reattaches.
fn open_session(term: &Terminal, title: &str) {
    term.send(keys::CTRL_S);
    term.wait_for("the session browser", WAIT, |s| {
        s.contains("Sessions") && s.contains(title)
    });
    term.send(keys::ENTER);
    term.wait_for("the conversation", WAIT, |s| {
        s.lines()
            .next()
            .is_some_and(|header| header.contains(title))
            && !s.contains("╭ Sessions")
    });
}

/// Types a message and submits it.
fn say(term: &Terminal, text: &str) {
    term.type_text(text);
    term.wait_for_text(text, WAIT);
    term.send(keys::ENTER);
}

/// Waits for the approval prompt and approves once with the keyboard.
fn approve(term: &Terminal) {
    term.wait_for("the approval prompt", WAIT, |s| s.contains(APPROVE_OPTION));
    term.send("a");
    term.wait_for("the prompt to close", WAIT, |s| !s.contains(APPROVE_OPTION));
}

/// Leaves with Ctrl+Q and checks the terminal was handed back intact.
fn quit(mut term: Terminal) {
    term.send(keys::CTRL_Q);
    let code = term.wait_exit(WAIT);
    assert_eq!(code, Some(0), "exit status of the TUI:\n{}", term.screen());
    term.assert_restored();
}

fn session_status(home: &CraftHome, session: &str) -> String {
    home.json(&["session", "inspect", session])["data"]["session"]["status"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Waits until the session's last turn has finished: `completed` and no
/// active turn.
fn wait_settled(home: &CraftHome, session: &str) -> Value {
    home.wait_inspect(session, "the turn to finish", WAIT, |doc| {
        doc["data"]["session"]["status"] == "completed" && doc["data"]["current_turn"].is_null()
    })
}

/// One full interactive run at the given size.
fn conversation_at(cols: u16, rows: u16) {
    let (reply, options) = slow(
        "Streaming hello from the scripted model, piece by piece.",
        6,
        Duration::from_millis(60),
    );
    let provider = ScriptedProvider::start(
        script()
            .stream_reply_with(reply, options)
            .stream_tool_calls([shell_call("call_1", "tui-approved")])
            .stream_text("All done after approval."),
    );
    let home = CraftHome::new();
    home.write_config(&home.provider_config(provider.base_url(), rules()));
    home.start_daemon();
    let (_, _, session) = home.scenario("Pty conversation");

    let term = tui(&home, &format!("tui-{cols}x{rows}"), cols, rows);
    first_frame(&term);
    open_session(&term, "Pty conversation");

    say(&term, "Say hello.");
    // Streamed: a prefix is on screen before the whole reply.
    term.wait_for_text("Streaming hello", WAIT);
    term.wait_for_text("piece by piece.", WAIT);
    wait_settled(&home, &session);

    say(&term, "Run the command.");
    approve(&term);
    term.wait_for_text("All done after approval.", WAIT);
    assert_eq!(
        std::fs::read_to_string(home.repo.join("tui-approved.txt"))
            .unwrap()
            .trim(),
        "tui-approved"
    );

    quit(term);
    // Quitting detached this client only: the session is intact.
    wait_settled(&home, &session);
    let daemon = home.json(&["daemon", "status"]);
    assert_eq!(daemon["data"]["state"], "running");
}

#[test]
fn tui_runs_a_conversation_with_an_approval_at_80x24() {
    conversation_at(80, 24);
}

#[test]
fn tui_runs_a_conversation_with_an_approval_at_60x20() {
    conversation_at(60, 20);
}

#[test]
fn sigterm_restores_the_terminal_and_leaves_the_session_alone() {
    let provider = ScriptedProvider::start(script());
    let home = CraftHome::new();
    home.write_config(&home.provider_config(provider.base_url(), rules()));
    home.start_daemon();
    let (_, _, session) = home.scenario("Pty sigterm");
    let before = session_status(&home, &session);

    let mut term = tui(&home, "tui-sigterm", 80, 24);
    first_frame(&term);
    open_session(&term, "Pty sigterm");
    assert_eq!(
        term.line_discipline(),
        Some((false, false)),
        "the TUI runs in raw mode"
    );
    assert!(term.with_screen(vt100::Screen::alternate_screen));

    term.signal(Signal::SIGTERM);
    let code = term.wait_exit(WAIT);
    assert_eq!(code, Some(0), "a SIGTERM is a normal way out");
    term.assert_restored();
    assert_eq!(session_status(&home, &session), before);
}

/// AC-017 and the Phase 4 exit criterion, with real processes.
#[test]
fn a_killed_tui_leaves_the_turn_running_and_a_new_tui_reattaches() {
    let long = format!(
        "{} END-OF-LONG-ANSWER",
        "This answer keeps streaming while nobody watches. ".repeat(20)
    );
    let (reply, options) = slow(&long, 4, Duration::from_millis(80));
    let provider = ScriptedProvider::start(script().stream_reply_with(reply, options));
    let home = CraftHome::new();
    home.write_config(&home.provider_config(provider.base_url(), rules()));
    home.start_daemon();
    let daemon_pid = home.daemon_pid().unwrap();
    let (_, _, session) = home.scenario("Long task");

    let mut first = tui(&home, "tui-first", 80, 24);
    first_frame(&first);
    open_session(&first, "Long task");
    say(&first, "Start the long task.");
    first.wait_for_text("keeps streaming", WAIT);

    // Close the TUI process completely: no restore, no goodbye.
    first.signal(Signal::SIGKILL);
    assert_eq!(first.wait_exit(WAIT), None, "killed by a signal");
    drop(first);

    // The daemon and the turn carry on.
    let status = home.json(&["daemon", "status"]);
    assert_eq!(status["data"]["state"], "running");
    assert_eq!(status["data"]["pid"], daemon_pid);
    let running = home.json(&["session", "inspect", &session]);
    let turn = running["data"]["current_turn"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no active turn after the kill: {running:#}"))
        .to_owned();
    assert_eq!(
        running["data"]["session"]["status"], "running",
        "{running:#}"
    );

    // Reopen, reattach, see what was missed and the result.
    let second = tui(&home, "tui-second", 80, 24);
    first_frame(&second);
    open_session(&second, "Long task");
    second.wait_for_text("Start the long task.", WAIT);
    second.wait_for_text("END-OF-LONG-ANSWER", WAIT);
    let done = wait_settled(&home, &session);
    let turn_doc = home.json(&["turn", "inspect", &turn]);
    assert_eq!(
        turn_doc["data"]["turn"]["status"], "completed",
        "{turn_doc:#}"
    );
    assert!(done["data"]["current_turn"].is_null(), "{done:#}");
    // Exactly one model call: the kill caused no retry and no second turn.
    assert_eq!(provider.chat_requests().len(), 1);
    quit(second);
}

/// The same with a `craft session attach --follow` process.
#[test]
fn a_killed_cli_follower_leaves_the_turn_running_and_a_new_one_replays_the_rest() {
    let long = format!(
        "{} CLI-END-MARKER",
        "Streaming on for the command line client. ".repeat(20)
    );
    let (reply, options) = slow(&long, 4, Duration::from_millis(80));
    let provider = ScriptedProvider::start(script().stream_reply_with(reply, options));
    let home = CraftHome::new();
    home.write_config(&home.provider_config(provider.base_url(), rules()));
    home.start_daemon();
    let (_, _, session) = home.scenario("Long cli task");

    // A follower in a terminal, like a user would run it.
    let follower = Terminal::spawn(
        "attach-follow",
        &binaries().craft,
        &[
            "--json", "session", "attach", &session, "--follow", "--after", "0",
        ],
        &home.env(),
        &CraftHome::scrubbed_env(),
        &home.repo,
        TerminalOptions::new(200, 50),
    );
    follower.wait_for_output("\"live\"", WAIT);
    let _ = home.json(&["session", "send", &session, "Start the long task."]);
    follower.wait_for_output("provider.first_token", WAIT);
    let seen = last_sequence(&follower.raw_output());

    let mut follower = follower;
    follower.signal(Signal::SIGKILL);
    assert_eq!(follower.wait_exit(WAIT), None);
    let running = home.json(&["session", "inspect", &session]);
    assert_eq!(
        running["data"]["session"]["status"], "running",
        "{running:#}"
    );

    // A new process resumes after the last sequence the dead one printed:
    // the missed events (the rest of the answer, the turn's end) arrive.
    let resumed = Terminal::spawn(
        "attach-resumed",
        &binaries().craft,
        &[
            "--json",
            "session",
            "attach",
            &session,
            "--follow",
            "--after",
            &seen.to_string(),
        ],
        &home.env(),
        &CraftHome::scrubbed_env(),
        &home.repo,
        TerminalOptions::new(200, 50),
    );
    resumed.wait_for_output("turn.completed", WAIT);
    let output = resumed.raw_output();
    assert!(
        output.contains("CLI-END-MARKER"),
        "the missed tail of the answer is replayed"
    );
    let sequences: Vec<u64> = output
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter(|v| v["type"] == "event")
        .filter_map(|v| v["data"]["sequence"].as_u64())
        .collect();
    assert!(
        sequences.first().is_some_and(|s| *s > seen),
        "{sequences:?}"
    );
    assert!(sequences.windows(2).all(|w| w[0] < w[1]), "{sequences:?}");
    wait_settled(&home, &session);

    // Ctrl-C detaches it (exit 130) without touching the session.
    let mut resumed = resumed;
    resumed.send(keys::CTRL_C);
    assert_eq!(resumed.wait_exit(WAIT), Some(130));
    resumed.wait_for_output("\"detached\"", WAIT);
    assert_eq!(session_status(&home, &session), "completed");
    assert_eq!(provider.chat_requests().len(), 1);
}

fn last_sequence(raw: &str) -> u64 {
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter_map(|v| v["data"]["sequence"].as_u64())
        .max()
        .unwrap_or_else(|| panic!("no event line in:\n{raw}"))
}

/// Two TUIs on one session: the same stream, and an approval decided in
/// one closes the prompt in the other, naming who decided.
#[test]
fn two_tuis_share_a_session_and_its_approvals() {
    let (reply, options) = slow(
        "Both terminals show this streamed sentence.",
        5,
        Duration::from_millis(50),
    );
    let provider = ScriptedProvider::start(
        script()
            .stream_reply_with(reply, options)
            .stream_tool_calls([shell_call("call_2", "shared-approval")])
            .stream_text("Shared approval finished."),
    );
    let home = CraftHome::new();
    home.write_config(&home.provider_config(provider.base_url(), rules()));
    home.start_daemon();
    let (_, _, session) = home.scenario("Shared session");

    let alice = tui(&home, "tui-alice", 80, 24);
    let bob = tui(&home, "tui-bob", 80, 24);
    first_frame(&alice);
    first_frame(&bob);
    open_session(&alice, "Shared session");
    open_session(&bob, "Shared session");

    say(&alice, "Hello both.");
    for term in [&alice, &bob] {
        term.wait_for_text("Hello both.", WAIT);
        term.wait_for_text("Both terminals show this streamed sentence.", WAIT);
    }
    wait_settled(&home, &session);

    say(&bob, "Run it.");
    for term in [&alice, &bob] {
        term.wait_for("the approval prompt", WAIT, |s| s.contains(APPROVE_OPTION));
    }
    approve(&alice);
    bob.wait_for("the prompt to close in the other TUI", WAIT, |s| {
        !s.contains(APPROVE_OPTION) && s.contains("Approval approved by")
    });
    for term in [&alice, &bob] {
        term.wait_for_text("Shared approval finished.", WAIT);
    }
    quit(alice);
    quit(bob);
}
