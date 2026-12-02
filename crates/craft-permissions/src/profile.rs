//! Tool permission profiles and replay classification (PRD04 §8.3, §11.6).
//!
//! The domain crate does not (yet) define side-effect or replay types, so
//! these thin types live here. Consumers should import them through
//! `craft_permissions::profile`; when the domain adds canonical versions this
//! module becomes `pub use` re-exports without changing call sites.

use craft_domain::entities::{PermissionCategory, RiskLevel};
use craft_domain::names::ToolId;
use serde::{Deserialize, Serialize};

/// How a tool affects the world, for replay decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideEffectClass {
    /// Reads state only; re-running is harmless.
    PureReadOnly,
    /// Same input, same output, no effects.
    Deterministic,
    /// Output is stored and can stand in for a re-run.
    Recordable,
    /// Changes state; re-running may change it again.
    SideEffecting,
    /// Cannot be undone (publish, delete, send).
    Irreversible,
    /// Not classified. Treated like `Recordable` for replay (never re-run).
    Unknown,
}

/// What a replay may do with a recorded tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayPolicy {
    /// Feed the stored result back; never execute.
    ReplayRecordedResult,
    /// Execute again; only valid for read-only tools.
    ReexecuteReadOnly,
    /// Execute again only after a fresh approval.
    ReexecuteWithApproval,
    /// Never execute again.
    NeverReexecute,
    /// The tool supplies its own replay behaviour.
    Custom,
}

impl SideEffectClass {
    /// Default replay policy: recorded results for anything whose effects are
    /// unknown, approval for side effects, never for irreversible actions.
    #[must_use]
    pub const fn default_replay_policy(self) -> ReplayPolicy {
        match self {
            Self::PureReadOnly | Self::Deterministic => ReplayPolicy::ReexecuteReadOnly,
            Self::Recordable | Self::Unknown => ReplayPolicy::ReplayRecordedResult,
            Self::SideEffecting => ReplayPolicy::ReexecuteWithApproval,
            Self::Irreversible => ReplayPolicy::NeverReexecute,
        }
    }

    /// Conservative classification from permission categories alone.
    #[must_use]
    pub fn infer(categories: &[PermissionCategory]) -> Self {
        use PermissionCategory::{CredentialAccess, FilesystemRead, RemoteExecution};
        if categories.is_empty() {
            Self::Unknown
        } else if categories
            .iter()
            .any(|c| matches!(c, CredentialAccess | RemoteExecution))
        {
            Self::Irreversible
        } else if categories.iter().all(|c| *c == FilesystemRead) {
            Self::PureReadOnly
        } else {
            Self::SideEffecting
        }
    }
}

/// What a tool needs and how it behaves under replay.
///
/// `craft-tools` declares one per tool; the broker only consumes
/// `categories`, replay machinery consumes the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPermissionProfile {
    /// Tool identity.
    pub tool_id: ToolId,
    /// Categories every invocation needs.
    pub categories: Vec<PermissionCategory>,
    /// Side-effect classification.
    pub side_effect_class: SideEffectClass,
    /// Replay behaviour when the tool declares nothing more specific.
    pub default_replay_policy: ReplayPolicy,
}

impl ToolPermissionProfile {
    /// A profile with the replay policy derived from `side_effect_class`.
    #[must_use]
    pub fn new(
        tool_id: ToolId,
        categories: Vec<PermissionCategory>,
        side_effect_class: SideEffectClass,
    ) -> Self {
        Self {
            tool_id,
            categories,
            side_effect_class,
            default_replay_policy: side_effect_class.default_replay_policy(),
        }
    }

    /// A profile whose class is inferred from `categories`.
    #[must_use]
    pub fn inferred(tool_id: ToolId, categories: Vec<PermissionCategory>) -> Self {
        let class = SideEffectClass::infer(&categories);
        Self::new(tool_id, categories, class)
    }

    /// Highest baseline risk among the categories.
    #[must_use]
    pub fn max_risk(&self) -> RiskLevel {
        self.categories
            .iter()
            .map(|c| c.baseline_risk())
            .max()
            .unwrap_or(RiskLevel::Low)
    }

    /// Whether replaying this tool for real needs explicit approval.
    #[must_use]
    pub fn replay_needs_approval(&self) -> bool {
        matches!(
            self.default_replay_policy,
            ReplayPolicy::ReexecuteWithApproval | ReplayPolicy::NeverReexecute
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PermissionCategory::*;

    fn tool() -> ToolId {
        ToolId::new("fs.write").unwrap()
    }

    #[test]
    fn defaults_follow_the_prd() {
        assert_eq!(
            SideEffectClass::Unknown.default_replay_policy(),
            ReplayPolicy::ReplayRecordedResult
        );
        assert_eq!(
            SideEffectClass::SideEffecting.default_replay_policy(),
            ReplayPolicy::ReexecuteWithApproval
        );
        assert_eq!(
            SideEffectClass::Irreversible.default_replay_policy(),
            ReplayPolicy::NeverReexecute
        );
        assert_eq!(
            SideEffectClass::PureReadOnly.default_replay_policy(),
            ReplayPolicy::ReexecuteReadOnly
        );
    }

    #[test]
    fn inference_is_conservative() {
        assert_eq!(SideEffectClass::infer(&[]), SideEffectClass::Unknown);
        assert_eq!(
            SideEffectClass::infer(&[FilesystemRead]),
            SideEffectClass::PureReadOnly
        );
        assert_eq!(
            SideEffectClass::infer(&[FilesystemRead, FilesystemWrite]),
            SideEffectClass::SideEffecting
        );
        assert_eq!(
            SideEffectClass::infer(&[ShellExecution]),
            SideEffectClass::SideEffecting
        );
        assert_eq!(
            SideEffectClass::infer(&[CredentialAccess]),
            SideEffectClass::Irreversible
        );
    }

    #[test]
    fn profile_helpers() {
        let p = ToolPermissionProfile::inferred(tool(), vec![FilesystemWrite, NetworkAccess]);
        assert_eq!(p.max_risk(), RiskLevel::High);
        assert!(p.replay_needs_approval());
        let r =
            ToolPermissionProfile::inferred(ToolId::new("fs.read").unwrap(), vec![FilesystemRead]);
        assert!(!r.replay_needs_approval());
        let j = serde_json::to_string(&p).unwrap();
        assert_eq!(
            serde_json::from_str::<ToolPermissionProfile>(&j).unwrap(),
            p
        );
    }
}
