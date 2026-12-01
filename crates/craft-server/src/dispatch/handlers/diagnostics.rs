//! `diagnostics.run` and `diagnostics.session` over `DiagnosticsService`
//! (`diagnostics.export` is answered as not implemented by the dispatcher).
//! `run` is administrator-only (the service requires the operator grant, the
//! dispatcher checks the admin scope first); `session` needs read access to
//! the session and works on background sessions with no attachment.

use craft_application::services::InspectOptions;
use craft_domain::ids::SessionId;
use craft_protocol::methods::{DiagnosticsResult, Request, Response};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::diagnostics as map;
use crate::mapping::{HandlerResult, dom};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let now = call.shared.now();
    Ok(match request {
        Request::DiagnosticsRun(p) => {
            let findings = call.svc.diagnostics.check(&call.principal).await?;
            Response::DiagnosticsRun(DiagnosticsResult {
                report: map::run_report(&findings, &p.areas, now),
            })
        }
        Request::DiagnosticsSession(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let inspection = call
                .svc
                .diagnostics
                .inspect_session(&call.principal, &sid, InspectOptions::default())
                .await?;
            Response::DiagnosticsSession(DiagnosticsResult {
                report: map::session_report(&inspection, now)?,
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "no export service yet").into());
        }
    })
}
