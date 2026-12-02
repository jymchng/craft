//! The approval prompt: what it offers and how it is drawn.
//!
//! The prompt takes the place of the composer, in the flow of the
//! conversation, and shows one pending approval at a time (`1 of N`).
//! Everything it shows comes from the `ApprovalRequest`:
//!
//! * the title from `requested_permissions`, the requester from
//!   `requesting_agent`, the subject from `action_description` and
//!   `request_payload_summary`, the countdown from `expires_at`;
//! * the options from what the request offers ([`options`]), in Claude
//!   Code's words: `Yes` (once) always, `Yes, and don't ask again ...` for
//!   each wider scope the server lists under `offered_scopes`, and `No, and
//!   tell craft what to do differently`, which rejects and makes the next
//!   composer message the feedback;
//! * the default focus from `risk_level` ([`default_option`]): approve once
//!   for low and medium risk, **reject** for high, critical and unknown risk,
//!   which also get a warning row.
//!
//! The TUI decides nothing itself: a choice becomes a `permission.approve` or
//! `permission.reject` call. When this client may not decide
//! ([`can_decide`]) the request is shown read-only.
//!
//! Layout rule: the title, the options and the key hints are always visible;
//! the subject gets the rows that are left and is cut with a note when it
//! does not fit.

use craft_protocol::dto::{
    AccessLevel, ApprovalRequest, ApprovalScope, PermissionCategory, RiskLevel,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::components::{markdown, rich};
use crate::screens::RenderContext;
use crate::screens::approvals::expiry_text;
use crate::state::{AppState, Dialog};

/// What an option of the prompt does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Approve with this scope.
    Approve(ApprovalScope),
    /// Reject.
    Reject,
}

/// One option of the prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptOption {
    /// What choosing it does.
    pub decision: Decision,
    /// How it is labelled.
    pub label: String,
}

/// The label of the option that rejects (Claude Code's wording, with the
/// product's name).
pub const REJECT_LABEL: &str = "No, and tell craft what to do differently";

/// Characters of the request's target quoted in a "don't ask again" option.
const TARGET_CHARS: usize = 48;

/// The scopes the server offers for `approval` beyond "once".
///
/// Read from `ApprovalRequest::offered_scopes`; servers of the previous
/// release put them under `request_payload_summary.offered_scopes`, which is
/// read when the field is empty. Neither: only "once".
#[must_use]
pub fn offered_scopes(approval: &ApprovalRequest) -> Vec<ApprovalScope> {
    let legacy: Vec<&str> = approval
        .request_payload_summary
        .as_ref()
        .and_then(|summary| summary.get("offered_scopes"))
        .and_then(|scopes| scopes.as_array())
        .map(|scopes| scopes.iter().filter_map(|s| s.as_str()).collect())
        .unwrap_or_default();
    let listed: Vec<&str> = if approval.offered_scopes.is_empty() {
        legacy
    } else {
        approval.offered_scopes.iter().map(|s| s.as_str()).collect()
    };
    [
        ApprovalScope::Session,
        ApprovalScope::Workspace,
        ApprovalScope::Project,
    ]
    .into_iter()
    .filter(|scope| listed.contains(&scope.as_str()))
    .collect()
}

/// What the request acts on, for the "don't ask again" options: the
/// command, path or URL of the payload summary (grants are exact: they
/// cover this target only).
#[must_use]
pub fn target(approval: &ApprovalRequest) -> Option<String> {
    let summary = approval.request_payload_summary.as_ref()?;
    let text = ["command", "path", "url"]
        .into_iter()
        .find_map(|key| summary.get(key).and_then(|v| v.as_str()))?;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    if text.chars().count() > TARGET_CHARS {
        let cut: String = text.chars().take(TARGET_CHARS - 3).collect();
        return Some(format!("{cut}..."));
    }
    Some(text)
}

