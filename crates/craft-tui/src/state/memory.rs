//! State of the memory surfaces: `/memory` (instruction files and agentic
//! memory), `/remember` and the memory and instruction lines of the
//! transcript (WP12 T6, `docs/architecture/memory.md`).
//!
//! Two halves with different owners, like the rest of the state:
//!
//! * [`MemoryCache`] is application state: answers of
//!   `instructions.resolve`, `memory.list`, `memory.get`,
//!   `memory.revisions` and `memory.changes`, written only by the response
//!   reducer and tied to the session they were asked through. Every session
//!   is equivalent: the session only names the context (its user, project and
//!   workspace scopes), never a narrower view.
//! * [`MemoryUi`] and [`RememberUi`] are presentation state: the tab, the
//!   selections, the filters, the open entry and the `/remember` form.
//!
//! The list is kept live through the durable change feed (`memory.changes`):
//! the cursor starts at the newest `change_seq` the list showed, changes are
//! applied idempotently by `(memory_id, revision)`, and a cursor the server
//! no longer serves (`cursor_expired`, `cursor_invalid`) re-lists and
//! continues from the `resync_from` it names. Nothing is guessed: what the
//! feed cannot describe (a new entry, a changed description) is re-listed.
//!
//! Memory text (names, descriptions, bodies) is model-written and untrusted;
//! render code cleans it of control characters, and event lines never carry
//! a body.

use chrono::{DateTime, Utc};
use craft_protocol::dto::{
    Memory, MemoryChange, MemoryChangeKind, MemoryRevisionInfo, MemoryScopeKind, MemoryStatus,
    MemorySummary, MemoryType,
};
use craft_protocol::events::EventEnvelope;
use craft_protocol::events::event_types as et;
use craft_protocol::ids::{MemoryId, SessionId};
use craft_protocol::methods::{InstructionScope, InstructionsResolveResult, Method};
use serde_json::Value;

/// Entries kept from `memory.list` (the service caps a scope at 2,000).
pub const MAX_MEMORIES: usize = 4_000;
/// Entries asked for per `memory.list` page.
pub const MEMORY_PAGE: u32 = 200;
/// Pages of `memory.list` followed at most.
pub const MAX_MEMORY_PAGES: usize = 20;
/// Changes asked for per `memory.changes` call.
pub const CHANGES_PAGE: u32 = 200;
/// Seconds between `memory.changes` polls while `/memory` is open (writes of
/// other sessions and clients carry no event in this session's stream).
pub const MEMORY_POLL_SECS: i64 = 3;
/// Memory and instruction lines kept per session view.
pub const MAX_NOTES: usize = 128;
/// Characters of a name or path shown in an event line.
pub const MAX_NOTE_FIELD: usize = 120;
/// Characters of the `/remember` text (the body cap is 16 KiB).
pub const MAX_REMEMBER_CHARS: usize = 4_000;
/// Characters of a description (the service's cap).
pub const MAX_DESCRIPTION_CHARS: usize = 200;
/// Characters of a memory name (the service's cap).
pub const MAX_NAME_CHARS: usize = 64;

/// Event type of an instruction file activated on demand (an extension
/// event of the runtime, `docs/api/events.md`).
pub const INSTRUCTIONS_LOADED: &str = "instructions.loaded";

/// Memory and instruction methods the server lists in
/// `ServerCapabilities::methods`. A surface is offered only when its method
/// is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct MemoryCaps {
    /// `instructions.resolve`.
    pub instructions: bool,
    /// `memory.list`.
    pub list: bool,
    /// `memory.get`.
    pub get: bool,
    /// `memory.save`.
    pub save: bool,
    /// `memory.update`.
    pub update: bool,
    /// `memory.delete`.
    pub delete: bool,
    /// `memory.restore`.
    pub restore: bool,
    /// `memory.revisions`.
    pub revisions: bool,
    /// `memory.changes`.
    pub changes: bool,
}

impl MemoryCaps {
    /// The flags for a server that lists `methods`.
    #[must_use]
    pub fn from_methods<S: AsRef<str>>(methods: &[S]) -> Self {
        let has = |method: Method| methods.iter().any(|m| m.as_ref() == method.as_str());
        Self {
            instructions: has(Method::InstructionsResolve),
            list: has(Method::MemoryList),
            get: has(Method::MemoryGet),
            save: has(Method::MemorySave),
            update: has(Method::MemoryUpdate),
            delete: has(Method::MemoryDelete),
            restore: has(Method::MemoryRestore),
            revisions: has(Method::MemoryRevisions),
            changes: has(Method::MemoryChanges),
        }
    }

