//! Permission modes on screen and the rule listing (`/permissions`).
//!
//! * The **mode indicator** of the status line ([`indicator`]) uses Claude
//!   Code's words: nothing in the default mode, `⏵⏵ accept edits on`,
//!   `⏸ plan mode on`, `⏵⏵ bypass permissions on` (error colour), each
//!   followed by `(shift+tab to cycle)` while there is room. It shows the
//!   mode the user asked for while the change is on its way.
//! * The **plan banner** ([`plan_banner`]) says what plan mode means while
//!   it is on: the daemon denies writes, shell and git.
//! * The **overlay** lists `permission.list_policies`: the mode on top, then
//!   the rules grouped by source (configured, workspace and project grants,
//!   session grants), each with effect, target, scope, expiry and reason.
//!   `d` revokes a grant through `permission.update_policy` when the server
//!   lists that method; configured rules are edited in the daemon's
//!   configuration file.
//!
//! Owns `UiState::permissions.rules`.

use craft_protocol::dto::{EffectivePolicyRule, PermissionMode, PolicyEffect};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{AppCommand, ClientAction, NavAction, TuiAction, UiAction};
use crate::commands::CommandId;
use crate::commands::keybindings::KeyScope;
use crate::components::{rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::permissions::{
    indicator_words, mode_of, ordered_rules, revocable, rule_target, source_heading,
};
use crate::state::{AppState, ApplicationCache, UiState};
use crate::themes::{Glyphs, Theme};

/// The command Shift+Tab runs.
pub const CYCLE_COMMAND: &str = "session.cycle_permission_mode";

/// The `/permissions` overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct PermissionsScreen;

/// Rows below the rule list: a rule's details (two rows) and the key hint.
const FOOTER_ROWS: u16 = 3;

fn unicode(glyphs: Glyphs) -> bool {
    glyphs.up == "↑"
}

/// The mode the open session is shown in: the one asked for while a change
/// is pending, else the session's (`None` without a session).
#[must_use]
pub fn shown_mode(state: &AppState) -> Option<PermissionMode> {
    let view = state.view()?;
    Some(
        state
            .ui
            .permissions
            .wanted_mode
            .unwrap_or_else(|| mode_of(&view.session)),
    )
}

/// The glyph in front of a mode.
#[must_use]
pub fn mode_glyph(mode: PermissionMode, glyphs: Glyphs) -> &'static str {
    match (mode, unicode(glyphs)) {
        (PermissionMode::Plan, true) => "⏸",
        (PermissionMode::Plan, false) => "||",
        (PermissionMode::Default | PermissionMode::Unknown, _) => "",
        (_, true) => "⏵⏵",
        (_, false) => ">>",
    }
}

/// The style of a mode.
#[must_use]
pub fn mode_style(mode: PermissionMode, theme: &Theme) -> Style {
    match mode {
        PermissionMode::Bypass => theme.error,
        PermissionMode::Plan => theme.ok,
        PermissionMode::Unknown => theme.warn,
        PermissionMode::AcceptEdits | PermissionMode::Default => theme.accent,
    }
}

/// The suffix naming the cycle key, `(shift+tab to cycle)`, when the key is
/// bound in the composer.
#[must_use]
pub fn cycle_hint(ctx: &RenderContext<'_>) -> Option<String> {
    let chord = ctx.keys.chord_for(
        &CommandId::from(CYCLE_COMMAND),
        &[KeyScope::component("composer")],
    )?;
    Some(format!(" ({} to cycle)", chord.hint()))
}

/// The indicator of the status line, or `None` in the default mode.
#[must_use]
pub fn indicator(ctx: &RenderContext<'_>) -> Option<(String, Style)> {
    let mode = shown_mode(ctx.state)?;
    let words = indicator_words(mode)?;
    let glyph = mode_glyph(mode, ctx.glyphs);
    let mut text = if glyph.is_empty() {
        words.to_owned()
    } else {
        format!("{glyph} {words}")
    };
    if let Some(hint) = cycle_hint(ctx) {
        text.push_str(&hint);
    }
    Some((text, mode_style(mode, ctx.theme)))
}

/// The banner shown while the open session is in plan mode (as the server
/// reports it).
#[must_use]
pub fn plan_banner(app: &ApplicationCache) -> Option<String> {
    (mode_of(&app.open.as_ref()?.session) == PermissionMode::Plan).then(|| {
        "Plan mode: craft reads and plans; file edits, shell commands and git changes are \
         refused until you leave plan mode"
            .to_owned()
    })
}

