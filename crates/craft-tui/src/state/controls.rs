//! State of the session controls: model choice, compaction, context and
//! usage accounting, workspace file listing and the workspace diff.
//!
//! Two halves with different owners, like the rest of the state:
//!
//! * [`ControlsCache`] is application state: answers of `model.list`,
//!   `session.context`, `session.usage`, `workspace.list_files`,
//!   `workspace.status` and `workspace.diff`, written only by the response
//!   reducer. Everything is tied to the session it was asked for and dropped
//!   when another session is opened.
//! * [`ControlsUi`] is presentation state: the model picker's selection and
//!   effort, the diff overlay's selection and scroll, the usage overlay's tab
//!   and the debounce of `@` file completion.
//!
//! Nothing here is estimated: an unknown value stays `None` and is shown as
//! unknown.

use std::collections::VecDeque;

use chrono::{DateTime, Utc};
use craft_protocol::dto::LineRange;
use craft_protocol::dto::{Item, ItemPayload, ModelInfo, STATUS_PHASE_COMPACTION_SKIPPED};
use craft_protocol::events::EventEnvelope;
use craft_protocol::ids::{SessionId, TurnId};
use craft_protocol::methods::{
    FileListingSource, InputReference, SessionContextResult, SessionUsageResult,
    WorkspaceDiffResult, WorkspaceFileDiff, WorkspaceFileEntry, WorkspaceStatusResult,
};

/// Models kept from `model.list`.
pub const MAX_MODELS: usize = 1_000;
/// Directory prefixes whose listing is kept for `@` completion.
pub const MAX_LISTINGS: usize = 8;
/// Entries kept per listed prefix.
pub const MAX_LISTED_ENTRIES: usize = 5_000;
/// Entries asked for per `workspace.list_files` page.
pub const FILE_PAGE: u32 = 500;
/// Pages followed automatically for one prefix while the popup has too few
/// matches (further pages need a narrower prefix).
pub const MAX_FILE_PAGES: u32 = 10;
/// Debounce of `@` completion requests, in milliseconds.
pub const FILE_DEBOUNCE_MS: i64 = 150;
/// Per-file diffs fetched one by one and kept.
pub const MAX_FILE_DIFFS: usize = 64;

/// Reasoning effort levels the model picker offers. The first entry means
/// "no override" (the agent profile or the daemon default applies).
pub const EFFORTS: [&str; 4] = ["default", "low", "medium", "high"];

/// The listing of one directory prefix of the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileListing {
    /// The `prefix` sent (empty: the workspace root).
    pub prefix: String,
    /// Entries received so far, sorted by path as the server sends them.
    pub entries: Vec<WorkspaceFileEntry>,
    /// Cursor of the next page, when more exist.
    pub next_cursor: Option<String>,
    /// Pages received.
    pub pages: u32,
    /// How the server produced the listing.
    pub source: Option<FileListingSource>,
    /// The workspace has more files than the server scans per request.
    pub truncated: bool,
}

/// Everything the daemon said about the session controls of the open
/// session (application layer).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ControlsCache {
    /// The session these answers belong to.
    pub session: Option<SessionId>,
    /// `model.list`, once loaded (not tied to a session).
    pub models: Option<Vec<ModelInfo>>,
    /// The server listed more models than were kept or loaded.
    pub models_truncated: bool,
    /// `session.context`.
    pub context: Option<SessionContextResult>,
    /// `session.usage`.
    pub usage: Option<SessionUsageResult>,
    /// `workspace.list_files` by prefix, most recently used last.
    pub listings: VecDeque<FileListing>,
    /// The workspace cannot be listed (with the reason); `@` falls back to
    /// paths seen in the session.
    pub listing_error: Option<String>,
    /// `workspace.status`.
    pub status: Option<WorkspaceStatusResult>,
    /// `workspace.diff` of the whole working tree.
    pub diff: Option<WorkspaceDiffResult>,
    /// Diffs fetched for one file because the whole-tree diff left them out.
    pub file_diffs: Vec<WorkspaceFileDiff>,
    /// Why the workspace has no diff (not a git repository, ...).
    pub diff_error: Option<String>,
}

