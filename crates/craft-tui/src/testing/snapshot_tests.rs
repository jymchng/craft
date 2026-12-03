//! Snapshot tests of the rendered interface (PRD 07 §14.3).
//!
//! Every snapshot is the plain text of a `TestBackend` buffer: no colours, no
//! wall clock (the fixtures use a fixed time and the animation clock is
//! stepped by hand), so the files are stable across terminals and machines.
//! Where the point of a snapshot is a style (a flash, a focus highlight), a
//! second line maps each cell to a letter for its attributes.
//!
//! Regenerate with `INSTA_UPDATE=always cargo test -p craft-tui snapshot`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use crossterm::event::KeyCode;
use insta::assert_snapshot;
use ratatui::style::Modifier;
use serde_json::{Value, json};

use super::fixtures::{Harness, SES, TS, approval, item, session, snapshot, turn};
use super::{buffer_text, char_key, ctrl, key, render_buffer, typed};
use crate::animation::AnimationMode;
use crate::events::TuiEvent;
use crate::state::NoticeLevel;

const SIZES: [(u16, u16); 2] = [(80, 24), (60, 20)];

fn snap(name: &str, h: &Harness, sizes: &[(u16, u16)]) {
    for (width, height) in sizes {
        assert_snapshot!(
            format!("{name}_{width}x{height}"),
            h.screen(*width, *height)
        );
    }
}

/// One row of the screen plus a line of attribute letters under it:
/// `R` reversed, `B` bold, `D` dim, `.` plain.
fn styled_row(h: &Harness, width: u16, height: u16, needle: &str) -> String {
    let buffer = render_buffer(&h.state, &h.registries, width, height);
    let text = buffer_text(&buffer);
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains(needle))
        .unwrap_or_else(|| panic!("no row contains {needle:?} in\n{text}"));
    let mut flags = String::new();
    for x in 0..line.chars().count() {
        let cell = buffer
            .cell((u16::try_from(x).unwrap(), u16::try_from(row).unwrap()))
            .unwrap();
        let modifier = cell.modifier;
        flags.push(if modifier.contains(Modifier::REVERSED) {
            'R'
        } else if modifier.contains(Modifier::BOLD) {
            'B'
        } else if modifier.contains(Modifier::DIM) {
            'D'
        } else {
            '.'
        });
    }
    format!("{line}\n{flags}")
}

fn in_turn(mut value: Value) -> Value {
    value["turn_id"] = json!("trn_1");
    value
}

fn emit_item(h: &mut Harness, id: &str, sequence: u64, kind: &str, status: &str, payload: Value) {
    let event = if status == "completed" || status == "failed" {
        "item.completed"
    } else {
        "item.started"
    };
    h.emit(
        event,
        json!({"item": in_turn(item(SES, id, sequence, kind, status, payload))}),
    );
}

/// A session in a workspace with a model, a turn running.
fn open() -> Harness {
    let mut h = Harness::new();
    let mut s = serde_json::to_value(session(SES, "Fix the flaky login test", "running")).unwrap();
    s["workspace_id"] = json!("wks_1");
    s["configuration"] = json!({"model": "craft-large"});
    h.state.app.workspaces.push(
        serde_json::from_value(json!({
            "id": "wks_1", "project_id": "prj_1", "name": "api-server", "kind": "local_directory",
            "working_directory": "/home/dev/src/api-server", "git_branch": "fix/login",
            "created_at": TS, "updated_at": TS,
        }))
        .unwrap(),
    );
    h.open(snapshot(serde_json::from_value(s).unwrap(), 0));
    let mut started = turn(SES, "trn_1", 1, "running");
    started["started_at"] = json!(TS);
    h.emit("turn.started", json!({"turn": started}));
    h
}

fn finish_turn(h: &mut Harness) {
    let mut done = turn(SES, "trn_1", 1, "completed");
    done["started_at"] = json!(TS);
    done["completed_at"] = json!("2026-12-01T10:00:12Z");
    done["token_usage"] = json!({"input_tokens": 1834, "output_tokens": 412});
    h.emit("turn.completed", json!({"turn": done}));
    h.emit(
        "session.status.changed",
        json!({"from": "running", "to": "completed"}),
    );
    // Let the completion flash run out: snapshots show the steady state.
    let hold = h.state.ui.animation.hold_until;
    h.event(TuiEvent::Frame(hold));
    h.state.ui.notifications.toasts.clear();
}

