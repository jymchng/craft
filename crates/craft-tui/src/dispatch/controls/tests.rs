//! Dispatcher tests of the session controls: `/model`, `/compact`,
//! `/context`, `/usage`, `/diff`, the context indicator and the debounced
//! `@` workspace completion. Headless, without a server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::Duration;
use crossterm::event::KeyCode;
use serde_json::{Value, json};

use craft_protocol::methods::InputReference;

use crate::actions::ModelChange;
use crate::app::Registries;
use crate::client::{ClientRequest, RequestId, ResponseData};
use crate::events::{ErrorClass, FailureKind, StreamEvent, TuiEvent, TuiFailure};
use crate::navigation::routes;
use crate::state::controls::FILE_DEBOUNCE_MS;
use crate::state::{Caps, ControlCaps};
use crate::testing::fixtures::{Harness, SES, TS, event, item, now, sid};
use crate::testing::{key, typed};

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn take(h: &mut Harness, what: impl Fn(&ClientRequest) -> bool) -> (RequestId, ClientRequest) {
    h.take_request(what).expect("the request was issued")
}

fn session_json(config: Value, revision: u64) -> Value {
    json!({
        "id": SES, "owner_id": "usr_owner", "title": "Fix the bug", "status": "created",
        "execution_mode": "foreground", "created_at": TS, "updated_at": TS,
        "last_event_sequence": 0, "configuration": config, "revision": revision
    })
}

fn models() -> ResponseData {
    ResponseData::Models {
        items: from(json!([
            {"id": "alpha", "provider_id": "anthropic", "name": "Alpha", "context_window": 200000,
             "capabilities": ["tools", "streaming"]},
            {"id": "beta", "provider_id": "anthropic", "name": "Beta", "context_window": 1000000,
             "capabilities": ["tools", "reasoning"]},
        ])),
        truncated: false,
    }
}

fn context(input: Option<u64>, window: Option<u64>) -> ResponseData {
    let mut value = json!({
        "session_id": SES, "compaction_strategy": "summarize", "summary_active": false,
        "compaction_threshold": 0.8, "provider_id": "anthropic", "model_id": "alpha",
        "model_source": "session"
    });
    if let Some(input) = input {
        value["last_input_tokens"] = json!(input);
    }
    if let Some(window) = window {
        value["context_window"] = json!(window);
    }
    ResponseData::Context(Box::new(from(value)))
}

fn rpc_failure(class: ErrorClass, kind: FailureKind, code: i64, details: Value) -> TuiFailure {
    TuiFailure::new(class, kind, "refused").with_rpc(code, Some(details))
}

/// A session event of `SES` inside `turn`.
fn emit_in_turn(h: &mut Harness, sequence: u64, event_type: &str, payload: Value, turn: &str) {
    let mut envelope = serde_json::to_value(event(SES, sequence, event_type, payload)).unwrap();
    envelope["turn_id"] = json!(turn);
    h.stream(
        &sid(SES),
        StreamEvent::Event(Box::new(serde_json::from_value(envelope).unwrap())),
    );
}

fn opened() -> Harness {
    let mut h = Harness::new();
    h.open_default();
    h
}

// ----- /model -----------------------------------------------------------------------------------

