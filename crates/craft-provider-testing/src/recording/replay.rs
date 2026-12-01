//! Replaying a [`Cassette`] through each of the three mock layers.
//!
//! | Method | Layer | What runs for real |
//! |---|---|---|
//! | [`Cassette::mocked_transport`] | [`MockedTransport`] | the adapter (request building, parsing, SSE, error mapping) |
//! | [`Cassette::mocked_server`] | [`MockedProviderServer`] | the adapter **and** `ReqwestTransport` over a loopback socket |
//! | [`Cassette::to_mocked_provider`] | [`MockedProvider`] | nothing below `Provider`: the normalised results only |
//!
//! All three serve the exchanges **in recorded order, each exactly once, in strict
//! mode**: a request that is not the next recorded one fails the call and is reported
//! by the mock (`mock_errors()`), it is never answered with something else.
//!
//! # Request matching
//!
//! A replayed request must equal the recorded one after
//! [`normalize_request`](super::shape::normalize_request): method, path, model, stream
//! flag, system text, message roles and content, tool names. **Tool-call ids are not
//! compared.** Provider-assigned ids are echoed back verbatim by the adapter, so in a
//! pure adapter replay they would match anyway; the runtime, however, is free to key
//! tool calls by its own identifiers, and a replay must not fail on an id that carries
//! no meaning. Use [`RequestMatching::Structure`] when message text is not
//! reproducible (for example a system prompt containing a timestamp).
//!
//! # What is not reproduced
//!
//! * Timing, unless [`ReplayTiming::Recorded`] is chosen: chunks are delivered
//!   back to back so replays are fast and deterministic.
//! * JSON byte layout: a JSON body is re-serialised from the stored document.
//! * Response headers outside the recorder's allow-list.
//! * A client-side transport failure through the **server**: a server cannot make a
//!   client time out on its own clock, so such an exchange closes the connection
//!   instead ([`Cassette::has_transport_errors`] tells; use the transport replay for
//!   those).

use std::time::Duration;

use bytes::Bytes;
use craft_domain::names::ModelId;
use craft_provider::{
    AnthropicProvider, CallContext, ChatRequest, ChatResponse, ContentBlock, Headers, Message,
    OpenAiCompatibleProvider, Provider, ProviderError, ProviderResult,
};
use std::sync::Arc;

use super::cassette::{
    Cassette, CassetteError, Exchange, RecordedBody, RecordedResponse, StreamEnd,
};
use super::shape::{Detail, normalize_request};
use crate::common::{
    Expectation, RequestMatcher, Responder, ResponseSpec, StreamStep, Times, TransportFailure,
};
use crate::provider::{MockError, MockResponse, MockToolCall, MockedProvider};
use crate::server::{MockedProviderServer, ServerError};
use crate::transport::MockedTransport;

/// How strictly a replayed request must match the recorded one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestMatching {
    /// Method, path and the normalised body with content
    /// ([`Detail::Content`]). The default.
    #[default]
    Normalized,
    /// Method, path and the normalised body without text
    /// ([`Detail::Structure`]): roles, block types, tool names, model, stream flag.
    Structure,
    /// Method and path only.
    MethodAndPath,
}

/// Whether recorded inter-chunk delays are replayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplayTiming {
    /// Deliver chunks back to back. The default.
    #[default]
    Instant,
    /// Wait the recorded silence before every chunk (virtual-time friendly).
    Recorded,
}

/// Options of a replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplayOptions {
    /// Request matching level.
    pub matching: RequestMatching,
    /// Chunk timing.
    pub timing: ReplayTiming,
    /// When set, every body is re-cut into chunks of this many bytes instead of the
    /// recorded boundaries (JSON bodies too), to prove the parsers do not depend on
    /// where the network happened to split the bytes.
    pub rechunk: Option<usize>,
}

