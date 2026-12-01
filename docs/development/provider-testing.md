# Provider testing

`craft-provider-testing` provides deterministic test doubles for the provider layer (PRD 03).
Three layers exist on purpose; use the cheapest one that validates the behaviour under test.

<!-- ====================================================================== -->
<!-- SECTION: MockedTransport + common building blocks                      -->
<!-- ====================================================================== -->

## MockedTransport + common building blocks

Crate: `craft-provider-testing`, modules `transport` and `common`. Production crates must never
depend on it (dev-dependency from `tests/` only).

### Which layer do I use?

```text
                     Application / Agent tests
                               |
                 +-------------+-------------+
                 |                           |
           MockedProvider              Real provider adapter
        (implements `Provider`)        (OpenAiCompatible / Anthropic)
                                               |
                                        MockedTransport      <- no listener, in-process
                                               |
                                  ReqwestTransport (production HTTP client)
                                               |
                                      MockedProviderServer   <- real loopback listener
```

| Use | When |
|---|---|
| `MockedTransport` | Testing an **adapter**: URL, headers, auth, request serialisation, response parsing, error mapping, SSE parsing, timeouts, cancellation. No port, fully deterministic, virtual-time friendly. |
| `MockedProvider` | Testing the **agent runtime** or anything that consumes `dyn Provider`, where HTTP is irrelevant. |
| `MockedProviderServer` | Testing that the **production HTTP client** (`ReqwestTransport`) plus the adapter work end to end over a real socket. |

`MockedTransport` and the server share the `common` module, so matching, sequencing, recording,
strict/permissive behaviour and redaction are defined exactly once.

### Quick start

Complete example (compiled and run as `crates/craft-provider-testing/tests/transport_doc_example.rs`):

```rust
use std::sync::Arc;
use std::time::Duration;

use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, Message, OpenAiCompatibleProvider, Provider, ProviderErrorKind,
};
use craft_provider_testing::common::{RequestMatcher, ResponseSequence, ResponseSpec};
use craft_provider_testing::transport::MockedTransport;
use serde_json::json;

const DUMMY_KEY: &str = "dummy-api-key-for-tests";

fn completion(text: &str) -> serde_json::Value {
    json!({
        "id": "chatcmpl-1", "model": "mock-model",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": text},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
    })
}

#[tokio::test(start_paused = true)] // virtual time: the 2 s delay below costs nothing
async fn adapter_retries_scenario_with_a_mocked_transport() {
    // 1. Describe the provider's side of the conversation.
    let transport = MockedTransport::builder()
        .redact_secret(DUMMY_KEY) // scrub the key from any diagnostic
        .expect_request()
        .method("POST")
        .path("/v1/chat/completions")
        .header("authorization", format!("Bearer {DUMMY_KEY}"))
        .json_body_contains(json!({"model": "mock-model", "messages": [{"role": "user"}]}))
        .respond_with_sequence(ResponseSequence::new([
            // first attempt is throttled ...
            ResponseSpec::json(429, json!({"error": {"message": "slow down"}}))
                .with_header("retry-after", "1"),
            // ... the second succeeds, after a (virtual) delay.
            ResponseSpec::json(200, completion("Hello!")).delayed(Duration::from_secs(2)),
        ]))
        .expect_request()
        .method("GET")
        .path("/v1/models")
        .at_most(1)
        .respond_with_json(200, json!({"data": []}))
        .build();

    // 2. Hand a clone to the production adapter; keep one for inspection.
    let provider = OpenAiCompatibleProvider::builder()
        .api_key(DUMMY_KEY)
        .transport(Arc::new(transport.clone()))
        .build()
        .unwrap();
    let request = || ChatRequest::new(ModelId::new("mock-model").unwrap(), vec![Message::user("hi")]);

    // 3. Exercise it.
    let first = provider.complete(request(), &CallContext::new()).await.unwrap_err();
    assert!(matches!(first.kind(), ProviderErrorKind::RateLimited { .. }));
    assert_eq!(first.retry_after(), Some(Duration::from_secs(1)));
    let second = provider.complete(request(), &CallContext::new()).await.unwrap();
    assert_eq!(second.text(), "Hello!");

    // 4. Assert what the adapter actually sent.
    transport.assert_request_count(2);
    transport.assert_all_expectations_matched(); // `/v1/models` had `at_most(1)`
    transport.assert_no_mock_errors();
    transport.assert_request_matches(
        1,
        &RequestMatcher::new()
            .header_present("authorization")
            .json_pointer("/messages/0/content", json!("hi")),
    );
    // The key is available explicitly, and never in Debug/diagnostics.
    let sent = transport.last_request().unwrap();
    assert_eq!(
        sent.header("authorization").unwrap().expose(),
        format!("Bearer {DUMMY_KEY}")
    );
    assert!(!format!("{sent:?}").contains(DUMMY_KEY));
}
```

