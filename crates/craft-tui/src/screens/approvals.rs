//! Pending approvals of every session (PRD 06 §7.3) and the approval dialog
//! content.
//!
//! The list owns `UiState::approvals`. Activating a row asks the dispatcher
//! to show the approval dialog; deciding is an application command emitted by
//! the dialog's keybindings, never by this screen.

use chrono::{DateTime, Utc};
use craft_protocol::dto::ApprovalRequest;
use ratatui::Frame;
use ratatui::layout::Rect;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{ClientAction, NavAction, TuiAction, UiAction};
use crate::components::widgets;
use crate::navigation::{RouteDefinition, routes};
use crate::state::{AppState, UiState};

/// The pending approvals overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApprovalsScreen;

/// Remaining time of an approval as text (`"expires in 42s"`, `"expired"`),
/// or `None` when it does not expire.
#[must_use]
pub fn expiry_text(approval: &ApprovalRequest, now: DateTime<Utc>) -> Option<String> {
    let seconds = (approval.expires_at? - now).num_seconds();
    Some(if seconds <= 0 {
        "expired".to_owned()
    } else if seconds < 120 {
        format!("expires in {seconds}s")
    } else {
        format!("expires in {}m", seconds / 60)
    })
}

/// The lines of the approval dialog: action, risk, requested permissions,
/// payload summary, expiry countdown and the available decisions. "Allow for
/// session" is listed only when the server offers it; the safe default is to
/// do nothing (Esc keeps the approval pending).
#[must_use]
pub fn dialog_lines(
    approval: &ApprovalRequest,
    now: DateTime<Utc>,
    can_decide: bool,
) -> Vec<String> {
    let mut lines = vec![
        approval.action_description.clone(),
        String::new(),
        format!("risk: {}", approval.risk_level.as_str().to_uppercase()),
    ];
    if !approval.requested_permissions.is_empty() {
        let permissions: Vec<String> = approval
            .requested_permissions
            .iter()
            .map(|p| p.as_str().replace('_', " "))
            .collect();
        lines.push(format!("permissions: {}", permissions.join(", ")));
    }
    lines.push(format!("session: {}", approval.session_id));
    if let Some(agent) = &approval.requesting_agent {
        lines.push(format!("agent: {agent}"));
    }
    if let Some(summary) = &approval.request_payload_summary {
        let mut text = summary.to_string();
        if text.chars().count() > 400 {
            text = text.chars().take(397).collect();
            text.push_str("...");
        }
        lines.push(format!("details: {text}"));
    }
    if let Some(expiry) = expiry_text(approval, now) {
        lines.push(expiry);
    }
    lines.push(String::new());
    lines.push(if !can_decide {
        "This client may not decide approvals.  Esc close".to_owned()
    } else if AppState::offers_session_scope(approval) {
        "a approve once   s allow for session   r reject   Esc decide later".to_owned()
    } else {
        "a approve once   r reject   Esc decide later".to_owned()
    });
    lines
}

impl Screen for ApprovalsScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::APPROVALS,
            "Pending approvals",
            "approvals waiting for a decision in any session",
        )
        .parent(routes::CONVERSATION)
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![TuiAction::Client(ClientAction::Refresh)]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        // The same merge as `AppState::pending_approvals`, from the layers
        // this screen may read.
        let mut ids: Vec<_> = ctx
            .app
            .open
            .iter()
            .flat_map(|view| view.pending_approvals.iter().map(|a| a.id.clone()))
            .collect();
        let open = ctx.app.open.as_ref().map(|view| &view.session.id);
        for approval in &ctx.app.approvals {
            if open != Some(&approval.session_id) && !ids.contains(&approval.id) {
                ids.push(approval.id.clone());
            }
        }
        let list = &mut ui.approvals;
        list.selected = list.selected.min(ids.len().saturating_sub(1));
        let page = isize::try_from(ctx.page.max(2) - 1).unwrap_or(isize::MAX);
        match action {
            UiAction::Move(delta) => {
                list.selected = move_selection(list.selected, *delta, ids.len())
            }
            UiAction::Page(pages) => {
                list.selected =
                    move_selection(list.selected, pages.saturating_mul(page), ids.len());
            }
            UiAction::First => list.selected = 0,
            UiAction::Last => list.selected = ids.len().saturating_sub(1),
            UiAction::Activate => {
                if let Some(id) = ids.get(list.selected) {
                    return vec![TuiAction::Ui(UiAction::ShowApproval(id.clone()))];
                }
            }
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        let state = ctx.state;
        let pending = state.pending_approvals();
        if pending.is_empty() {
            widgets::empty_state(frame, area, "No approvals are waiting.", ctx.theme);
            return;
        }
        let rows: Vec<String> = pending
            .iter()
            .map(|approval| {
                let expiry = expiry_text(approval, state.now)
                    .map(|e| format!("  ({e})"))
                    .unwrap_or_default();
                format!(
                    "[{}] {}  - {}{expiry}",
                    approval.risk_level.as_str().to_uppercase(),
                    approval.action_description,
                    approval.session_id
                )
            })
            .collect();
        let selected = state.ui.approvals.selected.min(rows.len() - 1);
        widgets::list(frame, area, &rows, selected, ctx.theme, ctx.glyphs);
    }
}
