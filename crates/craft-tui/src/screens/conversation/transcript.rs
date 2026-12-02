//! From the session projection to the cached transcript.
//!
//! [`ensure`] brings the [`Transcript`] of the render cache up to date with a
//! [`SessionView`] and returns it. It is cheap when nothing changed (two
//! signatures are compared) and otherwise proportional to what changed: the
//! entries of the conversation are enumerated ([`Entry`]) with a signature
//! each, and only entries whose signature differs from the cached block are
//! rendered again.
//!
//! Entries are not items one to one:
//!
//! * a tool call and its result are one entry (matched by `tool_call_id`), as
//!   are a delegation and the child agent's answer (`delegation_id`);
//! * consecutive file reads and searches fold into one entry;
//! * the end of a turn adds an entry with its duration, usage or failure;
//! * `instructions.loaded` and `memory.*` events add a dim line
//!   (`Loaded docs/CLAUDE.md`, `Saved memory: deploy (project)`) after the
//!   item they followed.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use craft_protocol::dto::{ItemKind, ItemPayload, TranscriptEntry, Turn};
use craft_protocol::ids::TurnId;
use ratatui::text::Line;

use super::blocks::{BlockContext, Rendered};
use crate::components::transcript::{Block, Pulse, RenderCache, Transcript};
use crate::state::controls::{compaction_marker, strip_markers};
use crate::state::memory::TranscriptNote;
use crate::state::{ConversationUi, ItemView, LogKey, SessionView, UiPrefs};
use crate::themes::{Glyphs, Theme};

/// Everything the transcript layout depends on besides the session.
#[derive(Debug, Clone, Copy)]
pub struct LayoutParams<'a> {
    /// Width of the transcript area.
    pub width: u16,
    /// Theme.
    pub theme: &'a Theme,
    /// Glyphs.
    pub glyphs: Glyphs,
    /// The terminal shows colour.
    pub color: bool,
    /// Presentation preferences.
    pub prefs: UiPrefs,
    /// Expansion and detail state.
    pub conversation: &'a ConversationUi,
    /// The animation clock (stamps completions and arriving text).
    pub clock: Duration,
    /// Events arrive live. While history is replayed nothing is stamped, so
    /// old transitions do not flash.
    pub live: bool,
}

