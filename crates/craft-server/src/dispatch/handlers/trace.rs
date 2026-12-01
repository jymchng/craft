//! `trace.get` / `span.get` over the local span store (`DebugService`).
//!
//! A trace is visible to whoever may read the session its spans belong to;
//! otherwise it is reported as not found (no existence oracle).

use craft_domain::trace::{SpanId, TraceId};
use craft_protocol::methods::{Request, Response, SpanGetResult, TraceGetResult};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::debug as map;
use crate::mapping::{HandlerResult, dom, page_request};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let svc = &call.svc.debug;
    Ok(match request {
        Request::TraceGet(p) => {
            let trace: TraceId = dom(p.trace_id.as_str(), "trace_id")?;
            let view = svc
                .trace(
                    &call.principal,
                    &trace,
                    p.include_spans,
                    &page_request(&p.page),
                )
                .await?;
            Response::TraceGet(TraceGetResult {
                trace: map::trace_summary(&view.overview)?,
                spans: view
                    .spans
                    .iter()
                    .map(map::span)
                    .collect::<HandlerResult<_>>()?,
                page: craft_protocol::pagination::PageInfo {
                    next_cursor: view.next_cursor,
                },
            })
        }
        Request::SpanGet(p) => {
            let span: SpanId = dom(p.span_id.as_str(), "span_id")?;
            let trace: Option<TraceId> = p
                .trace_id
                .as_ref()
                .map(|t| dom(t.as_str(), "trace_id"))
                .transpose()?;
            let view = svc
                .span(
                    &call.principal,
                    &span,
                    trace.as_ref(),
                    p.include_children,
                    craft_protocol::pagination::DEFAULT_PAGE_LIMIT,
                )
                .await?;
            Response::SpanGet(SpanGetResult {
                span: map::span(&view.span)?,
                children: view
                    .children
                    .iter()
                    .map(map::span)
                    .collect::<HandlerResult<_>>()?,
                has_more_children: view.has_more_children,
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a trace method").into());
        }
    })
}
