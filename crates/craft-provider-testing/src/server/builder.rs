//! [`MockedProviderServerBuilder`].

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::MockedProviderServer;
use super::emulation::{ApiError, Dialect, Reply, StreamOptions, ToolCall, anthropic, openai};
use super::error::ServerError;
use super::path::{PathParams, PathPattern};
use super::service::{Shared, supervise};
use super::state::{ExchangeLog, TaskMonitor};
use crate::common::{
    Clock, Diagnostics, Expectation, ExpectationBuilder, ExpectationSink, MockEngine,
    MockEngineBuilder, Mode, OnExhausted, RecordedRequest, RequestMatcher, Responder,
    ResponseSequence, ResponseSpec,
};

/// Default grace period for [`MockedProviderServer::shutdown`].
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// Default bound on a request body (16 MiB).
pub const DEFAULT_MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;
/// Default model name used by the provider presets.
pub const DEFAULT_MODEL: &str = "mock-model";
/// The status of the `{"mock_error": ..}` answer to a request nothing could answer.
pub const DEFAULT_UNMATCHED_STATUS: u16 = 501;

#[derive(Debug, Clone)]
enum ScriptItem {
    Spec(ResponseSpec),
    Reply(Reply),
    Stream(Reply, StreamOptions),
    Error(ApiError),
}

/// Builds a [`MockedProviderServer`].
///
/// # Three ways to define what the server answers
///
/// 1. **Routes** ([`route`](Self::route), [`expect_request`](Self::expect_request)):
///    "a request like this gets that response", with every matching criterion of
///    [`RequestMatcher`] and every response form of [`ResponseSpec`]. Expectations are
///    tried in declaration order.
/// 2. **A provider preset** ([`openai`](Self::openai) / [`anthropic`](Self::anthropic)):
///    registers the provider's standard routes. The *scripting* methods
///    ([`respond_with_text`](Self::respond_with_text),
///    [`respond_with_tool_calls`](Self::respond_with_tool_calls),
///    [`stream_text`](Self::stream_text), [`respond_with_error`](Self::respond_with_error),
///    ...) append to one FIFO list of answers for the chat endpoint (`POST
///    /v1/chat/completions` or `POST /v1/messages`): request *n* gets answer *n*, assigned
///    in arrival order inside the engine's critical section, even under concurrency.
///    Whether an answer is JSON or SSE is part of the script (`respond_with_*` versus
///    `stream_*`), so a client that streams against a JSON answer fails exactly like it
///    would against a misbehaving provider. Routes added with `route(..)` are tried
///    before the preset's routes (but after the API-key guard).
/// 3. **An ordered catch-all** ([`respond_to_any`](Self::respond_to_any)): answers any
///    request no expectation claimed, FIFO.
///
/// Unanswerable requests: **strict** (default) answers with a `{"mock_error": ..}` body
/// (status [`DEFAULT_UNMATCHED_STATUS`], never echoing the request) and records a
/// [`MockError`](crate::common::MockError); **permissive** answers with a fallback and
/// records the request as unmatched. See [`MockEngine`] for the selection algorithm.
///
/// Misconfiguration is reported by [`build`](Self::build) as
/// [`ServerError::Configuration`] listing every problem; builder methods never panic.
///
/// # Example
///
/// ```
/// use craft_provider_testing::server::MockedProviderServer;
/// use serde_json::json;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let server = MockedProviderServer::builder()
///     .openai()
///     .require_api_key("test-key")
///     .respond_with_text("Hello!")
///     .stream_text("Streaming hello")
///     .route("GET", "/health")
///         .respond_with_json(200, json!({"ok": true}))
///     .build()
///     .await
///     .unwrap();
/// assert!(server.base_url().starts_with("http://127.0.0.1:"));
/// assert!(server.openai_base_url().ends_with("/v1"));
/// server.shutdown().await;
/// # }
/// ```
pub struct MockedProviderServerBuilder {
    expectations: Vec<Expectation>,
    ordered: Vec<ResponseSpec>,
    ordered_policy: OnExhausted,
    mode: Mode,
    clock: Option<Arc<dyn Clock>>,
    diagnostics: Diagnostics,
    bind: SocketAddr,
    allow_non_loopback: bool,
    grace: Duration,
    max_request_body: usize,
    unmatched_status: u16,
    dialect: Option<Dialect>,
    problems: Vec<String>,
    api_key: Option<String>,
    script: Vec<ScriptItem>,
    script_policy: OnExhausted,
    models: Vec<String>,
    default_model: String,
}

