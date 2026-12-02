//! [`InstructionContributor`]: the `CLAUDE.md`-family instruction bundle in
//! the system prompt (WP12 T2, `docs/architecture/memory.md`).
//!
//! * **Re-resolved on every request.** Nothing is cached between requests:
//!   the files are read again (through the workspace's executor) each time
//!   the context is built, so an edit made mid-session is in the next request
//!   (Claude Code's startup snapshot can be minutes stale).
//! * **On-demand activation is durable.** When a tool call touches a file,
//!   the runtime asks [`InstructionActivator::activate`] which nested
//!   instruction files and path-scoped rules that makes active; the runner
//!   persists them through the fenced gateway (`instruction_activations`,
//!   migration 0022) with an `instructions.loaded` event. Every later
//!   request of the session reads them back through
//!   [`ConversationSource::instruction_activations`], so they survive
//!   compaction (instructions are not transcript items and are never
//!   summarized), a daemon restart, resume and replay.
//! * **Same bundle for every session.** Delegated children, forks and
//!   teammates resolve the same files for the same workspace; nothing is
//!   narrowed per agent.
//! * **Trust.** Repository files are labelled with their trust and rendered
//!   inside the "untrusted" contributor block; they cannot change tool
//!   permissions or approvals (the broker does not read prompt text).

use std::fmt::Debug;
use std::sync::Arc;

use async_trait::async_trait;
use craft_instructions::{
    Activation, InstructionFs, ResolveRequest, Resolver, ResolverConfig, render,
};

use super::contributors::{ContextContributor, ContextSnippet, ContributionContext, SnippetKind};
use super::source::ConversationSource;
use crate::seam::WorkspaceRef;

/// Where instruction files come from for one workspace. Implemented by the
/// composition root over the workspace's executor (and the operator's
/// locations); tests use an in-memory implementation.
pub trait InstructionFiles: Send + Sync + Debug {
    /// The reader for `workspace` (every read goes through it).
    fn fs(&self, workspace: &WorkspaceRef) -> Arc<dyn InstructionFs>;

    /// The resolution request for `workspace`: root, working directory,
    /// operator locations and the operator's trust decision. Activations are
    /// filled in by the caller.
    fn request(&self, workspace: &WorkspaceRef) -> ResolveRequest;

    /// Resolver limits and switches.
    fn config(&self) -> &ResolverConfig;
}

/// Computes on-demand activations from the paths a tool call touched.
#[async_trait]
pub trait InstructionActivator: Send + Sync + Debug {
    /// New activations caused by `touched` (workspace-relative paths), not
    /// counting the session's existing ones. Failures are swallowed (fewer
    /// activations), never a failed turn.
    async fn activate(&self, ctx: &ContributionContext, touched: &[String]) -> Vec<Activation>;
}

/// The instruction bundle as a context contributor and activator.
#[derive(Debug, Clone)]
pub struct InstructionContributor {
    files: Arc<dyn InstructionFiles>,
    source: Arc<dyn ConversationSource>,
}

impl InstructionContributor {
    /// Resolve through `files`; read the session's activations from `source`.
    #[must_use]
    pub fn new(files: Arc<dyn InstructionFiles>, source: Arc<dyn ConversationSource>) -> Self {
        Self { files, source }
    }

    async fn request(&self, ctx: &ContributionContext) -> ResolveRequest {
        let mut req = self.files.request(&ctx.workspace);
        match self.source.instruction_activations(&ctx.session_id).await {
            Ok(list) => req.activations = list.iter().map(|a| a.to_activation()).collect(),
            Err(e) => {
                tracing::warn!(error = %e, "instruction activations unavailable; nested files are left out of this request");
            }
        }
        req
    }
}

/// Title of the instruction snippet.
pub const INSTRUCTIONS_TITLE: &str = "Instructions";

#[async_trait]
impl ContextContributor for InstructionContributor {
    fn name(&self) -> &str {
        "instructions"
    }

    async fn contribute(&self, ctx: &ContributionContext) -> Vec<ContextSnippet> {
        let req = self.request(ctx).await;
        let fs = self.files.fs(&ctx.workspace);
        let bundle = Resolver::new(fs.as_ref(), self.files.config())
            .resolve(&req)
            .await;
        if !bundle.diagnostics.is_empty() {
            // Paths and codes only, never content.
            tracing::debug!(
                diagnostics = bundle.diagnostics.len(),
                codes = ?bundle.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
                "instruction files skipped or cut"
            );
        }
        let text = render(&bundle);
        if text.is_empty() {
            return Vec::new();
        }
        vec![ContextSnippet {
            kind: SnippetKind::Instructions,
            source: "instructions".to_owned(),
            title: INSTRUCTIONS_TITLE.to_owned(),
            content: text,
            priority: 0,
        }]
    }
}

#[async_trait]
impl InstructionActivator for InstructionContributor {
    async fn activate(&self, ctx: &ContributionContext, touched: &[String]) -> Vec<Activation> {
        if touched.is_empty() {
            return Vec::new();
        }
        let req = self.request(ctx).await;
        let fs = self.files.fs(&ctx.workspace);
        Resolver::new(fs.as_ref(), self.files.config())
            .activations_for(&req, touched)
            .await
    }
}

