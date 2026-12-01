//! Scenario definitions and their consumption state.
//!
//! See [`MockedProvider`](super::MockedProvider) for the selection and concurrency
//! semantics; this module only holds the data.

use std::sync::Arc;

use super::error::MockError;
use super::matcher::InvocationMatcher;
use super::response::MockResponse;
use super::script::MockStreamChunk;

/// What a scenario does when selected.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// A scripted answer; streamed form derived from it.
    Respond(MockResponse),
    /// An explicit stream script; `complete()` accumulates it.
    Script(Vec<MockStreamChunk>),
    /// A failure before any response begins.
    Fail(MockError),
}

/// A defined scenario (immutable once the provider is built).
#[derive(Debug)]
pub(crate) struct Scenario {
    pub matcher: InvocationMatcher,
    pub outcome: Arc<Outcome>,
    /// `None` repeats forever.
    pub times: Option<u32>,
    pub label: Option<String>,
}

/// Consumption state of one scenario (the only mutable part).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SlotState {
    pub consumed: u32,
}

impl Scenario {
    pub fn available(&self, slot: SlotState) -> bool {
        self.times.is_none_or(|t| slot.consumed < t)
    }
}

/// A snapshot of one scenario's consumption, for assertions and diagnostics.
///
/// ```
/// use craft_provider_testing::provider::MockedProvider;
///
/// let mock = MockedProvider::builder()
///     .scenario().label("first").respond_with_text("a")
///     .scenario().respond_with_text("b")
///     .build()
///     .unwrap();
/// let status = mock.scenario_status();
/// assert_eq!(status.len(), 2);
/// assert_eq!(status[0].label.as_deref(), Some("first"));
/// assert_eq!(status[0].consumed, 0);
/// assert_eq!(status[0].times, Some(1));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioStatus {
    /// Definition-order index.
    pub index: usize,
    /// Optional label.
    pub label: Option<String>,
    /// Times selected so far.
    pub consumed: u32,
    /// Total selections allowed (`None`: unlimited).
    pub times: Option<u32>,
}

impl ScenarioStatus {
    /// Whether the scenario has been used up (finite scenarios) or used at least once
    /// (unlimited scenarios).
    #[must_use]
    pub fn is_consumed(&self) -> bool {
        match self.times {
            Some(t) => self.consumed >= t,
            None => self.consumed > 0,
        }
    }
}
