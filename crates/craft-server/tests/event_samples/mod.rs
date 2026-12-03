//! One representative domain payload per event type, for the wire
//! conformance tests.
//!
//! `sample` is an exhaustive `match` over the domain catalog (`sample` for the
//! original types, `sample_prd04` for the PRD 04 and background-work
//! additions): adding an
//! `EventType` without a sample here is a compile error, so a new event type
//! cannot reach the wire untested. Kept in step with the same helper in
//! `crates/craft-domain/tests/event_envelope.rs`, which is not public.

#![allow(dead_code, unused_imports, clippy::unwrap_used, clippy::expect_used)]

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
use craft_domain::events::{EventPayload, EventType};
use craft_domain::ids::*;
use craft_domain::names::{AgentId, ModelId, ProviderId, ToolId};
use craft_domain::state::SessionStatus;
use craft_domain::{Generation, Ordinal, Sequence};
use serde_json::json;

pub fn ts() -> DateTime<Utc> {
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
pub fn sample(t: EventType) -> EventPayload {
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
pub fn sample_prd04(t: EventType) -> EventPayload {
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
            not_restorable: 1,
            forced_conflicts: 0,
            shell_caveat: true,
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
            outcome: craft_domain::entities::DeliveryOutcome::Queued,
            reply_to: None,
        }),
        T::MessageDelivered => P::MessageDelivered(MessageDeliveredPayload {
            message_id: ItemId::new(),
            from_session_id: Some(SessionId::new()),
            delivered_at: Utc.with_ymd_and_hms(2026, 12, 2, 7, 48, 0).unwrap(),
        }),
        T::MessageIdleWatchSubscribed => {
            P::MessageIdleWatchSubscribed(IdleWatchSubscribedPayload {
                watch_id: "w1".into(),
                subscriber_session_id: SessionId::new(),
                target_session_id: SessionId::new(),
                expires_at: Utc.with_ymd_and_hms(2026, 12, 2, 19, 48, 0).unwrap(),
            })
        }
        T::MessageIdleWatchFired => P::MessageIdleWatchFired(IdleWatchFiredPayload {
            watch_id: "w1".into(),
            subscriber_session_id: SessionId::new(),
            target_session_id: SessionId::new(),
            reason: IdleWatchEnd::Idle,
            notice_message_id: Some(ItemId::new()),
        }),
        T::SnapshotPruned => P::SnapshotPruned(SnapshotPrunedPayload {
            turn_ids: vec![TurnId::new()],
            snapshots: 3,
            bytes: 1024,
            reason: SnapshotPruneReason::TurnLimit,
        }),
        T::MemorySaved | T::MemoryUpdated | T::MemoryDeleted | T::MemoryRestored => {
            let p = MemoryChangedPayload {
                memory_id: MemoryId::new(),
                revision: 2,
                scope: MemoryScopeRef::from(&MemoryScope::Project {
                    project_id: ProjectId::new(),
                }),
                name: MemoryName::new("build-command").unwrap(),
                memory_type: MemoryType::Project,
                change_seq: 11,
                actor: MemoryActor::Model,
                tool_execution_id: Some(ToolExecutionId::new()),
                tainted_by: vec![ToolId::new("http.fetch").unwrap()],
                from_revision: None,
            };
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
            scope: MemoryScopeRef::from(&MemoryScope::User {
                user_id: UserId::new(),
            }),
            name: MemoryName::new("build-command").unwrap(),
            to: MemoryName::new("deploy").unwrap(),
            relation: LinkRelation::Contradicts,
            added: false,
            change_seq: 12,
            actor: MemoryActor::User,
        }),
        T::MemoryRecalled => P::MemoryRecalled(MemoryRecalledPayload {
            trigger: MemoryRecallTrigger::Tool,
            hits: vec![MemoryRecallHit {
                memory_id: MemoryId::new(),
                revision: 2,
                score: 0.75,
            }],
            memory_watermark: 40,
        }),
        T::MemoryClaimFailed => P::MemoryClaimFailed(MemoryClaimFailedPayload {
            memory_id: MemoryId::new(),
            revision: 2,
            name: MemoryName::new("build-command").unwrap(),
            claim: MemoryClaim::new(ClaimKind::Path, "scripts/build.sh").unwrap(),
            result: ClaimCheckResult::OutsideWorkspace,
        }),
        T::ReplayDiverged => P::ReplayDiverged(ReplayDivergedPayload {
            replay_id: ReplayId::new(),
            kind: DivergenceKind::ToolCallSequence,
            source_sequence: Some(Sequence::new(7).unwrap()),
            replay_sequence: Some(Sequence::new(7).unwrap()),
            description: "different tool order".into(),
            divergence: None,
        }),
        // craft additions after PRD 04.
        T::SessionPermissionModeChanged => {
            P::SessionPermissionModeChanged(SessionPermissionModeChangedPayload {
                from: PermissionMode::Default,
                to: PermissionMode::Plan,
                changed_by: Some(UserId::new()),
                reason: Some("read-only review".into()),
            })
        }
        // ---- background work (WP5) ----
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
