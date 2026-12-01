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

## MockedProvider

`craft_provider_testing::provider::MockedProvider` implements the production
`craft_provider::Provider` trait exactly (no testing-only interface). It replaces the
**whole provider**, so no HTTP, serialisation or wire format is involved. Source:
`crates/craft-provider-testing/src/provider/`. Requirements: PRD 03 §5, §8.2, §10, §11.

### When to use it

Use the lowest-cost layer that validates the behaviour.

| You are testing | Use |
|---|---|
| Agent loop, tool execution, sessions, orchestration, retry/fallback in `ProviderRouter` | **`MockedProvider`** |
| An adapter's request/response mapping (OpenAI, Anthropic wire format) | `MockedTransport` |
| URL construction, headers, the real HTTP client, SSE over a socket | `MockedProviderServer` |

Do not use `MockedProvider` to test an adapter's wire format: it never sees one. It needs no
network, opens no ports and holds no global state; every instance is independent, so tests run in
parallel. `MockedProvider` is `Clone` (shared `Arc` state): give a clone, or
`Arc::new(mock.clone()) as Arc<dyn Provider>`, to the code under test and inspect the original.

### Quick start

```rust
let mock = MockedProvider::builder()
    .model("mock-model")
    .respond_with_text("Hello, world!")        // fallback: answers every call
    .build()?;
let response = mock.complete(request, &CallContext::new()).await?;
mock.assert_invocation_count(1);
```

The `respond_with_*`, `stream_chunks` and `fail_with` methods on the **provider builder** define the
*fallback* response (used whenever no scenario is eligible, never consumed). The same methods after
`.scenario()` define that scenario's response.

### Configuration

