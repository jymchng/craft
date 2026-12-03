//! `memory.*` mapping: domain memory entries, revisions and changes to the
//! wire DTOs, and request params to the application's memory requests.

use craft_application::ports::{BodyEdit, MemoryPatch, MemoryStatusFilter, MemoryTarget};
use craft_application::services::{
    ExportedFile, ImportConflict, ImportFile, ImportOutcome, ImportResult, MemoryContext,
};
use craft_domain::entities::{
    LinkRelation, MemoryChange, MemoryClaimCheck, MemoryEntry, MemoryName, MemoryOrigin,
    MemoryRevision, MemoryScope, MemoryScopeKind,
};
use craft_protocol::dto as w;
use craft_protocol::methods::{
    self as m, MemoryContextParams, MemoryImportItem, MemoryTargetParams,
};

use super::{HandlerResult, dom, enum_to_domain, enum_to_wire, wire};
use crate::error_map::validation_error;

/// The context of a call.
///
/// # Errors
///
/// `invalid_params` for a malformed id.
pub fn context(p: &MemoryContextParams) -> HandlerResult<MemoryContext> {
    Ok(MemoryContext {
        session_id: p
            .session_id
            .as_ref()
            .map(|s| dom(s.as_str(), "session_id"))
            .transpose()?,
        workspace_id: p
            .workspace_id
            .as_ref()
            .map(|s| dom(s.as_str(), "workspace_id"))
            .transpose()?,
        project_id: p
            .project_id
            .as_ref()
            .map(|s| dom(s.as_str(), "project_id"))
            .transpose()?,
    })
}

/// A name in a request.
///
/// # Errors
///
/// A validation error naming `field` when it is not a slug.
pub fn name(value: &str, field: &str) -> HandlerResult<MemoryName> {
    MemoryName::new(value).map_err(|e| validation_error(field, &e.message).into())
}

/// A scope kind in a request.
///
/// # Errors
///
/// A validation error for `unknown`.
pub fn scope_kind(k: w::MemoryScopeKind, field: &str) -> HandlerResult<MemoryScopeKind> {
    enum_to_domain(&k, field)
}

/// The addressed entry: `memory_id` or `name` (exactly one).
///
/// # Errors
///
/// A validation error when neither or both are given.
pub fn target(p: &MemoryTargetParams) -> HandlerResult<MemoryTarget> {
    match (&p.memory_id, &p.name) {
        (Some(id), None) => Ok(MemoryTarget::Id(dom(id.as_str(), "memory_id")?)),
        (None, Some(n)) => Ok(MemoryTarget::Name {
            name: name(n, "name")?,
            scope: p.scope.map(|k| scope_kind(k, "scope")).transpose()?,
        }),
        _ => Err(validation_error("memory_id", "give exactly one of memory_id and name").into()),
    }
}

/// A link relation.
///
/// # Errors
///
/// A validation error for `unknown`.
pub fn relation(r: w::MemoryLinkRelation) -> HandlerResult<LinkRelation> {
    enum_to_domain(&r, "relation")
}

/// The list status filter.
#[must_use]
pub const fn status_filter(s: m::MemoryStatusFilter) -> MemoryStatusFilter {
    match s {
        m::MemoryStatusFilter::Deleted => MemoryStatusFilter::Deleted,
        m::MemoryStatusFilter::Any => MemoryStatusFilter::Any,
        m::MemoryStatusFilter::Active | m::MemoryStatusFilter::Unknown => {
            MemoryStatusFilter::Active
        }
    }
}

/// `memory.update` params to a patch.
///
/// # Errors
///
/// A validation error for more than one body edit or a malformed field.
pub fn patch(p: &m::MemoryUpdateParams) -> HandlerResult<MemoryPatch> {
    let edits = [
        p.body.is_some(),
        p.str_replace.is_some(),
        p.insert.is_some(),
    ]
    .iter()
    .filter(|b| **b)
    .count();
    if edits > 1 {
        return Err(
            validation_error("body", "give at most one of body, str_replace and insert").into(),
        );
    }
    let body = if let Some(b) = &p.body {
        Some(BodyEdit::Replace(b.clone()))
    } else if let Some(r) = &p.str_replace {
        Some(BodyEdit::StrReplace {
            old: r.old.clone(),
            new: r.new.clone(),
        })
    } else {
        p.insert.as_ref().map(|i| BodyEdit::Insert {
            line: usize::try_from(i.line).unwrap_or(usize::MAX),
            text: i.text.clone(),
        })
    };
    Ok(MemoryPatch {
        target: target(&p.target)?,
        expected_revision: p.expected_revision,
        name: p
            .new_name
            .as_deref()
            .map(|n| name(n, "new_name"))
            .transpose()?,
        description: p.description.clone(),
        body,
    })
}

/// A scope reference.
#[must_use]
pub fn scope_ref(s: &MemoryScope) -> w::MemoryScopeRef {
    w::MemoryScopeRef {
        kind: enum_to_wire(&s.kind()).unwrap_or(w::MemoryScopeKind::Unknown),
        id: s.key(),
    }
}

fn origin(o: &MemoryOrigin) -> HandlerResult<w::MemoryOrigin> {
    Ok(w::MemoryOrigin {
        actor: enum_to_wire(&o.actor)?,
        session_id: o.session_id.as_ref().map(wire).transpose()?,
        turn_id: o.turn_id.as_ref().map(wire).transpose()?,
        tool_execution_id: o.tool_execution_id.as_ref().map(wire).transpose()?,
        tainted_by: o.tainted_by.iter().map(ToString::to_string).collect(),
    })
}

