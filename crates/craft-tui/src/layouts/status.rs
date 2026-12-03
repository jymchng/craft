//! The status line: one row of facts, each from a real source.
//!
//! A [`Segment`] is shown only when Craft has the value: there is no token
//! count before a turn completed, no model when neither the session nor an
//! assistant message names one, and nothing at all that would have to be
//! estimated. Which segments appear and in what order is configuration
//! (`TuiConfig::status_line`); [`DEFAULT_SEGMENTS`] is the default.
//!
//! When the row is too narrow, segments are dropped **from the right** until
//! it fits, so the order is also the priority. A connection problem is the
//! exception: it is always first and never dropped.

use chrono::{DateTime, Utc};
use craft_protocol::dto::{ExecutionMode, ItemKind, SessionStatus, TurnStatus};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::animation::{self, Activity};
use crate::components::rich;
use crate::events::ConnectionStatus;
use crate::screens::RenderContext;
use crate::screens::conversation::blocks::{cost_label, tokens_label};
use crate::state::{AppState, StreamLink};

/// One fact of the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Segment {
    /// Connection and event stream (only named when not healthy, unless it
    /// is the last segment and there is room).
    Connection,
    /// Permission mode, when not the default: `⏵⏵ accept edits on`,
    /// `⏸ plan mode on`, `⏵⏵ bypass permissions on`, with the cycle key.
    Permission,
    /// Session status: idle, running, waiting for approval, ...
    State,
    /// How long the running turn has been running.
    Elapsed,
    /// Pending approvals known to this client.
    Approvals,
    /// The model of the session.
    Model,
    /// Context left in the model's window, once the last request filled
    /// half of it (`session.context`).
    Context,
    /// Inputs queued locally.
    Queue,
    /// Working directory and branch of the session's workspace.
    Workspace,
    /// Managed processes that are running.
    Processes,
    /// Child agents that are working.
    Agents,
    /// Token usage of the last completed turn.
    Tokens,
    /// Cost of the last completed turn.
    Cost,
    /// Execution mode, when not foreground.
    Mode,
    /// Whether this client is attached or only viewing.
    Attachment,
    /// Other clients attached to the session.
    Clients,
    /// A request the user is waiting for.
    Loading,
}

/// The default segments, most important first.
pub const DEFAULT_SEGMENTS: [Segment; 17] = [
    Segment::Permission,
    Segment::State,
    Segment::Elapsed,
    Segment::Approvals,
    Segment::Model,
    Segment::Context,
    Segment::Queue,
    Segment::Workspace,
    Segment::Processes,
    Segment::Agents,
    Segment::Tokens,
    Segment::Cost,
    Segment::Mode,
    Segment::Attachment,
    Segment::Clients,
    Segment::Loading,
    Segment::Connection,
];

impl Segment {
    /// Configuration name.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Permission => "permission",
            Self::State => "state",
            Self::Elapsed => "elapsed",
            Self::Approvals => "approvals",
            Self::Model => "model",
            Self::Context => "context",
            Self::Queue => "queue",
            Self::Workspace => "workspace",
            Self::Processes => "processes",
            Self::Agents => "agents",
            Self::Tokens => "tokens",
            Self::Cost => "cost",
            Self::Mode => "mode",
            Self::Attachment => "attachment",
            Self::Clients => "clients",
            Self::Loading => "loading",
        }
    }

    /// The segment with configuration name `id`.
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        DEFAULT_SEGMENTS
            .into_iter()
            .find(|segment| segment.id() == id.trim().to_ascii_lowercase())
    }

    /// Every configuration name.
    #[must_use]
    pub fn ids() -> Vec<&'static str> {
        DEFAULT_SEGMENTS
            .iter()
            .map(|segment| segment.id())
            .collect()
    }
}

/// The segments to show: the configured ones, or the default.
#[must_use]
pub fn configured(state: &AppState) -> Vec<Segment> {
    let configured: Vec<Segment> = state
        .ui
        .status_segments
        .iter()
        .filter_map(|id| Segment::parse(id))
        .collect();
    if configured.is_empty() {
        DEFAULT_SEGMENTS.to_vec()
    } else {
        configured
    }
}