| Builder method | Meaning |
|---|---|
| `id`, `model`, `model_with_context_window`, `model_info(ModelInfo)` | provider id and model metadata. `list_models`/`model_metadata` answer from this. Default id `mock`, default model `mock-model`. |
| `context_window`, `max_output_tokens` | metadata for models added with `model` |
| `streaming`, `tool_calling`, `structured_output`, `image_input`, `reasoning`, `capabilities` | capability flags (default: all on). A request needing a missing capability fails with `ProviderError::Unsupported`, as with a real provider. |
| `default_params`, `default_temperature`, `default_reasoning_effort` | generation defaults, recorded as the invocation's `effective_params` |
| `default_usage`, `without_default_usage` | usage reported by responses that do not set their own (default 10 in / 5 out, `Reported`) |
| `provider_metadata` | entries added to every completion's `provider_metadata` |
| `strict_models` | unknown model ids fail with `ModelNotFound` (default: any model id is served using the first model's capabilities) |
| `enforce_context_window` | prompts whose estimated size (characters / 4, same heuristic as the router) exceeds the window fail with `ContextLengthExceeded` |
| `redactor` | redactor for opt-in content diagnostics |

`build()` returns `Result`; misconfiguration (bad ids, scenario without a response, `times(0)`, ...)
is reported as a `Configuration` error listing every problem. Builder methods never panic.

### Responses

`MockResponse` describes one answer; the same description yields the `ChatResponse` of
`complete()` and the `StreamEvent` stream of `stream()`:

```rust
MockResponse::text("Let me check.")
    .with_tool_call(MockToolCall::new("call-1", "get_weather").arguments(json!({"city": "Oslo"})))
    .finish_reason(FinishReason::ToolCalls)   // default: ToolCalls if a call is present, else Stop
    .usage_tokens(40, 12)                     // or .no_usage()
    .metadata("region", json!("eu"))
```

Supported: plain text, empty completion (`respond_with_empty()` or `""`), multiple blocks (text,
reasoning, tool calls), single/multiple/mixed tool calls with stable ids, structured output
(`respond_with_json`), every normalised `FinishReason` plus a raw reason string, usage reported or
absent, provider and per-response metadata, fixed response/request ids, `latency(Duration)`.
`MockToolCall::raw_arguments("{bad")` produces arguments that are not valid JSON: `complete()` then
fails with `ResponseParse` (and a stream fails at accumulation), exactly like a malformed adapter
response. Empty text blocks are dropped and adjacent text blocks merge, as a real stream
reconstruction does.

### Scenarios

```rust
let mock = MockedProvider::builder()
    .scenario().respond_with_tool_calls([call])            // consumed by invocation 0
    .scenario().respond_with_text("The task is complete.") // consumed by invocation 1
    .build()?;
```

Selection rules:

1. Scenarios are consulted in **definition order**. An invocation takes the first scenario that
   still has uses left **and** whose matcher accepts it, and consumes one use. A scenario that does
   not match is skipped and not consumed.
2. Repeat: `times(n)` (default 1), `repeat_forever()`.
3. Matchers (AND-combined): `when_model`, `when_last_user_message_contains`, `when_tools_present`,
   `when_tool_named`, `when_last_message_is_tool_result`, `on_invocation(index)` (0-based arrival
   order), `when_streaming`, `when(|view| ..)` (custom), or a prebuilt `InvocationMatcher` via
   `matching`.
4. If nothing is eligible the **fallback** serves (not consumed). With no fallback the call fails
   with a `ProviderError` of kind `Configuration` whose message starts with `EXHAUSTED_MARKER`
   (`MockedProvider::is_exhaustion_error(&e)`), is not retryable, contains no prompt content, and
   is recorded as `ScenarioSelection::Exhausted`. The mock never panics on exhaustion.
5. Requests rejected before selection (unsupported capability, invalid request, cancelled/expired
   context, strict-model or context-window rejection) consume no scenario and are recorded as
   `ScenarioSelection::Rejected`.

Concurrency: invocation numbering, scenario selection and recording are **one short critical
section** under a `std::sync::Mutex`, in the order calls arrive at the lock; the lock is never held
across `.await`. 64 concurrent calls therefore consume 64 distinct scenario uses with no duplicates or
skips, and `invocations()[i].index == i`. Matcher closures run inside the critical section: keep them
quick, side-effect free, and never call the same provider from them. Everything after selection
(latency, streaming) runs concurrently and unordered. `clear()` forgets recordings only; `reset()`
also restores scenarios and the counter.

### Streaming

`stream()` emits production `StreamEvent`s in a production `ChatStream`. Streams are either derived
from a response (`MockResponse::chunk_size(n)` splits text, reasoning and tool-call argument text
into pieces of at most `n` characters; `chunk_delay`, `latency` add virtual-time waits) or scripted:

```rust
.stream_chunks([
    MockStreamChunk::text("Checking. "),
    MockStreamChunk::tool_call_start(0, "call-1", "get_weather"),
    MockStreamChunk::tool_call_delta(0, "{\"ci"),          // partial arguments
    MockStreamChunk::tool_call_delta(0, "ty\":\"Oslo\"}"),
    MockStreamChunk::delay(Duration::from_millis(50)),      // tokio::time::sleep: pause()-friendly
    MockStreamChunk::usage_tokens(40, 12),
])
```

Script rules: chunks are emitted in the given order; a `Start` is inserted before the first event
chunk and a `Finish` appended (`ToolCalls` if any tool deltas, else `Stop`) unless the script has its
own. `MockStreamChunk::error(MockError)` ends the stream with an `Err` item (as the first chunk it is
a failure before any event, which the router retries; after other chunks it is a mid-stream failure,
which the router surfaces). `MockStreamChunk::truncate()` ends the stream without `Finish` (dropped
connection; `collect_response` yields `StreamInterrupted`). A script of only `truncate()` has no
events at all; an empty script is `Start` + `Finish`. `complete()` on a scripted scenario accumulates
the script, so a script ending in an error makes `complete()` fail.

Cancellation: dropping the `ChatStream`, `ChatStream::cancel()` and cancelling
`CallContext::cancel` all stop the stream promptly, even in the middle of a scripted delay, and the
invocation's `StreamRecord.status` becomes `StreamStatus::Cancelled` (visible without waiting for
the drop). Dropping a stream never cancels the caller's context. A deadline expiring during a delay
yields a `Timeout` item.

### Error simulation

`fail_with(MockError::..)` fails before any response (`stream()` returns `Err`). The mapping is onto
the real `ProviderErrorKind`s, so router retry/fallback/breaker logic reacts as it would to a real
provider.

| `MockError` | kind | status | retryable | router behaviour |
|---|---|---|---|---|
| `Authentication` | `Authentication` | 401 | no | surfaced, no retry, no fallback |
| `Authorization` | `Authorization` | 403 | no | surfaced |
| `InvalidRequest` | `InvalidRequest` | 400 | no | surfaced |
| `RateLimited { retry_after }` | `RateLimited` | 429 | yes | retried honouring `retry_after`, counts toward breaker |
| `ContextLengthExceeded` | `ContextLengthExceeded` | 400 | no | surfaced (opt-in fallback via `FallbackPolicy::also_on`) |
| `ModelNotFound` | `ModelNotFound` | 404 | no | surfaced (opt-in fallback) |
| `Server { status }` | `Server` | `status` | yes | retried, falls back, counts toward breaker |
| `Network` | `Network` | none | yes | as `Server` |
| `Timeout` | `Timeout` | none | yes | as `Server` |
| `ResponseParse` | `ResponseParse` | none | no | surfaced |
| `StreamInterrupted` | `StreamInterrupted` | none | yes | retried before the first event only |
| `Cancelled` | `Cancelled` | none | no | never retried, never falls back |
| `Unsupported { capability }` | `Unsupported` | none | no | surfaced |
| `Custom(ProviderError)` / `from_transport(TransportError)` | as given | as given | as given | as given |