/// The label of the "don't ask again" option for `scope`.
#[must_use]
pub fn scope_label(scope: ApprovalScope, target: Option<&str>) -> Option<String> {
    let place = match scope {
        ApprovalScope::Session => "this session",
        ApprovalScope::Workspace => "in this workspace",
        ApprovalScope::Project => "in this project",
        _ => return None,
    };
    Some(match target {
        Some(target) => format!("Yes, and don't ask again for: {target} ({place})"),
        None => format!("Yes, and don't ask again {place}"),
    })
}

/// The options of the prompt for `approval`, in display order.
#[must_use]
pub fn options(approval: &ApprovalRequest) -> Vec<PromptOption> {
    let mut options = vec![PromptOption {
        decision: Decision::Approve(ApprovalScope::Once),
        label: "Yes".to_owned(),
    }];
    let target = target(approval);
    for scope in offered_scopes(approval) {
        if let Some(label) = scope_label(scope, target.as_deref()) {
            options.push(PromptOption {
                decision: Decision::Approve(scope),
                label,
            });
        }
    }
    options.push(PromptOption {
        decision: Decision::Reject,
        label: REJECT_LABEL.to_owned(),
    });
    options
}

/// True for risk levels that default to "reject" and show a warning.
#[must_use]
pub const fn is_dangerous(risk: RiskLevel) -> bool {
    !matches!(risk, RiskLevel::Low | RiskLevel::Medium)
}

/// The option that has the focus when the prompt opens.
#[must_use]
pub fn default_option(approval: &ApprovalRequest) -> usize {
    if is_dangerous(approval.risk_level) {
        options(approval)
            .iter()
            .position(|option| option.decision == Decision::Reject)
            .unwrap_or(0)
    } else {
        0
    }
}

/// Whether this client may decide `approval`: the capability must be
/// negotiated and, for the open session, this client's attachment must be an
/// owner or an approver.
#[must_use]
pub fn can_decide(state: &AppState, approval: &ApprovalRequest) -> bool {
    if !state.client.caps.approve {
        return false;
    }
    let Some(view) = state.view().filter(|v| v.session.id == approval.session_id) else {
        return true;
    };
    let own = state
        .client
        .subscription
        .as_ref()
        .and_then(|subscription| subscription.attachment.as_ref())
        .and_then(|id| view.attachments.iter().find(|a| &a.id == id));
    own.is_none_or(|attachment| {
        matches!(
            attachment.access_level,
            AccessLevel::Owner | AccessLevel::Approver
        )
    })
}

/// A title for the request, from the permissions it asks for.
#[must_use]
pub fn title(approval: &ApprovalRequest) -> String {
    let names: Vec<&str> = approval
        .requested_permissions
        .iter()
        .map(|permission| match permission {
            PermissionCategory::FilesystemRead => "File read",
            PermissionCategory::FilesystemWrite => "File write",
            PermissionCategory::ShellExecution => "Shell command",
            PermissionCategory::NetworkAccess => "Network access",
            PermissionCategory::GitMutation => "Git change",
            PermissionCategory::PackageInstallation => "Package installation",
            PermissionCategory::ProcessManagement => "Process management",
            PermissionCategory::ContainerManagement => "Container management",
            PermissionCategory::RemoteExecution => "Remote execution",
            PermissionCategory::CredentialAccess => "Credential access",
            PermissionCategory::AgentDelegation => "Agent delegation",
            _ => "Other permission",
        })
        .collect();
    if names.is_empty() {
        "Approval required".to_owned()
    } else {
        names.join(" + ")
    }
}

