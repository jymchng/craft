//! The skill catalog (`/skills`) and `/<skill-name>` completion.
//!
//! Lists what `skill.list` reports for the open session's workspace, in
//! four tabs (Tab switches):
//!
//! * **Installed**: one row per skill with its scope and state (available,
//!   untrusted, unavailable) and lock integrity (`tracked`, `modified`,
//!   `untracked`, `unverifiable`, `pending`, or what a newer server says),
//!   and below the list the selected skill's description, argument hint,
//!   pre-approved tools (`allowed-tools`), problem and path. Enter writes
//!   `/<name> ` into the composer: sending that line activates the skill for
//!   the turn (`turn.start` `skills`).
//! * **Shadowed**: skills hidden by another of the same name.
//! * **Missing**: lock entries whose skill is not installed.
//! * **Problems**: what went wrong while loading (`SKILL.md` errors,
//!   integrity mismatches, ignored symlinks).
//!
//! Every text comes from the daemon (descriptions are sanitized there) and
//! is cleaned of control characters again before it is drawn.
//!
//! Owns `UiState::permissions.skills`.

use craft_protocol::dto::SkillInfo;
use craft_protocol::methods::SkillListResult;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::conversation::completion::Candidate;
use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{ClientAction, NavAction, TuiAction, UiAction};
use crate::commands::{CommandRegistry, fuzzy_score};
use crate::components::{rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::permissions::{SkillsTab, scope_word};
use crate::state::{AppState, UiState};
use crate::themes::Theme;

/// The `/skills` overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct SkillsScreen;

/// Rows of the selected skill's details below the list.
const DETAIL_ROWS: u16 = 6;

fn skills(state_skills: Option<&SkillListResult>) -> &[SkillInfo] {
    state_skills.map_or(&[], |s| s.items.as_slice())
}

/// The state word of a skill: `available`, `untrusted` or `unavailable`.
#[must_use]
pub fn availability(skill: &SkillInfo) -> &'static str {
    if !skill.available {
        "unavailable"
    } else if !skill.trusted {
        "untrusted"
    } else {
        "available"
    }
}

fn availability_style(skill: &SkillInfo, theme: &Theme) -> Style {
    if !skill.available {
        theme.error
    } else if !skill.trusted {
        theme.warn
    } else {
        theme.ok
    }
}

fn integrity_style(integrity: &str, theme: &Theme) -> Style {
    match integrity {
        "tracked" => theme.ok,
        "modified" | "unverifiable" => theme.warn,
        _ => theme.dim,
    }
}

/// The lines of the selected skill's details.
#[must_use]
pub fn detail_lines(skill: &SkillInfo) -> Vec<String> {
    let mut usage = format!("/{}", skill.name);
    if let Some(hint) = &skill.argument_hint {
        usage.push(' ');
        usage.push_str(&rich::clean(hint, 1));
    }
    let mut facts = vec![
        scope_word(skill.scope).to_owned(),
        if skill.trusted {
            "trusted".to_owned()
        } else {
            "untrusted (used only when you activate it)".to_owned()
        },
        availability(skill).to_owned(),
        format!(
            "integrity {}",
            skill.integrity.as_deref().map_or("unknown", |i| i)
        ),
    ];
    if skill.user_invocable_only {
        facts.push("only you activate it".to_owned());
    }
    let mut lines = vec![
        format!("{usage}  {}", rich::clean(&skill.description, 1)),
        format!("  {}", facts.join(" · ")),
    ];
    if skill.allowed_tools.is_empty() {
        lines.push("  pre-approved tools: none".to_owned());
    } else {
        let tools: Vec<String> = skill
            .allowed_tools
            .iter()
            .map(|t| rich::clean(t, 1))
            .collect();
        lines.push(format!("  pre-approved tools: {}", tools.join(", ")));
    }
    if let Some(problem) = &skill.problem {
        lines.push(format!("  problem: {}", rich::clean(problem, 1)));
    }
    if let Some(path) = &skill.path {
        lines.push(format!("  path {}", rich::clean(path, 1)));
    }
    if let Some(source) = &skill.lock_source {
        lines.push(format!("  installed from {}", rich::clean(source, 1)));
    }
    lines
}

