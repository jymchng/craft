//! Pure derivation of the hub list from the application cache.
//!
//! Everything here is a function of `&AppState` (and numbers): the same
//! input always yields the same rows in the same order, which is what the
//! group-derivation property test checks. Rows never reorder because a
//! session printed output: the sort key inside a group is something that
//! does not change while the session stays in that group (§10.3 rule 1).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::{DateTime, Utc};
use craft_protocol::dto::{ActivityKind, ApprovalRequest, Attention, Session, SessionStatus};
use craft_protocol::ids::SessionId;

use super::{HubGroup, HubKey, HubPrefs, HubUi};
use crate::state::{AppState, ApplicationCache};

/// Running rows animated at once (§10.10 cost bound); further running rows
/// show a steady glyph.
pub const MAX_ANIMATED_ROWS: usize = 12;
/// A running row animates only while the server reported activity this
/// recently (§10.10 "which rows spin").
pub const FRESH_ACTIVITY: Duration = Duration::from_secs(5);

/// One session as the hub shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct HubRow<'a> {
    /// The session, as last listed.
    pub session: &'a Session,
    /// Group it is listed under (`Pinned` when pinned).
    pub group: HubGroup,
    /// Group its state alone puts it in (decides glyph and words).
    pub state_group: HubGroup,
    /// Its pending approvals, oldest first.
    pub approvals: Vec<&'a ApprovalRequest>,
    /// 1 for a child session listed under its expanded parent.
    pub depth: u8,
    /// Child sessions among the loaded sessions.
    pub children: usize,
    /// Child sessions that wait for the user (the parent row carries their
    /// attention: child sessions are not rows of their own).
    pub children_need_you: usize,
    /// The session the user left with `←`.
    pub came_from: bool,
    /// Dispatched from this hub; its first turn is on its way.
    pub starting: bool,
}

impl HubRow<'_> {
    /// The row's selection identity.
    #[must_use]
    pub fn key(&self) -> HubKey {
        HubKey::Row(self.session.id.clone())
    }

    /// When the session started waiting: the oldest pending approval, else
    /// when the daemon's activity line turned into a wait, else the last
    /// change of the session (a stable key while it waits).
    #[must_use]
    pub fn wait_since(&self) -> DateTime<Utc> {
        if let Some(approval) = self.approvals.first() {
            return approval.created_at;
        }
        self.session
            .activity
            .as_ref()
            .filter(|activity| {
                matches!(
                    activity.kind,
                    ActivityKind::WaitingForApproval | ActivityKind::WaitingForInput
                )
            })
            .map_or(self.session.updated_at, |activity| activity.at)
    }

    /// The principal's attention as the daemon reports it (`None` from a
    /// server without the hub store).
    #[must_use]
    pub fn attention(&self) -> Option<Attention> {
        self.session.attention
    }

    /// A completed session this principal has not looked at yet.
    #[must_use]
    pub fn unseen_completion(&self) -> bool {
        self.session.attention == Some(Attention::CompletedUnseen)
    }
}

/// The group the state of `session` puts it in, or `None` when the hub does
/// not list it (archived). Total over every status; pins are applied by
/// [`rows`].
///
/// The daemon's per-principal attention decides whether a failure is still
/// news (`failed`) and whether the session waits (`needs_*`); `seen` (this
/// client's own marker) is consulted only when the server reports no
/// attention.
#[must_use]
pub fn group_of(
    session: &Session,
    pending: usize,
    seen: Option<u64>,
    starting: bool,
) -> Option<HubGroup> {
    let unseen = match session.attention {
        Some(attention) => attention == Attention::Failed,
        None => seen.is_none_or(|sequence| sequence < session.last_event_sequence),
    };
    let waiting = matches!(
        session.attention,
        Some(Attention::NeedsApproval | Attention::NeedsInput)
    );
    Some(match session.status {
        SessionStatus::Archived => return None,
        _ if pending > 0 || waiting => HubGroup::NeedsYou,
        SessionStatus::WaitingForApproval | SessionStatus::WaitingForInput => HubGroup::NeedsYou,
        SessionStatus::Failed | SessionStatus::Interrupted if unseen => HubGroup::NeedsYou,
        SessionStatus::Running | SessionStatus::Queued | SessionStatus::Recovering => {
            HubGroup::Running
        }
        SessionStatus::Created if starting || session.current_turn_id.is_some() => {
            HubGroup::Running
        }
        SessionStatus::Failed => HubGroup::Failed,
        _ => HubGroup::Idle,
    })
}

fn finished_at(session: &Session) -> DateTime<Utc> {
    session.completed_at.unwrap_or(session.updated_at)
}

