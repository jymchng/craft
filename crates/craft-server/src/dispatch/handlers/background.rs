//! Background-work handlers (WP5): `monitor.list`, `monitor.stop`,
//! `tool.background`. All go through the
//! [`BackgroundControl`](crate::ports::BackgroundControl) port, which
//! authorizes against the owning session; without a backend they answer
//! `unsupported_capability`.

use craft_application::ports::{BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus};
use craft_domain::authz::Operation;
use craft_domain::ids::{ProcessId, SessionId, ToolExecutionId};
use craft_protocol::dto as w;
use craft_protocol::methods::{
    MonitorListResult, MonitorResult, Request, Response, ToolBackgroundResult,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::execution::offset_page;
use crate::mapping::{HandlerResult, dom, wire};

/// Wire status of a background task.
fn status(s: BackgroundTaskStatus) -> w::MonitorStatus {
    match s {
        BackgroundTaskStatus::Running => w::MonitorStatus::Running,
        BackgroundTaskStatus::Exited => w::MonitorStatus::Exited,
        BackgroundTaskStatus::Failed => w::MonitorStatus::Failed,
        BackgroundTaskStatus::Stopped => w::MonitorStatus::Stopped,
        BackgroundTaskStatus::Expired => w::MonitorStatus::Expired,
        BackgroundTaskStatus::Lost => w::MonitorStatus::Lost,
    }
}

/// Wire monitor.
pub(crate) fn monitor(t: &BackgroundTask) -> HandlerResult<w::Monitor> {
    Ok(w::Monitor {
        schema_version: w::default_schema_version(),
        process_id: wire(&t.process_id)?,
        session_id: wire(&t.session_id)?,
        description: t.description.clone(),
        command: t.command.clone(),
        status: status(t.status),
        timeout_ms: t.timeout_ms.unwrap_or_default(),
        deadline_at: t.deadline_at,
        filter: t.filter.clone(),
        wake: t.wake,
        events_delivered: t.events_delivered,
        exit_code: t.exit_code,
        created_at: Some(t.created_at),
        ended_at: t.ended_at,
    })
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let control = &call.shared.background;
    let principal = &call.principal;
    Ok(match request {
        Request::MonitorList(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            call.svc
                .ctx
                .authorize_session(principal, &sid, Operation::Get)
                .await?;
            let mut tasks: Vec<BackgroundTask> = control
                .list_monitors(principal, &sid)
                .await?
                .into_iter()
                .filter(|t| t.kind == BackgroundTaskKind::Monitor)
                .filter(|t| p.status.is_empty() || p.status.contains(&status(t.status)))
                .collect();
            tasks.sort_by_key(|t| (t.created_at, t.process_id.to_string()));
            let (page, next) =
                offset_page(tasks, p.page.cursor.as_deref(), p.page.effective_limit())?;
            Response::MonitorList(MonitorListResult {
                items: page
                    .iter()
                    .map(monitor)
                    .collect::<HandlerResult<Vec<_>>>()?,
                page: craft_protocol::pagination::PageInfo { next_cursor: next },
            })
        }
        Request::MonitorStop(p) => {
            let pid: ProcessId = dom(p.process_id.as_str(), "process_id")?;
            let task = control.stop_monitor(principal, &pid).await?;
            Response::MonitorStop(MonitorResult {
                monitor: monitor(&task)?,
            })
        }
        Request::ToolBackground(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let tex: ToolExecutionId = dom(p.tool_execution_id.as_str(), "tool_execution_id")?;
            call.svc
                .ctx
                .authorize_session(principal, &sid, Operation::SubmitInput)
                .await?;
            let done = control.background_tool(principal, &sid, &tex).await?;
            Response::ToolBackground(ToolBackgroundResult {
                tool_execution_id: p.tool_execution_id,
                process_id: wire(&done.process_id)?,
                already_backgrounded: done.already_backgrounded,
            })
        }
        other => {
            return Err(
                not_implemented(other.method().as_str(), "not a background-work method").into(),
            );
        }
    })
}
