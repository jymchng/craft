//! Deterministic context-reduction strategies: tool-result pruning and message
//! truncation. Neither needs a provider and both preserve the structural
//! invariants of [`groups`](super::groups):
//!
//! * a tool call is never separated from its result (they live in one group
//!   that is pruned *in content* or dropped *as a whole*);
//! * the first user message and every summary are never dropped.

use super::groups::{CallResult, Group, GroupKind};
use super::tokens::TokenCounter;

/// Tokens of one group.
#[must_use]
pub fn group_tokens(counter: &dyn TokenCounter, group: &Group) -> u64 {
    counter.count_messages(&group.to_messages())
}

/// Tokens of all groups.
#[must_use]
pub fn total_tokens(counter: &dyn TokenCounter, groups: &[Group]) -> u64 {
    groups
        .iter()
        .fold(0u64, |acc, g| acc.saturating_add(group_tokens(counter, g)))
}

/// The stable placeholder that replaces a pruned tool result. It keeps the
/// error flag, the size and the artifact reference (so the full output stays
/// reachable) and the first line of the original for orientation.
#[must_use]
pub fn prune_placeholder(result: &CallResult) -> String {
    let first = result
        .content
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let first: String = first.chars().take(80).collect();
    let artifact = result
        .artifact_id
        .map(|a| format!("; full output: {a}"))
        .unwrap_or_default();
    format!(
        "[tool result pruned to save context: {} chars, {}{artifact}] {first}",
        result.content.chars().count(),
        if result.is_error { "error" } else { "ok" },
    )
}

/// Replace old, large tool results by placeholders, oldest first, until the
/// running `total` drops to `target` or nothing prunable is left. The newest
/// `keep_recent_exchanges` exchanges are left intact. Returns the number of
/// results pruned and updates `total`.
pub fn prune_tool_results(
    groups: &mut [Group],
    counter: &dyn TokenCounter,
    keep_recent_exchanges: usize,
    min_result_tokens: u64,
    total: &mut u64,
    target: u64,
) -> u32 {
    let exchange_idx: Vec<usize> = groups
        .iter()
        .enumerate()
        .filter(|(_, g)| matches!(g.kind, GroupKind::Exchange { .. }))
        .map(|(i, _)| i)
        .collect();
    let prunable = exchange_idx.len().saturating_sub(keep_recent_exchanges);
    let mut pruned = 0u32;
    for &gi in exchange_idx.iter().take(prunable) {
        if *total <= target {
            break;
        }
        let GroupKind::Exchange { calls, .. } = &mut groups[gi].kind else {
            continue;
        };
        for call in calls.iter_mut() {
            if *total <= target {
                break;
            }
            let Some(result) = call.result.as_mut() else {
                continue;
            };
            if result.pruned {
                continue;
            }
            let old = counter.count_text(&result.content);
            if old <= min_result_tokens {
                continue;
            }
            let placeholder = prune_placeholder(result);
            let new = counter.count_text(&placeholder);
            if new >= old {
                continue;
            }
            result.content = placeholder;
            result.pruned = true;
            *total = total.saturating_sub(old - new);
            pruned += 1;
        }
    }
    pruned
}

/// Drop the oldest unpinned groups until `total <= budget`. Pinned: every
/// summary and the first user message. Returns the number of groups dropped.
pub fn truncate_oldest(
    groups: &mut Vec<Group>,
    counter: &dyn TokenCounter,
    total: &mut u64,
    budget: u64,
) -> u32 {
    let mut dropped = 0u32;
    while *total > budget {
        let first_user = groups.iter().position(Group::is_user);
        let victim = groups
            .iter()
            .enumerate()
            .position(|(i, g)| !g.is_summary() && Some(i) != first_user);
        let Some(i) = victim else { break };
        let g = groups.remove(i);
        *total = total.saturating_sub(group_tokens(counter, &g));
        dropped += 1;
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::groups::{ExchangeCall, call_id_for};
    use crate::context::tokens::EstimatingCounter;
    use craft_domain::ids::{ItemId, ToolExecutionId};
    use craft_domain::sequence::Ordinal;

    fn user(ord: u64, text: &str) -> Group {
        Group {
            kind: GroupKind::User { text: text.into() },
            first: Ordinal::new(ord).unwrap(),
            last: Ordinal::new(ord).unwrap(),
            item_ids: vec![ItemId::new()],
        }
    }

    fn exchange(ord: u64, out: &str) -> Group {
        let id = ToolExecutionId::new();
        Group {
            kind: GroupKind::Exchange {
                text: None,
                calls: vec![ExchangeCall {
                    call_id: call_id_for(&id),
                    tool_execution_id: id,
                    tool_name: "read".into(),
                    arguments: serde_json::json!({}),
                    result: Some(CallResult {
                        content: out.into(),
                        is_error: false,
                        artifact_id: None,
                        pruned: false,
                    }),
                }],
            },
            first: Ordinal::new(ord).unwrap(),
            last: Ordinal::new(ord + 1).unwrap(),
            item_ids: vec![ItemId::new(), ItemId::new()],
        }
    }

    #[test]
    fn pruning_keeps_pairing_and_recent_exchanges() {
        let c = EstimatingCounter::default();
        let mut groups = vec![
            user(1, "q"),
            exchange(2, &"A".repeat(4000)),
            exchange(4, &"B".repeat(4000)),
            exchange(6, &"C".repeat(4000)),
        ];
        let mut total = total_tokens(&c, &groups);
        let before = total;
        let n = prune_tool_results(&mut groups, &c, 1, 100, &mut total, 0);
        assert_eq!(n, 2);
        assert!(total < before);
        assert_eq!(total, total_tokens(&c, &groups));
        // Newest exchange untouched.
        let GroupKind::Exchange { calls, .. } = &groups[3].kind else {
            panic!()
        };
        assert!(!calls[0].result.as_ref().unwrap().pruned);
        // Pruned ones still have a result (pairing intact).
        let GroupKind::Exchange { calls, .. } = &groups[1].kind else {
            panic!()
        };
        let r = calls[0].result.as_ref().unwrap();
        assert!(r.pruned && r.content.starts_with("[tool result pruned"));
        // Idempotent.
        let again = prune_tool_results(&mut groups, &c, 1, 100, &mut total, 0);
        assert_eq!(again, 0);
    }

    #[test]
    fn truncation_drops_oldest_but_keeps_first_user_and_summaries() {
        let c = EstimatingCounter::default();
        let mut groups = vec![
            user(1, "first"),
            exchange(2, &"A".repeat(400)),
            exchange(4, &"B".repeat(400)),
            user(6, "last"),
        ];
        let mut total = total_tokens(&c, &groups);
        let budget = group_tokens(&c, &groups[0]) + group_tokens(&c, &groups[3]);
        let dropped = truncate_oldest(&mut groups, &c, &mut total, budget);
        assert_eq!(dropped, 2);
        assert_eq!(groups.len(), 2);
        assert!(groups[0].is_user() && groups[1].is_user());
        assert!(total <= budget);
    }

    #[test]
    fn truncation_stops_when_only_pinned_remain() {
        let c = EstimatingCounter::default();
        let mut groups = vec![user(1, &"x".repeat(4000))];
        let mut total = total_tokens(&c, &groups);
        let dropped = truncate_oldest(&mut groups, &c, &mut total, 10);
        assert_eq!(dropped, 0);
        assert_eq!(groups.len(), 1);
        assert!(total > 10);
    }
}