fn idle_at(session: &Session) -> DateTime<Utc> {
    session
        .last_activity_at
        .or(session.completed_at)
        .unwrap_or(session.created_at)
}

fn compare(a: &HubRow<'_>, b: &HubRow<'_>, prefs: &HubPrefs) -> Ordering {
    let pin = |row: &HubRow<'_>| prefs.pin_position(&row.session.id);
    // A manual position (`Shift+Up/Down`) comes first; rows without one
    // follow in the group's own order.
    let manual = || match (
        prefs.order_position(&a.session.id),
        prefs.order_position(&b.session.id),
    ) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    let within = match a.group {
        HubGroup::Pinned => pin(a).cmp(&pin(b)),
        HubGroup::NeedsYou => manual().then_with(|| a.wait_since().cmp(&b.wait_since())),
        HubGroup::Running => manual().then_with(|| a.session.created_at.cmp(&b.session.created_at)),
        HubGroup::Failed => {
            manual().then_with(|| finished_at(b.session).cmp(&finished_at(a.session)))
        }
        HubGroup::Idle => manual().then_with(|| idle_at(b.session).cmp(&idle_at(a.session))),
    };
    a.group
        .cmp(&b.group)
        .then(within)
        .then_with(|| a.session.id.cmp(&b.session.id))
}

fn matches_filter(row: &HubRow<'_>, needle: &str) -> bool {
    let session = row.session;
    let status = session.status.as_str().replace('_', " ");
    [
        session.title.to_lowercase(),
        session.id.as_str().to_lowercase(),
        status,
        row.state_group.word().to_owned(),
    ]
    .iter()
    .any(|field| field.contains(needle))
}

fn make_row<'a>(
    session: &'a Session,
    approvals: &BTreeMap<&'a SessionId, Vec<&'a ApprovalRequest>>,
    children: &BTreeMap<&'a SessionId, Vec<&'a Session>>,
    hub: &HubUi,
) -> Option<HubRow<'a>> {
    let pending = approvals.get(&session.id).cloned().unwrap_or_default();
    let starting = hub.starting.contains(&session.id);
    let state_group = group_of(
        session,
        pending.len(),
        hub.seen.get(&session.id).copied(),
        starting,
    )?;
    let pinned = hub.is_pinned(&session.id);
    let kids = children
        .get(&session.id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let children_need_you = kids
        .iter()
        .filter(|kid| {
            let pending = approvals.get(&kid.id).map_or(0, Vec::len);
            let seen = hub.seen.get(&kid.id).copied();
            group_of(kid, pending, seen, false) == Some(HubGroup::NeedsYou)
        })
        .count();
    Some(HubRow {
        session,
        group: if pinned {
            HubGroup::Pinned
        } else if children_need_you > 0 {
            HubGroup::NeedsYou
        } else {
            state_group
        },
        state_group,
        approvals: pending,
        depth: 0,
        children: kids.len(),
        children_need_you,
        came_from: hub.came_from.as_ref() == Some(&session.id),
        starting,
    })
}

/// Whether `path` is `prefix` or below it, component-wise (`/a/b` holds
/// `/a/b/c`, not `/a/bc`), as the feed's `workspace_path_prefix` matches.
#[must_use]
pub fn under_path(path: &str, prefix: &str) -> bool {
    let path = path.trim_end_matches('/');
    let prefix = prefix.trim_end_matches('/');
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
        || prefix.is_empty()
}

/// Whether `session` is inside the hub's `--workspace` scope: its
/// workspace's directory is under the prefix. Without a scope every session
/// is; a session whose workspace is unknown (not loaded yet, or none) is not.
fn in_scope(app: &ApplicationCache, hub: &HubUi, session: &Session) -> bool {
    let Some(prefix) = hub.workspace_prefix.as_deref() else {
        return true;
    };
    session
        .workspace_id
        .as_ref()
        .and_then(|id| app.workspaces.iter().find(|w| &w.id == id))
        .is_some_and(|workspace| under_path(&workspace.working_directory, prefix))
}

/// The rows of the hub, grouped and ordered, filter applied.
///
/// Root sessions are rows; a session with sixteen child agents is one row
/// with a `↳16` marker. A child session (its parent is loaded) is listed
/// under its parent only while the parent is expanded (`Tab`), or on its own
/// when the user pinned it. A child that needs the user moves its parent
/// into `Needs you` instead of getting a row.
#[must_use]
pub fn rows(state: &AppState) -> Vec<HubRow<'_>> {
    rows_of(&state.app, &state.ui.hub)
}

