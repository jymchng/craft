//! `diagnostics.run` and `diagnostics.session` over `DiagnosticsService`, and
//! `diagnostics.export` over `DebugService::export` (sanitized by default;
//! `capture_level: diagnostic` or `include_raw` need the separate
//! `raw_payload.read` grant: `-32029` otherwise).
//! `run` is administrator-only (the service requires the operator grant, the
//! dispatcher checks the admin scope first); `session` needs read access to
//! the session and works on background sessions with no attachment.

use craft_application::services::InspectOptions;
use craft_domain::ids::SessionId;
use craft_protocol::methods::{DiagnosticsExportResult, DiagnosticsResult, Request, Response};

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
        Request::DiagnosticsExport(p) => {
            p.validate()?;
            if p.requires_raw_grant() && !call.principal.can_read_raw_payload() {
                return Err(craft_protocol::jsonrpc::RpcError::from_kind(
                    craft_protocol::error::ErrorKind::RawPayloadAccessDenied,
                    "a diagnostic or raw export needs the raw_payload.read grant",
                )
                .with_details(serde_json::json!({"grant": "raw_payload.read"}))
                .into());
            }
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let req = craft_application::services::ExportRequest {
                session_id: sid,
                execution_id: p
                    .execution_id
                    .as_ref()
                    .map(|e| dom(e.as_str(), "execution_id"))
                    .transpose()?,
                sections: p
                    .sections
                    .iter()
                    .map(|s| crate::mapping::debug::section_to_domain(*s))
                    .collect::<HandlerResult<_>>()?,
                ndjson: matches!(p.format, Some(craft_protocol::dto::ExportFormat::Ndjson)),
                from_sequence: p.from_sequence,
                through_sequence: p.through_sequence,
                capture: match p.capture_level {
                    Some(c) => crate::mapping::debug::capture_to_domain(c)?,
                    None => craft_domain::entities::CapturePolicy::Standard,
                },
                include_raw: p.include_raw,
                reason: p.reason.clone(),
            };
            let bundle = call.svc.debug.export(&call.principal, &req).await?;
            Response::DiagnosticsExport(DiagnosticsExportResult {
                bundle: crate::mapping::debug::bundle_info(&bundle)?,
            })
        }
        other => {
            return Err(
                not_implemented(other.method().as_str(), "not a diagnostics method").into(),
            );
        }
    })
}