/// The rows of a list tab other than Installed.
#[must_use]
pub fn other_rows(result: &SkillListResult, tab: SkillsTab) -> Vec<String> {
    match tab {
        SkillsTab::Installed => Vec::new(),
        SkillsTab::Shadowed => result
            .shadowed
            .iter()
            .map(|s| {
                format!(
                    "{} ({})  {}  hidden by {}",
                    s.name,
                    scope_word(s.scope),
                    rich::clean(&s.path, 1),
                    rich::clean(&s.shadowed_by, 1)
                )
            })
            .collect(),
        SkillsTab::Missing => result
            .missing
            .iter()
            .map(|m| {
                let source = m
                    .source
                    .as_deref()
                    .map(|s| format!("  from {}", rich::clean(s, 1)))
                    .unwrap_or_default();
                format!(
                    "{} ({}): in the lock file but not installed{source}",
                    m.name,
                    scope_word(m.scope)
                )
            })
            .collect(),
        SkillsTab::Problems => result
            .problems
            .iter()
            .map(|p| {
                let skill = p
                    .skill
                    .as_deref()
                    .map(|s| format!(" {s}:"))
                    .unwrap_or_default();
                format!(
                    "{} {}{skill} {}  ({})",
                    p.severity,
                    p.code,
                    rich::clean(&p.message, 1),
                    rich::clean(&p.path, 1)
                )
            })
            .collect(),
    }
}

fn tab_label(tab: SkillsTab, result: Option<&SkillListResult>) -> String {
    let count = |n: usize| result.map(|_| format!(" ({n})")).unwrap_or_default();
    match tab {
        SkillsTab::Installed => format!("Installed{}", count(skills(result).len())),
        SkillsTab::Shadowed => format!("Shadowed{}", count(result.map_or(0, |r| r.shadowed.len()))),
        SkillsTab::Missing => format!("Missing{}", count(result.map_or(0, |r| r.missing.len()))),
        SkillsTab::Problems => format!("Problems{}", count(result.map_or(0, |r| r.problems.len()))),
    }
}

/// Completion candidates for `/<typed>`: installed skills whose name no
/// command uses, matching by prefix first, then fuzzily. Unavailable skills
/// stay listed, disabled, with their problem.
#[must_use]
pub fn slash_candidates(
    state: &AppState,
    registry: &CommandRegistry,
    typed: &str,
) -> (Vec<Candidate>, Vec<(i32, Candidate)>) {
    let typed = typed.to_ascii_lowercase();
    let mut prefix = Vec::new();
    let mut fuzzy = Vec::new();
    for skill in skills(state.app.permissions.skills.as_ref()) {
        let name = skill.name.to_ascii_lowercase();
        if registry.by_slash(&name).is_some() {
            continue;
        }
        let mut label = format!("/{}", skill.name);
        if let Some(hint) = &skill.argument_hint {
            label.push(' ');
            label.push_str(&rich::clean(hint, 1));
        }
        let candidate = Candidate {
            label,
            detail: if skill.available {
                format!("skill: {}", rich::clean(&skill.description, 1))
            } else {
                format!(
                    "unavailable: {}",
                    skill
                        .problem
                        .as_deref()
                        .map_or("cannot be activated", |p| p)
                )
            },
            insert: if skill.argument_hint.is_some() {
                format!("/{} ", skill.name)
            } else {
                format!("/{}", skill.name)
            },
            disabled: !skill.available,
            // A required argument (`<text>`): Enter writes the name and
            // waits for it instead of sending.
            needs_arguments: skill
                .argument_hint
                .as_deref()
                .is_some_and(|hint| hint.trim_start().starts_with('<')),
        };
        if name.starts_with(&typed) {
            prefix.push(candidate);
        } else if let Some(score) = fuzzy_score(&typed, &name) {
            fuzzy.push((score, candidate));
        }
    }
    (prefix, fuzzy)
}

