//! `instructions.resolve` (WP12 T2, `docs/architecture/memory.md`): the
//! instruction bundle a session's next model request carries.
//!
//! The service authorizes the caller (observer of the session), loads the
//! session's durable on-demand activations (including the ones a fork
//! inherited from its source) and asks the [`InstructionResolver`] port to
//! resolve the workspace's files. It is the same resolution the runtime
//! contributor performs, through the same composition-root adapter, so a
//! client sees exactly what the model sees.

use std::sync::Arc;

use craft_domain::authz::Operation;
use craft_domain::ids::SessionId;

use super::context::{Ports, ServiceContext};
use super::error::ServiceResult;
use super::principal::Principal;
use crate::ports::{
    InstructionActivation, InstructionActivationRepo, InstructionBundle, InstructionResolver,
    NoInstructionResolver, PortError, PortResult,
};

/// Forks nest at most this deep when activations are inherited.
const MAX_LINEAGE_DEPTH: usize = 8;

/// What `instructions.resolve` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionsView {
    /// Session.
    pub session_id: SessionId,
    /// Whether instructions are loaded at all.
    pub enabled: bool,
    /// The resolved bundle.
    pub bundle: InstructionBundle,
    /// The session's durable activations (for the `activation` details of
    /// on-demand entries).
    pub activations: Vec<InstructionActivation>,
}

/// The session's durable activations: those inherited along its fork
/// lineage (oldest source first), then its own; one per path. Shared by the
/// service and the daemon's conversation source so both resolve the same
/// set.
///
/// # Errors
///
/// Store failures.
pub async fn session_activations(
    ports: &Ports,
    repo: &dyn InstructionActivationRepo,
    session: &SessionId,
) -> PortResult<Vec<InstructionActivation>> {
    let mut chain = vec![*session];
    let mut cur = *session;
    for _ in 0..MAX_LINEAGE_DEPTH {
        let record = match ports.sessions.get(&cur).await {
            Ok(v) => v.value,
            Err(PortError::NotFound { .. }) => break,
            Err(e) => return Err(e),
        };
        let Some(source) = record
            .metadata
            .get("forked_from")
            .and_then(|raw| raw.get("session_id"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<SessionId>().ok())
            .filter(|s| !chain.contains(s))
        else {
            break;
        };
        chain.push(source);
        cur = source;
    }
    let mut out: Vec<InstructionActivation> = Vec::new();
    for s in chain.iter().rev() {
        for a in repo.list_activations(s).await? {
            if !out.iter().any(|o| o.path == a.path) {
                out.push(a);
            }
        }
    }
    Ok(out)
}

/// `instructions.resolve`.
#[derive(Clone)]
pub struct InstructionService {
    ctx: Arc<ServiceContext>,
    resolver: Arc<dyn InstructionResolver>,
    activations: Option<Arc<dyn InstructionActivationRepo>>,
    enabled: bool,
}

impl std::fmt::Debug for InstructionService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstructionService")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl InstructionService {
    /// A service without file access: `resolve` answers `unsupported`.
    #[must_use]
    pub fn unconfigured(ctx: Arc<ServiceContext>) -> Self {
        Self {
            ctx,
            resolver: Arc::new(NoInstructionResolver),
            activations: None,
            enabled: true,
        }
    }

    /// Resolve through `resolver`; read activations from `activations`.
    /// `enabled` mirrors `[instructions] enabled`.
    #[must_use]
    pub fn new(
        ctx: Arc<ServiceContext>,
        resolver: Arc<dyn InstructionResolver>,
        activations: Option<Arc<dyn InstructionActivationRepo>>,
        enabled: bool,
    ) -> Self {
        Self {
            ctx,
            resolver,
            activations,
            enabled,
        }
    }

    /// The instructions of `session`'s next model request.
    ///
    /// # Errors
    ///
    /// Not found / forbidden (observer access is required), `unsupported`
    /// without a resolver, store failures.
    pub async fn resolve(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<InstructionsView> {
        let cmd = self.ctx.command(principal, "instructions.resolve");
        self.ctx
            .traced(&cmd, Some(*session), async {
                let (s, _) = self
                    .ctx
                    .authorize_session(principal, session, Operation::Get)
                    .await?;
                let workspace = self.ctx.ports.workspaces.get(&s.value.workspace_id).await?;
                let activations = match &self.activations {
                    Some(repo) => {
                        session_activations(&self.ctx.ports, repo.as_ref(), session).await?
                    }
                    None => Vec::new(),
                };
                let bundle = if self.enabled {
                    let list: Vec<_> = activations
                        .iter()
                        .map(InstructionActivation::to_activation)
                        .collect();
                    self.resolver.resolve(&workspace, &list).await?
                } else {
                    InstructionBundle::default()
                };
                Ok(InstructionsView {
                    session_id: *session,
                    enabled: self.enabled,
                    bundle,
                    activations,
                })
            })
            .await
    }
}
