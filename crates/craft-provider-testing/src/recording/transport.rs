//! [`RecordingTransport`]: an [`HttpTransport`] that tees real traffic into a cassette.
//!
//! # Contract
//!
//! * **Transparent.** The wrapped transport's results are returned unchanged: status,
//!   headers, every body chunk with its boundaries, and every error. Cancellation,
//!   timeouts and deadlines are the wrapped transport's business and behave exactly as
//!   without the recorder.
//! * **Never buffers the stream.** Each body chunk is copied into the recording and
//!   handed on in the same poll; the consumer sees chunks at the pace the network
//!   delivers them.
//! * **Sanitised at capture.** Credential header values never enter the recorder's
//!   memory (see [`sanitize`](super::sanitize)); the content pass runs when a cassette
//!   is taken.
//! * **Ordered.** Exchanges are numbered in the order `send` is called, under one short
//!   `std::sync::Mutex` critical section that is never held across an `.await`.
//! * **Bounded.** At most [`DEFAULT_MAX_BODY_BYTES`] of each body are kept (the stream
//!   itself is still passed on in full); a longer body is flagged `body_truncated`.
//!
//! # Ownership and lifecycle
//!
//! The recorder spawns nothing. A recording body lives inside the response the caller
//! owns: dropping it (a cancellation, or an adapter that has seen the stream's terminal
//! event) drops the wrapped body, hence releases the connection, and marks the exchange
//! [`StreamEnd::Dropped`]. [`in_flight`](RecordingTransport::in_flight) tells whether
//! bodies are still open, so a test can assert that everything ended before it takes
//! the cassette.

use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use async_trait::async_trait;
use bytes::Bytes;
use craft_observability::{RedactionError, Redactor};
use craft_provider::{
    BodyStream, CallContext, HttpRequest, HttpResponse, HttpTransport, RequestBody, TransportError,
};
use futures::Stream;
use serde_json::Value;
use tokio::time::Instant;

use super::cassette::{
    Cassette, CassetteMeta, Chunk, Exchange, ExchangeMeta, RecordedBody, RecordedHttpRequest,
    RecordedRequestBody, RecordedResponse, StreamEnd, TransportErrorKind,
};
use super::sanitize;

/// Bytes of one response body the recorder keeps by default (8 MiB).
pub const DEFAULT_MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
enum Progress {
    /// `send` has not returned yet.
    Pending,
    /// The call failed before a response head.
    Failed(TransportErrorKind),
    /// A head arrived; the body is streaming or has ended.
    Head {
        status: u16,
        headers: std::collections::BTreeMap<String, String>,
        dropped_headers: Vec<String>,
        chunks: Vec<(Bytes, u64)>,
        kept_bytes: usize,
        total_bytes: u64,
        truncated: bool,
        end: Option<StreamEnd>,
    },
}

#[derive(Debug)]
struct Slot {
    request: RecordedHttpRequest,
    started: Instant,
    head_ms: u64,
    total_ms: u64,
    progress: Progress,
}

#[derive(Debug, Default)]
struct State {
    slots: Vec<Slot>,
}

struct Shared {
    state: Mutex<State>,
    redactor: Arc<Redactor>,
    max_body_bytes: usize,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock cannot leave a slot half-written in a way that
        // matters to a test double: recover instead of poisoning every later test step.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Wraps a transport and records every exchange. Cheap to clone; clones share the
/// recording, so keep one clone to take the cassette after handing another to an
/// adapter.
///
/// ```
/// use std::sync::Arc;
/// use craft_provider::{CallContext, HttpRequest, HttpTransport};
/// use craft_provider_testing::recording::{CassetteMeta, RecordingTransport};
/// use craft_provider_testing::transport::MockedTransport;
/// use serde_json::json;
/// use url::Url;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// // Any transport can be recorded; live tests wrap `ReqwestTransport`.
/// let inner = MockedTransport::builder().respond_with_json(200, json!({"ok": true})).build();
/// let recorder = RecordingTransport::new(Arc::new(inner)).unwrap();
///
/// let req = HttpRequest::post_json(
///     Url::parse("https://api.example.test/v1/messages").unwrap(),
///     json!({"model": "m"}),
/// )
/// .with_header("x-api-key", "dummy-api-key-for-tests");
/// let resp = recorder.send(req, &CallContext::new()).await.unwrap();
/// let _ = resp.collect_body(1024).await.unwrap();
///
/// let cassette = recorder.cassette(CassetteMeta::synthetic("doc", "anthropic", "m"));
/// assert_eq!(cassette.len(), 1);
/// assert_eq!(cassette.exchanges[0].request.path, "/v1/messages");
/// assert!(!cassette.to_json().unwrap().contains("dummy-api-key-for-tests"));
/// # }
/// ```
#[derive(Clone)]
pub struct RecordingTransport {
    inner: Arc<dyn HttpTransport>,
    shared: Arc<Shared>,
}

impl fmt::Debug for RecordingTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordingTransport")
            .field("inner", &self.inner)
            .field("exchanges", &self.exchange_count())
            .finish_non_exhaustive()
    }
}

