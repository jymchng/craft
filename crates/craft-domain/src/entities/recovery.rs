//! Incomplete-operation classification for recovery (PRD 04 §10.5).
//!
//! After a daemon or worker restart the recovery manager finds operations that
//! were started but whose completion was never recorded. [`classify_incomplete`]
//! decides what may be done with each one. The central safety rule:
//!
//! > An operation that may have changed the outside world
//! > ([`SideEffectClass::SideEffecting`], [`SideEffectClass::Irreversible`] or
//! > [`SideEffectClass::Unknown`]) whose completion is unknown **must never**
//! > be classified [`RecoveryClass::SafelyRetryable`].
//!
//! The platform does not claim to resume arbitrary OS processes: a lost
//! process whose effects cannot be ruled out is `CannotResume` (the work can
//! only be re-planned by a human or a new execution), not "retried".

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::tool::SideEffectClass;
use crate::ids::{
    ApprovalId, CheckpointId, DelegationId, ExecutionId, ItemId, ProcessId, ProviderInvocationId,
    SessionId, ToolExecutionId,
};

/// What kind of work was in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    /// A request to a model provider.
    ProviderRequest,
    /// A tool invocation.
    ToolExecution,
    /// A managed OS process.
    ProcessExecution,
    /// Waiting for an approval decision.
    ApprovalWait,
    /// A streamed message that was not finalized.
    MessageStreaming,
    /// A committed state change whose events were not yet published live.
    EventPublication,
    /// Writing a checkpoint.
    CheckpointWrite,
    /// A delegation to a child session.
    AgentDelegation,
}

impl OperationKind {
    /// Every kind.
    pub const ALL: [OperationKind; 8] = [
        Self::ProviderRequest,
        Self::ToolExecution,
        Self::ProcessExecution,
        Self::ApprovalWait,
        Self::MessageStreaming,
        Self::EventPublication,
        Self::CheckpointWrite,
        Self::AgentDelegation,
    ];

    /// The side-effect class implied by the kind when nothing more specific is
    /// known. Only tool and process executions are `Unknown` by default; the
    /// others act on platform-internal state or on a model API that has no
    /// effect on the workspace.
    #[must_use]
    pub const fn default_side_effect_class(self) -> SideEffectClass {
        match self {
            Self::ToolExecution | Self::ProcessExecution => SideEffectClass::Unknown,
            Self::ProviderRequest | Self::MessageStreaming => SideEffectClass::Recordable,
            Self::ApprovalWait
            | Self::EventPublication
            | Self::CheckpointWrite
            | Self::AgentDelegation => SideEffectClass::PureReadOnly,
        }
    }
}

/// Recovery verdict for an incomplete operation (PRD 04 §10.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryClass {
    /// Running it again cannot cause a harmful duplicate effect.
    SafelyRetryable,
    /// The outcome can be reconstructed from durable records without
    /// re-running anything.
    Reconstructable,
    /// A human must decide (the operation may or may not have taken effect).
    RequiresIntervention,
    /// It cannot be resumed; mark it failed/interrupted and move on.
    CannotResume,
}

/// A durable reference to the in-flight operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum OperationRef {
    /// A provider invocation attempt.
    ProviderInvocation(ProviderInvocationId),
    /// A tool invocation.
    ToolExecution(ToolExecutionId),
    /// A managed process.
    Process(ProcessId),
    /// An approval request.
    Approval(ApprovalId),
    /// A transcript message.
    Message(ItemId),
    /// A checkpoint.
    Checkpoint(CheckpointId),
    /// A delegation.
    Delegation(DelegationId),
}