const MARKDOWN: &str = "## What was wrong\n\nThe test raced the **token refresh**: it read `session.token` before the refresh finished.\n\n1. Await the refresh\n2. Assert on the *new* token\n   - not on the cached one\n\n```rust\nlet token = session.refresh().await?;\nassert_eq!(token.user, \"ada\");\n```\n\n| File | Change |\n|:-----|-------:|\n| tests/login.rs | +3 -1 |\n\nSee [the guide](https://example.com/auth).";

const DIFF: &str = "--- a/tests/login.rs\n+++ b/tests/login.rs\n@@ -40,6 +40,8 @@ async fn login_refreshes() {\n     let session = login().await;\n-    let token = session.token.clone();\n+    let token = session.refresh().await?;\n+    assert!(!token.is_expired());\n     assert_eq!(token.user, \"ada\");\n }\n";

fn user(h: &mut Harness, text: &str) {
    emit_item(
        h,
        "itm_u",
        1,
        "user_message",
        "completed",
        json!({"text": text}),
    );
}

#[test]
fn snapshot_initial_screen() {
    let mut h = Harness::new();
    h.state.ui.notifications.toasts.clear();
    snap("initial", &h, &SIZES);
}

#[test]
fn snapshot_conversation_with_markdown_and_code() {
    let mut h = open();
    user(
        &mut h,
        "Fix the flaky login test and explain what was wrong.",
    );
    emit_item(
        &mut h,
        "itm_a",
        2,
        "assistant_message",
        "completed",
        json!({"text": MARKDOWN, "model": "craft-large"}),
    );
    finish_turn(&mut h);
    snap("conversation", &h, &[(80, 24), (60, 20), (120, 40)]);
    // The ASCII fallback draws the same content without Unicode.
    h.state.ui.terminal.capabilities.unicode = false;
    h.state.ui.terminal.capabilities.color = false;
    let ascii = h.screen(80, 24);
    assert!(ascii.is_ascii(), "{ascii}");
    assert_snapshot!("conversation_ascii_80x24", ascii);
}

fn tools(h: &mut Harness) {
    user(h, "Run the login tests.");
    emit_item(
        h,
        "itm_r1",
        2,
        "file_read",
        "completed",
        json!({"path": "tests/login.rs", "start_line": 1, "end_line": 80}),
    );
    emit_item(
        h,
        "itm_r2",
        3,
        "file_read",
        "completed",
        json!({"path": "src/auth/session.rs"}),
    );
    emit_item(
        h,
        "itm_c",
        4,
        "tool_call",
        "completed",
        json!({"tool_call_id": "c1", "tool_name": "bash",
               "arguments": {"command": "cargo test login"}}),
    );
    let output = (1..=9)
        .map(|n| format!("test login::case_{n} ... ok"))
        .collect::<Vec<_>>()
        .join("\n");
    emit_item(
        h,
        "itm_o",
        5,
        "tool_result",
        "completed",
        json!({"tool_call_id": "c1", "output": output}),
    );
    emit_item(
        h,
        "itm_f",
        6,
        "tool_call",
        "completed",
        json!({"tool_call_id": "c2", "tool_name": "bash",
               "arguments": {"command": "cargo clippy"}}),
    );
    emit_item(
        h,
        "itm_fo",
        7,
        "tool_result",
        "completed",
        json!({"tool_call_id": "c2", "is_error": true,
               "output": "error: unused variable `token`\n  --> tests/login.rs:44:9"}),
    );
}

#[test]
fn snapshot_tool_activity_collapsed_and_expanded() {
    let mut h = open();
    tools(&mut h);
    finish_turn(&mut h);
    snap("tools_collapsed", &h, &SIZES);
    // Ctrl+O: the detailed view expands everything.
    h.event(ctrl(KeyCode::Char('o')));
    h.state.ui.notifications.toasts.clear();
    snap("tools_expanded", &h, &[(80, 40), (60, 20)]);
    // Back to compact, then one item alone: focus it and press Enter.
    h.event(ctrl(KeyCode::Char('o')));
    h.state.ui.notifications.toasts.clear();
    h.event(ctrl(KeyCode::Up));
    h.event(ctrl(KeyCode::Up));
    h.event(key(KeyCode::Enter));
    assert_snapshot!("tools_one_expanded_80x30", h.screen(80, 30));
}

#[test]
fn snapshot_file_change_with_diff() {
    let mut h = open();
    user(&mut h, "Apply the fix.");
    emit_item(
        &mut h,
        "itm_d",
        2,
        "file_change",
        "completed",
        json!({"path": "tests/login.rs", "change": "modified", "diff": DIFF,
               "additions": 2, "deletions": 1}),
    );
    finish_turn(&mut h);
    snap("diff", &h, &SIZES);
}