impl fmt::Debug for MockedProviderServerBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockedProviderServerBuilder")
            .field("bind", &self.bind)
            .field("dialect", &self.dialect)
            .field("expectations", &self.expectations.len())
            .field("scripted_answers", &self.script.len())
            .field("mode", &self.mode)
            // The key is never printed.
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .finish_non_exhaustive()
    }
}

impl Default for MockedProviderServerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ExpectationSink for MockedProviderServerBuilder {
    fn add_expectation(mut self, expectation: Expectation) -> Self {
        self.expectations.push(expectation);
        self
    }
}

impl MockedProviderServerBuilder {
    /// A strict builder bound to `127.0.0.1:0` with no routes.
    #[must_use]
    pub fn new() -> Self {
        Self {
            expectations: Vec::new(),
            ordered: Vec::new(),
            ordered_policy: OnExhausted::Error,
            mode: Mode::Strict,
            clock: None,
            diagnostics: Diagnostics::new(),
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            allow_non_loopback: false,
            grace: DEFAULT_SHUTDOWN_GRACE,
            max_request_body: DEFAULT_MAX_REQUEST_BODY,
            unmatched_status: DEFAULT_UNMATCHED_STATUS,
            dialect: None,
            problems: Vec::new(),
            api_key: None,
            script: Vec::new(),
            script_policy: OnExhausted::Error,
            models: vec![DEFAULT_MODEL.to_owned()],
            default_model: DEFAULT_MODEL.to_owned(),
        }
    }

    // ----- lifecycle ----------------------------------------------------------------

    /// The address to bind (default `127.0.0.1:0`: loopback, ephemeral port). A
    /// non-loopback address is rejected by [`build`](Self::build) unless
    /// [`dangerously_allow_non_loopback_bind`](Self::dangerously_allow_non_loopback_bind)
    /// was called.
    #[must_use]
    pub fn bind(mut self, addr: SocketAddr) -> Self {
        self.bind = addr;
        self
    }

    /// Allows binding a non-loopback address. **Dangerous**: the server has no real
    /// authentication, records every request and is meant for tests only; anything that
    /// can reach the socket can use it.
    #[must_use]
    pub fn dangerously_allow_non_loopback_bind(mut self) -> Self {
        self.allow_non_loopback = true;
        self
    }

    /// How long [`MockedProviderServer::shutdown`] lets in-flight exchanges finish before
    /// aborting them (default 5 s).
    #[must_use]
    pub fn shutdown_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Largest accepted request body (default 16 MiB). A larger declared
    /// `content-length` is answered with `413`; a larger chunked body aborts the
    /// connection. Neither is recorded.
    #[must_use]
    pub fn max_request_body_bytes(mut self, bytes: usize) -> Self {
        self.max_request_body = bytes;
        self
    }

    /// The status of the mock-error answer in strict mode (default
    /// [`DEFAULT_UNMATCHED_STATUS`]). Clamped to `400..=599`.
    #[must_use]
    pub fn unmatched_status(mut self, status: u16) -> Self {
        self.unmatched_status = status.clamp(400, 599);
        self
    }

    // ----- engine configuration -------------------------------------------------------

    /// Strict mode (the default): unanswerable requests get a mock-error answer and are
    /// recorded as [`MockError`](crate::common::MockError)s.
    #[must_use]
    pub fn strict(mut self) -> Self {
        self.mode = Mode::Strict;
        self
    }

    /// Permissive mode with the default fallback (`404` JSON).
    #[must_use]
    pub fn permissive(mut self) -> Self {
        self.mode = Mode::permissive();
        self
    }

    /// Permissive mode: unanswerable requests receive `fallback`.
    #[must_use]
    pub fn permissive_with(mut self, fallback: ResponseSpec) -> Self {
        self.mode = Mode::Permissive { fallback };
        self
    }

    /// Replaces the clock behind `RecordedRequest::received_at`.
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Replaces the diagnostics policy (for example [`Diagnostics::with_bodies`]).
    #[must_use]
    pub fn diagnostics(mut self, diagnostics: Diagnostics) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    /// Registers the dummy secret handed to the code under test so diagnostics scrub it
    /// wherever it appears.
    #[must_use]
    pub fn redact_secret(self, secret: &str) -> Self {
        self.diagnostics.register_secret(secret);
        self
    }

    // ----- generic routes -----------------------------------------------------------

    /// Starts an expectation; finish it with one of the `respond_with_*` methods.
    #[must_use]
    pub fn expect_request(self) -> ExpectationBuilder<Self> {
        ExpectationBuilder::new(self)
    }

    /// Adds a fully built [`Expectation`].
    #[must_use]
    pub fn expect(self, expectation: Expectation) -> Self {
        self.add_expectation(expectation)
    }

