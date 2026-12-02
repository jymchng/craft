//! End to end: session controls through a real daemon (SQLite, supervisor,
//! worker, agent loop, router, OpenAI-compatible adapter) against a scripted
//! provider server, driven only through the public protocol.
//!
//! * `session.set_model` changes the model of the **next** turn's request;
//!   an unknown model is a structured error;
//! * `session.compact` runs a compaction turn: a summary item and a
//!   `context.compacted` event, history intact, the next request uses the
//!   summary;
//! * `session.context`, `session.usage`, `model.list`, `provider.list` report
//!   real numbers;
//! * `workspace.list_files` respects `.gitignore` and the executor's
//!   sensitive-path policy, `workspace.diff` shows an uncommitted change.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_client::Client;
use craft_protocol::events::EventEnvelope;
use craft_protocol::ids::SessionId;
use craft_protocol::methods::Request;
use serde_json::{Value, json};
use support::{
    connect, events_until, git_repo, mock, params, scenario, start, start_turn, stop, subscribe,
    wait_for_status,
};

const LARGE: &str = "mock-large";

async fn call(client: &Client, request: Request) -> Value {
    let method = request.method();
    let response = client
        .call(request)
        .await
        .unwrap_or_else(|e| panic!("`{method}` failed: {e}"));
    response.to_value().unwrap()
}

async fn call_err(client: &Client, request: Request) -> craft_protocol::jsonrpc::RpcError {
    let method = request.method();
    let err = client
        .call(request)
        .await
        .err()
        .unwrap_or_else(|| panic!("`{method}` should fail"));
    err.rpc_error()
        .cloned()
        .unwrap_or_else(|| panic!("`{method}`: not an RPC error: {err}"))
}

