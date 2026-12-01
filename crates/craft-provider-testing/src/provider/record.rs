//! Invocation recording and diagnostics.
//!
//! Every `complete()` and `stream()` call on a [`MockedProvider`](super::MockedProvider)
//! is recorded as an [`Invocation`], including calls rejected before reaching a
//! scenario (unsupported capability, invalid request, cancelled context).
//!
//! # Privacy
//!
//! Prompts and tool arguments routinely contain user data. `Debug`/`Display` of
//! [`Invocation`] and the provider's [`Diagnostics`] therefore print **structure only**
//! (roles, counts, tool names, outcome kinds). Content appears only after an explicit
//! `.with_content()`, and is then passed through a [`Redactor`] (literal secrets and
//! token formats) and truncated. The `request` field is public data for assertions;
//! printing it with `{:?}` is the caller's choice.

use std::fmt::{self, Write as _};

use craft_domain::names::{ModelId, ProviderId};
use craft_observability::Redactor;
use craft_provider::router::request_chars;
use craft_provider::{
    CallContext, ChatRequest, ChatResponse, ContentBlock, GenerationParams, ProviderError,
    RouteHints, StreamEvent,
};
use tokio_util::sync::CancellationToken;

/// Which scenario served an invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioSelection {
    /// The `index`-th defined scenario (0-based, in definition order).
    Scenario {
        /// Definition-order index.
        index: usize,
        /// The scenario's label, if it has one.
        label: Option<String>,
    },
    /// The fallback (default) response.
    Fallback,
    /// No scenario matched and there is no fallback; the call failed with the
    /// exhaustion error.
    Exhausted,
    /// The call was rejected before scenario selection (unsupported capability,
    /// invalid request, unknown model with `strict_models`, context window, cancelled
    /// or expired context). No scenario was consumed.
    Rejected,
}

/// The `CallContext` fields worth recording (the cancellation token itself is not).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvocationContext {
    /// `CallContext::invocation_id`.
    pub invocation_id: Option<String>,
    /// `CallContext::correlation_id`.
    pub correlation_id: Option<String>,
    /// `CallContext::trace_id`.
    pub trace_id: Option<String>,
    /// `CallContext::attempt` (set by the router).
    pub attempt: u32,
    /// Whether the call carried a deadline.
    pub had_deadline: bool,
    /// Routing hints.
    pub route: RouteHints,
}

impl InvocationContext {
    pub(crate) fn from_ctx(ctx: &CallContext) -> Self {
        Self {
            invocation_id: ctx.invocation_id.clone(),
            correlation_id: ctx.correlation_id.clone(),
            trace_id: ctx.trace_id.clone(),
            attempt: ctx.attempt,
            had_deadline: ctx.deadline.is_some(),
            route: ctx.route.clone(),
        }
    }
}

/// How a streamed invocation ended (or has not yet).
#[derive(Debug, Clone, PartialEq)]
pub enum StreamStatus {
    /// The consumer is still reading.
    InProgress,
    /// A `Finish` event was delivered.
    Finished,
    /// An `Err` item was delivered.
    Failed(ProviderError),
    /// The stream ended without a `Finish` (a scripted `truncate`).
    Truncated,
    /// The consumer dropped the stream, called `cancel()`, or the call's
    /// cancellation token fired before the stream finished.
    Cancelled,
}

/// What a streamed invocation delivered.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamRecord {
    /// Terminal status.
    pub status: StreamStatus,
    /// Every item delivered to the consumer, in order (`Err` items as
    /// [`StreamEvent::Error`]).
    pub events: Vec<StreamEvent>,
}

/// The result of an invocation.
#[derive(Debug, Clone, PartialEq)]
pub enum InvocationOutcome {
    /// Selected but not yet finished (a `complete()` still awaiting its latency).
    Pending,
    /// `complete()` returned this response.
    Response(Box<ChatResponse>),
    /// `complete()` or `stream()` failed before any stream began.
    Error(ProviderError),
    /// `stream()` returned a stream; see the record for what it delivered.
    Stream(StreamRecord),
}