/// [`rows`] from the two layers it reads.
#[must_use]
pub fn rows_of<'a>(app: &'a ApplicationCache, hub: &HubUi) -> Vec<HubRow<'a>> {
    let mut approvals: BTreeMap<&SessionId, Vec<&ApprovalRequest>> = BTreeMap::new();
    for approval in app.pending_approvals() {
        approvals
            .entry(&approval.session_id)
            .or_default()
            .push(approval);
    }
    for list in approvals.values_mut() {
        list.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
    }
    let listed: Vec<&Session> = app
        .sessions
        .iter()
        .filter(|s| s.status != SessionStatus::Archived)
        .filter(|s| in_scope(app, hub, s))
        .collect();
    let loaded: BTreeSet<&SessionId> = listed.iter().map(|s| &s.id).collect();
    let mut children: BTreeMap<&SessionId, Vec<&Session>> = BTreeMap::new();
    for session in &listed {
        if let Some(parent) = session
            .parent_session_id
            .as_ref()
            .filter(|p| loaded.contains(p))
        {
            children.entry(parent).or_default().push(session);
        }
    }
    let row_of = |session: &'a Session| make_row(session, &approvals, &children, hub);
    let mut out: Vec<HubRow<'_>> = Vec::new();
    for session in &listed {
        let Some(row) = row_of(session) else {
            continue;
        };
        let child = session
            .parent_session_id
            .as_ref()
            .is_some_and(|p| loaded.contains(p));
        if !child || row.group == HubGroup::Pinned {
            out.push(row);
        }
    }
    out.sort_by(|a, b| compare(a, b, &hub.prefs));
    // Expanded parents list their remaining children right below them.
    if !hub.expanded.is_empty() {
        let shown: BTreeSet<SessionId> = out.iter().map(|r| r.session.id.clone()).collect();
        let mut expanded = Vec::with_capacity(out.len());
        for row in out {
            let open = hub.expanded.contains(&row.session.id);
            let group = row.group;
            let parent = row.session.id.clone();
            expanded.push(row);
            if !open {
                continue;
            }
            let mut kids: Vec<&Session> = children
                .get(&parent)
                .map(|list| {
                    list.iter()
                        .copied()
                        .filter(|s| !shown.contains(&s.id))
                        .collect()
                })
                .unwrap_or_default();
            kids.sort_by(|a, b| {
                a.created_at
                    .cmp(&b.created_at)
                    .then_with(|| a.id.cmp(&b.id))
            });
            for kid in kids {
                if let Some(mut child) = row_of(kid) {
                    child.group = group;
                    child.depth = 1;
                    expanded.push(child);
                }
            }
        }
        out = expanded;
    }
    if hub.filtered() {
        let needle = hub.filter.trim().to_lowercase();
        out.retain(|row| matches_filter(row, &needle));
    }
    out
}

/// One line of the hub list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubLine {
    /// A group header with its number of rows.
    Header {
        /// The group.
        group: HubGroup,
        /// Rows in it (child rows listed under a parent excluded).
        count: usize,
        /// Folded by the user.
        collapsed: bool,
    },
    /// The description under a header (empty state only).
    Note(HubGroup),
    /// A session row (index into the rows).
    Row(usize),
    /// `… N more` at the end of a folded idle group.
    More {
        /// Rows not shown.
        hidden: usize,
    },
}