impl Screen for SkillsScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::SKILLS,
            "Skills",
            "installed skills, their state and integrity",
        )
        .parent(routes::CONVERSATION)
        .unlisted()
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![TuiAction::Client(ClientAction::LoadSkills)]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let result = ctx.app.permissions.skills.as_ref();
        let skills_ui = &mut ui.permissions.skills;
        let len = match skills_ui.tab {
            SkillsTab::Installed => skills(result).len(),
            tab => result.map_or(0, |r| other_rows(r, tab).len()),
        };
        match action {
            UiAction::Move(delta) => {
                skills_ui.selected = move_selection(skills_ui.selected, *delta, len);
            }
            UiAction::Page(pages) => {
                let page = isize::try_from(ctx.page.saturating_sub(usize::from(DETAIL_ROWS) + 3))
                    .unwrap_or(1)
                    .max(1);
                skills_ui.selected =
                    move_selection(skills_ui.selected, pages.saturating_mul(page), len);
            }
            UiAction::First => skills_ui.selected = 0,
            UiAction::Last => skills_ui.selected = len.saturating_sub(1),
            UiAction::NextTab | UiAction::PrevTab => {
                skills_ui.tab = skills_ui.tab.step(matches!(action, UiAction::NextTab));
                skills_ui.selected = 0;
            }
            UiAction::Screen(name) if name == "reload" => {
                return vec![TuiAction::Client(ClientAction::LoadSkills)];
            }
            UiAction::Activate if skills_ui.tab == SkillsTab::Installed => {
                let Some(skill) = skills(result).get(skills_ui.selected) else {
                    return Vec::new();
                };
                ui.conversation
                    .composer
                    .set_text(&format!("/{} ", skill.name));
                return vec![TuiAction::Navigation(NavAction::Back)];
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
        let result = permissions.skills.as_ref();
        let ui = state.ui.permissions.skills;
        let mut tabs = Vec::new();
        for tab in SkillsTab::ALL {
            let style = if tab == ui.tab {
                theme.selection
            } else {
                theme.dim
            };
            tabs.push(Span::styled(format!(" {} ", tab_label(tab, result)), style));
            tabs.push(Span::raw(" "));
        }
        tabs.push(Span::styled("  Tab switches, Esc closes", theme.dim));
        frame.render_widget(
            Paragraph::new(Line::from(rich::truncate(tabs, width, glyphs.ellipsis))),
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
        let Some(result) = result else {
            let message = permissions
                .skills_error
                .as_deref()
                .unwrap_or("Loading the installed skills...");
            widgets::empty_state(frame, body, message, theme);
            return;
        };
        if ui.tab != SkillsTab::Installed {
            let rows = other_rows(result, ui.tab);
            if rows.is_empty() {
                let message = match ui.tab {
                    SkillsTab::Shadowed => "No skill is hidden by another of the same name.",
                    SkillsTab::Missing => "Every skill in the lock files is installed.",
                    _ => "No problems were found while loading skills.",
                };
                widgets::empty_state(frame, body, message, theme);
                return;
            }
            let start = ui.selected.min(rows.len().saturating_sub(1));
            let lines: Vec<Line<'static>> = rows
                .into_iter()
                .skip(start)
                .take(usize::from(body.height))
                .map(|row| {
                    Line::from(rich::truncate(
                        vec![Span::styled(format!("  {row}"), theme.base)],
                        width,
                        glyphs.ellipsis,
                    ))
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), body);
            return;
        }
        let mut top = Vec::new();
        if let Some(trusted) = result.workspace_trusted {
            let (text, style) = if trusted {
                ("Project skills: trusted workspace", theme.dim)
            } else {
                (
                    "Project skills: untrusted workspace (used only when you activate them)",
                    theme.warn,
                )
            };
            top.push(Line::styled(text, style));
        }
        let list = &result.items;
        if list.is_empty() {
            widgets::empty_state(
                frame,
                body,
                "No skills are installed (.agents/skills/ in the workspace, or the user's \
                 skills directory).",
                theme,
            );
            return;
        }
        let selected = ui.selected.min(list.len() - 1);
        let detail = detail_lines(&list[selected]);
        let detail_rows = u16::try_from(detail.len())
            .unwrap_or(DETAIL_ROWS)
            .min(DETAIL_ROWS);
        let top_rows = u16::try_from(top.len()).unwrap_or(0);
        let list_height = body
            .height
            .saturating_sub(detail_rows + 2 + top_rows)
            .max(1);
        if top_rows > 0 {
            frame.render_widget(Paragraph::new(top), Rect { height: 1, ..body });
        }
        let list_area = Rect {
            y: body.y + top_rows,
            height: list_height.min(body.height.saturating_sub(top_rows)),
            ..body
        };
        let name_width = list
            .iter()
            .map(|s| rich::width(&s.name))
            .max()
            .unwrap_or(0)
            .min(width / 3);
        let height = usize::from(list_area.height);
        let start = widgets::window_start(selected, list.len(), height);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for (index, skill) in list.iter().enumerate().skip(start).take(height) {
            let chosen = index == selected;
            let style = if chosen { theme.selection } else { theme.base };
            let pointer = if chosen { glyphs.pointer } else { " " };
            let mut name = rich::truncate(
                vec![Span::styled(rich::clean(&skill.name, 1), style)],
                name_width,
                glyphs.ellipsis,
            );
            rich::pad(&mut name, name_width, style);
            let mut spans = vec![Span::styled(format!("{pointer} "), style)];
            spans.extend(name);
            spans.push(Span::styled(
                format!("  {:<8} ", scope_word(skill.scope)),
                theme.dim,
            ));
            spans.push(Span::styled(
                format!("{:<11} ", availability(skill)),
                availability_style(skill, theme),
            ));
            let integrity = skill.integrity.as_deref().unwrap_or("-");
            spans.push(Span::styled(
                format!("{:<9} ", rich::clean(integrity, 1)),
                integrity_style(integrity, theme),
            ));
            spans.push(Span::styled(rich::clean(&skill.description, 1), theme.dim));
            lines.push(Line::from(rich::truncate(spans, width, glyphs.ellipsis)));
        }
        frame.render_widget(Paragraph::new(lines), list_area);
        let below = list_area.y + list_area.height + 1;
        let end = body.y + body.height;
        if below >= end {
            return;
        }
        let footer = Rect {
            y: below,
            height: end - below,
            ..body
        };
        let mut footer_lines: Vec<Line<'static>> = detail
            .into_iter()
            .take(usize::from(detail_rows))
            .enumerate()
            .map(|(row, text)| {
                let style = if row == 0 { theme.accent } else { theme.base };
                Line::from(rich::truncate(
                    vec![Span::styled(text, style)],
                    width,
                    glyphs.ellipsis,
                ))
            })
            .collect();
        footer_lines.push(Line::from(rich::truncate(
            vec![Span::styled(
                format!(
                    "{}/{} select · Enter writes /{} into the composer · r reload · Esc close",
                    glyphs.up, glyphs.down, list[selected].name
                ),
                theme.dim,
            )],
            width,
            glyphs.ellipsis,
        )));
        frame.render_widget(Paragraph::new(footer_lines), footer);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn skill(name: &str) -> SkillInfo {
        serde_json::from_value(serde_json::json!({
            "name": name, "description": "Shouts\u{1b}[31m", "scope": "project",
            "allowed_tools": ["Bash(git add:*)", "Read"], "argument_hint": "<text>",
            "integrity": "modified", "trusted": false,
        }))
        .unwrap()
    }

    #[test]
    fn details_name_pre_approved_tools_and_never_pass_escapes() {
        let text = detail_lines(&skill("shout")).join("\n");
        assert!(text.contains("/shout <text>"), "{text}");
        assert!(
            text.contains("pre-approved tools: Bash(git add:*), Read"),
            "{text}"
        );
        assert!(text.contains("integrity modified"), "{text}");
        assert!(text.contains("untrusted"), "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
    }
}
