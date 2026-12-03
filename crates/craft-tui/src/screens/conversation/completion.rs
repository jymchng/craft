//! The completion popup of the composer: what it offers and how it is drawn.
//!
//! Two kinds of completion exist, both derived from the composer text and the
//! cursor (there is no separate "completion mode" to get stuck in):
//!
//! * `/` at the start of a single-line input completes **commands** from the
//!   command registry, with their description, and after the command name
//!   its **arguments** from the command's completer. Commands that cannot run
//!   stay listed, dimmed, with the reason.
//! * `@` in front of the word under the cursor completes **paths** of the
//!   session's workspace, listed by the daemon (`workspace.list_files`,
//!   through the workspace's executor, so it works when the TUI runs on
//!   another machine). The directory part of what is typed is the listing
//!   prefix (`@src/ma` lists `src/`); the rest is matched fuzzily over the
//!   path, file names first. The dispatcher debounces the request and
//!   follows further pages while too few candidates match. A server without
//!   the method (or a workspace that cannot be listed) falls back to the
//!   paths that already appeared in the session's file reads and file
//!   changes; the popup says which source it shows.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::client::ClientRequest;
use crate::commands::{CommandRegistry, fuzzy_score};
use crate::components::rich;
use crate::screens::RenderContext;
use crate::state::AppState;
use crate::state::controls::{FileListing, MAX_FILE_PAGES, listing_prefix};
use craft_protocol::dto::ItemKind;
use craft_protocol::methods::{FileListingSource, WorkspaceEntryKind};

/// Rows the popup shows at most.
pub const MAX_ROWS: usize = 8;
/// Candidates computed at most.
pub const MAX_CANDIDATES: usize = 50;
/// The note shown with path completion.
pub const REFERENCE_HINT: &str =
    "paths seen in this session only (the protocol cannot list workspace files yet)";

/// What is being completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    /// A command name.
    Command,
    /// An argument of a command.
    Argument,
    /// A path reference (`@path`).
    Reference,
}

/// One row of the popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// What is shown in the first column.
    pub label: String,
    /// What is shown in the second column.
    pub detail: String,
    /// The text that replaces the completed part of the input.
    pub insert: String,
    /// The candidate cannot be used right now (`detail` says why).
    pub disabled: bool,
    /// A command that needs arguments: accepting it does not run it.
    pub needs_arguments: bool,
}

/// The state of the popup for the current composer content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// What is being completed.
    pub kind: CompletionKind,
    /// The candidates, best first.
    pub items: Vec<Candidate>,
    /// A note under the candidates.
    pub hint: Option<String>,
    /// For references: the column where the completed word starts.
    pub from: usize,
}

fn commands(state: &AppState, registry: &CommandRegistry, typed: &str) -> Vec<Candidate> {
    let typed = typed.to_ascii_lowercase();
    let mut prefix = Vec::new();
    let mut fuzzy: Vec<(i32, Candidate)> = Vec::new();
    for command in registry.commands() {
        let Some(name) = &command.slash else {
            continue;
        };
        let unavailable = command.availability(state).err();
        let mut label = format!("/{name}");
        if !command.arguments.is_empty() {
            label.push(' ');
            label.push_str(&command.arguments);
        }
        let description = if command.description.is_empty() {
            command.title.clone()
        } else {
            command.description.clone()
        };
        let needs_arguments = command.arguments.starts_with('<');
        let candidate = Candidate {
            label,
            detail: match &unavailable {
                Some(reason) => format!("unavailable: {reason}"),
                None => description,
            },
            insert: if command.arguments.is_empty() {
                format!("/{name}")
            } else {
                format!("/{name} ")
            },
            disabled: unavailable.is_some(),
            needs_arguments,
        };
        if name.starts_with(&typed) {
            prefix.push(candidate);
        } else if let Some(score) = fuzzy_score(&typed, name) {
            fuzzy.push((score, candidate));
        }
    }
    // Installed skills follow the commands (`/<skill-name> [arguments]`).
    let (skill_prefix, skill_fuzzy) =
        crate::screens::skills::slash_candidates(state, registry, &typed);
    prefix.extend(skill_prefix);
    fuzzy.extend(skill_fuzzy);
    fuzzy.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(&b.1.label)));
    prefix.extend(fuzzy.into_iter().map(|(_, candidate)| candidate));
    prefix.truncate(MAX_CANDIDATES);
    prefix
}