impl RecordingTransport {
    /// Records everything sent through `inner`, redacting with the built-in secret
    /// formats.
    ///
    /// # Errors
    /// The built-in redaction rules could not be initialised. The recorder refuses to
    /// work without its content pass rather than record unredacted bodies.
    pub fn new(inner: Arc<dyn HttpTransport>) -> Result<Self, RedactionError> {
        Ok(Self::with_redactor(inner, Arc::new(Redactor::new()?)))
    }

    /// As [`new`](Self::new) with a caller-supplied redactor (for example one that
    /// already knows the session's secrets).
    #[must_use]
    pub fn with_redactor(inner: Arc<dyn HttpTransport>, redactor: Arc<Redactor>) -> Self {
        Self {
            inner,
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                redactor,
                max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            }),
        }
    }

    /// Sets how many bytes of each response body are kept (default
    /// [`DEFAULT_MAX_BODY_BYTES`]). Call it before recording: it starts a fresh
    /// recording.
    #[must_use]
    pub fn max_body_bytes(mut self, bytes: usize) -> Self {
        self.shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            redactor: Arc::clone(&self.shared.redactor),
            max_body_bytes: bytes,
        });
        self
    }

    /// Registers a literal secret (the API key used for the recording) so the content
    /// pass scrubs it wherever it appears. Returns `false` when the redactor refuses it
    /// (shorter than `craft_observability::MIN_LITERAL_SECRET_LEN`); the key is still
    /// never recorded as a header value.
    pub fn register_secret(&self, secret: &str) -> bool {
        self.shared.redactor.register_secret(secret)
    }

    /// The redactor of the content pass.
    #[must_use]
    pub fn redactor(&self) -> &Arc<Redactor> {
        &self.shared.redactor
    }

    /// Number of requests sent so far.
    #[must_use]
    pub fn exchange_count(&self) -> usize {
        self.shared.lock().slots.len()
    }

    /// Exchanges whose call has not returned or whose body is still open.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.shared
            .lock()
            .slots
            .iter()
            .filter(|s| match &s.progress {
                Progress::Pending => true,
                Progress::Failed(_) => false,
                Progress::Head { end, .. } => end.is_none(),
            })
            .count()
    }

    /// How the body of exchange `index` ended; `None` while it is open, when the call
    /// failed before a head, or when there is no such exchange.
    #[must_use]
    pub fn stream_end(&self, index: usize) -> Option<StreamEnd> {
        match self.shared.lock().slots.get(index).map(|s| &s.progress) {
            Some(Progress::Head { end, .. }) => *end,
            _ => None,
        }
    }

    /// Forgets everything recorded so far.
    pub fn clear(&self) {
        self.shared.lock().slots.clear();
    }

    /// A sanitised, redacted cassette of everything recorded so far.
    ///
    /// An exchange that is still in flight is included as far as it got: a pending call
    /// as a `cancelled` transport error, an open body as [`StreamEnd::Dropped`]. Check
    /// [`in_flight`](Self::in_flight) first when that matters.
    #[must_use]
    pub fn cassette(&self, meta: CassetteMeta) -> Cassette {
        let mut cassette = Cassette::new(meta);
        {
            let state = self.shared.lock();
            cassette.exchanges = state.slots.iter().map(exchange_of).collect();
        }
        sanitize::redact(&mut cassette, &self.shared.redactor);
        cassette
    }
}