/// Decide what recovery may do with an operation whose completion was not
/// recorded.
///
/// * `side_effect` -- what the operation does to the outside world. Use
///   [`OperationKind::default_side_effect_class`] when nothing is known.
/// * `has_recorded_result` -- a durable record of the **outcome** already
///   exists (the work finished; only bookkeeping is missing).
///
/// Rules, in order:
/// 1. A recorded outcome means nothing needs re-running: `Reconstructable`.
/// 2. Per kind (see the table in `docs/architecture/session-lifecycle.md`).
/// 3. **Safety override**: if the class may have external effects and no
///    outcome is recorded, a `SafelyRetryable` verdict is downgraded to
///    `RequiresIntervention`.
#[must_use]
pub fn classify_incomplete(
    kind: OperationKind,
    side_effect: SideEffectClass,
    has_recorded_result: bool,
) -> RecoveryClass {
    if has_recorded_result {
        return RecoveryClass::Reconstructable;
    }
    let by_kind = match kind {
        // Tools: retry only when re-running is effect-free.
        OperationKind::ToolExecution => match side_effect {
            SideEffectClass::PureReadOnly
            | SideEffectClass::Deterministic
            | SideEffectClass::Recordable => RecoveryClass::SafelyRetryable,
            SideEffectClass::SideEffecting
            | SideEffectClass::Irreversible
            | SideEffectClass::Unknown => RecoveryClass::RequiresIntervention,
        },
        // A lost OS process cannot be resumed; if it was effect-free it can
        // be started again from scratch.
        OperationKind::ProcessExecution => match side_effect {
            SideEffectClass::PureReadOnly
            | SideEffectClass::Deterministic
            | SideEffectClass::Recordable => RecoveryClass::SafelyRetryable,
            SideEffectClass::SideEffecting
            | SideEffectClass::Irreversible
            | SideEffectClass::Unknown => RecoveryClass::CannotResume,
        },
        // A new attempt record is cheap and has no workspace effect.
        OperationKind::ProviderRequest | OperationKind::CheckpointWrite => {
            RecoveryClass::SafelyRetryable
        }
        // Durable records are enough to rebuild these.
        OperationKind::ApprovalWait
        | OperationKind::MessageStreaming
        | OperationKind::EventPublication
        | OperationKind::AgentDelegation => RecoveryClass::Reconstructable,
    };
    if by_kind == RecoveryClass::SafelyRetryable && side_effect.may_have_external_effects() {
        RecoveryClass::RequiresIntervention
    } else {
        by_kind
    }
}

/// An operation found incomplete during recovery, with its verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncompleteOperation {
    /// Session.
    pub session_id: SessionId,
    /// Logical execution it belongs to.
    #[serde(default)]
    pub execution_id: Option<ExecutionId>,
    /// What kind of work it was.
    pub kind: OperationKind,
    /// Durable reference to the record of the work.
    pub operation: OperationRef,
    /// Side-effect classification used for the verdict.
    pub side_effect_class: SideEffectClass,
    /// Whether the outcome had already been durably recorded.
    pub has_recorded_result: bool,
    /// Verdict.
    pub recovery_class: RecoveryClass,
    /// When recovery detected it.
    pub detected_at: DateTime<Utc>,
    /// Short note for the operator (no secrets).
    #[serde(default)]
    pub note: Option<String>,
}

