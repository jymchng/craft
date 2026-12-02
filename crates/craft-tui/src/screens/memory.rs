//! `/memory`: the instruction files and the agentic memory of the open
//! session (WP12 T6, Claude Code's `/memory` dialog).
//!
//! Two tabs, switched with Tab:
//!
//! * **Instructions** from `instructions.resolve`: every file the model
//!   requests carry, in injection order, with its scope, the label the
//!   model sees, its trust, its size and (for files loaded on demand) what
//!   activated it; then the files that were skipped or cut, with the reason.
//!   Enter opens a file the user owns (user, project or local scope; never a
//!   managed policy file) in `$VISUAL` / `$EDITOR` on this machine. The
//!   daemon never writes instruction files.
//! * **Memories** from `memory.list`, filtered by scope (`s`) and type
//!   (`t`), deleted entries on request (`h`). Enter opens an entry with its
//!   body (`memory.get`) and its history (`memory.revisions`); in the detail
//!   Enter shows the selected revision, `r` restores it, `e` edits the body
//!   in the external editor (sent with `memory.update` and the revision it
//!   was made from), `d` deletes after a confirmation (a tombstone; the
//!   history stays).
//!
//! Memory text is model-written and untrusted: it is cleaned of control
//! characters and never interpreted. Entries written after untrusted tool
//! output (`origin.tainted_by`) are marked `!`.
//!
//! Owns `UiState::memory`.

use craft_protocol::dto::{
    Memory, MemoryClaimResult, MemoryRevisionInfo, MemoryScopeKind, MemoryStatus, MemorySummary,
    MemoryType,
};
use craft_protocol::methods::{
    InstructionEntryDto, InstructionEntryKind, InstructionTrust, InstructionsResolveResult,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{AppCommand, ClientAction, NavAction, TuiAction, UiAction};
use crate::components::{rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::memory::{
    MemoryCache, MemoryDetailUi, MemoryTab, MemoryUi, editable_scope, one_line,
};
use crate::state::{AppState, NOT_AVAILABLE, NoticeLevel, UiState};
use crate::themes::{Glyphs, Theme};

/// The `/memory` overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryScreen;

const SCOPES: [MemoryScopeKind; 5] = [
    MemoryScopeKind::User,
    MemoryScopeKind::Project,
    MemoryScopeKind::Workspace,
    MemoryScopeKind::Session,
    MemoryScopeKind::Agent,
];
const TYPES: [MemoryType; 4] = [
    MemoryType::User,
    MemoryType::Feedback,
    MemoryType::Project,
    MemoryType::Reference,
];

fn cycle<T: Copy + PartialEq>(current: Option<T>, all: &[T]) -> Option<T> {
    match current.and_then(|c| all.iter().position(|v| *v == c)) {
        None => all.first().copied(),
        Some(at) => all.get(at + 1).copied(),
    }
}

/// Size as `812 B`, `3.4 KB`, `1.2 MB`.
#[must_use]
pub fn size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} KB", value / 1_000.0)
    } else {
        format!("{:.1} MB", value / 1_000_000.0)
    }
}

fn trust_label(trust: InstructionTrust) -> &'static str {
    match trust {
        InstructionTrust::Operator => "operator",
        InstructionTrust::TrustedRepository => "trusted repository",
        InstructionTrust::UntrustedRepository => "untrusted repository",
        InstructionTrust::Unknown => "unknown trust",
    }
}

fn kind_label(kind: InstructionEntryKind) -> &'static str {
    match kind {
        InstructionEntryKind::File => "",
        InstructionEntryKind::Import => "import",
        InstructionEntryKind::Rule => "rule",
        InstructionEntryKind::Nested => "on demand",
        InstructionEntryKind::PathRule => "path rule, on demand",
        InstructionEntryKind::Unknown => "other",
    }
}

fn shown_path(entry: &InstructionEntryDto) -> String {
    one_line(entry.relative_path.as_deref().unwrap_or(&entry.path), 200)
}

