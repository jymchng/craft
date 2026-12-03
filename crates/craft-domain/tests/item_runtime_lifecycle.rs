#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers outside #[test] fns
//! Public-API tests of two lifecycle-heavy entities:
//!
//! * [`Item`] redaction must scrub the content of **every** payload kind
//!   while keeping identifiers and the kind (a withheld item still renders as
//!   "redacted <kind>"), and the payload kind must match the serde tag.
//! * [`Runtime`] recovery edges that the happy-path tests do not reach:
//!   failing straight from `Running`, externally scheduled recovery,
//!   inconsistent persisted records and generation exhaustion.

use chrono::{DateTime, Duration, TimeZone, Utc};
use craft_domain::entities::{
    AgentDelegationPayload, AgentResultPayload, ApprovalRequestPayload, ApprovalResponsePayload,
    AssistantMessage, AttachmentPayload, CommandExecutionPayload, DecisionKind, ErrorInfo,
    ErrorItemPayload, FileChangeKind, FileChangePayload, FileReadPayload, ImageInputPayload, Item,
    ItemKind, ItemPayload, ReasoningSummary, RedactionMode, RedactionRecord, RedactionTarget,
    Runtime, SearchHit, SearchResultPayload, StatusUpdatePayload, StreamingText, ToolCallPayload,
    ToolResultPayload, UserMessage,
};
use craft_domain::ids::{
    ApprovalId, ArtifactId, CheckpointId, DelegationId, ExecutionId, ProcessId, SessionId,
    ToolExecutionId, TurnId, WorkerId,
};
use craft_domain::names::{AgentId, ModelId, ToolId};
use craft_domain::state::{DelegationStatus, ItemStatus, RecoveryState, RuntimeStatus};
use craft_domain::{DomainError, Generation, Ordinal};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap()
}

// ---------------------------------------------------------------- items

