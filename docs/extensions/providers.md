# Providers

`craft-provider` is the model-provider layer: the `Provider` trait the agent runtime calls, the HTTP
transport seam, two protocol adapters (OpenAI-compatible and Anthropic), credential resolution, and a
router that adds retries, circuit breaking, fallback and invocation observation. It is a leaf adapter
crate (ADR 0007): it knows nothing about sessions, storage or clients.

Relevant requirements: PRD 01 §11.3-11.4 (streaming, cancellation), §12 (providers, capabilities,
router, credentials), §24.2-24.3 (retries, circuit breakers); PRD 03 (testing layers); PRD 04 §3.7 and
§7 (provider observability).

## Layering

```text
 agent loop ──► dyn Provider ──► ProviderRouter ──► OpenAiCompatibleProvider ─┐
                                 retry / breaker     AnthropicProvider        │ dyn HttpTransport
                                 fallback / usage    (future adapters)        ▼
                                 InvocationObserver                    ReqwestTransport ──► network
```

| Module | Responsibility |
|---|---|
| `types` | Normalised request/response model (`ChatRequest`, `Message`, `ContentBlock`, `ChatResponse`, `Usage`, ...). Serialisable and `Clone`: this is the "normalised representation" of PRD 04 §7.3 and the unit of replay. |
| `stream` | `StreamEvent`, `ChatStream` (drop = cancel), `StreamAccumulator`. |
| `error` | `ProviderError` (adapter/router level) and `TransportError` (HTTP level). Distinct types. |
| `transport` | `HttpTransport` seam, `HttpRequest`/`HttpResponse`, `Headers` (redacting), `ReqwestTransport` (feature `reqwest-transport`, default on). |
| `sse` | Incremental, spec-correct SSE parser; chunk-split invariance is property-tested. |
| `provider` | `Provider` trait, `ProviderCapabilities`, request/capability checks. |
| `adapters` | `OpenAiCompatibleProvider`, `AnthropicProvider`. Wire types are private to each adapter. |
| `credentials` | `CredentialResolver`, `EnvResolver`, `FileResolver`, `ChainResolver`, `KeyringResolver` (stub). |
| `router` | `ProviderRegistry`, `ProviderRouter`, `InvocationObserver`, `UsageSink`, token estimation. |

Dependencies: `craft-domain` (ids and `ModelInfo`/`ModelCapabilities`), `craft-observability`
(`Secret`, `Redactor`, `RetryPolicy`, `retry_async`, `CircuitBreaker`, metrics catalog) and
`craft-config` (only the `CircuitBreakerConfig` and `CredentialRef` types that `craft-observability`'s
API already requires). ADR 0007's allowlist lists only `craft-domain` for this crate; the two extra
edges are leaf-to-leaf and acyclic, and the ADR table should be amended to record them. reqwest is
named only in `transport/reqwest_transport.rs`; there is no axum and no `cfg(test)` branch in any
production path.

## Normalised model

* `ChatRequest { model, system, messages, tools, tool_choice, params, response_format, metadata }`.
  `metadata` is local-only and is **never** sent to a provider. `params.extra` is an explicit
  pass-through of provider-specific body fields (it cannot override fields an adapter sets).
* `Message { role, content: Vec<ContentBlock> }` with `Text`, `ToolCall { id, name, arguments }`,
  `ToolResult { id, content, is_error }`, `Image { Reference | Base64 }` and `Reasoning { text,
  signature, redacted_data }`.
* `ChatResponse { id, model, content, finish_reason, raw_finish_reason, usage, request_id,
  provider_metadata }`. Anything without a normalised home (OpenAI `system_fingerprint`, Anthropic
  `stop_sequence`, citations, unknown content blocks, extra top-level fields) lands in
  `provider_metadata`; nothing is silently dropped.
* `FinishReason`: `Stop`, `Length`, `ToolCalls`, `ContentFilter`, `Refusal`, `Other`, always paired
  with the provider's own string in `raw_finish_reason`.
