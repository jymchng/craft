//! Documentation must not drift from the implementation: every registered
//! method, event type, error code, id prefix and capability appears in
//! `docs/api`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::capabilities::names;
use craft_protocol::error::ErrorCode;
use craft_protocol::events::event_types;
use craft_protocol::ids::{
    AgentId, ApprovalId, ArtifactId, AttachmentId, CheckpointId, ClientId, ConnectionId,
    DelegationId, EventId, ExecutionId, ExecutorId, ItemId, MemoryId, MessageId, PolicyId,
    ProcessId, ProjectId, ProviderInvocationId, ReplayId, RuntimeId, SessionId, SubscriptionId,
    TokenId, ToolExecutionId, ToolInvocationId, TurnId, UserId, WorkerId, WorkspaceId,
    WorkspaceSnapshotId,
};
use craft_protocol::methods::{AccessRequirement, Idempotency, Method};

fn doc(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/api")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

#[test]
fn every_method_is_documented() {
    let requests = doc("requests.md");
    for m in Method::ALL {
        assert!(
            requests.contains(&format!("| `{}` |", m.as_str())),
            "method {m} missing from docs/api/requests.md"
        );
    }
}

#[test]
fn every_event_type_is_documented() {
    let events = doc("events.md");
    for t in event_types::ALL {
        assert!(
            events.contains(&format!("| `{t}` |")),
            "event type {t} missing from docs/api/events.md"
        );
    }
}

#[test]
fn every_error_code_is_documented() {
    let errors = doc("errors.md");
    for code in ErrorCode::ALL {
        assert!(
            errors.contains(&format!("| `{}` | `{}` |", code.as_i64(), code.name())),
            "error code {} ({}) missing from docs/api/errors.md",
            code.as_i64(),
            code.name()
        );
    }
}

#[test]
fn every_id_prefix_and_capability_is_documented() {
    let protocol = doc("protocol.md");
    for prefix in [
        ProjectId::PREFIX,
        WorkspaceId::PREFIX,
        WorkspaceSnapshotId::PREFIX,
        SessionId::PREFIX,
        TurnId::PREFIX,
        ItemId::PREFIX,
        RuntimeId::PREFIX,
        AttachmentId::PREFIX,
        ClientId::PREFIX,
        ConnectionId::PREFIX,
        SubscriptionId::PREFIX,
        ProcessId::PREFIX,
        ApprovalId::PREFIX,
        EventId::PREFIX,
        DelegationId::PREFIX,
        AgentId::PREFIX,
        ArtifactId::PREFIX,
        CheckpointId::PREFIX,
        ToolExecutionId::PREFIX,
        UserId::PREFIX,
        TokenId::PREFIX,
        PolicyId::PREFIX,
        ExecutorId::PREFIX,
        WorkerId::PREFIX,
        ExecutionId::PREFIX,
        MessageId::PREFIX,
        ProviderInvocationId::PREFIX,
        ToolInvocationId::PREFIX,
        ReplayId::PREFIX,
        MemoryId::PREFIX,
    ] {
        assert!(
            protocol.contains(&format!("`{prefix}`")),
            "id prefix {prefix} missing from docs/api/protocol.md"
        );
    }
    for cap in names::ALL {
        assert!(
            protocol.contains(&format!("| `{cap}` |")),
            "capability {cap} missing from docs/api/protocol.md"
        );
    }
}

#[test]
fn documentation_set_is_complete_and_has_the_sequence_diagram() {
    for name in [
        "protocol.md",
        "requests.md",
        "events.md",
        "errors.md",
        "compatibility.md",
        "debugging-and-replay.md",
    ] {
        assert!(!doc(name).trim().is_empty(), "{name} is empty");
    }
    let events = doc("events.md");
    assert!(events.contains("```mermaid"));
    assert!(events.contains("session.subscribe"));
    assert!(events.contains("event.ack"));
}

#[test]
fn debugging_doc_has_the_replay_sequence_diagram() {
    let doc = doc("debugging-and-replay.md");
    assert!(doc.contains("```mermaid"));
    assert!(doc.contains("sequenceDiagram"));
    for method in [
        "replay.create",
        "replay.start",
        "replay.timeline",
        "replay.compare",
        "artifact.read",
    ] {
        assert!(
            doc.contains(method),
            "{method} missing from the replay flow"
        );
    }
    // The authorization rule must be stated explicitly.
    assert!(doc.contains("raw_payload.read"));
}

#[test]
fn compatibility_doc_records_the_additive_revision() {
    let compat = doc("compatibility.md");
    assert!(compat.contains("Additive revision"));
    for needle in ["occurred_at", "recorded_at", "-32028", "-32029", "-32030"] {
        assert!(
            compat.contains(needle),
            "{needle} missing from compatibility.md"
        );
    }
}

fn access_label(access: AccessRequirement) -> &'static str {
    match access {
        AccessRequirement::Public => "none",
        AccessRequirement::Authenticated => "authenticated",
        AccessRequirement::Observer => "session observer",
        AccessRequirement::Editor => "session editor",
        AccessRequirement::Approver => "session approver",
        AccessRequirement::Owner => "owner",
        AccessRequirement::Admin => "admin",
    }
}

/// The method tables are generated from the registry: the access and idempotency
/// columns (and the capability a method needs) must match `MethodSpec`.
#[test]
fn method_table_rows_match_the_registry() {
    let requests = doc("requests.md");
    for m in Method::ALL {
        let prefix = format!("| `{}` |", m.as_str());
        let row = requests
            .lines()
            .find(|l| l.starts_with(&prefix))
            .unwrap_or_else(|| panic!("no table row for {m}"));
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        // cells: ["", name, params, result, access, idempotency, notes, ""]
        let spec = m.spec();
        let mut expected_access = access_label(spec.access).to_owned();
        if let Some(cap) = spec.capability {
            expected_access.push_str(&format!(" + `{cap}`"));
        }
        assert_eq!(cells[4], expected_access, "access column of {m}");
        let idem = match spec.idempotency {
            Idempotency::ReadOnly => "read_only",
            Idempotency::Natural => "natural",
            Idempotency::Keyed => "keyed",
        };
        assert_eq!(cells[5], format!("`{idem}`"), "idempotency column of {m}");
    }
}
