//! Goldens: what the adapter made of a recorded conversation.
//!
//! A cassette holds the wire traffic. Its [`Golden`] (stored next to it as
//! `<scenario>.expected.json`) holds the other half of a reproducible test:
//!
//! * the normalised [`ChatRequest`] of every step, so an offline test can issue the
//!   very same calls again (and the mock then checks that the adapter still serialises
//!   them the way it did when the cassette was recorded);
//! * the normalised outcome of every step, the [`ChatResponse`] or the error kind, as
//!   the adapter produced it **live**. A replay must reproduce it exactly.
//!
//! [`GoldenRecorder`] builds a golden while a scenario runs (live or replayed);
//! [`Golden::replay`] runs the stored steps against any provider.
//!
//! # Normalisation
//!
//! The only field that differs between the live run and a replay is the request id
//! (the cassette stores a placeholder), so [`normalize_response`] replaces it with
//! [`REQUEST_ID_MARKER`] when present. Everything else, including response and
//! tool-call ids, is compared verbatim.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use craft_provider::{
    CallContext, ChatRequest, ChatResponse, Provider, ProviderError, ProviderResult,
    StreamAccumulator, StreamEvent,
};
use futures::StreamExt;
use serde::{Deserialize, Serialize};

use super::cassette::{CassetteError, parse_versioned, read_file, stable_json, write_file};
use super::sanitize::scrub_opaque_json;
use super::shape::run_length;

/// The golden format this crate reads and writes.
pub const GOLDEN_FORMAT_VERSION: u32 = 1;

/// What replaces a response's request id in a golden.
pub const REQUEST_ID_MARKER: &str = "<request-id>";

/// Which provider entry point a step used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallKind {
    /// `Provider::complete`.
    Complete,
    /// `Provider::stream`, accumulated.
    Stream,
}

/// The normalised result of one step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum GoldenOutcome {
    /// The call produced a response.
    Response {
        /// The response after [`normalize_response`].
        response: Box<ChatResponse>,
    },
    /// The call failed.
    Error {
        /// `ProviderErrorKind::label()`.
        kind: String,
        /// HTTP status, when the failure came from a response.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<u16>,
        /// Whether the error is retryable.
        retryable: bool,
    },
}

impl GoldenOutcome {
    /// Normalises a provider result.
    #[must_use]
    pub fn of(result: &ProviderResult<ChatResponse>) -> Self {
        match result {
            Ok(response) => Self::Response {
                response: Box::new(normalize_response(response.clone())),
            },
            Err(e) => Self::of_error(e),
        }
    }

    /// Normalises an error.
    #[must_use]
    pub fn of_error(error: &ProviderError) -> Self {
        Self::Error {
            kind: error.kind().label().to_owned(),
            status: error.status(),
            retryable: error.is_retryable(),
        }
    }

    /// The response, if the step succeeded.
    #[must_use]
    pub fn response(&self) -> Option<&ChatResponse> {
        match self {
            Self::Response { response } => Some(response),
            Self::Error { .. } => None,
        }
    }
}

/// Replaces the request id (a per-call value the cassette does not keep) by
/// [`REQUEST_ID_MARKER`]; an absent id stays absent.
#[must_use]
pub fn normalize_response(mut response: ChatResponse) -> ChatResponse {
    if response.request_id.is_some() {
        response.request_id = Some(REQUEST_ID_MARKER.to_owned());
    }
    response
}

/// The kind of a stream event, as written in goldens.
#[must_use]
pub fn event_kind(event: &StreamEvent) -> &'static str {
    match event {
        StreamEvent::Start { .. } => "start",
        StreamEvent::TextDelta { .. } => "text_delta",
        StreamEvent::ToolCallDelta { .. } => "tool_call_delta",
        StreamEvent::ReasoningSummaryDelta { .. } => "reasoning_delta",
        StreamEvent::Usage(_) => "usage",
        StreamEvent::ProviderMetadata(_) => "provider_metadata",
        StreamEvent::Finish { .. } => "finish",
        StreamEvent::Error(_) => "error",
    }
}

/// The run-length encoded kinds of a stream's events, for example
/// `["start", "usage", "text_delta x3", "usage", "finish"]`.
#[must_use]
pub fn event_kinds(events: &[StreamEvent]) -> Vec<String> {
    run_length(events.iter().map(|e| event_kind(e).to_owned()))
}

