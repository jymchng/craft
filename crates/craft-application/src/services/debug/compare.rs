//! Structural divergence detection (PRD 04 §11.7).
//!
//! Comparison is **structural**, not textual: both executions are reduced to
//! a sequence of *steps*, one per model response. A step is the maximal run of
//! assistant output (text, reasoning summary, tool calls) between two
//! tool-result / user-input boundaries of the transcript, paired with the
//! n-th successful provider invocation for its finish reason, usage and
//! latency. Steps are compared position by position on:
//!
//! | Dimension | Divergence kind | Switch |
//! |---|---|---|
//! | presence of a step (one side ended early) | `ToolCallSequence` / `AssistantOutput` | always |
//! | provider finish reason | `FinishReason` | `finish_reasons` |
//! | tool names in order | `ToolCallSequence` | `tool_calls` |
//! | tool arguments (minus `ignore_fields`) | `ToolArguments` | `tool_calls` |
//! | tool invocation status | `Error` | `statuses` |
//! | assistant text (exact / normalized / similarity) | `AssistantOutput` | `text` |
//!
//! and, for the whole execution, the final status (`ExecutionStatus`), the
//! final assistant output (`FinalResult`), errors (`Error`), total tokens
//! (`TokenUsage`) and total provider latency (`Latency`). Timestamps and ids
//! are never compared. Divergences carry short summaries and references to
//! the exact provider invocation, tool invocation and item on each side,
//! never prompt or response content.

use std::collections::{BTreeMap, BTreeSet};

use craft_domain::entities::{
    ComparisonSettings, Divergence, DivergenceKind, DivergenceSide, FinishReason, Item,
    ItemPayload, ProviderInvocation, TextComparison,
};
use craft_domain::ids::{ExecutionId, ItemId, ProviderInvocationId, ToolExecutionId};
use craft_domain::names::ToolId;
use craft_domain::state::{ExecutionStatus, ProviderInvocationStatus, ToolExecutionStatus};
use serde_json::{Value, json};

use super::records::ExecutionRecord;

/// One tool call requested by the model.
#[derive(Debug, Clone, PartialEq)]
pub struct StepCall {
    /// Tool invocation id (the call item's).
    pub tool_execution_id: ToolExecutionId,
    /// Tool.
    pub tool_id: ToolId,
    /// Arguments as recorded on the call item.
    pub arguments: Value,
    /// The call item.
    pub item_id: ItemId,
}

/// One model response, reconstructed from the transcript.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Step {
    /// Concatenated assistant text of the response.
    pub text: String,
    /// First assistant item of the response.
    pub first_item: Option<ItemId>,
    /// Tool calls in order.
    pub calls: Vec<StepCall>,
    /// The successful provider invocation paired with this step.
    pub invocation: Option<ProviderInvocationId>,
    /// Its finish reason.
    pub finish_reason: Option<FinishReason>,
}

/// Split the items of an execution into model-response steps.
#[must_use]
pub fn steps(record: &ExecutionRecord) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    let mut current: Option<Step> = None;
    let flush = |current: &mut Option<Step>, out: &mut Vec<Step>| {
        if let Some(s) = current.take() {
            out.push(s);
        }
    };
    for item in &record.items {
        match &item.payload {
            ItemPayload::AssistantMessage(m) => {
                let s = current.get_or_insert_with(Step::default);
                if s.first_item.is_none() {
                    s.first_item = Some(item.id);
                }
                if !s.text.is_empty() {
                    s.text.push('\n');
                }
                s.text.push_str(m.content.text());
            }
            ItemPayload::ReasoningSummary(_) => {
                let s = current.get_or_insert_with(Step::default);
                if s.first_item.is_none() {
                    s.first_item = Some(item.id);
                }
            }
            ItemPayload::ToolCall(c) => {
                let s = current.get_or_insert_with(Step::default);
                if s.first_item.is_none() {
                    s.first_item = Some(item.id);
                }
                s.calls.push(StepCall {
                    tool_execution_id: c.tool_execution_id,
                    tool_id: c.tool_id.clone(),
                    arguments: c.arguments.clone(),
                    item_id: item.id,
                });
            }
            ItemPayload::ToolResult(_) | ItemPayload::UserMessage(_) => {
                flush(&mut current, &mut out);
            }
            _ => {}
        }
    }
    flush(&mut current, &mut out);
    let completed: Vec<&ProviderInvocation> = record
        .invocations
        .iter()
        .filter(|i| i.status == ProviderInvocationStatus::Completed)
        .collect();
    for (step, inv) in out.iter_mut().zip(completed) {
        step.invocation = Some(inv.id);
        step.finish_reason.clone_from(&inv.finish_reason);
    }
    out
}

