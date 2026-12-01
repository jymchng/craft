//! Replay manifests and modes (PRD 04 §11).
//!
//! A replay is not one operation but six distinct [`ReplayMode`]s, each of
//! which states whether it can cause external side effects
//! ([`ReplayMode::may_cause_external_side_effects`]). Every replay has a durable
//! [`ReplayManifest`] that makes it reproducible and inspectable; replay never
//! overwrites the original transcript or event history: results are written to
//! a **separate** target execution.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::artifact::ArtifactRef;
use super::common::{ErrorInfo, Metadata, validate_label};
use super::tool::ReplayPolicy;
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{CheckpointId, ExecutionId, ItemId, ReplayId, SessionId, ToolExecutionId, UserId};
use crate::names::{ModelId, ProviderId, ToolId};
use crate::sequence::Sequence;
use crate::state::{ReplayStatus, StateMachine};

/// The replay modes of PRD 04 §11.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayMode {
    /// Reconstruct the historical timeline without executing anything.
    Inspection,
    /// Replay recorded provider responses and tool results; no external calls.
    DeterministicSimulation,
    /// Re-run provider calls against a selected provider or model.
    ProviderReexecution,
    /// Selectively re-run eligible tools.
    ToolReexecution,
    /// Start a new execution from an earlier checkpoint or turn.
    Branch,
    /// Compare an already replayed execution with the original.
    Comparative,
}

impl ReplayMode {
    /// Every mode.
    pub const ALL: [ReplayMode; 6] = [
        Self::Inspection,
        Self::DeterministicSimulation,
        Self::ProviderReexecution,
        Self::ToolReexecution,
        Self::Branch,
        Self::Comparative,
    ];

    /// Whether running this mode can have effects outside the platform's own
    /// storage: network calls to providers (cost, data egress), execution of
    /// tools in the workspace, or a branch that runs new work.
    ///
    /// Only `Inspection`, `DeterministicSimulation` and `Comparative` are
    /// guaranteed side-effect free: they read recorded data only.
    #[must_use]
    pub const fn may_cause_external_side_effects(self) -> bool {
        match self {
            Self::Inspection | Self::DeterministicSimulation | Self::Comparative => false,
            Self::ProviderReexecution | Self::ToolReexecution | Self::Branch => true,
        }
    }

    /// Whether the mode needs provider credentials / network access.
    #[must_use]
    pub const fn needs_provider_access(self) -> bool {
        matches!(self, Self::ProviderReexecution | Self::Branch)
    }
}

/// How divergences between original and replay are judged (PRD 04 §11.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonPolicy {
    /// Compare structure only: event types, tool-call sequence and arguments,
    /// finish reasons, statuses. Assistant text differences are ignored.
    #[default]
    Structural,
    /// Structure plus normalized assistant text equality.
    StructuralAndText,
    /// Record everything, flag nothing (timeline only).
    RecordOnly,
}

/// What differs in a divergence (PRD 04 §11.7 examples).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DivergenceKind {
    /// Different assistant output.
    AssistantOutput,
    /// Different tool-call sequence.
    ToolCallSequence,
    /// Different tool arguments.
    ToolArguments,
    /// Different provider finish reason.
    FinishReason,
    /// Different execution status.
    ExecutionStatus,
    /// Different child-agent behavior.
    ChildAgentBehavior,
    /// Different final result.
    FinalResult,
}

/// One detected divergence. Contains references and a short description,
/// never the diverging content itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Divergence {
    /// What differs.
    pub kind: DivergenceKind,
    /// Event sequence in the original history, if known.
    #[serde(default)]
    pub source_sequence: Option<Sequence>,
    /// Event sequence in the replay execution's history, if known.
    #[serde(default)]
    pub replay_sequence: Option<Sequence>,
    /// Item involved, if any.
    #[serde(default)]
    pub item_id: Option<ItemId>,
    /// Tool invocation involved, if any.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Short human-readable description (no content).
    pub description: String,
}