#[test]
fn model_picker_lists_models_and_sends_only_what_changed() {
    let mut h = opened();
    h.command("/model");
    assert_eq!(h.route(), routes::MODEL);
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::ListModels));
    h.respond(id, models());
    let screen = h.screen(100, 30);
    assert!(screen.contains("anthropic/alpha"), "{screen}");
    assert!(screen.contains("1.0M context"), "{screen}");
    assert!(
        screen.contains("tools reasoning"),
        "capability tags\n{screen}"
    );
    assert!(screen.contains("Applies from the next turn"), "{screen}");
    // Down to the reasoning model, raise the effort, set.
    h.event(key(KeyCode::Down));
    assert!(h.screen(100, 30).contains("< default >"));
    h.event(key(KeyCode::Right));
    h.event(key(KeyCode::Right));
    assert!(h.screen(100, 30).contains("< medium >"));
    h.event(key(KeyCode::Enter));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::SetModel { .. }));
    assert_eq!(
        request,
        ClientRequest::SetModel {
            session_id: sid(SES),
            provider: Some(Some("anthropic".into())),
            model: Some(Some("beta".into())),
            effort: Some(Some("medium".into())),
        }
    );
    let session = session_json(
        json!({"provider": "anthropic", "model": "beta", "reasoning_effort": "medium"}),
        3,
    );
    h.respond(
        id,
        ResponseData::ModelSet(Box::new(from(json!({"session": session})))),
    );
    assert_eq!(
        h.last_notice(),
        "Set model to anthropic/beta with medium effort; it applies from the next turn"
    );
    assert_eq!(h.route(), routes::CONVERSATION, "the picker closes");
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::SessionContext { .. }))
            .is_some(),
        "the context is asked for again"
    );
    assert!(h.screen(100, 30).contains("beta"), "status line model");
    // Reopened, the current model is marked and selected.
    h.command("/model");
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListModels))
            .is_none(),
        "the catalog is kept"
    );
    assert_eq!(h.state.ui.controls.model.selected, 1);
    let screen = h.screen(100, 30);
    assert!(screen.contains("✔ anthropic/beta"), "{screen}");
    // Esc keeps the model, as Claude Code says.
    h.event(key(KeyCode::Esc));
    assert_eq!(h.last_notice(), "Kept model as beta");
    assert_eq!(h.route(), routes::CONVERSATION);
}

#[test]
fn model_by_name_resolves_the_provider_and_reports_structured_errors() {
    let mut h = opened();
    h.command("/model");
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::ListModels));
    h.respond(id, models());
    h.event(key(KeyCode::Esc));
    h.command("/model alpha high");
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::SetModel { .. }));
    assert_eq!(
        request,
        ClientRequest::SetModel {
            session_id: sid(SES),
            provider: Some(Some("anthropic".into())),
            model: Some(Some("alpha".into())),
            effort: Some(Some("high".into())),
        }
    );
    h.fail(
        id,
        rpc_failure(
            ErrorClass::InvalidInput,
            FailureKind::Other,
            -32003,
            json!({"code": "reasoning_unsupported"}),
        ),
    );
    assert!(
        h.last_notice()
            .contains("Model not changed: this model does not support a reasoning effort"),
        "{}",
        h.last_notice()
    );
    h.command("/model nope");
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::SetModel { .. }));
    assert!(matches!(
        request,
        ClientRequest::SetModel { provider: None, model: Some(Some(ref m)), .. } if m == "nope"
    ));
    h.fail(
        id,
        rpc_failure(
            ErrorClass::InvalidInput,
            FailureKind::Other,
            -32003,
            json!({"code": "unknown_model"}),
        ),
    );
    assert!(
        h.last_notice()
            .starts_with("Model not changed: unknown model"),
        "{}",
        h.last_notice()
    );
    assert!(
        h.state.client.last_failure.is_none(),
        "not offered for retry"
    );
    h.command("/model default");
    let (_, request) = take(&mut h, |r| matches!(r, ClientRequest::SetModel { .. }));
    assert!(matches!(
        request,
        ClientRequest::SetModel {
            provider: Some(None),
            model: Some(None),
            effort: Some(None),
            ..
        }
    ));
    h.command("/model a b c");
    assert!(h.last_notice().contains("too many arguments"));
}

#[test]
fn model_change_parsing() {
    let h = opened();
    let change = crate::commands::controls::parse_model(&h.state, "openai/gpt-x low").unwrap();
    assert_eq!(
        change,
        ModelChange {
            provider: Some(Some("openai".into())),
            model: Some(Some("gpt-x".into())),
            effort: Some(Some("low".into())),
        }
    );
    assert!(crate::commands::controls::parse_model(&h.state, "x extreme").is_err());
    assert!(crate::commands::controls::parse_model(&h.state, "/x").is_err());
}