impl ControlsCache {
    /// Forgets everything that belongs to a session (the model list stays).
    pub fn reset_session(&mut self, session: Option<SessionId>) {
        let models = self.models.take();
        let truncated = self.models_truncated;
        *self = Self {
            session,
            models,
            models_truncated: truncated,
            ..Self::default()
        };
    }

    /// The listing of `prefix`, if loaded.
    #[must_use]
    pub fn listing(&self, prefix: &str) -> Option<&FileListing> {
        self.listings.iter().find(|l| l.prefix == prefix)
    }

    /// Adds a page of `prefix`. The first page replaces an older listing.
    pub fn add_page(
        &mut self,
        prefix: &str,
        first: bool,
        entries: Vec<WorkspaceFileEntry>,
        next_cursor: Option<String>,
        source: FileListingSource,
        truncated: bool,
    ) {
        let position = self.listings.iter().position(|l| l.prefix == prefix);
        let mut listing = match position.and_then(|at| self.listings.remove(at)) {
            Some(listing) if !first => listing,
            _ => FileListing {
                prefix: prefix.to_owned(),
                entries: Vec::new(),
                next_cursor: None,
                pages: 0,
                source: None,
                truncated: false,
            },
        };
        let room = MAX_LISTED_ENTRIES.saturating_sub(listing.entries.len());
        let full = entries.len() > room;
        listing.entries.extend(entries.into_iter().take(room));
        listing.next_cursor = if full { None } else { next_cursor };
        listing.pages = listing.pages.saturating_add(1);
        listing.source = Some(source);
        listing.truncated |= truncated || full;
        self.listings.push_back(listing);
        while self.listings.len() > MAX_LISTINGS {
            self.listings.pop_front();
        }
    }

    /// Whether `path` (a file, or a directory with or without its trailing
    /// `/`) appears in a loaded listing.
    #[must_use]
    pub fn is_listed(&self, path: &str) -> bool {
        let dir = path.trim_end_matches('/');
        if dir.is_empty() {
            return false;
        }
        self.listings.iter().any(|l| {
            l.entries.iter().any(|e| {
                e.path == path
                    || e.path.trim_end_matches('/') == dir
                    || e.path
                        .strip_prefix(dir)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
        })
    }

    /// The diff of `path`: fetched alone, else from the whole-tree diff.
    #[must_use]
    pub fn file_diff(&self, path: &str) -> Option<&WorkspaceFileDiff> {
        self.file_diffs
            .iter()
            .find(|d| d.path == path)
            .or_else(|| self.diff.as_ref()?.files.iter().find(|d| d.path == path))
    }

    /// Keeps a diff fetched for one file.
    pub fn add_file_diff(&mut self, diff: WorkspaceFileDiff) {
        self.file_diffs.retain(|d| d.path != diff.path);
        if self.file_diffs.len() >= MAX_FILE_DIFFS {
            self.file_diffs.remove(0);
        }
        self.file_diffs.push(diff);
    }
}

/// The model picker.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelPickerUi {
    /// Selected row.
    pub selected: usize,
    /// Index into [`EFFORTS`] of the chosen effort, `None` while untouched.
    pub effort: Option<usize>,
    /// The selection was placed on the current model once the list arrived.
    pub placed: bool,
}

/// The diff overlay.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiffUi {
    /// Selected file.
    pub selected: usize,
    /// The selected file's diff is open.
    pub detail: bool,
    /// First row of the detail view.
    pub scroll: usize,
}

/// The tabs of the context and usage overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageTab {
    /// `session.context`.
    #[default]
    Context,
    /// `session.usage`.
    Usage,
}

/// The context and usage overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UsageUi {
    /// Tab shown.
    pub tab: UsageTab,
    /// First row shown.
    pub scroll: usize,
}

/// The directory an `@` query lists: everything up to its last `/`
/// (`src/ma` lists `src/`, `mak` the workspace root).
#[must_use]
pub fn listing_prefix(query: &str) -> &str {
    query.rfind('/').map_or("", |at| &query[..=at])
}

/// Most file references sent with one message (the daemon's limit).
pub const MAX_FILE_REFERENCES: usize = 16;

