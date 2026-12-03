//! Typed item payloads: every known kind decodes from its wire JSON, reports
//! its kind, and encodes back to the same JSON; malformed known payloads are
//! errors while unknown kinds are preserved verbatim (forward compatibility,
//! PRD §24.4).

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::dto::{Item, ItemKind, ItemPayload, ItemStatus, RawRepresentation};
use craft_protocol::version::DTO_SCHEMA_VERSION;
use serde_json::{Value, json};

/// One representative wire payload per known kind (same order as
/// [`ItemKind::KNOWN`]).
fn samples() -> Vec<(ItemKind, Value)> {
    vec![
        (
            ItemKind::UserMessage,
            json!({
                "text": "hi @src/lib.rs",
                "artifact_ids": ["art_1"],
                "author_id": "usr_1",
                "file_references": [
                    {
                        "path": "src/lib.rs",
                        "kind": "file",
                        "range": { "start_line": 1, "end_line": 40 },
                        "first_line": 1,
                        "last_line": 40,
                        "total": 300,
                        "size_bytes": 9000,
                        "truncated": true,
                        "note": "showing lines 1-40 of 300"
                    },
                    { "path": "src", "kind": "directory", "total": 2 }
                ]
            }),
        ),
        (
            ItemKind::AssistantMessage,
            json!({ "text": "hello", "model": "m-1" }),
        ),
        (ItemKind::ReasoningSummary, json!({ "summary": "plan" })),
        (
            ItemKind::ToolCall,
            json!({
                "tool_call_id": "call_1",
                "tool_name": "fs.read",
                "arguments": { "path": "a.rs" },
                "tool_execution_id": "tex_1"
            }),
        ),
        (
            ItemKind::ToolResult,
            json!({
                "tool_call_id": "call_1",
                "is_error": true,
                "output": "denied",
                "truncated": false,
                "tool_execution_id": "tex_1"
            }),
        ),
        (
            ItemKind::CommandExecution,
            json!({
                "command": "cargo",
                "arguments": ["test"],
                "working_directory": "/w",
                "exit_code": 101,
                "output_excerpt": "failed",
                "process_id": "prc_1"
            }),
        ),
        (
            ItemKind::FileRead,
            json!({ "path": "src/lib.rs", "start_line": 1, "end_line": 9 }),
        ),
        (
            ItemKind::FileChange,
            json!({
                "path": "b.rs",
                "old_path": "a.rs",
                "change": "renamed",
                "diff": "@@",
                "additions": 1,
                "deletions": 2
            }),
        ),
        (
            ItemKind::ApprovalRequest,
            json!({ "approval_id": "apr_1", "summary": "run cargo" }),
        ),
        (
            ItemKind::ApprovalResponse,
            json!({ "approval_id": "apr_1", "outcome": "approved", "decided_by": "usr_1" }),
        ),
        (
            ItemKind::AgentDelegation,
            json!({ "delegation_id": "dlg_1", "child_session_id": "ses_2", "task": "review" }),
        ),
        (
            ItemKind::AgentResult,
            json!({
                "delegation_id": "dlg_1",
                "child_session_id": "ses_2",
                "success": true,
                "summary": "ok"
            }),
        ),
        (
            ItemKind::SearchResult,
            json!({
                "query": "fn main",
                "hits": [{ "location": "src/main.rs", "line": 1, "snippet": "fn main()" }]
            }),
        ),
        (
            ItemKind::ImageInput,
            json!({ "artifact_id": "art_1", "media_type": "image/png", "alt_text": "chart" }),
        ),
        (
            ItemKind::Attachment,
            json!({
                "artifact_id": "art_1",
                "file_name": "notes.txt",
                "media_type": "text/plain",
                "size_bytes": 12
            }),
        ),
        (
            ItemKind::Error,
            json!({ "kind": "tool_failure", "message": "exit 1" }),
        ),
        (
            ItemKind::StatusUpdate,
            json!({ "message": "compacting", "phase": "context" }),
        ),
        (
            ItemKind::Message,
            json!({
                "from": {
                    "kind": "agent",
                    "session_id": "ses_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d21",
                    "name": "alpha"
                },
                "to": "ses_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d22",
                "body": "ping",
                "reply_to": "itm_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d23",
                "delivered_at": "2026-12-02T07:48:00Z",
                "relation": "peer",
                "hops": 1
            }),
        ),
        (
            ItemKind::CompactionRequest,
            json!({ "instructions": "keep the API decisions" }),
        ),
        (
            ItemKind::CompactionSummary,
            json!({
                "summary": "the user builds a parser",
                "covers_from": 2,
                "covers_through": 9,
                "covered_items": 7,
                "trigger": "manual",
                "tokens_before": 900,
                "tokens_after": 120,
                "model": "m"
            }),
        ),
    ]
}