* `Usage` has `source: Reported | Estimated`. `input_tokens` always means the **whole prompt
  including cached tokens** (Anthropic's separate cache counters are folded in and also exposed as
  `cache_read_tokens`/`cache_write_tokens`), so numbers compare across providers. Adapters never
  invent usage: `ChatResponse.usage` is `None` when the provider reported none; the router fills an
  estimate (characters / 4) and marks it `Estimated`.

## Capability model

Capabilities exist at two levels and unsupported requests fail with
`ProviderError::Unsupported { capability }` before any network I/O; nothing is degraded silently.

1. **Provider level**: `Provider::capabilities() -> ProviderCapabilities` (streaming, tool calling,
   image input, reasoning, structured output, model listing, usage in streams). This is the protocol
   ceiling of the adapter. For example, `AnthropicProvider` reports `structured_output: false` and
   rejects `ResponseFormat::JsonSchema` and `seed`; a local OpenAI-compatible server can be built
   with tool calling disabled.
2. **Model level**: `Provider::model_metadata(model)` returns `craft_domain::ModelInfo` with
   `ModelCapabilities` (context window, max output, tools, streaming, images, reasoning, structured
   output). OpenAI-style `/models` does not describe capabilities, so adapters resolve them from, in
   order: explicit overrides (`builder.model_capabilities(model, caps)`), a small built-in table of
   well-known models, then the builder's default. The source is recorded in
   `capabilities.provider_specific["capability_source"]` (`override` / `builtin` / `default`). The
   built-in table is best-effort and will drift; set overrides for anything that matters (and for
   local models, whose defaults are deliberately conservative: 8192-token context, no images or
   reasoning).

`check_provider_supported` and `check_request_supported` are public so new adapters reuse the same
rules.

## Transport seam

```rust
#[async_trait]
pub trait HttpTransport: Send + Sync + Debug {
    async fn send(&self, req: HttpRequest, ctx: &CallContext) -> Result<HttpResponse, TransportError>;
}
```

* `HttpRequest { method, url, headers, body: Empty | Bytes | Json, timeout, idle_timeout }`;
  `timeout` bounds the wait for the response head, `idle_timeout` the silence between body chunks.
* `HttpResponse { status, headers, body: BoxStream<Result<Bytes, TransportError>> }`. Streaming and
  non-streaming calls share this one path; `collect_body(limit)` buffers with a size cap.
* Contract: honour `ctx.cancel` at every await point including while the body streams; honour the
  request timeouts and `ctx.deadline`; non-2xx statuses are **not** transport errors; never put
  header values, bodies or query strings in error messages. `Headers` and `RequestBody` redact
  credentials and prompts in `Debug`.
* `ReqwestTransport` (rustls): connect timeout from its builder; per-request head and idle timeouts;
  cancellation and deadline enforced on the head and on every body chunk; dropping the body closes the
  connection; redirects are followed only within the same origin and cross-origin redirects are
  returned as 3xx responses (reqwest does not strip `x-api-key`-style headers, so credentials are
  never allowed to leave the origin); a 3xx the adapter sees becomes a `Configuration` error.

Adapters pass a *child* `CallContext` to streaming sends so dropping the `ChatStream` cancels the
request without cancelling the caller.

## Streaming

`ChatStream` is a `Stream<Item = Result<StreamEvent, ProviderError>>`. Events:
`Start`, `TextDelta`, `ToolCallDelta { index, id?, name?, arguments_delta }`,
`ReasoningSummaryDelta`, `Usage` (cumulative; last wins), `ProviderMetadata`, `Finish { reason,
raw_reason }`, and `Error` (the serialisable form of a failure, used when recording streams;
live adapters yield `Err` items and `normalize_item` converts between the forms).

* `Provider::stream` returns `Err` for failures before the response begins (connection, HTTP status);
  failures afterwards are stream items.
* Dropping a `ChatStream` cancels it; `ChatStream::cancel()` cancels explicitly (the next poll yields
  `Err(Cancelled)` once, then ends). Cancelling the call context does the same.
