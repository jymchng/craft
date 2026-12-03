#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers outside #[test] fns
//! Public-API tests of the event model: one sample payload per event type,
//! envelope serde roundtrips, forward compatibility and replay properties.

use chrono::{DateTime, TimeZone, Utc};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    ApprovalDecision, ApprovalRule, ArtifactRef, ClaimCheckResult, ClaimKind, DecisionKind,
    DivergenceKind, ErrorInfo, ExecutionKind, ExecutionMode, FinishReason, ItemKind, ItemPayload,
    LinkRelation, MemoryActor, MemoryClaim, MemoryName, MemoryScope, MemoryType,
    PermissionCategory, PermissionMode, PolicyEffect, ProviderUsage, ReplayMode, ResourceUsage,
    RetryReason, RiskLevel, StatusUpdatePayload, TokenUsage, TranscriptEntryKind,
};
use craft_domain::events::payloads::*;
use craft_domain::events::{
    CURRENT_SCHEMA_VERSION, CursorResolution, Event, EventCursor, EventKind, EventPayload,
    EventType, Gap, NewEvent, detect_gap, resolve_cursor,
};
use craft_domain::ids::*;
use craft_domain::names::{AgentId, ModelId, ProviderId, ToolId};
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
        phase: None,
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
            approval: None,
        }),
        T::PermissionApproved => P::PermissionApproved(resolved()),
        T::PermissionRejected => P::PermissionRejected(resolved()),
        T::PermissionExpired => P::PermissionExpired(PermissionExpiredPayload {
            approval_id: ApprovalId::new(),
            expired_at: ts(),
            approval: None,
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
            tool_call_count: None,
            last_tool: None,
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
        _ => sample_prd04(t),
    }
}

fn usage() -> ProviderUsage {
    ProviderUsage::reported(TokenUsage {
        input_tokens: 10,
        output_tokens: 20,
        ..Default::default()
    })
}

fn lease() -> WorkerLeasePayload {
    WorkerLeasePayload {
        worker_id: WorkerId::new(),
        runtime_id: RuntimeId::new(),
        generation: Generation::new(2).unwrap(),
        expires_at: ts(),
    }
}

/// Samples for the PRD 04 additions. The exhaustive match (no wildcard) makes
/// adding an `EventType` without a sample a compile error; the original 50
/// types are routed to `sample` above.
fn memory_scope() -> MemoryScopeRef {
    MemoryScopeRef::from(&MemoryScope::Project {
        project_id: ProjectId::new(),
    })
}

fn memory_changed() -> MemoryChangedPayload {
    MemoryChangedPayload {
        memory_id: MemoryId::new(),
        revision: 2,
        scope: memory_scope(),
        name: MemoryName::new("build-command").unwrap(),
        memory_type: MemoryType::Project,
        change_seq: 11,
        actor: MemoryActor::Model,
        tool_execution_id: Some(ToolExecutionId::new()),
        tainted_by: vec![ToolId::new("http.fetch").unwrap()],
        from_revision: None,
    }
}