    /// Everything listed (tests, demos).
    #[must_use]
    pub const fn all() -> Self {
        Self {
            instructions: true,
            list: true,
            get: true,
            save: true,
            update: true,
            delete: true,
            restore: true,
            revisions: true,
            changes: true,
        }
    }

    /// `/memory` has something to show.
    #[must_use]
    pub const fn any_view(self) -> bool {
        self.instructions || self.list
    }
}

/// An entry the server named as a near-duplicate of a refused save
/// (`details.near_duplicates` of `already_exists`; never a body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearDuplicate {
    /// Entry.
    pub memory_id: MemoryId,
    /// Name.
    pub name: String,
    /// Scope kind.
    pub scope: Option<MemoryScopeKind>,
    /// Type.
    pub memory_type: Option<MemoryType>,
    /// Current revision (the precondition of "update instead").
    pub revision: u32,
    /// One-line hook (untrusted text).
    pub description: String,
}

impl NearDuplicate {
    /// The near-duplicates of an `already_exists` refusal, as the server
    /// listed them. Malformed entries are skipped.
    #[must_use]
    pub fn from_details(details: Option<&Value>) -> Vec<Self> {
        let Some(list) = details
            .and_then(|d| d.get("near_duplicates"))
            .and_then(Value::as_array)
        else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|entry| {
                let text = |field: &str| entry.get(field).and_then(Value::as_str);
                let memory_id = text("memory_id")?.parse().ok()?;
                Some(Self {
                    memory_id,
                    name: text("name")?.to_owned(),
                    scope: wire(
                        entry
                            .get("scope")
                            .and_then(|s| s.get("kind"))
                            .and_then(Value::as_str),
                    ),
                    memory_type: wire(text("type")),
                    revision: entry
                        .get("revision")
                        .and_then(Value::as_u64)
                        .and_then(|r| u32::try_from(r).ok())
                        .unwrap_or(0),
                    description: text("description").unwrap_or_default().to_owned(),
                })
            })
            .collect()
    }
}

/// A wire enum from its string, `None` when absent or malformed.
fn wire<T: serde::de::DeserializeOwned>(value: Option<&str>) -> Option<T> {
    value.and_then(|v| serde_json::from_value(Value::String(v.to_owned())).ok())
}

/// What applying a change asks for next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChangeFollowUp {
    /// The list cannot describe the change: list again.
    pub relist: bool,
    /// The open entry changed: fetch it (and its history) again.
    pub refresh_detail: bool,
}

/// Everything the daemon said about memory and instructions through the
/// open session (application layer).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MemoryCache {
    /// The session these answers belong to.
    pub session: Option<SessionId>,
    /// `instructions.resolve`.
    pub instructions: Option<InstructionsResolveResult>,
    /// Why the instructions could not be resolved.
    pub instructions_error: Option<String>,
    /// `memory.list` (active and deleted entries), `None` until loaded.
    pub entries: Option<Vec<MemorySummary>>,
    /// The server listed more entries than were kept.
    pub entries_truncated: bool,
    /// Why the list could not be loaded.
    pub list_error: Option<String>,
    /// The open entry (`memory.get`), at the revision being viewed.
    pub detail: Option<Memory>,
    /// History of the open entry (`memory.revisions`), oldest first.
    pub revisions: Option<Vec<MemoryRevisionInfo>>,
    /// Cursor of the change feed: changes after it are not applied yet.
    pub cursor: Option<u64>,
    /// After a resync: the cursor to continue from once the list is back.
    pub resync_from: Option<u64>,
    /// How often the feed was resynchronised (expired or invalid cursor).
    pub resyncs: u32,
    /// When the change feed was last asked.
    pub last_poll: Option<DateTime<Utc>>,
    /// The entry whose body goes to the editor once `memory.get` answers.
    pub pending_edit: Option<MemoryId>,
}

impl MemoryCache {
    /// Forgets everything that belongs to a session.
    pub fn reset_session(&mut self, session: Option<SessionId>) {
        *self = Self {
            session,
            ..Self::default()
        };
    }

    /// The listed entry `id`.
    #[must_use]
    pub fn entry(&self, id: &MemoryId) -> Option<&MemorySummary> {
        self.entries.as_ref()?.iter().find(|e| &e.memory_id == id)
    }