/// Replay parameters (PRD 04 §11.5): what may differ from the original run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReplayConfiguration {
    /// Provider to use instead of the original (`ProviderReexecution`).
    #[serde(default)]
    pub provider_override: Option<ProviderId>,
    /// Model to use instead of the original.
    #[serde(default)]
    pub model_override: Option<ModelId>,
    /// Generation parameter overrides.
    #[serde(default)]
    pub parameter_overrides: Metadata,
    /// Replacement system instructions (explicitly requested only).
    #[serde(default)]
    pub instructions_override: Option<ArtifactRef>,
    /// Per-tool replay policy overrides (validated against side-effect class
    /// when the replay starts).
    #[serde(default)]
    pub tool_policies: BTreeMap<ToolId, ReplayPolicy>,
    /// How divergences are judged.
    #[serde(default)]
    pub comparison: ComparisonPolicy,
    /// The requester explicitly acknowledges that this replay may cause
    /// external side effects (provider calls, tool execution).
    #[serde(default)]
    pub side_effects_acknowledged: bool,
}

/// Parameters for [`ReplayManifest::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReplay {
    /// Session whose history is replayed.
    pub source_session_id: SessionId,
    /// Execution replayed.
    pub source_execution_id: ExecutionId,
    /// Checkpoint to start from, if any.
    pub source_checkpoint_id: Option<CheckpointId>,
    /// Last source event sequence included.
    pub source_event_sequence: Sequence,
    /// Mode.
    pub mode: ReplayMode,
    /// Parameters.
    pub configuration: ReplayConfiguration,
    /// Version of craft creating the manifest.
    pub runtime_version: String,
    /// Requester.
    pub requested_by: Option<UserId>,
}

/// The durable description of one replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayManifest {
    /// Identity.
    pub id: ReplayId,
    /// Session whose history is replayed.
    pub source_session_id: SessionId,
    /// Execution replayed.
    pub source_execution_id: ExecutionId,
    /// Checkpoint the replay starts from, if any.
    #[serde(default)]
    pub source_checkpoint_id: Option<CheckpointId>,
    /// Last source event sequence included. Events after it are not replayed.
    pub source_event_sequence: Sequence,
    /// Mode.
    pub mode: ReplayMode,
    /// Status.
    pub status: ReplayStatus,
    /// Version of craft that created the manifest.
    pub runtime_version: String,
    /// Parameters.
    #[serde(default)]
    pub configuration: ReplayConfiguration,
    /// Artifacts the replay depends on (recorded inputs/outputs).
    #[serde(default)]
    pub artifact_references: Vec<ArtifactRef>,
    /// Inputs that could not be reproduced exactly; empty means "none known".
    #[serde(default)]
    pub missing_dependencies: Vec<String>,
    /// Execution created by the replay (never the source execution).
    #[serde(default)]
    pub target_execution_id: Option<ExecutionId>,
    /// Who requested it.
    #[serde(default)]
    pub requested_by: Option<UserId>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// When it started running.
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    /// When it reached a terminal status.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Number of divergences recorded so far.
    #[serde(default)]
    pub divergence_count: u32,
    /// Failure details.
    #[serde(default)]
    pub error: Option<ErrorInfo>,
}