    /// Starts an expectation for `method` and an exact path or a path with `{param}`
    /// segments (`/v1/models/{id}`). Add further criteria (headers, query, JSON body,
    /// `times`, ...) on the returned [`ExpectationBuilder`], then finish with
    /// `respond_with_*`. Use [`route_with_params`](Self::route_with_params) when the
    /// response depends on the parameters.
    #[must_use]
    pub fn route(self, method: &str, pattern: &str) -> ExpectationBuilder<Self> {
        let p = PathPattern::new(pattern);
        let builder = ExpectationBuilder::new(self).method(method);
        if p.glob() == pattern {
            builder.path(pattern)
        } else {
            builder.path_glob(p.glob())
        }
    }

    /// A route whose response is computed from the request and its path parameters. The
    /// handler runs after the engine released its lock, so it may take its own locks, but
    /// it must not block for long and must not call back into this server.
    #[must_use]
    pub fn route_with_params(
        self,
        method: &str,
        pattern: &str,
        handler: impl Fn(&RecordedRequest, &PathParams) -> ResponseSpec + Send + Sync + 'static,
    ) -> Self {
        let p = PathPattern::new(pattern);
        self.route(method, pattern)
            .any_times()
            .respond_with_fn(move |req| {
                let params = p.captures(req.path()).unwrap_or_default();
                handler(req, &params)
            })
    }

    /// Appends `spec` to the ordered catch-all sequence: it answers any request no
    /// expectation claimed, FIFO, one response per request.
    #[must_use]
    pub fn respond_to_any(mut self, spec: ResponseSpec) -> Self {
        self.ordered.push(spec);
        self
    }

    /// What the ordered catch-all sequence does when it runs out (default: error).
    #[must_use]
    pub fn ordered_on_exhausted(mut self, policy: OnExhausted) -> Self {
        self.ordered_policy = policy;
        self
    }

    // ----- provider presets -------------------------------------------------------------

    fn set_dialect(mut self, dialect: Dialect) -> Self {
        match self.dialect {
            Some(d) if d != dialect => self.problems.push(format!(
                "both the {} and the {} preset were requested; a server emulates one provider \
                 (their /v1/models routes collide) - use one server per provider",
                d.label(),
                dialect.label()
            )),
            _ => self.dialect = Some(dialect),
        }
        self
    }

    /// Emulates the OpenAI-compatible Chat Completions API: `POST /v1/chat/completions`
    /// (the scripted answers), `GET /v1/models` and `GET /v1/models/{id}`. Point the
    /// adapter at [`MockedProviderServer::openai_base_url`].
    #[must_use]
    pub fn openai(self) -> Self {
        self.set_dialect(Dialect::OpenAi)
    }

    /// Emulates the Anthropic Messages API: `POST /v1/messages` (the scripted answers) and
    /// a paginated `GET /v1/models`. Point the adapter at
    /// [`MockedProviderServer::anthropic_base_url`].
    #[must_use]
    pub fn anthropic(self) -> Self {
        self.set_dialect(Dialect::Anthropic)
    }