    /// Replaces the list. The cursor starts at the newest change the list
    /// reflects (or the resync point), never past what was applied.
    pub fn set_entries(&mut self, mut items: Vec<MemorySummary>, truncated: bool) {
        let newest = items.iter().map(|e| e.change_seq).max().unwrap_or(0);
        let total = items.len();
        items.truncate(MAX_MEMORIES);
        self.entries_truncated = truncated || total > MAX_MEMORIES;
        self.entries = Some(items);
        self.list_error = None;
        match self.resync_from.take() {
            Some(from) => self.cursor = Some(from),
            None => {
                if self.cursor.is_none() {
                    self.cursor = Some(newest);
                }
            }
        }
    }

    /// Writes an entry the server returned (after a write or `memory.get`
    /// of the current revision) into the list, if it is newer.
    pub fn upsert(&mut self, summary: &MemorySummary) {
        let Some(entries) = self.entries.as_mut() else {
            return;
        };
        if let Some(existing) = entries
            .iter_mut()
            .find(|e| e.memory_id == summary.memory_id)
        {
            if existing.revision <= summary.revision {
                *existing = summary.clone();
            }
        } else if entries.len() < MAX_MEMORIES {
            entries.push(summary.clone());
        } else {
            self.entries_truncated = true;
        }
    }

    /// Applies one change of the feed. Idempotent: a change at or below the
    /// revision already known changes nothing.
    pub fn apply_change(&mut self, change: &MemoryChange) -> ChangeFollowUp {
        let mut follow = ChangeFollowUp::default();
        if let Some(detail) = &self.detail
            && detail.summary.memory_id == change.memory_id
            && self
                .revisions
                .as_ref()
                .and_then(|r| r.last())
                .map_or(detail.summary.revision, |r| r.revision)
                < change.revision
        {
            follow.refresh_detail = true;
        }
        let Some(entries) = self.entries.as_mut() else {
            return follow;
        };
        let Some(entry) = entries.iter_mut().find(|e| e.memory_id == change.memory_id) else {
            // A new entry (or one beyond the kept list): the feed has no
            // description or type to show.
            follow.relist = !self.entries_truncated;
            return follow;
        };
        if entry.revision >= change.revision {
            return follow;
        }
        entry.revision = change.revision;
        entry.change_seq = change.seq;
        entry.name.clone_from(&change.name);
        entry.modified_at = change.at;
        match change.kind {
            MemoryChangeKind::Deleted => entry.status = MemoryStatus::Deleted,
            MemoryChangeKind::Restored => {
                // A restore may change the description and un-delete.
                entry.status = MemoryStatus::Active;
                follow.relist = true;
            }
            MemoryChangeKind::Verified => {}
            // Content changes may touch the description.
            _ => follow.relist = true,
        }
        follow
    }

    /// The entry `id` was deleted or restored here: mirror it until the
    /// feed confirms.
    pub fn set_status(&mut self, id: &MemoryId, status: MemoryStatus, revision: u32) {
        if let Some(entry) = self
            .entries
            .as_mut()
            .and_then(|entries| entries.iter_mut().find(|e| &e.memory_id == id))
            && entry.revision <= revision
        {
            entry.status = status;
            entry.revision = revision;
        }
    }
}

/// The tabs of `/memory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemoryTab {
    /// `instructions.resolve`: the instruction files of the session.
    #[default]
    Instructions,
    /// `memory.list`: agentic memory.
    Memories,
}

/// Which part of the entry detail has the focus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryDetailUi {
    /// The entry.
    pub memory_id: MemoryId,
    /// First body row shown.
    pub scroll: usize,
    /// Selected row of the history (index into the revisions, newest first).
    pub revision: usize,
}

/// Presentation state of `/memory`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemoryUi {
    /// Tab shown.
    pub tab: MemoryTab,
    /// Selected instruction file (entries, then diagnostics are not
    /// selectable).
    pub instruction: usize,
    /// Selected memory row (of the filtered list).
    pub selected: usize,
    /// Show only this scope kind.
    pub scope: Option<MemoryScopeKind>,
    /// Show only this type.
    pub memory_type: Option<MemoryType>,
    /// Show deleted entries (tombstones) too.
    pub show_deleted: bool,
    /// The open entry.
    pub detail: Option<MemoryDetailUi>,
}