/// One payload of every kind, each carrying recognisable content.
fn every_payload() -> Vec<ItemPayload> {
    let secret = "s3cret";
    vec![
        ItemPayload::UserMessage(UserMessage {
            text: secret.into(),
            author: None,
            file_references: vec![craft_domain::entities::FileReference {
                path: "src/lib.rs".into(),
                kind: craft_domain::entities::FileReferenceKind::File,
                range: None,
                content: secret.into(),
                first_line: Some(1),
                last_line: Some(1),
                total: Some(1),
                size_bytes: Some(6),
                truncated: false,
                note: None,
            }],
        }),
        ItemPayload::AssistantMessage(AssistantMessage {
            content: StreamingText::finalized(secret).unwrap(),
            model: Some(ModelId::new("m-1").unwrap()),
        }),
        ItemPayload::ReasoningSummary(ReasoningSummary {
            summary: StreamingText::finalized(secret).unwrap(),
        }),
        ItemPayload::ToolCall(ToolCallPayload {
            tool_execution_id: ToolExecutionId::new(),
            tool_id: ToolId::new("fs.read").unwrap(),
            arguments: serde_json::json!({ "path": secret }),
        }),
        ItemPayload::ToolResult(ToolResultPayload {
            tool_execution_id: ToolExecutionId::new(),
            output: secret.into(),
            is_error: false,
            truncated: true,
            artifact_id: Some(ArtifactId::new()),
        }),
        ItemPayload::CommandExecution(CommandExecutionPayload {
            process_id: Some(ProcessId::new()),
            command: secret.into(),
            args: vec![secret.into()],
            working_directory: Some(secret.into()),
            exit_code: Some(0),
        }),
        ItemPayload::FileRead(FileReadPayload {
            path: secret.into(),
            line_range: Some((1, 10)),
        }),
        ItemPayload::FileChange(FileChangePayload {
            path: secret.into(),
            change: FileChangeKind::Rename {
                from: secret.into(),
            },
            diff_artifact_id: Some(ArtifactId::new()),
        }),
        ItemPayload::ApprovalRequest(ApprovalRequestPayload {
            approval_id: ApprovalId::new(),
        }),
        ItemPayload::ApprovalResponse(ApprovalResponsePayload {
            approval_id: ApprovalId::new(),
            decision: DecisionKind::Approve,
        }),
        ItemPayload::AgentDelegation(AgentDelegationPayload {
            delegation_id: DelegationId::new(),
            child_session_id: SessionId::new(),
            agent_id: AgentId::new("researcher").unwrap(),
            task_summary: secret.into(),
        }),
        ItemPayload::AgentResult(AgentResultPayload {
            delegation_id: DelegationId::new(),
            child_session_id: SessionId::new(),
            status: DelegationStatus::Completed,
            summary: secret.into(),
            structured: None,
            artifact_ids: Vec::new(),
            error: None,
        }),
        ItemPayload::SearchResult(SearchResultPayload {
            query: secret.into(),
            hits: vec![SearchHit {
                path: secret.into(),
                line: Some(3),
                snippet: secret.into(),
            }],
            truncated: false,
        }),
        ItemPayload::ImageInput(ImageInputPayload {
            artifact_id: ArtifactId::new(),
            media_type: "image/png".into(),
            alt_text: Some(secret.into()),
        }),
        ItemPayload::Attachment(AttachmentPayload {
            artifact_id: ArtifactId::new(),
            name: secret.into(),
            media_type: "text/plain".into(),
        }),
        ItemPayload::Error(ErrorItemPayload {
            error: ErrorInfo::new("tool.failed", secret),
        }),
        ItemPayload::StatusUpdate(StatusUpdatePayload {
            message: secret.into(),
            phase: None,
        }),
        ItemPayload::Message(craft_domain::entities::MessagePayload {
            from: craft_domain::entities::MessageSender {
                kind: craft_domain::entities::SenderKind::Agent,
                session_id: Some(SessionId::new()),
                name: "beta".into(),
            },
            to: SessionId::new(),
            body: secret.into(),
            reply_to: None,
            delivered_at: None,
            relation: None,
            hops: 1,
            message_type: craft_domain::entities::MessageType::Message,
        }),
        ItemPayload::CompactionRequest(craft_domain::entities::CompactionRequestPayload {
            instructions: Some(secret.into()),
        }),
        ItemPayload::CompactionSummary(craft_domain::entities::CompactionSummaryPayload {
            covers_from: Ordinal::FIRST,
            covers_through: Ordinal::FIRST,
            covered_items: 1,
            summary: secret.into(),
            pinned: craft_domain::entities::CompactionPinnedFacts {
                user_constraints: vec![secret.into()],
                ..Default::default()
            },
            model: None,
            trigger: Some("manual".into()),
            tokens_before: Some(10),
            tokens_after: Some(2),
        }),
    ]
}

fn completed_item(payload: ItemPayload) -> Item {
    let mut item = Item::new(
        SessionId::new(),
        TurnId::new(),
        Ordinal::FIRST,
        payload,
        now(),
    );
    item.complete(None, now()).unwrap();
    item
}

fn redaction_for(item: &Item) -> RedactionRecord {
    RedactionRecord::new(
        item.session_id,
        RedactionTarget::Item(item.id),
        RedactionMode::Withhold,
        "user request",
        None,
        now(),
    )
    .unwrap()
}

#[test]
fn every_item_kind_is_covered_and_tagged_with_its_wire_name() {
    let payloads = every_payload();
    let kinds: Vec<ItemKind> = payloads.iter().map(ItemPayload::kind).collect();
    assert_eq!(
        kinds,
        ItemKind::ALL.to_vec(),
        "one sample per kind, in order"
    );
    for payload in payloads {
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["type"], serde_json::to_value(payload.kind()).unwrap());
        let back: ItemPayload = serde_json::from_value(json).unwrap();
        assert_eq!(back, payload);
        // Only streamable kinds expose streaming text.
        assert_eq!(
            payload.streaming_text().is_some(),
            payload.kind().is_streamable()
        );
    }
}