    /// Requires the provider's credentials on every request under `/v1/`: `Authorization:
    /// Bearer <key>` (OpenAI) or `x-api-key: <key>` plus `anthropic-version` (Anthropic).
    /// Otherwise the answer is a `401` (or `400` for a missing version) in the provider's
    /// own error schema, so the adapter's authentication handling is genuinely exercised.
    /// The guard is checked before any other route and never consumes a scripted answer.
    /// Use a clearly fake key such as `"test-key"`.
    #[must_use]
    pub fn require_api_key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.diagnostics.register_secret(&key);
        self.api_key = Some(key);
        self
    }

    /// The model ids listed by `GET /v1/models` (default: `mock-model`).
    #[must_use]
    pub fn models<S: Into<String>>(mut self, ids: impl IntoIterator<Item = S>) -> Self {
        self.models = ids.into_iter().map(Into::into).collect();
        self
    }

    /// The model name reported in answers that do not set their own (default
    /// `mock-model`).
    #[must_use]
    pub fn default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = model.into();
        self
    }

    // ----- provider scripting -------------------------------------------------------------

    fn script(mut self, item: ScriptItem) -> Self {
        self.script.push(item);
        self
    }

    /// Appends a non-streaming answer with this text.
    #[must_use]
    pub fn respond_with_text(self, text: impl Into<String>) -> Self {
        self.respond_with_reply(Reply::text(text))
    }

    /// Appends a non-streaming answer consisting of tool calls.
    #[must_use]
    pub fn respond_with_tool_calls(self, calls: impl IntoIterator<Item = ToolCall>) -> Self {
        self.respond_with_reply(Reply::tool_calls(calls))
    }

    /// Appends a non-streaming answer.
    #[must_use]
    pub fn respond_with_reply(self, reply: Reply) -> Self {
        self.script(ScriptItem::Reply(reply))
    }

    /// Appends a streamed answer with this text, delivered as small deltas.
    #[must_use]
    pub fn stream_text(self, text: impl Into<String>) -> Self {
        self.stream_reply_with(Reply::text(text), StreamOptions::new().chunk_size(8))
    }

    /// Appends a streamed answer consisting of tool calls; the arguments are split into
    /// small fragments (partial JSON).
    #[must_use]
    pub fn stream_tool_calls(self, calls: impl IntoIterator<Item = ToolCall>) -> Self {
        self.stream_reply_with(Reply::tool_calls(calls), StreamOptions::new().chunk_size(8))
    }

    /// Appends a streamed answer with default [`StreamOptions`] (whole-piece deltas).
    #[must_use]
    pub fn stream_reply(self, reply: Reply) -> Self {
        self.stream_reply_with(reply, StreamOptions::new())
    }

    /// Appends a streamed answer with explicit delivery options (pacing, byte splitting,
    /// truncation, mid-stream abort or error, ...).
    #[must_use]
    pub fn stream_reply_with(self, reply: Reply, options: StreamOptions) -> Self {
        self.script(ScriptItem::Stream(reply, options))
    }

    /// Appends a provider-native error answer (status, schema and `retry-after` per the
    /// preset's provider).
    #[must_use]
    pub fn respond_with_error(self, error: ApiError) -> Self {
        self.script(ScriptItem::Error(error))
    }

    /// Appends an arbitrary [`ResponseSpec`] (malformed JSON, delays, transport failures,
    /// raw SSE, ...) as the next answer of the chat endpoint.
    #[must_use]
    pub fn respond_with_spec(self, spec: ResponseSpec) -> Self {
        self.script(ScriptItem::Spec(spec))
    }

    /// After the last scripted answer, keep repeating it instead of failing the request.
    #[must_use]
    pub fn repeat_last_answer(mut self) -> Self {
        self.script_policy = OnExhausted::RepeatLast;
        self
    }

    // ----- build ------------------------------------------------------------------------

    fn is_loopback(addr: &SocketAddr) -> bool {
        addr.ip().is_loopback()
    }

    fn validate(&self) -> Vec<String> {
        let mut problems = self.problems.clone();
        if self.dialect.is_none() {
            if !self.script.is_empty() {
                problems.push(
                    "scripted provider answers (respond_with_text, stream_text, ...) need a \
                     preset: call .openai() or .anthropic()"
                        .to_owned(),
                );
            }
            if self.api_key.is_some() {
                problems.push(
                    "require_api_key applies to a provider preset: call .openai() or .anthropic()"
                        .to_owned(),
                );
            }
        }
        problems
    }

    fn render(&self, item: &ScriptItem, dialect: Dialect) -> ResponseSpec {
        let model = self.default_model.as_str();
        match (item, dialect) {
            (ScriptItem::Spec(s), _) => s.clone(),
            (ScriptItem::Reply(r), Dialect::OpenAi) => openai::chat_completion(r, model),
            (ScriptItem::Reply(r), Dialect::Anthropic) => anthropic::message(r, model),
            (ScriptItem::Stream(r, o), Dialect::OpenAi) => openai::chat_stream(r, model, o),
            (ScriptItem::Stream(r, o), Dialect::Anthropic) => {
                anthropic::message_stream(r, model, o)
            }
            (ScriptItem::Error(e), Dialect::OpenAi) => openai::error(e),
            (ScriptItem::Error(e), Dialect::Anthropic) => anthropic::error(e),
        }
    }

    /// The expectations in their final order: key guard, user routes, preset routes.
    fn assemble(&self) -> Vec<Expectation> {
        let mut out = Vec::new();
        let Some(dialect) = self.dialect else {
            return self.expectations.clone();
        };
        if let Some(key) = self.api_key.clone() {
            let for_predicate = key.clone();
            let check = move |req: &RecordedRequest| match dialect {
                Dialect::OpenAi => openai::check_auth(req, &key),
                Dialect::Anthropic => anthropic::check_auth(req, &key),
            };
            let guard = Expectation::new(
                RequestMatcher::new().path_prefix("/v1/").predicate(
                    "api key missing or wrong",
                    move |req| match dialect {
                        Dialect::OpenAi => openai::check_auth(req, &for_predicate).is_err(),
                        Dialect::Anthropic => anthropic::check_auth(req, &for_predicate).is_err(),
                    },
                ),
                Responder::Dynamic(Arc::new(move |req| {
                    let err = check(req).err().unwrap_or_else(ApiError::authentication);
                    match dialect {
                        Dialect::OpenAi => openai::error(&err),
                        Dialect::Anthropic => anthropic::error(&err),
                    }
                })),
            )
            .times(crate::common::Times::any())
            .label(format!("{} api key guard", dialect.label()));
            out.push(guard);
        }
        out.extend(self.expectations.iter().cloned());

        let ids = self.models.clone();
        match dialect {
            Dialect::OpenAi => {
                let list_ids = ids.clone();
                out.push(
                    Expectation::new(
                        RequestMatcher::new().method("GET").path("/v1/models"),
                        Responder::Dynamic(Arc::new(move |_| openai::models(&list_ids))),
                    )
                    .times(crate::common::Times::any())
                    .label("openai: GET /v1/models"),
                );
                let pattern = PathPattern::new("/v1/models/{id}");
                out.push(
                    Expectation::new(
                        RequestMatcher::new()
                            .method("GET")
                            .path_glob(pattern.glob()),
                        Responder::Dynamic(Arc::new(move |req| {
                            let id = pattern
                                .captures(req.path())
                                .and_then(|p| p.get("id").map(str::to_owned))
                                .unwrap_or_default();
                            if ids.contains(&id) {
                                ResponseSpec::json(200, openai::model_body(&id))
                            } else {
                                openai::error(&ApiError::model_not_found(&id))
                            }
                        })),
                    )
                    .times(crate::common::Times::any())
                    .label("openai: GET /v1/models/{id}"),
                );
            }
            Dialect::Anthropic => out.push(
                Expectation::new(
                    RequestMatcher::new().method("GET").path("/v1/models"),
                    Responder::Dynamic(Arc::new(move |req| anthropic::models_page(&ids, req))),
                )
                .times(crate::common::Times::any())
                .label("anthropic: GET /v1/models"),
            ),
        }
        if !self.script.is_empty() {
            let seq = ResponseSequence::new(self.script.iter().map(|i| self.render(i, dialect)))
                .on_exhausted(self.script_policy);
            out.push(
                Expectation::new(
                    RequestMatcher::new()
                        .method("POST")
                        .path(dialect.chat_path()),
                    Responder::Sequence(seq),
                )
                .label(format!(
                    "{}: POST {} (scripted answers)",
                    dialect.label(),
                    dialect.chat_path()
                )),
            );
        }
        out
    }

    /// Binds the listener and starts serving.
    ///
    /// # Errors
    /// [`ServerError::Configuration`] (every problem listed), [`ServerError::NonLoopbackBind`],
    /// [`ServerError::Bind`] or [`ServerError::LocalAddr`].
    pub async fn build(self) -> Result<MockedProviderServer, ServerError> {
        let problems = self.validate();
        if !problems.is_empty() {
            return Err(ServerError::Configuration { problems });
        }
        if !self.allow_non_loopback && !Self::is_loopback(&self.bind) {
            return Err(ServerError::NonLoopbackBind { addr: self.bind });
        }
        let listener = TcpListener::bind(self.bind)
            .await
            .map_err(|source| ServerError::Bind {
                addr: self.bind,
                source,
            })?;
        let addr = listener.local_addr().map_err(ServerError::LocalAddr)?;

        let mut engine = MockEngineBuilder::new()
            .mode(self.mode.clone())
            .diagnostics(self.diagnostics.clone());
        if let Some(c) = &self.clock {
            engine = engine.clock(Arc::clone(c));
        }
        for e in self.assemble() {
            engine = engine.expect(e);
        }
        for spec in &self.ordered {
            engine = engine.respond(spec.clone());
        }
        let engine: MockEngine = engine.ordered_on_exhausted(self.ordered_policy).build();

        let shared = Arc::new(Shared {
            engine,
            log: Arc::new(ExchangeLog::new()),
            tasks: TaskMonitor::default(),
            addr,
            stop: CancellationToken::new(),
            hard: CancellationToken::new(),
            max_request_body: self.max_request_body,
            unmatched_status: self.unmatched_status,
            accept_errors: AtomicUsize::new(0),
            connections_accepted: AtomicUsize::new(0),
        });
        let supervisor = tokio::spawn(supervise(listener, Arc::clone(&shared)));
        Ok(MockedProviderServer::from_parts(
            shared,
            supervisor,
            self.grace,
            self.dialect,
        ))
    }
}
