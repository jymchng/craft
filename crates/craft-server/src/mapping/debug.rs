//! Domain to wire mapping for the debugging surface: timelines, traces and
//! spans, replay manifests, comparisons and diagnostic bundles.
//!
//! | Wire | Domain |
//! |---|---|
//! | `ReplayManifest.status` `cancelled` | `Failed` with error code `replay.cancelled` |
//! | `ReplayManifest.side_effects_possible` | the mode can run tools (`tool_reexecution`, `branch`) |
//! | `ReplayManifest.provider_calls_possible` | the mode can call providers (`provider_reexecution`, `branch`) |
//! | `ComparisonPolicy.text` + `text_similarity_threshold_percent` | `TextComparison::{Exact, NormalizedWhitespace, Similarity, Ignore}` |
//! | `EntityRef` of a transcript item | kind `message`, id `msg_<body>` |
//! | `EntityRef` of a tool invocation | kind `tool_invocation`, id `tli_<body>` |
//! | `EntityRef` of a checkpoint | kind `checkpoint`, id `chk_<body>` |
//! | `ReplayConfig.capture_level` | not stored (the replay records under the session's capture policy) |

use craft_application::services::debug::{
    Comparison, ComparisonVerdict, EntityLink, ReplayComparisonReport, ReplayTimelineRow,
    TimelineEntry, TimelineQuery, TimelineSeverity, TraceOverview,
};
use craft_application::services::{ExportSection, ExportedBundle};
use craft_domain::entities::{
    self as d, ComparisonSettings, Divergence, DivergenceKind, DivergenceSide, ReplayConfiguration,
    ReplayManifest, ReplayMode, ReplayPolicy, SpanRecord, TextComparison,
};
use craft_domain::names::{ModelId, ProviderId, ToolId};
use craft_domain::state::ReplayStatus;
use craft_protocol::dto as w;
use serde_json::Value;

use super::common::{HandlerResult, dom, enum_to_domain, enum_to_wire, wire};
use super::execution::{agent_to_wire, artifact_ref, error_summary, rewire, unwire};
use crate::error_map::validation_error;
use crate::mapping::common::HandlerError;

fn invalid(field: &str, reason: &str) -> HandlerError {
    HandlerError::Rpc(validation_error(field, reason))
}

// ---- entity references and timeline -----------------------------------------------

/// A domain link as a wire entity reference.
pub(crate) fn entity_ref(l: &EntityLink) -> HandlerResult<w::EntityRef> {
    use w::EntityKind as K;
    Ok(match l {
        EntityLink::Session(i) => w::EntityRef::new(K::Session, i.to_string()),
        EntityLink::Execution(i) => w::EntityRef::new(K::Execution, i.to_string()),
        EntityLink::Turn(i) => w::EntityRef::new(K::Turn, i.to_string()),
        EntityLink::Item(i) => {
            let id: craft_protocol::ids::MessageId = rewire(i, "msg")?;
            w::EntityRef::new(K::Message, id.to_string())
        }
        EntityLink::Event(i) => w::EntityRef::new(K::Event, i.to_string()),
        EntityLink::ProviderInvocation(i) => {
            w::EntityRef::new(K::ProviderInvocation, i.to_string())
        }
        EntityLink::ToolExecution(i) => {
            let id: craft_protocol::ids::ToolInvocationId = rewire(i, "tli")?;
            w::EntityRef::new(K::ToolInvocation, id.to_string())
        }
        EntityLink::Trace(i) => w::EntityRef::new(K::Trace, i.to_string()),
        EntityLink::Span(i) => w::EntityRef::new(K::Span, i.to_string()),
        EntityLink::Checkpoint(i) => {
            let id: craft_protocol::ids::CheckpointId = rewire(i, "chk")?;
            w::EntityRef::new(K::Checkpoint, id.to_string())
        }
        EntityLink::Replay(i) => w::EntityRef::new(K::Replay, i.to_string()),
        EntityLink::Approval(i) => w::EntityRef::new(K::Approval, i.to_string()),
        EntityLink::Worker(i) => w::EntityRef::new(K::Worker, i.to_string()),
    })
}