#[test]
fn redaction_scrubs_content_of_every_kind_and_keeps_identity() {
    for payload in every_payload() {
        let kind = payload.kind();
        let mut item = completed_item(payload);
        let before = item.clone();
        let record = redaction_for(&item);
        item.redact(&record).unwrap();

        assert_eq!(item.status, ItemStatus::Redacted, "{kind:?}");
        assert_eq!(item.kind(), kind, "kind survives redaction");
        assert_eq!(item.id, before.id);
        assert_eq!(item.session_id, before.session_id);
        assert_eq!(item.redaction_id, Some(record.id));

        // No content survives anywhere in the serialized item.
        let text = serde_json::to_string(&item).unwrap();
        assert!(!text.contains("s3cret"), "{kind:?} leaked content: {text}");

        // Identifier-only fields are kept where they are not content.
        match (&item.payload, &before.payload) {
            (ItemPayload::ToolCall(after), ItemPayload::ToolCall(orig)) => {
                assert_eq!(after.tool_execution_id, orig.tool_execution_id);
                assert_eq!(after.tool_id, orig.tool_id);
                assert!(after.arguments.is_null());
            }
            (ItemPayload::ToolResult(after), ItemPayload::ToolResult(_)) => {
                assert!(after.artifact_id.is_none(), "full output is withdrawn too");
            }
            (ItemPayload::CommandExecution(after), ItemPayload::CommandExecution(orig)) => {
                assert_eq!(after.process_id, orig.process_id);
                assert_eq!(after.exit_code, orig.exit_code);
                assert!(after.args.is_empty() && after.working_directory.is_none());
            }
            (ItemPayload::FileRead(after), _) => assert!(after.line_range.is_none()),
            (ItemPayload::FileChange(after), _) => {
                assert!(after.diff_artifact_id.is_none());
                assert_eq!(
                    after.change,
                    FileChangeKind::Rename {
                        from: String::new()
                    }
                );
            }
            (ItemPayload::ApprovalRequest(after), ItemPayload::ApprovalRequest(orig)) => {
                assert_eq!(after, orig, "identifier-only payload is unchanged");
            }
            (ItemPayload::ApprovalResponse(after), ItemPayload::ApprovalResponse(orig)) => {
                assert_eq!(after, orig, "identifier-only payload is unchanged");
            }
            (ItemPayload::ImageInput(after), ItemPayload::ImageInput(orig)) => {
                assert_eq!(after.artifact_id, orig.artifact_id);
                assert_eq!(after.media_type, orig.media_type);
            }
            (ItemPayload::Error(after), ItemPayload::Error(orig)) => {
                assert_eq!(after.error.code, orig.error.code, "code is not content");
            }
            _ => {}
        }
    }
}

#[test]
fn item_execution_association_and_finalized_text_accessors() {
    let execution = ExecutionId::new();
    let item = Item::new(
        SessionId::new(),
        TurnId::new(),
        Ordinal::FIRST,
        ItemPayload::AssistantMessage(AssistantMessage {
            content: StreamingText::default(),
            model: None,
        }),
        now(),
    )
    .with_execution(execution);
    assert_eq!(item.execution_id, Some(execution));
    let text = item.payload.streaming_text().unwrap();
    assert!(!text.is_finalized());
    assert_eq!(text, &StreamingText::partial());

    let done = StreamingText::finalized("done").unwrap();
    assert!(done.is_finalized());
    assert_eq!(
        done.state(),
        craft_domain::entities::ContentState::Finalized
    );
    // A finalized text reports no pending delta cursor.
    assert_eq!(done.last_delta_index(), 0);
}

// ---------------------------------------------------------------- runtime