// ----- /compact ---------------------------------------------------------------------------------

#[test]
fn compact_sends_a_key_and_explains_a_busy_session() {
    let mut h = opened();
    h.command("/compact keep the API decisions");
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::Compact { .. }));
    let ClientRequest::Compact {
        key, instructions, ..
    } = request
    else {
        unreachable!()
    };
    assert!(key.starts_with("t-"), "an idempotency key: {key}");
    assert_eq!(instructions.as_deref(), Some("keep the API decisions"));
    h.fail(
        id,
        rpc_failure(
            ErrorClass::Application,
            FailureKind::Conflict,
            -32005,
            json!({}),
        ),
    );
    assert_eq!(
        h.last_notice(),
        "Cannot compact now: a turn is running or queued. Run /compact after the current turn"
    );
    h.command("/compact");
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::Compact { .. }));
    let ClientRequest::Compact {
        key: second,
        instructions,
        ..
    } = request
    else {
        unreachable!()
    };
    assert_ne!(second, key, "a new request gets a new key");
    assert_eq!(instructions, None);
    let result = json!({
        "session": session_json(json!({}), 1),
        "turn": {"id": "trn_9", "session_id": SES, "sequence": 1, "status": "queued", "created_at": TS},
    });
    h.respond(id, ResponseData::Compaction(Box::new(from(result))));
    assert_eq!(h.last_notice(), "Compacting conversation...");
    assert!(h.state.view().unwrap().active_turn().is_some());
}

#[test]
fn compaction_turn_input_and_outcome_render_as_system_lines() {
    let mut h = opened();
    let request = "Compaction requested (with instructions).\n<!--craft.context.compact_request/v1 {\"instructions\":\"keep the API\"} -->";
    let mut input = item(
        SES,
        "itm_c1",
        1,
        "status_update",
        "completed",
        json!({"message": request}),
    );
    input["turn_id"] = json!("trn_9");
    h.emit("item.created", json!({"item": input}));
    let summary = "Earlier conversation compacted (items 1-4).\n<!--craft.context.summary/v1 {\"covered_items\":4,\"summary\":\"s\",\"trigger\":\"manual\",\"tokens_before\":45200,\"tokens_after\":3100} -->";
    let mut output = item(
        SES,
        "itm_c2",
        2,
        "status_update",
        "completed",
        json!({"message": summary}),
    );
    output["turn_id"] = json!("trn_9");
    h.emit("item.created", json!({"item": output}));
    emit_in_turn(
        &mut h,
        3,
        "context.compacted",
        json!({"item_id": "itm_c2", "trigger": "manual", "tokens_before": 45200, "tokens_after": 3100}),
        "trn_9",
    );
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("✻ Compaction requested: keep the API"),
        "{screen}"
    );
    assert!(
        screen.contains("✻ Conversation compacted · 45.2k → 3.1k tokens · 4 items summarised"),
        "{screen}"
    );
    assert!(
        !screen.contains("<!--") && !screen.contains("craft.context"),
        "{screen}"
    );
    assert!(
        !screen.contains("❯ Compaction"),
        "not a user message\n{screen}"
    );
    let notes = &h.state.view().unwrap().compactions;
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].tokens_before, Some(45_200));
    // A compaction that found nothing to do says why under its request.
    let mut again = item(
        SES,
        "itm_c3",
        4,
        "status_update",
        "completed",
        json!({"message": "Compaction requested.\n<!--craft.context.compact_request/v1 {} -->"}),
    );
    again["turn_id"] = json!("trn_10");
    emit_in_turn(&mut h, 5, "item.created", json!({"item": again}), "trn_10");
    emit_in_turn(
        &mut h,
        6,
        "context.compaction_skipped",
        json!({"reason": "nothing_to_compact", "message": "the conversation is too short to compact"}),
        "trn_10",
    );
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("Compaction skipped: the conversation is too short to compact"),
        "{screen}"
    );
}

