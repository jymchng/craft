//! Context and usage of the open session (`/context`, `/usage`, `/cost`).
//!
//! Two tabs, switched with Tab:
//!
//! * **Context** from `session.context`: the model the next request uses
//!   and where that choice comes from, its window and output limit, the
//!   size of the last request with the share of the window it filled, the
//!   compaction strategy and threshold and the active summary.
//! * **Usage** from `session.usage`: tokens, cache share, requests and cost
//!   from the durable usage records, overall and per provider and model.
//!
//! Every number is what the daemon measured. A value it does not report is
//! shown as `unknown`, never estimated; the per-category breakdown Claude
//! Code shows (system prompt, tools, messages) is not reported by the
//! daemon and the page says so.
//!
//! Owns `UiState::controls.usage`.

use craft_protocol::dto::TokenUsage;
use craft_protocol::methods::{ModelSource, SessionContextResult, SessionUsageResult};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext};
use crate::actions::{ClientAction, NavAction, TuiAction, UiAction};
use crate::components::{rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::screens::conversation::blocks::{cost_label, token_count};
use crate::state::controls::UsageTab;
use crate::state::{AppState, UiState};

/// The context and usage overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct UsageScreen;

const UNKNOWN: &str = "unknown";

fn tokens(value: Option<u64>) -> String {
    value.map_or_else(
        || UNKNOWN.to_owned(),
        |n| format!("{} tokens", token_count(n)),
    )
}

/// Share of `part` in `whole` as a whole percentage (`None` when unknown).
#[must_use]
pub fn percent(part: Option<u64>, whole: Option<u64>) -> Option<u64> {
    let (part, whole) = (part?, whole.filter(|w| *w > 0)?);
    Some(part.saturating_mul(100) / whole)
}

/// The effective window: the model's, capped by the session's limit.
#[must_use]
pub fn effective_window(context: &SessionContextResult) -> Option<u64> {
    match (context.context_window, context.max_context_tokens) {
        (Some(window), Some(cap)) => Some(window.min(cap)),
        (window, cap) => window.or(cap),
    }
}

fn bar(percent: u64, cells: usize, unicode: bool) -> String {
    let filled = usize::try_from(percent.min(100)).unwrap_or(0) * cells / 100;
    let (full, empty) = if unicode { ("█", "░") } else { ("#", ".") };
    format!("{}{}", full.repeat(filled), empty.repeat(cells - filled))
}

/// The lines of the Context tab.
#[must_use]
pub fn context_lines(context: Option<&SessionContextResult>, unicode: bool) -> Vec<String> {
    let Some(context) = context else {
        return vec!["Loading the context accounting...".to_owned()];
    };
    let model = match (&context.provider_id, &context.model_id) {
        (Some(provider), Some(model)) => format!("{provider}/{model}"),
        (None, Some(model)) => model.clone(),
        _ => UNKNOWN.to_owned(),
    };
    let source = match context.model_source {
        Some(ModelSource::Session) => " (set for this session)",
        Some(ModelSource::LastRequest) => " (used by the last request)",
        Some(ModelSource::Default) => " (the daemon's default)",
        _ => "",
    };
    let window = effective_window(context);
    let used = percent(context.last_input_tokens, window);
    let mut lines = vec![
        "Context window".to_owned(),
        format!("  model            {model}{source}"),
        format!("  window           {}", tokens(context.context_window)),
        format!("  max output       {}", tokens(context.max_output_tokens)),
    ];
    if let Some(cap) = context.max_context_tokens {
        lines.push(format!("  session cap      {} tokens", token_count(cap)));
    }
    let last = match (context.last_input_tokens, used) {
        (Some(input), Some(used)) => {
            format!("{} input tokens, {used}% of the window", token_count(input))
        }
        (Some(input), None) => format!("{} input tokens", token_count(input)),
        _ => "no request yet".to_owned(),
    };
    lines.push(format!("  last request     {last}"));
    if let Some(cached) = context.last_cached_input_tokens {
        lines.push(format!("  from cache       {} tokens", token_count(cached)));
    }
    if let Some(at) = context.last_request_at {
        lines.push(format!(
            "  measured at      {}",
            at.format("%Y-%m-%d %H:%M:%S UTC")
        ));
    }
    if let Some(used) = used {
        lines.push(format!(
            "  used             {} {used}%",
            bar(used, 20, unicode)
        ));
    }
    lines.push(String::new());
    lines.push("Compaction".to_owned());
    let threshold = context.compaction_threshold.map_or_else(
        || "threshold unknown".to_owned(),
        |t| format!("automatic at {:.0}% of the input budget", t * 100.0),
    );
    lines.push(format!(
        "  strategy         {} ({threshold})",
        context.compaction_strategy
    ));
    match &context.last_compaction {
        Some(summary) => {
            let active = if context.summary_active {
                "active"
            } else {
                "not in use"
            };
            let mut text = format!(
                "{active}, items {}-{} ({} replaced)",
                summary.covers_from, summary.covers_through, summary.covered_items
            );
            if let Some(trigger) = &summary.trigger {
                text.push_str(&format!(", {trigger}"));
            }
            if let (Some(before), Some(after)) = (summary.tokens_before, summary.tokens_after) {
                text.push_str(&format!(
                    ", {} -> {} tokens",
                    token_count(before),
                    token_count(after)
                ));
            }
            lines.push(format!("  last summary     {text}"));
        }
        None => lines.push("  last summary     none".to_owned()),
    }
    lines.push(String::new());
    lines.push(
        "A breakdown by category (system prompt, tools, messages) is not reported by the daemon."
            .to_owned(),
    );
    lines
}

fn usage_tokens(tokens: &TokenUsage) -> String {
    let mut text = format!(
        "{} in / {} out",
        token_count(tokens.input_tokens),
        token_count(tokens.output_tokens)
    );
    if let Some(cached) = tokens.cached_tokens {
        let share = percent(Some(cached), Some(tokens.input_tokens))
            .map(|p| format!(", {p}% of input"))
            .unwrap_or_default();
        text.push_str(&format!(" ({} cached{share})", token_count(cached)));
    }
    if let Some(reasoning) = tokens.reasoning_tokens {
        text.push_str(&format!(", {} reasoning", token_count(reasoning)));
    }
    text
}

fn cost(micros: u64, requests: u64) -> String {
    let text = cost_label("USD", micros);
    if micros == 0 && requests > 0 {
        // `cost_micros` cannot say "unpriced": a zero is not a measurement.
        format!("{text} (no price reported for these models)")
    } else {
        text
    }
}

/// The lines of the Usage tab.
#[must_use]
pub fn usage_lines(usage: Option<&SessionUsageResult>) -> Vec<String> {
    let Some(usage) = usage else {
        return vec!["Loading the usage records...".to_owned()];
    };
    let mut lines = vec![
        "Usage of this session".to_owned(),
        format!(
            "  cost             {}",
            cost(usage.cost_micros, usage.requests)
        ),
        format!("  requests         {}", usage.requests),
        format!("  tokens           {}", usage_tokens(&usage.tokens)),
    ];
    if !usage.by_model.is_empty() {
        lines.push(String::new());
        lines.push("By model".to_owned());
        for row in &usage.by_model {
            lines.push(format!(
                "  {}/{}  {} request(s), {}, {}",
                row.provider_id,
                row.model_id,
                row.requests,
                usage_tokens(&row.tokens),
                cost(row.cost_micros, row.requests)
            ));
        }
    }
    lines
}

fn lines(state: &AppState, tab: UsageTab) -> Vec<String> {
    let controls = &state.app.controls;
    let unicode = state.ui.terminal.capabilities.unicode;
    match tab {
        UsageTab::Context if state.client.caps.controls.context => {
            context_lines(controls.context.as_ref(), unicode)
        }
        UsageTab::Usage if state.client.caps.controls.usage => usage_lines(controls.usage.as_ref()),
        _ => vec![format!("This is {}.", crate::state::NOT_AVAILABLE)],
    }
}

impl Screen for UsageScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::USAGE,
            "Context and usage",
            "context window, compaction, tokens and cost of the open session",
        )
        .needs_session()
        .parent(routes::CONVERSATION)
        .unlisted()
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![
            TuiAction::Client(ClientAction::LoadContext),
            TuiAction::Client(ClientAction::LoadUsage),
        ]
    }

    fn update(
        &self,
        ui: &mut UiState,
        _ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let usage = &mut ui.controls.usage;
        match action {
            UiAction::Screen(name) if name == "context" => {
                usage.tab = UsageTab::Context;
                usage.scroll = 0;
            }
            UiAction::Screen(name) if name == "usage" => {
                usage.tab = UsageTab::Usage;
                usage.scroll = 0;
            }
            UiAction::NextTab | UiAction::PrevTab => {
                usage.tab = match usage.tab {
                    UsageTab::Context => UsageTab::Usage,
                    UsageTab::Usage => UsageTab::Context,
                };
                usage.scroll = 0;
            }
            UiAction::Move(delta) => {
                usage.scroll = usage.scroll.saturating_add_signed(*delta).min(64);
            }
            UiAction::First => usage.scroll = 0,
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let width = usize::from(area.width);
        let ui = ctx.state.ui.controls.usage;
        let tab = |label: &str, active: bool| {
            Span::styled(
                format!(" {label} "),
                if active { theme.selection } else { theme.dim },
            )
        };
        let tabs = Line::from(rich::truncate(
            vec![
                tab("Context", ui.tab == UsageTab::Context),
                Span::raw(" "),
                tab("Usage", ui.tab == UsageTab::Usage),
                Span::styled("   Tab switches, Esc closes", theme.dim),
            ],
            width,
            glyphs.ellipsis,
        ));
        frame.render_widget(Paragraph::new(tabs), Rect { height: 1, ..area });
        if area.height < 3 {
            return;
        }
        let body = Rect {
            y: area.y + 2,
            height: area.height - 2,
            ..area
        };
        let text = lines(ctx.state, ui.tab);
        if text.len() == 1 {
            widgets::empty_state(frame, body, &text[0], theme);
            return;
        }
        let start = ui.scroll.min(text.len().saturating_sub(1));
        let shown: Vec<Line<'static>> = text
            .into_iter()
            .skip(start)
            .take(usize::from(body.height))
            .map(|line| {
                let style = if line.starts_with(' ') {
                    theme.base
                } else {
                    theme.accent
                };
                Line::from(rich::truncate(
                    vec![Span::styled(line, style)],
                    width,
                    glyphs.ellipsis,
                ))
            })
            .collect();
        frame.render_widget(Paragraph::new(shown), body);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use craft_protocol::ids::SessionId;

    fn context() -> SessionContextResult {
        SessionContextResult {
            session_id: "ses_1".parse::<SessionId>().unwrap(),
            provider_id: None,
            model_id: None,
            model_source: None,
            context_window: None,
            max_output_tokens: None,
            max_context_tokens: None,
            last_input_tokens: None,
            last_cached_input_tokens: None,
            last_request_at: None,
            compaction_strategy: "summarize".into(),
            compaction_threshold: None,
            summary_active: false,
            last_compaction: None,
            auto_compact_at_tokens: None,
            breakdown: None,
        }
    }

    #[test]
    fn unknown_values_are_shown_as_unknown() {
        let text = context_lines(Some(&context()), true).join("\n");
        assert!(text.contains("model            unknown"), "{text}");
        assert!(text.contains("window           unknown"), "{text}");
        assert!(text.contains("no request yet"), "{text}");
        assert!(text.contains("threshold unknown"), "{text}");
        assert!(!text.contains('%'), "nothing is estimated\n{text}");
    }

    #[test]
    fn measured_values_give_shares() {
        let mut c = context();
        c.context_window = Some(200_000);
        c.max_context_tokens = Some(100_000);
        c.last_input_tokens = Some(50_000);
        assert_eq!(effective_window(&c), Some(100_000));
        assert!(
            context_lines(Some(&c), false)
                .join("\n")
                .contains("50% of the window")
        );
        assert_eq!(percent(Some(1), Some(0)), None);
    }
}
