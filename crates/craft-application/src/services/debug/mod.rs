//! Debugging and replay use cases (PRD 04 §10-§13): replay manifests and
//! their lifecycle ([`ReplayService`]), structural comparison, the execution
//! timeline, trace views, explicit checkpoints and sanitized diagnostic
//! export ([`DebugService`]).
//!
//! See `docs/architecture/replay.md` and ADR 0019.

mod checkpoint;
pub mod compare;
mod export;
pub mod inputs;
pub mod records;
mod replay;
pub mod timeline;
pub mod trace;

use std::sync::Arc;

use craft_domain::authz::Operation;
use craft_domain::entities::{Checkpoint, SpanRecord};
use craft_domain::ids::{ExecutionId, SessionId};
use craft_domain::trace::{SpanId, TraceId};

pub use compare::{
    Comparison, ComparisonCounters, ComparisonVerdict, Step, StepCall, compare_records,
    normalize_whitespace, similarity_percent, steps, texts_match,
};
pub use export::{
    BUNDLE_FORMAT, ExportRequest, ExportSection, ExportedBundle, MAX_EXPORT_EVENTS,
    MAX_EXPORT_ITEMS,
};
pub use inputs::{CapturedInputs, capture};
pub use records::ExecutionRecord;
pub use replay::{
    CreateReplay, MAX_DIVERGENCE_EVENTS, RECONCILE_BATCH, RECONCILE_INTERVAL, REPLAY_CANCELLED,
    REPLAY_SESSION_TAG, ReconcilerHandle, ReplayComparisonReport, ReplayService,
    ReplayTimelinePage, ReplayTimelineRow, TimelineSide,
};
pub use timeline::{
    EntityLink, TimelineEntry, TimelinePage, TimelineQuery, TimelineSeverity, severity_of,
    type_matches,
};
pub use trace::{TraceOverview, overview, tree_order};

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::principal::Principal;
use crate::ports::{ArtifactStore, KeyNameSanitizer, PageRequest, PayloadSanitizer};

/// Result of [`DebugService::trace`].
#[derive(Debug, Clone, PartialEq)]
pub struct TraceView {
    /// Summary.
    pub overview: TraceOverview,
    /// A page of spans, parents before children.
    pub spans: Vec<SpanRecord>,
    /// Cursor of the next span page.
    pub next_cursor: Option<String>,
}

/// Result of [`DebugService::span`].
#[derive(Debug, Clone, PartialEq)]
pub struct SpanView {
    /// The span.
    pub span: SpanRecord,
    /// Direct children, when requested.
    pub children: Vec<SpanRecord>,
    /// More children exist than returned.
    pub has_more_children: bool,
}

/// Timelines, traces, explicit checkpoints and diagnostic export.
#[derive(Clone)]
pub struct DebugService {
    ctx: Arc<ServiceContext>,
    sanitizer: Arc<dyn PayloadSanitizer>,
    artifacts: Option<Arc<dyn ArtifactStore>>,
    version: String,
}

impl std::fmt::Debug for DebugService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DebugService")
            .field("sanitizer", &self.sanitizer)
            .field("artifacts", &self.artifacts.is_some())
            .finish_non_exhaustive()
    }
}