/// Collapse whitespace runs and trim.
#[must_use]
pub fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Jaccard similarity of the whitespace-separated word sets, in percent.
#[must_use]
pub fn similarity_percent(a: &str, b: &str) -> u8 {
    let wa: BTreeSet<&str> = a.split_whitespace().collect();
    let wb: BTreeSet<&str> = b.split_whitespace().collect();
    if wa.is_empty() && wb.is_empty() {
        return 100;
    }
    let inter = wa.intersection(&wb).count();
    let union = wa.union(&wb).count().max(1);
    u8::try_from(inter * 100 / union).unwrap_or(100)
}

/// Whether two texts match under `mode`.
#[must_use]
pub fn texts_match(mode: TextComparison, a: &str, b: &str) -> bool {
    match mode {
        TextComparison::Exact => a == b,
        TextComparison::NormalizedWhitespace => normalize_whitespace(a) == normalize_whitespace(b),
        TextComparison::Similarity { threshold_percent } => {
            similarity_percent(&normalize_whitespace(a), &normalize_whitespace(b))
                >= threshold_percent.min(100)
        }
        TextComparison::Ignore => true,
    }
}

fn strip_fields(v: &Value, ignore: &[String]) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(k, _)| !ignore.iter().any(|i| i == *k))
                .map(|(k, v)| (k.clone(), strip_fields(v, ignore)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|v| strip_fields(v, ignore)).collect()),
        other => other.clone(),
    }
}

/// Counters of a comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComparisonCounters {
    /// Turns compared.
    pub turns_compared: u32,
    /// Model responses (provider invocations) compared.
    pub provider_invocations_compared: u32,
    /// Tool calls compared.
    pub tool_invocations_compared: u32,
    /// Compared positions that matched.
    pub matched: u32,
    /// Compared positions that diverged.
    pub diverged: u32,
    /// Original execution status.
    pub original_status: Option<ExecutionStatus>,
    /// Replayed execution status.
    pub replay_status: Option<ExecutionStatus>,
    /// Whether the final output matched under the policy.
    pub final_output_matches: Option<bool>,
    /// Replay minus original total tokens.
    pub token_delta: Option<i64>,
    /// Replay minus original total provider latency.
    pub latency_delta_ms: Option<i64>,
    /// Replay minus original error count.
    pub error_delta: Option<i32>,
}

/// Overall result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonVerdict {
    /// No difference at all.
    Identical,
    /// Differences only within the policy's tolerance.
    Equivalent,
    /// At least one divergence.
    Diverged,
    /// One side has not finished; partial comparison.
    Incomplete,
}

/// Result of [`compare_records`].
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// Baseline execution.
    pub original_execution_id: ExecutionId,
    /// Compared execution.
    pub replay_execution_id: ExecutionId,
    /// Divergences in original order, `index` assigned 0..
    pub divergences: Vec<Divergence>,
    /// Counters.
    pub counters: ComparisonCounters,
    /// Verdict.
    pub verdict: ComparisonVerdict,
}

fn side(
    record: &ExecutionRecord,
    summary: String,
    step: Option<&Step>,
    call: Option<&StepCall>,
    value: Option<Value>,
) -> DivergenceSide {
    DivergenceSide {
        summary,
        event_sequence: None,
        execution_id: Some(record.execution.id),
        provider_invocation_id: step.and_then(|s| s.invocation),
        tool_execution_id: call.map(|c| c.tool_execution_id),
        item_id: call.map(|c| c.item_id).or(step.and_then(|s| s.first_item)),
        value,
    }
}

fn names(step: &Step) -> Vec<String> {
    step.calls.iter().map(|c| c.tool_id.to_string()).collect()
}

fn finish_name(f: Option<&FinishReason>) -> String {
    match f {
        None => "unknown".to_owned(),
        Some(FinishReason::Stop) => "stop".to_owned(),
        Some(FinishReason::Length) => "length".to_owned(),
        Some(FinishReason::ToolCalls) => "tool_calls".to_owned(),
        Some(FinishReason::ContentFilter) => "content_filter".to_owned(),
        Some(FinishReason::Other(o)) => format!("other:{}", o.chars().take(40).collect::<String>()),
    }
}