fn severity(s: TimelineSeverity) -> w::Severity {
    match s {
        TimelineSeverity::Info => w::Severity::Info,
        TimelineSeverity::Warning => w::Severity::Warning,
        TimelineSeverity::Error => w::Severity::Error,
    }
}

fn severity_to_domain(s: w::Severity) -> TimelineSeverity {
    match s {
        w::Severity::Info => TimelineSeverity::Info,
        w::Severity::Warning => TimelineSeverity::Warning,
        // Unknown ranks as error (fail closed: fewer entries, never more).
        w::Severity::Error | w::Severity::Unknown => TimelineSeverity::Error,
    }
}

/// A wire timeline entry.
pub(crate) fn timeline_entry(e: &TimelineEntry) -> HandlerResult<w::TimelineEntry> {
    Ok(w::TimelineEntry {
        schema_version: w::default_schema_version(),
        sequence: e.sequence.get(),
        event_id: Some(wire(&e.event_id)?),
        event_type: e.event_type.clone(),
        severity: severity(e.severity),
        summary: e.summary.clone(),
        occurred_at: e.occurred_at,
        recorded_at: Some(e.recorded_at),
        execution_id: e.execution_id.as_ref().map(wire).transpose()?,
        agent_id: e.agent_id.as_ref().map(|a| agent_to_wire(a)).transpose()?,
        worker_id: e.worker_id.as_ref().map(wire).transpose()?,
        turn_id: e.turn_id.as_ref().map(wire).transpose()?,
        provider: e.provider.clone(),
        model: e.model.clone(),
        tool: e.tool.clone(),
        trace_id: e.trace_id.as_ref().map(wire).transpose()?,
        span_id: e.span_id.as_ref().map(wire).transpose()?,
        duration_ms: e.duration_ms,
        subject: e.subject.as_ref().map(entity_ref).transpose()?,
        links: e
            .links
            .iter()
            .map(entity_ref)
            .collect::<HandlerResult<_>>()?,
        detail: None,
    })
}

/// A wire timeline filter as the service query.
pub(crate) fn timeline_query(
    f: &w::TimelineFilter,
    after_sequence: Option<u64>,
    descending: bool,
    page: &craft_protocol::pagination::PageRequest,
) -> HandlerResult<TimelineQuery> {
    Ok(TimelineQuery {
        execution_ids: f
            .execution_ids
            .iter()
            .map(|e| dom(e.as_str(), "filter.execution_ids"))
            .collect::<HandlerResult<_>>()?,
        agent_ids: f
            .agent_ids
            .iter()
            .map(|a| {
                a.as_str()
                    .strip_prefix("agt_")
                    .unwrap_or(a.as_str())
                    .to_owned()
            })
            .collect(),
        worker_ids: f
            .worker_ids
            .iter()
            .map(|x| dom(x.as_str(), "filter.worker_ids"))
            .collect::<HandlerResult<_>>()?,
        types: f.types.clone(),
        exclude_types: f.exclude_types.clone(),
        providers: f.providers.clone(),
        tools: f.tools.clone(),
        min_severity: f.min_severity.map(severity_to_domain),
        since: f.since,
        until: f.until,
        after_sequence,
        descending,
        limit: page.effective_limit(),
        cursor: page.cursor.clone(),
    })
}

// ---- traces ---------------------------------------------------------------------------