/// An [`InstructionFiles`] over one shared reader with fixed operator
/// sources (tests, embedders with a single workspace layout).
#[derive(Debug, Clone)]
pub struct StaticInstructionFiles {
    fs: Arc<dyn InstructionFs>,
    operator: craft_instructions::OperatorSources,
    trusted: bool,
    config: ResolverConfig,
}

impl StaticInstructionFiles {
    /// Every workspace reads through `fs`, untrusted, with no operator files.
    #[must_use]
    pub fn new(fs: Arc<dyn InstructionFs>) -> Self {
        Self {
            fs,
            operator: craft_instructions::OperatorSources::default(),
            trusted: false,
            config: ResolverConfig::default(),
        }
    }

    /// Operator-owned locations.
    #[must_use]
    pub fn with_operator(mut self, operator: craft_instructions::OperatorSources) -> Self {
        self.operator = operator;
        self
    }

    /// Mark every workspace trusted (label only).
    #[must_use]
    pub fn trusted(mut self, trusted: bool) -> Self {
        self.trusted = trusted;
        self
    }

    /// Resolver configuration.
    #[must_use]
    pub fn with_config(mut self, config: ResolverConfig) -> Self {
        self.config = config;
        self
    }
}

impl InstructionFiles for StaticInstructionFiles {
    fn fs(&self, _workspace: &WorkspaceRef) -> Arc<dyn InstructionFs> {
        Arc::clone(&self.fs)
    }

    fn request(&self, workspace: &WorkspaceRef) -> ResolveRequest {
        let mut req = ResolveRequest::new(slash_path(&workspace.root));
        req.operator = self.operator.clone();
        req.trusted = self.trusted;
        req
    }

    fn config(&self) -> &ResolverConfig {
        &self.config
    }
}

/// `/`-separated form of an absolute path.
#[must_use]
pub fn slash_path(path: &std::path::Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if s.is_empty() { "/".to_owned() } else { s }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::context::source::{InMemoryConversationSource, SessionInfo};
    use craft_application::ports::InstructionActivation;
    use craft_domain::ids::{ExecutorId, ProjectId, SessionId, WorkspaceId};
    use craft_domain::names::AgentId;
    use craft_instructions::{ActivationKind, MemoryFs};

    fn ctx(session: SessionId) -> ContributionContext {
        ContributionContext {
            session_id: session,
            workspace: WorkspaceRef {
                workspace_id: WorkspaceId::new(),
                root: "/w".into(),
                executor_id: ExecutorId::new(),
            },
            agent_id: AgentId::new("a").unwrap(),
            latest_user_text: String::new(),
            requested_skills: Vec::new(),
        }
    }

    #[tokio::test]
    async fn contributes_the_rendered_bundle_and_durable_activations() {
        let fs = Arc::new(MemoryFs::new());
        fs.set("/w/CLAUDE.md", "Root rule.");
        fs.set("/w/docs/CLAUDE.md", "Docs rule.");
        let src = Arc::new(InMemoryConversationSource::new());
        let s = SessionId::new();
        src.set_session_info(SessionInfo::new(s, ProjectId::new()));
        let files = Arc::new(StaticInstructionFiles::new(fs.clone()));
        let c = InstructionContributor::new(files, src.clone());

        let out = c.contribute(&ctx(s)).await;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, SnippetKind::Instructions);
        assert!(
            out[0]
                .content
                .contains("Contents of /w/CLAUDE.md (project instructions")
        );
        assert!(!out[0].content.contains("Docs rule."));

        let acts = c.activate(&ctx(s), &["docs/guide.md".into()]).await;
        assert_eq!(acts.len(), 1);
        assert_eq!(acts[0].kind, ActivationKind::Nested);
        src.push_activation(InstructionActivation {
            session_id: s,
            path: acts[0].path.clone(),
            kind: acts[0].kind,
            sha256: acts[0].sha256.clone(),
            trigger: acts[0].trigger.clone(),
            tool_name: Some("fs_read".into()),
            turn_id: None,
            activated_at_item: Some(3),
            activated_at: chrono::Utc::now(),
        });
        let out = c.contribute(&ctx(s)).await;
        assert!(out[0].content.contains("Contents of /w/docs/CLAUDE.md"));
        assert!(out[0].content.contains("Docs rule."));
        // Already active: nothing new.
        assert!(
            c.activate(&ctx(s), &["docs/other.md".into()])
                .await
                .is_empty()
        );

        // Edited mid-session: the next request sees the new text.
        fs.set("/w/CLAUDE.md", "Root rule, revised.");
        let out = c.contribute(&ctx(s)).await;
        assert!(out[0].content.contains("Root rule, revised."));
    }

    #[tokio::test]
    async fn nothing_to_contribute_without_files() {
        let fs = Arc::new(MemoryFs::new());
        let src = Arc::new(InMemoryConversationSource::new());
        let c = InstructionContributor::new(Arc::new(StaticInstructionFiles::new(fs)), src);
        assert!(c.contribute(&ctx(SessionId::new())).await.is_empty());
    }
}