impl IncompleteOperation {
    /// Classify and record an incomplete operation.
    #[must_use]
    pub fn detect(
        session_id: SessionId,
        execution_id: Option<ExecutionId>,
        kind: OperationKind,
        operation: OperationRef,
        side_effect_class: SideEffectClass,
        has_recorded_result: bool,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            session_id,
            execution_id,
            kind,
            operation,
            side_effect_class,
            has_recorded_result,
            recovery_class: classify_incomplete(kind, side_effect_class, has_recorded_result),
            detected_at: now,
            note: None,
        }
    }

    /// Whether recovery may re-run the operation automatically.
    #[must_use]
    pub const fn may_auto_retry(&self) -> bool {
        matches!(self.recovery_class, RecoveryClass::SafelyRetryable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use proptest::prelude::*;

    #[test]
    fn side_effecting_unknown_completion_is_never_safely_retryable() {
        for kind in OperationKind::ALL {
            for class in SideEffectClass::ALL {
                let verdict = classify_incomplete(kind, class, false);
                if class.may_have_external_effects() {
                    assert_ne!(
                        verdict,
                        RecoveryClass::SafelyRetryable,
                        "{kind:?}/{class:?} must not auto-retry"
                    );
                }
            }
        }
    }

    #[test]
    fn recorded_results_never_need_rerunning() {
        for kind in OperationKind::ALL {
            for class in SideEffectClass::ALL {
                assert_eq!(
                    classify_incomplete(kind, class, true),
                    RecoveryClass::Reconstructable
                );
            }
        }
    }

    #[test]
    fn tool_verdicts() {
        use OperationKind::ToolExecution as T;
        use SideEffectClass::*;
        assert_eq!(
            classify_incomplete(T, PureReadOnly, false),
            RecoveryClass::SafelyRetryable
        );
        assert_eq!(
            classify_incomplete(T, Deterministic, false),
            RecoveryClass::SafelyRetryable
        );
        assert_eq!(
            classify_incomplete(T, Recordable, false),
            RecoveryClass::SafelyRetryable
        );
        assert_eq!(
            classify_incomplete(T, SideEffecting, false),
            RecoveryClass::RequiresIntervention
        );
        assert_eq!(
            classify_incomplete(T, Irreversible, false),
            RecoveryClass::RequiresIntervention
        );
        assert_eq!(
            classify_incomplete(T, Unknown, false),
            RecoveryClass::RequiresIntervention
        );
    }

    #[test]
    fn lost_processes_cannot_be_resumed() {
        use OperationKind::ProcessExecution as P;
        assert_eq!(
            classify_incomplete(P, SideEffectClass::SideEffecting, false),
            RecoveryClass::CannotResume
        );
        assert_eq!(
            classify_incomplete(P, SideEffectClass::Unknown, false),
            RecoveryClass::CannotResume
        );
        assert_eq!(
            classify_incomplete(P, SideEffectClass::PureReadOnly, false),
            RecoveryClass::SafelyRetryable
        );
    }

    #[test]
    fn platform_internal_operations() {
        let d = |k: OperationKind| classify_incomplete(k, k.default_side_effect_class(), false);
        assert_eq!(
            d(OperationKind::ProviderRequest),
            RecoveryClass::SafelyRetryable
        );
        assert_eq!(
            d(OperationKind::CheckpointWrite),
            RecoveryClass::SafelyRetryable
        );
        assert_eq!(
            d(OperationKind::ApprovalWait),
            RecoveryClass::Reconstructable
        );
        assert_eq!(
            d(OperationKind::MessageStreaming),
            RecoveryClass::Reconstructable
        );
        assert_eq!(
            d(OperationKind::EventPublication),
            RecoveryClass::Reconstructable
        );
        assert_eq!(
            d(OperationKind::AgentDelegation),
            RecoveryClass::Reconstructable
        );
        // Tools and processes default to the conservative class.
        assert_eq!(
            d(OperationKind::ToolExecution),
            RecoveryClass::RequiresIntervention
        );
        assert_eq!(
            d(OperationKind::ProcessExecution),
            RecoveryClass::CannotResume
        );
    }

    #[test]
    fn detect_records_the_verdict() {
        let op = IncompleteOperation::detect(
            SessionId::new(),
            None,
            OperationKind::ToolExecution,
            OperationRef::ToolExecution(ToolExecutionId::new()),
            SideEffectClass::SideEffecting,
            false,
            test_epoch(),
        );
        assert_eq!(op.recovery_class, RecoveryClass::RequiresIntervention);
        assert!(!op.may_auto_retry());
        let j = serde_json::to_string(&op).unwrap();
        assert_eq!(serde_json::from_str::<IncompleteOperation>(&j).unwrap(), op);
    }

    fn any_kind() -> impl Strategy<Value = OperationKind> {
        proptest::sample::select(OperationKind::ALL.to_vec())
    }
    fn any_class() -> impl Strategy<Value = SideEffectClass> {
        proptest::sample::select(SideEffectClass::ALL.to_vec())
    }

    proptest! {
        #[test]
        fn safety_invariant_holds_for_all_inputs(kind in any_kind(), class in any_class(), recorded in any::<bool>()) {
            let v = classify_incomplete(kind, class, recorded);
            if class.may_have_external_effects() && !recorded {
                prop_assert_ne!(v, RecoveryClass::SafelyRetryable);
            }
            if recorded {
                prop_assert_eq!(v, RecoveryClass::Reconstructable);
            }
        }
    }
}
