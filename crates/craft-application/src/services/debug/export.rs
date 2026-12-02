//! Sanitized diagnostic export (`diagnostics.export`, PRD 04 §12, §14).
//!
//! A bundle is a **copy** of the session's debugging data at export time,
//! written as one artifact (JSON document or NDJSON records):
//!
//! | Section | Content at `minimal` | Added at `standard` | Added at `diagnostic` |
//! |---|---|---|---|
//! | `session` | ids, status, timestamps, tags | title, config (sanitized) | - |
//! | `executions` | kind, status, timing, errors | - | - |
//! | `transcript` | item ids, kinds, statuses, ordinals | item content (sanitized) | - |
//! | `events` | envelopes (type, sequence, ids) | payloads (sanitized) | - |
//! | `provider_invocations` | provider, model, status, timing, usage | normalized payload references | raw payload references (`include_raw`) |
//! | `tool_invocations` | tool, status, timing, side-effect class, replay policy, permission decision | input (sanitized), output references | - |
//! | `traces` | spans (correlation and timing only) | - | - |
//! | `checkpoints` | metadata, pending work | - | - |
//! | `replays` | manifests | - | - |
//! | `logs` | skipped (logs are not stored per session) | - | - |
//!
//! Every value passes through the [`PayloadSanitizer`] (secrets redacted;
//! the count is reported). Raw provider payload references appear only with
//! `include_raw`, which needs `capture: diagnostic` and the separate
//! `raw_payload.read` grant. Bounds: at most [`MAX_EXPORT_EVENTS`] events and
//! [`MAX_EXPORT_ITEMS`] items; truncation is reported in `warnings`.

use std::sync::Arc;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use craft_domain::authz::Operation;
use craft_domain::entities::{ArtifactRef, CapturePolicy};
use craft_domain::ids::{ArtifactId, ExecutionId, SessionId};
use craft_domain::sequence::{Ordinal, Sequence};
use serde_json::{Map, Value, json};

use super::records::MAX_RECORDS;
use crate::ports::{
    ArtifactStore, EventFilter, MAX_PAGE_LIMIT, PageRequest, PayloadSanitizer, TranscriptAnchor,
    TranscriptFilter,
};
use crate::services::context::ServiceContext;
use crate::services::error::{ServiceError, ServiceResult};
use crate::services::principal::Principal;

/// Most events written to one bundle.
pub const MAX_EXPORT_EVENTS: usize = 50_000;
/// Most transcript items written to one bundle.
pub const MAX_EXPORT_ITEMS: usize = 20_000;
/// Bundle format marker.
pub const BUNDLE_FORMAT: &str = "craft.diagnostic-bundle";

/// A bundle section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ExportSection {
    /// Session metadata.
    Session,
    /// Executions.
    Executions,
    /// Transcript.
    Transcript,
    /// Durable events.
    Events,
    /// Provider invocations.
    ProviderInvocations,
    /// Tool invocations.
    ToolInvocations,
    /// Spans.
    Traces,
    /// Checkpoints.
    Checkpoints,
    /// Replays.
    Replays,
    /// Server logs.
    Logs,
}

impl ExportSection {
    /// Every section.
    pub const ALL: [ExportSection; 10] = [
        Self::Session,
        Self::Executions,
        Self::Transcript,
        Self::Events,
        Self::ProviderInvocations,
        Self::ToolInvocations,
        Self::Traces,
        Self::Checkpoints,
        Self::Replays,
        Self::Logs,
    ];

    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Executions => "executions",
            Self::Transcript => "transcript",
            Self::Events => "events",
            Self::ProviderInvocations => "provider_invocations",
            Self::ToolInvocations => "tool_invocations",
            Self::Traces => "traces",
            Self::Checkpoints => "checkpoints",
            Self::Replays => "replays",
            Self::Logs => "logs",
        }
    }
}

