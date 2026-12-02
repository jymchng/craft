//! Optional persistence of the composer's prompt history.
//!
//! The TUI performs no file I/O of its own. A host that wants the history to
//! survive restarts passes a [`PromptHistoryStore`] in
//! [`TuiOptions`](crate::TuiOptions): the entries it loads seed the history
//! at start-up, and every input the user submits afterwards is handed to
//! [`PromptHistoryStore::append`] by the event loop (on a blocking worker,
//! never on the render path). Entries carry the workspace and session they
//! were sent from, which is what history navigation (per workspace) and
//! Ctrl+R's scopes (session, workspace, all) filter on.

pub use crate::components::editor::HistoryEntry;

/// Where remembered prompts live between runs. Implemented by the host.
pub trait PromptHistoryStore: Send + Sync + std::fmt::Debug {
    /// The stored entries, oldest first. Called once when the TUI starts;
    /// only the newest entries the composer can hold are kept.
    fn load(&self) -> Vec<HistoryEntry>;

    /// Records one submitted input. Called from a blocking worker; failures
    /// are the store's to report (the TUI keeps the entry in memory either
    /// way).
    fn append(&self, entry: &HistoryEntry);
}