#[test]
fn typed_compaction_items_and_a_durable_skip_render_as_system_lines() {
    let mut h = opened();
    let mut input = item(
        SES,
        "itm_t1",
        1,
        "compaction_request",
        "completed",
        json!({"instructions": "keep the API"}),
    );
    input["turn_id"] = json!("trn_7");
    h.emit("item.created", json!({"item": input}));
    let mut output = item(
        SES,
        "itm_t2",
        2,
        "compaction_summary",
        "completed",
        json!({"summary": "s", "covers_from": 1, "covers_through": 4, "covered_items": 4,
               "trigger": "manual", "tokens_before": 45200, "tokens_after": 3100}),
    );
    output["turn_id"] = json!("trn_7");
    h.emit("item.created", json!({"item": output}));
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("✻ Compaction requested: keep the API"),
        "{screen}"
    );
    assert!(
        screen.contains("✻ Conversation compacted · 45.2k → 3.1k tokens · 4 items summarised"),
        "{screen}"
    );
    assert!(
        !screen.contains("compaction request"),
        "no raw fallback\n{screen}"
    );

    // A skipped compaction read back from the store (no event seen): the
    // durable record says why, once, even when the live event also arrives.
    let mut again = item(
        SES,
        "itm_t3",
        3,
        "compaction_request",
        "completed",
        json!({}),
    );
    again["turn_id"] = json!("trn_8");
    h.emit("item.created", json!({"item": again}));
    let mut skip = item(
        SES,
        "itm_t4",
        4,
        "status_update",
        "completed",
        json!({"message": "Compaction skipped: the conversation is too short to compact.",
               "phase": "compaction_skipped"}),
    );
    skip["turn_id"] = json!("trn_8");
    h.emit("item.created", json!({"item": skip}));
    emit_in_turn(
        &mut h,
        5,
        "context.compaction_skipped",
        json!({"reason": "nothing_to_compact", "message": "the conversation is too short to compact",
               "item_id": "itm_t4"}),
        "trn_8",
    );
    let screen = h.screen(100, 30);
    assert_eq!(
        screen
            .matches("Compaction skipped: the conversation is too short to compact")
            .count(),
        1,
        "{screen}"
    );
}

// ----- context and usage ------------------------------------------------------------------------

#[test]
fn context_indicator_refreshes_and_shows_only_above_half_the_window() {
    let mut h = opened();
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::SessionContext { .. })
    });
    h.respond(id, context(Some(40_000), Some(100_000)));
    assert!(!h.screen(120, 20).contains("context left"));
    h.emit(
        "turn.completed",
        json!({"turn": {"id": "trn_1", "session_id": SES, "sequence": 1, "status": "completed", "created_at": TS}}),
    );
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::SessionContext { .. })
    });
    h.respond(id, context(Some(62_000), Some(100_000)));
    assert!(h.screen(120, 20).contains("38% context left"));
    h.emit(
        "session.updated",
        json!({"session": session_json(json!({}), 2)}),
    );
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::SessionContext { .. })
    });
    // Unknown window: hidden, never estimated.
    h.respond(id, context(Some(90_000), None));
    assert!(!h.screen(120, 20).contains("context left"));
    emit_in_turn(
        &mut h,
        3,
        "context.compacted",
        json!({"tokens_before": 1, "tokens_after": 1}),
        "trn_1",
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::SessionContext { .. }))
            .is_some(),
        "context.compacted refreshes too"
    );
    // At the compaction threshold it warns.
    assert_eq!(
        crate::layouts::status::context_left(&{
            let mut h2 = opened();
            let (id, _) = take(&mut h2, |r| {
                matches!(r, ClientRequest::SessionContext { .. })
            });
            h2.respond(id, context(Some(85_000), Some(100_000)));
            h2.state
        }),
        Some((15, true))
    );
}

