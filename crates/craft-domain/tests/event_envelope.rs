#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers outside #[test] fns
//! Public-API tests of the event model: one sample payload per event type,
//! envelope serde roundtrips, forward compatibility and replay properties.

use chrono::{DateTime, TimeZone, Utc};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    ApprovalDecision, ApprovalRule, DecisionKind, ErrorInfo, ExecutionMode, ItemKind, ItemPayload,
    PermissionCategory, ResourceUsage, RiskLevel, StatusUpdatePayload, TokenUsage,
};
use craft_domain::events::payloads::*;
use craft_domain::events::{
    CURRENT_SCHEMA_VERSION, CursorResolution, Event, EventCursor, EventKind, EventPayload,
    EventType, Gap, NewEvent, detect_gap, resolve_cursor,
};
use craft_domain::ids::*;
use craft_domain::names::{AgentId, ToolId};
use craft_domain::state::SessionStatus;
use craft_domain::{Generation, Ordinal, Sequence};
use proptest::prelude::*;
use serde_json::json;

fn ts() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap()
}

fn status_update() -> ItemPayload {
    ItemPayload::StatusUpdate(StatusUpdatePayload {
        message: "working".into(),
    })
}

fn error() -> ErrorInfo {
    ErrorInfo::new("test.error", "something failed")
}