/// Parameters of an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    /// Session.
    pub session_id: SessionId,
    /// Restrict to one execution.
    pub execution_id: Option<ExecutionId>,
    /// Sections (empty = all).
    pub sections: Vec<ExportSection>,
    /// Newline-delimited JSON instead of one document.
    pub ndjson: bool,
    /// First event sequence.
    pub from_sequence: Option<u64>,
    /// Last event sequence.
    pub through_sequence: Option<u64>,
    /// Highest capture level of exported content.
    pub capture: CapturePolicy,
    /// Include raw provider payload references.
    pub include_raw: bool,
    /// Why (required with `include_raw`; recorded in the bundle).
    pub reason: Option<String>,
}

impl ExportRequest {
    /// A sanitized, `standard` export of the whole session.
    #[must_use]
    pub fn sanitized(session_id: SessionId) -> Self {
        Self {
            session_id,
            execution_id: None,
            sections: Vec::new(),
            ndjson: false,
            from_sequence: None,
            through_sequence: None,
            capture: CapturePolicy::Standard,
            include_raw: false,
            reason: None,
        }
    }
}

/// What was exported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedBundle {
    /// The bundle artifact.
    pub artifact: ArtifactRef,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Session.
    pub session_id: SessionId,
    /// Capture level of the content.
    pub capture: CapturePolicy,
    /// Sanitization applied (always true: values pass the sanitizer).
    pub sanitized: bool,
    /// Raw payload references included.
    pub includes_raw: bool,
    /// Sections included.
    pub sections: Vec<ExportSection>,
    /// NDJSON.
    pub ndjson: bool,
    /// First exported event sequence.
    pub from_sequence: Option<u64>,
    /// Last exported event sequence.
    pub through_sequence: Option<u64>,
    /// Values replaced by redaction markers.
    pub values_redacted: u64,
    /// Skipped or truncated sections.
    pub warnings: Vec<String>,
    /// Generator version.
    pub generator_version: String,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}

/// The bytes of a bundle plus what was exported (testable without a store).
#[derive(Debug, Clone)]
pub(crate) struct BuiltBundle {
    pub bytes: Vec<u8>,
    pub sections: Vec<ExportSection>,
    pub from_sequence: Option<u64>,
    pub through_sequence: Option<u64>,
    pub values_redacted: u64,
    pub warnings: Vec<String>,
}

fn to_json<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn drop_keys(v: &mut Value, keys: &[&str]) {
    if let Value::Object(m) = v {
        for k in keys {
            m.remove(*k);
        }
    }
}