fn running() -> Runtime {
    let mut r = Runtime::new(SessionId::new(), None, now());
    r.assign_worker(WorkerId::new()).unwrap();
    r.begin_start().unwrap();
    r.mark_running(now()).unwrap();
    r
}

#[test]
fn unrecoverable_straight_from_running_passes_through_pending() {
    let mut r = running();
    assert_eq!(r.recovery_state, RecoveryState::NotRequired);
    let t = now() + Duration::seconds(9);
    r.mark_unrecoverable(ErrorInfo::new("worker.lost", "gone"), t)
        .unwrap();
    assert_eq!(r.status, RuntimeStatus::Failed);
    assert_eq!(r.recovery_state, RecoveryState::Unrecoverable);
    assert_eq!(r.terminated_at, Some(t));
    assert_eq!(r.last_error.as_ref().unwrap().code, "worker.lost");
    // Terminal: nothing moves it again.
    assert!(r.mark_unrecoverable(ErrorInfo::new("x", "y"), t).is_err());
    assert!(r.begin_termination().is_err());
}

#[test]
fn unrecoverable_after_successful_recovery() {
    let mut r = running();
    r.begin_recovery().unwrap();
    r.restart(WorkerId::new()).unwrap();
    r.mark_running(now()).unwrap();
    assert_eq!(r.recovery_state, RecoveryState::Recovered);
    r.mark_unrecoverable(ErrorInfo::new("worker.lost", "again"), now())
        .unwrap();
    assert_eq!(r.recovery_state, RecoveryState::Unrecoverable);
}

#[test]
fn mark_failed_records_error_and_is_terminal() {
    let mut r = running();
    let t = now() + Duration::seconds(1);
    r.mark_failed(ErrorInfo::new("runtime.crashed", "boom"), t)
        .unwrap();
    assert_eq!(r.status, RuntimeStatus::Failed);
    assert_eq!(r.terminated_at, Some(t));
    assert_eq!(r.last_error.as_ref().unwrap().message, "boom");
    assert!(r.heartbeat(Generation::INITIAL, t).is_err());
    assert!(r.begin_recovery().is_err());
    assert!(r.mark_failed(ErrorInfo::new("x", "y"), t).is_err());
}

#[test]
fn externally_scheduled_recovery_moves_pending_to_in_progress() {
    let mut r = running();
    // A supervisor scheduled recovery (persisted) before this process picked it up.
    r.recovery_state = RecoveryState::Pending;
    r.begin_recovery().unwrap();
    assert_eq!(r.status, RuntimeStatus::Recovering);
    assert_eq!(r.recovery_state, RecoveryState::InProgress);
}

#[test]
fn inconsistent_unrecoverable_record_refuses_recovery_without_mutation() {
    let mut r = running();
    // A record whose recovery was declared impossible but whose status was
    // not failed (e.g. written by an older version): recovery must refuse.
    r.recovery_state = RecoveryState::Unrecoverable;
    let before = r.clone();
    let err = r.begin_recovery().unwrap_err();
    assert!(matches!(err, DomainError::Conflict(_)), "{err:?}");
    assert_eq!(r, before);
}

#[test]
fn restart_refuses_generation_overflow_without_mutation() {
    let mut r = running();
    r.begin_recovery().unwrap();
    r.generation = Generation::new(u64::MAX).unwrap();
    let before = r.clone();
    let err = r.restart(WorkerId::new()).unwrap_err();
    assert!(matches!(err, DomainError::Conflict(_)), "{err:?}");
    assert_eq!(r, before, "no partial mutation on overflow");
}

#[test]
fn checkpoint_is_recorded_and_survives_serde() {
    let mut r = running();
    let checkpoint = CheckpointId::new();
    r.set_checkpoint(checkpoint);
    assert_eq!(r.checkpoint_id, Some(checkpoint));
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<Runtime>(&json).unwrap(), r);
    // The persisted status machine still agrees with the in-memory one.
    assert!(r.status.can_transition_to(RuntimeStatus::Recovering));
}