/// A representative payload for every event type. The exhaustive `match` makes
/// adding an `EventType` without a fixture a compile error.
fn sample(t: EventType) -> EventPayload {
    use EventPayload as P;
    use EventType as T;
    match t {
        T::SessionCreated => P::SessionCreated(SessionCreatedPayload {
            project_id: ProjectId::new(),
            workspace_id: WorkspaceId::new(),
            owner_id: UserId::new(),
            parent_session_id: Some(SessionId::new()),
            title: "t".into(),
            execution_mode: ExecutionMode::Background,
        }),
        T::SessionUpdated => P::SessionUpdated(SessionUpdatedPayload {
            changed_fields: vec!["title".into()],
        }),
        T::SessionArchived => P::SessionArchived(SessionArchivedPayload { archived_at: ts() }),
        T::SessionDeleted => P::SessionDeleted(SessionDeletedPayload {
            deleted_by: UserId::new(),
        }),
        T::SessionForked => P::SessionForked(SessionForkedPayload {
            source_session_id: SessionId::new(),
            fork_point: ForkPoint::Turn(TurnId::new()),
        }),
        T::SessionStatusChanged => P::SessionStatusChanged(SessionStatusChangedPayload {
            from: SessionStatus::Running,
            to: SessionStatus::WaitingForApproval,
            reason: Some("approval needed".into()),
        }),
        T::SessionExecutionModeChanged => {
            P::SessionExecutionModeChanged(SessionExecutionModeChangedPayload {
                from: ExecutionMode::Foreground,
                to: ExecutionMode::Background,
            })
        }
        T::SessionAttached => P::SessionAttached(SessionAttachedPayload {
            attachment_id: AttachmentId::new(),
            client_id: ClientId::new(),
            user_id: UserId::new(),
            access_level: AccessLevel::Observer,
        }),
        T::SessionDetached => P::SessionDetached(SessionDetachedPayload {
            attachment_id: AttachmentId::new(),
            client_id: ClientId::new(),
            reason: Some("connection_lost".into()),
        }),
        T::TurnCreated => P::TurnCreated(TurnCreatedPayload {
            ordinal: Ordinal::FIRST,
            input_item_id: Some(ItemId::new()),
        }),
        T::TurnQueued => P::TurnQueued(EmptyPayload {}),
        T::TurnStarted => P::TurnStarted(EmptyPayload {}),
        T::TurnCompleted => P::TurnCompleted(TurnCompletedPayload {
            token_usage: TokenUsage {
                input_tokens: 1,
                output_tokens: 2,
                cached_input_tokens: 3,
                reasoning_tokens: 4,
            },
            cost_micro_usd: 99,
        }),
        T::TurnFailed => P::TurnFailed(ErrorPayload { error: error() }),
        T::TurnInterrupted => P::TurnInterrupted(ReasonPayload {
            reason: Some("user".into()),
        }),
        T::TurnCancelled => P::TurnCancelled(ReasonPayload { reason: None }),
        T::ItemCreated => P::ItemCreated(ItemCreatedPayload {
            item_id: ItemId::new(),
            ordinal: Ordinal::FIRST,
            kind: ItemKind::StatusUpdate,
            payload: status_update(),
        }),
        T::ItemStarted => P::ItemStarted(ItemRefPayload {
            item_id: ItemId::new(),
        }),
        T::ItemUpdated => P::ItemUpdated(ItemUpdatedPayload {
            item_id: ItemId::new(),
            payload: status_update(),
        }),
        T::ItemCompleted => P::ItemCompleted(ItemCompletedPayload {
            item_id: ItemId::new(),
            payload: status_update(),
        }),
        T::ItemFailed => P::ItemFailed(ItemFailedPayload {
            item_id: ItemId::new(),
            error: error(),
        }),
        T::ItemCancelled => P::ItemCancelled(ItemCancelledPayload {
            item_id: ItemId::new(),
            reason: None,
        }),
        T::ItemDelta => P::ItemDelta(ItemDeltaPayload {
            item_id: ItemId::new(),
            delta_index: 3,
            text: "hel".into(),
        }),
        T::RuntimeCreated => P::RuntimeCreated(RuntimeCreatedPayload {
            worker_id: Some(WorkerId::new()),
            executor_id: None,
        }),
        T::RuntimeStarted => P::RuntimeStarted(RuntimeStartedPayload {
            worker_id: WorkerId::new(),
        }),
        T::RuntimeHeartbeat => P::RuntimeHeartbeat(RuntimeHeartbeatPayload {
            worker_id: WorkerId::new(),
            resource_usage: Some(ResourceUsage {
                memory_bytes: Some(1),
                cpu_millis: None,
                process_count: Some(2),
            }),
            current_operation: Some("model_request".into()),
        }),
        T::RuntimeStalled => P::RuntimeStalled(RuntimeStalledPayload {
            last_heartbeat_at: Some(ts()),
        }),
        T::RuntimeRecovering => P::RuntimeRecovering(RuntimeRecoveringPayload {
            reason: "worker_lost".into(),
        }),
        T::RuntimeRestarted => P::RuntimeRestarted(RuntimeRestartedPayload {
            previous_generation: Generation::INITIAL,
            new_generation: Generation::new(2).unwrap(),
            worker_id: WorkerId::new(),
            checkpoint_id: Some(CheckpointId::new()),
        }),
        T::RuntimeTerminated => P::RuntimeTerminated(ReasonPayload { reason: None }),
        T::RuntimeFailed => P::RuntimeFailed(ErrorPayload { error: error() }),
        T::ToolExecutionStarted => P::ToolExecutionStarted(ToolExecutionStartedPayload {
            tool_execution_id: ToolExecutionId::new(),
            tool_id: ToolId::new("shell.exec").unwrap(),
            input_summary: "ls".into(),
        }),
        T::ToolExecutionOutput => P::ToolExecutionOutput(ToolExecutionOutputPayload {
            tool_execution_id: ToolExecutionId::new(),
            stream: OutputStream::Stderr,
            chunk_index: 1,
            text: "warn".into(),
        }),
        T::ToolExecutionCompleted => P::ToolExecutionCompleted(ToolExecutionCompletedPayload {
            tool_execution_id: ToolExecutionId::new(),
            duration_ms: 5,
            truncated: true,
            output_artifact_id: Some(ArtifactId::new()),
        }),
        T::ToolExecutionFailed => P::ToolExecutionFailed(ToolExecutionFailedPayload {
            tool_execution_id: ToolExecutionId::new(),
            error: error(),
        }),
        T::PermissionRequested => P::PermissionRequested(PermissionRequestedPayload {
            approval_id: ApprovalId::new(),
            tool_execution_id: Some(ToolExecutionId::new()),
            requesting_agent: AgentId::new("coder").unwrap(),
            action_description: "run tests".into(),
            risk_level: RiskLevel::Medium,
            requested_permissions: vec![PermissionCategory::ShellExecution],
            request_payload_summary: "cargo test".into(),
            rule: ApprovalRule::MultipleRequired { required: 2 },
            expires_at: ts(),
        }),
        T::PermissionApproved => P::PermissionApproved(resolved()),
        T::PermissionRejected => P::PermissionRejected(resolved()),
        T::PermissionExpired => P::PermissionExpired(PermissionExpiredPayload {
            approval_id: ApprovalId::new(),
            expired_at: ts(),
        }),
        T::AgentSpawned => P::AgentSpawned(AgentSpawnedPayload {
            agent_execution_id: AgentExecutionId::new(),
            agent_id: AgentId::new("researcher").unwrap(),
            child_session_id: Some(SessionId::new()),
        }),
        T::AgentDelegated => P::AgentDelegated(AgentDelegatedPayload {
            delegation_id: DelegationId::new(),
            child_session_id: SessionId::new(),
            assigned_agent_id: AgentId::new("researcher").unwrap(),
            task_summary: "look into it".into(),
        }),
        T::AgentStarted => P::AgentStarted(AgentStartedPayload {
            agent_execution_id: AgentExecutionId::new(),
            agent_id: AgentId::new("researcher").unwrap(),
            delegation_id: None,
        }),
        T::AgentProgress => P::AgentProgress(AgentProgressPayload {
            delegation_id: DelegationId::new(),
            message: "50%".into(),
            percent: Some(50),
        }),
        T::AgentCompleted => P::AgentCompleted(AgentCompletedPayload {
            delegation_id: DelegationId::new(),
            child_session_id: SessionId::new(),
            summary: "done".into(),
        }),
        T::AgentFailed => P::AgentFailed(AgentFailedPayload {
            delegation_id: DelegationId::new(),
            child_session_id: SessionId::new(),
            error: error(),
        }),
        T::ProcessStarted => P::ProcessStarted(ProcessStartedPayload {
            process_id: ProcessId::new(),
            command: "cargo".into(),
            arguments: vec!["watch".into()],
            working_directory: "/w".into(),
            pid: Some(1234),
        }),
        T::ProcessOutput => P::ProcessOutput(ProcessOutputPayload {
            process_id: ProcessId::new(),
            stream: OutputStream::Stdout,
            chunk_index: 7,
            text: "compiling".into(),
        }),
        T::ProcessExited => P::ProcessExited(ProcessExitedPayload {
            process_id: ProcessId::new(),
            exit_code: 0,
        }),
        T::ProcessTerminated => P::ProcessTerminated(ProcessTerminatedPayload {
            process_id: ProcessId::new(),
            signal: Some(15),
        }),
        T::ProcessFailed => P::ProcessFailed(ProcessFailedPayload {
            process_id: ProcessId::new(),
            error: error(),
        }),
    }
}