/// Paths that appeared in the open session, most recent first, without
/// duplicates.
#[must_use]
pub fn seen_paths(state: &AppState) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let Some(view) = state.view() else {
        return paths;
    };
    for item in view.items.iter().rev() {
        if !matches!(item.item.kind, ItemKind::FileRead | ItemKind::FileChange) {
            continue;
        }
        for field in ["path", "old_path"] {
            if let Some(path) = item.item.payload.get(field).and_then(|p| p.as_str())
                && !path.is_empty()
                && !paths.iter().any(|known| known == path)
            {
                paths.push(path.to_owned());
            }
        }
        if paths.len() >= 500 {
            break;
        }
    }
    paths
}

/// What a listing source means, for the popup's note.
#[must_use]
pub const fn source_label(source: Option<FileListingSource>) -> &'static str {
    match source {
        Some(FileListingSource::Git) => "workspace files (.gitignore applies)",
        _ => "workspace files",
    }
}

/// Score of `query` against a listed path: the best of the whole path
/// (below the listed directory) and the file name, which counts more.
fn path_score(query: &str, rest: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let name = rest
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(rest);
    let whole = fuzzy_score(query, rest);
    let base = fuzzy_score(query, name).map(|score| score + 12);
    whole.max(base)
}

fn listed_candidates(listing: &FileListing, query: &str) -> Vec<Candidate> {
    let prefix = listing.prefix.as_str();
    let name = &query[prefix.len().min(query.len())..];
    let mut scored: Vec<(i32, &str, bool)> = listing
        .entries
        .iter()
        .filter(|entry| entry.path.len() > prefix.len())
        .filter_map(|entry| {
            let rest = entry.path.get(prefix.len()..)?;
            let directory = entry.kind == WorkspaceEntryKind::Directory;
            path_score(name, rest).map(|score| (score, entry.path.as_str(), directory))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.len().cmp(&b.1.len()))
            .then_with(|| a.1.cmp(b.1))
    });
    scored
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, path, directory)| {
            // A directory keeps the completion open for its contents.
            let (label, insert) = if directory {
                (format!("{path}/"), format!("@{path}/"))
            } else {
                (path.to_owned(), format!("@{path} "))
            };
            Candidate {
                label,
                detail: if directory {
                    "directory".to_owned()
                } else {
                    String::new()
                },
                insert,
                disabled: false,
                needs_arguments: false,
            }
        })
        .collect()
}

/// Candidates and note from the daemon's workspace listing; `None` when the
/// server cannot list the workspace (the caller falls back to seen paths).
fn workspace_references(state: &AppState, query: &str) -> Option<(Vec<Candidate>, String)> {
    let controls = &state.app.controls;
    if !state.client.caps.controls.list_files || controls.listing_error.is_some() {
        return None;
    }
    let prefix = listing_prefix(query);
    let Some(listing) = controls.listing(prefix) else {
        return Some((Vec::new(), "loading workspace files...".to_owned()));
    };
    let items = listed_candidates(listing, query);
    let mut hint = source_label(listing.source).to_owned();
    let loading = state
        .client
        .is_pending(|r| matches!(r, ClientRequest::ListFiles { prefix: p, .. } if p == prefix));
    if loading {
        hint.push_str(" · loading more...");
    } else if listing.truncated
        || (listing.next_cursor.is_some() && listing.pages >= MAX_FILE_PAGES)
    {
        hint.push_str(" · more exist: type a directory to narrow");
    }
    Some((items, hint))
}

fn references(state: &AppState, query: &str) -> Vec<Candidate> {
    let mut scored: Vec<(i32, usize, String)> = seen_paths(state)
        .into_iter()
        .enumerate()
        .filter_map(|(recency, path)| fuzzy_score(query, &path).map(|score| (score, recency, path)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, _, path)| Candidate {
            insert: format!("@{path} "),
            label: path,
            detail: String::new(),
            disabled: false,
            needs_arguments: false,
        })
        .collect()
}