/// An entry without its body.
///
/// # Errors
///
/// An internal error when a stored value is not representable.
pub fn summary(e: &MemoryEntry) -> HandlerResult<w::MemorySummary> {
    Ok(w::MemorySummary {
        memory_id: wire(&e.id)?,
        scope: scope_ref(&e.scope),
        name: e.content.name.to_string(),
        memory_type: enum_to_wire(&e.content.memory_type)?,
        description: e.content.description.clone(),
        status: enum_to_wire(&e.status)?,
        revision: e.revision,
        change_seq: e.change_seq,
        created_at: e.created_at,
        modified_at: e.modified_at,
        verified_at: e.verified_at,
        origin: origin(&e.origin)?,
    })
}

/// An entry with its body and the latest claim checks.
///
/// # Errors
///
/// An internal error when a stored value is not representable.
pub fn memory(e: &MemoryEntry, checks: &[MemoryClaimCheck]) -> HandlerResult<w::Memory> {
    let links = e
        .content
        .links
        .iter()
        .map(|l| {
            Ok(w::MemoryLink {
                to: l.to.to_string(),
                relation: enum_to_wire(&l.relation)?,
                source: enum_to_wire(&l.source)?,
            })
        })
        .collect::<HandlerResult<_>>()?;
    let claims = e
        .content
        .claims
        .iter()
        .map(|c| {
            let check = checks.iter().find(|k| &k.claim == c);
            Ok(w::MemoryClaim {
                kind: enum_to_wire(&c.kind)?,
                value: c.value.clone(),
                result: check.map(|k| enum_to_wire(&k.result)).transpose()?,
                checked_at: check.map(|k| k.checked_at),
            })
        })
        .collect::<HandlerResult<_>>()?;
    Ok(w::Memory {
        summary: summary(e)?,
        body: e.content.body.clone(),
        links,
        claims,
    })
}

/// One revision of a history listing.
///
/// # Errors
///
/// An internal error when a stored value is not representable.
pub fn revision(r: &MemoryRevision) -> HandlerResult<w::MemoryRevisionInfo> {
    Ok(w::MemoryRevisionInfo {
        memory_id: wire(&r.memory_id)?,
        revision: r.revision,
        change: enum_to_wire(&r.change)?,
        status: enum_to_wire(&r.status)?,
        name: r.content.name.to_string(),
        memory_type: enum_to_wire(&r.content.memory_type)?,
        description: r.content.description.clone(),
        content_sha256: r.content_sha256.clone(),
        change_seq: r.change_seq,
        origin: origin(&r.origin)?,
        reason: r.reason.clone(),
        recorded_at: r.recorded_at,
    })
}

/// One change of the feed.
///
/// # Errors
///
/// An internal error when a stored value is not representable.
pub fn change(c: &MemoryChange) -> HandlerResult<w::MemoryChange> {
    Ok(w::MemoryChange {
        seq: c.seq,
        memory_id: wire(&c.memory_id)?,
        revision: c.revision,
        kind: enum_to_wire(&c.kind)?,
        scope: scope_ref(&c.scope),
        name: c.name.to_string(),
        at: c.at,
    })
}

/// Exported files.
#[must_use]
pub fn files(files: Vec<ExportedFile>) -> Vec<w::MemoryFileDto> {
    files
        .into_iter()
        .map(|f| w::MemoryFileDto {
            path: f.path,
            content: f.content,
        })
        .collect()
}

/// Files offered to `memory.import`.
#[must_use]
pub fn import_files(files: &[w::MemoryFileDto]) -> Vec<ImportFile> {
    files
        .iter()
        .map(|f| ImportFile {
            path: f.path.clone(),
            content: f.content.clone(),
        })
        .collect()
}

/// The import conflict policy.
#[must_use]
pub const fn conflict(c: m::MemoryImportConflict) -> ImportConflict {
    match c {
        m::MemoryImportConflict::Update => ImportConflict::Update,
        m::MemoryImportConflict::Skip | m::MemoryImportConflict::Unknown => ImportConflict::Skip,
    }
}

/// The import report.
///
/// # Errors
///
/// An internal error when a stored value is not representable.
pub fn import_result(results: &[ImportResult]) -> HandlerResult<m::MemoryImportResult> {
    let mut out = m::MemoryImportResult {
        items: Vec::with_capacity(results.len()),
        created: 0,
        updated: 0,
        skipped: 0,
        failed: 0,
    };
    for r in results {
        let outcome = match r.outcome {
            ImportOutcome::Created => {
                out.created += 1;
                m::MemoryImportOutcome::Created
            }
            ImportOutcome::Updated => {
                out.updated += 1;
                m::MemoryImportOutcome::Updated
            }
            ImportOutcome::Unchanged => {
                out.skipped += 1;
                m::MemoryImportOutcome::Unchanged
            }
            ImportOutcome::Skipped => {
                out.skipped += 1;
                m::MemoryImportOutcome::Skipped
            }
            ImportOutcome::Failed => {
                out.failed += 1;
                m::MemoryImportOutcome::Failed
            }
        };
        out.items.push(MemoryImportItem {
            path: r.path.clone(),
            outcome,
            memory_id: r.memory_id.as_ref().map(wire).transpose()?,
            name: r.name.as_ref().map(ToString::to_string),
            reason: r.reason.clone(),
        });
    }
    Ok(out)
}