#[test]
fn samples_cover_every_known_kind() {
    let kinds: Vec<ItemKind> = samples().into_iter().map(|(k, _)| k).collect();
    assert_eq!(kinds, ItemKind::KNOWN.to_vec());
}

#[test]
fn every_known_kind_decodes_reports_its_kind_and_reencodes_exactly() {
    for (kind, wire) in samples() {
        let payload = ItemPayload::decode(&kind, &wire)
            .unwrap_or_else(|e| panic!("{kind} sample must decode: {e}"));
        assert_eq!(payload.kind(), Some(kind.clone()));
        assert_eq!(payload.encode().unwrap(), wire, "{kind} must round-trip");
    }
}

#[test]
fn malformed_known_payloads_are_errors() {
    for (kind, _) in samples() {
        // A string is never a valid payload object for a known kind.
        assert!(
            ItemPayload::decode(&kind, &json!("not an object")).is_err(),
            "{kind}"
        );
    }
    // Missing required field.
    assert!(ItemPayload::decode(&ItemKind::ToolCall, &json!({ "tool_name": "x" })).is_err());
    // Invalid identifier inside an otherwise well-formed payload.
    assert!(
        ItemPayload::decode(
            &ItemKind::ApprovalRequest,
            &json!({ "approval_id": "ses_wrong_prefix", "summary": "s" })
        )
        .is_err()
    );
}

#[test]
fn unknown_kinds_are_preserved_verbatim() {
    let kind = ItemKind::from_wire("hologram");
    assert!(!kind.is_known());
    assert_eq!(kind.to_string(), "hologram");
    let wire = json!({ "anything": [1, 2, 3] });
    let payload = ItemPayload::decode(&kind, &wire).unwrap();
    assert_eq!(payload.kind(), None);
    assert_eq!(payload, ItemPayload::Other(wire.clone()));
    assert_eq!(payload.encode().unwrap(), wire);
    // Kind strings themselves round-trip through serde, known or not.
    for k in [ItemKind::FileRead, kind] {
        let s = serde_json::to_value(&k).unwrap();
        assert_eq!(serde_json::from_value::<ItemKind>(s).unwrap(), k);
    }
}

#[test]
fn item_typed_payload_and_fallback_text() {
    let mut item: Item = serde_json::from_value(json!({
        "id": "itm_1",
        "session_id": "ses_1",
        "kind": "status_update",
        "status": "completed",
        "sequence": 7,
        "created_at": "2026-12-01T10:00:00Z",
        "payload": { "message": "done" }
    }))
    .unwrap();
    assert_eq!(
        item.schema_version, DTO_SCHEMA_VERSION,
        "absent schema_version defaults to the current DTO schema"
    );
    assert!(item.status.is_final());
    assert!(!ItemStatus::InProgress.is_final());
    assert_eq!(
        item.typed_payload().unwrap().encode().unwrap(),
        json!({ "message": "done" })
    );
    // Without a raw representation the fallback is the JSON payload text.
    assert_eq!(item.fallback_text(), r#"{"message":"done"}"#);
    // A raw representation takes precedence.
    item.raw = Some(RawRepresentation {
        media_type: "text/plain".into(),
        content: "done (raw)".into(),
    });
    assert_eq!(item.fallback_text(), "done (raw)");
}
