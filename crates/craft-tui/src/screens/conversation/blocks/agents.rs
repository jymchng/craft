//! Child agents in the transcript (Claude Code B14 to B16):
//!
//! ```text
//! ● Agent(Research the parser) sonnet-5.5
//!   ⎿  Backgrounded agent (↓ to manage · ctrl+o to expand)
//!
//! ● Agent "Research the parser" finished · 3m 12s
//!   ⎿  Report: 14 lines (ctrl+o to expand)
//! ```
//!
//! * a `delegate` tool call is the **spawn block**: the description and the
//!   model the call asked for; a background call says it was backgrounded, a
//!   foreground call is a live block (the running glyph blinks and the
//!   elapsed time counts, like any running tool) that ends with the report;
//! * a `delegation_message` tool call shows Claude Code's two outcomes:
//!   `Message queued for delivery …` or `Resuming agent …`;
//! * an `agent_result` item (the report that wakes the parent) is the
//!   **completion notice**, collapsed by default; expanded it shows the
//!   report, the structured result and the artifacts. Everything in it is
//!   untrusted child output and is drawn as plain text.
//!
//! The child's intermediate tool calls never appear here (B19): they are in
//! the child's own session, one Enter away in the agent panel.

use craft_protocol::dto::{AgentResultPayload, DelegationStatus, ItemPayload, ToolCallPayload};
use ratatui::text::{Line, Span};
use serde_json::Value;

use super::{BlockContext, Rendered, duration_label, one_line, pulse_of};
use crate::components::transcript::{BlockMeta, Pulse};
use crate::state::{ActivityState, ItemView};

/// Name of the model-facing tool that spawns a child (Claude Code's `Agent`).
pub const DELEGATE_TOOL: &str = "delegate";
/// Name of the model-facing tool that messages a child (`SendMessage`).
pub const MESSAGE_TOOL: &str = "delegation_message";
/// Lines of a structured result shown when expanded.
const STRUCTURED_LINES: usize = 40;

/// The first token of `text` that is an id with `prefix` (`dlg_`, `ses_`).
/// The `delegate` tool reports the ids it created in its text output; the
/// tool result item has no structured data (gap recorded in the parity
/// matrix).
#[must_use]
pub fn id_in(text: &str, prefix: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .find(|word| word.starts_with(prefix) && word.len() > prefix.len())
        .map(str::to_owned)
}

fn string(arguments: &Value, key: &str) -> Option<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(one_line)
        .filter(|s| !s.is_empty())
}

/// The title of a `delegate` call: its `description`, else the start of the
/// prompt.
#[must_use]
pub fn spawn_title(arguments: &Value) -> String {
    string(arguments, "description").unwrap_or_else(|| {
        let prompt = string(arguments, "prompt").unwrap_or_else(|| "agent".to_owned());
        let mut title: String = prompt.chars().take(60).collect();
        if prompt.chars().count() > 60 {
            title.push('…');
        }
        title
    })
}

