//! Tells the model about the session's scratch directory (ADR 0030).
//!
//! The text is written by craft, not by the user or the repository, so it is
//! a [`SnippetKind::Environment`] snippet: rendered as its own section ahead
//! of the user-authored block. It only *informs*. Whether a call in the
//! directory needs approval is decided by the permission broker from the
//! canonical path of the call, never from this text.

use async_trait::async_trait;
use craft_domain::ids::ExecutorId;
use craft_permissions::ScratchPolicy;
use craft_tools::ScratchDirs;

use super::contributors::{ContextContributor, ContextSnippet, ContributionContext, SnippetKind};

/// Title of the section.
pub const SCRATCH_SECTION_TITLE: &str = "Scratch directory";

/// Adds the scratch directory's absolute path and usage rules to the system
/// prompt of every turn that runs on the local executor and whose directory
/// exists on this host.
#[derive(Debug, Clone)]
pub struct ScratchWorkspace {
    dirs: ScratchDirs,
    executor: ExecutorId,
    policy: ScratchPolicy,
}

impl ScratchWorkspace {
    /// Describe the directories of `dirs` to turns that run on `executor`
    /// (the local executor: scratch lives on this host's file system).
    /// `policy` is what the permission broker pre-approves; it only selects
    /// the wording.
    #[must_use]
    pub fn new(dirs: ScratchDirs, executor: ExecutorId, policy: ScratchPolicy) -> Self {
        Self {
            dirs,
            executor,
            policy,
        }
    }

    /// The section text for a directory at `path`.
    #[must_use]
    pub fn render(path: &str, policy: ScratchPolicy) -> String {
        let approval = match policy {
            ScratchPolicy::FilesAndShell => {
                "- Reading and writing files there needs no approval. Neither does a command \
                 that runs there (pass the path as the command's `cwd`) and names no path \
                 outside it. Everything else follows the usual permission rules.\n"
            }
            ScratchPolicy::Files => {
                "- Reading and writing files there needs no approval. Commands follow the \
                 usual permission rules.\n"
            }
            ScratchPolicy::Off => "- The usual permission rules apply there.\n",
        };
        format!(
            "This session has a private scratch directory: `{path}`\n\
             Use it for temporary files, intermediate results and helper scripts, instead of \
             `/tmp` or the project directory, unless the user asks for a file in a specific \
             place. Always address it by this absolute path.\n\
             {approval}\
             - It belongs to this session only. Other sessions, including agents you delegate \
             to, have their own.\n\
             - It is not part of the project and may be cleared once the session is over. \
             Anything the user should keep belongs in the project."
        )
    }
}

#[async_trait]
impl ContextContributor for ScratchWorkspace {
    fn name(&self) -> &str {
        "scratch-workspace"
    }

    async fn contribute(&self, ctx: &ContributionContext) -> Vec<ContextSnippet> {
        if ctx.workspace.executor_id != self.executor {
            return Vec::new();
        }
        let dir = self.dirs.session_dir(ctx.session_id);
        // Never advertise a directory that is not there (creation failed, or
        // something else sits in its place).
        let is_dir = std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir());
        let Some(path) = dir.to_str().filter(|_| is_dir) else {
            return Vec::new();
        };
        vec![ContextSnippet {
            kind: SnippetKind::Environment,
            source: "craft".to_owned(),
            title: SCRATCH_SECTION_TITLE.to_owned(),
            content: Self::render(path, self.policy),
            priority: 0,
        }]
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::context::contributors::render_snippets;
    use crate::seam::WorkspaceRef;
    use craft_domain::ids::{SessionId, WorkspaceId};
    use craft_domain::names::AgentId;

    fn ctx(session: SessionId, executor: ExecutorId) -> ContributionContext {
        ContributionContext {
            session_id: session,
            workspace: WorkspaceRef {
                workspace_id: WorkspaceId::new(),
                root: "/ws".into(),
                executor_id: executor,
            },
            agent_id: AgentId::new("coder").unwrap(),
            latest_user_text: String::new(),
            requested_skills: Vec::new(),
        }
    }

    #[tokio::test]
    async fn names_the_absolute_path_and_the_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ScratchDirs::new(tmp.path().join("scratch"));
        let session = SessionId::new();
        let executor = ExecutorId::new();
        std::fs::create_dir_all(dirs.session_dir(session)).unwrap();
        let c = ScratchWorkspace::new(dirs.clone(), executor, ScratchPolicy::FilesAndShell);

