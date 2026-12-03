//! Domain to wire mapping for the session controls (`session.set_model`,
//! `session.compact`, `session.context`, `session.usage`), the catalog
//! (`provider.list`, `model.list`) and the workspace views
//! (`workspace.list_files`, `workspace.status`, `workspace.diff`).
//!
//! Decisions worth knowing:
//!
//! * model capability tags are derived from the domain capability flags:
//!   `tools`, `streaming`, `vision`, `reasoning`, `structured_output`;
//! * `model.list` pages an in-memory, sorted list with an opaque keyset cursor
//!   (`ml1.<hex(provider NUL model)>`); a cursor from another filter fails with
//!   `-32602`;
//! * the reasoning effort accepts the domain's names (`minimal`, `low`,
//!   `medium`, `high`); anything else is a validation error.

use craft_application::services::ContextBreakdownReport;
use craft_application::services::{
    ChangeKind, ContextReport, DiffView, EntryKind, FilePage, ModelSelection, ModelSource,
    ProviderEntry, ScanSource, StatusView, UsageReport,
};
use craft_domain::entities::{ModelInfo, ReasoningEffort, TokenUsage, UsageTotals};
use craft_domain::names::{ModelId, ProviderId};
use craft_protocol::dto::{self as dto};
use craft_protocol::ids::{ItemId, SessionId};
use craft_protocol::methods::{
    CompactionSummary, ContextBreakdown, ContextCategory, ContextCategoryKind, FileListingSource,
    ModelSource as WireModelSource, ModelUsage, SessionContextResult, SessionSetModelParams,
    SessionUsageResult, WorkspaceChangeKind, WorkspaceDiffResult, WorkspaceEntryKind,
    WorkspaceFileDiff, WorkspaceFileEntry, WorkspaceFileStatus, WorkspaceListFilesResult,
    WorkspaceStatusResult,
};
use craft_protocol::pagination::{PageInfo, PageRequest};

use super::common::{HandlerResult, enum_to_wire, wire};
use crate::error_map::validation_error;

// ---- catalog ------------------------------------------------------------------

/// A provider entry on the wire.
#[must_use]
pub fn provider(p: &ProviderEntry) -> dto::ProviderInfo {
    dto::ProviderInfo {
        id: p.id.clone(),
        name: p.name.clone(),
        configured: p.configured,
        health: p.health.clone(),
    }
}