/// A wire span.
pub(crate) fn span(s: &SpanRecord) -> HandlerResult<w::Span> {
    let mut links = Vec::new();
    if let Some(p) = s.provider_invocation_id {
        links.push(entity_ref(&EntityLink::ProviderInvocation(p))?);
    }
    if let Some(t) = s.tool_execution_id {
        links.push(entity_ref(&EntityLink::ToolExecution(t))?);
    }
    if let Some(t) = s.turn_id {
        links.push(entity_ref(&EntityLink::Turn(t))?);
    }
    let mut attributes = w::JsonObject::new();
    for (k, v) in &s.attributes {
        attributes.insert(k.clone(), v.clone());
    }
    if let Some(e) = &s.error {
        attributes.insert("error.code".to_owned(), Value::String(e.code.clone()));
    }
    Ok(w::Span {
        schema_version: w::default_schema_version(),
        span_id: wire(&s.span_id)?,
        trace_id: wire(&s.trace_id)?,
        parent_span_id: s.parent_span_id.as_ref().map(wire).transpose()?,
        name: s.name.clone(),
        kind: enum_to_wire(&s.kind)?,
        status: enum_to_wire(&s.status)?,
        status_message: s
            .error
            .as_ref()
            .map(|e| e.message.chars().take(200).collect()),
        session_id: s.session_id.as_ref().map(wire).transpose()?,
        execution_id: s.execution_id.as_ref().map(wire).transpose()?,
        agent_id: s.agent_id.as_ref().map(agent_to_wire).transpose()?,
        started_at: s.started_at,
        ended_at: s.ended_at,
        duration_ms: s.duration_ms(),
        attributes,
        links,
    })
}

/// A wire trace summary.
pub(crate) fn trace_summary(o: &TraceOverview) -> HandlerResult<w::TraceSummary> {
    let ids =
        |v: &[craft_domain::trace::SpanId]| -> HandlerResult<Vec<craft_protocol::ids::SpanId>> {
            v.iter().map(wire).collect()
        };
    Ok(w::TraceSummary {
        schema_version: w::default_schema_version(),
        trace_id: wire(&o.trace_id)?,
        session_id: o.session_id.as_ref().map(wire).transpose()?,
        execution_id: o.execution_id.as_ref().map(wire).transpose()?,
        root_span_id: o.root_span_id.as_ref().map(wire).transpose()?,
        started_at: o.started_at,
        ended_at: o.ended_at,
        duration_ms: o.duration_ms,
        span_count: o.span_count,
        error_count: o.error_count,
        critical_path: ids(&o.critical_path)?,
        slowest_spans: ids(&o.slowest_spans)?,
        failed_spans: ids(&o.failed_spans)?,
    })
}

// ---- replay -----------------------------------------------------------------------------

fn policy_to_domain(p: w::ReplayPolicy) -> HandlerResult<ReplayPolicy> {
    Ok(match p {
        w::ReplayPolicy::ReplayRecordedResult => ReplayPolicy::ReplayRecordedResult,
        w::ReplayPolicy::ReexecuteReadOnly => ReplayPolicy::ReexecuteReadOnly,
        w::ReplayPolicy::ReexecuteWithApproval => ReplayPolicy::ReexecuteWithApproval,
        w::ReplayPolicy::NeverReexecute => ReplayPolicy::NeverReexecute,
        w::ReplayPolicy::Custom => ReplayPolicy::Custom("custom".to_owned()),
        w::ReplayPolicy::Unknown => {
            return Err(invalid("config.tool_policies", "unknown replay policy"));
        }
    })
}

fn policy_to_wire(p: &ReplayPolicy) -> w::ReplayPolicy {
    match p {
        ReplayPolicy::ReplayRecordedResult => w::ReplayPolicy::ReplayRecordedResult,
        ReplayPolicy::ReexecuteReadOnly => w::ReplayPolicy::ReexecuteReadOnly,
        ReplayPolicy::ReexecuteWithApproval => w::ReplayPolicy::ReexecuteWithApproval,
        ReplayPolicy::NeverReexecute => w::ReplayPolicy::NeverReexecute,
        ReplayPolicy::Custom(_) => w::ReplayPolicy::Custom,
    }
}