Rules of thumb:

* Keep one `MockedTransport` clone for inspection; clones share all state (it is an `Arc` inside).
* Use `#[tokio::test(start_paused = true)]` whenever delays, timeouts or idle behaviour are involved.
* Use dummy credentials only (`"dummy-api-key-..."`). Never put secret-shaped literals in tests;
  GitHub push protection rejects them.
* Realistic payloads: read the adapter fixtures through
  `craft_provider_testing::fixtures::transport_support` instead of duplicating JSON.

### Defining responses

Two forms, which can be mixed.

**Matcher expectations** (`expect_request()`): "a request like this gets that response".

```rust
let transport = MockedTransport::builder()
    .expect_request()
        .method("POST").path("/v1/chat/completions")
        .json_body_contains(json!({"model": "mock-model"}))
        .times(2)                                   // default: exactly once
        .respond_with_json(200, response)
    .build();
```

**Ordered shorthand**: responses added directly on the builder form one anonymous sequence that
answers any request not claimed by an expectation, one response per request, FIFO.

```rust
let transport = MockedTransport::builder()
    .respond_with_json(200, first)
    .respond_with_json(429, rate_limit)
    .respond_with_json(200, ok)
    .build();
```

Response constructors (all also available as `respond_with_*` on the expectation builder and the
transport builder; `ResponseSpec` is the underlying data type):

| Method | Result |
|---|---|
| `json(status, Value)` | JSON body, `content-type: application/json` |
| `text(status, s)` | `text/plain; charset=utf-8` |
| `raw(status, bytes)` | raw bytes, no content type unless `.with_content_type(..)` |
| `empty(status)` | no body |
| `sse(events)` | `200`, `text/event-stream`, one chunk per `SseEvent` (`SseEvent::json(&v)`, `::data("..")`, `::done()`, `.event("name")`) |
| `sse_body(bytes, chunk_size)` | an already framed SSE body (fixtures), split into chunks |
| `stream(status, steps)` | a script of `StreamStep::{Chunk, Delay, Error, End, Hang}` |
| `error(TransportFailure)` | the call fails: `ConnectionRefused`, `Timeout(phase)`, `Io`, `Tls`, `Cancelled` |
| `.with_header(n, v)`, `.with_content_type(..)`, `.with_status(..)`, `.delayed(d)` | modifiers |

`respond_with_sequence(ResponseSequence)` gives one expectation its own FIFO list (retry
scenarios); `respond_with_fn(|req| ResponseSpec)` computes the response from the request.
`OnExhausted::RepeatLast` makes a sequence sticky instead of failing after the last response.