impl MemoryUi {
    /// The entries the filters let through, in list order.
    #[must_use]
    pub fn visible<'a>(&self, cache: &'a MemoryCache) -> Vec<&'a MemorySummary> {
        cache
            .entries
            .iter()
            .flatten()
            .filter(|e| self.show_deleted || e.status != MemoryStatus::Deleted)
            .filter(|e| self.scope.is_none_or(|s| e.scope.kind == s))
            .filter(|e| self.memory_type.is_none_or(|t| e.memory_type == t))
            .collect()
    }

    /// The selected entry of the filtered list.
    #[must_use]
    pub fn selected_entry<'a>(&self, cache: &'a MemoryCache) -> Option<&'a MemorySummary> {
        let visible = self.visible(cache);
        visible
            .get(self.selected.min(visible.len().saturating_sub(1)))
            .copied()
    }
}

/// Scopes `/remember` offers, the default first.
pub const REMEMBER_SCOPES: [MemoryScopeKind; 4] = [
    MemoryScopeKind::Project,
    MemoryScopeKind::User,
    MemoryScopeKind::Workspace,
    MemoryScopeKind::Session,
];
/// Types `/remember` offers, the default first.
pub const REMEMBER_TYPES: [MemoryType; 4] = [
    MemoryType::Project,
    MemoryType::Feedback,
    MemoryType::User,
    MemoryType::Reference,
];

/// The `/remember` form.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RememberUi {
    /// Focused row: the fields, then the near-duplicates.
    pub field: usize,
    /// What to remember.
    pub text: String,
    /// Index into [`REMEMBER_TYPES`].
    pub memory_type: usize,
    /// Index into [`REMEMBER_SCOPES`].
    pub scope: usize,
    /// The name; empty: derived from the text.
    pub name: String,
    /// Near-duplicates the server named when the save was refused.
    pub duplicates: Vec<NearDuplicate>,
    /// A save is on its way.
    pub saving: bool,
}

/// Turns free text into a memory name: lowercase ASCII letters and digits
/// joined by single dashes, at most [`MAX_NAME_CHARS`] characters, no
/// leading or trailing dash. Empty when nothing usable is left.
#[must_use]
pub fn slugify(text: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c.to_ascii_lowercase());
        } else {
            dash = true;
        }
        if out.len() >= MAX_NAME_CHARS {
            break;
        }
    }
    out.truncate(MAX_NAME_CHARS);
    out.trim_end_matches('-').to_owned()
}