#[test]
fn context_and_usage_overlay_shows_measured_values() {
    let mut h = opened();
    h.command("/context");
    assert_eq!(h.route(), routes::USAGE);
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::SessionContext { .. })
    });
    h.respond(id, context(Some(50_000), Some(200_000)));
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("anthropic/alpha (set for this session)"),
        "{screen}"
    );
    assert!(
        screen.contains("50.0k input tokens, 25% of the window"),
        "{screen}"
    );
    assert!(
        screen.contains("automatic at 80% of the input budget"),
        "{screen}"
    );
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::SessionUsage { .. }));
    let usage = json!({
        "session_id": SES, "tokens": {"input_tokens": 12000, "output_tokens": 3400, "cached_tokens": 6000},
        "cost_micros": 123400, "requests": 7,
        "by_model": [{"provider_id": "anthropic", "model_id": "alpha",
            "tokens": {"input_tokens": 12000, "output_tokens": 3400}, "cost_micros": 123400, "requests": 7}]
    });
    h.respond(id, ResponseData::Usage(Box::new(from(usage))));
    h.event(key(KeyCode::Tab));
    let screen = h.screen(100, 30);
    assert!(screen.contains("cost             $0.1234"), "{screen}");
    assert!(
        screen.contains("12.0k in / 3.4k out (6.0k cached, 50% of input)"),
        "{screen}"
    );
    assert!(screen.contains("anthropic/alpha  7 request(s)"), "{screen}");
    h.event(key(KeyCode::Esc));
    h.command("/cost");
    assert_eq!(h.route(), routes::USAGE);
    assert!(h.screen(100, 30).contains("Usage of this session"));
}

// ----- /diff ------------------------------------------------------------------------------------

fn git_status() -> ResponseData {
    ResponseData::GitStatus(Box::new(from(json!({
        "branch": "main", "ahead": 1, "clean": false,
        "files": [
            {"path": "src/lib.rs", "change": "modified", "unstaged": true},
            {"path": "big.txt", "change": "modified", "unstaged": true},
            {"path": "notes.txt", "change": "untracked"},
        ]
    }))))
}

fn git_diff() -> ResponseData {
    ResponseData::Diff(Box::new(from(json!({
        "base": "abc123", "additions": 3, "deletions": 1, "truncated": true,
        "files": [
            {"path": "big.txt", "change": "modified", "additions": 900, "deletions": 0, "truncated": true},
            {"path": "notes.txt", "change": "untracked", "additions": 1, "deletions": 0,
             "diff": "@@ -0,0 +1 @@\n+hello\n"},
            {"path": "src/lib.rs", "change": "modified", "additions": 2, "deletions": 1,
             "diff": "@@ -1,2 +1,3 @@\n fn a() {}\n-fn b() {}\n+fn b() -> u8 { 1 }\n+fn c() {}\n"},
        ]
    }))))
}

#[test]
fn diff_overlay_lists_files_and_opens_numbered_diffs() {
    let mut h = opened();
    h.command("/diff");
    assert_eq!(h.route(), routes::DIFF);
    let (status, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::WorkspaceStatus { .. })
    });
    let (diff, request) = take(&mut h, |r| matches!(r, ClientRequest::WorkspaceDiff { .. }));
    assert!(matches!(request, ClientRequest::WorkspaceDiff { ref paths, .. } if paths.is_empty()));
    h.respond(status, git_status());
    h.respond(diff, git_diff());
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("main ↑1 · 3 files changed · +3 -1"),
        "{screen}"
    );
    assert!(screen.contains("M  src/lib.rs  +2 -1"), "{screen}");
    assert!(screen.contains("?  notes.txt  untracked  +1"), "{screen}");
    // Open the first file.
    h.event(key(KeyCode::Enter));
    let screen = h.screen(100, 30);
    assert!(screen.contains("+ fn b() -> u8 { 1 }"), "{screen}");
    assert!(screen.contains("− fn b() {}"), "{screen}");
    // ← back to the list, down to the file the budget left out: fetched alone.
    h.event(key(KeyCode::Left));
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Right));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::WorkspaceDiff { .. }));
    assert!(
        matches!(request, ClientRequest::WorkspaceDiff { ref paths, .. } if paths == &["big.txt"])
    );
    h.respond(
        id,
        ResponseData::Diff(Box::new(from(json!({
            "base": "abc123", "additions": 900, "deletions": 0,
            "files": [{"path": "big.txt", "change": "modified", "additions": 900, "deletions": 0,
                       "diff": "@@ -1 +1,2 @@\n x\n+y\n", "truncated": true}]
        })))),
    );
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("diff truncated at the daemon's size cap"),
        "{screen}"
    );
    h.event(key(KeyCode::Esc));
    assert_eq!(h.route(), routes::DIFF, "Esc leaves the file first");
    h.event(key(KeyCode::Esc));
    assert_eq!(h.route(), routes::CONVERSATION);
}