/// One entry of the conversation, borrowed from the view.
#[derive(Debug)]
pub enum Entry<'v> {
    /// "Older history is not loaded".
    HistoryNote,
    /// An older transcript entry.
    History(&'v TranscriptEntry),
    /// A single item.
    Item(&'v ItemView),
    /// A tool call and its result.
    Tool(&'v ItemView, Option<&'v ItemView>),
    /// A delegation and the child's answer.
    Delegation(&'v ItemView, Option<&'v ItemView>),
    /// Reads and searches folded together.
    Lookups(Vec<&'v ItemView>),
    /// The end of a turn.
    TurnEnd(&'v Turn),
    /// A memory or instruction line.
    Note(&'v TranscriptNote),
}

fn text_field<'v>(item: &'v ItemView, field: &str) -> Option<&'v str> {
    item.item
        .payload
        .get(field)
        .and_then(|value| value.as_str())
}

fn is_lookup(kind: &ItemKind) -> bool {
    matches!(kind, ItemKind::FileRead | ItemKind::SearchResult)
}

/// Enumerates the entries of `view` in display order, each with its id.
#[must_use]
pub fn entries(view: &SessionView) -> Vec<(String, Entry<'_>)> {
    let mut out: Vec<(String, Entry<'_>)> = Vec::with_capacity(view.items.len() + 8);
    if view.history_truncated {
        out.push(("note:history".to_owned(), Entry::HistoryNote));
    }
    for entry in &view.history {
        out.push((format!("history:{}", entry.id), Entry::History(entry)));
    }
    // Pair results with their calls.
    let mut results: HashMap<&str, usize> = HashMap::new();
    let mut answers: HashMap<&str, usize> = HashMap::new();
    for (index, item) in view.items.iter().enumerate() {
        match item.item.kind {
            ItemKind::ToolResult => {
                if let Some(id) = text_field(item, "tool_call_id") {
                    results.insert(id, index);
                }
            }
            ItemKind::AgentResult => {
                if let Some(id) = text_field(item, "delegation_id") {
                    answers.insert(id, index);
                }
            }
            _ => {}
        }
    }
    let mut consumed: HashSet<usize> = HashSet::new();
    for item in &view.items {
        match item.item.kind {
            ItemKind::ToolCall => {
                if let Some(index) = text_field(item, "tool_call_id").and_then(|id| results.get(id))
                {
                    consumed.insert(*index);
                }
            }
            ItemKind::AgentDelegation => {
                if let Some(index) =
                    text_field(item, "delegation_id").and_then(|id| answers.get(id))
                {
                    consumed.insert(*index);
                }
            }
            _ => {}
        }
    }
    let turns: HashMap<&TurnId, &Turn> = view.turns.iter().map(|turn| (&turn.id, turn)).collect();
    let mut current_turn: Option<&TurnId> = None;
    let mut lookups: Vec<&ItemView> = Vec::new();
    // Notes in item order: each goes before the first item after the one it
    // followed.
    let mut notes: Vec<&TranscriptNote> = view.notes.iter().collect();
    notes.sort_by_key(|note| (note.after_item, note.sequence));
    let mut notes = notes.into_iter().peekable();
    for (index, item) in view.items.iter().enumerate() {
        if item.item.turn_id.as_ref() != current_turn {
            flush(&mut out, &mut lookups);
            place_notes(&mut out, &mut lookups, &mut notes, Some(item.item.sequence));
            close_turn(&mut out, &turns, current_turn);
            current_turn = item.item.turn_id.as_ref();
        }
        place_notes(&mut out, &mut lookups, &mut notes, Some(item.item.sequence));
        if is_lookup(&item.item.kind) {
            lookups.push(item);
            continue;
        }
        if consumed.contains(&index) {
            // Shown with its call; it does not break a run of lookups either.
            continue;
        }
        flush(&mut out, &mut lookups);
        let id = item.item.id.to_string();
        let entry = match item.item.kind {
            ItemKind::ToolCall => {
                let result = text_field(item, "tool_call_id")
                    .and_then(|id| results.get(id))
                    .and_then(|index| view.items.get(*index));
                Entry::Tool(item, result)
            }
            ItemKind::AgentDelegation => {
                let answer = text_field(item, "delegation_id")
                    .and_then(|id| answers.get(id))
                    .and_then(|index| view.items.get(*index));
                Entry::Delegation(item, answer)
            }
            _ => Entry::Item(item),
        };
        out.push((id, entry));
    }
    flush(&mut out, &mut lookups);
    place_notes(&mut out, &mut lookups, &mut notes, None);
    close_turn(&mut out, &turns, current_turn);
    out
}

/// Emits the notes that come before the item with sequence `before`
/// (`None`: every remaining note).
fn place_notes<'v>(
    out: &mut Vec<(String, Entry<'v>)>,
    lookups: &mut Vec<&'v ItemView>,
    notes: &mut std::iter::Peekable<std::vec::IntoIter<&'v TranscriptNote>>,
    before: Option<u64>,
) {
    let due = |note: &&TranscriptNote| match (note.after_item, before) {
        (Some(after), Some(next)) => after < next,
        _ => true,
    };
    if notes.peek().is_some_and(due) {
        flush(out, lookups);
    }
    while let Some(note) = notes.next_if(due) {
        out.push((format!("note:{}", note.sequence), Entry::Note(note)));
    }
}

fn close_turn<'v>(
    out: &mut Vec<(String, Entry<'v>)>,
    turns: &HashMap<&TurnId, &'v Turn>,
    turn: Option<&TurnId>,
) {
    if let Some(turn) = turn
        .and_then(|id| turns.get(id))
        .filter(|turn| turn.status.is_terminal())
    {
        out.push((format!("turn:{}", turn.id), Entry::TurnEnd(turn)));
    }
}

fn flush<'v>(out: &mut Vec<(String, Entry<'v>)>, lookups: &mut Vec<&'v ItemView>) {
    if let Some(first) = lookups.first() {
        out.push((
            format!("lookups:{}", first.item.id),
            Entry::Lookups(std::mem::take(lookups)),
        ));
    }
}

fn hasher() -> std::collections::hash_map::DefaultHasher {
    std::collections::hash_map::DefaultHasher::new()
}

/// Signature of an entry: everything its rendering depends on that can
/// change while the layout parameters stay the same.
fn signature(view: &SessionView, entry: &Entry<'_>, expanded: bool, extra: u64) -> u64 {
    let mut h = hasher();
    expanded.hash(&mut h);
    extra.hash(&mut h);
    let item = |h: &mut std::collections::hash_map::DefaultHasher, item: &ItemView| {
        item.revision().hash(h);
        item.item.id.as_str().hash(h);
    };
    match entry {
        Entry::HistoryNote => 0u8.hash(&mut h),
        Entry::History(entry) => {
            1u8.hash(&mut h);
            entry.sequence.hash(&mut h);
        }
        Entry::Item(view_item) => {
            2u8.hash(&mut h);
            item(&mut h, view_item);
            // Compaction lines change with the compaction events.
            if view_item.item.kind == ItemKind::StatusUpdate {
                view.compactions.len().hash(&mut h);
            }
            // Approval items change with the pending approvals.
            if matches!(
                view_item.item.kind,
                ItemKind::ApprovalRequest | ItemKind::CommandExecution
            ) {
                view.pending_approvals.len().hash(&mut h);
                for approval in &view.pending_approvals {
                    approval.id.as_str().hash(&mut h);
                }
                if let Some(process) = text_field(view_item, "process_id")
                    && let Some(log) = view.log(&LogKey::Process(process.to_owned()))
                {
                    log.next_offset.hash(&mut h);
                }
            }
        }
        Entry::Tool(call, result) => {
            3u8.hash(&mut h);
            item(&mut h, call);
            if let Some(result) = result {
                item(&mut h, result);
            } else {
                for approval in &view.pending_approvals {
                    approval.id.as_str().hash(&mut h);
                }
                if let Some(execution) = text_field(call, "tool_execution_id")
                    && let Some(log) = view.log(&LogKey::Tool(execution.to_owned()))
                {
                    log.next_offset.hash(&mut h);
                }
            }
        }
        Entry::Delegation(call, answer) => {
            4u8.hash(&mut h);
            item(&mut h, call);
            if let Some(answer) = answer {
                item(&mut h, answer);
            }
            if let Some(id) = text_field(call, "delegation_id")
                && let Some(agent) = view.agents.iter().rev().find(|a| a.id.as_str() == id)
            {
                agent.status.as_str().hash(&mut h);
                agent
                    .child_session_id
                    .as_ref()
                    .map(ToString::to_string)
                    .hash(&mut h);
            }
        }
        Entry::Lookups(items) => {
            5u8.hash(&mut h);
            for view_item in items {
                item(&mut h, view_item);
            }
        }
        Entry::Note(note) => {
            7u8.hash(&mut h);
            note.sequence.hash(&mut h);
            note.text.hash(&mut h);
        }
        Entry::TurnEnd(turn) => {
            6u8.hash(&mut h);
            turn.status.as_str().hash(&mut h);
            turn.completed_at.hash(&mut h);
            turn.token_usage
                .as_ref()
                .map(|u| (u.input_tokens, u.output_tokens))
                .hash(&mut h);
        }
    }
    h.finish()
}

fn render_entry(
    context: &BlockContext<'_>,
    entry: Entry<'_>,
    expanded: bool,
    stale: Option<&Block>,
) -> Rendered {
    match entry {
        Entry::HistoryNote => context.history_note(),
        Entry::History(entry) => context.history(entry),
        Entry::Tool(call, result) => context.tool(call, result, expanded),
        Entry::Delegation(call, answer) => context.delegation(call, answer, expanded),
        Entry::Lookups(items) => context.lookups(&items, expanded),
        Entry::TurnEnd(turn) => context.turn_end(turn),
        Entry::Note(note) => context.system("", &note.text),
        Entry::Item(item) => match item.item.kind {
            ItemKind::UserMessage => {
                let author = match item.item.typed_payload() {
                    Ok(ItemPayload::UserMessage(p)) => p
                        .author_id
                        .filter(|author| author != &context.view.session.owner_id)
                        .map(|author| author.to_string()),
                    _ => None,
                };
                context.user(item.text().unwrap_or_default(), author.as_deref())
            }
            ItemKind::AssistantMessage => {
                let stream = stale.and_then(|block| block.meta.stream.clone());
                context.assistant(item, stream)
            }
            ItemKind::ReasoningSummary => match item.item.typed_payload() {
                Ok(ItemPayload::ReasoningSummary(p)) => context.reasoning(&p.summary, expanded),
                _ => context.other(item),
            },
            ItemKind::ToolResult => context.orphan_result(item, expanded),
            ItemKind::AgentResult => context.orphan_agent_result(item, expanded),
            ItemKind::CommandExecution => context.command(item, expanded),
            ItemKind::FileChange => context.file_change(item, expanded),
            ItemKind::ApprovalRequest => context.approval_request(item),
            ItemKind::ApprovalResponse => context.approval_response(item),
            ItemKind::Error => match item.item.typed_payload() {
                Ok(ItemPayload::Error(p)) => {
                    // The kind as the server wrote it, so a kind this
                    // version does not know is still named.
                    let kind = item
                        .item
                        .payload
                        .get("kind")
                        .and_then(|kind| kind.as_str())
                        .unwrap_or("unknown")
                        .replace('_', " ");
                    context.error(&kind, &p.message, false)
                }
                _ => context.other(item),
            },
            ItemKind::StatusUpdate => match item.item.typed_payload() {
                Ok(ItemPayload::StatusUpdate(p)) => match compaction_marker(&p.message) {
                    Some(marker) => context.compaction(item, &marker),
                    None => context.system(
                        p.phase.as_deref().unwrap_or_default(),
                        &strip_markers(&p.message),
                    ),
                },
                _ => context.other(item),
            },
            _ => context.other(item),
        },
    }
}

/// Brings the cached transcript up to date and returns it.
pub fn ensure<'c>(
    cache: &'c RenderCache,
    view: &SessionView,
    params: &LayoutParams<'_>,
) -> MutexGuard<'c, Transcript> {
    let prefs = params.prefs;
    let conversation = params.conversation;
    let mut layout = hasher();
    view.session.id.as_str().hash(&mut layout);
    params.width.hash(&mut layout);
    params.theme.id.hash(&mut layout);
    format!("{:?}", params.theme.user_band).hash(&mut layout);
    params.glyphs.rule.hash(&mut layout);
    params.color.hash(&mut layout);
    (prefs.markdown, prefs.highlighting, prefs.expand_tools).hash(&mut layout);
    (prefs.preview_lines, prefs.measure).hash(&mut layout);
    prefs.expand_key.hash(&mut layout);
    conversation.detailed.hash(&mut layout);
    let layout = layout.finish();

    let highlighter = cache.highlighter();
    let mut transcript = cache.transcript();
    if transcript.layout != layout {
        transcript.clear();
        transcript.layout = layout;
        transcript.revision = u64::MAX;
    }
    let epoch = if transcript.wants_highlight() {
        highlighter.epoch()
    } else {
        0
    };
    let mut revision = hasher();
    (view.revision(), conversation.view_revision, epoch).hash(&mut revision);
    let revision = revision.finish();
    if transcript.revision == revision {
        return transcript;
    }

    let context = BlockContext {
        view,
        width: usize::from(params.width),
        measure: usize::from(prefs.measure),
        theme: params.theme,
        glyphs: params.glyphs,
        color: params.color,
        markdown: prefs.markdown,
        highlighter: prefs.highlighting.then_some(highlighter),
        preview: usize::from(prefs.preview_lines),
        detailed: conversation.detailed,
        expand_key: prefs.expand_key,
    };
    let waiting: HashSet<String> = transcript
        .blocks()
        .iter()
        .filter(|block| block.meta.wants_highlight)
        .map(|block| block.id.clone())
        .collect();
    let clock = params.clock;
    let live = params.live;
    let list = entries(view).into_iter().map(|(id, entry)| {
        let toggled = conversation.expanded.contains(&id);
        let expanded = conversation.detailed || (prefs.expand_tools ^ toggled);
        let extra = if waiting.contains(&id) { epoch } else { 0 };
        let signature = signature(view, &entry, expanded, extra);
        (id, signature, (entry, expanded))
    });
    transcript.rebuild(list, |_, (entry, expanded), stale| {
        let Rendered { mut lines, meta } = render_entry(&context, entry, expanded, stale);
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        // The end of work is stamped on the animation clock so that it can
        // be emphasised for a moment; so is arriving text, for the caret.
        let before = stale.and_then(|block| block.meta.pulse);
        let ended = matches!(meta.pulse, Some(Pulse::Settled | Pulse::Failed));
        let was_active = matches!(
            before,
            Some(Pulse::Pending | Pulse::Running | Pulse::Waiting)
        );
        let changed_at = if meta.streaming || (ended && was_active && live) {
            Some(clock)
        } else if ended {
            stale.and_then(|block| block.changed_at)
        } else {
            None
        };
        Block {
            id: String::new(),
            signature: 0,
            lines: Arc::new(lines),
            meta,
            changed_at,
        }
    });
    transcript.revision = revision;
    // The epoch may only matter now that blocks were rendered: recompute so
    // that the next call compares like with like.
    if transcript.wants_highlight() && epoch == 0 {
        let mut again = hasher();
        (
            view.revision(),
            conversation.view_revision,
            highlighter.epoch(),
        )
            .hash(&mut again);
        transcript.revision = again.finish();
    }
    transcript
}