/// The first `words` words of `text`, for a derived name.
fn first_words(text: &str, words: usize) -> String {
    text.split_whitespace()
        .take(words)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The name `/remember` saves under: the typed name, else the first words
/// of the text.
#[must_use]
pub fn remember_name(form: &RememberUi) -> String {
    let typed = slugify(&form.name);
    if typed.is_empty() {
        slugify(&first_words(&form.text, 6))
    } else {
        typed
    }
}

/// The description `/remember` saves: the first line of the text, cut to
/// [`MAX_DESCRIPTION_CHARS`] characters on a word boundary.
#[must_use]
pub fn remember_description(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    let line: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_DESCRIPTION_CHARS {
        return line;
    }
    let cut: String = line.chars().take(MAX_DESCRIPTION_CHARS - 1).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{cut}…")
}

/// The scopes a user may open in their editor: their own files, never an
/// administrator's managed policy.
#[must_use]
pub const fn editable_scope(scope: InstructionScope) -> bool {
    matches!(
        scope,
        InstructionScope::User | InstructionScope::Project | InstructionScope::Local
    )
}

/// One line of text with control characters removed, at most `max`
/// characters (untrusted names and paths).
#[must_use]
pub fn one_line(text: &str, max: usize) -> String {
    let joined: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    if joined.chars().count() <= max {
        joined
    } else {
        let mut cut: String = joined.chars().take(max.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

/// A dim system line of the transcript from a memory or instruction event:
/// `Loaded docs/CLAUDE.md`, `Saved memory: deploy-steps (project)`, ...
/// Never carries a body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptNote {
    /// Event sequence.
    pub sequence: u64,
    /// The note follows the item with this sequence (the last item known
    /// when the event arrived, or the item an activation names).
    pub after_item: Option<u64>,
    /// The text.
    pub text: String,
}

fn scope_of(payload: &Value) -> String {
    payload
        .get("scope")
        .and_then(|s| s.get("kind"))
        .and_then(Value::as_str)
        .map_or_else(String::new, |kind| format!(" ({})", one_line(kind, 16)))
}

fn tainted(payload: &Value) -> String {
    let tools: Vec<String> = payload
        .get("tainted_by")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(Value::as_str)
                .take(3)
                .map(|t| one_line(t, 40))
                .collect()
        })
        .unwrap_or_default();
    if tools.is_empty() {
        String::new()
    } else {
        format!(" after untrusted output of {}", tools.join(", "))
    }
}

impl TranscriptNote {
    /// The note of an `instructions.loaded` or `memory.*` event; `None` for
    /// any other event (and for `memory.linked`, which only the history
    /// shows). `last_item` is the sequence of the newest item known.
    #[must_use]
    pub fn from_event(event: &EventEnvelope, last_item: Option<u64>) -> Option<Self> {
        let payload = &event.payload;
        let text_field = |field: &str| {
            payload
                .get(field)
                .and_then(Value::as_str)
                .map(|v| one_line(v, MAX_NOTE_FIELD))
        };
        let changed = |verb: &str| {
            let name = text_field("name")?;
            Some(format!(
                "{verb} memory: {name}{}{}",
                scope_of(payload),
                tainted(payload)
            ))
        };
        let mut after_item = last_item;
        let text = match event.event_type.as_str() {
            INSTRUCTIONS_LOADED => {
                let path = text_field("path")?;
                if let Some(item) = payload.get("activated_at_item").and_then(Value::as_u64) {
                    after_item = Some(item);
                }
                format!("Loaded {path}")
            }
            et::MEMORY_SAVED => changed("Saved")?,
            et::MEMORY_UPDATED => changed("Updated")?,
            et::MEMORY_DELETED => changed("Deleted")?,
            et::MEMORY_RESTORED => {
                let from = payload
                    .get("from_revision")
                    .and_then(Value::as_u64)
                    .map(|r| format!(" to revision {r}"))
                    .unwrap_or_default();
                format!("{}{from}", changed("Restored")?)
            }
            et::MEMORY_RECALLED => {
                let count = payload
                    .get("hits")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let noun = if count == 1 { "memory" } else { "memories" };
                format!("Recalled {count} {noun}")
            }
            et::MEMORY_CLAIM_FAILED => {
                let name = text_field("name")?;
                let kind = payload
                    .get("claim")
                    .and_then(|c| c.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("claim");
                let result = match payload.get("result").and_then(Value::as_str) {
                    Some("outside_workspace") => "outside the workspace",
                    _ => "missing",
                };
                format!(
                    "Memory {name} may be stale: a {} it names is {result}",
                    one_line(kind, 16)
                )
            }
            _ => return None,
        };
        Some(Self {
            sequence: event.sequence,
            after_item,
            text,
        })
    }
}

/// True for the session events that change memory (the feed has news).
#[must_use]
pub fn is_memory_write(event_type: &str) -> bool {
    matches!(
        event_type,
        et::MEMORY_SAVED
            | et::MEMORY_UPDATED
            | et::MEMORY_DELETED
            | et::MEMORY_RESTORED
            | et::MEMORY_LINKED
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    fn summary(id: &str, name: &str, revision: u32, seq: u64) -> MemorySummary {
        serde_json::from_value(json!({
            "memory_id": id, "scope": {"kind": "project", "id": "prj_1"}, "name": name,
            "type": "project", "description": "d", "status": "active", "revision": revision,
            "change_seq": seq, "created_at": "2026-12-01T10:00:00Z",
            "modified_at": "2026-12-01T10:00:00Z", "origin": {"actor": "model"}
        }))
        .unwrap()
    }

    fn change(id: &str, seq: u64, revision: u32, kind: &str) -> MemoryChange {
        serde_json::from_value(json!({
            "seq": seq, "memory_id": id, "revision": revision, "kind": kind,
            "scope": {"kind": "project", "id": "prj_1"}, "name": "renamed",
            "at": "2026-12-02T10:00:00Z"
        }))
        .unwrap()
    }

    const A: &str = "mem_01890a5d-ac96-774b-bcce-b302099a8057";
    const B: &str = "mem_01890a5d-ac96-774b-bcce-b302099a8058";

    #[test]
    fn the_cursor_starts_at_the_newest_listed_change_or_the_resync_point() {
        let mut cache = MemoryCache::default();
        cache.set_entries(vec![summary(A, "a", 1, 4), summary(B, "b", 2, 9)], false);
        assert_eq!(cache.cursor, Some(9));
        cache.resync_from = Some(42);
        cache.set_entries(Vec::new(), false);
        assert_eq!(cache.cursor, Some(42));
        assert_eq!(cache.resync_from, None);
    }

    #[test]
    fn changes_apply_once_by_revision() {
        let mut cache = MemoryCache::default();
        cache.set_entries(vec![summary(A, "a", 1, 4)], false);
        let delete = change(A, 10, 2, "deleted");
        assert_eq!(cache.apply_change(&delete), ChangeFollowUp::default());
        let entry = cache.entry(&A.parse().unwrap()).unwrap();
        assert_eq!(entry.status, MemoryStatus::Deleted);
        assert_eq!(entry.name, "renamed");
        // Replayed: nothing changes, nothing is asked.
        assert_eq!(cache.apply_change(&delete), ChangeFollowUp::default());
        // Unknown entries and content changes need the list.
        assert!(cache.apply_change(&change(B, 11, 1, "created")).relist);
        assert!(cache.apply_change(&change(A, 12, 3, "updated")).relist);
        assert!(!cache.apply_change(&change(A, 12, 3, "updated")).relist);
    }

    #[test]
    fn near_duplicates_come_from_the_details() {
        let details = json!({"reason": "already_exists", "near_duplicates": [
            {"memory_id": A, "name": "deploy", "scope": {"kind": "project", "id": "p"},
             "type": "project", "revision": 3, "description": "how to deploy"},
            {"name": "broken"}
        ]});
        let found = NearDuplicate::from_details(Some(&details));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "deploy");
        assert_eq!(found[0].revision, 3);
        assert_eq!(found[0].scope, Some(MemoryScopeKind::Project));
    }

    #[test]
    fn names_and_descriptions_are_derived_from_the_text() {
        assert_eq!(
            slugify("Run `make ci` before PRs!"),
            "run-make-ci-before-prs"
        );
        assert_eq!(slugify("---"), "");
        assert_eq!(slugify(&"x".repeat(100)).len(), MAX_NAME_CHARS);
        let form = RememberUi {
            text: "Always run the linter before pushing to main, the CI is slow".into(),
            ..RememberUi::default()
        };
        assert_eq!(remember_name(&form), "always-run-the-linter-before-pushing");
        let long = "word ".repeat(80);
        let description = remember_description(&long);
        assert!(description.chars().count() <= MAX_DESCRIPTION_CHARS);
        assert!(description.ends_with('…'));
        assert_eq!(remember_description("\n  first line\nsecond"), "first line");
    }

    #[test]
    fn event_lines_never_carry_bodies_or_control_characters() {
        let event = |event_type: &str, payload: Value| -> EventEnvelope {
            crate::testing::fixtures::event("ses_1", 7, event_type, payload)
        };
        let loaded = TranscriptNote::from_event(
            &event(
                INSTRUCTIONS_LOADED,
                json!({"path": "docs/CLAUDE.md", "activated_at_item": 4}),
            ),
            Some(9),
        )
        .unwrap();
        assert_eq!(loaded.text, "Loaded docs/CLAUDE.md");
        assert_eq!(loaded.after_item, Some(4));
        let saved = TranscriptNote::from_event(
            &event(
                "memory.saved",
                json!({"memory_id": A, "revision": 1, "name": "deploy\u{1b}[31m",
                       "scope": {"kind": "project", "id": "p"}, "type": "project",
                       "change_seq": 3, "actor": "model", "body": "SECRET BODY",
                       "tainted_by": ["http.fetch"]}),
            ),
            Some(2),
        )
        .unwrap();
        assert_eq!(
            saved.text,
            "Saved memory: deploy[31m (project) after untrusted output of http.fetch"
        );
        assert!(!saved.text.contains("SECRET"));
        let recalled = TranscriptNote::from_event(
            &event(
                "memory.recalled",
                json!({"trigger": "tool", "hits": [{"memory_id": A, "revision": 1, "score": 1.0}],
                       "memory_watermark": 3}),
            ),
            None,
        )
        .unwrap();
        assert_eq!(recalled.text, "Recalled 1 memory");
        assert!(TranscriptNote::from_event(&event("turn.started", json!({})), None).is_none());
    }

    #[test]
    fn caps_follow_the_method_list() {
        let caps = MemoryCaps::from_methods(&["memory.list", "instructions.resolve"]);
        assert!(caps.list && caps.instructions && caps.any_view());
        assert!(!caps.save && !caps.changes);
        let none: [&str; 0] = [];
        assert!(!MemoryCaps::from_methods(&none).any_view());
    }
}
