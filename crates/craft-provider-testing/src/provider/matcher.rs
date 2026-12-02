//! Scenario matching: [`InvocationMatcher`] and the read-only [`InvocationView`] a
//! predicate sees.
//!
//! This is a deliberately small, provider-level matcher. It looks at what a
//! `Provider` receives (a normalised `ChatRequest`), not at HTTP requests; request
//! matching on the wire belongs to `MockedTransport`.

use std::fmt;
use std::sync::Arc;

use craft_provider::{CallContext, ChatRequest, ContentBlock, Role};

/// What a matcher predicate can inspect. Borrowed for the duration of the (short)
/// scenario-selection critical section.
#[derive(Debug, Clone, Copy)]
pub struct InvocationView<'a> {
    /// 0-based invocation index (arrival order at this provider since the last
    /// [`reset`](super::MockedProvider::reset)).
    pub index: u64,
    /// Whether this is a `stream()` call.
    pub streaming: bool,
    /// The request as received.
    pub request: &'a ChatRequest,
    /// The call context.
    pub context: &'a CallContext,
}

impl InvocationView<'_> {
    /// Concatenated text of the last `User` message, if any.
    #[must_use]
    pub fn last_user_text(&self) -> Option<String> {
        self.request
            .messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(craft_provider::Message::text)
    }

    /// Whether the last message carries tool results (the usual shape of an agent
    /// loop's second turn).
    #[must_use]
    pub fn last_message_is_tool_result(&self) -> bool {
        self.request.messages.last().is_some_and(|m| {
            m.role == Role::Tool
                || m.content
                    .iter()
                    .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
        })
    }
}

type Predicate = dyn Fn(&InvocationView<'_>) -> bool + Send + Sync;

#[derive(Clone)]
enum Pred {
    Model(String),
    LastUserContains(String),
    ToolsPresent,
    ToolNamed(String),
    LastIsToolResult(bool),
    Index(u64),
    Streaming(bool),
    Custom(Arc<Predicate>),
}

/// A conjunction of predicates over an invocation. An empty matcher matches every
/// invocation.
///
/// Predicates run **inside the provider's scenario-selection critical section**: keep
/// them fast, side-effect free and never call back into the same `MockedProvider`
/// (that would deadlock).
///
/// ```
/// use craft_provider_testing::provider::InvocationMatcher;
///
/// let m = InvocationMatcher::any().model("gpt-mock").last_user_message_contains("weather");
/// assert!(format!("{m:?}").contains("gpt-mock"));
/// ```
#[derive(Clone, Default)]
pub struct InvocationMatcher {
    preds: Vec<Pred>,
}

impl fmt::Debug for Pred {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Model(m) => write!(f, "model == {m:?}"),
            Self::LastUserContains(s) => write!(f, "last user message contains {s:?}"),
            Self::ToolsPresent => f.write_str("tools offered"),
            Self::ToolNamed(n) => write!(f, "tool {n:?} offered"),
            Self::LastIsToolResult(b) => write!(f, "last message is tool result == {b}"),
            Self::Index(i) => write!(f, "invocation index == {i}"),
            Self::Streaming(s) => write!(f, "streaming == {s}"),
            Self::Custom(_) => f.write_str("custom predicate"),
        }
    }
}

impl fmt::Debug for InvocationMatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(&self.preds).finish()
    }
}

impl InvocationMatcher {
    /// Matches every invocation.
    #[must_use]
    pub fn any() -> Self {
        Self::default()
    }

    /// Requires the request's model id to equal `model`.
    #[must_use]
    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.preds.push(Pred::Model(model.into()));
        self
    }

    /// Requires the last user message's text to contain `needle`.
    #[must_use]
    pub fn last_user_message_contains(mut self, needle: impl Into<String>) -> Self {
        self.preds.push(Pred::LastUserContains(needle.into()));
        self
    }

    /// Requires at least one tool definition in the request.
    #[must_use]
    pub fn tools_present(mut self) -> Self {
        self.preds.push(Pred::ToolsPresent);
        self
    }

    /// Requires a tool definition with this name.
    #[must_use]
    pub fn tool_named(mut self, name: impl Into<String>) -> Self {
        self.preds.push(Pred::ToolNamed(name.into()));
        self
    }

    /// Requires the last message to be (or not be) a tool-result message.
    #[must_use]
    pub fn last_message_is_tool_result(mut self, yes: bool) -> Self {
        self.preds.push(Pred::LastIsToolResult(yes));
        self
    }

    /// Requires this 0-based invocation index.
    #[must_use]
    pub fn invocation_index(mut self, index: u64) -> Self {
        self.preds.push(Pred::Index(index));
        self
    }

    /// Requires a streaming (`true`) or completion (`false`) call.
    #[must_use]
    pub fn streaming(mut self, streaming: bool) -> Self {
        self.preds.push(Pred::Streaming(streaming));
        self
    }

    /// Adds a custom predicate. See the type docs for the restrictions.
    #[must_use]
    pub fn custom(
        mut self,
        predicate: impl Fn(&InvocationView<'_>) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.preds.push(Pred::Custom(Arc::new(predicate)));
        self
    }

    /// Whether every predicate holds for `view`.
    #[must_use]
    pub fn matches(&self, view: &InvocationView<'_>) -> bool {
        self.preds.iter().all(|p| match p {
            Pred::Model(m) => view.request.model.as_str() == m,
            Pred::LastUserContains(s) => view.last_user_text().is_some_and(|t| t.contains(s)),
            Pred::ToolsPresent => !view.request.tools.is_empty(),
            Pred::ToolNamed(n) => view.request.tools.iter().any(|t| &t.name == n),
            Pred::LastIsToolResult(b) => view.last_message_is_tool_result() == *b,
            Pred::Index(i) => view.index == *i,
            Pred::Streaming(s) => view.streaming == *s,
            Pred::Custom(f) => f(view),
        })
    }
}