impl ReplayOptions {
    /// Recorded boundaries, no delays, normalised matching.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the matching level.
    #[must_use]
    pub fn matching(mut self, matching: RequestMatching) -> Self {
        self.matching = matching;
        self
    }

    /// Sets the timing.
    #[must_use]
    pub fn timing(mut self, timing: ReplayTiming) -> Self {
        self.timing = timing;
        self
    }

    /// Re-cuts bodies into `bytes`-sized chunks (at least 1).
    #[must_use]
    pub fn rechunk(mut self, bytes: usize) -> Self {
        self.rechunk = Some(bytes.max(1));
        self
    }
}

/// Why a cassette could not be replayed.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    /// The cassette is invalid.
    #[error(transparent)]
    Cassette(#[from] CassetteError),
    /// `meta.provider` names a dialect without an adapter.
    #[error("no adapter replays provider dialect {0:?} (known: anthropic, openai)")]
    UnsupportedProvider(String),
    /// A replay provider or mock could not be built.
    #[error("replay setup failed: {0}")]
    Setup(#[from] ProviderError),
    /// The loopback server could not start.
    #[error(transparent)]
    Server(#[from] ServerError),
}

/// The key every replay adapter is built with. Recorded credentials are never stored,
/// so replay needs a stand-in; it is not a secret.
pub const REPLAY_API_KEY: &str = "replay-key-not-a-secret";

fn reply_headers(headers: &std::collections::BTreeMap<String, String>) -> Vec<(&str, &str)> {
    headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}

fn with_headers(
    mut spec: ResponseSpec,
    headers: &std::collections::BTreeMap<String, String>,
) -> ResponseSpec {
    for (k, v) in reply_headers(headers) {
        spec = spec.with_header(k, v);
    }
    spec
}

/// The scripted response that replays `exchange`.
///
/// # Errors
/// [`CassetteError::Invalid`] for a malformed chunk.
pub fn response_spec(
    exchange: &Exchange,
    opts: &ReplayOptions,
) -> Result<ResponseSpec, CassetteError> {
    let (status, headers, body) = match &exchange.response {
        RecordedResponse::TransportError { error } => {
            return Ok(ResponseSpec::error(error.to_failure()));
        }
        RecordedResponse::Http {
            status,
            headers,
            body,
        } => (*status, headers, body),
    };
    let end_steps = |end: StreamEnd| -> Vec<StreamStep> {
        match end {
            StreamEnd::Clean | StreamEnd::Dropped => Vec::new(),
            StreamEnd::Error(kind) => vec![StreamStep::Error(match kind.to_failure() {
                // A body cannot fail with "connection refused"; the nearest thing is I/O.
                TransportFailure::ConnectionRefused => TransportFailure::io("recorded failure"),
                other => other,
            })],
        }
    };
    let spec = match (body, opts.rechunk) {
        (RecordedBody::Empty, _) => ResponseSpec::empty(status),
        (RecordedBody::Json { json }, None) => ResponseSpec::json(status, json.clone()),
        (RecordedBody::Text { text }, None) => ResponseSpec::raw(status, text.clone()),
        (RecordedBody::Chunks { chunks, end }, None) => {
            let mut steps = Vec::with_capacity(chunks.len() * 2);
            for c in chunks {
                if opts.timing == ReplayTiming::Recorded && c.delay_ms > 0 {
                    steps.push(StreamStep::Delay(Duration::from_millis(c.delay_ms)));
                }
                steps.push(StreamStep::Chunk(c.bytes()?));
            }
            steps.extend(end_steps(*end));
            ResponseSpec::stream(status, steps)
        }
        (body, Some(size)) => {
            let all: Bytes = body.concat()?;
            let mut steps = StreamStep::chunked(&all, size);
            steps.extend(end_steps(body.end()));
            ResponseSpec::stream(status, steps)
        }
    };
    Ok(with_headers(spec, headers))
}

fn matcher_for(exchange: &Exchange, index: usize, matching: RequestMatching) -> RequestMatcher {
    let req = &exchange.request;
    let mut m = RequestMatcher::new()
        .method(req.method.as_str())
        .path(req.path.clone());
    let detail = match matching {
        RequestMatching::Normalized => Detail::Content,
        RequestMatching::Structure => Detail::Structure,
        RequestMatching::MethodAndPath => return m,
    };
    if let Some(body) = req.body.json() {
        let expected = normalize_request(body, detail);
        m = m.predicate(
            format!("normalised body equals recorded exchange #{index}"),
            move |sent| {
                sent.json_body()
                    .is_ok_and(|b| normalize_request(&b, detail) == expected)
            },
        );
    }
    m
}

impl Cassette {
    /// The expectations that replay this cassette: one per exchange, chained in order,
    /// each answered exactly once. Feed them to any front end of the mock engine.
    ///
    /// # Errors
    /// [`CassetteError::Invalid`] for a malformed chunk.
    pub fn expectations(&self, opts: &ReplayOptions) -> Result<Vec<Expectation>, CassetteError> {
        self.exchanges
            .iter()
            .enumerate()
            .map(|(i, ex)| {
                let spec = response_spec(ex, opts)?;
                Ok(
                    Expectation::new(matcher_for(ex, i, opts.matching), Responder::Single(spec))
                        .times(Times::exactly(1))
                        .in_sequence()
                        .label(format!(
                            "{} exchange #{i} ({} {})",
                            self.meta.scenario, ex.request.method, ex.request.path
                        )),
                )
            })
            .collect()
    }

    /// A strict [`MockedTransport`] that serves the recorded exchanges in order.
    ///
    /// Give the adapter [`placeholder_base_url`](Self::placeholder_base_url).
    ///
    /// # Errors
    /// [`CassetteError::Invalid`] for a malformed chunk.
    pub fn mocked_transport(&self, opts: &ReplayOptions) -> Result<MockedTransport, CassetteError> {
        let mut builder = MockedTransport::builder().redact_secret(REPLAY_API_KEY);
        for e in self.expectations(opts)? {
            builder = builder.expect(e);
        }
        Ok(builder.build())
    }

    /// [`mocked_transport`](Self::mocked_transport) with default options.
    ///
    /// # Errors
    /// [`CassetteError::Invalid`] for a malformed chunk.
    pub fn into_mocked_transport(self) -> Result<MockedTransport, CassetteError> {
        self.mocked_transport(&ReplayOptions::default())
    }

    /// A strict loopback [`MockedProviderServer`] that serves the recorded exchanges in
    /// order, so `ReqwestTransport` and the adapter run the full production path
    /// offline. Point the adapter at [`server_base_url`](Self::server_base_url).
    ///
    /// Shut the server down with `shutdown().await` when the test must know that
    /// everything ended.
    ///
    /// # Errors
    /// The cassette is invalid or the server could not bind.
    pub async fn mocked_server(
        &self,
        opts: &ReplayOptions,
    ) -> Result<MockedProviderServer, ReplayError> {
        let mut builder = MockedProviderServer::builder().redact_secret(REPLAY_API_KEY);
        for e in self.expectations(opts)? {
            builder = builder.expect(e);
        }
        Ok(builder.build().await?)
    }

    /// [`mocked_server`](Self::mocked_server) with default options.
    ///
    /// # Errors
    /// The cassette is invalid or the server could not bind.
    pub async fn into_mocked_server(self) -> Result<MockedProviderServer, ReplayError> {
        self.mocked_server(&ReplayOptions::default()).await
    }

    /// The adapter `base_url` for a server replay: the server's address plus the
    /// recorded base path.
    #[must_use]
    pub fn server_base_url(&self, server: &MockedProviderServer) -> String {
        format!("{}{}", server.base_url(), self.base_path())
    }

    /// The chat exchanges (requests to `.../messages` or `.../chat/completions`).
    fn chat_exchanges(&self) -> impl Iterator<Item = &Exchange> {
        self.exchanges.iter().filter(|e| {
            e.request.method == "POST"
                && (e.request.path.ends_with("/messages")
                    || e.request.path.ends_with("/chat/completions"))
        })
    }

    /// What the production adapter makes of every recorded chat response, in order: the
    /// normalised [`ChatResponse`] or the [`ProviderError`].
    ///
    /// Each response is parsed by the real adapter named by `meta.provider`
    /// (`anthropic` or `openai`) over a one-shot [`MockedTransport`]; streamed
    /// responses go through `stream()` and the accumulator, buffered ones through
    /// `complete()`. The request sent is a stand-in: only the response side is
    /// interpreted here.
    ///
    /// # Errors
    /// The cassette is invalid, or names a dialect without an adapter.
    pub async fn normalized_results(
        &self,
    ) -> Result<Vec<ProviderResult<ChatResponse>>, ReplayError> {
        let model = ModelId::new(self.meta.model.clone())
            .map_err(|_| ProviderError::configuration("cassette model id is not valid"))?;
        let opts = ReplayOptions::new().matching(RequestMatching::MethodAndPath);
        let mut results = Vec::new();
        for ex in self.chat_exchanges() {
            let transport = Arc::new(
                MockedTransport::builder()
                    .respond_with(response_spec(ex, &opts)?)
                    .build(),
            );
            let provider: Box<dyn Provider> = match self.meta.provider.as_str() {
                "anthropic" => Box::new(
                    AnthropicProvider::builder()
                        .api_key(REPLAY_API_KEY)
                        .base_url(self.placeholder_base_url())
                        .transport(transport)
                        .build()?,
                ),
                "openai" | "openai_compatible" => Box::new(
                    OpenAiCompatibleProvider::builder()
                        .api_key(REPLAY_API_KEY)
                        .base_url(self.placeholder_base_url())
                        .transport(transport)
                        .build()?,
                ),
                other => return Err(ReplayError::UnsupportedProvider(other.to_owned())),
            };
            let request = ChatRequest::new(model.clone(), vec![Message::user("replay")]);
            let ctx = CallContext::new();
            let result = if ex.request.wants_stream() {
                match provider.stream(request, &ctx).await {
                    Ok(stream) => stream.collect_response().await,
                    Err(e) => Err(e),
                }
            } else {
                provider.complete(request, &ctx).await
            };
            results.push(result);
        }
        Ok(results)
    }

    /// A [`MockedProvider`] whose scenarios replay the same conversation without HTTP:
    /// one scenario per recorded chat exchange, in order, each used once, derived from
    /// [`normalized_results`](Self::normalized_results). A recorded failure becomes a
    /// scenario that fails with the same [`ProviderError`].
    ///
    /// The mock's id is `meta.provider` and its model `meta.model`; response ids, tool
    /// call ids and arguments, finish reasons and usage are the recorded ones.
    /// Scenarios do not match on the request (the runtime decides what it sends); use
    /// the mock's own assertions for that.
    ///
    /// # Errors
    /// See [`normalized_results`](Self::normalized_results); plus mock configuration
    /// errors.
    pub async fn to_mocked_provider(&self) -> Result<MockedProvider, ReplayError> {
        let results = self.normalized_results().await?;
        let mut builder = MockedProvider::builder()
            .id(self.meta.provider.clone())
            .model(self.meta.model.clone())
            .without_default_usage();
        for (i, result) in results.into_iter().enumerate() {
            let scenario = builder
                .scenario()
                .label(format!("{} exchange #{i}", self.meta.scenario));
            builder = match result {
                Ok(response) => scenario.respond_with(mock_response(&response)).done(),
                Err(error) => scenario.fail_with(MockError::Custom(error)).done(),
            };
        }
        Ok(builder.build()?)
    }
}

/// The [`MockResponse`] that reproduces `response` (content, ids, finish reason, usage,
/// metadata).
#[must_use]
pub fn mock_response(response: &ChatResponse) -> MockResponse {
    let mut out = MockResponse::empty();
    for block in &response.content {
        out = match block {
            ContentBlock::Text { text } => out.with_text(text.clone()),
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => out.with_tool_call(
                MockToolCall::new(id.clone(), name.clone()).arguments(arguments.clone()),
            ),
            ContentBlock::Reasoning {
                text,
                signature: Some(signature),
                ..
            } => out.with_signed_reasoning(text.clone(), signature.clone()),
            ContentBlock::Reasoning {
                redacted_data: Some(data),
                ..
            } => out.with_redacted_reasoning(data.clone()),
            ContentBlock::Reasoning { text, .. } => out.with_reasoning(text.clone()),
            // Responses never carry tool results or images.
            ContentBlock::ToolResult { .. } | ContentBlock::Image { .. } => out,
        };
    }
    out = out.finish_reason(response.finish_reason);
    if let Some(raw) = &response.raw_finish_reason {
        out = out.raw_finish_reason(raw.clone());
    }
    out = match &response.usage {
        Some(u) => out.usage(u.clone()),
        None => out.no_usage(),
    };
    if let Some(id) = &response.id {
        out = out.response_id(id.clone());
    }
    if let Some(id) = &response.request_id {
        out = out.request_id(id.clone());
    }
    for (k, v) in &response.provider_metadata {
        out = out.metadata(k.clone(), v.clone());
    }
    out.served_model(response.model.clone())
}

/// Headers as the production [`Headers`] type (for tests that assert on them).
#[must_use]
pub fn recorded_headers(headers: &std::collections::BTreeMap<String, String>) -> Headers {
    reply_headers(headers).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::cassette::{
        CassetteMeta, Chunk, ExchangeMeta, RecordedHttpRequest, RecordedRequestBody,
        TransportErrorKind,
    };
    use craft_provider::{FinishReason, ProviderErrorKind, ReqwestTransport, ToolDefinition};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn request(body: Value) -> RecordedHttpRequest {
        RecordedHttpRequest {
            method: "POST".into(),
            path: "/v1/messages".into(),
            query: vec![],
            headers: BTreeMap::new(),
            body: RecordedRequestBody::Json { json: body },
        }
    }

    fn http(status: u16, content_type: &str, body: RecordedBody) -> RecordedResponse {
        RecordedResponse::Http {
            status,
            headers: BTreeMap::from([
                ("content-type".to_owned(), content_type.to_owned()),
                ("request-id".to_owned(), "req_recorded_0000".to_owned()),
            ]),
            body,
        }
    }

    fn user(text: &str, stream: bool) -> Value {
        let mut b = json!({"model": "m", "max_tokens": 8192,
                           "messages": [{"role": "user", "content": text}]});
        if stream {
            b["stream"] = json!(true);
        }
        b
    }

    const TOOL_SSE: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"m\",\"role\":\"assistant\",\"content\":[],\"usage\":{\"input_tokens\":7,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"get_weather\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"city\\\":\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"Oslo\\\"}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":9}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );

    /// A hand-written two-request conversation: a streamed tool call, then an error.
    fn cassette() -> Cassette {
        let mut c = Cassette::new(CassetteMeta::synthetic("replay_unit", "anthropic", "m"));
        let cut = 97;
        c.exchanges.push(Exchange {
            request: request(user("weather in Oslo?", true)),
            response: http(
                200,
                "text/event-stream",
                RecordedBody::Chunks {
                    chunks: vec![
                        Chunk::from_bytes(&TOOL_SSE.as_bytes()[..cut], 5),
                        Chunk::from_bytes(&TOOL_SSE.as_bytes()[cut..], 30),
                    ],
                    end: StreamEnd::Clean,
                },
            ),
            meta: ExchangeMeta::default(),
        });
        c.exchanges.push(Exchange {
            request: request(user("again", false)),
            response: http(
                429,
                "application/json",
                RecordedBody::Json {
                    json: json!({"type": "error", "error": {"type": "rate_limit_error", "message": "slow down"}}),
                },
            ),
            meta: ExchangeMeta::default(),
        });
        c
    }

    fn provider(
        c: &Cassette,
        transport: Arc<dyn craft_provider::HttpTransport>,
        base: String,
    ) -> AnthropicProvider {
        let _ = c;
        AnthropicProvider::builder()
            .api_key(REPLAY_API_KEY)
            .base_url(base)
            .transport(transport)
            .build()
            .unwrap()
    }

    fn chat(text: &str) -> ChatRequest {
        ChatRequest::new(ModelId::new("m").unwrap(), vec![Message::user(text)])
    }

    async fn drive(p: &AnthropicProvider) -> (ChatResponse, ProviderError) {
        let ctx = CallContext::new();
        let first = p
            .stream(chat("weather in Oslo?"), &ctx)
            .await
            .unwrap()
            .collect_response()
            .await
            .unwrap();
        let second = p.complete(chat("again"), &ctx).await.unwrap_err();
        (first, second)
    }

    fn check(first: &ChatResponse, second: &ProviderError) {
        assert_eq!(first.finish_reason, FinishReason::ToolCalls);
        assert_eq!(
            first.tool_calls(),
            vec![("toolu_1", "get_weather", &json!({"city": "Oslo"}))]
        );
        assert_eq!(first.request_id.as_deref(), Some("req_recorded_0000"));
        assert!(matches!(
            second.kind(),
            ProviderErrorKind::RateLimited { .. }
        ));
    }

    #[tokio::test]
    async fn transport_replay_serves_exchanges_in_order_at_any_chunking() {
        for opts in [
            ReplayOptions::new(),
            ReplayOptions::new().rechunk(1),
            ReplayOptions::new().rechunk(7),
            ReplayOptions::new().rechunk(4096),
        ] {
            let c = cassette();
            let t = c.mocked_transport(&opts).unwrap();
            let p = provider(&c, Arc::new(t.clone()), c.placeholder_base_url());
            let (first, second) = drive(&p).await;
            check(&first, &second);
            t.assert_request_count(2);
            t.assert_all_expectations_matched();
            t.assert_no_mock_errors();
            t.assert_streams_completed();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn recorded_timing_is_replayed_on_request() {
        let c = cassette();
        let t = c
            .mocked_transport(&ReplayOptions::new().timing(ReplayTiming::Recorded))
            .unwrap();
        let p = provider(&c, Arc::new(t), c.placeholder_base_url());
        let started = tokio::time::Instant::now();
        let _ = p
            .stream(chat("weather in Oslo?"), &CallContext::new())
            .await
            .unwrap()
            .collect_response()
            .await
            .unwrap();
        assert_eq!(started.elapsed(), Duration::from_millis(35));
    }

    #[tokio::test]
    async fn a_request_that_differs_from_the_recording_is_refused() {
        let c = cassette();
        // Wrong text.
        let t = c.clone().into_mocked_transport().unwrap();
        let p = provider(&c, Arc::new(t.clone()), c.placeholder_base_url());
        let err = p
            .stream(chat("weather in Bergen?"), &CallContext::new())
            .await
            .unwrap_err();
        assert!(err.detail().contains("mock error"), "{err}");
        assert_eq!(t.mock_errors().len(), 1);

        // Out of order: the second recorded request first.
        let t = c.clone().into_mocked_transport().unwrap();
        let p = provider(&c, Arc::new(t.clone()), c.placeholder_base_url());
        assert!(
            p.complete(chat("again"), &CallContext::new())
                .await
                .is_err()
        );
        assert_eq!(t.mock_errors().len(), 1);

        // Structure matching accepts other text but still not other tools.
        let opts = ReplayOptions::new().matching(RequestMatching::Structure);
        let t = c.mocked_transport(&opts).unwrap();
        let p = provider(&c, Arc::new(t.clone()), c.placeholder_base_url());
        let mut with_tool = chat("weather in Bergen?");
        with_tool.tools = vec![ToolDefinition::new("t", "d", json!({"type": "object"}))];
        assert!(p.stream(with_tool, &CallContext::new()).await.is_err());
        assert!(
            p.stream(chat("weather in Bergen?"), &CallContext::new())
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn server_replay_runs_the_production_http_client() {
        for opts in [ReplayOptions::new(), ReplayOptions::new().rechunk(3)] {
            let c = cassette();
            let server = c.mocked_server(&opts).await.unwrap();
            let p = provider(
                &c,
                Arc::new(ReqwestTransport::new().unwrap()),
                c.server_base_url(&server),
            );
            let (first, second) = drive(&p).await;
            check(&first, &second);
            server.assert_request_count(2);
            server.assert_all_expectations_matched();
            server.assert_no_mock_errors();
            let report = server.shutdown().await;
            assert_eq!(report.connection_panics, 0);
        }
    }

    #[tokio::test]
    async fn the_mocked_provider_replays_the_normalised_conversation() {
        let c = cassette();
        let results = c.normalized_results().await.unwrap();
        assert_eq!(results.len(), 2);
        let mock = c.to_mocked_provider().await.unwrap();
        assert_eq!(mock.provider_id().as_str(), "anthropic");
        let ctx = CallContext::new();
        // Streaming or not is the consumer's choice at this layer.
        let first = mock.complete(chat("anything"), &ctx).await.unwrap();
        assert_eq!(&first, results[0].as_ref().unwrap());
        let second = mock.complete(chat("anything"), &ctx).await.unwrap_err();
        assert!(matches!(
            second.kind(),
            ProviderErrorKind::RateLimited { .. }
        ));
        mock.assert_all_scenarios_consumed();
        // Nothing left: the conversation is exactly as long as the recording.
        let third = mock.complete(chat("anything"), &ctx).await.unwrap_err();
        assert!(MockedProvider::is_exhaustion_error(&third));
    }

    #[tokio::test(start_paused = true)]
    async fn transport_failures_replay_through_the_transport() {
        let mut c = Cassette::new(CassetteMeta::synthetic("timeout", "anthropic", "m"));
        c.exchanges.push(Exchange {
            request: request(user("hi", false)),
            response: RecordedResponse::TransportError {
                error: TransportErrorKind::TimeoutResponse,
            },
            meta: ExchangeMeta::default(),
        });
        c.exchanges.push(Exchange {
            request: request(user("hi", true)),
            response: http(
                200,
                "text/event-stream",
                RecordedBody::Chunks {
                    chunks: vec![Chunk::from_bytes(&TOOL_SSE.as_bytes()[..300], 0)],
                    end: StreamEnd::Error(TransportErrorKind::Io),
                },
            ),
            meta: ExchangeMeta::default(),
        });
        assert!(c.has_transport_errors());
        let t = c.clone().into_mocked_transport().unwrap();
        let p = provider(&c, Arc::new(t), c.placeholder_base_url());
        let e = p
            .complete(chat("hi"), &CallContext::new())
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Timeout));
        let e = p
            .stream(chat("hi"), &CallContext::new())
            .await
            .unwrap()
            .collect_response()
            .await
            .unwrap_err();
        assert!(
            e.is_retryable(),
            "a broken body is a transport failure: {e}"
        );
    }

    #[tokio::test]
    async fn unknown_dialects_are_reported() {
        let mut c = cassette();
        c.meta.provider = "gemini".into();
        assert!(matches!(
            c.normalized_results().await.unwrap_err(),
            ReplayError::UnsupportedProvider(p) if p == "gemini"
        ));
    }
}