impl BlockContext<'_> {
    fn tool_output(result: Option<&ItemView>) -> Option<(String, bool)> {
        result.and_then(|r| match r.item.typed_payload() {
            Ok(ItemPayload::ToolResult(p)) => Some((p.output, p.is_error)),
            _ => None,
        })
    }

    /// `● Agent(<description>) <model>` and its second line.
    pub(super) fn spawn(
        &self,
        call: &ItemView,
        payload: &ToolCallPayload,
        result: Option<&ItemView>,
        expanded: bool,
    ) -> Rendered {
        let theme = self.theme;
        let arguments = &payload.arguments;
        let background = arguments
            .get("run_in_background")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let output = Self::tool_output(result);
        let delegation = output.as_ref().and_then(|(text, _)| id_in(text, "dlg_"));
        let child = output.as_ref().and_then(|(text, _)| id_in(text, "ses_"));
        let known = delegation.as_ref().and_then(|id| {
            self.view
                .agents
                .iter()
                .rev()
                .find(|a| a.id.as_str() == id.as_str())
        });
        let mut state = self.view.activity(call).state;
        if output.as_ref().is_some_and(|(_, error)| *error) {
            state = ActivityState::Failed;
        }
        let mut facts = Vec::new();
        if let Some(model) = string(arguments, "model") {
            facts.push(Span::styled(model, theme.dim));
        }
        let mut header = self.header(state, "Agent", &spawn_title(arguments), facts);
        if state == ActivityState::Completed
            && let Some(mark) = header.spans.first_mut()
        {
            // Claude Code's `●`: a spawned agent is news, not a checkmark.
            mark.content = self.glyphs.dot.into();
        }
        let mut lines = vec![header];
        let mut body: Vec<Line<'static>> = Vec::new();
        let expand_hint = self
            .expand_key
            .map(|key| format!(" · {} to expand", key.hint()))
            .unwrap_or_default();
        let manage = format!("{} to manage", self.glyphs.down);
        match (&output, background) {
            (Some((text, true)), _) => {
                body.extend(self.output(text, theme.error, expanded, false));
            }
            (Some(_), true) => {
                body.push(self.note(format!("Backgrounded agent ({manage}{expand_hint})")))
            }
            (Some((text, false)), false) => {
                body.extend(self.output(text, theme.base, expanded, false));
            }
            (None, _) if state.is_active() => {
                let doing = match known.map(|d| d.status) {
                    Some(DelegationStatus::NeedsInput) => "waiting for input in the agent",
                    Some(DelegationStatus::Pending) | None => "starting the agent",
                    _ => "running in the foreground",
                };
                body.push(self.note(format!("{doing} ({manage}{expand_hint})")));
            }
            (None, _) => {}
        }
        if expanded {
            if let Some(prompt) = arguments.get("prompt").and_then(Value::as_str) {
                body.push(self.note("Prompt:".to_owned()));
                body.extend(self.output(prompt, theme.dim, true, false));
            }
            if let (true, Some((text, false))) = (background, &output) {
                body.extend(self.output(text, theme.dim, true, false));
            }
        }
        lines.extend(self.result(body));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable: true,
                expanded,
                target: child,
                pulse: Some(pulse_of(state)),
                started_at: state.is_active().then_some(call.item.created_at),
                ..BlockMeta::default()
            },
        }
    }

    /// A `delegation_message` call: the two outcomes of Claude Code's
    /// `SendMessage` (B15).
    pub(super) fn agent_message(
        &self,
        call: &ItemView,
        payload: &ToolCallPayload,
        result: Option<&ItemView>,
        expanded: bool,
    ) -> Rendered {
        let theme = self.theme;
        let target = string(&payload.arguments, "delegation_id").unwrap_or_default();
        let mut state = self.view.activity(call).state;
        let output = Self::tool_output(result);
        if output.as_ref().is_some_and(|(_, error)| *error) {
            state = ActivityState::Failed;
        }
        let mut lines = vec![self.header(state, "SendMessage", &target, Vec::new())];
        let mut body = Vec::new();
        match &output {
            Some((text, false)) if text.starts_with("queued") => body.push(self.note(format!(
                "Message queued for delivery to {target} at its next tool round."
            ))),
            Some((text, false)) if text.starts_with("resumed") => {
                let resumed = id_in(text, "dlg_").unwrap_or(target);
                body.push(self.note(format!("Resuming agent {resumed}")));
            }
            Some((text, error)) => {
                let style = if *error { theme.error } else { theme.base };
                body.extend(self.output(text, style, expanded, false));
            }
            None => {}
        }
        if expanded && let Some(message) = payload.arguments.get("message").and_then(Value::as_str)
        {
            body.extend(self.output(message, theme.dim, true, false));
        }
        lines.extend(self.result(body));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable: true,
                expanded,
                pulse: Some(pulse_of(state)),
                ..BlockMeta::default()
            },
        }
    }

    /// The `delegate` call that created `delegation`, by the id its result
    /// reported.
    fn spawn_call(&self, delegation: &str) -> Option<&ItemView> {
        let call_id =
            self.view
                .items
                .iter()
                .rev()
                .find_map(|item| match item.item.typed_payload() {
                    Ok(ItemPayload::ToolResult(p))
                        if id_in(&p.output, "dlg_").as_deref() == Some(delegation) =>
                    {
                        Some(p.tool_call_id)
                    }
                    _ => None,
                })?;
        self.view.items.iter().find(|item| {
            matches!(
                item.item.typed_payload(),
                Ok(ItemPayload::ToolCall(p)) if p.tool_call_id == call_id && p.tool_name == DELEGATE_TOOL
            )
        })
    }

    /// The completion notice of a child's report:
    /// `● Agent "<description>" finished · <elapsed>`.
    pub(super) fn agent_report(&self, item: &ItemView, expanded: bool) -> Rendered {
        let theme = self.theme;
        let glyphs = self.glyphs;
        let Ok(ItemPayload::AgentResult(payload)) = item.item.typed_payload() else {
            return self.other(item);
        };
        let AgentResultPayload {
            delegation_id,
            success,
            summary,
            status,
            structured,
            artifact_ids,
            ..
        } = payload;
        let id = delegation_id.to_string();
        let call = self.spawn_call(&id);
        let delegation = self
            .view
            .agents
            .iter()
            .rev()
            .find(|a| a.id == delegation_id);
        let title = call
            .and_then(|c| match c.item.typed_payload() {
                Ok(ItemPayload::ToolCall(p)) => Some(spawn_title(&p.arguments)),
                _ => None,
            })
            .or_else(|| {
                delegation.map(|d| spawn_title(&serde_json::json!({"prompt": d.task_description})))
            })
            .unwrap_or_else(|| id.clone());
        let status = status.unwrap_or(if success {
            DelegationStatus::Completed
        } else {
            DelegationStatus::Failed
        });
        let (mark, style, verb) = match status {
            DelegationStatus::Completed => (glyphs.dot, theme.ok, "finished"),
            DelegationStatus::Cancelled => (glyphs.cancelled, theme.warn, "stopped"),
            DelegationStatus::TimedOut => (glyphs.failed, theme.error, "timed out"),
            _ => (glyphs.failed, theme.error, "failed"),
        };
        let started = delegation
            .map(|d| d.created_at)
            .or_else(|| call.map(|c| c.item.created_at));
        let ended = delegation
            .and_then(|d| d.completed_at)
            .unwrap_or(item.item.created_at);
        let elapsed = started.and_then(|start| {
            duration_label(start, ended)
                .map(|_| crate::state::subagents::clock_label(ended - start))
        });
        let mut text = format!("Agent \"{title}\" {verb}");
        if let Some(elapsed) = elapsed {
            text.push_str(&format!("{}{elapsed}", glyphs.middot));
        }
        let mut lines = vec![Line::from(crate::components::rich::truncate(
            vec![
                Span::styled(mark.to_owned(), style),
                Span::raw(" "),
                Span::styled(one_line(&text), theme.tool),
            ],
            self.width,
            glyphs.ellipsis,
        ))];
        let mut body: Vec<Line<'static>> = Vec::new();
        let report_lines = summary.lines().count();
        if expanded {
            let summary_style = if success { theme.base } else { theme.error };
            body.extend(self.output(&summary, summary_style, true, false));
            if let Some(structured) = &structured {
                body.push(self.note("Structured result:".to_owned()));
                let pretty = serde_json::to_string_pretty(structured).unwrap_or_default();
                let shown: Vec<&str> = pretty.lines().take(STRUCTURED_LINES).collect();
                body.extend(self.output(&shown.join("\n"), theme.dim, true, false));
                let more = pretty.lines().count().saturating_sub(STRUCTURED_LINES);
                if more > 0 {
                    body.push(self.note(format!("{} +{more} lines", glyphs.ellipsis)));
                }
            }
            if !artifact_ids.is_empty() {
                let ids: Vec<String> = artifact_ids.iter().map(ToString::to_string).collect();
                body.push(self.note(format!("Artifacts: {}", ids.join(", "))));
            }
        } else if report_lines > 0 || structured.is_some() || !artifact_ids.is_empty() {
            let mut parts = Vec::new();
            if report_lines > 0 {
                parts.push(format!(
                    "{report_lines} {}",
                    if report_lines == 1 { "line" } else { "lines" }
                ));
            }
            if structured.is_some() {
                parts.push("structured result".to_owned());
            }
            if !artifact_ids.is_empty() {
                parts.push(format!("{} artifact(s)", artifact_ids.len()));
            }
            let hint = self
                .expand_key
                .map(|key| format!(" ({} to expand)", key.hint()))
                .unwrap_or_default();
            body.push(self.note(format!("Report: {}{hint}", parts.join(", "))));
        }
        lines.extend(self.result(body));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable: true,
                expanded,
                target: payload_child(item),
                pulse: Some(if success {
                    Pulse::Settled
                } else {
                    Pulse::Failed
                }),
                ..BlockMeta::default()
            },
        }
    }
}

fn payload_child(item: &ItemView) -> Option<String> {
    item.item
        .payload
        .get("child_session_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
}