fn sample_prd04(t: EventType) -> EventPayload {
    use EventPayload as P;
    use EventType as T;
    match t {
        T::ExecutionCreated => P::ExecutionCreated(ExecutionCreatedPayload {
            execution_id: ExecutionId::new(),
            kind: ExecutionKind::Retry,
            parent_execution_id: Some(ExecutionId::new()),
            runtime_version: "0.1.0".into(),
        }),
        T::ExecutionStarted => P::ExecutionStarted(ExecutionRefPayload {
            execution_id: ExecutionId::new(),
        }),
        T::ExecutionCompleted => P::ExecutionCompleted(ExecutionRefPayload {
            execution_id: ExecutionId::new(),
        }),
        T::ExecutionFailed => P::ExecutionFailed(ExecutionFailedPayload {
            execution_id: ExecutionId::new(),
            error: error(),
        }),
        T::ExecutionInterrupted => P::ExecutionInterrupted(ExecutionInterruptedPayload {
            execution_id: ExecutionId::new(),
            reason: Some("worker_lost".into()),
        }),
        T::ExecutionRetried => P::ExecutionRetried(ExecutionRetriedPayload {
            execution_id: ExecutionId::new(),
            previous_execution_id: ExecutionId::new(),
            reason: None,
        }),
        T::ExecutionRecovered => P::ExecutionRecovered(ExecutionRecoveredPayload {
            execution_id: ExecutionId::new(),
            checkpoint_id: Some(CheckpointId::new()),
            operations_requiring_intervention: 1,
        }),
        T::ExecutionBranched => P::ExecutionBranched(ExecutionBranchedPayload {
            execution_id: ExecutionId::new(),
            source_execution_id: ExecutionId::new(),
            source_checkpoint_id: Some(CheckpointId::new()),
            source_sequence: Some(Sequence::new(9).unwrap()),
        }),
        T::MessageCreated => P::MessageCreated(MessageCreatedPayload {
            message_id: ItemId::new(),
            kind: ItemKind::AssistantMessage,
            entry_kind: TranscriptEntryKind::AssistantMessage,
            turn_id: TurnId::new(),
            execution_id: Some(ExecutionId::new()),
            agent_id: Some(AgentId::new("coder").unwrap()),
        }),
        T::MessageUpdated => P::MessageUpdated(MessageUpdatedPayload {
            message_id: ItemId::new(),
            through_delta_index: 12,
            chars: 480,
        }),
        T::MessageFinalized => P::MessageFinalized(MessageFinalizedPayload {
            message_id: ItemId::new(),
            content_artifact: Some(ArtifactRef::new(ArtifactId::new())),
        }),
        T::MessageRedacted => P::MessageRedacted(MessageRedactedPayload {
            message_id: ItemId::new(),
            redaction_id: RedactionId::new(),
        }),
        T::ProviderInvocationStarted => {
            P::ProviderInvocationStarted(ProviderInvocationStartedPayload {
                invocation_id: ProviderInvocationId::new(),
                execution_id: ExecutionId::new(),
                provider_id: ProviderId::new("anthropic").unwrap(),
                model_id: ModelId::new("claude-x").unwrap(),
                attempt: 2,
                original_invocation_id: Some(ProviderInvocationId::new()),
            })
        }
        T::ProviderInvocationCompleted => {
            P::ProviderInvocationCompleted(ProviderInvocationCompletedPayload {
                invocation_id: ProviderInvocationId::new(),
                finish_reason: FinishReason::Stop,
                usage: usage(),
                latency_ms: 900,
                time_to_first_token_ms: Some(120),
            })
        }
        T::ProviderInvocationFailed => {
            P::ProviderInvocationFailed(ProviderInvocationFailedPayload {
                invocation_id: ProviderInvocationId::new(),
                error: error(),
                http_status: Some(429),
                attempt: 1,
            })
        }
        T::ProviderInvocationCancelled => {
            P::ProviderInvocationCancelled(ProviderInvocationCancelledPayload {
                invocation_id: ProviderInvocationId::new(),
                reason: Some("user".into()),
            })
        }
        T::ProviderRequestPrepared => P::ProviderRequestPrepared(ProviderRequestPreparedPayload {
            invocation_id: ProviderInvocationId::new(),
            normalized_request: Some(ArtifactRef::new(ArtifactId::new())),
            message_count: 4,
            tool_count: 9,
        }),
        T::ProviderRequestSent => P::ProviderRequestSent(ProviderRequestSentPayload {
            invocation_id: ProviderInvocationId::new(),
            endpoint_id: Some("messages".into()),
        }),
        T::ProviderFirstToken => P::ProviderFirstToken(ProviderFirstTokenPayload {
            invocation_id: ProviderInvocationId::new(),
            time_to_first_token_ms: 250,
        }),
        T::ProviderRetryScheduled => P::ProviderRetryScheduled(ProviderRetryScheduledPayload {
            failed_invocation_id: ProviderInvocationId::new(),
            original_invocation_id: ProviderInvocationId::new(),
            next_attempt: 2,
            reason: RetryReason::RateLimited,
            policy: "exponential".into(),
            backoff_ms: 500,
        }),
        T::ToolExecutionCancelled => P::ToolExecutionCancelled(ToolExecutionCancelledPayload {
            tool_execution_id: ToolExecutionId::new(),
            reason: Some("turn cancelled".into()),
        }),
        T::PermissionEvaluated => P::PermissionEvaluated(PermissionEvaluatedPayload {
            tool_execution_id: Some(ToolExecutionId::new()),
            category: PermissionCategory::ShellExecution,
            decision: PolicyEffect::Ask,
            policy_id: Some(PolicyId::new()),
            risk: Some(RiskLevel::High),
            reason: Some("no matching allow policy".into()),
            requires_approval: true,
        }),
        T::WorkerAssigned => P::WorkerAssigned(WorkerAssignedPayload {
            worker_id: WorkerId::new(),
            runtime_id: RuntimeId::new(),
            generation: Generation::INITIAL,
        }),
        T::WorkerLeaseAcquired => P::WorkerLeaseAcquired(lease()),
        T::WorkerLeaseRenewed => P::WorkerLeaseRenewed(lease()),
        T::WorkerLeaseExpired => P::WorkerLeaseExpired(lease()),
        T::WorkerLost => P::WorkerLost(WorkerLostPayload {
            worker_id: WorkerId::new(),
            runtime_id: Some(RuntimeId::new()),
            last_heartbeat_at: Some(ts()),
            reason: Some("heartbeat timeout".into()),
        }),
        T::WorkerRecovered => P::WorkerRecovered(WorkerRecoveredPayload {
            worker_id: WorkerId::new(),
            runtime_id: None,
        }),
        T::CheckpointCreated => P::CheckpointCreated(CheckpointCreatedPayload {
            checkpoint_id: CheckpointId::new(),
            event_sequence: Sequence::new(100).unwrap(),
            content_hash: Some("a".repeat(64)),
            execution_id: Some(ExecutionId::new()),
        }),
        T::CheckpointRestored => P::CheckpointRestored(CheckpointRestoredPayload {
            checkpoint_id: CheckpointId::new(),
            event_sequence: Sequence::new(100).unwrap(),
            execution_id: None,
            agent_execution_id: None,
        }),
        T::ReplayCreated => P::ReplayCreated(ReplayCreatedPayload {
            replay_id: ReplayId::new(),
            mode: ReplayMode::DeterministicSimulation,
            source_execution_id: ExecutionId::new(),
            source_event_sequence: Sequence::new(42).unwrap(),
            may_cause_external_side_effects: false,
        }),
        T::ReplayStarted => P::ReplayStarted(ReplayStartedPayload {
            replay_id: ReplayId::new(),
            target_execution_id: Some(ExecutionId::new()),
        }),
        T::ReplayCompleted => P::ReplayCompleted(ReplayCompletedPayload {
            replay_id: ReplayId::new(),
            divergence_count: 2,
        }),
        T::ReplayFailed => P::ReplayFailed(ReplayFailedPayload {
            replay_id: ReplayId::new(),
            error: ErrorInfo::new("replay.cancelled", "user"),
        }),
        T::ReplayDiverged => P::ReplayDiverged(ReplayDivergedPayload {
            replay_id: ReplayId::new(),
            kind: DivergenceKind::ToolCallSequence,
            source_sequence: Some(Sequence::new(7).unwrap()),
            replay_sequence: Some(Sequence::new(7).unwrap()),
            description: "different tool order".into(),
            divergence: None,
        }),
        T::SessionPermissionModeChanged => {
            P::SessionPermissionModeChanged(SessionPermissionModeChangedPayload {
                from: PermissionMode::Default,
                to: PermissionMode::Plan,
                changed_by: Some(UserId::new()),
                reason: Some("review first".into()),
            })
        }
        T::SessionRewound => P::SessionRewound(SessionRewoundPayload {
            rewind_id: "rwd_1".into(),
            to_turn_id: TurnId::new(),
            boundary: RewindBoundary::Before,
            mode: RewindMode::Both,
            forked_session_id: Some(SessionId::new()),
            files_restored: 2,
            conflicts: 0,
            forced: false,
        }),
        T::FilesRestored => P::FilesRestored(FilesRestoredPayload {
            rewind_id: "rwd_1".into(),
            to_turn_id: TurnId::new(),
            files: vec![RestoredFile {
                path: "src/main.rs".into(),
                action: FileRestoreAction::Rewritten,
            }],
            omitted: 0,
            not_restorable: 0,
            forced_conflicts: 0,
            shell_caveat: false,
        }),
        T::SnapshotPruned => P::SnapshotPruned(SnapshotPrunedPayload {
            turn_ids: vec![TurnId::new()],
            snapshots: 1,
            bytes: 10,
            reason: SnapshotPruneReason::ByteLimit,
        }),
        T::ProcessBackgrounded => P::ProcessBackgrounded(ProcessBackgroundedPayload {
            process_id: ProcessId::new(),
            tool_execution_id: Some(ToolExecutionId::new()),
            description: "run the tests".into(),
            promoted: true,
        }),
        T::MonitorStarted => P::MonitorStarted(MonitorStartedPayload {
            process_id: ProcessId::new(),
            tool_execution_id: None,
            description: "ticker".into(),
            command: "bash ticker.sh".into(),
            timeout_ms: 60_000,
            filter: Some("tick".into()),
            wake: true,
        }),
        T::MonitorOutput => P::MonitorOutput(MonitorOutputPayload {
            process_id: ProcessId::new(),
            batch_index: 1,
            line_count: 2,
            truncated_lines: 0,
            text: "tick 1\ntick 2\n".into(),
        }),
        T::MonitorEnded => P::MonitorEnded(MonitorEndedPayload {
            process_id: ProcessId::new(),
            reason: MonitorEndReason::Failed,
            exit_code: Some(3),
            events_delivered: 2,
            message: "Monitor \"ticker\" script failed (exit 3)".into(),
        }),
        T::MessageSent => P::MessageSent(MessageSentPayload {
            message_id: ItemId::new(),
            from: craft_domain::entities::MessageSender {
                kind: craft_domain::entities::SenderKind::Agent,
                session_id: Some(SessionId::new()),
                name: "alpha".into(),
            },
            to_session_id: SessionId::new(),
            turn_id: TurnId::new(),
            outcome: craft_domain::entities::DeliveryOutcome::Resumed,
            reply_to: Some(ItemId::new()),
        }),
        T::MessageDelivered => P::MessageDelivered(MessageDeliveredPayload {
            message_id: ItemId::new(),
            from_session_id: Some(SessionId::new()),
            delivered_at: ts(),
        }),
        T::MessageIdleWatchSubscribed => {
            P::MessageIdleWatchSubscribed(IdleWatchSubscribedPayload {
                watch_id: "w1".into(),
                subscriber_session_id: SessionId::new(),
                target_session_id: SessionId::new(),
                expires_at: ts(),
            })
        }
        T::MessageIdleWatchFired => P::MessageIdleWatchFired(IdleWatchFiredPayload {
            watch_id: "w1".into(),
            subscriber_session_id: SessionId::new(),
            target_session_id: SessionId::new(),
            reason: IdleWatchEnd::Idle,
            notice_message_id: Some(ItemId::new()),
        }),
        T::MemorySaved | T::MemoryUpdated | T::MemoryDeleted | T::MemoryRestored => {
            let p = memory_changed();
            match t {
                T::MemorySaved => P::MemorySaved(p),
                T::MemoryUpdated => P::MemoryUpdated(p),
                T::MemoryDeleted => P::MemoryDeleted(p),
                _ => P::MemoryRestored(p.restored_from(1)),
            }
        }
        T::MemoryLinked => P::MemoryLinked(MemoryLinkedPayload {
            memory_id: MemoryId::new(),
            revision: 3,
            scope: memory_scope(),
            name: MemoryName::new("build-command").unwrap(),
            to: MemoryName::new("deploy").unwrap(),
            relation: LinkRelation::Supersedes,
            added: true,
            change_seq: 12,
            actor: MemoryActor::Model,
        }),
        T::MemoryRecalled => P::MemoryRecalled(MemoryRecalledPayload {
            trigger: MemoryRecallTrigger::Auto,
            hits: vec![MemoryRecallHit {
                memory_id: MemoryId::new(),
                revision: 2,
                score: 1.5,
            }],
            memory_watermark: 40,
        }),
        T::MemoryClaimFailed => P::MemoryClaimFailed(MemoryClaimFailedPayload {
            memory_id: MemoryId::new(),
            revision: 2,
            name: MemoryName::new("build-command").unwrap(),
            claim: MemoryClaim::new(ClaimKind::Path, "scripts/build.sh").unwrap(),
            result: ClaimCheckResult::Missing,
        }),
        // The original 50 types are handled by `sample`.
        T::SessionCreated
        | T::SessionUpdated
        | T::SessionArchived
        | T::SessionDeleted
        | T::SessionForked
        | T::SessionStatusChanged
        | T::SessionExecutionModeChanged
        | T::SessionAttached
        | T::SessionDetached
        | T::TurnCreated
        | T::TurnQueued
        | T::TurnStarted
        | T::TurnCompleted
        | T::TurnFailed
        | T::TurnInterrupted
        | T::TurnCancelled
        | T::ItemCreated
        | T::ItemStarted
        | T::ItemUpdated
        | T::ItemCompleted
        | T::ItemFailed
        | T::ItemCancelled
        | T::ItemDelta
        | T::RuntimeCreated
        | T::RuntimeStarted
        | T::RuntimeHeartbeat
        | T::RuntimeStalled
        | T::RuntimeRecovering
        | T::RuntimeRestarted
        | T::RuntimeTerminated
        | T::RuntimeFailed
        | T::ToolExecutionStarted
        | T::ToolExecutionOutput
        | T::ToolExecutionCompleted
        | T::ToolExecutionFailed
        | T::PermissionRequested
        | T::PermissionApproved
        | T::PermissionRejected
        | T::PermissionExpired
        | T::AgentSpawned
        | T::AgentDelegated
        | T::AgentStarted
        | T::AgentProgress
        | T::AgentCompleted
        | T::AgentFailed
        | T::ProcessStarted
        | T::ProcessOutput
        | T::ProcessExited
        | T::ProcessTerminated
        | T::ProcessFailed => sample(t),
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
        approval: None,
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

// ---- PRD 04 envelope additions -------------------------------------------

fn raw_event(extra: serde_json::Value) -> serde_json::Value {
    let mut v = json!({
        "event_id": EventId::new(),
        "event_type": "turn.queued",
        "schema_version": 1,
        "sequence": 3,
        "session_id": SessionId::new(),
        "correlation_id": CorrelationId::new(),
        "causation_id": CausationId::new(),
        "payload": {}
    });
    v.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    v
}

#[test]
fn legacy_events_without_recorded_at_default_to_their_timestamp() {
    let ev: Event =
        serde_json::from_value(raw_event(json!({"timestamp": "2026-12-01T10:00:00Z"}))).unwrap();
    assert_eq!(ev.occurred_at(), ts());
    assert_eq!(ev.recorded_at(), ts());
    assert!(ev.envelope.trace_id.is_none() && ev.envelope.execution_id.is_none());
}

#[test]
fn occurred_at_and_recorded_at_are_distinct_and_survive_roundtrip() {
    let occurred = ts();
    let recorded = occurred + chrono::Duration::milliseconds(750);
    let new = NewEvent::new(
        SessionId::new(),
        sample(EventType::TurnQueued),
        CorrelationId::new(),
        CausationId::new(),
        occurred,
    )
    .unwrap()
    .with_execution(ExecutionId::new())
    .with_trace(
        craft_domain::trace::TraceId::new(),
        craft_domain::trace::SpanId::new(),
    );
    let ev = Event::persisted(new, Sequence::new(4).unwrap(), recorded);
    let v = serde_json::to_value(&ev).unwrap();
    assert_eq!(v["occurred_at"], v["timestamp"]);
    assert_ne!(v["recorded_at"], v["occurred_at"]);
    assert_eq!(v["trace_id"].as_str().unwrap().len(), 32);
    assert_eq!(v["span_id"].as_str().unwrap().len(), 16);
    assert!(v["execution_id"].as_str().unwrap().starts_with("exn_"));
    let back: Event = serde_json::from_value(v).unwrap();
    assert_eq!(back, ev);
    assert_eq!(back.occurred_at(), occurred);
    assert_eq!(back.recorded_at(), recorded);
    // A producer-side event never carries recorded_at.
    let nv = serde_json::to_value(&ev.envelope).unwrap();
    assert!(nv.get("recorded_at").is_none());
}

#[test]
fn occurred_at_wins_over_legacy_timestamp_and_one_of_them_is_required() {
    let ev: Event = serde_json::from_value(raw_event(json!({
        "timestamp": "2026-12-01T10:00:00Z",
        "occurred_at": "2026-12-01T09:59:59Z",
        "recorded_at": "2026-12-01T10:00:01Z"
    })))
    .unwrap();
    assert_eq!(ev.occurred_at(), ts() - chrono::Duration::seconds(1));
    assert_eq!(ev.recorded_at(), ts() + chrono::Duration::seconds(1));
    // Only the new name is also fine.
    assert!(
        serde_json::from_value::<Event>(raw_event(json!({"occurred_at": "2026-12-01T10:00:00Z"})))
            .is_ok()
    );
    assert!(serde_json::from_value::<Event>(raw_event(json!({}))).is_err());
}

#[test]
fn telemetry_only_events_are_not_persistable() {
    let hb = NewEvent::new(
        SessionId::new(),
        sample(EventType::RuntimeHeartbeat),
        CorrelationId::new(),
        CausationId::new(),
        ts(),
    )
    .unwrap();
    assert!(!hb.is_persistable());
    let delta = NewEvent::new(
        SessionId::new(),
        sample(EventType::ItemDelta),
        CorrelationId::new(),
        CausationId::new(),
        ts(),
    )
    .unwrap();
    assert!(delta.is_persistable());
}

#[test]
fn span_without_trace_is_invalid() {
    let mut e = NewEvent::new(
        SessionId::new(),
        sample(EventType::TurnQueued),
        CorrelationId::new(),
        CausationId::new(),
        ts(),
    )
    .unwrap();
    e.span_id = Some(craft_domain::trace::SpanId::new());
    assert!(e.validate().is_err());
    e.trace_id = Some(craft_domain::trace::TraceId::new());
    assert!(e.validate().is_ok());
}

/// Writes the fixture files that do not exist yet. The `historical/` set is
/// the frozen v1 shape written by builds *before* PRD 04 (no `occurred_at`,
/// `recorded_at`, `execution_id`, trace fields) and must **not** be
/// regenerated once committed; existing files are never overwritten. The
/// `v1_prd04/` set covers the PRD 04 additions, `v1_background/` the
/// background-work (WP5) additions.
///
/// `cargo test -p craft-domain --test event_envelope -- --ignored write_fixtures`
#[test]
#[ignore = "writes fixture files; run manually"]
fn write_fixtures() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (i, &t) in EventType::ALL.iter().enumerate() {
        let ev = envelope(t, 5, 0x0192_6f1c_3b7a_7d2e_8c11_5a4b_9e0f_7d21 + i as u128);
        let mut v = serde_json::to_value(&ev).unwrap();
        let dir = if i < 50 {
            let o = v.as_object_mut().unwrap();
            for k in [
                "occurred_at",
                "recorded_at",
                "execution_id",
                "trace_id",
                "span_id",
            ] {
                o.remove(k);
            }
            "historical"
        } else if i < 85 {
            "v1_prd04"
        } else {
            "v1_background"
        };
        let dir = root.join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{}.json", t.as_str()));
        if file.exists() {
            continue;
        }
        std::fs::write(file, serde_json::to_string_pretty(&v).unwrap() + "\n").unwrap();
    }
}