impl HubLine {
    /// The selection identity of the line (`None` for notes).
    #[must_use]
    pub fn key(&self, rows: &[HubRow<'_>]) -> Option<HubKey> {
        match self {
            Self::Header { group, .. } => Some(HubKey::Header(*group)),
            Self::Row(index) => rows.get(*index).map(HubRow::key),
            Self::More { .. } => Some(HubKey::More),
            Self::Note(_) => None,
        }
    }
}

/// The lines of the list for `capacity` visible rows.
///
/// Vertical priority (§10.11): `Pinned`, `Needs you`, `Running` and
/// `Failed` are listed in full; when everything does not fit, `Idle` takes
/// what is left and ends in a `… N more` line (selecting it unfolds the
/// group). When even the priority groups do not fit, nothing is folded and
/// the list scrolls with the selection. With no rows at all the empty state
/// lists the main groups with a description each (`small` drops the
/// descriptions and the idle group).
#[must_use]
pub fn plan(rows: &[HubRow<'_>], hub: &HubUi, capacity: usize, small: bool) -> Vec<HubLine> {
    if rows.is_empty() {
        let groups: &[HubGroup] = if small {
            &[HubGroup::NeedsYou, HubGroup::Running]
        } else {
            &[HubGroup::NeedsYou, HubGroup::Running, HubGroup::Idle]
        };
        let mut lines = Vec::new();
        for group in groups {
            lines.push(HubLine::Header {
                group: *group,
                count: 0,
                collapsed: false,
            });
            if !small {
                lines.push(HubLine::Note(*group));
            }
        }
        return lines;
    }
    let filtering = hub.filtered();
    let mut sections: Vec<(HubGroup, Vec<usize>, usize, bool)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        match sections.last_mut() {
            Some((group, members, count, _)) if *group == row.group => {
                members.push(index);
                if row.depth == 0 {
                    *count += 1;
                }
            }
            _ => sections.push((
                row.group,
                vec![index],
                usize::from(row.depth == 0),
                !filtering && hub.is_collapsed(row.group),
            )),
        }
    }
    let build = |idle_room: Option<usize>| {
        let mut lines = Vec::new();
        for (group, members, count, collapsed) in &sections {
            lines.push(HubLine::Header {
                group: *group,
                count: *count,
                collapsed: *collapsed,
            });
            if *collapsed {
                continue;
            }
            match idle_room {
                Some(room) if *group == HubGroup::Idle && members.len() > room => {
                    lines.extend(members.iter().take(room).map(|i| HubLine::Row(*i)));
                    lines.push(HubLine::More {
                        hidden: members.len() - room,
                    });
                }
                _ => lines.extend(members.iter().map(|i| HubLine::Row(*i))),
            }
        }
        lines
    };
    let full = build(None);
    if full.len() <= capacity || hub.idle_unfolded || filtering {
        return full;
    }
    let idle_rows = sections
        .iter()
        .find(|(group, _, _, collapsed)| *group == HubGroup::Idle && !collapsed)
        .map_or(0, |(_, members, _, _)| members.len());
    if idle_rows == 0 {
        return full;
    }
    let priority = full.len() - idle_rows;
    // The idle header stays, plus the `… N more` line.
    match capacity.checked_sub(priority + 1) {
        Some(room) if room < idle_rows => build(Some(room)),
        _ => full,
    }
}

/// Index of the selected line: the line with the selected identity, else
/// the `came from` row, else the first row, else the first line.
#[must_use]
pub fn selected_line(lines: &[HubLine], rows: &[HubRow<'_>], hub: &HubUi) -> usize {
    let find = |key: &HubKey| {
        lines
            .iter()
            .position(|line| line.key(rows).as_ref() == Some(key))
    };
    if let Some(index) = hub.selected.as_ref().and_then(find) {
        return index;
    }
    if let Some(index) = hub
        .came_from
        .clone()
        .map(HubKey::Row)
        .as_ref()
        .and_then(find)
    {
        return index;
    }
    lines
        .iter()
        .position(|line| matches!(line, HubLine::Row(_)))
        .unwrap_or(0)
}

/// The first visible line so that `selected` stays in a window of
/// `height` lines over `len` lines (the list starts at the top while it
/// fits).
#[must_use]
pub fn visible_window(selected: usize, len: usize, height: usize) -> std::ops::Range<usize> {
    if height == 0 {
        return 0..0;
    }
    if len <= height {
        return 0..len;
    }
    let start = selected.saturating_sub(height / 2).min(len - height);
    start..start + height
}

/// Whether `session` runs and the server reported activity within
/// [`FRESH_ACTIVITY`] of `now`.
#[must_use]
pub fn is_fresh(session: &Session, now: DateTime<Utc>) -> bool {
    matches!(
        session.status,
        SessionStatus::Running | SessionStatus::Recovering
    ) && session.last_activity_at.is_some_and(|at| {
        let age = now.signed_duration_since(at);
        age.num_milliseconds() >= -1_000 && age.to_std().unwrap_or_default() < FRESH_ACTIVITY
    })
}

/// The rows in `window` that animate: running with fresh activity, at most
/// [`MAX_ANIMATED_ROWS`], first in display order.
#[must_use]
pub fn animated_rows(
    rows: &[HubRow<'_>],
    lines: &[HubLine],
    window: std::ops::Range<usize>,
    now: DateTime<Utc>,
) -> Vec<SessionId> {
    lines
        .get(window)
        .unwrap_or_default()
        .iter()
        .filter_map(|line| match line {
            HubLine::Row(index) => rows.get(*index),
            _ => None,
        })
        .filter(|row| row.state_group == HubGroup::Running && is_fresh(row.session, now))
        .take(MAX_ANIMATED_ROWS)
        .map(|row| row.session.id.clone())
        .collect()
}

/// The age column of a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgeLabel {
    /// What is shown (`8s`, `4m`, `2h 05m`).
    pub text: String,
    /// It changes with the clock (running and waiting rows); finished rows
    /// show a frozen run duration.
    pub ticking: bool,
}

/// A duration as the coarse age text: 2-second steps under a minute,
/// minutes under an hour, then hours and 5-minute steps (§10.10 tickers).
#[must_use]
pub fn format_age(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < 60 {
        format!("{}s", seconds / 2 * 2)
    } else if seconds < 3_600 {
        format!("{}m", seconds / 60)
    } else {
        let minutes = (seconds % 3_600) / 60 / 5 * 5;
        format!("{}h {minutes:02}m", seconds / 3_600)
    }
}

/// The age of a row at `now`, from server timestamps only (two clients show
/// the same number): waiting since the oldest approval for `Needs you`,
/// running since creation, frozen run time for finished rows; none for a
/// session that never ran.
#[must_use]
pub fn age_label(row: &HubRow<'_>, now: DateTime<Utc>) -> Option<AgeLabel> {
    let session = row.session;
    let ticking = |since: DateTime<Utc>| AgeLabel {
        text: format_age(now.signed_duration_since(since).num_seconds()),
        ticking: true,
    };
    match (row.state_group, session.status) {
        (_, SessionStatus::WaitingForApproval | SessionStatus::WaitingForInput) => {
            Some(ticking(row.wait_since()))
        }
        (_, SessionStatus::Running | SessionStatus::Queued | SessionStatus::Recovering) => {
            Some(ticking(session.created_at))
        }
        (HubGroup::NeedsYou, _) if !row.approvals.is_empty() => Some(ticking(row.wait_since())),
        (_, SessionStatus::Created) if row.starting || session.current_turn_id.is_some() => {
            Some(ticking(session.created_at))
        }
        (_, SessionStatus::Completed | SessionStatus::Failed | SessionStatus::Interrupted) => {
            let end = finished_at(session);
            Some(AgeLabel {
                text: format_age(end.signed_duration_since(session.created_at).num_seconds()),
                ticking: false,
            })
        }
        _ => None,
    }
}

/// Numbers for the counts line and the terminal title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HubCounts {
    /// Rows waiting on the user.
    pub needs_you: usize,
    /// Rows at work.
    pub running: usize,
    /// Failed rows already seen.
    pub failed: usize,
    /// Idle rows.
    pub idle: usize,
}

impl HubCounts {
    /// `2 need you · 3 running · 1 failed · 12 idle` (zeros omitted), with
    /// `nothing running` when no session needs the user or works.
    #[must_use]
    pub fn line(&self, separator: &str) -> String {
        let mut parts = Vec::new();
        if self.needs_you + self.running == 0 {
            parts.push("nothing running".to_owned());
        }
        for (count, word) in [
            (self.needs_you, HubGroup::NeedsYou.word()),
            (self.running, HubGroup::Running.word()),
            (self.failed, HubGroup::Failed.word()),
            (self.idle, HubGroup::Idle.word()),
        ] {
            if count > 0 {
                parts.push(format!("{count} {word}"));
            }
        }
        parts.join(separator)
    }
}

/// Sessions waiting on the user, `exclude` (the open session) left out: the
/// number the conversation footer (`← N agents`) and the terminal title
/// show. Every listed session counts, child sessions included (a child's
/// approval is the user's to give too).
#[must_use]
pub fn attention_count(app: &ApplicationCache, hub: &HubUi, exclude: Option<&SessionId>) -> usize {
    let mut pending: BTreeMap<&SessionId, usize> = BTreeMap::new();
    for approval in app.pending_approvals() {
        *pending.entry(&approval.session_id).or_default() += 1;
    }
    app.sessions
        .iter()
        .filter(|session| Some(&session.id) != exclude)
        .filter(|session| in_scope(app, hub, session))
        .filter(|session| {
            let waiting = pending.get(&session.id).copied().unwrap_or_default();
            group_of(session, waiting, hub.seen.get(&session.id).copied(), false)
                == Some(HubGroup::NeedsYou)
        })
        .count()
}

/// Counts by the state of each row (pinned rows count under their state),
/// child rows listed under a parent excluded.
#[must_use]
pub fn counts(rows: &[HubRow<'_>]) -> HubCounts {
    let mut counts = HubCounts::default();
    for row in rows.iter().filter(|row| row.depth == 0) {
        let group = if row.children_need_you > 0 {
            HubGroup::NeedsYou
        } else {
            row.state_group
        };
        match group {
            HubGroup::NeedsYou => counts.needs_you += 1,
            HubGroup::Running => counts.running += 1,
            HubGroup::Failed => counts.failed += 1,
            HubGroup::Idle | HubGroup::Pinned => counts.idle += 1,
        }
    }
    counts
}
