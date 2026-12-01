//! Domain to wire mapping for `execution`, plus the id and value helpers shared
//! by the debugging namespaces (`transcript`, `invocation`, `checkpoint`,
//! `agent`, `runtime`, `process`).
//!
//! # Identifier prefixes
//!
//! Most identifiers have the same prefix in the domain and on the wire. Four
//! do not, and are re-prefixed through [`rewire`] / [`unwire`] (the uuid body
//! is preserved, so the mapping is bijective):
//!
//! | Wire | Domain |
//! |---|---|
//! | `chk_` checkpoint | `ckp_` |
//! | `tli_` tool invocation | `tex_` tool execution |
//! | `msg_` transcript entry | `itm_` item |
//! | `agt_` agent | free-form agent name (see [`agent_to_wire`]) |
//!
//! # Execution fields not carried by the domain
//!
//! `Execution.agent_id`, `runtime_id`, `worker_id`, `capture_level`,
//! `first_event_sequence`, `last_event_sequence` and `stats` are `None`: the
//! domain entity does not record them.

use std::fmt::Display;
use std::str::FromStr;

use craft_domain::entities as d;
use craft_protocol::dto as w;
use craft_protocol::error::ErrorKind;
use craft_protocol::ids as wid;
use serde_json::Value;

use super::common::{HandlerError, HandlerResult, dom, enum_to_wire, wire};
use crate::error_map::{internal_error, sanitize_message, validation_error};

/// Rewrites the prefix of a domain identifier (`<prefix>_<body>`) to
/// `wire_prefix` and parses it as the wire identifier type.
///
/// # Errors
///
/// An internal error when the identifier is not representable.
pub(crate) fn rewire<W: TryFrom<String>>(
    domain: &impl Display,
    wire_prefix: &str,
) -> HandlerResult<W> {
    let text = domain.to_string();
    let body = text.split_once('_').map_or(text.as_str(), |(_, b)| b);
    W::try_from(format!("{wire_prefix}_{body}")).map_err(|_| {
        HandlerError::Rpc(internal_error(
            "identifier not representable on the wire",
            None,
        ))
    })
}

/// Parses a wire identifier into a domain identifier whose prefix differs
/// (`domain_prefix`).
///
/// # Errors
///
/// A validation error naming `field` when the identifier is malformed.
pub(crate) fn unwire<D: FromStr>(
    wire_id: &str,
    domain_prefix: &str,
    field: &str,
) -> HandlerResult<D> {
    let body = wire_id.split_once('_').map_or("", |(_, b)| b);
    dom(format!("{domain_prefix}_{body}"), field)
}

/// A domain agent name as a wire agent id (`agt_<name>`); characters outside
/// the wire alphabet become `_` (lossy for names containing `.`, `:`, `/`,
/// `@` or `+`).
pub(crate) fn agent_to_wire(agent: &impl Display) -> HandlerResult<wid::AgentId> {
    let name: String = agent
        .to_string()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    wid::AgentId::new(format!("agt_{name}"))
        .map_err(|_| HandlerError::Rpc(internal_error("agent id not representable", None)))
}

/// A wire agent id as a domain agent name.
pub(crate) fn agent_to_domain(agent: &wid::AgentId) -> HandlerResult<craft_domain::names::AgentId> {
    let name = agent
        .as_str()
        .strip_prefix("agt_")
        .unwrap_or(agent.as_str());
    craft_domain::names::AgentId::new(name)
        .map_err(|e| HandlerError::Rpc(validation_error("agent_id", &e.message)))
}

/// Domain error info as a wire error summary. The kind is the domain code when
/// it names a protocol kind, else `unknown`; the code is kept in `details`.
pub(crate) fn error_summary(e: &d::ErrorInfo) -> w::ErrorSummary {
    let kind: ErrorKind =
        serde_json::from_value(Value::String(e.code.clone())).unwrap_or(ErrorKind::Unknown);
    w::ErrorSummary {
        kind,
        message: sanitize_message(&e.message),
        retryable: e.retryable,
        details: Some(serde_json::json!({ "code": e.code })),
    }
}

/// Domain token usage as wire token usage.
pub(crate) fn token_usage(u: &d::TokenUsage) -> w::TokenUsage {
    w::TokenUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_tokens: Some(u.cached_input_tokens),
        reasoning_tokens: Some(u.reasoning_tokens),
    }
}

