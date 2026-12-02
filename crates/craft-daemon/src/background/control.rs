//! The two faces of [`BackgroundWork`]: the tools' [`BackgroundHost`] and the
//! server's [`BackgroundControl`] (`monitor.list`, `monitor.stop`,
//! `tool.background`).

use async_trait::async_trait;
use craft_application::ports::{BackgroundTask, BackgroundTaskKind, PortError};
use craft_application::services::{ErrorKind, Principal, ServiceError, ServiceResult};
use craft_domain::authz::Operation;
use craft_domain::ids::{ProcessId, SessionId, ToolExecutionId};
use craft_domain::state::ToolExecutionStatus;
use craft_server::ports::{BackgroundControl, ToolBackgrounded};
use craft_tools::{
    AdoptShell, BackgroundHost, OutputView, PromoteError, ReadOutput, StartMonitor, ToolError,
};

use super::BackgroundWork;

/// Tools that can be moved to the background while running.
const BACKGROUNDABLE_TOOLS: &[&str] = &["shell_run"];

/// Result of [`BackgroundWork::background_tool`].
pub type Backgrounded = ToolBackgrounded;

/// A service error as a model-visible tool error.
fn tool_error(e: &ServiceError) -> ToolError {
    let code = match e.kind() {
        ErrorKind::NotFound => "process.not_found",
        ErrorKind::RateLimited => "background.limit_exceeded",
        ErrorKind::Validation => "tool.invalid_arguments",
        ErrorKind::Unsupported => "tool.unavailable",
        ErrorKind::SessionConflict => "background.conflict",
        _ => "background.error",
    };
    if e.kind() == ErrorKind::NotFound {
        return ToolError::failed(code, "no such process in this session");
    }
    ToolError::failed(code, e.message().to_owned())
}

#[async_trait]
impl BackgroundHost for BackgroundWork {
    async fn admit(&self, session: &SessionId) -> Result<(), ToolError> {
        BackgroundWork::admit(self, session)
            .await
            .map_err(|e| tool_error(&e))
    }

    async fn adopt_shell(&self, shell: AdoptShell) -> Result<BackgroundTask, ToolError> {
        BackgroundWork::adopt_shell(self, shell)
            .await
            .map_err(|e| tool_error(&e))
    }

    async fn start_monitor(&self, monitor: StartMonitor) -> Result<BackgroundTask, ToolError> {
        BackgroundWork::start_monitor(self, monitor)
            .await
            .map_err(|e| tool_error(&e))
    }

    async fn stop(&self, session: &SessionId, process: &ProcessId) -> Result<String, ToolError> {
        BackgroundWork::stop(self, session, process)
            .await
            .map_err(|e| tool_error(&e))
    }

    async fn read_output(&self, read: ReadOutput) -> Result<OutputView, ToolError> {
        BackgroundWork::read_output(self, read)
            .await
            .map_err(|e| tool_error(&e))
    }

    async fn list(&self, session: &SessionId) -> Result<Vec<BackgroundTask>, ToolError> {
        BackgroundWork::list(self, session)
            .await
            .map_err(|e| tool_error(&e))
    }
}

impl BackgroundWork {
    /// Move a running, backgroundable tool call to the background
    /// (`tool.background`). Idempotent: a call already moved answers with its
    /// process and `already_backgrounded`.
    ///
    /// Fencing: the request reaches the call only through the
    /// [`PromotionRegistry`](craft_tools::PromotionRegistry) slot its waiting
    /// body holds; the body hands over the process and returns. A call that
    /// is not running, not backgroundable, or not waiting in this daemon is
    /// refused, and nothing changes.
    ///
    /// # Errors
    /// `not_found` (unknown call or another session), `unsupported`
    /// (a tool that cannot be backgrounded), `session_conflict` (not
    /// running, or it finished while being moved).
    pub async fn background_tool(
        &self,
        session: &SessionId,
        call: &ToolExecutionId,
    ) -> ServiceResult<ToolBackgrounded> {
        let inner = &self.inner;
        let record = match inner.ctx.ports.tool_executions.get(call).await {
            Ok(r) => r,
            Err(PortError::NotFound { .. }) => {
                return Err(ServiceError::not_found("tool_execution", call));
            }
            Err(e) => return Err(e.into()),
        };
        if record.session_id != *session {
            return Err(ServiceError::not_found("tool_execution", call));
        }
        if let Some(task) = inner.store.find_by_tool_execution(call).await? {
            return Ok(ToolBackgrounded {
                process_id: task.process_id,
                already_backgrounded: true,
            });
        }
        if !BACKGROUNDABLE_TOOLS.contains(&record.tool_id.as_str()) {
            return Err(ServiceError::unsupported(format!(
                "tool `{}` cannot be moved to the background",
                record.tool_id
            ))
            .with_detail("reason", "not_backgroundable"));
        }
        if record.status != ToolExecutionStatus::Running {
            return Err(ServiceError::conflict("the tool call is not running")
                .with_detail("status", record.status.as_str()));
        }
        match inner.promotions.promote(session, call).await {
            Ok(process_id) => Ok(ToolBackgrounded {
                process_id,
                already_backgrounded: false,
            }),
            Err(PromoteError::WrongSession) => {
                Err(ServiceError::not_found("tool_execution", call))
            }
            Err(PromoteError::NotPromotable) => Err(ServiceError::conflict(
                "the tool call is not waiting for a command this daemon can move to the background",
            )
            .with_detail("reason", "not_promotable")),
            Err(PromoteError::Refused(why)) => {
                // A concurrent request may have won: answer idempotently.
                if let Some(task) = inner.store.find_by_tool_execution(call).await? {
                    return Ok(ToolBackgrounded {
                        process_id: task.process_id,
                        already_backgrounded: true,
                    });
                }
                Err(ServiceError::conflict(format!(
                    "the tool call could not be moved to the background: {why}"
                )))
            }
        }
    }
}

#[async_trait]
impl BackgroundControl for BackgroundWork {
    async fn list_monitors(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<Vec<BackgroundTask>> {
        self.inner
            .ctx
            .authorize_session(principal, session, Operation::Get)
            .await?;
        Ok(self
            .list(session)
            .await?
            .into_iter()
            .filter(|t| t.kind == BackgroundTaskKind::Monitor)
            .collect())
    }

    async fn stop_monitor(
        &self,
        principal: &Principal,
        process: &ProcessId,
    ) -> ServiceResult<BackgroundTask> {
        let task = match self.inner.store.get_task(process).await {
            Ok(t) if t.kind == BackgroundTaskKind::Monitor => t,
            Ok(_) | Err(PortError::NotFound { .. }) => {
                return Err(ServiceError::not_found("monitor", process));
            }
            Err(e) => return Err(e.into()),
        };
        self.inner
            .ctx
            .authorize_session(principal, &task.session_id, Operation::Interrupt)
            .await
            .map_err(|e| {
                if e.kind() == ErrorKind::NotFound {
                    ServiceError::not_found("monitor", process)
                } else {
                    e
                }
            })?;
        self.stop(&task.session_id, process).await?;
        Ok(self.inner.store.get_task(process).await?)
    }

    async fn background_tool(
        &self,
        principal: &Principal,
        session: &SessionId,
        call: &ToolExecutionId,
    ) -> ServiceResult<ToolBackgrounded> {
        self.inner
            .ctx
            .authorize_session(principal, session, Operation::SubmitInput)
            .await?;
        BackgroundWork::background_tool(self, session, call).await
    }
}