Provider vs transport vs runtime: `MockedProvider` produces **provider** errors (what an adapter
hands to the runtime). `Network`/`Timeout` are what the production
`From<TransportError> for ProviderError` yields; use `MockError::from_transport` for an exact
transport failure, and `MockedTransport` to test the adapter's own HTTP-to-error mapping. Caller
cancellation and call deadlines are runtime conditions produced by the mock from the `CallContext`,
not scripted errors. Error messages name the simulation and never contain request content.

### Recording and assertions

Every `complete()`/`stream()` is recorded as an `Invocation`: `index`, `provider_id`, `model`,
`streaming`, the full `request` (messages, tools, tool choice, response format, metadata),
`effective_params`, `context` (invocation/correlation/trace ids, attempt, deadline flag, route
hints), `scenario` (which scenario served it), and `outcome` (`Response`, `Error`, or `Stream` with
status and the events the consumer received).

| API | Purpose |
|---|---|
| `invocations()`, `invocation(i)`, `last_invocation()`, `invocation_count()`, `clear()`, `reset()` | inspection |
| `scenario_status()` | per-scenario consumption |
| `check_invocation_count`, `check_called`, `check_all_scenarios_consumed`, `check_invocation(i, description, pred)` | return `Result<(), MockAssertionError>` (structured, assertable) |
| `assert_invocation_count`, `assert_called`, `assert_not_called`, `assert_all_scenarios_consumed`, `assert_invocation` | convenience wrappers that **panic** with the structured message (the only panicking APIs; use them in tests only) |
| `diagnostics()` | printable report |

Prompts routinely contain user data, so `Debug`/`Display` of invocations, `Diagnostics` and the
provider print **structure only** (roles, counts, tool names, scenario, outcome kind). Content is
opt-in: `mock.diagnostics().with_content()` or `invocation.display().with_content()`, and is then
redacted with the `craft_observability::Redactor` (literal secrets registered on the redactor passed
to `.redactor(..)`, plus token formats) and truncated to 200 characters per block.

### Two-turn tool-call agent conversation

```rust
let mock = MockedProvider::builder()
    .scenario()
        .label("ask for weather")
        .respond_with_tool_calls([MockToolCall::new("call-1", "get_weather")
            .arguments(json!({"city": "Singapore"}))])
    .scenario()
        .label("final answer")
        .respond_with_text("It is 31 degrees in Singapore.")
    .build()?;

let provider: Arc<dyn Provider> = Arc::new(mock.clone()); // what the runtime holds

// Turn 1: the runtime sends the user message and the tool definitions.
let reply1 = provider.complete(turn1, &ctx).await?;
assert_eq!(reply1.finish_reason, FinishReason::ToolCalls);
let (call_id, tool, args) = reply1.tool_calls()[0];        // ("call-1", "get_weather", {"city": ..})

// The runtime executes the tool and calls again with assistant blocks + tool result.
let turn2 = ChatRequest::new(model, vec![
    Message::user("Weather in Singapore?"),
    Message::assistant_blocks(reply1.content.clone()),
    Message::tool_results(vec![ContentBlock::tool_result("call-1", "31C, humid")]),
]);
let reply2 = provider.complete(turn2, &ctx).await?;
assert_eq!(reply2.text(), "It is 31 degrees in Singapore.");

mock.assert_invocation_count(2);
mock.assert_all_scenarios_consumed();
mock.assert_invocation(1, "second turn carries the tool result", |i| i.request.messages.len() == 3);
```

For loops of unknown length, use matchers instead of order:
`.scenario().repeat_forever().when_last_message_is_tool_result().respond_with_text("done")`
followed by `.scenario().repeat_forever().respond_with_tool_calls([..])`.

A complete, compiling version of this example is the crate-level rustdoc of
`craft_provider_testing::provider`.

### Using it with the router

`MockedProvider` instances register in the real `ProviderRegistry` and are driven by the real
`ProviderRouter` (see `crates/craft-provider-testing/tests/provider_errors.rs`): retry of a mocked rate
limit, fallback from a failing mock to a second mock, circuit-breaker tripping, and stream retry
only before the first event. Use `#[tokio::test(start_paused = true)]` so backoff and scripted
delays are virtual, and `craft_observability::ManualClock` for the breaker.