#[test]
fn diff_of_a_non_git_workspace_shows_the_reason() {
    let mut h = opened();
    h.command("/diff");
    let (status, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::WorkspaceStatus { .. })
    });
    let failure = rpc_failure(
        ErrorClass::Application,
        FailureKind::Unsupported,
        -32009,
        json!({"reason": "the workspace is not a git repository"}),
    );
    h.fail(status, failure);
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("No diff: the workspace is not a git repository"),
        "{screen}"
    );
    assert!(!screen.contains("not available on this server"), "{screen}");
}

// ----- capability gating ------------------------------------------------------------------------

#[test]
fn commands_are_offered_only_when_the_server_lists_their_methods() {
    let caps = Caps {
        controls: ControlCaps::default(),
        ..Caps::all()
    };
    let mut h = Harness::with_registries(Registries::builtin(), caps);
    h.open_default();
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::SessionContext { .. }))
            .is_none()
    );
    for (line, method) in [
        ("/model", "session.set_model"),
        ("/compact", "session.compact"),
        ("/context", "session.context"),
        ("/usage", "session.usage"),
        ("/diff", "workspace.status"),
    ] {
        h.command(line);
        assert!(
            h.last_notice()
                .contains(&format!("`{method}` is not available on this server")),
            "{line}: {}",
            h.last_notice()
        );
        assert_eq!(h.route(), routes::CONVERSATION);
    }
    // Typing `/mo` still lists the command, dimmed with the reason.
    h.events(typed("/mod"));
    assert!(
        h.screen(120, 30)
            .contains("unavailable: `session.set_model`")
    );
}

// ----- @ workspace completion -------------------------------------------------------------------

fn files(entries: &[(&str, &str)], next: Option<&str>) -> ResponseData {
    let items: Vec<Value> = entries
        .iter()
        .map(|(path, kind)| json!({"path": path, "kind": kind}))
        .collect();
    ResponseData::Files(Box::new(from(json!({
        "items": items, "next_cursor": next, "source": "git"
    }))))
}

fn list_requests(h: &Harness) -> Vec<(RequestId, ClientRequest)> {
    h.requests()
        .into_iter()
        .filter(|(_, r)| matches!(r, ClientRequest::ListFiles { .. }))
        .collect()
}