fn request(h: &mut Harness, risk: &str, summary: Value) {
    let mut request = approval(SES, "apr_1", "Run a shell command in the workspace");
    request["risk_level"] = json!(risk);
    request["requesting_agent"] = json!("agt_main");
    request["request_payload_summary"] = summary;
    request["expires_at"] = json!("2026-12-01T10:01:30Z");
    h.emit("permission.requested", json!({"approval": request}));
    h.state.ui.notifications.toasts.clear();
}

#[test]
fn snapshot_permission_prompt_low_and_high_risk() {
    let mut h = open();
    user(&mut h, "Run the tests.");
    request(
        &mut h,
        "low",
        json!({"command": "cargo test login", "reason": "verify the fix",
               "offered_scopes": ["session"]}),
    );
    snap("approval_low", &h, &SIZES);

    let mut h = open();
    user(&mut h, "Clean the build directory.");
    request(
        &mut h,
        "high",
        json!({"command": "rm -rf target/ build/", "reason": "free disk space"}),
    );
    snap("approval_high", &h, &SIZES);
    // The focus starts on Reject for a dangerous request.
    let focused = styled_row(&h, 80, 24, "No, and tell craft");
    assert_snapshot!("approval_high_focus", focused);
}

#[test]
fn snapshot_errors() {
    let mut h = open();
    user(&mut h, "Deploy it.");
    emit_item(
        &mut h,
        "itm_e",
        2,
        "error",
        "failed",
        json!({"kind": "provider_error", "message": "The provider returned 529: overloaded."}),
    );
    let mut failed = turn(SES, "trn_1", 1, "failed");
    failed["error"] = json!({"kind": "provider_error",
        "message": "The turn stopped after 3 attempts.", "retryable": true});
    h.emit("turn.failed", json!({"turn": failed}));
    h.event(TuiEvent::Frame(Duration::from_secs(1)));
    snap("error", &h, &SIZES);
}

#[test]
fn snapshot_command_palette_and_slash_completion() {
    let mut h = open();
    finish_turn(&mut h);
    h.event(key(KeyCode::F(2)));
    snap("palette", &h, &SIZES);
    h.events(typed("sess"));
    snap("palette_search", &h, &SIZES);
    h.event(key(KeyCode::Esc));

    h.events(typed("/"));
    snap("slash_completion", &h, &SIZES);
    h.events(typed("mo"));
    assert_snapshot!("slash_completion_filtered_80x24", h.screen(80, 24));
}

#[test]
fn snapshot_status_line_at_every_width() {
    let mut h = open();
    tools(&mut h);
    h.state
        .ui
        .conversation
        .queue
        .push_back(crate::state::QueuedInput {
            key: "k".into(),
            text: "then update the changelog".into(),
            skills: Vec::new(),
            mark: 0,
            typed: None,
        });
    let mut rows = String::new();
    for (width, height) in [(160, 50), (120, 40), (80, 24), (60, 20), (40, 10)] {
        let screen = h.screen(width, height);
        rows.push_str(&format!("{width:>3}: {}\n", screen.lines().last().unwrap()));
    }
    assert_snapshot!("status_line", rows);
}

#[test]
fn snapshot_sessions_and_tasks_overlays() {
    let mut h = open();
    finish_turn(&mut h);
    h.state.app.sessions = vec![
        session(SES, "Fix the flaky login test", "completed"),
        session("ses_2", "Upgrade the web framework", "running"),
        session("ses_3", "Write release notes", "waiting_for_approval"),
    ];
    h.state.app.sessions_loaded = true;
    h.event(ctrl(KeyCode::Char('s')));
    snap("sessions", &h, &SIZES);
    h.event(key(KeyCode::Tab));
    assert_snapshot!("sessions_active_80x24", h.screen(80, 24));
    h.event(key(KeyCode::Esc));
    h.event(char_key('/'));
    h.events(typed("new"));
    h.event(key(KeyCode::Enter));
    snap("new_session", &h, &SIZES);
}