* `StreamAccumulator` rebuilds a `ChatResponse`: tool-call fragments are assembled by `index`, text
  and reasoning merge into ordered blocks, and `finish()` fails with `StreamInterrupted` (no
  `Finish` seen) or `ResponseParse` (tool arguments are not valid JSON; empty arguments become `{}`).
  `snapshot()` yields a best-effort partial response for interrupted streams.
* OpenAI streams finish on `[DONE]` (or on a clean end after a `finish_reason`, which some servers do
  instead). Anthropic streams finish on `message_stop`. A body that ends earlier is
  `StreamInterrupted`.
* After the terminal event the adapter yields the final events first and then, on the next poll,
  reads the rest of the HTTP body to its end within a bounded budget (64 KiB, 250 ms), so the
  HTTP/1.1 connection returns to the pool. An end of body that has already arrived is consumed
  before `Finish` is handed out. A server that keeps the body open after the terminal event costs at
  most 250 ms before the stream ends and the connection is closed. Cancelling or dropping the stream
  stops the wait at once. Measurements: `docs/development/provider-compatibility.md`.

## Errors

| Kind | Typical source | Retryable |
|---|---|---|
| `Authentication` | 401 | no |
| `Authorization` | 403, exhausted quota/billing | no |
| `InvalidRequest` | 400/422 | no |
| `RateLimited { retry_after }` | 429 (`retry-after-ms`, `retry-after` seconds or HTTP date in any RFC 9110 form: IMF-fixdate, RFC 850, asctime; capped at 1 h) | yes |
| `ContextLengthExceeded` | provider code or message | no |
| `ModelNotFound` | 404 whose body identifies the model (Anthropic `not_found_error` naming it; OpenAI `model_not_found` code, at any status, or a message naming the model) | no |
| `Configuration` (HTTP 404) | any other 404: an unknown route, HTML/plain/empty body, an unrecognised error type. Points at `base_url`; the body is not echoed | no |
| `Server { status }` | 5xx incl. 529 overloaded, in-stream overload | yes |
| `Network`, `Timeout`, `StreamInterrupted` | transport | yes |
| `ResponseParse` | malformed JSON, bad tool arguments | no |
| `Cancelled` | caller | no |
| `Unsupported { capability }`, `Configuration` | local validation | no |
| `Unavailable { retry_after }` | circuit open / provider not registered (router only) | no (fallback-eligible) |

`Display` and `Debug` never contain headers, request or response bodies, or credentials. Only a short
message extracted from the provider's structured error body is kept (control characters stripped,
240 characters), scrubbed through the adapter's `Redactor` with the API key registered; for
`Authentication`/`Authorization` even that message is withheld from `Display` (providers echo key
fragments) and available only through `detail()`. Parse errors report position and category, never
content.

## Credentials

`CredentialResolver::resolve(&CredentialSpec) -> Secret<String>`. `CredentialSpec` is `Env`, `File`
or `Keyring` and converts from `craft_config::CredentialRef`.

* `EnvResolver`, `FileResolver` (refuses files readable by group or others on Unix, regular files up
  to 64 KiB only), `ChainResolver::standard(redactor)`.
* A resolver returns `Unsupported` for specs it does not handle (so chains move on) and
  `Authentication`/`Configuration` for specs it handles but cannot satisfy (the chain stops there).
* Resolved secrets are registered with the supplied `Redactor`; adapters register their key too.
* `KeyringResolver` is a documented extension point that returns `Unsupported`. To add OS credential
  store support, implement `CredentialResolver` over a keyring crate and place it ahead of the stub.
* Keys are `Secret<String>` everywhere: they are not `Display`/`Serialize`-able and appear in no log,
  error or event.

## Router

`ProviderRouter` implements `Provider`, so callers cannot tell it from a plain adapter.

* **Selection**: `CallContext.route` (`RouteHints`) resolves agent > session > project > router
  default; the model is `model_override` > the selecting binding's model > the request's model.
  `router.resolve(&hints)` is public for inspection and testing.
* **Retries**: per provider via `retry_async` and a `RetryPolicy` (backoff, jitter, optional budget);
  `retry-after` is honoured. Non-retryable errors (auth, invalid request, context length,
  unsupported, parse errors) are never retried.