impl ReplayManifest {
    /// Create a manifest in `Created` status.
    ///
    /// Validation:
    /// * a mode that [may cause external side effects](ReplayMode::may_cause_external_side_effects)
    ///   requires `configuration.side_effects_acknowledged`;
    /// * `Branch` requires a source checkpoint;
    /// * provider overrides are only meaningful for `ProviderReexecution` and
    ///   `Branch`;
    /// * tool policy overrides are only meaningful for `ToolReexecution`,
    ///   `DeterministicSimulation` and `Branch`.
    pub fn new(params: NewReplay, now: DateTime<Utc>) -> DomainResult<Self> {
        let NewReplay {
            source_session_id,
            source_execution_id,
            source_checkpoint_id,
            source_event_sequence,
            mode,
            configuration,
            runtime_version,
            requested_by,
        } = params;
        validate_label("runtime_version", &runtime_version, 128)?;
        if mode.may_cause_external_side_effects() && !configuration.side_effects_acknowledged {
            return Err(ValidationError::new(
                "side_effects_acknowledged",
                format!("{mode:?} may cause external side effects and must be acknowledged"),
            )
            .into());
        }
        if mode == ReplayMode::Branch && source_checkpoint_id.is_none() {
            return Err(ValidationError::new(
                "source_checkpoint_id",
                "branch replay needs a source checkpoint",
            )
            .into());
        }
        let has_provider_override = configuration.provider_override.is_some()
            || configuration.model_override.is_some()
            || !configuration.parameter_overrides.is_empty()
            || configuration.instructions_override.is_some();
        if has_provider_override && !mode.needs_provider_access() {
            return Err(ValidationError::new(
                "configuration",
                format!("{mode:?} cannot override provider, model or parameters"),
            )
            .into());
        }
        if !configuration.tool_policies.is_empty()
            && !matches!(
                mode,
                ReplayMode::ToolReexecution
                    | ReplayMode::DeterministicSimulation
                    | ReplayMode::Branch
            )
        {
            return Err(ValidationError::new(
                "configuration.tool_policies",
                format!("{mode:?} does not execute or simulate tools"),
            )
            .into());
        }
        Ok(Self {
            id: ReplayId::new(),
            source_session_id,
            source_execution_id,
            source_checkpoint_id,
            source_event_sequence,
            mode,
            status: ReplayStatus::INITIAL,
            runtime_version,
            configuration,
            artifact_references: Vec::new(),
            missing_dependencies: Vec::new(),
            target_execution_id: None,
            requested_by,
            created_at: now,
            started_at: None,
            completed_at: None,
            divergence_count: 0,
            error: None,
        })
    }

    fn apply(&mut self, to: ReplayStatus, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(to)?;
        if self.status.is_terminal() {
            self.completed_at = Some(now);
        }
        Ok(())
    }

    /// `Created -> Running`. `target_execution_id` is the **new** execution
    /// that will hold the replay's own history; it must differ from the
    /// source execution (the original is never overwritten). Modes that run
    /// nothing may pass `None`.
    pub fn start(
        &mut self,
        target_execution_id: Option<ExecutionId>,
        now: DateTime<Utc>,
    ) -> DomainResult<()> {
        if target_execution_id == Some(self.source_execution_id) {
            return Err(ValidationError::new(
                "target_execution_id",
                "a replay must never write into its source execution",
            )
            .into());
        }
        self.apply(ReplayStatus::Running, now)?;
        self.started_at = Some(now);
        self.target_execution_id = target_execution_id;
        Ok(())
    }

    /// Record a divergence (only while running).
    pub fn record_divergence(&mut self) -> DomainResult<()> {
        if self.status != ReplayStatus::Running {
            return Err(crate::errors::ConflictError::InvalidState {
                entity: "replay",
                state: self.status.to_string(),
            }
            .into());
        }
        self.divergence_count = self.divergence_count.saturating_add(1);
        Ok(())
    }