/// One provider call of a scenario.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoldenStep {
    /// Entry point used.
    pub call: CallKind,
    /// The normalised request.
    pub request: ChatRequest,
    /// The normalised outcome.
    pub outcome: GoldenOutcome,
    /// For streamed steps: [`event_kinds`] of the events received before the stream
    /// ended. Empty for `complete` and for streams that failed to open.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
}

/// The steps of one scenario and their outcomes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Golden {
    /// Always [`GOLDEN_FORMAT_VERSION`].
    pub format_version: u32,
    /// Scenario name (matches the cassette's).
    pub scenario: String,
    /// Steps in order.
    pub steps: Vec<GoldenStep>,
}

impl Golden {
    /// The stable on-disk text (pretty, sorted keys, trailing newline).
    ///
    /// # Errors
    /// [`CassetteError::Malformed`] when serialisation fails (not expected).
    pub fn to_json(&self) -> Result<String, CassetteError> {
        stable_json(self)
    }

    /// Parses the on-disk text.
    ///
    /// # Errors
    /// [`CassetteError::UnsupportedVersion`] or [`CassetteError::Malformed`].
    pub fn from_json(text: &str) -> Result<Self, CassetteError> {
        parse_versioned(text, GOLDEN_FORMAT_VERSION)
    }

    /// Loads a golden file.
    ///
    /// # Errors
    /// See [`from_json`](Self::from_json); plus [`CassetteError::Io`].
    pub fn load(path: impl AsRef<Path>) -> Result<Self, CassetteError> {
        Self::from_json(&read_file(path.as_ref())?)
    }

    /// Writes the golden, creating parent directories.
    ///
    /// # Errors
    /// [`CassetteError::Io`].
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), CassetteError> {
        write_file(path.as_ref(), &self.to_json()?)
    }

    /// Issues every stored step against `provider`, in order, and returns what
    /// happened in the same form. Comparing the result with `self` is the replay
    /// assertion.
    pub async fn replay(&self, provider: Arc<dyn Provider>) -> Golden {
        let recorder = GoldenRecorder::new(provider);
        let ctx = CallContext::new();
        for step in &self.steps {
            match step.call {
                CallKind::Complete => {
                    let _ = recorder.complete(step.request.clone(), &ctx).await;
                }
                CallKind::Stream => {
                    let _ = recorder.stream(step.request.clone(), &ctx).await;
                }
            }
        }
        recorder.finish(self.scenario.clone())
    }
}

/// What a streamed step produced.
#[derive(Debug)]
pub struct StreamRun {
    /// Events received before the stream ended or failed.
    pub events: Vec<StreamEvent>,
    /// The accumulated response, or the failure.
    pub result: ProviderResult<ChatResponse>,
}

/// Runs provider calls and writes down each one as a [`GoldenStep`].
///
/// The recorder does not interpret or retry anything: results are returned to the
/// caller exactly as the provider produced them.
#[derive(Debug)]
pub struct GoldenRecorder {
    provider: Arc<dyn Provider>,
    steps: Mutex<Vec<GoldenStep>>,
}

impl GoldenRecorder {
    /// Records calls made through `provider`.
    #[must_use]
    pub fn new(provider: Arc<dyn Provider>) -> Self {
        Self {
            provider,
            steps: Mutex::new(Vec::new()),
        }
    }

    /// The provider calls go to.
    #[must_use]
    pub fn provider(&self) -> &Arc<dyn Provider> {
        &self.provider
    }

    fn push(&self, step: GoldenStep) {
        self.steps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(step);
    }

    /// `Provider::complete`, recorded.
    ///
    /// # Errors
    /// Whatever the provider returns.
    pub async fn complete(
        &self,
        request: ChatRequest,
        ctx: &CallContext,
    ) -> ProviderResult<ChatResponse> {
        let result = self.provider.complete(request.clone(), ctx).await;
        self.push(GoldenStep {
            call: CallKind::Complete,
            request,
            outcome: GoldenOutcome::of(&result),
            events: Vec::new(),
        });
        result
    }