        let out = c.contribute(&ctx(session, executor)).await;
        assert_eq!(out.len(), 1);
        let s = &out[0];
        assert_eq!(s.kind, SnippetKind::Environment);
        assert_eq!(s.title, "Scratch directory");
        let path = dirs.session_dir(session);
        assert!(path.is_absolute());
        assert!(s.content.contains(&format!("`{}`", path.display())));
        for phrase in [
            "temporary files, intermediate results and helper scripts",
            "instead of `/tmp` or the project directory",
            "needs no approval",
            "`cwd`",
            "belongs to this session only",
            "may be cleared",
            "belongs in the project",
        ] {
            assert!(s.content.contains(phrase), "missing: {phrase}");
        }
    }

    #[tokio::test]
    async fn every_session_gets_its_own_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ScratchDirs::new(tmp.path().join("scratch"));
        let executor = ExecutorId::new();
        let (parent, child) = (SessionId::new(), SessionId::new());
        for s in [parent, child] {
            std::fs::create_dir_all(dirs.session_dir(s)).unwrap();
        }
        let c = ScratchWorkspace::new(dirs, executor, ScratchPolicy::Files);
        let a = c.contribute(&ctx(parent, executor)).await;
        let b = c.contribute(&ctx(child, executor)).await;
        assert_ne!(a[0].content, b[0].content);
        assert!(a[0].content.contains(&parent.to_string()));
        assert!(b[0].content.contains(&child.to_string()));
        assert!(!b[0].content.contains(&parent.to_string()));
    }

    #[tokio::test]
    async fn silent_without_a_directory_or_on_another_executor() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ScratchDirs::new(tmp.path().join("scratch"));
        let executor = ExecutorId::new();
        let session = SessionId::new();
        let c = ScratchWorkspace::new(dirs.clone(), executor, ScratchPolicy::FilesAndShell);
        // Not created yet.
        assert!(c.contribute(&ctx(session, executor)).await.is_empty());
        // A file in its place.
        std::fs::create_dir_all(dirs.root()).unwrap();
        std::fs::write(dirs.session_dir(session), b"x").unwrap();
        assert!(c.contribute(&ctx(session, executor)).await.is_empty());
        std::fs::remove_file(dirs.session_dir(session)).unwrap();
        std::fs::create_dir(dirs.session_dir(session)).unwrap();
        assert_eq!(c.contribute(&ctx(session, executor)).await.len(), 1);
        // A turn on a container or remote executor has no local scratch.
        assert!(
            c.contribute(&ctx(session, ExecutorId::new()))
                .await
                .is_empty()
        );
    }

    #[test]
    fn wording_follows_the_policy() {
        let both = ScratchWorkspace::render("/s/ses_1", ScratchPolicy::FilesAndShell);
        let files = ScratchWorkspace::render("/s/ses_1", ScratchPolicy::Files);
        let off = ScratchWorkspace::render("/s/ses_1", ScratchPolicy::Off);
        assert!(both.contains("Neither does a command"));
        assert!(files.contains("Commands follow the usual permission rules"));
        assert!(!files.contains("Neither does a command"));
        assert!(!off.contains("needs no approval"));
        assert!(off.contains("The usual permission rules apply there"));
    }

    #[test]
    fn rendered_as_a_craft_section_ahead_of_untrusted_context() {
        let scratch = ContextSnippet {
            kind: SnippetKind::Environment,
            source: "craft".to_owned(),
            title: SCRATCH_SECTION_TITLE.to_owned(),
            content: ScratchWorkspace::render("/s/ses_1", ScratchPolicy::Files),
            priority: 0,
        };
        let project = ContextSnippet {
            kind: SnippetKind::ProjectInstructions,
            source: "AGENTS.md".to_owned(),
            title: "AGENTS.md".to_owned(),
            content: "be careful".to_owned(),
            priority: 0,
        };
        let alone = render_snippets(vec![scratch.clone()], 1024, 4096);
        assert!(alone.starts_with("## Scratch directory\n"));
        assert!(!alone.contains("untrusted"));

        let both = render_snippets(vec![project, scratch], 1024, 4096);
        let scratch_at = both.find("## Scratch directory").unwrap();
        let untrusted_at = both.find("## Additional context").unwrap();
        assert!(scratch_at < untrusted_at);
        assert!(both.contains("be careful"));
    }
}