/// Trailing characters of a mention that are punctuation, not path.
const MENTION_PUNCTUATION: [char; 9] = [',', ';', ':', '!', '?', ')', '"', '\'', '.'];

/// The `@path` mentions of `text` to send as `file_reference` inputs.
///
/// Only paths the `@` completion has listed for this session are sent (a
/// listed file, or a directory some listed entry lies under), so a mention
/// the daemon would refuse never blocks the message; anything else stays
/// plain text. `@path#L10-20` (or `#L10`) asks for a line range. Trailing
/// punctuation (`@src/lib.rs,`) is ignored.
#[must_use]
pub fn file_references(cache: &ControlsCache, text: &str) -> Vec<InputReference> {
    let mut out: Vec<InputReference> = Vec::new();
    for token in text.split_whitespace() {
        let Some(mention) = token.strip_prefix('@') else {
            continue;
        };
        let (raw, range) = match mention.rsplit_once("#L") {
            Some((path, lines)) => match parse_lines(lines) {
                Some(range) => (path, Some(range)),
                None => (mention, None),
            },
            None => (mention, None),
        };
        let trimmed = raw.trim_end_matches(MENTION_PUNCTUATION);
        let Some(path) = [raw, trimmed]
            .into_iter()
            .map(|p| p.strip_prefix("./").unwrap_or(p))
            .find(|p| !p.is_empty() && cache.is_listed(p))
        else {
            continue;
        };
        let reference = InputReference::FileReference {
            path: path.trim_end_matches('/').to_owned(),
            range,
        };
        if !out.contains(&reference) && out.len() < MAX_FILE_REFERENCES {
            out.push(reference);
        }
    }
    out
}

/// `10-20` or `10` (after `#L`), 1-based.
fn parse_lines(lines: &str) -> Option<LineRange> {
    let lines = lines.trim_end_matches(MENTION_PUNCTUATION);
    let (start, end) = match lines.split_once('-') {
        Some((a, b)) => (a, Some(b.trim_start_matches('L'))),
        None => (lines, None),
    };
    let start_line: u32 = start.parse().ok().filter(|n| *n > 0)?;
    let end_line = match end {
        Some(b) => Some(b.parse::<u32>().ok().filter(|n| *n >= start_line)?),
        None => Some(start_line),
    };
    Some(LineRange {
        start_line,
        end_line,
    })
}

/// A `workspace.list_files` request waiting for its debounce to pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingListing {
    /// The prefix to list.
    pub prefix: String,
    /// When the request may be sent.
    pub due: DateTime<Utc>,
}

/// Presentation state of the session controls.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ControlsUi {
    /// The model picker.
    pub model: ModelPickerUi,
    /// The diff overlay.
    pub diff: DiffUi,
    /// The context and usage overlay.
    pub usage: UsageUi,
    /// The `@` listing request being debounced.
    pub listing: Option<PendingListing>,
}

/// Event type of a finished compaction (an extension event of the runtime).
pub const CONTEXT_COMPACTED: &str = "context.compacted";
/// Event type of a compaction that found nothing to summarise.
pub const CONTEXT_COMPACTION_SKIPPED: &str = "context.compaction_skipped";
/// Compaction events kept per session view.
pub const MAX_COMPACTION_NOTES: usize = 32;

/// Marker that older daemons wrote into the `status_update` input item of a
/// compaction turn (the daemon's `COMPACTION_REQUEST_MARKER`). Current
/// daemons write a typed `compaction_request` item; the marker is still read
/// for sessions recorded before.
pub const COMPACTION_REQUEST_MARKER: &str = "craft.context.compact_request/v1";
/// Marker of the `status_update` item that held a compaction summary before
/// the typed `compaction_summary` item (the daemon's
/// `COMPACTION_SUMMARY_MARKER`).
pub const COMPACTION_SUMMARY_MARKER: &str = "craft.context.summary/v1";