    /// `Running -> Completed`.
    pub fn complete(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ReplayStatus::Completed, now)
    }

    /// Fail (or cancel, with code `replay.cancelled`).
    pub fn fail(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ReplayStatus::Failed, now)?;
        self.error = Some(error);
        Ok(())
    }

    /// Whether the replay completed without any divergence.
    #[must_use]
    pub fn is_faithful(&self) -> bool {
        self.status == ReplayStatus::Completed && self.divergence_count == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn manifest(
        mode: ReplayMode,
        cfg: ReplayConfiguration,
        ckpt: bool,
    ) -> DomainResult<ReplayManifest> {
        ReplayManifest::new(
            NewReplay {
                source_session_id: SessionId::new(),
                source_execution_id: ExecutionId::new(),
                source_checkpoint_id: ckpt.then(CheckpointId::new),
                source_event_sequence: Sequence::new(42).unwrap(),
                mode,
                configuration: cfg,
                runtime_version: "0.1.0".to_owned(),
                requested_by: None,
            },
            test_epoch(),
        )
    }

    fn ack() -> ReplayConfiguration {
        ReplayConfiguration {
            side_effects_acknowledged: true,
            ..Default::default()
        }
    }

    #[test]
    fn side_effect_matrix() {
        use ReplayMode::*;
        assert!(!Inspection.may_cause_external_side_effects());
        assert!(!DeterministicSimulation.may_cause_external_side_effects());
        assert!(!Comparative.may_cause_external_side_effects());
        assert!(ProviderReexecution.may_cause_external_side_effects());
        assert!(ToolReexecution.may_cause_external_side_effects());
        assert!(Branch.may_cause_external_side_effects());
    }

    #[test]
    fn side_effecting_modes_require_acknowledgement() {
        for m in ReplayMode::ALL {
            let unacked = manifest(m, ReplayConfiguration::default(), true);
            assert_eq!(
                unacked.is_err(),
                m.may_cause_external_side_effects(),
                "{m:?}"
            );
            if m.may_cause_external_side_effects() {
                assert!(manifest(m, ack(), true).is_ok(), "{m:?}");
            }
        }
    }

    #[test]
    fn branch_needs_a_checkpoint() {
        assert!(manifest(ReplayMode::Branch, ack(), false).is_err());
        assert!(manifest(ReplayMode::Branch, ack(), true).is_ok());
    }

    #[test]
    fn overrides_are_mode_checked() {
        let cfg = ReplayConfiguration {
            model_override: Some(ModelId::new("other").unwrap()),
            ..Default::default()
        };
        assert!(manifest(ReplayMode::Inspection, cfg.clone(), false).is_err());
        assert!(manifest(ReplayMode::DeterministicSimulation, cfg.clone(), false).is_err());
        let mut ok = cfg;
        ok.side_effects_acknowledged = true;
        assert!(manifest(ReplayMode::ProviderReexecution, ok, false).is_ok());

        let mut tp = ReplayConfiguration::default();
        tp.tool_policies.insert(
            ToolId::new("shell.exec").unwrap(),
            ReplayPolicy::NeverReexecute,
        );
        assert!(manifest(ReplayMode::Inspection, tp.clone(), false).is_err());
        assert!(manifest(ReplayMode::DeterministicSimulation, tp, false).is_ok());
    }

    #[test]
    fn lifecycle_and_source_protection() {
        let mut m = manifest(
            ReplayMode::DeterministicSimulation,
            ReplayConfiguration::default(),
            false,
        )
        .unwrap();
        let source = m.source_execution_id;
        assert!(m.record_divergence().is_err());
        assert!(
            m.start(Some(source), test_epoch()).is_err(),
            "source must be protected"
        );
        assert_eq!(m.status, ReplayStatus::Created);
        let target = ExecutionId::new();
        m.start(Some(target), test_epoch()).unwrap();
        m.record_divergence().unwrap();
        m.record_divergence().unwrap();
        m.complete(test_epoch()).unwrap();
        assert_eq!(m.divergence_count, 2);
        assert!(!m.is_faithful());
        assert!(m.start(None, test_epoch()).is_err());
    }

    #[test]
    fn faithful_replay_and_failure() {
        let mut m = manifest(
            ReplayMode::Inspection,
            ReplayConfiguration::default(),
            false,
        )
        .unwrap();
        m.start(None, test_epoch()).unwrap();
        m.complete(test_epoch()).unwrap();
        assert!(m.is_faithful());
        let mut f = manifest(
            ReplayMode::Inspection,
            ReplayConfiguration::default(),
            false,
        )
        .unwrap();
        f.fail(ErrorInfo::new("replay.cancelled", "user"), test_epoch())
            .unwrap();
        assert!(f.complete(test_epoch()).is_err());
        assert!(!f.is_faithful());
    }

    #[test]
    fn serde_roundtrip() {
        let m = manifest(ReplayMode::ProviderReexecution, ack(), false).unwrap();
        let j = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<ReplayManifest>(&j).unwrap(), m);
        assert!(j.contains("\"provider_reexecution\""));
    }
}