/// One row per instruction file: scope, the import tree, path, size, kind
/// and trust flags.
#[must_use]
pub fn instruction_rows(result: &InstructionsResolveResult, glyphs: Glyphs) -> Vec<String> {
    let tree = if glyphs.up == "↑" { "└ " } else { "L " };
    result
        .entries
        .iter()
        .map(|entry| {
            let indent = "  ".repeat(usize::from(entry.depth.min(8)));
            let branch = if entry.kind == InstructionEntryKind::Import {
                format!("{indent}{tree}@")
            } else {
                indent
            };
            let mut flags: Vec<&str> = Vec::new();
            let kind = kind_label(entry.kind);
            if !kind.is_empty() && entry.kind != InstructionEntryKind::Import {
                flags.push(kind);
            }
            if entry.trust == InstructionTrust::UntrustedRepository {
                flags.push("untrusted");
            }
            if entry.truncated {
                flags.push("truncated");
            }
            let flags = if flags.is_empty() {
                String::new()
            } else {
                format!("  [{}]", flags.join(", "))
            };
            format!(
                "{:<8} {branch}{}  {}{flags}",
                entry.scope.as_str(),
                shown_path(entry),
                size(entry.bytes)
            )
        })
        .collect()
}

/// What the selected instruction file is: label, trust, activation, globs
/// and whether Enter opens it.
#[must_use]
pub fn instruction_detail(entry: &InstructionEntryDto) -> Vec<String> {
    let mut lines = vec![
        format!("Label     {}", one_line(&entry.label, 200)),
        format!(
            "Trust     {} · {} injected of {} on disk",
            trust_label(entry.trust),
            size(entry.bytes),
            size(entry.file_bytes)
        ),
    ];
    if let Some(importer) = &entry.importer {
        lines.push(format!("Imported  by {}", one_line(importer, 200)));
    }
    if let Some(activation) = &entry.activation {
        let tool = activation
            .tool_name
            .as_deref()
            .map(|t| format!(" ({})", one_line(t, 40)))
            .unwrap_or_default();
        lines.push(format!(
            "Loaded    after {}{tool}",
            one_line(&activation.trigger, 200)
        ));
    }
    if !entry.globs.is_empty() {
        let globs: Vec<String> = entry.globs.iter().map(|g| one_line(g, 60)).collect();
        lines.push(format!("Paths     {}", globs.join(", ")));
    }
    lines.push(if editable_scope(entry.scope) {
        "Enter opens it in $EDITOR on this machine".to_owned()
    } else {
        "A managed policy file: read-only here".to_owned()
    });
    lines
}

/// The header of the Instructions tab.
#[must_use]
pub fn instruction_header(result: &InstructionsResolveResult) -> String {
    if !result.enabled {
        return "Instruction files are off on this daemon ([instructions] enabled = false)"
            .to_owned();
    }
    let files = result.entries.len();
    let noun = if files == 1 { "file" } else { "files" };
    format!(
        "{files} {noun} in the model's context · {} of {} budget",
        size(result.total_bytes),
        size(result.budget_bytes)
    )
}

fn age(state: &AppState, summary: &MemorySummary) -> String {
    let days = (state.now - summary.modified_at).num_days();
    match days {
        i64::MIN..=0 => "today".to_owned(),
        1 => "1 day".to_owned(),
        d if d < 60 => format!("{d} days"),
        d => format!("{} months", d / 30),
    }
}

/// One row per memory of the filtered list.
#[must_use]
pub fn memory_rows(state: &AppState, entries: &[&MemorySummary]) -> Vec<String> {
    entries
        .iter()
        .map(|e| {
            let taint = if e.origin.tainted_by.is_empty() {
                ' '
            } else {
                '!'
            };
            let deleted = if e.status == MemoryStatus::Deleted {
                "(deleted) "
            } else {
                ""
            };
            format!(
                "{taint}{:<26} {:<9} {:<9} r{:<3} {:<8} {deleted}{}",
                one_line(&e.name, 26),
                e.memory_type.as_str(),
                e.scope.kind.as_str(),
                e.revision,
                age(state, e),
                one_line(&e.description, 200)
            )
        })
        .collect()
}