/// A `context.compacted` or `context.compaction_skipped` event, as the
/// transcript needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionNote {
    /// Event sequence.
    pub sequence: u64,
    /// The turn that compacted (the compaction turn of `session.compact`, or
    /// the agent turn of an automatic compaction).
    pub turn_id: Option<TurnId>,
    /// The summary item (`context.compacted`).
    pub item_id: Option<String>,
    /// Nothing was summarised (`context.compaction_skipped`).
    pub skipped: bool,
    /// `manual` or `automatic`.
    pub trigger: Option<String>,
    /// Estimated conversation tokens before.
    pub tokens_before: Option<u64>,
    /// Estimated conversation tokens after.
    pub tokens_after: Option<u64>,
    /// Why it was skipped (`message`, else `reason`).
    pub reason: Option<String>,
}

impl CompactionNote {
    /// The note of a compaction event; `None` for any other event.
    #[must_use]
    pub fn from_event(event: &EventEnvelope) -> Option<Self> {
        let skipped = match event.event_type.as_str() {
            CONTEXT_COMPACTED => false,
            CONTEXT_COMPACTION_SKIPPED => true,
            _ => return None,
        };
        let payload = &event.payload;
        let text = |field: &str| {
            payload
                .get(field)
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        };
        let number = |field: &str| payload.get(field).and_then(serde_json::Value::as_u64);
        Some(Self {
            sequence: event.sequence,
            turn_id: event.turn_id.clone(),
            item_id: text("item_id"),
            skipped,
            trigger: text("trigger"),
            tokens_before: number("tokens_before").or_else(|| number("tokens").filter(|_| skipped)),
            tokens_after: number("tokens_after"),
            reason: text("message").or_else(|| text("reason")),
        })
    }
}

/// What a compaction item says: a typed `compaction_request` /
/// `compaction_summary` item, the durable "skipped" `status_update`, or the
/// marker of a `status_update` written by an older daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactionMarker {
    /// The durable record that a compaction found nothing to summarise.
    Skipped {
        /// Why, as the daemon worded it.
        reason: String,
    },
    /// The input of a compaction turn (`/compact`).
    Request {
        /// Guidance for the summary.
        instructions: Option<String>,
    },
    /// A written summary.
    Summary {
        /// `manual` or `automatic`.
        trigger: Option<String>,
        /// Estimated conversation tokens before.
        tokens_before: Option<u64>,
        /// Estimated conversation tokens after.
        tokens_after: Option<u64>,
        /// Items the summary replaces in the model view.
        covered_items: Option<u64>,
    },
}

fn marked(message: &str, marker: &str) -> Option<serde_json::Value> {
    let open = format!("<!--{marker} ");
    let start = message.find(&open)? + open.len();
    let body = message.get(start..)?;
    let end = body.find(" -->")?;
    serde_json::from_str(body.get(..end)?).ok()
}

/// The compaction marker of a `status_update` message, if it carries one.
#[must_use]
pub fn compaction_marker(message: &str) -> Option<CompactionMarker> {
    if let Some(json) = marked(message, COMPACTION_REQUEST_MARKER) {
        let instructions = json
            .get("instructions")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .filter(|text| !text.trim().is_empty());
        return Some(CompactionMarker::Request { instructions });
    }
    let json = marked(message, COMPACTION_SUMMARY_MARKER)?;
    let number = |field: &str| json.get(field).and_then(serde_json::Value::as_u64);
    Some(CompactionMarker::Summary {
        trigger: json
            .get("trigger")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        tokens_before: number("tokens_before"),
        tokens_after: number("tokens_after"),
        covered_items: number("covered_items"),
    })
}

/// The compaction an item records, if it records one.
#[must_use]
pub fn compaction_of(item: &Item) -> Option<CompactionMarker> {
    match item.typed_payload().ok()? {
        ItemPayload::CompactionRequest(p) => Some(CompactionMarker::Request {
            instructions: p.instructions.filter(|text| !text.trim().is_empty()),
        }),
        ItemPayload::CompactionSummary(p) => Some(CompactionMarker::Summary {
            trigger: p.trigger,
            tokens_before: p.tokens_before,
            tokens_after: p.tokens_after,
            covered_items: Some(u64::from(p.covered_items)),
        }),
        ItemPayload::StatusUpdate(p)
            if p.phase.as_deref() == Some(STATUS_PHASE_COMPACTION_SKIPPED) =>
        {
            let reason = strip_markers(&p.message);
            let reason = reason
                .strip_prefix("Compaction skipped: ")
                .unwrap_or(&reason)
                .trim_end_matches('.')
                .to_owned();
            Some(CompactionMarker::Skipped { reason })
        }
        ItemPayload::StatusUpdate(p) => compaction_marker(&p.message),
        _ => None,
    }
}