fn resolved() -> PermissionResolvedPayload {
    let approval_id = ApprovalId::new();
    PermissionResolvedPayload {
        approval_id,
        decisions: vec![ApprovalDecision {
            approval_id,
            decided_by: UserId::new(),
            client_id: None,
            decision: DecisionKind::Approve,
            reason: Some("ok".into()),
            decided_at: ts(),
        }],
    }
}

fn envelope(t: EventType, seq: u64, uuid_bits: u128) -> Event {
    let new = NewEvent::new(
        SessionId::from_uuid(uuid::Uuid::from_u128(uuid_bits)),
        sample(t),
        CorrelationId::new(),
        CausationId::new(),
        ts(),
    )
    .unwrap()
    .with_turn(TurnId::new())
    .with_runtime(RuntimeId::new(), Generation::new(2).unwrap());
    Event::from_new(new, Sequence::new(seq).unwrap())
}

#[test]
fn every_event_type_has_a_sample_that_roundtrips() {
    for &t in EventType::ALL {
        let ev = envelope(t, 5, 1);
        assert_eq!(ev.payload().event_type(), Some(t));
        let json = serde_json::to_string(&ev).unwrap();
        let back: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ev, "roundtrip failed for {t}");
        assert!(!back.is_opaque());
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["event_type"], t.as_str());
        assert_eq!(v["schema_version"], CURRENT_SCHEMA_VERSION);
        // Bodies are JSON objects so additive evolution is possible.
        assert!(v["payload"].is_object(), "{t} payload is not an object");
    }
}

#[test]
fn new_event_roundtrips_without_sequence() {
    for &t in EventType::ALL {
        let ev = envelope(t, 1, 1);
        let new = ev.envelope.clone();
        let json = serde_json::to_string(&new).unwrap();
        assert!(!json.contains("\"sequence\""));
        assert_eq!(serde_json::from_str::<NewEvent>(&json).unwrap(), new);
    }
}

#[test]
fn reasoning_cannot_be_smuggled_as_a_known_payload() {
    // The only reasoning-related content is the item kind `reasoning_summary`.
    for &t in EventType::ALL {
        let v = serde_json::to_string(&sample(t).to_value().unwrap()).unwrap();
        assert!(
            !v.contains("chain_of_thought") && !v.contains("raw_reasoning"),
            "{t}"
        );
    }
    assert!(serde_json::from_str::<ItemKind>("\"reasoning\"").is_err());
}