/// One recorded provider call.
///
/// ```
/// use craft_provider::{CallContext, ChatRequest, Message, Provider};
/// use craft_domain::names::ModelId;
/// use craft_provider_testing::provider::MockedProvider;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let mock = MockedProvider::builder().respond_with_text("hi").build().unwrap();
/// let req = ChatRequest::new(ModelId::new("mock-model").unwrap(), vec![Message::user("secret prompt")]);
/// mock.complete(req, &CallContext::new()).await.unwrap();
///
/// let inv = mock.last_invocation().unwrap();
/// assert_eq!(inv.index, 0);
/// assert!(!inv.streaming);
/// // Diagnostics never print the prompt unless asked.
/// assert!(!inv.display().to_string().contains("secret prompt"));
/// assert!(inv.display().with_content().to_string().contains("secret prompt"));
/// # }
/// ```
#[derive(Clone, PartialEq)]
pub struct Invocation {
    /// 0-based arrival order at this provider.
    pub index: u64,
    /// The provider's id.
    pub provider_id: ProviderId,
    /// The requested model.
    pub model: ModelId,
    /// Whether the call was `stream()`.
    pub streaming: bool,
    /// The request exactly as received (messages, tools, tool choice, response
    /// format, caller metadata).
    pub request: ChatRequest,
    /// The request's generation parameters with the provider's defaults filled in
    /// where the request left them unset.
    pub effective_params: GenerationParams,
    /// Recorded `CallContext` fields.
    pub context: InvocationContext,
    /// Which scenario served the call.
    pub scenario: ScenarioSelection,
    /// The result.
    pub outcome: InvocationOutcome,
}

impl Invocation {
    /// Tool names offered in the request.
    #[must_use]
    pub fn tool_names(&self) -> Vec<&str> {
        self.request.tools.iter().map(|t| t.name.as_str()).collect()
    }

    /// Text of the last user message, if any.
    #[must_use]
    pub fn last_user_text(&self) -> Option<String> {
        self.request
            .messages
            .iter()
            .rev()
            .find(|m| m.role == craft_provider::Role::User)
            .map(craft_provider::Message::text)
    }

    /// The error, when the call failed (a failed stream counts).
    #[must_use]
    pub fn error(&self) -> Option<&ProviderError> {
        match &self.outcome {
            InvocationOutcome::Error(e) => Some(e),
            InvocationOutcome::Stream(StreamRecord {
                status: StreamStatus::Failed(e),
                ..
            }) => Some(e),
            _ => None,
        }
    }

    /// The `complete()` response, when there is one.
    #[must_use]
    pub fn response(&self) -> Option<&ChatResponse> {
        match &self.outcome {
            InvocationOutcome::Response(r) => Some(r),
            _ => None,
        }
    }

    /// The stream record, when the call was a successfully started `stream()`.
    #[must_use]
    pub fn stream_record(&self) -> Option<&StreamRecord> {
        match &self.outcome {
            InvocationOutcome::Stream(s) => Some(s),
            _ => None,
        }
    }

    /// A content-free `Display` adapter. Call [`InvocationDisplay::with_content`] to
    /// include redacted content.
    #[must_use]
    pub fn display(&self) -> InvocationDisplay<'_> {
        InvocationDisplay {
            inv: self,
            content: false,
            redactor: None,
        }
    }
}

impl fmt::Debug for Invocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.display(), f)
    }
}

/// `Display` adapter for an [`Invocation`]; content-free unless
/// [`with_content`](Self::with_content) is called.
#[derive(Debug, Clone, Copy)]
pub struct InvocationDisplay<'a> {
    inv: &'a Invocation,
    content: bool,
    redactor: Option<&'a Redactor>,
}

/// Longest content excerpt printed per block.
const EXCERPT_CHARS: usize = 200;

impl<'a> InvocationDisplay<'a> {
    /// Includes message content, redacted and truncated.
    #[must_use]
    pub fn with_content(mut self) -> Self {
        self.content = true;
        self
    }

    /// Uses this redactor for content (default: the built-in rules).
    #[must_use]
    pub fn with_redactor(mut self, redactor: &'a Redactor) -> Self {
        self.redactor = Some(redactor);
        self
    }
}

fn outcome_summary(o: &InvocationOutcome) -> String {
    match o {
        InvocationOutcome::Pending => "pending".to_owned(),
        InvocationOutcome::Response(r) => format!(
            "response(finish={:?}, blocks={}, tool_calls={})",
            r.finish_reason,
            r.content.len(),
            r.tool_calls().len()
        ),
        InvocationOutcome::Error(e) => format!("error({})", e.kind().label()),
        InvocationOutcome::Stream(s) => {
            let status = match &s.status {
                StreamStatus::InProgress => "in_progress".to_owned(),
                StreamStatus::Finished => "finished".to_owned(),
                StreamStatus::Failed(e) => format!("failed({})", e.kind().label()),
                StreamStatus::Truncated => "truncated".to_owned(),
                StreamStatus::Cancelled => "cancelled".to_owned(),
            };
            format!("stream({status}, events={})", s.events.len())
        }
    }
}

