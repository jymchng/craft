//! A virtualised list of rendered blocks: the storage behind the
//! conversation transcript.
//!
//! A long conversation is thousands of items but a screen shows a few dozen
//! lines. The transcript is therefore kept as [`Block`]s of already wrapped
//! lines with a *signature* of the inputs they were rendered from. Building a
//! new layout ([`Transcript::rebuild`]) reuses every block whose signature is
//! unchanged, so an event re-renders one block, a resize re-renders all of
//! them once, and a frame that changes nothing re-renders nothing. Drawing
//! then copies only the visible lines ([`Transcript::window`]).
//!
//! [`RenderCache`] is the handle stored in the UI state. It is a memo, not
//! state: it compares equal to any other cache, a clone shares it, and losing
//! it only costs a re-render. It also carries the [`Highlighter`] so that the
//! code blocks of the transcript and the worker that parses them meet in one
//! place.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ratatui::text::Line;

use super::highlight::Highlighter;
use super::markdown::StreamState;

/// A mark at the start of a block's first line that is redrawn every frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pulse {
    /// Work that has been announced but not started.
    Pending,
    /// Work in progress.
    Running,
    /// Work blocked on an approval.
    Waiting,
    /// Work that ended well (drawn as rendered; its completion flashes).
    Settled,
    /// Work that failed or was cancelled (its flash lasts longer).
    Failed,
}

/// Per-block facts the screen needs besides the lines.
#[derive(Debug, Clone, Default)]
pub struct BlockMeta {
    /// The block can be expanded and collapsed (it can take the focus).
    pub expandable: bool,
    /// It is currently expanded.
    pub expanded: bool,
    /// A session to open from this block (a child agent).
    pub target: Option<String>,
    /// A code block was drawn plain while its highlighting is pending.
    pub wants_highlight: bool,
    /// The first span of the first line is a status mark in this state.
    pub pulse: Option<Pulse>,
    /// The last line ends text that is still being written.
    pub streaming: bool,
    /// When running work started, by the server's clock (elapsed ticker).
    pub started_at: Option<DateTime<Utc>>,
    /// Incremental Markdown state of a streaming message.
    pub stream: Option<Box<StreamState>>,
    /// A prompt of the user (a target of the prompt jumps).
    pub prompt: bool,
}

/// One entry of the transcript, rendered.
#[derive(Debug, Clone)]
pub struct Block {
    /// Stable identity (an item id, or a derived id for groups and notes).
    pub id: String,
    /// Signature of everything the lines were rendered from.
    pub signature: u64,
    /// The wrapped lines.
    pub lines: Arc<Vec<Line<'static>>>,
    /// Facts for the screen.
    pub meta: BlockMeta,
    /// Animation clock reading when the work of the block ended (completion
    /// flash) or, for a streaming block, when text last arrived (caret).
    pub changed_at: Option<Duration>,
}

/// The rendered transcript of one session at one width.
#[derive(Debug, Default)]
pub struct Transcript {
    /// Signature of the layout parameters (session, width, theme, ...).
    pub layout: u64,
    /// Signature of the data revision the blocks were built from.
    pub revision: u64,
    blocks: Vec<Block>,
    offsets: Vec<usize>,
    total: usize,
    /// Blocks rendered (not reused) by the last rebuild.
    pub rendered_last: usize,
    /// Blocks rendered since the cache was created.
    pub rendered_total: u64,
}

impl Transcript {
    /// The blocks, oldest first.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// Total number of lines.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.total
    }

    /// Index of the block with `id`.
    #[must_use]
    pub fn position(&self, id: &str) -> Option<usize> {
        self.blocks.iter().rposition(|block| block.id == id)
    }

    /// `(first line, line count)` of block `index`.
    #[must_use]
    pub fn span(&self, index: usize) -> Option<(usize, usize)> {
        let block = self.blocks.get(index)?;
        Some((*self.offsets.get(index)?, block.lines.len()))
    }

    /// Replaces the blocks. `entries` yields, in order, the id and signature
    /// of every entry; `render` is called only for entries whose block cannot
    /// be reused and receives the stale block of the same id, if any (for
    /// incremental rendering and transition tracking).
    pub fn rebuild<E>(
        &mut self,
        entries: impl IntoIterator<Item = (String, u64, E)>,
        mut render: impl FnMut(&str, E, Option<&Block>) -> Block,
    ) {
        let mut old: Vec<Option<Block>> = std::mem::take(&mut self.blocks)
            .into_iter()
            .map(Some)
            .collect();
        let mut index: Option<HashMap<String, usize>> = None;
        let mut blocks: Vec<Block> = Vec::with_capacity(old.len());
        let mut rendered = 0usize;
        for (position, (id, signature, entry)) in entries.into_iter().enumerate() {
            // Entries rarely move: try the same position first, then the id.
            let same_place = old
                .get(position)
                .and_then(Option::as_ref)
                .is_some_and(|block| block.id == id);
            let found = if same_place {
                Some(position)
            } else {
                let map = index.get_or_insert_with(|| {
                    old.iter()
                        .enumerate()
                        .filter_map(|(i, block)| block.as_ref().map(|b| (b.id.clone(), i)))
                        .collect()
                });
                map.get(&id).copied()
            };
            let slot = found.and_then(|i| old.get_mut(i));
            let reusable = slot
                .as_ref()
                .and_then(|slot| slot.as_ref())
                .is_some_and(|block| block.signature == signature);
            if reusable {
                if let Some(block) = slot.and_then(Option::take) {
                    blocks.push(block);
                }
                continue;
            }
            rendered += 1;
            let stale = slot.and_then(|slot| slot.as_ref());
            let mut block = render(&id, entry, stale);
            block.id = id;
            block.signature = signature;
            blocks.push(block);
        }
        self.blocks = blocks;
        self.rendered_last = rendered;
        self.rendered_total += rendered as u64;
        self.reindex();
    }

    fn reindex(&mut self) {
        self.offsets.clear();
        let mut total = 0usize;
        for block in &self.blocks {
            self.offsets.push(total);
            total += block.lines.len();
        }
        self.total = total;
    }

    /// Drops every block (a new session or new layout parameters).
    pub fn clear(&mut self) {
        self.blocks.clear();
        self.reindex();
    }

    /// The lines `top..top + height`, each with the index of its block and
    /// its line number inside the block.
    pub fn window(
        &self,
        top: usize,
        height: usize,
    ) -> impl Iterator<Item = (usize, usize, &Line<'static>)> {
        let first = self
            .offsets
            .partition_point(|offset| *offset <= top)
            .saturating_sub(1);
        let end = top.saturating_add(height);
        self.blocks
            .iter()
            .zip(&self.offsets)
            .enumerate()
            .skip(first)
            .take_while(move |(_, (_, offset))| **offset < end)
            .flat_map(move |(index, (block, offset))| {
                let from = top.saturating_sub(*offset);
                let to = (end - *offset).min(block.lines.len());
                block
                    .lines
                    .iter()
                    .enumerate()
                    .take(to)
                    .skip(from)
                    .map(move |(line, content)| (index, line, content))
            })
    }

    /// True when a block is waiting for highlighting results.
    #[must_use]
    pub fn wants_highlight(&self) -> bool {
        self.blocks.iter().any(|block| block.meta.wants_highlight)
    }
}

