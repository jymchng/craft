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
    DelegationId, EventId, ExecutorId, ItemId, PolicyId, ProcessId, ProjectId, RuntimeId,
    SessionId, SubscriptionId, TokenId, ToolExecutionId, TurnId, UserId, WorkerId, WorkspaceId,
    WorkspaceSnapshotId,
};
use craft_protocol::methods::Method;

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
    ] {
        assert!(
            protocol.contains(&format!("`{prefix}`")),
            "id prefix {prefix} missing from docs/api/protocol.md"
        );
    }
    for cap in [
        names::SESSION_ATTACH,
        names::SESSION_SUBSCRIBE,
        names::SESSION_CREATE,
        names::PERMISSION_APPROVE,
        names::MESSAGE_INPUT,
        names::NOTIFICATIONS,
        names::STREAMING,
        names::RICH_DIFF,
        names::IMAGES,
        names::TERMINAL,
        names::AUDIO_INPUT,
        names::FILE_UPLOAD,
        names::EDITOR_INTEGRATION,
        names::INTERACTIVE_APPROVAL,
        names::RUNTIME_INSPECT,
        names::MARKDOWN,
    ] {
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
    ] {
        assert!(!doc(name).trim().is_empty(), "{name} is empty");
    }
    let events = doc("events.md");
    assert!(events.contains("```mermaid"));
    assert!(events.contains("session.subscribe"));
    assert!(events.contains("event.ack"));
}