/// A wire comparison policy as domain settings.
pub(crate) fn settings_to_domain(p: &w::ComparisonPolicy) -> ComparisonSettings {
    let text = match (p.text, p.text_similarity_threshold_percent) {
        (w::TextComparisonMode::Exact, _) => TextComparison::Exact,
        (w::TextComparisonMode::Ignore, _) => TextComparison::Ignore,
        (_, Some(t)) => TextComparison::Similarity {
            threshold_percent: u8::try_from(t.min(100)).unwrap_or(100),
        },
        _ => TextComparison::NormalizedWhitespace,
    };
    ComparisonSettings {
        text,
        tool_calls: p.tool_calls,
        finish_reasons: p.finish_reasons,
        statuses: p.statuses,
        token_usage: p.token_usage,
        latency_tolerance_percent: p.latency_tolerance_percent,
        ignore_fields: p.ignore_fields.clone(),
    }
}

/// Domain settings as a wire comparison policy.
pub(crate) fn settings_to_wire(s: &ComparisonSettings) -> w::ComparisonPolicy {
    let (text, threshold) = match s.text {
        TextComparison::Exact => (w::TextComparisonMode::Exact, None),
        TextComparison::NormalizedWhitespace => (w::TextComparisonMode::NormalizedWhitespace, None),
        TextComparison::Similarity { threshold_percent } => (
            w::TextComparisonMode::NormalizedWhitespace,
            Some(u32::from(threshold_percent)),
        ),
        TextComparison::Ignore => (w::TextComparisonMode::Ignore, None),
    };
    w::ComparisonPolicy {
        text,
        tool_calls: s.tool_calls,
        finish_reasons: s.finish_reasons,
        statuses: s.statuses,
        token_usage: s.token_usage,
        latency_tolerance_percent: s.latency_tolerance_percent,
        ignore_fields: s.ignore_fields.clone(),
        text_similarity_threshold_percent: threshold,
    }
}

/// Wire replay mode as the domain mode.
pub(crate) fn mode_to_domain(m: w::ReplayMode) -> HandlerResult<ReplayMode> {
    enum_to_domain(&m, "mode")
}

/// A wire replay configuration as the domain configuration.
pub(crate) fn config_to_domain(c: &w::ReplayConfig) -> HandlerResult<ReplayConfiguration> {
    let mut out = ReplayConfiguration {
        provider_override: c
            .provider
            .as_deref()
            .map(|p| ProviderId::new(p).map_err(|e| invalid("config.provider", &e.to_string())))
            .transpose()?,
        model_override: c
            .model
            .as_deref()
            .map(|m| ModelId::new(m).map_err(|e| invalid("config.model", &e.to_string())))
            .transpose()?,
        system_instructions: c.system_instructions.clone(),
        default_tool_policy: c.default_tool_policy.map(policy_to_domain).transpose()?,
        allow_side_effects: c.allow_side_effects,
        preserve_timing: c.preserve_timing,
        compare_with_execution_id: c
            .compare_with_execution_id
            .as_ref()
            .map(|e| dom(e.as_str(), "config.compare_with_execution_id"))
            .transpose()?,
        comparison_settings: Some(settings_to_domain(&c.comparison)),
        ..ReplayConfiguration::default()
    };
    for (k, v) in &c.parameters {
        out.parameter_overrides.insert(k.clone(), v.clone());
    }
    for (name, p) in &c.tool_policies {
        let id = ToolId::new(name.as_str())
            .map_err(|e| invalid("config.tool_policies", &e.to_string()))?;
        out.tool_policies.insert(id, policy_to_domain(*p)?);
    }
    for t in &c.approved_tool_invocations {
        out.approved_tool_executions.push(unwire(
            t.as_str(),
            "tex",
            "config.approved_tool_invocations",
        )?);
    }
    Ok(out)
}