/// The connection as words, and whether it needs attention.
#[must_use]
pub fn connection(state: &AppState) -> (String, bool) {
    match &state.client.connection {
        ConnectionStatus::Connected => match state.client.link() {
            Some(StreamLink::Reconnecting { attempt, .. }) => {
                (format!("reconnecting ({attempt})"), true)
            }
            Some(StreamLink::Replaying) => ("catching up".to_owned(), true),
            Some(StreamLink::Connecting) => ("syncing".to_owned(), false),
            Some(StreamLink::Ended { .. }) => ("stream ended".to_owned(), true),
            Some(StreamLink::Unavailable) => ("no live updates".to_owned(), true),
            Some(StreamLink::Live) | None => ("connected".to_owned(), false),
        },
        ConnectionStatus::Reconnecting { attempt, .. } => {
            (format!("reconnecting ({attempt})"), true)
        }
        ConnectionStatus::Closed { .. } => ("disconnected".to_owned(), true),
    }
}

/// The model of the open session: its configuration, else the model named
/// by the most recent assistant message.
#[must_use]
pub fn model(state: &AppState) -> Option<String> {
    let view = state.view()?;
    if let Some(model) = &view.session.configuration.model {
        return Some(model.clone());
    }
    view.items
        .iter()
        .rev()
        .filter(|item| item.item.kind == ItemKind::AssistantMessage)
        .take(20)
        .find_map(|item| {
            item.item
                .payload
                .get("model")
                .and_then(|model| model.as_str())
                .map(str::to_owned)
        })
}

/// Share of the window the last request filled from which the context
/// segment is shown.
pub const CONTEXT_SHOWN_FROM: u64 = 50;
/// Share from which it warns when the daemon reports no threshold.
pub const CONTEXT_WARN_FROM: u64 = 80;

/// The context left in the open session's window as a percentage, and
/// whether it is low, from the measured size of the last request
/// (`session.context`). `None` while less than [`CONTEXT_SHOWN_FROM`] percent
/// is used or a value is unknown: nothing is estimated.
#[must_use]
pub fn context_left(state: &AppState) -> Option<(u64, bool)> {
    let context = state.app.controls.context.as_ref()?;
    if state.session_id() != Some(&context.session_id) {
        return None;
    }
    let window = crate::screens::usage::effective_window(context);
    let used = crate::screens::usage::percent(context.last_input_tokens, window)?.min(100);
    if used < CONTEXT_SHOWN_FROM {
        return None;
    }
    // The daemon compacts at a fraction of the input budget, which is
    // smaller than the window: reaching that fraction of the window is late.
    let share = f64::from(u32::try_from(used).unwrap_or(100)) / 100.0;
    let warn = match context
        .compaction_threshold
        .filter(|t| t.is_finite() && *t > 0.0 && *t <= 1.0)
    {
        Some(threshold) => share >= threshold,
        None => used >= CONTEXT_WARN_FROM,
    };
    Some((100 - used, warn))
}

fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        [] => path.to_owned(),
        [.., parent, last] if parts.len() > 2 => format!("{parent}/{last}"),
        _ => path.trim_end_matches('/').to_owned(),
    }
}