/// The subject of the request as `(label, text)` rows: the action first,
/// then the well-known fields of the payload summary, then the rest.
#[must_use]
pub fn subject(approval: &ApprovalRequest) -> Vec<(String, String)> {
    let mut rows = vec![(String::new(), approval.action_description.clone())];
    let Some(summary) = approval.request_payload_summary.as_ref() else {
        return rows;
    };
    let Some(map) = summary.as_object() else {
        rows.push(("details".to_owned(), summary.to_string()));
        return rows;
    };
    let show = |value: &serde_json::Value| match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    // The summary object of the previous release (`{"summary",
    // "offered_scopes"}`) carries the text as `summary`: shown as the body.
    if let Some(summary) = map.get("summary") {
        rows.push((String::new(), show(summary)));
    }
    let known = ["command", "path", "url", "reason"];
    for key in known {
        if let Some(value) = map.get(key) {
            rows.push((key.to_owned(), show(value)));
        }
    }
    for (key, value) in map {
        if key != "offered_scopes" && key != "summary" && !known.contains(&key.as_str()) {
            let mut text = show(value);
            if text.chars().count() > 400 {
                text = text.chars().take(400).collect::<String>() + "...";
            }
            rows.push((key.clone(), text));
        }
    }
    rows
}

/// The approval the prompt shows, with its position among the pending ones
/// of every session known to this client.
#[must_use]
pub fn current(state: &AppState) -> Option<(&ApprovalRequest, usize, usize)> {
    let Some(Dialog::Approval(id)) = &state.ui.overlays.dialog else {
        return None;
    };
    let pending = state.pending_approvals();
    let position = pending.iter().position(|approval| &approval.id == id)?;
    Some((pending[position], position + 1, pending.len()))
}

struct Parts {
    head: Vec<Line<'static>>,
    subject: Vec<Line<'static>>,
    tail: Vec<Line<'static>>,
}

fn parts(ctx: &RenderContext<'_>, width: usize) -> Option<Parts> {
    let state = ctx.state;
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let (approval, position, total) = current(state)?;
    let ui = &state.ui.conversation.prompt;
    let dangerous = is_dangerous(approval.risk_level);
    let decidable = can_decide(state, approval);
    let accent = if dangerous { theme.error } else { theme.warn };

    // Rule with the title. The marker is steady: nothing is executing while
    // the session waits for a person.
    let mark_style = accent;
    let mut heading = format!(" {}", title(approval));
    if total > 1 {
        heading.push_str(&format!("{}{position} of {total}", glyphs.middot));
    }
    heading.push(' ');
    let heading = rich::truncate(
        vec![
            Span::styled(format!(" {}", glyphs.waiting), mark_style),
            Span::styled(heading, accent.add_modifier(Modifier::BOLD)),
        ],
        width.saturating_sub(2),
        glyphs.ellipsis,
    );
    let used = rich::spans_width(&heading);
    let mut rule = vec![Span::styled(glyphs.rule.repeat(2.min(width)), accent)];
    rule.extend(heading);
    rule.push(Span::styled(
        glyphs.rule.repeat(width.saturating_sub(used + 2)),
        accent,
    ));
    let mut head = vec![Line::from(rule)];
    if dangerous {
        let risk = approval.risk_level.as_str().to_uppercase();
        head.push(Line::from(rich::truncate(
            vec![Span::styled(
                format!(
                    " {} {risk} RISK: read the request before approving",
                    glyphs.warning
                ),
                theme.error,
            )],
            width,
            glyphs.ellipsis,
        )));
    }

    // Who asks, where, how risky, until when.
    let mut facts = Vec::new();
    if let Some(agent) = &approval.requesting_agent {
        facts.push(format!("requested by {agent}"));
    }
    if state.session_id() != Some(&approval.session_id) {
        facts.push(format!("session {}", approval.session_id));
    }
    if !dangerous {
        facts.push(format!("risk {}", approval.risk_level));
    }
    if let Some(expiry) = expiry_text(approval, state.now) {
        facts.push(expiry);
    }
    let mut subject_lines: Vec<Line<'static>> = Vec::new();
    if !facts.is_empty() {
        subject_lines.push(Line::from(rich::truncate(
            vec![Span::styled(
                format!(" {}", facts.join(glyphs.middot)),
                theme.dim,
            )],
            width,
            glyphs.ellipsis,
        )));
    }
    let body_width = width.saturating_sub(3).max(1);
    for (label, text) in subject(approval) {
        let style = if label.is_empty() {
            theme.base.add_modifier(Modifier::BOLD)
        } else {
            theme.base
        };
        let text = if label.is_empty() {
            text
        } else {
            format!("{label}: {text}")
        };
        for line in markdown::render_plain(&text, body_width, style) {
            let mut spans = vec![Span::raw("   ")];
            spans.extend(line.spans);
            subject_lines.push(Line::from(spans));
        }
    }

    let mut tail = Vec::new();
    if decidable {
        let choices = options(approval);
        let selected = ui.selected.min(choices.len().saturating_sub(1));
        for (index, option) in choices.iter().enumerate() {
            let focused = index == selected && !ui.commenting;
            let style: Style = if focused { theme.selection } else { theme.base };
            let pointer = if focused { glyphs.pointer } else { " " };
            tail.push(Line::from(rich::truncate(
                vec![
                    Span::styled(format!(" {pointer} "), style),
                    Span::styled(format!("{}. {}", index + 1, option.label), style),
                ],
                width,
                glyphs.ellipsis,
            )));
        }
        if ui.commenting || !ui.comment.is_empty() {
            let cursor = if ui.commenting { "_" } else { "" };
            tail.push(Line::from(rich::truncate(
                vec![
                    Span::styled("   comment: ", theme.dim),
                    Span::styled(
                        format!("{}{cursor}", rich::clean(&ui.comment, 1)),
                        theme.base,
                    ),
                ],
                width,
                glyphs.ellipsis,
            )));
        }
        let hint = if ui.commenting {
            "type the comment, Enter done, Esc discard".to_owned()
        } else {
            let digits = if dangerous {
                format!("1-{} focus", choices.len())
            } else {
                format!("1-{} choose", choices.len())
            };
            format!("Up/Down select, Enter confirm, {digits}, c comment, Esc decide later")
        };
        tail.push(Line::from(rich::truncate(
            vec![Span::styled(format!(" {hint}"), theme.dim)],
            width,
            glyphs.ellipsis,
        )));
    } else {
        tail.push(Line::from(rich::truncate(
            vec![Span::styled(
                " Waiting for an approver: this client may not decide approvals. Esc hides",
                theme.dim,
            )],
            width,
            glyphs.ellipsis,
        )));
    }
    Some(Parts {
        head,
        subject: subject_lines,
        tail,
    })
}