fn config_to_wire(c: &ReplayConfiguration) -> HandlerResult<w::ReplayConfig> {
    Ok(w::ReplayConfig {
        provider: c.provider_override.as_ref().map(ToString::to_string),
        model: c.model_override.as_ref().map(ToString::to_string),
        parameters: c
            .parameter_overrides
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        system_instructions: c.system_instructions.clone(),
        default_tool_policy: c.default_tool_policy.as_ref().map(policy_to_wire),
        tool_policies: c
            .tool_policies
            .iter()
            .map(|(k, v)| (k.to_string(), policy_to_wire(v)))
            .collect(),
        approved_tool_invocations: c
            .approved_tool_executions
            .iter()
            .map(|t| rewire(t, "tli"))
            .collect::<HandlerResult<_>>()?,
        allow_side_effects: c.allow_side_effects,
        preserve_timing: c.preserve_timing,
        capture_level: None,
        compare_with_execution_id: c.compare_with_execution_id.as_ref().map(wire).transpose()?,
        comparison: settings_to_wire(&c.settings()),
    })
}

/// The wire status of a manifest.
pub(crate) fn status_to_wire(m: &ReplayManifest) -> w::ReplayStatus {
    match m.status {
        ReplayStatus::Created => w::ReplayStatus::Created,
        ReplayStatus::Running => w::ReplayStatus::Running,
        ReplayStatus::Completed => w::ReplayStatus::Completed,
        ReplayStatus::Failed
            if m.error.as_ref().is_some_and(|e| {
                e.code == craft_application::services::debug::REPLAY_CANCELLED
            }) =>
        {
            w::ReplayStatus::Cancelled
        }
        ReplayStatus::Failed => w::ReplayStatus::Failed,
    }
}

/// A wire manifest.
pub(crate) fn manifest(m: &ReplayManifest) -> HandlerResult<w::ReplayManifest> {
    let mode: w::ReplayMode = enum_to_wire(&m.mode)?;
    Ok(w::ReplayManifest {
        schema_version: w::default_schema_version(),
        id: wire(&m.id)?,
        session_id: wire(&m.source_session_id)?,
        mode,
        status: status_to_wire(m),
        source: w::ReplaySource {
            execution_id: Some(wire(&m.source_execution_id)?),
            checkpoint_id: m
                .source_checkpoint_id
                .as_ref()
                .map(|c| rewire(c, "chk"))
                .transpose()?,
            event_sequence: Some(m.source_event_sequence.get()),
        },
        config: config_to_wire(&m.configuration)?,
        provider_calls_possible: mode.can_call_providers(),
        side_effects_possible: mode.can_run_tools(),
        replay_execution_id: m.target_execution_id.as_ref().map(wire).transpose()?,
        runtime_version: Some(m.runtime_version.clone()),
        artifacts: m
            .artifact_references
            .iter()
            .map(|a| artifact_ref(a, w::ArtifactSensitivity::Standard))
            .collect::<HandlerResult<_>>()?,
        missing_dependencies: m.missing_dependencies.clone(),
        divergence_count: m.divergence_count,
        error: m.error.as_ref().map(error_summary),
        label: m.label.clone(),
        created_by: m.requested_by.as_ref().map(wire).transpose()?,
        created_at: m.created_at,
        started_at: m.started_at,
        completed_at: m.completed_at,
    })
}

fn kind_to_wire(k: DivergenceKind) -> w::DivergenceKind {
    match k {
        DivergenceKind::AssistantOutput => w::DivergenceKind::AssistantOutput,
        DivergenceKind::ToolCallSequence => w::DivergenceKind::ToolCallSequence,
        DivergenceKind::ToolArguments => w::DivergenceKind::ToolArguments,
        DivergenceKind::FinishReason => w::DivergenceKind::FinishReason,
        DivergenceKind::ExecutionStatus => w::DivergenceKind::ExecutionStatus,
        DivergenceKind::ChildAgentBehavior => w::DivergenceKind::ChildAgent,
        DivergenceKind::FinalResult => w::DivergenceKind::FinalResult,
        DivergenceKind::TokenUsage => w::DivergenceKind::TokenUsage,
        DivergenceKind::Latency => w::DivergenceKind::Latency,
        DivergenceKind::Error => w::DivergenceKind::Error,
    }
}