fn request_of(req: &HttpRequest) -> RecordedHttpRequest {
    let body = match &req.body {
        RequestBody::Empty => RecordedRequestBody::Empty,
        RequestBody::Json(v) => RecordedRequestBody::Json { json: v.clone() },
        RequestBody::Bytes(b) => match serde_json::from_slice::<Value>(b) {
            Ok(json) => RecordedRequestBody::Json { json },
            Err(_) => match std::str::from_utf8(b) {
                Ok(text) => RecordedRequestBody::Text {
                    text: text.to_owned(),
                },
                Err(_) => {
                    let c = Chunk::from_bytes(b, 0);
                    RecordedRequestBody::Base64 {
                        base64: c.base64.unwrap_or_default(),
                    }
                }
            },
        },
    };
    RecordedHttpRequest {
        method: req.method.as_str().to_owned(),
        path: req.url.path().to_owned(),
        query: sanitize::query(&req.url),
        headers: sanitize::request_headers(&req.headers),
        body,
    }
}

fn is_json_content_type(headers: &std::collections::BTreeMap<String, String>) -> bool {
    headers
        .get("content-type")
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("json"))
}

fn is_event_stream(headers: &std::collections::BTreeMap<String, String>) -> bool {
    headers
        .get("content-type")
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"))
}

/// Chooses the most reviewable faithful representation of a body.
fn body_of(
    headers: &std::collections::BTreeMap<String, String>,
    chunks: &[(Bytes, u64)],
    end: StreamEnd,
    truncated: bool,
) -> RecordedBody {
    let as_chunks = || RecordedBody::Chunks {
        chunks: chunks
            .iter()
            .map(|(b, delay)| Chunk::from_bytes(b, *delay))
            .collect(),
        end,
    };
    // Anything that streamed, failed or was cut keeps its chunks: boundaries and the
    // ending are the point of the recording.
    if end != StreamEnd::Clean || truncated || is_event_stream(headers) {
        return as_chunks();
    }
    if chunks.is_empty() {
        return RecordedBody::Empty;
    }
    let mut all = Vec::new();
    for (b, _) in chunks {
        all.extend_from_slice(b);
    }
    if is_json_content_type(headers)
        && let Ok(json) = serde_json::from_slice::<Value>(&all)
    {
        return RecordedBody::Json { json };
    }
    match String::from_utf8(all) {
        Ok(text) => RecordedBody::Text { text },
        Err(_) => as_chunks(),
    }
}

fn exchange_of(slot: &Slot) -> Exchange {
    let (response, meta) = match &slot.progress {
        Progress::Pending => (
            RecordedResponse::TransportError {
                error: TransportErrorKind::Cancelled,
            },
            ExchangeMeta::default(),
        ),
        Progress::Failed(kind) => (
            RecordedResponse::TransportError { error: *kind },
            ExchangeMeta {
                head_ms: slot.head_ms,
                total_ms: slot.total_ms,
                ..ExchangeMeta::default()
            },
        ),
        Progress::Head {
            status,
            headers,
            dropped_headers,
            chunks,
            total_bytes,
            truncated,
            end,
            ..
        } => {
            let end = end.unwrap_or(StreamEnd::Dropped);
            (
                RecordedResponse::Http {
                    status: *status,
                    headers: headers.clone(),
                    body: body_of(headers, chunks, end, *truncated),
                },
                ExchangeMeta {
                    head_ms: slot.head_ms,
                    total_ms: slot.total_ms,
                    body_bytes: *total_bytes,
                    dropped_response_headers: dropped_headers.clone(),
                    body_truncated: *truncated,
                    ..ExchangeMeta::default()
                },
            )
        }
    };
    Exchange {
        request: slot.request.clone(),
        response,
        meta,
    }
}