Stream steps: `Chunk` delivers bytes, `Delay` is silence (consecutive delays add up, which is what
the request's idle timeout is measured against), `Error` fails the body mid-stream, `End` ends it
cleanly, `Hang` stalls until cancellation, a timeout or drop. Running out of steps is a clean end,
so a truncated SSE stream is just a body that stops mid-event.

### Request matching reference

`RequestMatcher` is an "and" of criteria; an empty matcher matches everything. All builder methods
exist on `ExpectationBuilder` with the same names.

| Criterion | Methods | Notes |
|---|---|---|
| method | `method("POST")` | case-insensitive |
| URL | `url(..)` | full URL including query, compared after URL normalisation |
| path | `path`, `path_prefix`, `path_glob` | glob: `*` within a segment, `**` across segments, `?` one character |
| query | `query(n, v)`, `query_present(n)`, `query_absent(n)` | values percent-decoded; a repeated name matches if any value does |
| headers | `header(n, v)`, `header_present`, `header_absent`, `header_contains(n, s)` | names case-insensitive, values case-sensitive |
| JSON equality | `json_body(v)` | strict structural equality, key order irrelevant |
| JSON subset | `json_body_contains(v)` | see below |
| JSON pointer | `json_pointer("/a/0/b", v)`, `json_pointer_present(p)` | RFC 6901 |
| raw body | `body(bytes)`, `body_contains(bytes)`, `body_empty()` | |
| sequence | `request_sequence(n)` | zero-based arrival number |
| custom | `predicate("label", \|req\| bool)` | runs inside the mock's critical section: keep it cheap, never call back into the same mock |

`json_body_contains` semantics: objects require every expected key to exist with a (recursively)
matching value, extra actual keys are ignored; arrays require the expected elements to appear **in
order as a subsequence** of the actual array (extra elements allowed, `[]` matches any array); scalars
and `null` must be equal (an expected `null` requires the key to exist). Use `json_pointer` for
positional assertions.

Every matcher can explain itself: `matcher.explain(&req)` returns `MatchOutcome::Mismatch { reasons }`
listing *every* failed criterion. Reasons name pointers and kinds of difference (`missing key at
/messages/0`, `type differs ...`), never JSON values; sensitive header/query values print as
`[REDACTED]`.

### Sequencing and concurrency semantics

All selection happens in `MockEngine::handle` under **one short `std::sync::Mutex` critical section
that never spans an `.await`**:

1. *Arrival order* is the order in which concurrent `send` calls acquire that lock. Inside it the
   mock assigns the request sequence number (unique, gap-free, zero-based; keeps counting after
   `clear_requests`), stamps the injected clock, records the request, selects an expectation and
   consumes one response.
2. Expectations are tried in **declaration order**; the first that matches, is not exhausted and is
   not blocked by ordering wins. The ordered shorthand sequence is tried after all explicit
   expectations (a request that matches an exhausted expectation falls through to it).
3. A response sequence (per-expectation or shorthand) is consumed **FIFO, each response exactly
   once**, even under concurrency. Which concurrent caller gets which response is decided by arrival
   order only; delays are applied *after* assignment, so a slow response never changes who got what.
4. `times(n)` (exactly), `at_least(n)`, `at_most(n)`, `any_times()`, default exactly once (sequences:
   their length). `in_sequence()` chains expectations: one is blocked until every earlier
   `in_sequence` expectation reached its minimum, and closes once a later one was hit.
5. Failure priority for a request nothing can answer: matching-but-exhausted expectation
   (`SequenceExhausted`), matching-but-out-of-order (`OutOfSequence`), exhausted shorthand sequence
   (`SequenceExhausted`), no match at all (`UnexpectedRequest` with the nearest expectations and why
   each failed).

A poisoned mutex (a panicking predicate) is recovered, so one failing test cannot wedge another.
There is no global state; every mock is independent and safe under Cargo's parallel test runner.

### Strict and permissive mode

* **Strict (default)**: an unanswerable request makes `send` return
  `Err(TransportError::Other("mock error: ..."))`. The message holds method and path only. The
  structured `MockError` is recorded (`transport.mock_errors()`), and the request is recorded as
  unmatched. Missing expectations are detectable via `verify_expectations()`.
* **Permissive**: `.permissive()` (fallback `404` JSON) or `.permissive_with(spec)`. Unanswerable
  requests get the fallback, are still recorded, and show up in `unmatched_requests()`. No error is
  recorded.

A request whose `CallContext` is already cancelled or past its deadline fails immediately and is
**not** recorded (it never reached the "network").

### Inspection and assertions

| Method | Purpose |
|---|---|
| `received_requests()`, `request_count()`, `last_request()`, `clear_requests()` | recorded `RecordedRequest`s |
| `unmatched_requests()`, `expectation_status()`, `mock_errors()` | what was not answered / progress per expectation |
| `open_streams()` | response bodies alive: zero proves connections were released |
| `wait_for_request_count(n).await` | async wait (wrap in `tokio::time::timeout`) |
| `verify_request_count(n)`, `verify_expectations()`, `verify()`, `verify_request_matches(i, &matcher)`, `verify_streams_completed()` | return `Result<(), MockError>` |
| `assert_request_count(n)`, `assert_all_expectations_matched()`, `assert_no_mock_errors()`, `assert_no_unmatched_requests()`, `assert_streams_completed()`, `assert_request_matches(i, &matcher)` | panic with the formatted, redacted diagnostic |

The mock itself never panics; only the `assert_*` helpers do, so tests (not the mock) decide.
`RecordedRequest` exposes `sequence()`, `method()`, `url()`, `path()`, `query()`, `headers()`,
`header(name)`, `body()`, `json_body()`, `content_type()`, `received_at()` (offset from the injected
`Clock`, never the wall clock) and `matched_expectation()`.

Time, cancellation and timeouts follow the `HttpTransport` contract: `req.timeout` bounds the head
(`Timeout(Response)`), `req.idle_timeout` bounds silence between chunks (`Timeout(Idle)`),
`ctx.deadline` bounds everything (`Timeout(Deadline)`), `ctx.cancel` aborts delayed heads and stalled
bodies promptly (`Cancelled`). A scripted wait that is at least as long as a limit counts as hitting
it. Everything uses `tokio::time`, so `start_paused = true` runs instantly and exactly.

### Redaction

* `RecordedRequest` `Debug`/`Display` never print values of sensitive headers (`authorization`,
  `proxy-authorization`, `x-api-key`, `api-key`, `cookie`, `set-cookie`, anything containing `token`,
  `secret` or `key`), sensitive query values, URL credentials or the body (length only).
* Raw access is explicit: `header(name).expose()`, `headers_raw()`, `url()`, `body()`.
* `Diagnostics` (`transport.engine().diagnostics()`) renders requests and errors through
  `craft_observability::Redactor`. Bodies are **not** printed unless you opt in with
  `Diagnostics::new().with_bodies()` (passed to the builder via `.diagnostics(..)`); they are then
  redacted and truncated. `.redact_secret(dummy_key)` registers the literal key with the redactor.
* `MockError` `Display` and the `TransportError` message never contain query strings, headers or
  bodies.

### Building another front end on `common`

The HTTP server (and any future front end) reuses `common`:

1. Implement `ExpectationSink` on your builder (wrapping `MockEngineBuilder`) to get the fluent
   `ExpectationBuilder<P>` for free.
2. Per request: build an `IncomingRequest` (`new(method, url)`, `with_headers`, `with_body`), call
   `engine.handle(incoming)`, and play the returned `ResponseSpec`.
3. Playback: `wait_for_head(spec.delay(), &PlayContext)` for the head, then for
   `ResponseBody::Stream` drive a `StepPlayer` (`Played::{Chunk, Failed, End}`); map
   `TransportFailure` to whatever your wire does (abort the connection). Track streams with
   `engine.track_stream(sequence)` so dropped-early bodies are detectable.

<!-- ====================== END SECTION: MockedTransport ================== -->