/// Whether `item` is the durable "compaction skipped" record.
#[must_use]
pub fn is_compaction_skip(item: &Item) -> bool {
    matches!(compaction_of(item), Some(CompactionMarker::Skipped { .. }))
}

/// `message` without `<!-- ... -->` comments (machine markers are never
/// shown).
#[must_use]
pub fn strip_markers(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use craft_protocol::methods::WorkspaceEntryKind;

    fn entry(path: &str) -> WorkspaceFileEntry {
        WorkspaceFileEntry {
            path: path.to_owned(),
            kind: WorkspaceEntryKind::File,
            size_bytes: None,
        }
    }

    #[test]
    fn markers_are_parsed_and_never_shown() {
        let request = "Compaction requested (with instructions).\n<!--craft.context.compact_request/v1 {\"instructions\":\"keep the API\"} -->";
        assert_eq!(
            compaction_marker(request),
            Some(CompactionMarker::Request {
                instructions: Some("keep the API".to_owned())
            })
        );
        assert_eq!(
            strip_markers(request),
            "Compaction requested (with instructions)."
        );
        let summary = "Earlier conversation compacted (items 1-9).\n<!--craft.context.summary/v1 {\"covered_items\":8,\"summary\":\"x\",\"trigger\":\"manual\",\"tokens_before\":45200,\"tokens_after\":3100} -->";
        assert_eq!(
            compaction_marker(summary),
            Some(CompactionMarker::Summary {
                trigger: Some("manual".to_owned()),
                tokens_before: Some(45_200),
                tokens_after: Some(3_100),
                covered_items: Some(8),
            })
        );
        assert_eq!(compaction_marker("Running cargo test"), None);
        assert_eq!(strip_markers("a <!-- open"), "a");
    }

    #[test]
    fn listed_mentions_become_file_references() {
        let mut cache = ControlsCache::default();
        cache.add_page(
            "",
            true,
            vec![entry("README.md"), entry("src/lib.rs"), entry("src/a/b.rs")],
            None,
            FileListingSource::Git,
            false,
        );
        let refs = file_references(
            &cache,
            "see @README.md, @src/ and @src/lib.rs#L10-20 but not @missing.rs or a@b.c @README.md",
        );
        let file = |path: &str, range: Option<(u32, u32)>| InputReference::FileReference {
            path: path.to_owned(),
            range: range.map(|(a, b)| LineRange {
                start_line: a,
                end_line: Some(b),
            }),
        };
        assert_eq!(
            refs,
            vec![
                file("README.md", None),
                file("src", None),
                file("src/lib.rs", Some((10, 20))),
            ]
        );
        assert_eq!(
            file_references(&cache, "@src/lib.rs#L7"),
            vec![file("src/lib.rs", Some((7, 7)))]
        );
        // A malformed range keeps the mention as typed (and unknown).
        assert!(file_references(&cache, "@src/lib.rs#L9-2").is_empty());
        assert!(file_references(&ControlsCache::default(), "@README.md").is_empty());
    }

    #[test]
    fn listings_are_bounded_and_pages_append() {
        let mut cache = ControlsCache::default();
        for n in 0..(MAX_LISTINGS + 2) {
            cache.add_page(
                &format!("d{n}/"),
                true,
                vec![entry("x")],
                None,
                FileListingSource::Git,
                false,
            );
        }
        assert_eq!(cache.listings.len(), MAX_LISTINGS);
        assert!(cache.listing("d0/").is_none());
        cache.add_page(
            "src/",
            true,
            vec![entry("src/a")],
            Some("c1".into()),
            FileListingSource::Walk,
            false,
        );
        cache.add_page(
            "src/",
            false,
            vec![entry("src/b")],
            None,
            FileListingSource::Walk,
            true,
        );
        let listing = cache.listing("src/").unwrap();
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.pages, 2);
        assert!(listing.truncated && listing.next_cursor.is_none());
        cache.reset_session(None);
        assert!(cache.listings.is_empty());
    }
}