fn tokens(r: &ExecutionRecord) -> Option<u64> {
    let mut any = false;
    let mut total = 0u64;
    for i in &r.invocations {
        if let Some(u) = i.usage.effective() {
            any = true;
            total = total.saturating_add(u.input_tokens.saturating_add(u.output_tokens));
        }
    }
    any.then_some(total)
}

fn latency(r: &ExecutionRecord) -> Option<u64> {
    let mut any = false;
    let mut total = 0u64;
    for i in &r.invocations {
        if let Some(l) = i.latency_ms {
            any = true;
            total = total.saturating_add(l);
        }
    }
    any.then_some(total)
}

fn errors(r: &ExecutionRecord) -> usize {
    r.invocations
        .iter()
        .filter(|i| i.status == ProviderInvocationStatus::Failed)
        .count()
        + r.tools
            .iter()
            .filter(|t| t.status == ToolExecutionStatus::Failed)
            .count()
}

fn signed(a: u64, b: u64) -> i64 {
    i64::try_from(a).unwrap_or(i64::MAX) - i64::try_from(b).unwrap_or(i64::MAX)
}

/// Compare `replay` against the baseline `original` under `settings`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn compare_records(
    original: &ExecutionRecord,
    replay: &ExecutionRecord,
    settings: &ComparisonSettings,
) -> Comparison {
    let so = steps(original);
    let sr = steps(replay);
    let mut divs: Vec<Divergence> = Vec::new();
    let mut c = ComparisonCounters {
        turns_compared: u32::try_from(original.turn_ids.len().min(replay.turn_ids.len()))
            .unwrap_or(u32::MAX),
        original_status: Some(original.execution.status),
        replay_status: Some(replay.execution.status),
        ..ComparisonCounters::default()
    };
    let mut raw_difference = false;
    let push = |divs: &mut Vec<Divergence>,
                kind: DivergenceKind,
                description: String,
                o: Option<DivergenceSide>,
                r: Option<DivergenceSide>| {
        let mut d = Divergence::new(kind, description);
        d.item_id = o.as_ref().and_then(|s| s.item_id);
        d.tool_execution_id = o.as_ref().and_then(|s| s.tool_execution_id);
        d.original = o;
        d.replayed = r;
        divs.push(d);
    };

    for i in 0..so.len().max(sr.len()) {
        let pos = i + 1;
        match (so.get(i), sr.get(i)) {
            (Some(a), None) => {
                c.diverged += 1;
                let kind = if a.calls.is_empty() {
                    DivergenceKind::AssistantOutput
                } else {
                    DivergenceKind::ToolCallSequence
                };
                push(
                    &mut divs,
                    kind,
                    format!("response {pos} exists only in the original execution"),
                    Some(side(
                        original,
                        format!("response {pos}: {:?}", names(a)),
                        Some(a),
                        a.calls.first(),
                        None,
                    )),
                    Some(side(replay, "no response".to_owned(), None, None, None)),
                );
            }
            (None, Some(b)) => {
                c.diverged += 1;
                let kind = if b.calls.is_empty() {
                    DivergenceKind::AssistantOutput
                } else {
                    DivergenceKind::ToolCallSequence
                };
                push(
                    &mut divs,
                    kind,
                    format!("response {pos} exists only in the replayed execution"),
                    Some(side(original, "no response".to_owned(), None, None, None)),
                    Some(side(
                        replay,
                        format!("response {pos}: {:?}", names(b)),
                        Some(b),
                        b.calls.first(),
                        None,
                    )),
                );
            }
            (Some(a), Some(b)) => {
                c.provider_invocations_compared += 1;
                let before = divs.len();
                if settings.finish_reasons
                    && a.finish_reason.is_some()
                    && b.finish_reason.is_some()
                    && a.finish_reason != b.finish_reason
                {
                    let (fa, fb) = (
                        finish_name(a.finish_reason.as_ref()),
                        finish_name(b.finish_reason.as_ref()),
                    );
                    push(
                        &mut divs,
                        DivergenceKind::FinishReason,
                        format!("response {pos}: finish reason {fa} vs {fb}"),
                        Some(side(
                            original,
                            format!("finish_reason={fa}"),
                            Some(a),
                            None,
                            Some(json!(fa)),
                        )),
                        Some(side(
                            replay,
                            format!("finish_reason={fb}"),
                            Some(b),
                            None,
                            Some(json!(fb)),
                        )),
                    );
                }
                if settings.tool_calls {
                    let (na, nb) = (names(a), names(b));
                    if na == nb {
                        for (ca, cb) in a.calls.iter().zip(&b.calls) {
                            c.tool_invocations_compared += 1;
                            let (xa, xb) = (
                                strip_fields(&ca.arguments, &settings.ignore_fields),
                                strip_fields(&cb.arguments, &settings.ignore_fields),
                            );
                            if xa != xb {
                                push(
                                    &mut divs,
                                    DivergenceKind::ToolArguments,
                                    format!("response {pos}: arguments of `{}` differ", ca.tool_id),
                                    Some(side(
                                        original,
                                        format!("{} arguments", ca.tool_id),
                                        Some(a),
                                        Some(ca),
                                        None,
                                    )),
                                    Some(side(
                                        replay,
                                        format!("{} arguments", cb.tool_id),
                                        Some(b),
                                        Some(cb),
                                        None,
                                    )),
                                );
                            } else if settings.statuses {
                                let (ta, tb) = (
                                    original.tool(&ca.tool_execution_id).map(|t| t.status),
                                    replay.tool(&cb.tool_execution_id).map(|t| t.status),
                                );
                                if let (Some(ta), Some(tb)) = (ta, tb)
                                    && ta != tb
                                {
                                    push(
                                        &mut divs,
                                        DivergenceKind::Error,
                                        format!(
                                            "response {pos}: `{}` ended {ta} vs {tb}",
                                            ca.tool_id
                                        ),
                                        Some(side(
                                            original,
                                            format!("status={ta}"),
                                            Some(a),
                                            Some(ca),
                                            Some(json!(ta.as_str())),
                                        )),
                                        Some(side(
                                            replay,
                                            format!("status={tb}"),
                                            Some(b),
                                            Some(cb),
                                            Some(json!(tb.as_str())),
                                        )),
                                    );
                                }
                            }
                        }
                    } else {
                        let at = na
                            .iter()
                            .zip(&nb)
                            .position(|(x, y)| x != y)
                            .unwrap_or(na.len().min(nb.len()));
                        push(
                            &mut divs,
                            DivergenceKind::ToolCallSequence,
                            format!("response {pos}: tool calls {na:?} vs {nb:?}"),
                            Some(side(
                                original,
                                format!("tools={na:?}"),
                                Some(a),
                                a.calls.get(at),
                                Some(json!(na)),
                            )),
                            Some(side(
                                replay,
                                format!("tools={nb:?}"),
                                Some(b),
                                b.calls.get(at),
                                Some(json!(nb)),
                            )),
                        );
                    }
                }
                if a.text != b.text {
                    raw_difference = true;
                }
                if !texts_match(settings.text, &a.text, &b.text) {
                    push(
                        &mut divs,
                        DivergenceKind::AssistantOutput,
                        format!("response {pos}: assistant text differs"),
                        Some(side(
                            original,
                            format!("{} chars", a.text.chars().count()),
                            Some(a),
                            None,
                            None,
                        )),
                        Some(side(
                            replay,
                            format!("{} chars", b.text.chars().count()),
                            Some(b),
                            None,
                            None,
                        )),
                    );
                }
                if divs.len() == before {
                    c.matched += 1;
                } else {
                    c.diverged += 1;
                }
            }
            (None, None) => {}
        }
    }

    // ---- whole-execution dimensions --------------------------------------
    let complete = original.execution.status.is_terminal() && replay.execution.status.is_terminal();
    if settings.statuses && complete && original.execution.status != replay.execution.status {
        let (a, b) = (original.execution.status, replay.execution.status);
        push(
            &mut divs,
            DivergenceKind::ExecutionStatus,
            format!("execution ended {a} vs {b}"),
            Some(side(
                original,
                format!("status={a}"),
                None,
                None,
                Some(json!(a.as_str())),
            )),
            Some(side(
                replay,
                format!("status={b}"),
                None,
                None,
                Some(json!(b.as_str())),
            )),
        );
    }
    let (fa, fb) = (original.final_text(), replay.final_text());
    let final_matches = match (&fa, &fb) {
        (Some(a), Some(b)) => texts_match(settings.text, a, b),
        (None, None) => true,
        _ => false,
    };
    c.final_output_matches = Some(final_matches);
    if fa != fb {
        raw_difference = true;
    }
    if !final_matches && settings.text != TextComparison::Ignore {
        push(
            &mut divs,
            DivergenceKind::FinalResult,
            "final assistant output differs".to_owned(),
            Some(side(
                original,
                format!("{} chars", fa.as_deref().map_or(0, |s| s.chars().count())),
                None,
                None,
                None,
            )),
            Some(side(
                replay,
                format!("{} chars", fb.as_deref().map_or(0, |s| s.chars().count())),
                None,
                None,
                None,
            )),
        );
    }
    let (ea, eb) = (errors(original), errors(replay));
    c.error_delta =
        Some(i32::try_from(eb).unwrap_or(i32::MAX) - i32::try_from(ea).unwrap_or(i32::MAX));
    if settings.statuses && ea != eb {
        push(
            &mut divs,
            DivergenceKind::Error,
            format!("{ea} failed operations vs {eb}"),
            Some(side(
                original,
                format!("errors={ea}"),
                None,
                None,
                Some(json!(ea)),
            )),
            Some(side(
                replay,
                format!("errors={eb}"),
                None,
                None,
                Some(json!(eb)),
            )),
        );
    }
    if let (Some(ta), Some(tb)) = (tokens(original), tokens(replay)) {
        c.token_delta = Some(signed(tb, ta));
        if settings.token_usage && ta != tb {
            push(
                &mut divs,
                DivergenceKind::TokenUsage,
                format!("total tokens {ta} vs {tb}"),
                Some(side(
                    original,
                    format!("tokens={ta}"),
                    None,
                    None,
                    Some(json!(ta)),
                )),
                Some(side(
                    replay,
                    format!("tokens={tb}"),
                    None,
                    None,
                    Some(json!(tb)),
                )),
            );
        }
    }
    if let (Some(la), Some(lb)) = (latency(original), latency(replay)) {
        c.latency_delta_ms = Some(signed(lb, la));
        if let Some(tol) = settings.latency_tolerance_percent {
            let allowed = la.saturating_mul(u64::from(tol)) / 100;
            if la.abs_diff(lb) > allowed {
                push(
                    &mut divs,
                    DivergenceKind::Latency,
                    format!("provider latency {la} ms vs {lb} ms (tolerance {tol}%)"),
                    Some(side(
                        original,
                        format!("latency_ms={la}"),
                        None,
                        None,
                        Some(json!(la)),
                    )),
                    Some(side(
                        replay,
                        format!("latency_ms={lb}"),
                        None,
                        None,
                        Some(json!(lb)),
                    )),
                );
            }
        }
    }

    for (i, d) in divs.iter_mut().enumerate() {
        d.index = u32::try_from(i).unwrap_or(u32::MAX);
    }
    let verdict = if !complete {
        ComparisonVerdict::Incomplete
    } else if !divs.is_empty() {
        ComparisonVerdict::Diverged
    } else if raw_difference {
        ComparisonVerdict::Equivalent
    } else {
        ComparisonVerdict::Identical
    };
    Comparison {
        original_execution_id: original.execution.id,
        replay_execution_id: replay.execution.id,
        divergences: divs,
        counters: c,
        verdict,
    }
}