/// Collect the sections of a bundle.
#[allow(clippy::too_many_lines)]
pub(crate) async fn build(
    ctx: &ServiceContext,
    sanitizer: &dyn PayloadSanitizer,
    req: &ExportRequest,
    generator_version: &str,
) -> ServiceResult<BuiltBundle> {
    let minimal = req.capture == CapturePolicy::Minimal;
    let raw = req.include_raw && req.capture == CapturePolicy::Diagnostic;
    let mut sections: Vec<ExportSection> = if req.sections.is_empty() {
        ExportSection::ALL.to_vec()
    } else {
        let mut s = req.sections.clone();
        s.sort();
        s.dedup();
        s
    };
    let mut warnings = Vec::new();
    let mut out: Vec<(ExportSection, Vec<Value>)> = Vec::new();
    let session = ctx.ports.sessions.get(&req.session_id).await?.value;
    let mut from_seq = None;
    let mut through_seq = None;

    // Executions in scope.
    let mut executions = Vec::new();
    let mut page = PageRequest::first(MAX_PAGE_LIMIT);
    loop {
        let p = ctx
            .ports
            .executions
            .list_by_session(&req.session_id, &page)
            .await?;
        executions.extend(
            p.items
                .into_iter()
                .map(|v| v.value)
                .filter(|e| req.execution_id.is_none_or(|x| x == e.id)),
        );
        match p.next_cursor {
            Some(c) if executions.len() < MAX_RECORDS => {
                page = PageRequest::after(c, MAX_PAGE_LIMIT)
            }
            _ => break,
        }
    }

    for section in sections.clone() {
        let mut records: Vec<Value> = Vec::new();
        match section {
            ExportSection::Session => {
                let mut v = to_json(&session);
                if minimal {
                    drop_keys(&mut v, &["title", "description", "config", "metadata"]);
                }
                records.push(v);
            }
            ExportSection::Executions => records.extend(executions.iter().map(to_json)),
            ExportSection::Transcript => {
                let mut after: Option<Ordinal> = None;
                loop {
                    let anchor = match after {
                        None => TranscriptAnchor::After(Ordinal::FIRST),
                        Some(o) => TranscriptAnchor::After(o),
                    };
                    // `After(FIRST)` skips ordinal 1: read it explicitly first.
                    let page = if after.is_none() {
                        let first = ctx
                            .ports
                            .transcript
                            .page(
                                &req.session_id,
                                TranscriptAnchor::Before(Ordinal::FIRST.next()),
                                1,
                                &TranscriptFilter::default(),
                            )
                            .await?;
                        let mut rest = ctx
                            .ports
                            .transcript
                            .page(
                                &req.session_id,
                                anchor,
                                MAX_PAGE_LIMIT,
                                &TranscriptFilter::default(),
                            )
                            .await?;
                        let mut items = first.items;
                        items.append(&mut rest.items);
                        rest.items = items;
                        rest
                    } else {
                        ctx.ports
                            .transcript
                            .page(
                                &req.session_id,
                                anchor,
                                MAX_PAGE_LIMIT,
                                &TranscriptFilter::default(),
                            )
                            .await?
                    };
                    let Some(last) = page.last_ordinal() else {
                        break;
                    };
                    for item in page.items {
                        if req.execution_id.is_some() && item.execution_id != req.execution_id {
                            continue;
                        }
                        let mut v = to_json(&item);
                        if minimal {
                            drop_keys(&mut v, &["payload"]);
                            if let Value::Object(m) = &mut v {
                                m.insert("kind".to_owned(), to_json(&item.kind()));
                            }
                        }
                        records.push(v);
                    }
                    if !page.has_more_after || records.len() >= MAX_EXPORT_ITEMS {
                        if page.has_more_after {
                            warnings
                                .push(format!("transcript truncated at {MAX_EXPORT_ITEMS} items"));
                        }
                        break;
                    }
                    after = Some(last);
                }
            }
            ExportSection::Events => {
                let filter = EventFilter {
                    execution_id: req.execution_id,
                    exclude_ephemeral: true,
                    ..EventFilter::default()
                };
                let through = match req.through_sequence {
                    Some(t) => Some(Sequence::new(t).map_err(ServiceError::internal)?),
                    None => None,
                };
                let mut after = match req.from_sequence {
                    Some(f) if f > 1 => Some(Sequence::new(f - 1).map_err(ServiceError::internal)?),
                    _ => None,
                };
                loop {
                    let batch = ctx
                        .ports
                        .events
                        .read_range(&req.session_id, after, through, MAX_PAGE_LIMIT, &filter)
                        .await?;
                    let Some(last) = batch.last().map(|e| e.sequence) else {
                        break;
                    };
                    for ev in batch {
                        from_seq.get_or_insert(ev.sequence.get());
                        through_seq = Some(ev.sequence.get());
                        let env = &ev.envelope;
                        let mut v = json!({
                            "sequence": ev.sequence.get(),
                            "event_id": env.event_id.to_string(),
                            "event_type": env.event_type.as_str(),
                            "schema_version": env.schema_version,
                            "occurred_at": env.timestamp,
                            "recorded_at": ev.recorded_at,
                            "turn_id": env.turn_id.map(|t| t.to_string()),
                            "execution_id": env.execution_id.map(|t| t.to_string()),
                            "runtime_id": env.runtime_id.map(|t| t.to_string()),
                            "trace_id": env.trace_id.map(|t| t.to_string()),
                            "span_id": env.span_id.map(|t| t.to_string()),
                            "correlation_id": env.correlation_id.to_string(),
                        });
                        if !minimal && let Value::Object(m) = &mut v {
                            m.insert(
                                "payload".to_owned(),
                                env.payload.to_value().unwrap_or(Value::Null),
                            );
                        }
                        records.push(v);
                    }
                    if records.len() >= MAX_EXPORT_EVENTS {
                        warnings.push(format!("events truncated at {MAX_EXPORT_EVENTS}"));
                        break;
                    }
                    after = Some(last);
                }
            }
            ExportSection::ProviderInvocations => {
                for e in &executions {
                    let mut page = PageRequest::first(MAX_PAGE_LIMIT);
                    loop {
                        let p = ctx
                            .ports
                            .provider_invocations
                            .list_by_execution(&e.id, &page)
                            .await?;
                        for inv in p.items {
                            let mut v = to_json(&inv);
                            if !raw {
                                drop_keys(&mut v, &["raw_request", "raw_response"]);
                            }
                            if minimal {
                                drop_keys(
                                    &mut v,
                                    &[
                                        "normalized_request",
                                        "normalized_response",
                                        "request_params",
                                    ],
                                );
                            }
                            records.push(v);
                        }
                        match p.next_cursor {
                            Some(c) if records.len() < MAX_RECORDS => {
                                page = PageRequest::after(c, MAX_PAGE_LIMIT)
                            }
                            _ => break,
                        }
                    }
                }
            }
            ExportSection::ToolInvocations => {
                for e in &executions {
                    let mut page = PageRequest::first(MAX_PAGE_LIMIT);
                    loop {
                        let p = ctx
                            .ports
                            .tool_executions
                            .list_by_execution(&e.id, &page)
                            .await?;
                        for t in p.items {
                            let mut v = to_json(&t);
                            if minimal {
                                drop_keys(&mut v, &["input", "input_artifact", "output_artifact"]);
                            }
                            records.push(v);
                        }
                        match p.next_cursor {
                            Some(c) if records.len() < MAX_RECORDS => {
                                page = PageRequest::after(c, MAX_PAGE_LIMIT)
                            }
                            _ => break,
                        }
                    }
                }
            }
            ExportSection::Traces => {
                let mut page = PageRequest::first(MAX_PAGE_LIMIT);
                loop {
                    let p = ctx
                        .ports
                        .spans
                        .list_by_session(&req.session_id, &page)
                        .await?;
                    records.extend(
                        p.items
                            .iter()
                            .filter(|s| {
                                req.execution_id.is_none() || s.execution_id == req.execution_id
                            })
                            .map(to_json),
                    );
                    match p.next_cursor {
                        Some(c) if records.len() < MAX_RECORDS => {
                            page = PageRequest::after(c, MAX_PAGE_LIMIT)
                        }
                        _ => break,
                    }
                }
            }
            ExportSection::Checkpoints => {
                let mut page = PageRequest::first(MAX_PAGE_LIMIT);
                loop {
                    let p = ctx.ports.checkpoints.list(&req.session_id, &page).await?;
                    for c in p.items {
                        let mut v = to_json(&c);
                        // The opaque state is replaced by its decoded metadata.
                        drop_keys(&mut v, &["state"]);
                        if let (Value::Object(m), Ok(payload)) = (&mut v, c.payload()) {
                            m.insert("content_hash".to_owned(), to_json(&payload.content_hash));
                            m.insert("execution_id".to_owned(), to_json(&payload.execution_id));
                            m.insert(
                                "runtime_version".to_owned(),
                                to_json(&payload.runtime_version),
                            );
                            m.insert("pending_work".to_owned(), to_json(&payload.pending_work));
                        }
                        records.push(v);
                    }
                    match p.next_cursor {
                        Some(c) if records.len() < MAX_RECORDS => {
                            page = PageRequest::after(c, MAX_PAGE_LIMIT)
                        }
                        _ => break,
                    }
                }
            }
            ExportSection::Replays => {
                let mut page = PageRequest::first(MAX_PAGE_LIMIT);
                loop {
                    let p = ctx
                        .ports
                        .replays
                        .list_by_session(&req.session_id, &page)
                        .await?;
                    records.extend(p.items.iter().map(to_json));
                    match p.next_cursor {
                        Some(c) if records.len() < MAX_RECORDS => {
                            page = PageRequest::after(c, MAX_PAGE_LIMIT)
                        }
                        _ => break,
                    }
                }
            }
            ExportSection::Logs => {
                warnings.push(
                    "logs: server logs are not stored per session; correlate with the daemon log by correlation_id"
                        .to_owned(),
                );
                sections.retain(|s| *s != ExportSection::Logs);
                continue;
            }
        }
        out.push((section, records));
    }

    let mut total_redacted = 0u64;
    let mut sanitize = |v: Value| -> Value {
        let (clean, n) = sanitizer.sanitize_value(&v);
        total_redacted += n;
        clean
    };
    let header = json!({
        "schema_version": 1,
        "format": BUNDLE_FORMAT,
        "generator_version": generator_version,
        "session_id": req.session_id.to_string(),
        "execution_id": req.execution_id.map(|e| e.to_string()),
        "capture_level": to_json(&req.capture),
        "includes_raw": raw,
        "reason": req.reason,
        "sections": sections.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        "warnings": warnings,
    });
    let bytes = if req.ndjson {
        let mut buf = Vec::new();
        let mut line = |v: &Value| -> ServiceResult<()> {
            serde_json::to_writer(&mut buf, v).map_err(ServiceError::internal)?;
            buf.push(b'\n');
            Ok(())
        };
        line(&json!({"header": header}))?;
        for (section, records) in out {
            for r in records {
                let clean = sanitize(r);
                line(&json!({"section": section.as_str(), "record": clean}))?;
            }
        }
        buf
    } else {
        let mut body = Map::new();
        body.insert("header".to_owned(), header);
        let mut secs = Map::new();
        for (section, records) in out {
            let clean: Vec<Value> = records.into_iter().map(&mut sanitize).collect();
            secs.insert(section.as_str().to_owned(), Value::Array(clean));
        }
        body.insert("sections".to_owned(), Value::Object(secs));
        serde_json::to_vec(&Value::Object(body)).map_err(ServiceError::internal)?
    };
    Ok(BuiltBundle {
        bytes,
        sections,
        from_sequence: from_seq,
        through_sequence: through_seq,
        values_redacted: total_redacted,
        warnings,
    })
}

