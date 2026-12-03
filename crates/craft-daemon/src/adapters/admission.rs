//! Workspace admission: the bridge between **workspace records** and what the
//! local executor may touch.
//!
//! The [`WorkspaceExecutor`] only serves directories that were explicitly
//! added. Directories are added in exactly two places, both driven by the
//! durable `Workspace` record and never by client- or model-supplied paths:
//!
//! * [`GitWorkspaceOps`](super::GitWorkspaceOps) when a workspace is
//!   provisioned;
//! * [`WorkspaceAdmission::admit`] right before a turn runs (or a managed
//!   process starts) in a workspace, which covers workspaces recorded by an
//!   earlier daemon incarnation.
//!
//! [`AdmittingRunner`] applies the second rule to every turn assignment: it
//! re-reads the workspace record, checks that the assignment's root is the
//! recorded directory, admits it, and only then runs the turn. With a
//! [`ScratchStore`] it also creates the session's scratch directory and admits
//! it (ADR 0030); that directory is derived from the session id alone.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{PortError, PortResult, WorkerGateway, WorkspaceRepo};
use craft_domain::ids::WorkspaceId;
use craft_runtime::seam::{SteerInbox, TurnAssignment, TurnEnd, TurnRunner};
use tokio_util::sync::CancellationToken;

use super::executors::WorkspaceExecutor;
use super::scratch::ScratchStore;

/// Error code of a turn whose workspace directory cannot be used.
pub const WORKSPACE_UNAVAILABLE_CODE: &str = "workspace_unavailable";

/// Admits recorded workspaces to the executor.
#[derive(Clone)]
pub struct WorkspaceAdmission {
    workspaces: Arc<dyn WorkspaceRepo>,
    executor: Arc<WorkspaceExecutor>,
}

impl std::fmt::Debug for WorkspaceAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceAdmission").finish_non_exhaustive()
    }
}

impl WorkspaceAdmission {
    /// Admit workspaces recorded in `workspaces` to `executor`.
    #[must_use]
    pub fn new(workspaces: Arc<dyn WorkspaceRepo>, executor: Arc<WorkspaceExecutor>) -> Self {
        Self {
            workspaces,
            executor,
        }
    }

    /// Allow the recorded directory of `workspace` and return it.
    ///
    /// # Errors
    ///
    /// The workspace is unknown, or its directory no longer exists.
    pub async fn admit(&self, workspace: &WorkspaceId) -> PortResult<PathBuf> {
        let record = self.workspaces.get(workspace).await?;
        let root = PathBuf::from(&record.working_directory);
        self.executor.add_root(&root).map_err(|e| {
            PortError::Constraint(format!("workspace directory cannot be used: {e}"))
        })?;
        Ok(root)
    }
}

/// A [`TurnRunner`] decorator that admits the assignment's workspace first.
#[derive(Debug)]
pub struct AdmittingRunner {
    inner: Arc<dyn TurnRunner>,
    admission: WorkspaceAdmission,
    scratch: Option<ScratchStore>,
}

impl AdmittingRunner {
    /// Admit through `admission`, then run with `inner`.
    #[must_use]
    pub fn new(inner: Arc<dyn TurnRunner>, admission: WorkspaceAdmission) -> Self {
        Self {
            inner,
            admission,
            scratch: None,
        }
    }

    /// Also create and admit the session's scratch directory before each
    /// turn (ADR 0030).
    #[must_use]
    pub fn with_scratch(mut self, scratch: ScratchStore) -> Self {
        self.scratch = Some(scratch);
        self
    }

    async fn check(&self, assignment: &TurnAssignment) -> Result<(), TurnEnd> {
        let fail = |message: String| TurnEnd::Failed {
            code: WORKSPACE_UNAVAILABLE_CODE.to_owned(),
            message,
            retryable: false,
        };
        let recorded = self
            .admission
            .admit(&assignment.workspace.workspace_id)
            .await
            .map_err(|e| fail(e.to_string()))?;
        if !same_directory(&recorded, &assignment.workspace.root) {
            return Err(fail(
                "the assigned workspace root is not the recorded workspace directory".to_owned(),
            ));
        }
        if let Some(scratch) = &self.scratch {
            // Lazy, idempotent creation: this is the one place every kind of
            // session passes before its tools run. A turn does not fail
            // because its scratch directory is unavailable; the model is
            // then simply not told about one.
            let session = assignment.token.session_id;
            if let Err(e) = scratch.ensure(session) {
                tracing::warn!(
                    component = "scratch",
                    session_id = %session,
                    error = %e,
                    "the session scratch directory is unavailable"
                );
            }
        }
        Ok(())
    }
}

fn same_directory(a: &Path, b: &Path) -> bool {
    a == b
        || match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
}

#[async_trait]
impl TurnRunner for AdmittingRunner {
    async fn run(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
    ) -> TurnEnd {
        if let Err(end) = self.check(&assignment).await {
            return end;
        }
        self.inner.run(assignment, gateway, cancel).await
    }

    async fn run_with_inbox(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
        inbox: SteerInbox,
    ) -> TurnEnd {
        if let Err(end) = self.check(&assignment).await {
            return end;
        }
        self.inner
            .run_with_inbox(assignment, gateway, cancel, inbox)
            .await
    }
}