fn effect_style(effect: PolicyEffect, theme: &Theme) -> Style {
    match effect {
        PolicyEffect::Allow => theme.ok,
        PolicyEffect::Deny => theme.error,
        PolicyEffect::Ask | PolicyEffect::Unknown => theme.warn,
    }
}

fn scope_text(rule: &EffectivePolicyRule) -> String {
    match &rule.scope_id {
        Some(id) => format!("{} {}", rule.scope, rich::clean(id, 1)),
        None => rule.scope.to_string(),
    }
}

fn expiry_text(rule: &EffectivePolicyRule) -> String {
    match (rule.expired, rule.expires_at) {
        (true, _) => "expired".to_owned(),
        (false, Some(at)) => format!("until {}", at.format("%Y-%m-%d %H:%M UTC")),
        (false, None) => "no expiry".to_owned(),
    }
}

/// The rows of the overlay body: headings and rules, with the index of the
/// rule each row shows.
fn body_rows<'a>(rules: &[&'a EffectivePolicyRule]) -> Vec<(Option<usize>, Option<&'a str>)> {
    let mut rows = Vec::new();
    let mut last = None;
    for (index, rule) in rules.iter().enumerate() {
        if last != Some(rule.source) {
            if last.is_some() {
                rows.push((None, None));
            }
            rows.push((None, Some(source_heading(rule.source))));
            last = Some(rule.source);
        }
        rows.push((Some(index), None));
    }
    rows
}