* **Fallback**: after a provider's retries are exhausted or its circuit is open, the next entry of
  the fallback chain is tried (`fallback_chain` for all providers, `fallbacks_for(primary, ..)` per
  provider; a target may name its own model). `FallbackPolicy` decides which errors qualify: by
  default retryable errors and `Unavailable`; `also_on("model_not_found")` opts other kinds in;
  `never()` disables fallback. Cancellation never falls back.
* **Circuit breaker**: one `craft_observability::CircuitBreaker` per provider. Rate limits, 5xx,
  network errors, timeouts and interrupted streams count as failures; client errors do not. An open
  circuit rejects immediately with `Unavailable { retry_after }` and no I/O, so a failing provider
  cannot accumulate requests. Inject a manual `Clock` in tests. For streams the breaker's verdict is given when the stream ends
  (clean `Finish` is a success; an error or early end is a failure; a drop is neutral), using a fresh permit
  that may be unavailable if the circuit changed state meanwhile.
* **Streams**: retried and fallen back only until the **first event** is received. After that a
  failure is surfaced as an `Err` item and the stream is never silently restarted. Dropping the
  routed stream cancels it and closes the connection.
* **Deadline**: `CallContext.deadline` bounds the whole call including backoff sleeps.
* **Usage**: reported usage is passed through; absent usage is estimated and marked `Estimated`.
  `UsageSink::record_usage` is called per attempt that produced output (including `partial: true`
  for streams that failed or were dropped, since that output was billed).
* **Metrics** (catalog names): `craft_provider_requests_total`, `..._request_duration_seconds`,
  `..._tokens_total`, `..._failures_total`, `..._retries_total`.
* The response gets `provider_metadata["routed_provider"]` and `["routed_attempt"]`, for `complete()`
  and `stream()` alike: a routed stream carries them as one `ProviderMetadata` event immediately
  before `Finish`, so the accumulated response equals the buffered one.
* A proxy that answers an unknown model with `400 invalid_request_error` (observed live) yields
  `InvalidRequest`, not `ModelNotFound`: `also_on("model_not_found")` does not fire against it.

### Invocation observation (PRD 04)