#[test]
fn snapshot_animation_frames() {
    // A running turn: the spinner advances one glyph per 80 ms.
    let mut h = open();
    let mut frames = String::new();
    for step in 0..4 {
        let screen = h.screen(80, 24);
        frames.push_str(&format!(
            "{:>4} ms: {}\n",
            step * 80,
            screen.lines().last().unwrap()
        ));
        h.event(TuiEvent::Frame(Duration::from_millis(80)));
    }
    assert_snapshot!("animation_spinner_frames", frames);

    // A running tool blinks its marker every 500 ms and counts seconds.
    let mut h = open();
    emit_item(
        &mut h,
        "itm_c",
        1,
        "tool_call",
        "in_progress",
        json!({"tool_call_id": "c1", "tool_name": "bash",
               "arguments": {"command": "cargo test"}}),
    );
    h.state.now += chrono::Duration::seconds(7);
    let mut blink = String::new();
    for _ in 0..3 {
        let at = h.state.ui.animation.elapsed.as_millis();
        blink.push_str(&format!("{at:>4} ms: {}\n", row_with(&h, "bash")));
        h.event(TuiEvent::Frame(Duration::from_millis(500)));
    }
    assert_snapshot!("animation_tool_blink", blink);

    // It completes: the mark is emphasised for 240 ms, then steady.
    emit_item(
        &mut h,
        "itm_c",
        1,
        "tool_call",
        "completed",
        json!({"tool_call_id": "c1", "tool_name": "bash",
               "arguments": {"command": "cargo test"}}),
    );
    let mut transition = String::new();
    for step in [0u64, 160, 160] {
        h.event(TuiEvent::Frame(Duration::from_millis(step)));
        transition.push_str(&styled_row(&h, 80, 24, "bash"));
        transition.push('\n');
    }
    assert_snapshot!("animation_tool_transition", transition);

    // Reduced motion: the same states without movement.
    let mut h = open();
    h.state.ui.animation.mode = AnimationMode::Reduced;
    emit_item(
        &mut h,
        "itm_c",
        1,
        "tool_call",
        "in_progress",
        json!({"tool_call_id": "c1", "tool_name": "bash",
               "arguments": {"command": "cargo test"}}),
    );
    let before = h.screen(80, 24);
    h.event(TuiEvent::Frame(Duration::from_millis(580)));
    assert_eq!(h.screen(80, 24), before, "reduced motion does not move");
    assert_snapshot!("animation_reduced_80x24", before);
}