    /// `Provider::stream`, read to the end and accumulated, recorded.
    pub async fn stream(&self, request: ChatRequest, ctx: &CallContext) -> StreamRun {
        let mut events = Vec::new();
        let result = match self.provider.stream(request.clone(), ctx).await {
            Err(e) => Err(e),
            Ok(mut stream) => {
                let mut acc = StreamAccumulator::new();
                let mut failure = None;
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(event) => {
                            events.push(event.clone());
                            if let Err(e) = acc.push(event) {
                                failure = Some(e);
                                break;
                            }
                        }
                        Err(e) => {
                            failure = Some(e);
                            break;
                        }
                    }
                }
                match failure {
                    Some(e) => Err(e),
                    None => acc.finish(),
                }
            }
        };
        self.push(GoldenStep {
            call: CallKind::Stream,
            request,
            outcome: GoldenOutcome::of(&result),
            events: event_kinds(&events),
        });
        StreamRun { events, result }
    }

    /// Number of steps recorded so far.
    #[must_use]
    pub fn step_count(&self) -> usize {
        self.steps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The golden of everything recorded so far, with opaque tokens scrubbed exactly as
    /// the cassette's are ([`scrub_opaque`](super::sanitize::scrub_opaque)): a
    /// signature that the live run saw verbatim is stored as the same placeholder the
    /// replay will see.
    #[must_use]
    pub fn finish(&self, scenario: impl Into<String>) -> Golden {
        scrub(Golden {
            format_version: GOLDEN_FORMAT_VERSION,
            scenario: scenario.into(),
            steps: self
                .steps
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        })
    }
}

fn scrub(golden: Golden) -> Golden {
    let Ok(mut value) = serde_json::to_value(&golden) else {
        return golden;
    };
    if scrub_opaque_json(&mut value) == 0 {
        return golden;
    }
    // Only string contents changed, so the document still has the golden's shape.
    serde_json::from_value(value).unwrap_or(golden)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{MockError, MockResponse, MockStreamChunk, MockedProvider};
    use craft_domain::names::ModelId;
    use craft_provider::Message;

    fn request(text: &str) -> ChatRequest {
        ChatRequest::new(
            ModelId::new("mock-model").unwrap(),
            vec![Message::user(text)],
        )
    }

    fn mock() -> MockedProvider {
        MockedProvider::builder()
            .scenario()
            .respond_with(
                MockResponse::text("hello")
                    .chunk_size(2)
                    .request_id("live-1"),
            )
            .scenario()
            .fail_with(MockError::RateLimited { retry_after: None })
            .scenario()
            .stream_chunks([
                MockStreamChunk::text("par"),
                MockStreamChunk::error(MockError::StreamInterrupted),
            ])
            .build()
            .unwrap()
    }

    async fn run(provider: Arc<dyn Provider>) -> Golden {
        let rec = GoldenRecorder::new(provider);
        let ctx = CallContext::new();
        let s = rec.stream(request("a"), &ctx).await;
        assert_eq!(s.result.unwrap().text(), "hello");
        assert!(rec.complete(request("b"), &ctx).await.is_err());
        let s = rec.stream(request("c"), &ctx).await;
        assert!(s.result.is_err());
        assert_eq!(s.events.len(), 2, "start and the partial text");
        rec.finish("unit")
    }

    #[tokio::test]
    async fn steps_record_requests_outcomes_and_event_kinds() {
        let golden = run(Arc::new(mock())).await;
        assert_eq!(golden.steps.len(), 3);
        assert_eq!(golden.steps[0].call, CallKind::Stream);
        assert_eq!(
            golden.steps[0].events,
            ["start", "text_delta x3", "usage", "finish"]
        );
        let response = golden.steps[0].outcome.response().unwrap();
        assert_eq!(response.request_id.as_deref(), Some(REQUEST_ID_MARKER));
        assert_eq!(
            golden.steps[1].outcome,
            GoldenOutcome::Error {
                kind: "rate_limited".into(),
                status: Some(429),
                retryable: true
            }
        );
        assert_eq!(golden.steps[2].events, ["start", "text_delta"]);

        let text = golden.to_json().unwrap();
        assert_eq!(Golden::from_json(&text).unwrap(), golden);
        assert!(matches!(
            Golden::from_json(&text.replace("\"format_version\": 1", "\"format_version\": 9")),
            Err(CassetteError::UnsupportedVersion { found: 9, .. })
        ));
    }

    #[tokio::test]
    async fn replaying_a_golden_against_the_same_behaviour_reproduces_it() {
        let golden = run(Arc::new(mock())).await;
        let again = golden.replay(Arc::new(mock())).await;
        assert_eq!(again, golden);
        // A provider that behaves differently does not.
        let other = MockedProvider::builder()
            .respond_with_text("different")
            .build()
            .unwrap();
        assert_ne!(golden.replay(Arc::new(other)).await, golden);
    }
}