`InvocationObserver` (defined here so the crate stays a leaf; the runtime implements it over its
repositories) receives `attempt_started(&AttemptStart)` and exactly one `attempt_finished(&AttemptRecord)`
per attempt, including attempts rejected by an open circuit and attempts dropped mid-stream
(`Cancelled`). A record carries the invocation/correlation/trace ids from the `CallContext`,
the overall and per-provider attempt numbers, provider, model, streaming flag, wall-clock start,
latency, time to first token, the effective backoff since the previous attempt, the retry reason
(the previous failure's kind label), the provider fallen back from, and the outcome
(`Succeeded { finish_reason, usage }`, `Failed`, `Rejected`, `Cancelled`). A failed attempt is never
overwritten by a successful retry. Raw payload capture is a transport concern: wrap an
`HttpTransport` to capture (and redact) request/response bytes subject to the capture policy; the
normalised request/response types are what the observer and replay layers use.

## Adding a provider

1. Create `adapters/<name>/{mod.rs, wire.rs, stream.rs}`. Keep wire structs private.
2. Implement `Provider`. Build requests with `HttpCore` (URL join, auth, default headers, timeouts),
   send with `send_checked` / `send_json`, and supply an `ErrorParser` that maps the provider's error
   schema (code/type first, status as fallback) to `ProviderError`; use `parse_retry_after`,
   `looks_like_context_length` and `error_for_status` helpers.
3. Validate requests with `request.validate()`, `check_provider_supported` and
   `check_request_supported`; return `Unsupported` for anything the wire format cannot carry.
4. For streaming, write a pure translator (payload to `StreamEvent`s) and drive it from
   `sse_events(resp.body)`; emit `Err(StreamInterrupted)` when the body ends before the terminal
   event; return `ChatStream::new(events, child_ctx.cancel)`; pass errors through
   `finish_stream_errors`.
5. Provide a builder taking `base_url`, key (`Secret`), headers, `Timeouts`,
   `Arc<dyn HttpTransport>` (default `ReqwestTransport`) and an optional `Redactor`. Reject missing
   or contradictory credentials in `build()`.
6. Add fixtures under `tests/fixtures/<name>/` and tests for the PRD 03 §7 matrix (below).
7. Document capabilities and any lossy mapping at the top of the adapter module.

## Test strategy and PRD 03 hooks

The three layers of PRD 03 plug into production abstractions; nothing in this crate is test-only.

| Layer | Seam provided here | Status |
|---|---|---|
| `MockedTransport` | `HttpTransport` trait (adapters take `Arc<dyn HttpTransport>`) | Interim: a minimal scripted transport in `crates/craft-provider/tests/common/` (ordered replies, request recording, body-drop tracking). **Replaced by `craft-provider-testing`** in wave 2b. |
| `MockedProvider` | `Provider` trait, `StreamEvent`, `ChatStream::from_items`, `StreamAccumulator` | Wave 2b |
| `MockedProviderServer` | Adapters accept `base_url`; `ReqwestTransport` is the default | Interim: `tests/reqwest_transport.rs` runs adapters against a raw `tokio::net::TcpListener` HTTP/1.1 server (no axum). Full server in wave 2b. |

Current coverage (all offline and deterministic; time is virtual in router tests):

* Per adapter: request construction (URL, auth headers, body), response parsing, finish-reason
  mapping, usage mapping, error mapping, streaming accumulation under every chunking, partial tool
  arguments, mid-stream error and truncation, cancellation dropping the body, capability reporting,
  unsupported-feature errors, secret absent from `Debug`/`Display`/errors.
* SSE: property tests for chunk-split invariance (random line endings, field mixes, byte-at-a-time),
  UTF-8 split inside a character, CRLF split across chunks, size limit, no panic on arbitrary bytes.
* Router: precedence, model override, fallback (and its absence for client errors), retry with a
  virtual clock and exact backoff, `retry-after`, breaker open/half-open/closed with a manual clock,
  no retry after the first stream event, drop/cancel of routed streams, observer called once per
  attempt, usage estimation, metrics.
* `ReqwestTransport`: timeouts (head, idle, deadline), cancellation before the head and mid-body
  (server observes the closed connection), incremental streaming, truncated chunked body, connection
  refused without URL leakage, cross-origin redirect refusal, same-origin redirect with credentials.

Compatibility matrix (PRD 03 §7): one row per capability and adapter, each cell naming the
`MockedTransport` and `MockedProviderServer` tests that cover it and whether live-recorded traffic
does too, in [`docs/development/provider-compatibility.md`](../development/provider-compatibility.md).
A test (`compatibility_matrix::the_matrix_names_only_tests_that_exist`) fails when that table names
a test that does not exist or leaves a supported capability uncovered at either layer.

No test needs credentials or external network; fixtures contain no real keys.

## Known limitations

* Anthropic: no structured output (use a forced tool call) and no `seed`; Messages `thinking` budget
  is derived from `reasoning_effort` and capped at half of `max_tokens`. When a request sets no
  `max_tokens`, the builder's `default_max_tokens` (8192) is sent, capped at the model's known
  output limit (built-in table or `model_capabilities` override). A thinking block with an empty
  signature is kept as reasoning without a signature and never sent back.
* OpenAI-compatible usage: `cache_read_tokens` comes from `prompt_tokens_details.cached_tokens`
  (or a proxy's top-level `cache_read_input_tokens`); `cache_write_tokens` from LiteLLM's
  `prompt_tokens_details.cache_creation_tokens` / `cache_write_tokens` or top-level
  `cache_creation_input_tokens`. `prompt_tokens` already includes both.
* OpenAI-compatible: tool-result `is_error` and assistant reasoning blocks cannot be sent back
  (the wire format has no field for them); only the first choice is used.
* The built-in model tables are heuristics.
* `model_metadata` is answered locally; no remote capability discovery.
* A stream's circuit-breaker verdict is best effort: it is taken at stream end with a fresh permit.
* No OS keyring integration yet (documented stub), no provider-side cancel API, no cost tables.