/// The completion for the current composer content, or `None` when nothing
/// is being completed (or the user closed the popup for this text).
#[must_use]
pub fn completion(state: &AppState, registry: &CommandRegistry) -> Option<Completion> {
    let conversation = &state.ui.conversation;
    if conversation.search.is_some() {
        return None;
    }
    let editor = &conversation.composer;
    // A prompt recalled from the history opens no menu until it is edited:
    // Up and Down keep walking the history past `/commands` and `@paths`.
    if editor.recalled_unedited() {
        return None;
    }
    let text = editor.text();
    if conversation.completion.dismissed.as_deref() == Some(text.as_str()) {
        return None;
    }
    if editor.lines().len() == 1 && text.starts_with('/') {
        let body = &text[1..];
        return Some(match body.split_once(char::is_whitespace) {
            None => Completion {
                kind: CompletionKind::Command,
                items: commands(state, registry, body),
                hint: None,
                from: 0,
            },
            Some(_) => {
                let items: Vec<Candidate> = registry
                    .complete(state, &text)
                    .into_iter()
                    .take(MAX_CANDIDATES)
                    .map(|line| Candidate {
                        label: line.clone(),
                        detail: String::new(),
                        insert: line,
                        disabled: false,
                        needs_arguments: false,
                    })
                    .collect();
                if items.is_empty() || items.iter().any(|c| c.insert == text) {
                    return None;
                }
                Completion {
                    kind: CompletionKind::Argument,
                    items,
                    hint: None,
                    from: 0,
                }
            }
        })
        .filter(|completion| !completion.items.is_empty());
    }
    let (from, token) = editor.token_before_cursor();
    let query = token.strip_prefix('@')?;
    let (items, hint) = workspace_references(state, query)
        .unwrap_or_else(|| (references(state, query), REFERENCE_HINT.to_owned()));
    Some(Completion {
        kind: CompletionKind::Reference,
        items,
        hint: Some(hint),
        from,
    })
}

/// Rows the popup needs (candidates, "more" row, hint).
#[must_use]
pub fn rows(completion: &Completion) -> usize {
    let shown = completion.items.len().min(MAX_ROWS);
    let more = usize::from(completion.items.len() > shown);
    let empty = usize::from(completion.items.is_empty());
    shown + more + empty + usize::from(completion.hint.is_some())
}

/// Draws the popup at the bottom of `area` (directly above the composer). It
/// appears and disappears in a single frame.
pub fn render(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect, completion: &Completion) {
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let visible = rows(completion).min(usize::from(area.height));
    if visible == 0 || area.width < 8 {
        return;
    }
    let width = usize::from(area.width);
    let selected = ctx
        .state
        .ui
        .conversation
        .completion
        .selected
        .min(completion.items.len().saturating_sub(1));
    let list_rows = completion.items.len().min(MAX_ROWS);
    let start = if selected >= list_rows {
        selected + 1 - list_rows
    } else {
        0
    };
    let label_width = completion
        .items
        .iter()
        .map(|c| rich::width(&c.label))
        .max()
        .unwrap_or(0)
        .min(width / 2)
        .max(4);
    // Below 80 columns only the selected row shows its description.
    let two_columns = width >= 80;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, candidate) in completion
        .items
        .iter()
        .enumerate()
        .skip(start)
        .take(list_rows)
    {
        let is_selected = index == selected;
        let pointer = if is_selected { glyphs.pointer } else { " " };
        let style = if candidate.disabled {
            theme.dim
        } else if is_selected {
            theme.selection
        } else {
            theme.base
        };
        let mut spans = vec![Span::styled(format!("{pointer} "), style)];
        let mut label = rich::truncate(
            vec![Span::styled(candidate.label.clone(), style)],
            label_width,
            glyphs.ellipsis,
        );
        if !candidate.detail.is_empty() && (two_columns || is_selected) {
            rich::pad(&mut label, label_width, style);
            spans.extend(label);
            spans.push(Span::styled(format!("  {}", candidate.detail), theme.dim));
        } else {
            spans.extend(label);
        }
        lines.push(Line::from(rich::truncate(spans, width, glyphs.ellipsis)));
    }
    if completion.items.is_empty() {
        lines.push(Line::styled("  no match", theme.dim));
    }
    let below = completion.items.len().saturating_sub(start + list_rows);
    if completion.items.len() > list_rows {
        lines.push(Line::styled(
            format!("  {} {below} more", glyphs.down),
            theme.dim,
        ));
    }
    if let Some(hint) = &completion.hint {
        lines.push(Line::from(rich::truncate(
            vec![Span::styled(format!("  {hint}"), theme.dim)],
            width,
            glyphs.ellipsis,
        )));
    }
    lines.truncate(visible);
    let height = u16::try_from(lines.len())
        .unwrap_or(area.height)
        .min(area.height);
    let target = Rect {
        y: area.y + area.height - height,
        height,
        ..area
    };
    frame.render_widget(Clear, target);
    frame.render_widget(Paragraph::new(lines).style(theme.base), target);
}