impl DebugService {
    /// A service with the built-in key-name sanitizer and no artifact store
    /// (diagnostic export answers `unsupported` until one is attached).
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self {
            ctx,
            sanitizer: Arc::new(KeyNameSanitizer),
            artifacts: None,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    /// Use `sanitizer` for exports.
    #[must_use]
    pub fn with_sanitizer(mut self, sanitizer: Arc<dyn PayloadSanitizer>) -> Self {
        self.sanitizer = sanitizer;
        self
    }

    /// Store export bundles in `artifacts`.
    #[must_use]
    pub fn with_artifacts(mut self, artifacts: Arc<dyn ArtifactStore>) -> Self {
        self.artifacts = Some(artifacts);
        self
    }

    /// The runtime version stamped on checkpoints and bundles.
    #[must_use]
    pub fn with_runtime_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// A page of the unified timeline of `session`.
    pub async fn execution_timeline(
        &self,
        principal: &Principal,
        session: &SessionId,
        query: &TimelineQuery,
    ) -> ServiceResult<TimelinePage> {
        self.ctx
            .authorize_session(principal, session, Operation::Get)
            .await?;
        timeline::timeline(&self.ctx, session, query).await
    }

    /// A trace: summary plus a page of spans (parents before children within
    /// the page).
    pub async fn trace(
        &self,
        principal: &Principal,
        trace: &TraceId,
        include_spans: bool,
        page: &PageRequest,
    ) -> ServiceResult<TraceView> {
        let (all, truncated) = trace::load_trace(&self.ctx, trace).await?;
        if all.is_empty() {
            return Err(ServiceError::not_found("trace", trace));
        }
        let session = trace::trace_session(&all)?;
        self.ctx
            .authorize_session(principal, &session, Operation::Get)
            .await
            .map_err(|_| ServiceError::not_found("trace", trace))?;
        let overview =
            trace::overview(*trace, &all).ok_or_else(|| ServiceError::not_found("trace", trace))?;
        let (spans, next_cursor) = if include_spans {
            let p = self.ctx.ports.spans.list_trace(trace, page).await?;
            (
                trace::tree_order(p.items),
                p.next_cursor.map(|c| c.as_str().to_owned()),
            )
        } else {
            (Vec::new(), None)
        };
        let _ = truncated;
        Ok(TraceView {
            overview,
            spans,
            next_cursor,
        })
    }

    /// One span, optionally with its direct children (at most `limit`).
    pub async fn span(
        &self,
        principal: &Principal,
        span: &SpanId,
        trace: Option<&TraceId>,
        include_children: bool,
        limit: u32,
    ) -> ServiceResult<SpanView> {
        let s = self.ctx.ports.spans.get(span, trace).await?;
        let session = s
            .session_id
            .ok_or_else(|| ServiceError::not_found("span", span))?;
        self.ctx
            .authorize_session(principal, &session, Operation::Get)
            .await
            .map_err(|_| ServiceError::not_found("span", span))?;
        let (children, has_more_children) = if include_children {
            let limit = limit.clamp(1, crate::ports::MAX_PAGE_LIMIT);
            let mut c = self
                .ctx
                .ports
                .spans
                .children(&s.trace_id, &s.span_id, limit.saturating_add(1))
                .await?;
            let more = c.len() > limit as usize;
            c.truncate(limit as usize);
            (c, more)
        } else {
            (Vec::new(), false)
        };
        Ok(SpanView {
            span: s,
            children,
            has_more_children,
        })
    }

    /// Take an explicit checkpoint of `session` (see the checkpoint module).
    pub async fn create_checkpoint(
        &self,
        principal: &Principal,
        session: &SessionId,
        execution: Option<ExecutionId>,
    ) -> ServiceResult<Checkpoint> {
        let cmd = self.ctx.command(principal, "checkpoint.create");
        self.ctx
            .traced(&cmd, Some(*session), async {
                self.ctx
                    .authorize_session(principal, session, Operation::SubmitInput)
                    .await?;
                checkpoint::create_explicit(&self.ctx, &cmd, session, execution, &self.version)
                    .await
            })
            .await
    }

    /// Export a sanitized diagnostic bundle. Returns the bundle metadata.
    pub async fn export(
        &self,
        principal: &Principal,
        req: &ExportRequest,
    ) -> ServiceResult<ExportedBundle> {
        let cmd = self.ctx.command(principal, "diagnostics.export");
        self.ctx
            .traced(&cmd, Some(req.session_id), async {
                export::export(
                    &self.ctx,
                    &self.sanitizer,
                    self.artifacts.as_ref(),
                    principal,
                    req,
                    &self.version,
                )
                .await
                .map(|(b, _)| b)
            })
            .await
    }

    /// Build a bundle without storing it (tests, `craft debug export` to a
    /// file). Same authorization as [`export`](Self::export).
    pub async fn export_bytes(
        &self,
        principal: &Principal,
        req: &ExportRequest,
    ) -> ServiceResult<Vec<u8>> {
        self.ctx
            .authorize_session(principal, &req.session_id, Operation::Get)
            .await?;
        if req.include_raw || req.capture == craft_domain::entities::CapturePolicy::Diagnostic {
            principal.require_raw_payload()?;
        }
        Ok(
            export::build(&self.ctx, self.sanitizer.as_ref(), req, &self.version)
                .await?
                .bytes,
        )
    }
}