fn details(err: &craft_protocol::jsonrpc::RpcError) -> Value {
    err.data
        .as_ref()
        .and_then(|d| d.get("details"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn has_type(events: &[EventEnvelope], ty: &str) -> bool {
    events.iter().any(|e| e.event_type == ty)
}

async fn turn_and_wait(client: &Client, session: &SessionId, text: &str) {
    start_turn(client, session, text).await;
    wait_for_status(client, session, "completed").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_the_model_changes_the_next_request_and_reports_usage() {
    let provider = mock()
        .models([support::MODEL, LARGE])
        .stream_text("first answer")
        .stream_text("second answer")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "# demo\n")]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "model").await;
    let sid = s.session_id.clone();

    // Catalog: the provider and both models it lists.
    let providers = call(&client, Request::ProviderList(Default::default())).await;
    assert_eq!(providers["items"][0]["id"], "mock");
    assert_eq!(providers["items"][0]["configured"], true);
    let models = call(&client, Request::ModelList(params(json!({})))).await;
    let ids: Vec<&str> = models["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [LARGE, support::MODEL]);
    assert!(models["items"][0]["context_window"].as_u64().unwrap() > 0);

    // First turn on the default model.
    turn_and_wait(&client, &sid, "hello").await;
    let ctx = call(
        &client,
        Request::SessionContext(params(json!({"session_id": sid}))),
    )
    .await;
    assert_eq!(ctx["model_id"], support::MODEL);
    assert_eq!(ctx["model_source"], "last_request");
    assert!(ctx["context_window"].as_u64().unwrap() > 0, "{ctx:#}");
    assert!(ctx["last_input_tokens"].as_u64().is_some(), "{ctx:#}");
    assert_eq!(ctx["summary_active"], false);

    // Unknown model: structured error, nothing stored.
    let err = call_err(
        &client,
        Request::SessionSetModel(params(json!({"session_id": sid, "model": "no-such-model"}))),
    )
    .await;
    assert_eq!(err.code.as_i64(), -32003, "{err:?}");
    assert_eq!(details(&err)["code"], "unknown_model", "{err:?}");

    // Switch, then the next turn's request uses the new model.
    let changed = call(
        &client,
        Request::SessionSetModel(params(json!({"session_id": sid, "model": LARGE}))),
    )
    .await;
    assert_eq!(changed["session"]["configuration"]["model"], LARGE);
    assert_eq!(changed["model"]["id"], LARGE);
    turn_and_wait(&client, &sid, "again").await;
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 2);
    assert_eq!(chats[0]["model"], json!(support::MODEL));
    assert_eq!(chats[1]["model"], json!(LARGE));

    // Usage: both requests recorded, per model.
    let usage = call(
        &client,
        Request::SessionUsage(params(json!({"session_id": sid}))),
    )
    .await;
    assert_eq!(usage["requests"], 2, "{usage:#}");
    let per_model: Vec<&str> = usage["by_model"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["model_id"].as_str().unwrap())
        .collect();
    assert_eq!(per_model, [LARGE, support::MODEL]);

    let ctx = call(
        &client,
        Request::SessionContext(params(json!({"session_id": sid}))),
    )
    .await;
    assert_eq!(ctx["model_id"], LARGE);
    assert_eq!(ctx["model_source"], "session");
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_compaction_summarizes_keeps_history_and_feeds_the_next_turn() {
    // Long answers, so that the summary is smaller than what it covers.
    let long = |topic: &str| format!("Answer about the {topic}. {}", "detail ".repeat(120));
    let provider = mock()
        .stream_text(long("lexer"))
        .stream_text(long("parser"))
        .stream_text(long("tests"))
        // The compaction turn's summarization call (non-streaming).
        .respond_with_text("SUMMARY: lexer and parser discussed, tests pending.")
        .stream_text("Continuing after the summary.")
        .stream_text("One more answer.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "# demo\n")]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "compact").await;
    let sid = s.session_id.clone();
    let mut sub = subscribe(&client, &sid, 0).await;
    for text in ["Talk about the lexer.", "Now the parser.", "And the tests."] {
        start_turn(&client, &sid, text).await;
        events_until(&mut sub, "turn.completed").await;
        wait_for_status(&client, &sid, "completed").await;
    }
    let before = support::transcript(&client, &sid).await;

    let compact = call(
        &client,
        Request::SessionCompact(params(
            json!({"session_id": sid, "instructions": "Keep what was said about the parser."}),
        )),
    )
    .await;
    assert_eq!(compact["turn"]["status"], "queued");
    let events = events_until(&mut sub, "turn.completed").await;
    assert!(has_type(&events, "context.compacted"), "{events:?}");
    let compacted = events
        .iter()
        .find(|e| e.event_type == "context.compacted")
        .unwrap();
    let body = serde_json::to_value(&compacted.payload).unwrap();
    assert_eq!(body["trigger"], "manual", "{body:#}");
    let (tb, ta) = (
        body["tokens_before"].as_u64().unwrap(),
        body["tokens_after"].as_u64().unwrap(),
    );
    assert!(ta < tb, "{body:#}");
    wait_for_status(&client, &sid, "completed").await;

    // The summarizer received the transcript and the user's focus.
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 4, "three turns plus one summarization");
    let summary_prompt = serde_json::to_string(&chats[3]).unwrap();
    assert!(summary_prompt.contains("<transcript>"));
    assert!(summary_prompt.contains("Keep what was said about the parser."));

    // History is intact: every earlier entry is still there, unchanged.
    let after = support::transcript(&client, &sid).await;
    assert!(after.len() > before.len());
    for (i, entry) in before.iter().enumerate() {
        assert_eq!(&after[i], entry, "entry {i} changed");
    }

    // The context report sees the summary.
    let ctx = call(
        &client,
        Request::SessionContext(params(json!({"session_id": sid}))),
    )
    .await;
    assert_eq!(ctx["summary_active"], true, "{ctx:#}");
    assert_eq!(ctx["last_compaction"]["trigger"], "manual");
    assert_eq!(ctx["last_compaction"]["tokens_after"], ta);

    // The next turn's request carries the summary instead of the old turns.
    start_turn(&client, &sid, "What is next?").await;
    events_until(&mut sub, "turn.completed").await;
    let chats = support::chat_requests(&provider);
    let next = serde_json::to_string(&chats[4]).unwrap();
    assert!(
        next.contains("SUMMARY: lexer and parser discussed"),
        "{next}"
    );
    assert!(
        next.contains("Talk about the lexer."),
        "first message kept: {next}"
    );
    assert!(!next.contains("Answer about the lexer."), "covered: {next}");
    assert!(next.contains("What is next?"));

    // A compaction while a turn is queued/active is refused.
    start_turn(&client, &sid, "One more.").await;
    let err = call_err(
        &client,
        Request::SessionCompact(params(json!({"session_id": sid}))),
    )
    .await;
    assert_eq!(err.code.as_i64(), -32005, "{err:?}");
    wait_for_status(&client, &sid, "completed").await;
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_views_respect_gitignore_policy_and_show_changes() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[
        ("README.md", "# demo\n"),
        (".gitignore", "*.log\nbuild/\n"),
        ("src/main.rs", "fn main() {}\n"),
        (".env", "TOKEN=not-a-real-value\n"),
    ]);
    std::fs::write(repo.path().join("debug.log"), "ignored\n").unwrap();
    std::fs::create_dir_all(repo.path().join("build")).unwrap();
    std::fs::write(repo.path().join("build/out.bin"), "ignored\n").unwrap();
    std::fs::write(repo.path().join("notes.txt"), "untracked\n").unwrap();
    std::fs::write(repo.path().join("README.md"), "# demo\nmore\n").unwrap();
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "files").await;
    let sid = s.session_id.clone();

    let files = call(
        &client,
        Request::WorkspaceListFiles(params(json!({"session_id": sid}))),
    )
    .await;
    assert_eq!(files["source"], "git");
    let paths: Vec<&str> = files["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    for expected in [".gitignore", "README.md", "notes.txt", "src/main.rs"] {
        assert!(paths.contains(&expected), "{expected} missing: {paths:?}");
    }
    for hidden in ["debug.log", "build/out.bin", ".env"] {
        assert!(!paths.contains(&hidden), "{hidden} listed: {paths:?}");
    }
    let src = call(
        &client,
        Request::WorkspaceListFiles(params(
            json!({"session_id": sid, "prefix": "src/", "include_directories": true}),
        )),
    )
    .await;
    assert_eq!(src["items"][0]["path"], "src/main.rs");

    let status = call(
        &client,
        Request::WorkspaceStatus(params(json!({"session_id": sid}))),
    )
    .await;
    assert_eq!(status["branch"], "main");
    assert_eq!(status["clean"], false);

    let diff = call(
        &client,
        Request::WorkspaceDiff(params(json!({"session_id": sid}))),
    )
    .await;
    let readme = diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "README.md")
        .unwrap_or_else(|| panic!("README.md not in {diff:#}"));
    assert_eq!(readme["change"], "modified");
    assert_eq!(readme["additions"], 1);
    assert!(readme["diff"].as_str().unwrap().contains("+more"));
    assert!(
        diff["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "notes.txt" && f["change"] == "untracked")
    );
    assert!(
        !serde_json::to_string(&diff)
            .unwrap()
            .contains("not-a-real-value"),
        "sensitive content leaked"
    );
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compaction_items_are_typed_and_a_skip_survives_a_snapshot_reopen() {
    let provider = mock().stream_text("hi there").build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "# demo\n")]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "skip").await;
    let sid = s.session_id.clone();
    let mut sub = subscribe(&client, &sid, 0).await;
    start_turn(&client, &sid, "hello").await;
    events_until(&mut sub, "turn.completed").await;
    wait_for_status(&client, &sid, "completed").await;

    // Too short to compact: the turn completes with a durable skip record.
    call(
        &client,
        Request::SessionCompact(params(json!({"session_id": sid, "instructions": "x"}))),
    )
    .await;
    let events = events_until(&mut sub, "turn.completed").await;
    assert!(
        has_type(&events, "context.compaction_skipped"),
        "{events:?}"
    );
    wait_for_status(&client, &sid, "completed").await;
    drop(sub);

    // A fresh client opening the session sees both records as typed items.
    let other = connect(daemon.socket_path()).await;
    let snapshot = call(
        &other,
        Request::EventSnapshot(params(json!({"session_id": sid}))),
    )
    .await;
    let items = snapshot["snapshot"]["items"].as_array().unwrap();
    let request = items
        .iter()
        .find(|i| i["kind"] == "compaction_request")
        .unwrap_or_else(|| panic!("no compaction_request in {items:#?}"));
    assert_eq!(request["payload"]["instructions"], "x");
    let skip = items
        .iter()
        .find(|i| i["kind"] == "status_update" && i["payload"]["phase"] == "compaction_skipped")
        .unwrap_or_else(|| panic!("no durable skip record in {items:#?}"));
    assert_eq!(skip["turn_id"], request["turn_id"]);
    assert!(
        skip["payload"]["message"]
            .as_str()
            .unwrap()
            .contains("too short"),
        "{skip:#}"
    );
    // No marker text is written any more.
    assert!(
        !snapshot.to_string().contains("craft.context."),
        "{snapshot:#}"
    );
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn file_references_reach_the_model_and_context_accounting_is_reported() {
    let provider = mock()
        .stream_text("I read the files.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let lines: String = (1..=30)
        .map(|n| format!("line {n} of the lexer\n"))
        .collect();
    let repo = git_repo(&[
        ("README.md", "# demo\n"),
        ("src/lexer.rs", &lines),
        ("src/parser.rs", "fn parse() {}\n"),
        (".env", "TOKEN=not-a-real-value\n"),
    ]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "refs").await;
    let sid = s.session_id.clone();

    // Refused before anything is written: sensitive, traversal, missing.
    for (path, reason) in [
        (".env", "refused"),
        ("../outside.txt", ""),
        ("src/missing.rs", "not_found"),
    ] {
        let err = call_err(
            &client,
            Request::TurnStart(params(json!({
                "session_id": sid,
                "input": {
                    "text": format!("look at @{path}"),
                    "references": [{"kind": "file_reference", "path": path}],
                },
            }))),
        )
        .await;
        assert_eq!(err.code.as_i64(), -32003, "{path}: {err:?}");
        if !reason.is_empty() {
            assert_eq!(details(&err)["reason"], reason, "{path}: {err:?}");
        }
        assert!(
            !format!("{err:?}").contains("not-a-real-value"),
            "sensitive content leaked"
        );
    }

    let started = call(
        &client,
        Request::TurnStart(params(json!({
            "session_id": sid,
            "input": {
                "text": "Explain @src/lexer.rs#L2-3 and @src",
                "references": [
                    {"kind": "file_reference", "path": "src/lexer.rs",
                     "range": {"start_line": 2, "end_line": 3}},
                    {"kind": "file_reference", "path": "src"},
                ],
            },
        }))),
    )
    .await;
    // The user item records the references (without their content).
    let refs = &started["input_item"]["payload"]["file_references"];
    assert_eq!(refs[0]["path"], "src/lexer.rs", "{started:#}");
    assert_eq!(refs[0]["kind"], "file");
    assert_eq!(refs[0]["first_line"], 2);
    assert_eq!(refs[0]["last_line"], 3);
    assert_eq!(refs[0]["total"], 30);
    assert_eq!(refs[1]["kind"], "directory");
    assert!(
        !started.to_string().contains("line 2 of the lexer"),
        "content is not on the wire"
    );
    wait_for_status(&client, &sid, "completed").await;

    // The model request carries the file content and the listing.
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 1);
    let body = serde_json::to_string(&chats[0]).unwrap();
    assert!(body.contains("line 2 of the lexer"), "{body}");
    assert!(body.contains("line 3 of the lexer"), "{body}");
    assert!(
        !body.contains("line 4 of the lexer"),
        "range honoured: {body}"
    );
    assert!(body.contains("lines 2-3 of 30"), "{body}");
    assert!(body.contains("parser.rs"), "directory listing: {body}");
    assert!(!body.contains("not-a-real-value"));

    // `session.context`: the threshold in tokens and a breakdown that sums
    // to the window, every number labelled as an estimate.
    let ctx = call(
        &client,
        Request::SessionContext(params(json!({"session_id": sid}))),
    )
    .await;
    let threshold = ctx["auto_compact_at_tokens"].as_u64().expect("threshold");
    let window = ctx["breakdown"]["context_window"].as_u64().unwrap();
    assert!(threshold > 0 && threshold < window, "{ctx:#}");
    assert_eq!(ctx["breakdown"]["estimated"], true);
    let categories = ctx["breakdown"]["categories"].as_array().unwrap();
    let names: Vec<&str> = categories
        .iter()
        .map(|c| c["category"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "system", "tools", "skills", "memory", "messages", "summary", "reserved", "free"
        ]
    );
    let sum: u64 = categories
        .iter()
        .map(|c| c["tokens"].as_u64().unwrap())
        .sum();
    assert_eq!(sum, window, "{ctx:#}");
    assert!(categories[4]["tokens"].as_u64().unwrap() > 0, "messages");

    // No price table is configured: the cost is unknown, not zero.
    let usage = call(
        &client,
        Request::SessionUsage(params(json!({"session_id": sid}))),
    )
    .await;
    assert_eq!(usage["priced"], false, "{usage:#}");
    assert_eq!(usage["unpriced_requests"], 1, "{usage:#}");
    assert!(usage.get("price_source").is_none(), "{usage:#}");
    assert_eq!(usage["by_model"][0]["priced"], false);

    // A case-insensitive glob finds `README.md` from `readme`.
    let found = call(
        &client,
        Request::WorkspaceListFiles(params(
            json!({"session_id": sid, "glob": "*readme*", "case_insensitive": true}),
        )),
    )
    .await;
    assert_eq!(found["items"][0]["path"], "README.md", "{found:#}");
    let strict = call(
        &client,
        Request::WorkspaceListFiles(params(json!({"session_id": sid, "glob": "*readme*"}))),
    )
    .await;
    assert!(strict["items"].as_array().unwrap().is_empty(), "{strict:#}");
    stop(&daemon).await;
}