fn millis_since(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The pass-through body. Every poll result of the wrapped body is recorded and
/// returned as is.
struct RecordingBody {
    inner: BodyStream,
    shared: Arc<Shared>,
    index: usize,
    last: Instant,
    finished: bool,
}

impl RecordingBody {
    fn finish(&mut self, end: StreamEnd) {
        if self.finished {
            return;
        }
        self.finished = true;
        let mut state = self.shared.lock();
        if let Some(slot) = state.slots.get_mut(self.index) {
            slot.total_ms = millis_since(slot.started);
            if let Progress::Head { end: e, .. } = &mut slot.progress {
                *e = Some(end);
            }
        }
    }
}

impl Stream for RecordingBody {
    type Item = Result<Bytes, TransportError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.finished {
            return Poll::Ready(None);
        }
        let item = match self.inner.as_mut().poll_next(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(item) => item,
        };
        match &item {
            Some(Ok(bytes)) => {
                let delay = millis_since(self.last);
                self.last = Instant::now();
                let limit = self.shared.max_body_bytes;
                let mut state = self.shared.lock();
                if let Some(Slot {
                    progress:
                        Progress::Head {
                            chunks,
                            kept_bytes,
                            total_bytes,
                            truncated,
                            ..
                        },
                    ..
                }) = state.slots.get_mut(self.index)
                {
                    *total_bytes += bytes.len() as u64;
                    if *kept_bytes + bytes.len() <= limit {
                        *kept_bytes += bytes.len();
                        chunks.push((bytes.clone(), delay));
                    } else {
                        *truncated = true;
                    }
                }
            }
            Some(Err(e)) => self.finish(StreamEnd::Error(TransportErrorKind::of(e))),
            None => self.finish(StreamEnd::Clean),
        }
        Poll::Ready(item)
    }
}

impl Drop for RecordingBody {
    fn drop(&mut self) {
        // Dropped before the end: the consumer cancelled. The wrapped body is dropped
        // with us, which closes the connection.
        self.finish(StreamEnd::Dropped);
    }
}