#[test]
fn at_completion_lists_workspace_files_after_a_debounce() {
    let mut h = opened();
    h.events(typed("look at @src/ma"));
    assert!(list_requests(&h).is_empty(), "debounced");
    assert!(h.screen(100, 30).contains("loading workspace files..."));
    // The clock is the state clock: it only moves with timer events.
    h.event(TuiEvent::Timer(
        now() + Duration::milliseconds(FILE_DEBOUNCE_MS - 50),
    ));
    assert!(list_requests(&h).is_empty(), "not yet");
    h.events(typed("i"));
    h.event(TuiEvent::Timer(
        now() + Duration::milliseconds(FILE_DEBOUNCE_MS + 1),
    ));
    let requests = list_requests(&h);
    assert_eq!(requests.len(), 1, "one request for the directory");
    let (id, request) = requests[0].clone();
    assert_eq!(
        request,
        ClientRequest::ListFiles {
            session_id: sid(SES),
            prefix: "src/".into(),
            cursor: None,
        }
    );
    h.take_request(|r| matches!(r, ClientRequest::ListFiles { .. }));
    h.respond(
        id,
        files(
            &[
                ("src/lib.rs", "file"),
                ("src/main.rs", "file"),
                ("src/maid", "directory"),
                ("src/maid/x.rs", "file"),
            ],
            None,
        ),
    );
    let screen = h.screen(100, 30);
    assert!(screen.contains("src/main.rs"), "{screen}");
    assert!(screen.contains("src/maid/"), "{screen}");
    assert!(!screen.contains("  src/lib.rs"), "filtered\n{screen}");
    assert!(
        screen.contains("workspace files (.gitignore applies)"),
        "{screen}"
    );
    // Typing more in the same directory asks nothing new.
    h.event(TuiEvent::Timer(now() + Duration::seconds(1)));
    assert!(list_requests(&h).is_empty());
    h.events(typed("n"));
    h.event(key(KeyCode::Tab));
    assert_eq!(h.composer(), "look at @src/main.rs ");
    // Submitting sends the text as typed plus the listed mention as a
    // `file_reference` input the daemon expands into the model context.
    h.event(key(KeyCode::Enter));
    let sent = h.requests().into_iter().find_map(|(_, r)| match r {
        ClientRequest::StartTurn {
            text, references, ..
        } => Some((text, references)),
        _ => None,
    });
    let (text, references) = sent.expect("turn.start sent");
    assert_eq!(text, "look at @src/main.rs ");
    assert_eq!(
        references,
        vec![InputReference::FileReference {
            path: "src/main.rs".into(),
            range: None,
        }]
    );
}

#[test]
fn unlisted_mentions_stay_plain_text() {
    let mut h = opened();
    h.events(typed("what about @nowhere.rs and email@example.invalid"));
    h.event(key(KeyCode::Enter));
    let sent = h.requests().into_iter().find_map(|(_, r)| match r {
        ClientRequest::StartTurn {
            text, references, ..
        } => Some((text, references)),
        _ => None,
    });
    let (text, references) = sent.expect("turn.start sent");
    assert!(text.contains("@nowhere.rs"), "{text}");
    assert!(references.is_empty(), "{references:?}");
}

#[test]
fn at_completion_follows_pages_while_too_few_match_and_falls_back_on_errors() {
    let mut h = opened();
    h.events(typed("@zz"));
    h.event(TuiEvent::Timer(now() + Duration::seconds(1)));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::ListFiles { .. }));
    assert!(matches!(request, ClientRequest::ListFiles { ref prefix, .. } if prefix.is_empty()));
    h.respond(id, files(&[("a.rs", "file")], Some("c1")));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::ListFiles { .. }));
    assert!(
        matches!(request, ClientRequest::ListFiles { ref cursor, .. } if cursor.as_deref() == Some("c1")),
        "the next page is followed at once"
    );
    h.respond(id, files(&[("zz/top.rs", "file")], None));
    assert!(h.screen(100, 30).contains("zz/top.rs"));
    // A workspace that cannot be listed falls back to seen paths.
    let mut h = opened();
    h.events(typed("@x"));
    h.event(TuiEvent::Timer(now() + Duration::seconds(1)));
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::ListFiles { .. }));
    h.fail(
        id,
        rpc_failure(
            ErrorClass::Application,
            FailureKind::Unsupported,
            -32009,
            json!({"reason": "no executor"}),
        ),
    );
    assert!(
        h.screen(100, 30)
            .contains("paths seen in this session only")
    );
    h.event(TuiEvent::Timer(now() + Duration::seconds(5)));
    assert!(list_requests(&h).is_empty(), "no retry storm");
}