fn divergence_severity(k: DivergenceKind) -> w::Severity {
    match k {
        DivergenceKind::ExecutionStatus | DivergenceKind::Error => w::Severity::Error,
        DivergenceKind::TokenUsage | DivergenceKind::Latency => w::Severity::Info,
        _ => w::Severity::Warning,
    }
}

fn side_links(s: &DivergenceSide) -> Vec<EntityLink> {
    let mut out = Vec::new();
    if let Some(p) = s.provider_invocation_id {
        out.push(EntityLink::ProviderInvocation(p));
    }
    if let Some(t) = s.tool_execution_id {
        out.push(EntityLink::ToolExecution(t));
    }
    if let Some(i) = s.item_id {
        out.push(EntityLink::Item(i));
    }
    if let Some(e) = s.execution_id {
        out.push(EntityLink::Execution(e));
    }
    out
}

fn side(s: &DivergenceSide) -> HandlerResult<w::DivergenceSide> {
    let entity = side_links(s).first().map(entity_ref).transpose()?;
    Ok(w::DivergenceSide {
        summary: s.summary.clone(),
        event_sequence: s.event_sequence.map(|q| q.get()),
        entity,
        value: s.value.clone(),
    })
}

/// A wire divergence.
pub(crate) fn divergence(d_: &Divergence) -> HandlerResult<w::Divergence> {
    let mut links = Vec::new();
    for s in d_.original.iter().chain(d_.replayed.iter()) {
        for l in side_links(s) {
            let r = entity_ref(&l)?;
            if !links.contains(&r) {
                links.push(r);
            }
        }
    }
    Ok(w::Divergence {
        index: d_.index,
        kind: kind_to_wire(d_.kind),
        severity: divergence_severity(d_.kind),
        description: d_.description.clone(),
        original: d_.original.as_ref().map(side).transpose()?,
        replayed: d_.replayed.as_ref().map(side).transpose()?,
        links,
    })
}

fn outcome(v: ComparisonVerdict) -> w::ComparisonOutcome {
    match v {
        ComparisonVerdict::Identical => w::ComparisonOutcome::Identical,
        ComparisonVerdict::Equivalent => w::ComparisonOutcome::Equivalent,
        ComparisonVerdict::Diverged => w::ComparisonOutcome::Diverged,
        ComparisonVerdict::Incomplete => w::ComparisonOutcome::Incomplete,
    }
}

fn summary(c: &Comparison) -> HandlerResult<w::ComparisonSummary> {
    let k = &c.counters;
    Ok(w::ComparisonSummary {
        turns_compared: k.turns_compared,
        provider_invocations_compared: k.provider_invocations_compared,
        tool_invocations_compared: k.tool_invocations_compared,
        matched: k.matched,
        diverged: k.diverged,
        original_status: k.original_status.as_ref().map(enum_to_wire).transpose()?,
        replay_status: k.replay_status.as_ref().map(enum_to_wire).transpose()?,
        final_output_matches: k.final_output_matches,
        token_delta: k.token_delta,
        latency_delta_ms: k.latency_delta_ms,
        error_delta: k.error_delta,
    })
}