fn row_with(h: &Harness, needle: &str) -> String {
    h.screen(80, 24)
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn snapshot_notifications() {
    let mut h = open();
    finish_turn(&mut h);
    let now = h.state.now;
    h.state
        .ui
        .notifications
        .push(NoticeLevel::Info, "Forked into \"Try another fix\"", now);
    snap("toast_info", &h, &SIZES);
    h.state.ui.notifications.push(
        NoticeLevel::Error,
        "message failed: the session is archived. Your text was kept; submit it again",
        now,
    );
    snap("toast_error", &h, &SIZES);
}

#[test]
fn animations_off_is_independent_of_the_frame_clock() {
    let mut h = open();
    h.state.ui.animation.mode = AnimationMode::Off;
    emit_item(
        &mut h,
        "itm_a",
        1,
        "assistant_message",
        "in_progress",
        json!({"text": ""}),
    );
    h.emit(
        "item.delta",
        json!({"item_id": "itm_a", "field": "text", "offset": 0, "delta": "Looking at it"}),
    );
    emit_item(
        &mut h,
        "itm_c",
        2,
        "tool_call",
        "in_progress",
        json!({"tool_call_id": "c1", "tool_name": "bash", "arguments": {}}),
    );
    let reference = h.screen(80, 24);
    for millis in [1u64, 79, 80, 500, 530, 3_000, 60_000] {
        h.event(TuiEvent::Frame(Duration::from_millis(millis)));
        assert_eq!(h.screen(80, 24), reference, "after {millis} ms");
    }
    assert_eq!(crate::animation::demand(&h.state), None);
}

#[test]
fn animation_frames_stay_within_the_budget() {
    // 120x40, a turn running with a tool: only a handful of cells change
    // per animation frame, and rendering them is cheap.
    let mut h = open();
    tools(&mut h);
    emit_item(
        &mut h,
        "itm_run",
        9,
        "tool_call",
        "in_progress",
        json!({"tool_call_id": "c9", "tool_name": "bash", "arguments": {"command": "sleep 60"}}),
    );
    const FRAMES: u32 = 300;
    let tick = h.state.ui.animation.specs.tick;
    let mut previous = render_buffer(&h.state, &h.registries, 120, 40);
    let started = std::time::Instant::now();
    let mut worst = 0usize;
    for _ in 0..FRAMES {
        h.event(TuiEvent::Frame(tick));
        let buffer = render_buffer(&h.state, &h.registries, 120, 40);
        let changed = previous.diff(&buffer).len();
        worst = worst.max(changed);
        previous = buffer;
    }
    let elapsed = started.elapsed();
    assert!(worst < 10, "{worst} cells changed in one animation frame");
    // 300 frames are 24 s of animation. The bound is generous (an
    // unoptimised build on a busy machine) and still far below real time:
    // it fails if an animation frame starts re-rendering the transcript.
    // `cargo bench` measures the real cost.
    assert!(elapsed < tick * FRAMES, "{FRAMES} frames took {elapsed:?}");
}

// ----- composer and transcript ergonomics (parity WP6) -----

const BIG: [(u16, u16); 2] = [(80, 24), (120, 40)];

#[test]
fn snapshot_collapsed_paste() {
    let mut h = open();
    finish_turn(&mut h);
    h.events(typed("Explain this log: "));
    let log = (1..=42)
        .map(|n| format!("2026-12-01 10:00:{n:02} INFO request {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    h.event(TuiEvent::Input(crate::events::InputEvent::Paste(log)));
    h.state.ui.notifications.toasts.clear();
    snap("paste_collapsed", &h, &BIG);
}

#[test]
fn snapshot_detailed_versus_compact_transcript() {
    let mut h = open();
    tools(&mut h);
    emit_item(
        &mut h,
        "itm_a",
        8,
        "assistant_message",
        "completed",
        json!({"text": "One lint is left in `tests/login.rs`.", "model": "craft-large"}),
    );
    finish_turn(&mut h);
    snap("transcript_compact", &h, &BIG);
    h.event(ctrl(KeyCode::Char('o')));
    snap("transcript_detailed", &h, &BIG);
}

#[test]
fn snapshot_truncated_tool_output() {
    let mut h = open();
    user(&mut h, "Show the build log.");
    emit_item(
        &mut h,
        "itm_c",
        2,
        "tool_call",
        "completed",
        json!({"tool_call_id": "c1", "tool_name": "bash", "arguments": {"command": "make"}}),
    );
    let output = (1..=120)
        .map(|n| format!("cc -c src/unit_{n}.c"))
        .collect::<Vec<_>>()
        .join("\n");
    emit_item(
        &mut h,
        "itm_o",
        3,
        "tool_result",
        "completed",
        json!({"tool_call_id": "c1", "output": output}),
    );
    finish_turn(&mut h);
    snap("output_truncated", &h, &BIG);
}

#[test]
fn snapshot_queued_messages_while_a_turn_runs() {
    let mut h = open();
    user(&mut h, "Refactor the session store.");
    h.events(typed("also update the docs"));
    h.event(key(KeyCode::Enter));
    h.events(typed("and run the tests"));
    h.event(key(KeyCode::Enter));
    h.state.ui.notifications.toasts.clear();
    snap("queued", &h, &BIG);
    // The queued rows, the `Queued` line and the placeholder at the sizes
    // of the composer-keys spec (differences 3 and 18).
    snap("queued", &h, &[(60, 20)]);
}

#[test]
fn snapshot_history_rule_label() {
    let mut h = open();
    finish_turn(&mut h);
    for text in ["cargo test login", "fix the flaky test", "/model"] {
        h.state.ui.conversation.composer.remember(text);
    }
    h.event(key(KeyCode::Up));
    h.event(key(KeyCode::Up));
    h.state.ui.notifications.toasts.clear();
    // `History n/m`, the oldest entry being 1 (composer-keys spec
    // difference 11; numbering unverified until probes H1 and H2).
    snap("history_rule", &h, &SIZES);
}

#[test]
fn snapshot_shortcuts_overlay() {
    let mut h = open();
    finish_turn(&mut h);
    h.event(char_key('?'));
    snap("shortcuts", &h, &BIG);
}

#[test]
fn snapshot_history_and_transcript_search() {
    let mut h = open();
    tools(&mut h);
    finish_turn(&mut h);
    h.state
        .ui
        .conversation
        .composer
        .remember("cargo test login");
    h.event(ctrl(KeyCode::Char('r')));
    h.events(typed("login"));
    assert_snapshot!("history_search_80x24", h.screen(80, 24));
    // Ctrl+C cancels the history search and restores the (empty) input; Esc
    // now keeps the match for editing (composer-keys spec difference 14).
    h.event(ctrl(KeyCode::Char('c')));
    h.event(ctrl(KeyCode::Char('f')));
    h.events(typed("case_2"));
    assert_snapshot!("transcript_search_80x24", h.screen(80, 24));
}