#[async_trait]
impl HttpTransport for RecordingTransport {
    async fn send(
        &self,
        req: HttpRequest,
        ctx: &CallContext,
    ) -> Result<HttpResponse, TransportError> {
        let started = Instant::now();
        let index = {
            let mut state = self.shared.lock();
            state.slots.push(Slot {
                request: request_of(&req),
                started,
                head_ms: 0,
                total_ms: 0,
                progress: Progress::Pending,
            });
            state.slots.len() - 1
        };

        let result = self.inner.send(req, ctx).await;

        let head_ms = millis_since(started);
        let mut state = self.shared.lock();
        // `clear()` may have run while the call was in flight: then there is nothing
        // to record into, and the response is passed on untouched.
        let Some(slot) = state.slots.get_mut(index) else {
            return result;
        };
        slot.head_ms = head_ms;
        slot.total_ms = head_ms;
        match result {
            Err(e) => {
                slot.progress = Progress::Failed(TransportErrorKind::of(&e));
                Err(e)
            }
            Ok(resp) => {
                let (headers, dropped_headers) = sanitize::response_headers(&resp.headers, index);
                slot.progress = Progress::Head {
                    status: resp.status,
                    headers,
                    dropped_headers,
                    chunks: Vec::new(),
                    kept_bytes: 0,
                    total_bytes: 0,
                    truncated: false,
                    end: None,
                };
                drop(state);
                let HttpResponse {
                    status,
                    headers,
                    body,
                } = resp;
                let body = RecordingBody {
                    inner: body,
                    shared: Arc::clone(&self.shared),
                    index,
                    last: Instant::now(),
                    finished: false,
                };
                Ok(HttpResponse::new(status, headers, Box::pin(body)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{ResponseSpec, StreamStep, TransportFailure};
    use crate::transport::MockedTransport;
    use craft_provider::{TimeoutPhase, collect_body};
    use futures::StreamExt;
    use serde_json::json;
    use std::time::Duration;
    use url::Url;

    const DUMMY: &str = "dummy-api-key-for-tests";

    fn request() -> HttpRequest {
        HttpRequest::post_json(
            Url::parse("https://api.example.test:8443/v1/messages?beta=1").unwrap(),
            json!({"model": "m", "stream": true}),
        )
        .with_header("x-api-key", DUMMY)
        .with_header("anthropic-version", "2023-06-01")
    }

    fn meta() -> CassetteMeta {
        CassetteMeta::synthetic("unit", "anthropic", "m")
    }

    #[tokio::test(start_paused = true)]
    async fn chunks_pass_through_unchanged_with_boundaries_and_timing() {
        let inner = MockedTransport::builder()
            .respond_with(
                ResponseSpec::stream(
                    200,
                    vec![
                        StreamStep::chunk("data: a\n"),
                        StreamStep::delay_ms(40),
                        StreamStep::chunk("\ndata: "),
                        StreamStep::chunk("b\n\n"),
                    ],
                )
                .with_content_type("text/event-stream")
                .with_header("request-id", "live-id-123")
                .with_header("date", "today"),
            )
            .build();
        let rec = RecordingTransport::new(Arc::new(inner)).unwrap();
        let resp = rec.send(request(), &CallContext::new()).await.unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(
            resp.headers.get("request-id"),
            Some("live-id-123"),
            "the caller sees the real headers"
        );
        assert_eq!(rec.in_flight(), 1);
        let seen: Vec<Bytes> = resp.body.map(Result::unwrap).collect().await;
        assert_eq!(seen, ["data: a\n", "\ndata: ", "b\n\n"]);
        assert_eq!(rec.in_flight(), 0);
        assert_eq!(rec.stream_end(0), Some(StreamEnd::Clean));

        let c = rec.cassette(meta());
        let ex = &c.exchanges[0];
        assert_eq!(ex.request.method, "POST");
        assert_eq!(ex.request.path, "/v1/messages");
        assert_eq!(ex.request.query, [("beta".to_owned(), "1".to_owned())]);
        assert_eq!(ex.request.headers["x-api-key"], "[REDACTED]");
        assert_eq!(ex.request.headers["anthropic-version"], "2023-06-01");
        assert_eq!(ex.response.header("request-id"), Some("req_recorded_0000"));
        assert_eq!(ex.meta.dropped_response_headers, ["date"]);
        assert_eq!(ex.meta.body_bytes, 18);
        let RecordedBody::Chunks { chunks, end } = ex.response.body().unwrap() else {
            panic!("an event stream keeps its chunks")
        };
        assert_eq!(*end, StreamEnd::Clean);
        let texts: Vec<_> = chunks.iter().map(|c| c.text.clone().unwrap()).collect();
        assert_eq!(texts, ["data: a\n", "\ndata: ", "b\n\n"]);
        assert_eq!(chunks[1].delay_ms, 40);
        let text = c.to_json().unwrap();
        assert!(!text.contains(DUMMY) && !text.contains("example.test"));
        assert!(!text.contains("live-id-123"));
    }

    #[tokio::test]
    async fn json_bodies_are_stored_as_documents() {
        let inner = MockedTransport::builder()
            .respond_with_json(404, json!({"error": {"message": "no"}}))
            .respond_with_text(502, "bad gateway")
            .respond_with_empty(204)
            .build();
        let rec = RecordingTransport::new(Arc::new(inner)).unwrap();
        for _ in 0..3 {
            let resp = rec.send(request(), &CallContext::new()).await.unwrap();
            let _ = collect_body(resp.body, 1024).await.unwrap();
        }
        let c = rec.cassette(meta());
        assert_eq!(
            c.exchanges[0].response.body(),
            Some(&RecordedBody::Json {
                json: json!({"error": {"message": "no"}})
            })
        );
        assert_eq!(c.exchanges[0].response.status(), Some(404));
        assert_eq!(
            c.exchanges[1].response.body(),
            Some(&RecordedBody::Text {
                text: "bad gateway".into()
            })
        );
        assert_eq!(c.exchanges[2].response.body(), Some(&RecordedBody::Empty));
    }

    #[tokio::test(start_paused = true)]
    async fn transport_failures_and_stream_errors_are_recorded_and_passed_on() {
        let inner = MockedTransport::builder()
            .respond_with_error(TransportFailure::timeout())
            .respond_with(
                ResponseSpec::stream(
                    200,
                    vec![
                        StreamStep::chunk("data: a\n\n"),
                        StreamStep::Error(TransportFailure::io("reset")),
                    ],
                )
                .with_content_type("text/event-stream"),
            )
            .build();
        let rec = RecordingTransport::new(Arc::new(inner)).unwrap();
        let err = rec.send(request(), &CallContext::new()).await.unwrap_err();
        assert_eq!(err, TransportError::Timeout(TimeoutPhase::Response));
        let resp = rec.send(request(), &CallContext::new()).await.unwrap();
        let items: Vec<_> = resp.body.collect().await;
        assert!(items[0].is_ok());
        assert!(matches!(items[1], Err(TransportError::Io(_))));

        let c = rec.cassette(meta());
        assert!(c.has_transport_errors());
        assert_eq!(
            c.exchanges[0].response,
            RecordedResponse::TransportError {
                error: TransportErrorKind::TimeoutResponse
            }
        );
        assert_eq!(
            c.exchanges[1].response.body().unwrap().end(),
            StreamEnd::Error(TransportErrorKind::Io)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_body_releases_the_connection_and_is_recorded() {
        let inner = MockedTransport::builder()
            .respond_with(
                ResponseSpec::stream(
                    200,
                    vec![StreamStep::chunk("data: a\n\n"), StreamStep::Hang],
                )
                .with_content_type("text/event-stream"),
            )
            .build();
        let rec = RecordingTransport::new(Arc::new(inner.clone())).unwrap();
        let mut resp = rec.send(request(), &CallContext::new()).await.unwrap();
        assert!(resp.body.next().await.unwrap().is_ok());
        assert_eq!(inner.open_streams(), 1);
        drop(resp);
        assert_eq!(inner.open_streams(), 0, "the wrapped body was dropped too");
        assert_eq!(rec.in_flight(), 0);
        assert_eq!(rec.stream_end(0), Some(StreamEnd::Dropped));
        let c = rec.cassette(meta());
        assert_eq!(
            c.exchanges[0].response.body().unwrap().end(),
            StreamEnd::Dropped
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_is_the_wrapped_transports_and_stays_prompt() {
        let inner = MockedTransport::builder()
            .respond_with(ResponseSpec::json(200, json!({})).delayed(Duration::from_secs(60)))
            .build();
        let rec = RecordingTransport::new(Arc::new(inner)).unwrap();
        let ctx = CallContext::new();
        let cancel = ctx.cancel.clone();
        let call = tokio::spawn({
            let rec = rec.clone();
            async move { rec.send(request(), &ctx).await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        cancel.cancel();
        let err = call.await.unwrap().unwrap_err();
        assert_eq!(err, TransportError::Cancelled);
        let c = rec.cassette(meta());
        assert_eq!(
            c.exchanges[0].response,
            RecordedResponse::TransportError {
                error: TransportErrorKind::Cancelled
            }
        );
    }

    #[tokio::test]
    async fn concurrent_sends_are_numbered_in_send_order_without_loss() {
        let inner = MockedTransport::builder()
            .expect_request()
            .any_times()
            .respond_with_fn(|req| ResponseSpec::json(200, req.json_body().unwrap_or_default()))
            .build();
        let rec = RecordingTransport::new(Arc::new(inner)).unwrap();
        let mut tasks = Vec::new();
        for i in 0..32 {
            let rec = rec.clone();
            tasks.push(tokio::spawn(async move {
                let req = HttpRequest::post_json(
                    Url::parse("https://api.example.test/v1/messages").unwrap(),
                    json!({"n": i}),
                );
                let resp = rec.send(req, &CallContext::new()).await.unwrap();
                collect_body(resp.body, 1024).await.unwrap()
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        let c = rec.cassette(meta());
        assert_eq!(c.len(), 32);
        // Every exchange pairs a request with the response to *that* request.
        for ex in &c.exchanges {
            let sent = ex.request.body.json().unwrap();
            assert_eq!(
                ex.response.body(),
                Some(&RecordedBody::Json { json: sent.clone() })
            );
        }
    }

    #[tokio::test]
    async fn oversized_bodies_are_passed_on_in_full_but_kept_truncated() {
        let inner = MockedTransport::builder()
            .respond_with(ResponseSpec::stream(
                200,
                vec![StreamStep::chunk("12345"), StreamStep::chunk("67890")],
            ))
            .build();
        let rec = RecordingTransport::new(Arc::new(inner))
            .unwrap()
            .max_body_bytes(7);
        let resp = rec.send(request(), &CallContext::new()).await.unwrap();
        let all = collect_body(resp.body, 1024).await.unwrap();
        assert_eq!(all, "1234567890", "the consumer gets everything");
        let c = rec.cassette(meta());
        assert!(c.exchanges[0].meta.body_truncated);
        assert_eq!(c.exchanges[0].meta.body_bytes, 10);
        assert_eq!(
            c.exchanges[0].response.body().unwrap().concat().unwrap(),
            "12345"
        );
    }
}