/// Map item ids of a record to their positions, for timeline alignment.
#[must_use]
pub fn item_positions(record: &ExecutionRecord) -> BTreeMap<ItemId, usize> {
    record
        .items
        .iter()
        .enumerate()
        .map(|(i, it): (usize, &Item)| (it.id, i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_modes() {
        assert!(texts_match(TextComparison::Exact, "a b", "a b"));
        assert!(!texts_match(TextComparison::Exact, "a  b", "a b"));
        assert!(texts_match(
            TextComparison::NormalizedWhitespace,
            " a \n b ",
            "a b"
        ));
        assert!(texts_match(
            TextComparison::Similarity {
                threshold_percent: 60
            },
            "the time is noon",
            "the time is now noon"
        ));
        assert!(!texts_match(
            TextComparison::Similarity {
                threshold_percent: 90
            },
            "the time is noon",
            "something else entirely"
        ));
        assert!(texts_match(TextComparison::Ignore, "x", "y"));
        assert_eq!(similarity_percent("", ""), 100);
    }

    #[test]
    fn ignored_fields_are_stripped_recursively() {
        let v = json!({"a": 1, "ts": 2, "n": [{"ts": 3, "b": 4}]});
        assert_eq!(
            strip_fields(&v, &["ts".to_owned()]),
            json!({"a": 1, "n": [{"b": 4}]})
        );
    }
}