/// A wire comparison, inlining at most `max` divergences.
pub(crate) fn comparison(
    r: &ReplayComparisonReport,
    max: usize,
) -> HandlerResult<w::ReplayComparison> {
    let (outcome_, summary_, divs, total, compared) = match &r.comparison {
        Some(c) => (
            outcome(c.verdict),
            summary(c)?,
            c.divergences
                .iter()
                .take(max)
                .map(divergence)
                .collect::<HandlerResult<Vec<_>>>()?,
            u32::try_from(c.divergences.len()).unwrap_or(u32::MAX),
            Some(c.replay_execution_id),
        ),
        None => (
            w::ComparisonOutcome::Incomplete,
            w::ComparisonSummary::default(),
            Vec::new(),
            0,
            None,
        ),
    };
    Ok(w::ReplayComparison {
        schema_version: w::default_schema_version(),
        replay_id: wire(&r.replay_id)?,
        original_execution_id: wire(&r.baseline_execution_id)?,
        replay_execution_id: compared.as_ref().map(wire).transpose()?,
        policy: settings_to_wire(&r.settings),
        outcome: outcome_,
        summary: summary_,
        truncated: (divs.len() as u64) < u64::from(total),
        divergences: divs,
        total_divergences: total,
        generated_at: r.generated_at,
    })
}

/// A wire replay timeline row.
pub(crate) fn timeline_row(r: &ReplayTimelineRow) -> HandlerResult<w::ReplayTimelineEntry> {
    Ok(w::ReplayTimelineEntry {
        index: r.index,
        original: r.original.as_ref().map(timeline_entry).transpose()?,
        replayed: r.replayed.as_ref().map(timeline_entry).transpose()?,
        divergence: r.divergence.as_ref().map(divergence).transpose()?,
        timing_delta_ms: r.timing_delta_ms,
    })
}

// ---- diagnostic export -------------------------------------------------------------------

/// A wire export section as the domain section.
pub(crate) fn section_to_domain(s: w::ExportSection) -> HandlerResult<ExportSection> {
    ExportSection::ALL
        .iter()
        .copied()
        .find(|d_| {
            Some(d_.as_str())
                == serde_json::to_value(s)
                    .ok()
                    .as_ref()
                    .and_then(Value::as_str)
        })
        .ok_or_else(|| invalid("sections", "unknown export section"))
}

/// A wire capture level as the domain capture policy.
pub(crate) fn capture_to_domain(c: w::CaptureLevel) -> HandlerResult<d::CapturePolicy> {
    enum_to_domain(&c, "capture_level")
}

/// The bundle metadata.
pub(crate) fn bundle_info(b: &ExportedBundle) -> HandlerResult<w::DiagnosticBundleInfo> {
    let mut artifact = artifact_ref(
        &b.artifact,
        if b.includes_raw {
            w::ArtifactSensitivity::Raw
        } else {
            w::ArtifactSensitivity::Standard
        },
    )?;
    artifact.size_bytes = Some(b.size_bytes);
    artifact.media_type = Some(if b.ndjson {
        "application/x-ndjson".to_owned()
    } else {
        "application/json".to_owned()
    });
    artifact.name = Some(format!(
        "diagnostics-{}.{}",
        b.session_id,
        if b.ndjson { "ndjson" } else { "json" }
    ));
    Ok(w::DiagnosticBundleInfo {
        schema_version: w::default_schema_version(),
        artifact,
        session_id: wire(&b.session_id)?,
        capture_level: enum_to_wire(&b.capture)?,
        sanitized: b.sanitized,
        includes_raw: b.includes_raw,
        sections: b
            .sections
            .iter()
            .map(|s| enum_to_wire_section(*s))
            .collect::<HandlerResult<_>>()?,
        format: if b.ndjson {
            w::ExportFormat::Ndjson
        } else {
            w::ExportFormat::Json
        },
        from_sequence: b.from_sequence,
        through_sequence: b.through_sequence,
        redaction: w::RedactionSummary {
            rules_applied: 1,
            values_redacted: b.values_redacted,
        },
        warnings: b.warnings.clone(),
        generator_version: Some(b.generator_version.clone()),
        created_at: b.created_at,
        expires_at: None,
    })
}

fn enum_to_wire_section(s: ExportSection) -> HandlerResult<w::ExportSection> {
    serde_json::from_value(Value::String(s.as_str().to_owned()))
        .map_err(|_| invalid("sections", "unknown export section"))
}
