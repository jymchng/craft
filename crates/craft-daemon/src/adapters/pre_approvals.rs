//! [`SkillPreApprovals`]: the turn-scoped pre-approvals of activated skills,
//! owned by the control plane.
//!
//! A skill's `allowed-tools` follows Claude Code: while the skill is active,
//! the listed tools run without an approval prompt. "Active" means the skill
//! is in the turn's activation plan (`craft_skills::ContextPlan::activated`:
//! skills the user activated for the turn, and the agent profile's trusted
//! skills), and the pre-approval lasts as long as that turn executes.
//!
//! The pre-approvals are computed here, from durable records (the turn's
//! `activated_skills`, the session's agent profile and workspace) and the
//! skill registry, so the broker in the daemon and the broker in a worker
//! process (which reads them over the worker channel) see the same set, and
//! `permission.list_policies` lists exactly the rules the broker evaluates.
//! A turn's set is computed once and cached while the turn executes, so its
//! policy ids stay stable for the whole turn.
//!
//! The precedence (deny rules and explicit ask rules win, the permission
//! mode applies afterwards) is enforced by the policy engine, see
//! `craft_permissions::preapproval`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use craft_application::ports::{SessionRepo, TurnRepo, WorkspaceRepo};
use craft_domain::clock::Clock;
use craft_domain::entities::Turn;
use craft_domain::ids::{SessionId, TurnId};
use craft_permissions::{
    PreApproval, PreApprovalContext, PreApprovalSource, pre_approvals_from_allowed_tools,
};
use craft_runtime::agent::AgentRegistry;

use super::approval::TurnPreApprovals;
use super::skills::SkillsAdapter;

/// Turns whose pre-approvals are kept at most; beyond that the cache is
/// cleared (the sets are recomputed on demand).
const MAX_CACHED_TURNS: usize = 256;

/// The daemon's [`TurnPreApprovals`].
pub struct SkillPreApprovals {
    turns: Arc<dyn TurnRepo>,
    sessions: Arc<dyn SessionRepo>,
    workspaces: Arc<dyn WorkspaceRepo>,
    skills: SkillsAdapter,
    agents: AgentRegistry,
    clock: Arc<dyn Clock>,
    cache: Mutex<HashMap<TurnId, Arc<Vec<PreApproval>>>>,
}

impl std::fmt::Debug for SkillPreApprovals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkillPreApprovals").finish_non_exhaustive()
    }
}

impl SkillPreApprovals {
    /// Pre-approvals over the given records, skills and agent profiles (the
    /// same registry the runner resolves a session's profile with).
    #[must_use]
    pub fn new(
        turns: Arc<dyn TurnRepo>,
        sessions: Arc<dyn SessionRepo>,
        workspaces: Arc<dyn WorkspaceRepo>,
        skills: SkillsAdapter,
        agents: AgentRegistry,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            turns,
            sessions,
            workspaces,
            skills,
            agents,
            clock,
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn cached(&self, turn: TurnId) -> Option<Arc<Vec<PreApproval>>> {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&turn)
            .cloned()
    }

    fn forget(&self, turn: TurnId) {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&turn);
    }

    /// The set of an executing `turn`, computed once.
    async fn compute(&self, turn: &Turn) -> Result<Arc<Vec<PreApproval>>, String> {
        if let Some(hit) = self.cached(turn.id) {
            return Ok(hit);
        }
        let session = self
            .sessions
            .get(&turn.session_id)
            .await
            .map_err(|e| format!("reading the session: {e}"))?
            .value;
        let workspace = self
            .workspaces
            .get(&session.workspace_id)
            .await
            .map_err(|e| format!("reading the workspace: {e}"))?;
        let profile = self.agents.resolve(session.config.agent_profile.as_ref());
        let declared = self
            .skills
            .activated_allowed_tools(
                PathBuf::from(&workspace.working_directory),
                &turn.activated_skills,
                &profile.skills,
            )
            .await
            .map_err(|e| format!("resolving the turn's skills: {e}"))?;
        let ctx = PreApprovalContext {
            session_id: session.id,
            created_by: session.owner_id,
            now: self.clock.now(),
        };
        let mut out = Vec::new();
        for skill in declared {
            let set = pre_approvals_from_allowed_tools(
                &PreApprovalSource::skill(&skill.skill),
                &skill.allowed_tools,
                ctx,
            );
            for (entry, why) in &set.ignored {
                tracing::info!(
                    component = "skills",
                    session_id = %session.id,
                    turn_id = %turn.id,
                    skill = %skill.skill,
                    entry = %entry,
                    reason = %why,
                    "allowed-tools entry ignored"
                );
            }
            out.extend(set.approvals);
        }
        let out = Arc::new(out);
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= MAX_CACHED_TURNS {
            cache.clear();
        }
        // A concurrent computation may have won; keep the first set so the
        // ids stay stable.
        Ok(Arc::clone(cache.entry(turn.id).or_insert(out)))
    }
}

#[async_trait]
impl TurnPreApprovals for SkillPreApprovals {
    async fn for_turn(&self, session: SessionId, turn: TurnId) -> Result<Vec<PreApproval>, String> {
        let record = self
            .turns
            .get(&turn)
            .await
            .map_err(|e| format!("reading the turn: {e}"))?
            .value;
        if record.session_id != session || !record.status.is_executing() {
            // The turn ended (or is not this session's): nothing applies.
            self.forget(turn);
            return Ok(Vec::new());
        }
        Ok(self.compute(&record).await?.as_ref().clone())
    }

    async fn for_active_turn(&self, session: SessionId) -> Result<Vec<PreApproval>, String> {
        let Some(turn) = self
            .turns
            .active_turn(&session)
            .await
            .map_err(|e| format!("reading the active turn: {e}"))?
        else {
            return Ok(Vec::new());
        };
        self.for_turn(session, turn.value.id).await
    }
}