proptest! {
    #[test]
    fn event_type_string_roundtrip(idx in 0..EventType::ALL.len()) {
        let t = EventType::ALL[idx];
        prop_assert_eq!(t.as_str().parse::<EventType>().unwrap(), t);
        prop_assert_eq!(t.to_string().parse::<EventKind>().unwrap(), EventKind::Known(t));
        let json = serde_json::to_string(&t).unwrap();
        prop_assert_eq!(serde_json::from_str::<EventType>(&json).unwrap(), t);
    }

    #[test]
    fn arbitrary_strings_never_panic_event_type(s in ".{0,60}") {
        let known = s.parse::<EventType>().is_ok();
        let kind = s.parse::<EventKind>();
        if known {
            prop_assert!(matches!(kind, Ok(EventKind::Known(_))));
        }
        if let Ok(EventKind::Unknown(u)) = kind {
            prop_assert_eq!(u, s);
        }
    }

    #[test]
    fn envelope_roundtrips_for_any_type_sequence_and_session(
        idx in 0..EventType::ALL.len(),
        seq in 1u64..u64::MAX,
        bits in any::<u128>(),
    ) {
        let ev = envelope(EventType::ALL[idx], seq, bits);
        let json = serde_json::to_string(&ev).unwrap();
        let back: Event = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(back, ev);
    }

    #[test]
    fn unknown_types_and_extra_fields_deserialize(
        name in "[a-z][a-z0-9_]{0,10}(\\.[a-z][a-z0-9_]{0,10}){1,3}",
        version in 1u32..10,
        extra_key in "[a-z]{3,8}",
        extra_val in any::<i64>(),
        body in proptest::collection::btree_map("[a-z]{1,6}", any::<i32>(), 0..5),
    ) {
        prop_assume!(name.parse::<EventType>().is_err());
        let payload = json!(body);
        let mut raw = json!({
            "event_id": EventId::new(),
            "event_type": name,
            "schema_version": version,
            "sequence": 12,
            "session_id": SessionId::new(),
            "timestamp": "2026-12-01T10:00:00Z",
            "correlation_id": CorrelationId::new(),
            "causation_id": CausationId::new(),
            "payload": payload,
        });
        raw[extra_key.as_str()] = json!(extra_val);
        // Skip the astronomically unlikely collision with a real field name.
        prop_assume!(!["payload", "sequence"].contains(&extra_key.as_str()));
        let ev: Event = serde_json::from_value(raw.clone()).unwrap();
        prop_assert!(ev.is_opaque());
        prop_assert_eq!(ev.event_type().as_str(), name.as_str());
        let again = serde_json::to_value(&ev).unwrap();
        prop_assert_eq!(&again["payload"], &raw["payload"]);
        prop_assert_eq!(again["schema_version"].as_u64(), Some(u64::from(version)));
    }

    #[test]
    fn known_types_with_future_versions_stay_opaque(
        idx in 0..EventType::ALL.len(),
        future in 2u32..50,
        junk in proptest::collection::btree_map("[a-z]{1,6}", any::<i32>(), 0..5),
    ) {
        let t = EventType::ALL[idx];
        let raw = json!({
            "event_id": EventId::new(),
            "event_type": t.as_str(),
            "schema_version": future,
            "sequence": 1,
            "session_id": SessionId::new(),
            "timestamp": "2026-12-01T10:00:00Z",
            "correlation_id": CorrelationId::new(),
            "causation_id": CausationId::new(),
            "payload": junk,
        });
        let ev: Event = serde_json::from_value(raw).unwrap();
        prop_assert!(ev.is_opaque());
        prop_assert_eq!(ev.event_type().known(), Some(t));
    }

    #[test]
    fn extra_fields_in_known_payloads_are_ignored(
        idx in 0..EventType::ALL.len(),
        extra in "[a-z]{12,16}",
    ) {
        let t = EventType::ALL[idx];
        let ev = envelope(t, 3, 7);
        let mut v = serde_json::to_value(&ev).unwrap();
        v["payload"][extra.as_str()] = json!({"added": "later"});
        v["another_envelope_field"] = json!(true);
        let back: Event = serde_json::from_value(v).unwrap();
        prop_assert_eq!(back, ev);
    }

    #[test]
    fn replay_resolution_and_gap_detection_agree(
        head in 1u64..300,
        after in proptest::option::of(0u64..300),
    ) {
        let after = after.filter(|a| *a >= 1).map(|a| Sequence::new(a).unwrap());
        let head_s = Sequence::new(head).unwrap();
        match resolve_cursor(after, Some(Sequence::FIRST), Some(head_s)) {
            CursorResolution::Replay { from } => {
                // The first replayed event never reports a gap for this cursor.
                prop_assert_eq!(detect_gap(after, from), None);
                prop_assert!(from <= head_s);
            }
            CursorResolution::UpToDate => prop_assert_eq!(after, Some(head_s)),
            CursorResolution::Invalid { .. } => prop_assert!(after.is_some_and(|a| a > head_s)),
            CursorResolution::SnapshotRequired { .. } => prop_assert!(false, "nothing compacted"),
        }
    }
}

#[test]
fn gap_variants_are_distinguishable() {
    let s = |n| Sequence::new(n).unwrap();
    assert!(matches!(
        detect_gap(Some(s(1)), s(4)),
        Some(Gap::Missing { .. })
    ));
    assert!(matches!(
        detect_gap(Some(s(4)), s(2)),
        Some(Gap::AlreadySeen { .. })
    ));
    let c = EventCursor {
        session_id: SessionId::new(),
        sequence: s(3),
    };
    assert_eq!(c.to_string().parse::<EventCursor>().unwrap(), c);
}