#[derive(Debug, Default)]
struct Shared {
    transcript: Mutex<Transcript>,
    highlighter: Highlighter,
}

/// The render memo kept in the UI state. See the module documentation.
#[derive(Debug, Clone, Default)]
pub struct RenderCache(Arc<Shared>);

impl PartialEq for RenderCache {
    fn eq(&self, _other: &Self) -> bool {
        // A memo is not part of the state's value.
        true
    }
}

impl Eq for RenderCache {}

impl RenderCache {
    /// The cached transcript.
    pub fn transcript(&self) -> MutexGuard<'_, Transcript> {
        self.0
            .transcript
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The highlighting service.
    #[must_use]
    pub fn highlighter(&self) -> &Highlighter {
        &self.0.highlighter
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(lines: usize) -> Block {
        Block {
            id: String::new(),
            signature: 0,
            lines: Arc::new((0..lines).map(|n| Line::raw(format!("line {n}"))).collect()),
            meta: BlockMeta::default(),
            changed_at: None,
        }
    }

    fn build(transcript: &mut Transcript, entries: &[(&str, u64, usize)]) {
        transcript.rebuild(
            entries
                .iter()
                .map(|(id, sig, lines)| ((*id).to_owned(), *sig, *lines)),
            |_, lines, _| block(lines),
        );
    }

    #[test]
    fn unchanged_blocks_are_reused() {
        let mut transcript = Transcript::default();
        build(&mut transcript, &[("a", 1, 2), ("b", 1, 3), ("c", 1, 1)]);
        assert_eq!(transcript.rendered_last, 3);
        assert_eq!(transcript.total(), 6);
        build(&mut transcript, &[("a", 1, 2), ("b", 2, 5), ("c", 1, 1)]);
        assert_eq!(transcript.rendered_last, 1, "only the changed block");
        assert_eq!(transcript.total(), 8);
        // Entries that moved (eviction at the front) are found by id.
        build(&mut transcript, &[("b", 2, 5), ("c", 1, 1), ("d", 1, 4)]);
        assert_eq!(transcript.rendered_last, 1);
        assert_eq!(transcript.span(2), Some((6, 4)));
        build(&mut transcript, &[("b", 2, 5), ("c", 1, 1), ("d", 1, 4)]);
        assert_eq!(transcript.rendered_last, 0);
        assert_eq!(transcript.rendered_total, 5);
    }

    #[test]
    fn the_window_yields_exactly_the_visible_lines() {
        let mut transcript = Transcript::default();
        build(
            &mut transcript,
            &[("a", 1, 2), ("b", 1, 0), ("c", 1, 3), ("d", 1, 2)],
        );
        let window = |top, height| -> Vec<(usize, usize)> {
            transcript
                .window(top, height)
                .map(|(block, line, _)| (block, line))
                .collect()
        };
        assert_eq!(window(0, 3), [(0, 0), (0, 1), (2, 0)]);
        assert_eq!(window(3, 3), [(2, 1), (2, 2), (3, 0)]);
        assert_eq!(window(6, 10), [(3, 1)]);
        assert!(window(7, 10).is_empty());
        assert!(window(0, 0).is_empty());
        assert_eq!(transcript.position("c"), Some(2));
    }

    #[test]
    fn the_cache_is_a_shared_memo() {
        let cache = RenderCache::default();
        let clone = cache.clone();
        build(&mut cache.transcript(), &[("a", 1, 2)]);
        assert_eq!(clone.transcript().total(), 2);
        assert_eq!(cache, RenderCache::default());
    }
}