/// Model facts on the wire.
#[must_use]
pub fn model(m: &ModelInfo) -> dto::ModelInfo {
    let c = &m.capabilities;
    let mut capabilities = Vec::new();
    for (on, tag) in [
        (c.tool_calling, "tools"),
        (c.streaming, "streaming"),
        (c.image_input, "vision"),
        (c.reasoning, "reasoning"),
        (c.structured_output, "structured_output"),
    ] {
        if on {
            capabilities.push(tag.to_owned());
        }
    }
    dto::ModelInfo {
        id: m.id.as_str().to_owned(),
        provider_id: m.provider_id.as_str().to_owned(),
        name: m.display_name.clone(),
        context_window: Some(u64::from(c.context_window)),
        max_output_tokens: c.max_output_tokens.map(u64::from),
        capabilities,
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn model_key(m: &ModelInfo) -> String {
    format!("{}\u{0}{}", m.provider_id.as_str(), m.id.as_str())
}

/// One page of the sorted model list.
///
/// # Errors
///
/// A validation error for a malformed cursor.
pub fn model_page(
    models: &[ModelInfo],
    page: &PageRequest,
) -> HandlerResult<(Vec<dto::ModelInfo>, PageInfo)> {
    let after = match page.cursor.as_deref() {
        None => None,
        Some(c) => Some(
            c.strip_prefix("ml1.")
                .and_then(unhex)
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or_else(|| validation_error("cursor", "not a model.list cursor"))?,
        ),
    };
    let limit = usize::try_from(page.effective_limit()).unwrap_or(usize::MAX);
    let mut rest = models
        .iter()
        .filter(|m| after.as_deref().is_none_or(|a| model_key(m).as_str() > a));
    let items: Vec<&ModelInfo> = rest.by_ref().take(limit).collect();
    let next_cursor = if rest.next().is_some() {
        items
            .last()
            .map(|m| format!("ml1.{}", hex(model_key(m).as_bytes())))
    } else {
        None
    };
    Ok((
        items.into_iter().map(model).collect(),
        PageInfo { next_cursor },
    ))
}

// ---- session.set_model ------------------------------------------------------------

fn effort(raw: &str) -> HandlerResult<ReasoningEffort> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(|_| {
        validation_error(
            "reasoning_effort",
            "expected one of minimal, low, medium, high",
        )
        .into()
    })
}

/// Params of `session.set_model` to the application patch.
///
/// # Errors
///
/// Validation errors for malformed names.
pub fn model_selection(p: &SessionSetModelParams) -> HandlerResult<ModelSelection> {
    let name_err = |field: &str, e: &craft_domain::errors::ValidationError| {
        crate::mapping::HandlerError::from(validation_error(field, &e.message))
    };
    Ok(ModelSelection {
        provider: p
            .provider
            .as_ref()
            .map(|o| {
                o.as_deref()
                    .map(ProviderId::new)
                    .transpose()
                    .map_err(|e| name_err("provider", &e))
            })
            .transpose()?,
        model: p
            .model
            .as_ref()
            .map(|o| {
                o.as_deref()
                    .map(ModelId::new)
                    .transpose()
                    .map_err(|e| name_err("model", &e))
            })
            .transpose()?,
        reasoning_effort: p
            .reasoning_effort
            .as_ref()
            .map(|o| o.as_deref().map(effort).transpose())
            .transpose()?,
        expected_revision: p
            .expected_revision
            .map(craft_application::ports::Revision::from_raw),
    })
}

// ---- session.context / session.usage ------------------------------------------------

/// Context report on the wire.
///
/// # Errors
///
/// An internal error when a stored id cannot be represented.
pub fn context(r: &ContextReport) -> HandlerResult<SessionContextResult> {
    let last_compaction = r
        .last_compaction
        .as_ref()
        .map(|c| -> HandlerResult<CompactionSummary> {
            Ok(CompactionSummary {
                item_id: wire::<ItemId>(&c.item_id)?,
                created_at: c.facts.created_at,
                covers_from: c.facts.covers_from,
                covers_through: c.facts.covers_through,
                covered_items: c.facts.covered_items,
                trigger: c.facts.trigger.clone(),
                tokens_before: c.facts.tokens_before,
                tokens_after: c.facts.tokens_after,
            })
        })
        .transpose()?;
    Ok(SessionContextResult {
        session_id: wire::<SessionId>(&r.session_id)?,
        provider_id: r.provider.as_ref().map(|p| p.as_str().to_owned()),
        model_id: r.model.as_ref().map(|m| m.as_str().to_owned()),
        model_source: r.model_source.map(|s| match s {
            ModelSource::Session => WireModelSource::Session,
            ModelSource::LastRequest => WireModelSource::LastRequest,
            ModelSource::Default => WireModelSource::Default,
        }),
        context_window: r.context_window.map(u64::from),
        max_output_tokens: r.max_output_tokens.map(u64::from),
        max_context_tokens: r.max_context_tokens.map(u64::from),
        last_input_tokens: r.last_input_tokens,
        last_cached_input_tokens: r.last_cached_input_tokens,
        last_request_at: r.last_request_at,
        compaction_strategy: enum_to_wire::<_, String>(&r.strategy)?,
        compaction_threshold: r.compaction_threshold,
        summary_active: r.last_compaction.is_some(),
        last_compaction,
        auto_compact_at_tokens: r.auto_compact_at_tokens,
        breakdown: r
            .breakdown
            .as_ref()
            .map(|b| breakdown(b, r.last_request_model.as_ref())),
    })
}

/// The per-category breakdown of a request. Every token count of the
/// engine's accounting is its estimate; `free` is derived from them.
fn breakdown(b: &ContextBreakdownReport, model: Option<&ModelId>) -> ContextBreakdown {
    let a = &b.accounting;
    let category = |category, tokens| ContextCategory {
        category,
        tokens,
        estimated: true,
    };
    ContextBreakdown {
        context_window: a.context_window,
        categories: vec![
            category(ContextCategoryKind::System, a.system_tokens),
            category(ContextCategoryKind::Tools, a.tools_tokens),
            category(ContextCategoryKind::Skills, a.skills_tokens),
            category(ContextCategoryKind::Memory, a.memory_tokens),
            category(ContextCategoryKind::Messages, a.messages_tokens),
            category(ContextCategoryKind::Summary, a.summary_tokens),
            category(ContextCategoryKind::Reserved, a.reserved_tokens),
            category(ContextCategoryKind::Free, a.free_tokens()),
        ],
        estimated: true,
        model_id: model.map(|m| m.as_str().to_owned()),
        measured_at: Some(b.measured_at),
    }
}

fn tokens(t: &TokenUsage) -> dto::TokenUsage {
    dto::TokenUsage {
        input_tokens: t.input_tokens,
        output_tokens: t.output_tokens,
        cached_tokens: Some(t.cached_input_tokens),
        reasoning_tokens: Some(t.reasoning_tokens),
    }
}

fn model_usage(
    provider: &ProviderId,
    model: &ModelId,
    t: &UsageTotals,
    price_source: Option<&String>,
) -> ModelUsage {
    ModelUsage {
        provider_id: provider.as_str().to_owned(),
        model_id: model.as_str().to_owned(),
        tokens: tokens(&t.tokens),
        cost_micros: t.cost_micro_usd,
        requests: t.requests,
        priced: t.fully_priced(),
        price_source: price_source.cloned(),
        unpriced_requests: t.requests.saturating_sub(t.priced_requests),
    }
}

/// Usage report on the wire.
///
/// # Errors
///
/// An internal error when a stored id cannot be represented.
pub fn usage(r: &UsageReport) -> HandlerResult<SessionUsageResult> {
    Ok(SessionUsageResult {
        session_id: wire::<SessionId>(&r.session_id)?,
        tokens: tokens(&r.totals.tokens),
        cost_micros: r.totals.cost_micro_usd,
        requests: r.totals.requests,
        priced: r.totals.fully_priced(),
        price_source: r.price_source.clone(),
        unpriced_requests: r.totals.requests.saturating_sub(r.totals.priced_requests),
        by_model: r
            .by_model
            .iter()
            .map(|m| model_usage(&m.provider, &m.model, &m.totals, m.price_source.as_ref()))
            .collect(),
        children: None,
    })
}

/// The descendants' roll-up of `session.usage { include_children }`.
#[must_use]
pub fn children_usage(
    t: &craft_application::services::TreeUsage,
) -> craft_protocol::methods::ChildrenUsage {
    craft_protocol::methods::ChildrenUsage {
        total_tokens: t.total_tokens,
        cost_micros: t.cost_micro_usd,
        sessions: t.sessions,
        active_sessions: t.active_sessions,
    }
}

// ---- workspace views ----------------------------------------------------------------

const fn entry_kind(k: EntryKind) -> WorkspaceEntryKind {
    match k {
        EntryKind::File => WorkspaceEntryKind::File,
        EntryKind::Directory => WorkspaceEntryKind::Directory,
        EntryKind::Symlink => WorkspaceEntryKind::Symlink,
    }
}

const fn change_kind(k: ChangeKind) -> WorkspaceChangeKind {
    match k {
        ChangeKind::Added => WorkspaceChangeKind::Added,
        ChangeKind::Modified => WorkspaceChangeKind::Modified,
        ChangeKind::Deleted => WorkspaceChangeKind::Deleted,
        ChangeKind::Renamed => WorkspaceChangeKind::Renamed,
        ChangeKind::Copied => WorkspaceChangeKind::Copied,
        ChangeKind::TypeChanged => WorkspaceChangeKind::TypeChanged,
        ChangeKind::Untracked => WorkspaceChangeKind::Untracked,
        ChangeKind::Conflicted => WorkspaceChangeKind::Conflicted,
    }
}

/// A `list_files` page on the wire.
#[must_use]
pub fn file_page(p: FilePage) -> WorkspaceListFilesResult {
    WorkspaceListFilesResult {
        items: p
            .entries
            .into_iter()
            .map(|e| WorkspaceFileEntry {
                path: e.path,
                kind: entry_kind(e.kind),
                size_bytes: e.size,
            })
            .collect(),
        page: PageInfo {
            next_cursor: p.next_cursor,
        },
        source: match p.source {
            ScanSource::Git => FileListingSource::Git,
            ScanSource::Walk => FileListingSource::Walk,
        },
        truncated: p.truncated,
    }
}

/// A git status on the wire.
#[must_use]
pub fn status(v: StatusView) -> WorkspaceStatusResult {
    WorkspaceStatusResult {
        branch: v.branch,
        head: v.head,
        upstream: v.upstream,
        ahead: v.ahead,
        behind: v.behind,
        clean: v.files.is_empty(),
        files: v
            .files
            .into_iter()
            .map(|f| WorkspaceFileStatus {
                path: f.path,
                original_path: f.original_path,
                change: change_kind(f.change),
                staged: f.staged,
                unstaged: f.unstaged,
            })
            .collect(),
    }
}

/// A diff on the wire.
#[must_use]
pub fn diff(v: DiffView) -> WorkspaceDiffResult {
    let additions = v.files.iter().filter_map(|f| f.additions).sum();
    let deletions = v.files.iter().filter_map(|f| f.deletions).sum();
    WorkspaceDiffResult {
        base: v.base,
        additions,
        deletions,
        truncated: v.truncated || v.files.iter().any(|f| f.truncated),
        files: v
            .files
            .into_iter()
            .map(|f| WorkspaceFileDiff {
                path: f.path,
                original_path: f.original_path,
                change: change_kind(f.change),
                additions: f.additions,
                deletions: f.deletions,
                binary: f.binary,
                diff: f.diff,
                truncated: f.truncated,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use craft_domain::entities::ModelCapabilities;

    use super::*;

    fn m(p: &str, id: &str) -> ModelInfo {
        ModelInfo {
            id: ModelId::new(id).unwrap(),
            provider_id: ProviderId::new(p).unwrap(),
            display_name: id.to_owned(),
            capabilities: ModelCapabilities {
                context_window: 1000,
                max_output_tokens: Some(100),
                tool_calling: true,
                streaming: true,
                image_input: false,
                reasoning: true,
                structured_output: false,
                provider_specific: Default::default(),
            },
        }
    }

    #[test]
    fn models_page_by_keyset() {
        let models = vec![m("a", "x"), m("a", "y"), m("b", "x")];
        let (first, info) = model_page(
            &models,
            &PageRequest {
                cursor: None,
                limit: Some(2),
            },
        )
        .unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].capabilities, ["tools", "streaming", "reasoning"]);
        let (second, info2) = model_page(
            &models,
            &PageRequest {
                cursor: info.next_cursor,
                limit: Some(2),
            },
        )
        .unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].provider_id, "b");
        assert!(info2.next_cursor.is_none());
        assert!(
            model_page(
                &models,
                &PageRequest {
                    cursor: Some("nope".into()),
                    limit: None
                }
            )
            .is_err()
        );
    }

    #[test]
    fn selection_parses_null_as_clear() {
        let p: SessionSetModelParams = serde_json::from_value(serde_json::json!({
            "session_id": "ses_01J00000000000000000000000",
            "model": null,
            "reasoning_effort": "high"
        }))
        .unwrap();
        let s = model_selection(&p).unwrap();
        assert_eq!(s.model, Some(None));
        assert_eq!(s.provider, None);
        assert_eq!(s.reasoning_effort, Some(Some(ReasoningEffort::High)));
        let bad: SessionSetModelParams = serde_json::from_value(serde_json::json!({
            "session_id": "ses_01J00000000000000000000000",
            "reasoning_effort": "extreme"
        }))
        .unwrap();
        assert!(model_selection(&bad).is_err());
    }
}