fn running_for(started: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<String> {
    let elapsed = (now - started?).to_std().ok()?;
    Some(animation::elapsed_label(elapsed))
}

fn spinner_frame(ctx: &RenderContext<'_>) -> Option<&'static str> {
    let animation = &ctx.state.ui.animation;
    animation::spinner(
        &animation.specs.spinner,
        animation.level(),
        ctx.state.ui.terminal.capabilities.unicode,
        animation.elapsed,
    )
}

/// The text and style of `segment` right now, or `None` when there is
/// nothing real to show for it.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn segment(ctx: &RenderContext<'_>, segment: Segment) -> Option<(String, Style)> {
    let state = ctx.state;
    let theme = ctx.theme;
    let view = state.view();
    match segment {
        Segment::Connection => {
            let (mut text, urgent) = connection(state);
            let style = if urgent { theme.warn } else { theme.status };
            // Re-establishing the stream is real activity: it spins.
            if matches!(animation::activity(state), Some(Activity::Reconnecting(_)))
                && let Some(frame) = spinner_frame(ctx)
            {
                text = format!("{frame} {text}");
            }
            Some((text, style))
        }
        Segment::Permission => crate::screens::permissions::indicator(ctx),
        Segment::State => {
            let Some(view) = view else {
                return Some(("no session".to_owned(), theme.status));
            };
            let status = view.session.status;
            // What the session is doing, in the words of the event stream.
            match animation::activity(state) {
                Some(Activity::Reconnecting(_)) | None => {}
                Some(Activity::WaitingForApproval) => {
                    return Some((
                        format!("{} waiting for approval", ctx.glyphs.waiting),
                        theme.warn,
                    ));
                }
                Some(activity) => {
                    let style = if activity == Activity::Recovering {
                        theme.warn
                    } else {
                        theme.assistant
                    };
                    let label = activity.label();
                    return Some((
                        match spinner_frame(ctx) {
                            Some(frame) => format!("{frame} {label}"),
                            None => label,
                        },
                        style,
                    ));
                }
            }
            let mut text = status.as_str().replace('_', " ");
            if status == SessionStatus::Created {
                text = "idle".to_owned();
            }
            Some((text, theme.status(status)))
        }
        Segment::Elapsed => {
            let turn = view?.running_turn()?;
            if turn.status != TurnStatus::Running {
                return None;
            }
            Some((running_for(turn.started_at, state.now)?, theme.status))
        }
        Segment::Approvals => {
            let count = state.pending_approvals().len();
            (count > 0).then(|| (format!("{count} approval(s)"), theme.badge))
        }
        Segment::Model => Some((model(state)?, theme.status)),
        Segment::Context => {
            let (left, warn) = context_left(state)?;
            let style = if warn { theme.warn } else { theme.status };
            Some((format!("{left}% context left"), style))
        }
        Segment::Queue => {
            let queued = state.ui.conversation.unsent();
            (queued > 0).then(|| (format!("{queued} queued"), theme.status))
        }
        Segment::Workspace => {
            let id = view?.session.workspace_id.as_ref()?;
            let workspace = state.app.workspaces.iter().find(|w| &w.id == id)?;
            let mut text = short_path(&workspace.working_directory);
            if let Some(branch) = &workspace.git_branch {
                text.push_str(&format!(" ({branch})"));
            }
            Some((text, theme.status))
        }
        Segment::Processes => {
            let active = view?
                .processes
                .iter()
                .filter(|p| {
                    matches!(
                        p.status,
                        craft_protocol::dto::ProcessStatus::Starting
                            | craft_protocol::dto::ProcessStatus::Running
                    )
                })
                .count();
            (active > 0).then(|| (format!("{active} process(es)"), theme.status))
        }
        Segment::Agents => {
            let active = view?
                .agents
                .iter()
                .filter(|a| {
                    matches!(
                        a.status,
                        craft_protocol::dto::DelegationStatus::Pending
                            | craft_protocol::dto::DelegationStatus::Running
                    )
                })
                .count();
            (active > 0).then(|| (format!("{active} agent(s)"), theme.status))
        }
        Segment::Tokens => {
            let usage = view?
                .turns
                .iter()
                .rev()
                .find_map(|turn| turn.token_usage.as_ref())?;
            Some((
                format!(
                    "last turn {}",
                    tokens_label(usage.input_tokens, usage.output_tokens)
                ),
                theme.status,
            ))
        }
        Segment::Cost => {
            let cost = view?
                .turns
                .iter()
                .rev()
                .find_map(|turn| turn.cost_usage.as_ref())?;
            Some((cost_label(&cost.currency, cost.micros), theme.status))
        }
        Segment::Mode => {
            let mode = view?.session.execution_mode;
            (mode != ExecutionMode::Foreground).then(|| (mode.to_string(), theme.status))
        }
        Segment::Attachment => {
            view?;
            let attached = state
                .client
                .subscription
                .as_ref()
                .is_some_and(|s| s.attachment.is_some());
            (!attached).then(|| ("viewing (not attached)".to_owned(), theme.status))
        }
        Segment::Clients => {
            let others = view?.session.attached_clients.saturating_sub(1);
            (others > 0).then(|| (format!("+{others} client(s)"), theme.status))
        }
        Segment::Loading => {
            let pending = state.client.foreground_pending().next()?;
            Some((format!("loading {}", pending.request.label()), theme.status))
        }
    }
}

/// The segments that have something to show, in order, with a connection
/// problem moved to the front.
#[must_use]
pub fn parts(ctx: &RenderContext<'_>) -> Vec<(Segment, String, Style)> {
    let (_, urgent) = connection(ctx.state);
    let mut parts: Vec<(Segment, String, Style)> = configured(ctx.state)
        .into_iter()
        .filter_map(|kind| segment(ctx, kind).map(|(text, style)| (kind, text, style)))
        .collect();
    if urgent {
        let problem = parts
            .iter()
            .position(|(kind, ..)| *kind == Segment::Connection)
            .map(|at| parts.remove(at))
            .or_else(|| {
                segment(ctx, Segment::Connection)
                    .map(|(text, style)| (Segment::Connection, text, style))
            });
        if let Some(problem) = problem {
            parts.insert(0, problem);
        }
    }
    parts
}

/// The help hint at the right end of the status row: Claude Code's
/// `? for shortcuts` while the composer is empty, else the help key.
fn help_hint(ctx: &RenderContext<'_>) -> String {
    use crate::commands::CommandId;
    use crate::commands::keybindings::KeyScope;
    let state = ctx.state;
    let conversation = &state.ui.conversation;
    let composing = state.ui.navigation.current().as_str()
        == crate::navigation::routes::CONVERSATION
        && state.ui.overlays.dialog.is_none()
        && conversation.composer.is_empty()
        && conversation.search.is_none()
        && conversation.transcript_search.is_none();
    let shortcuts = composing
        .then(|| {
            ctx.keys.chord_for(
                &CommandId::from("composer.shortcuts"),
                &[KeyScope::component("composer-empty")],
            )
        })
        .flatten();
    let help = match shortcuts {
        Some(chord) => format!("{} for shortcuts", chord.hint()),
        None => ctx
            .keys
            .chord_for(&CommandId::from("nav.help"), &[KeyScope::Global])
            .map_or_else(|| "/help".to_owned(), |chord| format!("{chord} help")),
    };
    // Other sessions waiting on the user (per-principal attention, kept
    // current by the session list): `← 2 agents` leads, as in Claude Code.
    // While the agent pill is shown under the composer it carries the hint.
    let on_conversation =
        state.ui.navigation.current().as_str() == crate::navigation::routes::CONVERSATION;
    let waiting = if on_conversation && !crate::screens::subagents::pill_shown(state) {
        crate::screens::subagents::needing_attention(state)
    } else {
        0
    };
    if waiting == 0 {
        return help;
    }
    let arrow = if state.ui.terminal.capabilities.unicode {
        "\u{2190}"
    } else {
        "<-"
    };
    let count = if waiting > 99 {
        "99+".to_owned()
    } else {
        waiting.to_string()
    };
    let noun = if waiting == 1 { "agent" } else { "agents" };
    format!("{arrow} {count} {noun}  {help}")
}

/// The status row at `width` cells: as many segments as fit, dropped from
/// the right, then a help hint when there is room for it.
#[must_use]
pub fn line(ctx: &RenderContext<'_>, width: usize) -> Line<'static> {
    let separator = ctx.glyphs.middot;
    let separator_width = rich::width(separator);
    let mut parts = parts(ctx);
    let total = |parts: &[(Segment, String, Style)]| -> usize {
        parts
            .iter()
            .map(|(_, text, _)| rich::width(text))
            .sum::<usize>()
            + separator_width * parts.len().saturating_sub(1)
    };
    let mut hint = help_hint(ctx);
    // Data wins over the hint's wording: when the long form would push a
    // segment out, `? for shortcuts` shortens to `? help`.
    if let Some(short) = hint
        .strip_suffix(" for shortcuts")
        .map(|key| format!("{key} help"))
        && total(&parts) + hint.len() + 2 > width
    {
        hint = short;
    }
    // The hint keeps its place at the right edge; the segments share the rest.
    let room = if width >= 30 {
        width - hint.len() - 2
    } else {
        width
    };
    // The mode keeps its place; its key hint goes first.
    if total(&parts) > room
        && let Some((_, text, _)) = parts.iter_mut().find(|(k, ..)| *k == Segment::Permission)
        && let Some(at) = text.find(" (")
    {
        text.truncate(at);
    }
    while parts.len() > 1 && total(&parts) > room {
        parts.pop();
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let animation = &ctx.state.ui.animation;
    let working = matches!(
        animation::activity(ctx.state),
        Some(
            Activity::WaitingForModel
                | Activity::Responding
                | Activity::Reasoning
                | Activity::Running(_)
        )
    );
    for (index, (kind, text, style)) in parts.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(separator.to_owned(), ctx.theme.status));
        }
        let text = rich::clean(text, 1);
        if *kind == Segment::State && working && !animation.slow_link {
            // A soft highlight travels over the label while the turn works.
            spans.extend(animation::sweep(
                &text,
                *style,
                ctx.theme.accent,
                &animation.specs.sweep,
                animation.level(),
                ctx.depth,
                animation.elapsed,
            ));
        } else {
            spans.push(Span::styled(text, *style));
        }
    }
    let mut spans = rich::truncate(spans, room, ctx.glyphs.ellipsis);
    let used = rich::spans_width(&spans);
    if used + hint.len() + 2 <= width {
        spans.push(Span::raw(" ".repeat(width - used - hint.len())));
        spans.push(Span::styled(hint, ctx.theme.status));
    }
    Line::from(spans)
}