/// A domain artifact reference as a wire reference. The domain reference
/// carries no media type, name, size or availability: those are `None` /
/// defaults and the sensitivity is chosen by the caller.
pub(crate) fn artifact_ref(
    a: &d::ArtifactRef,
    sensitivity: w::ArtifactSensitivity,
) -> HandlerResult<w::ArtifactRef> {
    Ok(w::ArtifactRef {
        artifact_id: wire(&a.artifact_id)?,
        media_type: None,
        name: None,
        size_bytes: None,
        content_hash: a.sha256.clone(),
        sensitivity,
        available: true,
        redacted: false,
        expires_at: None,
    })
}

/// A JSON value as a JSON object (non-objects are wrapped as `{"value": ..}`).
pub(crate) fn json_object(v: &Value) -> w::JsonObject {
    match v {
        Value::Object(m) => m.clone(),
        Value::Null => w::JsonObject::new(),
        other => {
            let mut m = w::JsonObject::new();
            m.insert("value".to_owned(), other.clone());
            m
        }
    }
}

/// Wire execution.
pub(crate) fn execution(e: &d::Execution) -> HandlerResult<w::Execution> {
    Ok(w::Execution {
        schema_version: w::default_schema_version(),
        id: wire(&e.id)?,
        session_id: wire(&e.session_id)?,
        parent_execution_id: e.parent_execution_id.as_ref().map(wire).transpose()?,
        kind: enum_to_wire(&e.kind)?,
        status: enum_to_wire(&e.status)?,
        agent_id: None,
        runtime_id: None,
        worker_id: None,
        branched_from_checkpoint_id: e
            .source_checkpoint_id
            .as_ref()
            .map(|c| rewire(c, "chk"))
            .transpose()?,
        replay_id: e.replay_id.as_ref().map(wire).transpose()?,
        runtime_version: Some(e.runtime_version.clone()),
        configuration_snapshot_id: e
            .configuration_snapshot
            .as_ref()
            .map(|a| wire(&a.artifact_id))
            .transpose()?,
        capture_level: None,
        first_event_sequence: None,
        last_event_sequence: None,
        stats: None,
        error: e.error.as_ref().map(error_summary),
        created_at: e.created_at,
        started_at: e.started_at,
        completed_at: e.completed_at,
    })
}

/// Whether `status` is selected by the filter (an empty filter selects all).
pub(crate) fn status_selected(
    filter: &[w::ExecutionStatus],
    status: &craft_domain::state::ExecutionStatus,
) -> bool {
    filter.is_empty()
        || enum_to_wire::<_, w::ExecutionStatus>(status).is_ok_and(|s| filter.contains(&s))
}

/// Offset-based paging over an in-memory snapshot (used where the repositories
/// offer no cursor over the requested filter). The cursor is `o<offset>`;
/// anything else is `-32007 cursor_invalid`. The snapshot is re-read on every
/// call, so pages are only stable while the underlying set does not change.
///
/// # Errors
///
/// `cursor_invalid` for a malformed cursor.
pub(crate) fn offset_page<T>(
    items: Vec<T>,
    cursor: Option<&str>,
    limit: u32,
) -> HandlerResult<(Vec<T>, Option<String>)> {
    let offset = match cursor {
        None => 0usize,
        Some(c) => c
            .strip_prefix('o')
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| {
                HandlerError::Rpc(craft_protocol::events::cursor_invalid_error(
                    &craft_protocol::events::CursorInvalidDetails {
                        reason: "malformed page cursor".to_owned(),
                        head_sequence: None,
                    },
                ))
            })?,
    };
    let limit = limit.clamp(1, craft_protocol::pagination::MAX_PAGE_LIMIT) as usize;
    let total = items.len();
    let page: Vec<T> = items.into_iter().skip(offset).take(limit).collect();
    let next = (offset + page.len() < total).then(|| format!("o{}", offset + page.len()));
    Ok((page, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewire_roundtrips_prefixes() {
        let id = craft_domain::ids::CheckpointId::new();
        let wire_id: wid::CheckpointId = rewire(&id, "chk").unwrap();
        assert!(wire_id.as_str().starts_with("chk_"));
        let back: craft_domain::ids::CheckpointId = unwire(wire_id.as_str(), "ckp", "id").unwrap();
        assert_eq!(back, id);
        assert!(unwire::<craft_domain::ids::CheckpointId>("chk_nope", "ckp", "id").is_err());
    }

    #[test]
    fn agent_names_are_sanitized() {
        let a = craft_domain::names::AgentId::new("build.agent:v1").unwrap();
        assert_eq!(agent_to_wire(&a).unwrap().as_str(), "agt_build_agent_v1");
    }
}