impl Screen for PermissionsScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::PERMISSIONS,
            "Permissions",
            "permission mode and the rules in effect for this session",
        )
        .needs_session()
        .parent(routes::CONVERSATION)
        .unlisted()
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![TuiAction::Client(ClientAction::LoadPolicies)]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let rules = ctx
            .app
            .permissions
            .policies
            .as_ref()
            .map(ordered_rules)
            .unwrap_or_default();
        let len = rules.len();
        let page = isize::try_from(ctx.page.saturating_sub(usize::from(FOOTER_ROWS) + 2).max(1))
            .unwrap_or(1);
        let selection = &mut ui.permissions.rules;
        match action {
            UiAction::Move(delta) => {
                selection.selected = move_selection(selection.selected, *delta, len);
            }
            UiAction::Page(pages) => {
                selection.selected =
                    move_selection(selection.selected, pages.saturating_mul(page), len);
            }
            UiAction::First => selection.selected = 0,
            UiAction::Last => selection.selected = len.saturating_sub(1),
            UiAction::Screen(name) if name == "reload" => {
                return vec![TuiAction::Client(ClientAction::LoadPolicies)];
            }
            UiAction::Screen(name) if name == "revoke" => {
                let Some(rule) = rules.get(selection.selected.min(len.saturating_sub(1))) else {
                    return Vec::new();
                };
                if !revocable(rule) {
                    return vec![TuiAction::notify(
                        crate::state::NoticeLevel::Info,
                        "Only grants can be revoked here; configured rules live in the \
                         daemon's configuration file",
                    )];
                }
                let message = format!(
                    "Revoke \"{} {}\" ({})? craft asks again the next time.",
                    rule.effect,
                    rich::clean(&rule_target(rule), 1),
                    scope_text(rule)
                );
                return vec![TuiAction::confirm(
                    "Revoke grant",
                    message,
                    TuiAction::App(AppCommand::RevokeGrant(rule.id.clone())),
                )];
            }
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        Vec::new()
    }

    #[allow(clippy::too_many_lines)]
    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let state = ctx.state;
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let width = usize::from(area.width);
        let permissions = &state.app.permissions;
        let Some(view) = state.view() else {
            widgets::empty_state(frame, area, "Open a session first.", theme);
            return;
        };
        // The mode on top, as the server reports it.
        let mode = shown_mode(state).unwrap_or_else(|| mode_of(&view.session));
        let mut head = vec![Span::styled("Mode  ", theme.dim)];
        let glyph = mode_glyph(mode, glyphs);
        let words = indicator_words(mode).unwrap_or("default (ask before acting)");
        let label = if glyph.is_empty() {
            words.to_owned()
        } else {
            format!("{glyph} {words}")
        };
        head.push(Span::styled(label, mode_style(mode, theme)));
        if let Some(policies) = &permissions.policies {
            let bypass = if policies.bypass_mode_enabled {
                "bypass available"
            } else {
                "bypass disabled by the operator"
            };
            head.push(Span::styled(
                format!("{}{bypass}", glyphs.middot),
                theme.dim,
            ));
        }
        if let Some(hint) = cycle_hint(ctx) {
            head.push(Span::styled(
                format!("{}{}", glyphs.middot, hint.trim().trim_matches(['(', ')'])),
                theme.dim,
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(rich::truncate(head, width, glyphs.ellipsis))),
            Rect { height: 1, ..area },
        );
        if area.height < 3 {
            return;
        }
        let body = Rect {
            y: area.y + 2,
            height: area.height - 2,
            ..area
        };
        let Some(policies) = &permissions.policies else {
            let message = permissions
                .policies_error
                .as_deref()
                .unwrap_or("Loading the rules in effect...");
            widgets::empty_state(frame, body, message, theme);
            return;
        };
        let rules = ordered_rules(policies);
        if rules.is_empty() {
            widgets::empty_state(
                frame,
                body,
                "No rules are in effect: every action the policy does not decide asks.",
                theme,
            );
            return;
        }
        let selected = state.ui.permissions.rules.selected.min(rules.len() - 1);
        let list_area = Rect {
            height: body.height.saturating_sub(FOOTER_ROWS).max(1),
            ..body
        };
        let rows = body_rows(&rules);
        let at = rows
            .iter()
            .position(|(index, _)| *index == Some(selected))
            .unwrap_or(0);
        let height = usize::from(list_area.height);
        let start = widgets::window_start(at, rows.len(), height);
        let target_width = (width / 3).max(12);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for (index, heading) in rows.iter().skip(start).take(height) {
            let Some(index) = index else {
                lines.push(match heading {
                    Some(text) => Line::styled((*text).to_owned(), theme.accent),
                    None => Line::raw(""),
                });
                continue;
            };
            let rule = rules[*index];
            let chosen = *index == selected;
            let style = if chosen { theme.selection } else { theme.base };
            let pointer = if chosen { glyphs.pointer } else { " " };
            let mut spans = vec![
                Span::styled(format!(" {pointer} "), style),
                Span::styled(
                    format!("{:<5} ", rule.effect.as_str()),
                    if chosen {
                        style
                    } else {
                        effect_style(rule.effect, theme)
                    },
                ),
            ];
            let mut target = rich::truncate(
                vec![Span::styled(rich::clean(&rule_target(rule), 1), style)],
                target_width,
                glyphs.ellipsis,
            );
            rich::pad(&mut target, target_width, style);
            spans.extend(target);
            let mut facts = vec![scope_text(rule), expiry_text(rule)];
            if let Some(reason) = &rule.reason {
                facts.push(rich::clean(reason, 1));
            }
            spans.push(Span::styled(
                format!("  {}", facts.join(glyphs.middot)),
                theme.dim,
            ));
            lines.push(Line::from(rich::truncate(spans, width, glyphs.ellipsis)));
        }
        frame.render_widget(Paragraph::new(lines), list_area);
        if body.height <= FOOTER_ROWS {
            return;
        }
        let footer = Rect {
            y: body.y + body.height - FOOTER_ROWS,
            height: FOOTER_ROWS,
            ..body
        };
        let rule = rules[selected];
        let mut detail = vec![format!("source {}", rule.source)];
        if let Some(category) = rule.category {
            detail.push(format!("category {}", category.as_str().replace('_', " ")));
        }
        if let Some(tool) = &rule.tool {
            detail.push(format!("tool {}", rich::clean(tool, 1)));
        }
        if let Some(pattern) = &rule.pattern {
            detail.push(format!("pattern {}", rich::clean(pattern, 1)));
        }
        if let Some(command) = &rule.command {
            detail.push(format!("command {}", rich::clean(command, 1)));
        }
        let mut notes = format!("  id {}", rule.id);
        if permissions.policies_truncated {
            notes.push_str(" · more rules exist than are listed");
        }
        let revoke = if !revocable(rule) {
            ""
        } else if state.client.caps.controls.update_policy {
            "d revoke grant · "
        } else {
            "revoking is not available on this server · "
        };
        let hint = format!(
            "  {}/{} select · {revoke}r reload · Esc close",
            glyphs.up, glyphs.down
        );
        let footer_lines = vec![
            Line::from(rich::truncate(
                vec![Span::styled(
                    format!("  {}", detail.join(glyphs.middot)),
                    theme.base,
                )],
                width,
                glyphs.ellipsis,
            )),
            Line::from(rich::truncate(
                vec![Span::styled(notes, theme.dim)],
                width,
                glyphs.ellipsis,
            )),
            Line::from(rich::truncate(
                vec![Span::styled(hint, theme.dim)],
                width,
                glyphs.ellipsis,
            )),
        ];
        frame.render_widget(Paragraph::new(footer_lines), footer);
    }
}