fn excerpt(s: &str) -> String {
    let mut out: String = s.chars().take(EXCERPT_CHARS).collect();
    if s.chars().count() > EXCERPT_CHARS {
        out.push('…');
    }
    out
}

impl fmt::Display for InvocationDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inv = self.inv;
        let roles: Vec<String> = inv
            .request
            .messages
            .iter()
            .map(|m| format!("{:?}", m.role).to_lowercase())
            .collect();
        write!(
            f,
            "#{} provider={} model={} {} messages=[{}] chars={} tools=[{}] scenario={} outcome={}",
            inv.index,
            inv.provider_id,
            inv.model,
            if inv.streaming { "stream" } else { "complete" },
            roles.join(","),
            request_chars(&inv.request),
            inv.tool_names().join(","),
            match &inv.scenario {
                ScenarioSelection::Scenario { index, label: None } => format!("#{index}"),
                ScenarioSelection::Scenario {
                    index,
                    label: Some(l),
                } => format!("#{index}({l})"),
                ScenarioSelection::Fallback => "fallback".to_owned(),
                ScenarioSelection::Exhausted => "exhausted".to_owned(),
                ScenarioSelection::Rejected => "rejected".to_owned(),
            },
            outcome_summary(&inv.outcome),
        )?;
        if !self.content {
            return Ok(());
        }
        let local;
        let redactor = match self.redactor {
            Some(r) => r,
            None => match Redactor::new() {
                Ok(r) => {
                    local = r;
                    &local
                }
                Err(_) => return write!(f, "\n  <content withheld: redactor unavailable>"),
            },
        };
        let mut body = String::new();
        if let Some(sys) = &inv.request.system {
            let _ = write!(body, "\n  [system] {}", excerpt(&redactor.redact_str(sys)));
        }
        for m in &inv.request.messages {
            for b in &m.content {
                let role = format!("{:?}", m.role).to_lowercase();
                match b {
                    ContentBlock::Text { text } => {
                        let _ =
                            write!(body, "\n  [{role}] {}", excerpt(&redactor.redact_str(text)));
                    }
                    ContentBlock::ToolCall {
                        id,
                        name,
                        arguments,
                    } => {
                        let args = redactor.redact_value(arguments).to_string();
                        let _ = write!(
                            body,
                            "\n  [{role}] tool_call {id} {name}({})",
                            excerpt(&args)
                        );
                    }
                    ContentBlock::ToolResult {
                        id,
                        content,
                        is_error,
                    } => {
                        let _ = write!(
                            body,
                            "\n  [{role}] tool_result {id} error={is_error}: {}",
                            excerpt(&redactor.redact_str(content))
                        );
                    }
                    ContentBlock::Image { .. } => {
                        let _ = write!(body, "\n  [{role}] <image>");
                    }
                    ContentBlock::Reasoning { text, .. } => {
                        let _ = write!(
                            body,
                            "\n  [{role}] <reasoning {} chars>",
                            text.chars().count()
                        );
                    }
                }
            }
        }
        f.write_str(&body)
    }
}

/// A failed expectation, returned by the `check_*` methods. Content-free.
///
/// ```
/// use craft_provider_testing::provider::MockedProvider;
///
/// let mock = MockedProvider::builder().respond_with_text("x").build().unwrap();
/// let err = mock.check_invocation_count(2).unwrap_err();
/// assert!(err.to_string().contains("expected 2"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockAssertionError {
    /// What was expected.
    pub expectation: String,
    /// What was observed (summaries only, never prompt content).
    pub observed: String,
}

impl fmt::Display for MockAssertionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MockedProvider expectation failed: {}\n  observed: {}",
            self.expectation, self.observed
        )
    }
}

impl std::error::Error for MockAssertionError {}

/// An invocation plus the token that decides whether an unfinished stream was
/// cancelled. Internal storage form.
#[derive(Debug, Clone)]
pub(crate) struct Stored {
    pub inv: Invocation,
    pub stream_token: Option<CancellationToken>,
}

impl Stored {
    /// The public view: an unfinished stream whose token fired is `Cancelled`.
    pub fn snapshot(&self) -> Invocation {
        let mut inv = self.inv.clone();
        if let (InvocationOutcome::Stream(s), Some(t)) = (&mut inv.outcome, &self.stream_token)
            && s.status == StreamStatus::InProgress
            && t.is_cancelled()
        {
            s.status = StreamStatus::Cancelled;
        }
        inv
    }
}