/// Authorize, build and store a bundle.
pub(crate) async fn export(
    ctx: &ServiceContext,
    sanitizer: &Arc<dyn PayloadSanitizer>,
    artifacts: Option<&Arc<dyn ArtifactStore>>,
    principal: &Principal,
    req: &ExportRequest,
    generator_version: &str,
) -> ServiceResult<(ExportedBundle, Vec<u8>)> {
    ctx.authorize_session(principal, &req.session_id, Operation::Get)
        .await?;
    if req.include_raw || req.capture == CapturePolicy::Diagnostic {
        principal.require_raw_payload()?;
    }
    if req.include_raw {
        if req.capture != CapturePolicy::Diagnostic {
            return Err(ServiceError::validation(
                "include_raw",
                "requires capture level diagnostic",
            ));
        }
        if req.reason.as_deref().is_none_or(|r| r.trim().is_empty()) {
            return Err(ServiceError::validation(
                "reason",
                "required with include_raw",
            ));
        }
    }
    let store = artifacts
        .ok_or_else(|| ServiceError::unsupported("diagnostic export needs an artifact store"))?;
    let built = build(ctx, sanitizer.as_ref(), req, generator_version).await?;
    let media = if req.ndjson {
        "application/x-ndjson"
    } else {
        "application/json"
    };
    let put = store
        .put(Bytes::from(built.bytes.clone()), media, ctx.now())
        .await?;
    let artifact = ArtifactRef::with_hash(ArtifactId::new(), put.info.hash.as_str())?;
    Ok((
        ExportedBundle {
            artifact,
            size_bytes: put.info.size_bytes,
            session_id: req.session_id,
            capture: req.capture,
            sanitized: true,
            includes_raw: req.include_raw,
            sections: built.sections,
            ndjson: req.ndjson,
            from_sequence: built.from_sequence,
            through_sequence: built.through_sequence,
            values_redacted: built.values_redacted,
            warnings: built.warnings,
            generator_version: generator_version.to_owned(),
            created_at: ctx.now(),
        },
        built.bytes,
    ))
}