/// Rows the prompt wants at `width`, and the rows it cannot do without (the
/// title, the warning, the options and the key hints).
#[must_use]
pub fn wanted_rows(ctx: &RenderContext<'_>, width: u16) -> Option<(u16, u16)> {
    let parts = parts(ctx, usize::from(width))?;
    let essential = parts.head.len() + parts.tail.len();
    let rows = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    Some((rows(essential + parts.subject.len()), rows(essential)))
}

/// Draws the prompt into `area`. When the area is shorter than the content
/// the subject is cut, never the options.
pub fn render(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let Some(parts) = parts(ctx, usize::from(area.width)) else {
        return;
    };
    let height = usize::from(area.height);
    let essential = parts.head.len() + parts.tail.len();
    let room = height.saturating_sub(essential);
    let mut lines = parts.head;
    if parts.subject.len() <= room {
        lines.extend(parts.subject);
    } else if room > 0 {
        let hidden = parts.subject.len() - (room - 1);
        lines.extend(parts.subject.into_iter().take(room - 1));
        lines.push(Line::styled(
            format!("   {} +{hidden} lines", ctx.glyphs.ellipsis),
            ctx.theme.dim,
        ));
    }
    lines.extend(parts.tail);
    // If even the essentials do not fit, the end (options and hints) wins.
    let skip = lines.len().saturating_sub(height);
    let lines: Vec<Line<'static>> = lines.into_iter().skip(skip).collect();
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines).style(ctx.theme.base), area);
}