fn filter_line(ui: &MemoryUi) -> String {
    let scope = ui.scope.map_or("all", MemoryScopeKind::as_str);
    let kind = ui.memory_type.map_or("all", MemoryType::as_str);
    let deleted = if ui.show_deleted { "shown" } else { "hidden" };
    format!("Scope: {scope} · Type: {kind} · Deleted: {deleted}")
}

/// The history rows, newest first.
#[must_use]
pub fn revision_rows(revisions: &[MemoryRevisionInfo]) -> Vec<String> {
    revisions
        .iter()
        .rev()
        .map(|r| {
            let taint = if r.origin.tainted_by.is_empty() {
                String::new()
            } else {
                format!(
                    "  ! after {}",
                    r.origin
                        .tainted_by
                        .iter()
                        .take(3)
                        .map(|t| one_line(t, 30))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            let reason = r
                .reason
                .as_deref()
                .map(|why| format!("  \"{}\"", one_line(why, 80)))
                .unwrap_or_default();
            format!(
                "r{:<3} {:<9} {:<6} {}{taint}{reason}",
                r.revision,
                r.change.as_str(),
                r.origin.actor.as_str(),
                r.recorded_at.format("%Y-%m-%d %H:%M")
            )
        })
        .collect()
}

/// The head of the entry detail: what it is, who wrote it, its links and
/// claims (the body and the history are drawn separately).
#[must_use]
pub fn detail_head(memory: &Memory, current: Option<u32>) -> Vec<String> {
    let s = &memory.summary;
    let revision = match current {
        Some(current) if current != s.revision => {
            format!("revision {} (viewing; current is {current})", s.revision)
        }
        _ => format!("revision {}", s.revision),
    };
    let status = if s.status == MemoryStatus::Deleted {
        " · deleted"
    } else {
        ""
    };
    let mut lines = vec![
        format!(
            "{} · {} · {} scope · {revision}{status}",
            one_line(&s.name, 64),
            s.memory_type.as_str(),
            s.scope.kind.as_str()
        ),
        one_line(&s.description, 300),
    ];
    let session = s
        .origin
        .session_id
        .as_ref()
        .map(|id| format!(" in session {id}"))
        .unwrap_or_default();
    lines.push(format!(
        "Written by {}{session} on {}",
        s.origin.actor.as_str(),
        s.modified_at.format("%Y-%m-%d %H:%M")
    ));
    if !s.origin.tainted_by.is_empty() {
        let tools: Vec<String> = s
            .origin
            .tainted_by
            .iter()
            .take(3)
            .map(|t| one_line(t, 30))
            .collect();
        lines.push(format!(
            "! Written after untrusted output of {}: check it before relying on it",
            tools.join(", ")
        ));
    }
    if !memory.links.is_empty() {
        let links: Vec<String> = memory
            .links
            .iter()
            .take(8)
            .map(|l| format!("{} ({})", one_line(&l.to, 40), l.relation.as_str()))
            .collect();
        lines.push(format!("Links: {}", links.join(", ")));
    }
    if !memory.claims.is_empty() {
        let claims: Vec<String> = memory
            .claims
            .iter()
            .take(6)
            .map(|c| {
                let result = match c.result {
                    Some(MemoryClaimResult::Found) => "found",
                    Some(MemoryClaimResult::Missing) => "missing",
                    Some(MemoryClaimResult::OutsideWorkspace) => "outside the workspace",
                    _ => "unchecked",
                };
                format!("{} {result}", one_line(&c.value, 40))
            })
            .collect();
        lines.push(format!("Claims: {}", claims.join(", ")));
    }
    lines
}

/// The current revision of the entry `ui` shows: the listed one, else the
/// newest of its history, else the loaded entry's.
fn current_revision(cache: &MemoryCache, detail: &MemoryDetailUi) -> Option<u32> {
    cache
        .revisions
        .as_ref()
        .and_then(|r| r.last())
        .map(|r| r.revision)
        .or_else(|| cache.entry(&detail.memory_id).map(|e| e.revision))
        .or_else(|| {
            cache
                .detail
                .as_ref()
                .filter(|d| d.summary.memory_id == detail.memory_id)
                .map(|d| d.summary.revision)
        })
}

fn selected_revision(cache: &MemoryCache, detail: &MemoryDetailUi) -> Option<u32> {
    let revisions = cache.revisions.as_ref()?;
    revisions
        .iter()
        .rev()
        .nth(detail.revision.min(revisions.len().saturating_sub(1)))
        .map(|r| r.revision)
}

/// The entry an action on the Memories tab applies to: the open one, else
/// the selected row.
fn target(ui: &MemoryUi, cache: &MemoryCache) -> Option<(MemorySummary, bool)> {
    if let Some(detail) = &ui.detail {
        let summary = cache.entry(&detail.memory_id).cloned().or_else(|| {
            cache
                .detail
                .as_ref()
                .filter(|d| d.summary.memory_id == detail.memory_id)
                .map(|d| d.summary.clone())
        })?;
        return Some((summary, true));
    }
    ui.selected_entry(cache).map(|e| (e.clone(), false))
}

impl MemoryScreen {
    fn open_detail(ui: &mut UiState, summary: &MemorySummary) -> TuiAction {
        ui.memory.detail = Some(MemoryDetailUi {
            memory_id: summary.memory_id.clone(),
            scroll: 0,
            revision: 0,
        });
        TuiAction::Client(ClientAction::LoadMemory {
            memory_id: summary.memory_id.clone(),
            revision: None,
        })
    }

    #[allow(clippy::too_many_lines)]
    fn memories_update(
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let cache = &ctx.app.memory;
        let len = ui.memory.visible(cache).len();
        match action {
            UiAction::Move(delta) => match ui.memory.detail.as_mut() {
                Some(detail) => {
                    let rows = cache.revisions.as_ref().map_or(0, Vec::len);
                    detail.revision = move_selection(detail.revision, *delta, rows);
                }
                None => ui.memory.selected = move_selection(ui.memory.selected, *delta, len),
            },
            UiAction::Page(delta) => match ui.memory.detail.as_mut() {
                Some(detail) => {
                    let step = isize::try_from(ctx.page.max(1)).unwrap_or(1) * delta;
                    detail.scroll = detail.scroll.saturating_add_signed(step).min(10_000);
                }
                None => {
                    let step = isize::try_from(ctx.page.max(1)).unwrap_or(1) * delta;
                    ui.memory.selected = move_selection(ui.memory.selected, step, len);
                }
            },
            UiAction::First => match ui.memory.detail.as_mut() {
                Some(detail) => {
                    detail.revision = 0;
                    detail.scroll = 0;
                }
                None => ui.memory.selected = 0,
            },
            UiAction::Last => match ui.memory.detail.as_mut() {
                Some(detail) => {
                    detail.revision = cache
                        .revisions
                        .as_ref()
                        .map_or(0, |r| r.len().saturating_sub(1));
                }
                None => ui.memory.selected = len.saturating_sub(1),
            },
            UiAction::Activate => match ui.memory.detail.clone() {
                Some(detail) => {
                    let Some(revision) = selected_revision(cache, &detail) else {
                        return Vec::new();
                    };
                    let current = current_revision(cache, &detail);
                    if let Some(view) = ui.memory.detail.as_mut() {
                        view.scroll = 0;
                    }
                    return vec![TuiAction::Client(ClientAction::LoadMemory {
                        memory_id: detail.memory_id,
                        revision: (Some(revision) != current).then_some(revision),
                    })];
                }
                None => {
                    if let Some(entry) = ui.memory.selected_entry(cache).cloned() {
                        return vec![Self::open_detail(ui, &entry)];
                    }
                }
            },
            UiAction::Cancel => {
                if ui.memory.detail.take().is_none() {
                    return vec![TuiAction::Navigation(NavAction::Back)];
                }
            }
            UiAction::Screen(name) => return Self::memory_command(ui, cache, name),
            _ => {}
        }
        Vec::new()
    }

    fn memory_command(ui: &mut UiState, cache: &MemoryCache, name: &str) -> Vec<TuiAction> {
        match name {
            "scope" => {
                ui.memory.scope = cycle(ui.memory.scope, &SCOPES);
                ui.memory.selected = 0;
                ui.memory.detail = None;
            }
            "type" => {
                ui.memory.memory_type = cycle(ui.memory.memory_type, &TYPES);
                ui.memory.selected = 0;
                ui.memory.detail = None;
            }
            "deleted" => {
                ui.memory.show_deleted = !ui.memory.show_deleted;
                ui.memory.selected = 0;
                ui.memory.detail = None;
            }
            "edit" => {
                let Some((summary, open)) = target(&ui.memory, cache) else {
                    return Vec::new();
                };
                let mut actions = Vec::new();
                if !open {
                    actions.push(Self::open_detail(ui, &summary));
                }
                actions.push(TuiAction::App(AppCommand::EditMemory(summary.memory_id)));
                return actions;
            }
            "delete" => {
                let Some((summary, _)) = target(&ui.memory, cache) else {
                    return Vec::new();
                };
                if summary.status == MemoryStatus::Deleted {
                    return vec![TuiAction::notify(
                        NoticeLevel::Info,
                        "Already deleted: restore a revision from its history (r)",
                    )];
                }
                return vec![TuiAction::confirm(
                    "Delete memory",
                    format!(
                        "Delete {}? It leaves the agent's memory index; its history stays and it \
                         can be restored.",
                        one_line(&summary.name, 64)
                    ),
                    TuiAction::App(AppCommand::DeleteMemory {
                        memory_id: summary.memory_id,
                        expected_revision: summary.revision,
                    }),
                )];
            }
            "restore" => {
                let Some(detail) = ui.memory.detail.clone() else {
                    return vec![TuiAction::notify(
                        NoticeLevel::Info,
                        "Open a memory (Enter) and pick a revision of its history to restore",
                    )];
                };
                let (Some(from), Some(current)) = (
                    selected_revision(cache, &detail),
                    current_revision(cache, &detail),
                ) else {
                    return Vec::new();
                };
                let deleted = cache
                    .entry(&detail.memory_id)
                    .is_some_and(|e| e.status == MemoryStatus::Deleted);
                if from == current && !deleted {
                    return vec![TuiAction::notify(
                        NoticeLevel::Info,
                        "That is the current revision: pick an older one",
                    )];
                }
                let name = cache
                    .entry(&detail.memory_id)
                    .map_or_else(|| "this memory".to_owned(), |e| one_line(&e.name, 64));
                return vec![TuiAction::confirm(
                    "Restore memory",
                    format!(
                        "Make revision {from} of {name} current again? This writes a new \
                         revision; the history is kept."
                    ),
                    TuiAction::App(AppCommand::RestoreMemory {
                        memory_id: detail.memory_id,
                        from_revision: from,
                        expected_revision: current,
                    }),
                )];
            }
            _ => {}
        }
        Vec::new()
    }

    fn instructions_update(
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let entries = ctx
            .app
            .memory
            .instructions
            .as_ref()
            .map_or(&[][..], |r| r.entries.as_slice());
        let len = entries.len();
        match action {
            UiAction::Move(delta) => {
                ui.memory.instruction = move_selection(ui.memory.instruction, *delta, len);
            }
            UiAction::First => ui.memory.instruction = 0,
            UiAction::Last => ui.memory.instruction = len.saturating_sub(1),
            UiAction::Activate => {
                let Some(entry) = entries.get(ui.memory.instruction.min(len.saturating_sub(1)))
                else {
                    return Vec::new();
                };
                if !editable_scope(entry.scope) {
                    return vec![TuiAction::notify(
                        NoticeLevel::Info,
                        "Managed policy files are read-only here",
                    )];
                }
                return vec![TuiAction::Ui(UiAction::OpenFile(entry.path.clone()))];
            }
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        Vec::new()
    }

    fn render_instructions(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        let state = ctx.state;
        let theme = ctx.theme;
        let memory = &state.app.memory;
        if !state.client.caps.memory.instructions {
            let text =
                format!("Listing instruction files is {NOT_AVAILABLE} (instructions.resolve)");
            widgets::empty_state(frame, area, &text, theme);
            return;
        }
        let Some(result) = &memory.instructions else {
            let text = memory
                .instructions_error
                .clone()
                .unwrap_or_else(|| "Resolving the instruction files...".to_owned());
            widgets::empty_state(frame, area, &text, theme);
            return;
        };
        let width = usize::from(area.width);
        let mut lines = vec![text_line(
            &instruction_header(result),
            theme.accent,
            width,
            ctx.glyphs,
        )];
        if area.height < 4 {
            frame.render_widget(Paragraph::new(lines), area);
            return;
        }
        let selected = state
            .ui
            .memory
            .instruction
            .min(result.entries.len().saturating_sub(1));
        let detail = result
            .entries
            .get(selected)
            .map(instruction_detail)
            .unwrap_or_default();
        let diagnostics: Vec<String> = result
            .diagnostics
            .iter()
            .map(|d| {
                format!(
                    "! {}  {}: {}",
                    one_line(&d.code, 30),
                    one_line(&d.path, 120),
                    one_line(&d.message, 200)
                )
            })
            .collect();
        let height = usize::from(area.height);
        let diag_rows = if diagnostics.is_empty() {
            0
        } else {
            (diagnostics.len() + 1).min(height / 4 + 1)
        };
        let detail_rows = (detail.len() + 1).min(height.saturating_sub(diag_rows + 3));
        let list_rows = height.saturating_sub(1 + detail_rows + diag_rows).max(1);
        frame.render_widget(
            Paragraph::new(std::mem::take(&mut lines)),
            Rect { height: 1, ..area },
        );
        let list_area = Rect {
            y: area.y + 1,
            height: u16::try_from(list_rows).unwrap_or(1),
            ..area
        };
        if result.entries.is_empty() {
            widgets::empty_state(
                frame,
                list_area,
                "No instruction files: add a CLAUDE.md or AGENTS.md to the repository",
                theme,
            );
        } else {
            let rows = instruction_rows(result, ctx.glyphs);
            widgets::list(frame, list_area, &rows, selected, theme, ctx.glyphs);
        }
        let mut below: Vec<Line<'static>> = Vec::new();
        if detail_rows > 0 {
            below.push(Line::default());
            for line in detail.into_iter().take(detail_rows - 1) {
                below.push(text_line(&line, theme.dim, width, ctx.glyphs));
            }
        }
        if diag_rows > 0 {
            below.push(text_line(
                &format!("Skipped or cut ({})", diagnostics.len()),
                theme.warn,
                width,
                ctx.glyphs,
            ));
            for line in diagnostics.into_iter().take(diag_rows - 1) {
                below.push(text_line(&line, theme.warn, width, ctx.glyphs));
            }
        }
        let used = 1 + list_rows;
        if height > used {
            let rest = Rect {
                y: area.y + u16::try_from(used).unwrap_or(0),
                height: u16::try_from(height - used).unwrap_or(0),
                ..area
            };
            frame.render_widget(Paragraph::new(below), rest);
        }
    }

    fn render_memories(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        let state = ctx.state;
        let theme = ctx.theme;
        let memory = &state.app.memory;
        let ui = &state.ui.memory;
        if !state.client.caps.memory.list {
            let text = format!("Agentic memory is {NOT_AVAILABLE} (memory.list)");
            widgets::empty_state(frame, area, &text, theme);
            return;
        }
        if let Some(detail) = &ui.detail {
            Self::render_detail(ctx, frame, area, detail);
            return;
        }
        let Some(_) = &memory.entries else {
            let text = memory
                .list_error
                .clone()
                .unwrap_or_else(|| "Loading the memories...".to_owned());
            widgets::empty_state(frame, area, &text, theme);
            return;
        };
        let width = usize::from(area.width);
        let visible = ui.visible(memory);
        let mut filter = filter_line(ui);
        if memory.entries_truncated {
            filter.push_str(" · more exist than are shown");
        }
        frame.render_widget(
            Paragraph::new(vec![text_line(&filter, theme.dim, width, ctx.glyphs)]),
            Rect { height: 1, ..area },
        );
        if area.height < 3 {
            return;
        }
        let list_area = Rect {
            y: area.y + 1,
            height: area.height - 2,
            ..area
        };
        if visible.is_empty() {
            let text = if memory.entries.as_ref().is_some_and(Vec::is_empty) {
                "No memories yet. /remember <text> saves one; the agent saves them with its \
                 memory tool"
            } else {
                "No memory matches the filters (s scope, t type, h deleted)"
            };
            widgets::empty_state(frame, list_area, text, theme);
        } else {
            let rows = memory_rows(state, &visible);
            let selected = ui.selected.min(rows.len().saturating_sub(1));
            widgets::list(frame, list_area, &rows, selected, theme, ctx.glyphs);
        }
        let hint =
            "Enter open · e edit · d delete · s scope · t type · h deleted · Tab instructions";
        frame.render_widget(
            Paragraph::new(vec![text_line(hint, theme.dim, width, ctx.glyphs)]),
            Rect {
                y: area.y + area.height - 1,
                height: 1,
                ..area
            },
        );
    }

    fn render_detail(
        ctx: &RenderContext<'_>,
        frame: &mut Frame<'_>,
        area: Rect,
        detail: &MemoryDetailUi,
    ) {
        let state = ctx.state;
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let memory = &state.app.memory;
        let width = usize::from(area.width);
        let Some(entry) = memory
            .detail
            .as_ref()
            .filter(|d| d.summary.memory_id == detail.memory_id)
        else {
            widgets::empty_state(frame, area, "Loading the memory...", theme);
            return;
        };
        let current = current_revision(memory, detail);
        let height = usize::from(area.height);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for (index, text) in detail_head(entry, current).into_iter().enumerate() {
            let style = match index {
                0 => theme.accent,
                _ if text.starts_with('!') => theme.warn,
                _ => theme.base,
            };
            lines.push(text_line(&text, style, width, glyphs));
        }
        let history = memory
            .revisions
            .as_ref()
            .map(|r| revision_rows(r))
            .unwrap_or_default();
        let history_rows = if history.is_empty() {
            0
        } else {
            (history.len() + 1).min(height / 3 + 1)
        };
        let body_rows = height.saturating_sub(lines.len() + history_rows + 2);
        lines.push(text_line("Body", theme.dim, width, glyphs));
        let body: Vec<String> = entry
            .body
            .lines()
            .flat_map(|line| {
                let clean = rich::clean(line, 4);
                rich::hard_wrap(&clean, theme.base, width.max(1))
                    .into_iter()
                    .map(|spans| spans.into_iter().map(|s| s.content.into_owned()).collect())
                    .collect::<Vec<String>>()
            })
            .collect();
        let start = detail.scroll.min(body.len().saturating_sub(1));
        for line in body.iter().skip(start).take(body_rows) {
            lines.push(Line::from(Span::styled(format!("  {line}"), theme.base)));
        }
        if body.len() > start + body_rows {
            lines.push(text_line(
                &format!(
                    "  ... {} more line(s): PageDown",
                    body.len() - start - body_rows
                ),
                theme.dim,
                width,
                glyphs,
            ));
        }
        frame.render_widget(Paragraph::new(lines), area);
        if history_rows > 0 && height > history_rows + 1 {
            let top = area.y + area.height - u16::try_from(history_rows + 1).unwrap_or(0);
            frame.render_widget(
                Paragraph::new(vec![text_line(
                    "History (Enter view · r restore · e edit · d delete · Esc back)",
                    theme.dim,
                    width,
                    glyphs,
                )]),
                Rect {
                    y: top,
                    height: 1,
                    ..area
                },
            );
            let list = Rect {
                y: top + 1,
                height: u16::try_from(history_rows).unwrap_or(1),
                ..area
            };
            let selected = detail.revision.min(history.len().saturating_sub(1));
            widgets::list(frame, list, &history, selected, theme, glyphs);
        }
    }
}

fn text_line(text: &str, style: Style, width: usize, glyphs: Glyphs) -> Line<'static> {
    Line::from(rich::truncate(
        vec![Span::styled(rich::clean(text, 1), style)],
        width,
        glyphs.ellipsis,
    ))
}

fn tab_spans(state: &AppState, theme: &Theme) -> Vec<Span<'static>> {
    let ui = &state.ui.memory;
    let tab = |label: String, active: bool| {
        Span::styled(
            format!(" {label} "),
            if active { theme.selection } else { theme.dim },
        )
    };
    let files = state
        .app
        .memory
        .instructions
        .as_ref()
        .map(|r| format!(" ({})", r.entries.len()))
        .unwrap_or_default();
    let memories = state
        .app
        .memory
        .entries
        .as_ref()
        .map(|e| {
            let active = e
                .iter()
                .filter(|m| m.status == MemoryStatus::Active)
                .count();
            format!(" ({active})")
        })
        .unwrap_or_default();
    vec![
        tab(
            format!("Instructions{files}"),
            ui.tab == MemoryTab::Instructions,
        ),
        Span::raw(" "),
        tab(format!("Memories{memories}"), ui.tab == MemoryTab::Memories),
        Span::styled("   Tab switches, Esc closes", theme.dim),
    ]
}

impl Screen for MemoryScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::MEMORY,
            "Memory",
            "instruction files and memories of the open session",
        )
        .needs_session()
        .parent(routes::CONVERSATION)
        .unlisted()
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![
            TuiAction::Client(ClientAction::LoadInstructions),
            TuiAction::Client(ClientAction::LoadMemories),
        ]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        match action {
            UiAction::Screen(name) if name == "instructions" => {
                ui.memory.tab = MemoryTab::Instructions;
                return Vec::new();
            }
            UiAction::Screen(name) if name == "memories" => {
                ui.memory.tab = MemoryTab::Memories;
                return Vec::new();
            }
            UiAction::NextTab | UiAction::PrevTab => {
                ui.memory.tab = match ui.memory.tab {
                    MemoryTab::Instructions => MemoryTab::Memories,
                    MemoryTab::Memories => MemoryTab::Instructions,
                };
                return Vec::new();
            }
            _ => {}
        }
        match ui.memory.tab {
            MemoryTab::Instructions => match action {
                UiAction::Screen(name)
                    if matches!(name.as_str(), "edit" | "delete" | "restore") =>
                {
                    // Memory keys on the Instructions tab: Enter edits a file.
                    if name == "edit" {
                        return Self::instructions_update(ui, ctx, &UiAction::Activate);
                    }
                    Vec::new()
                }
                UiAction::Screen(name) if matches!(name.as_str(), "scope" | "type" | "deleted") => {
                    ui.memory.tab = MemoryTab::Memories;
                    Self::memory_command(ui, &ctx.app.memory, name)
                }
                _ => Self::instructions_update(ui, ctx, action),
            },
            MemoryTab::Memories => Self::memories_update(ui, ctx, action),
        }
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let width = usize::from(area.width);
        let tabs = Line::from(rich::truncate(
            tab_spans(ctx.state, ctx.theme),
            width,
            ctx.glyphs.ellipsis,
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
        match ctx.state.ui.memory.tab {
            MemoryTab::Instructions => Self::render_instructions(ctx, frame, body),
            MemoryTab::Memories => Self::render_memories(ctx, frame, body),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_short() {
        assert_eq!(size(812), "812 B");
        assert_eq!(size(3_400), "3.4 KB");
        assert_eq!(size(1_200_000), "1.2 MB");
    }

    #[test]
    fn filters_cycle_through_every_value_and_back_to_all() {
        let mut scope = None;
        let mut seen = Vec::new();
        for _ in 0..=SCOPES.len() {
            scope = cycle(scope, &SCOPES);
            seen.push(scope);
        }
        assert_eq!(seen.first(), Some(&Some(MemoryScopeKind::User)));
        assert_eq!(seen.last(), Some(&None));
    }
}
