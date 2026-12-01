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

<!-- ====================================================================== -->
<!-- SECTION: MockedProviderServer                                          -->
<!-- ====================================================================== -->

## MockedProviderServer

`craft_provider_testing::server::MockedProviderServer` is a real HTTP server on a loopback port that
emulates a provider API. Point a production adapter's `base_url` at it and the **real
`ReqwestTransport`** plus the real adapter run end to end over a socket: URL construction, headers,
authentication, serialisation, response parsing, SSE streaming, error mapping, timeouts and
cancellation. Source: `crates/craft-provider-testing/src/server/`. Requirements: PRD 03 §6, §8.3,
§10, §11, §14.3.

Use it when the *HTTP client itself* matters (it is the layer that proves the production transport and
an adapter work together). Use `MockedTransport` when no socket is needed (deterministic, virtual
time) and `MockedProvider` when HTTP is irrelevant. The server is a front end of the same
`common::MockEngine` as `MockedTransport`, so matching, sequencing, recording, strict/permissive
behaviour and redaction are identical (see the sections above).

### Quick start

```rust
use std::sync::Arc;
use craft_provider::{CallContext, OpenAiCompatibleProvider, Provider, ReqwestTransport};
use craft_provider_testing::server::MockedProviderServer;

let server = MockedProviderServer::builder()
    .openai()                                  // POST /v1/chat/completions, GET /v1/models
    .require_api_key("test-key")               // wrong or missing key => native 401
    .respond_with_text("Hello from the mock!") // answer #0 of the chat endpoint
    .build()
    .await?;

let provider = OpenAiCompatibleProvider::builder()
    .api_key("test-key")
    .base_url(server.openai_base_url())        // http://127.0.0.1:PORT/v1
    .transport(Arc::new(ReqwestTransport::new()?))
    .build()?;
let reply = provider.complete(request, &CallContext::new()).await?;
assert_eq!(reply.text(), "Hello from the mock!");

server.assert_request_count(1);
server.request(0)
    .assert_method("POST")
    .assert_path("/v1/chat/completions")
    .assert_bearer_token("test-key")
    .assert_model("mock-model")
    .assert_messages_contain("user", "hi");
server.assert_all_expectations_matched();
server.shutdown().await;
```

A complete, compiling version is the module rustdoc of `craft_provider_testing::server`.

### Lifecycle

| Step | Behaviour |
|---|---|
| `build().await` | Binds `127.0.0.1:0` (ephemeral port, loopback only) and starts **one** supervisor task. Bind failure is `ServerError::Bind { addr, source }`; inconsistent configuration is `ServerError::Configuration { problems }` (all problems listed). |
| non-loopback address | `bind(addr)` with a non-loopback address fails with `ServerError::NonLoopbackBind` unless `dangerously_allow_non_loopback_bind()` is called. The mock has no real authentication and records requests: do not expose it. |
| `local_addr()`, `base_url()` | The real bound address and `http://127.0.0.1:PORT`. `openai_base_url()` / `anthropic_base_url()` add `/v1`; `url(path)` builds any URL. |
| `shutdown().await` | Closes the listener (the port is free again), lets in-flight exchanges finish for the grace period (builder `shutdown_grace`, default 5 s; `shutdown_within(d)` overrides), then cancels waits and aborts what is left. Returns only when **all** spawned tasks ended (`task_monitor().live() == 0`). Idempotent. Returns a `ShutdownReport { graceful, connections_aborted, connection_panics, accept_errors }`. |
| `drop` without `shutdown` | Cancels the server's tokens and aborts the supervisor task. It never blocks, never panics and works outside a runtime. Aborted tasks end when the runtime next schedules them, so the **port is released shortly after the drop (the runtime's next turn), not inside `drop`**; the supervisor's `JoinSet` aborts every connection task when it is dropped. In-flight exchanges end as `ExchangeOutcome::ServerShutdown`. Prefer `shutdown().await` when a test must know that everything has ended. |

Task ownership: the only tasks are the supervisor (accept loop, owns the listener and a `JoinSet`) and
one task per connection, all under one `CancellationToken` pair (`stop` = graceful, `hard` = forceful).
Response bodies are polled by hyper inside the connection task and scripted delays are `tokio::time`
waits, so nothing is spawned per request. A panicking response function costs only its own connection
(counted in `ShutdownReport::connection_panics`). `TaskMonitor` (`server.task_monitor()`, cloneable)
counts live tasks and outlives the handle, so tests can prove that nothing leaked. There is no global
state; servers are independent and safe under Cargo's parallel test runner.

### Defining what the server answers

Three forms, which can be mixed.

1. **Routes**: `route(method, pattern)` returns the `ExpectationBuilder` of `MockedTransport`, so every
   matching criterion (`header`, `query`, `json_body_contains`, `body_contains`, `times`, `in_sequence`,
   ...) and every response form (`respond_with_json/text/raw/empty/sse/stream/error/sequence/fn`) is
   available. `pattern` may contain `{param}` segments; `route_with_params(method, pattern, |req, params|
   ..)` hands the percent-decoded parameters to the handler (`PathPattern` is public for custom use).
2. **A provider preset**: `.openai()` or `.anthropic()` registers the provider's standard routes and
   enables the scripting methods below. One server emulates one provider (their `/v1/models` collide).
3. **An ordered catch-all**: `respond_to_any(spec)` answers any request nothing claimed, FIFO.

Expectations are tried in declaration order, with the API-key guard first and the preset's routes last
(so custom routes override the preset). Strict mode (default): a request nothing can answer gets status
`501` (configurable with `unmatched_status`) and a body `{"mock_error": {"kind", "request_sequence",
"message", "hint"}}` plus `x-mock-error`; the body never echoes the request (no query, headers or
body), and a structured `MockError` is recorded (`mock_errors()`). Permissive mode (`permissive()` /
`permissive_with(spec)`): the fallback is served, the request is recorded as unmatched, no error.

Selection, sequencing and concurrency semantics are those of `MockEngine`: the request body is read
completely, then the request enters one short critical section (never held across `.await`) that
assigns the sequence number, records it, selects the expectation and consumes exactly one response of a
sequence, FIFO. **Arrival order is the order in which complete requests reach that critical section.**
Delays and streaming happen afterwards and never change which request received which response (a test
sends 64 concurrent requests with *decreasing* delays and checks the assignment).

### Provider presets and scripting

Scripting methods append to the **FIFO list of answers of the chat endpoint** (`POST
/v1/chat/completions` or `POST /v1/messages`). Whether an answer is JSON or SSE is part of the script, so
streaming against a JSON answer fails exactly like against a misbehaving provider.

| Method | Answer |
|---|---|
| `respond_with_text(t)`, `respond_with_tool_calls([ToolCall])`, `respond_with_reply(Reply)` | non-streaming `200` |
| `stream_text(t)`, `stream_tool_calls(..)`, `stream_reply(Reply)`, `stream_reply_with(Reply, StreamOptions)` | streaming `200 text/event-stream` |
| `respond_with_error(ApiError)` | provider-native error (status, schema, `retry-after`) |
| `respond_with_spec(ResponseSpec)` | anything else (malformed JSON, delays, transport failures, raw SSE) |
| `repeat_last_answer()` | the last answer repeats instead of failing the next request |
| `models(ids)`, `default_model(name)` | `GET /v1/models` content and the model reported in answers |
| `require_api_key(key)` | credentials guard (below) |

`Reply` is the provider-neutral script of one answer: `Reply::text`, `empty`, `tool_calls`, `json`,
`with_text`, `with_reasoning`, `with_signed_reasoning`, `with_tool_call(ToolCall)`, `finish_reason`,
`raw_finish_reason`, `usage_tokens` / `usage` / `no_usage`, `response_id`, `served_model`, `request_id`.
It mirrors `MockResponse`'s vocabulary and converts from the production `ChatResponse`
(`Reply::from_chat_response`). `MockResponse`, `MockToolCall` and `MockStreamChunk` expose no read
accessors, so the server cannot render them directly; `Reply::from_mock_response(&MockResponse).await`
bridges through the public `MockedProvider` API, so one scenario script can drive both the runtime-level
mock and the HTTP-level one. Latency and chunk pacing of the `MockResponse` are not carried over (use
`StreamOptions`).

The renderers behind the presets are public and return plain `ResponseSpec`s, so they work in any route
or in `MockedTransport` too: `emulation::openai::{chat_completion, chat_stream, models, error,
error_event, check_auth, ..}` and `emulation::anthropic::{message, message_stream, models_page, error,
error_event, check_auth, ..}`. `chat_completion_body`, `chat_stream_events`, `message_body`,
`message_stream_events` return the raw JSON / SSE events.

**Authentication emulation.** With `require_api_key(key)` every request under `/v1/` is checked before
any other route and never consumes a scripted answer:

| Provider | Required | Failure |
|---|---|---|
| OpenAI | `Authorization: Bearer <key>` | `401` `{"error": {"type": "invalid_request_error", "code": "invalid_api_key", ..}}` |
| Anthropic | `x-api-key: <key>` and `anthropic-version` | `401` `{"type": "error", "error": {"type": "authentication_error"}}`; missing version: `400 invalid_request_error` |

The adapter maps these to `ProviderErrorKind::Authentication` (tests run the real adapter with a wrong
key). Use clearly fake keys (`"test-key"`); the key is registered with the diagnostics redactor and never
printed (not even in `Debug` of the builder).

**Errors** (`ApiError`): `authentication` (401), `permission` (403), `invalid_request(msg)` (400),
`model_not_found(model)` (404), `rate_limited()` (429, `.retry_after(d)` adds the header, rounded up to
whole seconds), `context_length_exceeded()` (400, the providers' real wording), `server(5xx)`,
`overloaded()` (Anthropic `529 overloaded_error`, OpenAI `503`), each in the provider's own schema,
with `.message(..)` and `.request_id(..)` overrides.

### Streaming and SSE

Streamed bodies are **not buffered**: the server pulls the next chunk from the `StepPlayer` only when
the HTTP layer asks for more (the client reading), and yields to the scheduler after every chunk so each
scripted chunk is flushed as its own write (TCP_NODELAY is set). `text/event-stream` responses get
`Cache-Control: no-cache`. Framing comes from `SseEvent` (`event:`, `data:` per line, blank-line
terminator); provider terminal markers are part of the emulation (`data: [DONE]` for OpenAI,
`message_stop` for Anthropic).

`StreamOptions` controls delivery of a streamed `Reply`:

| Option | Effect |
|---|---|
| `chunk_size(n)` | text, reasoning and tool-argument text split into pieces of at most `n` characters (partial tool arguments) |
| `event_delay(d)` | silence before every event |
| `split_bytes(n)` | every event cut into body chunks of at most `n` bytes: one event arrives over several TCP writes |
| `without_terminal_marker()` | no `[DONE]` / `message_stop`, clean close |
| `without_usage()`, `without_pings()` | omit the OpenAI usage chunk / Anthropic `ping` events |
| `truncate_after(n)` | first `n` events, then a clean close (client sees a truncated stream) |
| `truncate_mid_event(n, bytes)` | `n` events plus the first `bytes` bytes of the next one, then a clean close |
| `abort_after(n)` | first `n` events, then the connection is aborted (client sees a transport error, not a clean EOF) |
| `error_after(n, ApiError)` | first `n` events, then a provider-native error event |
| `hang_after(n)` | first `n` events, then silence until the client disconnects: proves incremental delivery, drives idle timeouts and cancellation tests |

Raw scripts work too (`ResponseSpec::stream(200, steps)`): `StreamStep::Chunk`, `Delay`, `Error` (aborts
the connection), `End`, `Hang`; running out of steps is a clean close. A `ResponseSpec::error(..)` closes
the connection before any head, for every `TransportFailure` variant (a server cannot emulate a refused
connection or a client-side timeout; use `delayed(..)` or `Hang` for timeouts).

**Client disconnects and cancellation** are detected: when the client closes the connection (drops the
stream, cancels, times out) the HTTP layer drops the response body, the script stops and the exchange
ends as `ExchangeOutcome::ClientDisconnected`. `server.exchange(seq)` / `exchanges()` return an
`Exchange { sequence, status, outcome }` (`Pending`, `Completed`, `MockError`, `ScriptedAbort`,
`ClientDisconnected`, `ServerShutdown`); `wait_for_outcome(seq, outcome).await` and
`wait_until_finished(seq).await` are notification based. The engine additionally reports dropped bodies
through `interrupted_streams()` / `open_streams()` / `assert_streams_completed()`.

### Recording and assertions

| API | Purpose |
|---|---|
| `received_requests()`, `request_count()`, `last_request()`, `clear_requests()`, `unmatched_requests()`, `matched_route(&req)`, `expectation_status()`, `mock_errors()` | recorded `RecordedRequest`s (method, path, query, headers incl. repeated and case-insensitive, body, content type, sequence, `received_at`, matched expectation). These methods are synchronous. `clear_requests` keeps counting sequence numbers. |
| `wait_for_request().await`, `wait_for_request_count(n).await` | notification based (no polling, no sleeps); wrap in `tokio::time::timeout` |
| `assert_request_count`, `assert_all_expectations_matched`, `assert_no_mock_errors`, `assert_no_unmatched_requests`, `assert_request_matches(i, &matcher)`, `assert_requests_in_order(&[matchers])`, `assert_request_count_matching(&matcher, n)` | server-wide assertions (panic with the redacted diagnostic); `verify_*` / `check_*` return `Result` |
| `server.request(i)` / `server.last()` returning `RequestAssertions` | `assert_method`, `assert_path`, `assert_query`, `assert_header(_present)`, `assert_bearer_token(key)`, `assert_api_key(header, key)`, `assert_content_type`, `assert_json_contains`, `assert_json_pointer`, `assert_model`, `assert_messages_contain(role, text)`, `assert_tools(names)`, `assert_param(name, value)`, `assert_streaming(bool)`, `assert_matches(&matcher)`; each also as non-panicking `check_*` returning `AssertionError` |

`assert_messages_contain` understands both providers' serialisation (string or block content, the
Anthropic top-level `system`, OpenAI `role: "tool"` and Anthropic `tool_result` blocks). Credentials are
compared **without being printed**; failure messages name JSON pointers, roles and counts, never request
bodies or secret values; every free-text fragment passes through the server's redactor. The `assert_*`
helpers (and only they) panic; the mock itself never does.

### Security

Loopback by default (non-loopback needs the loudly named opt-in); dummy keys only; request bodies are
never logged or printed (diagnostics show lengths unless `Diagnostics::with_bodies()` is passed to the
builder); sensitive headers and query values are redacted in every `Debug`/`Display`; the mock-error
answer never echoes the request. Request bodies are bounded (`max_request_body_bytes`, default 16 MiB; a
larger declared `content-length` gets `413`, such requests are not recorded). The server accepts any
HTTP/1.1 client on the loopback interface and is not hardened for hostile input: it is test
infrastructure.

### Wire-format fidelity

`tests/server_wire_formats.rs` compares the key paths of every emulated payload (non-streaming bodies,
each SSE chunk kind, error bodies, models) with the fixtures in
`crates/craft-provider/tests/fixtures/{openai,anthropic}/` (optional keys that fixtures trim are listed
explicitly), `tests/server_adapters.rs` runs each scenario through the real `OpenAiCompatibleProvider`
and `AnthropicProvider` and `tests/server_proptest.rs` checks that for arbitrary scripts the streamed
and non-streamed answers accumulate to the same response for both providers.

Known emulation notes: Chat Completions cannot interleave text and tool calls (a reply that does is
flattened identically in JSON and stream); the Messages API always reports usage (a stream of a reply
with `no_usage()` makes the adapter yield zero usage); `FinishReason::ContentFilter` has no Anthropic
stop reason and maps to `Other`; Anthropic non-streaming `tool_use.input` cannot carry invalid JSON (it
is sent as a JSON string; the stream carries it verbatim).

### Provider-compatibility matrix (covered by `server_adapters.rs`, run per provider)

The authoritative matrix, one row per capability and adapter with the tests of both layers and the
live-recorded coverage, is [`provider-compatibility.md`](provider-compatibility.md); a test fails
when it names a test that does not exist. Connection reuse over real HTTP (one pooled connection
for N sequential buffered or streamed calls) is pinned by `server_connection_reuse.rs` with
`MockedProviderServer::accepted_connections()`. The table below summarises `server_adapters.rs`.

| Capability | OpenAI-compatible | Anthropic |
|---|---|---|
| Authentication (missing / wrong key => `Authentication`) | yes | yes (+ `anthropic-version`) |
| Endpoint construction, serialisation, model, messages, tools, params | yes | yes |
| Text, empty, tool call, multiple / mixed tool calls | yes | yes |
| Streaming text, streaming tool calls with partial arguments, usage, finish reasons | yes | yes |
| Errors: 400, 401, 403, 404, 429 + `retry-after`, 5xx, context length, overloaded | yes | yes |
| Malformed JSON, unparsable tool arguments | yes | yes |
| Mid-stream abort, mid-stream error event, truncation, missing terminal marker, event cut mid-way | yes | yes |
| Response / idle timeout, cancellation (call context, dropped stream) | yes | yes |
| `list_models` (Anthropic: paginated) | yes | yes |
| Router: retry on 429, retry before first event, fallback OpenAI -> Anthropic | yes | yes |

### Adding a new provider's server tests

1. Add a `Dialect` and a module under `server/emulation/` that renders the provider's real payloads
   (non-streaming, SSE, models, errors) as `ResponseSpec`s from `Reply`; check the key paths against
   fixtures in `craft-provider/tests/fixtures/<provider>/` in `tests/server_wire_formats.rs`.
2. Add the provider's routes and auth check to `MockedProviderServerBuilder::assemble`.
3. Add a `Flavor` to `tests/server_adapters.rs` (`builder`, `provider`, `chat_path`) so every scenario
   runs against it, and a router fallback test in `tests/server_router.rs`.

<!-- ===================== END SECTION: MockedProviderServer ================= -->

<!-- ====================================================================== -->
<!-- SECTION: Live recording and replay                                     -->
<!-- ====================================================================== -->

## Live recording and replay

The three mock layers above are scripted by hand. `craft_provider_testing::recording` closes the loop
with reality: traffic of a **live** endpoint is recorded once through the production adapter and then
replayed forever, offline and deterministically, through each mock layer. Full guide, environment
variables, cassette format and the re-recording procedure: [`live-testing.md`](live-testing.md).
Two dialects are recorded: Anthropic Messages (`fixtures/recorded/anthropic/`,
`recorded_anthropic.rs`) and OpenAI-compatible Chat Completions through a LiteLLM proxy
(`fixtures/recorded/openai/`, `recorded_openai.rs`); the agent loop is recorded once per dialect
in `craft-runtime` (`agent_recorded.rs`, `agent_recorded_openai.rs`).

```text
  live test (#[ignore] + env-gated)              default suite (offline)
  ---------------------------------              -----------------------
  AnthropicProvider                              AnthropicProvider
       |                                              |
  RecordingTransport --tee--> Cassette --+--> MockedTransport            (no socket)
       |                      + Golden   +--> MockedProviderServer + ReqwestTransport
  ReqwestTransport                       +--> MockedProvider             (no HTTP)
       |
  live endpoint
```

| Piece | Role |
|---|---|
| `RecordingTransport` | Wraps any `HttpTransport` (live tests wrap `ReqwestTransport`). Passes every result through unchanged and tees it into memory: request, status, headers and each body chunk with its boundaries and timing. Never buffers the stream. Spawns nothing; a dropped body is recorded as `StreamEnd::Dropped`. |
| `Cassette` | Ordered, sanitised exchanges plus metadata (`scenario`, `provider`, `model`, `endpoint_kind`, `origin: live \| synthetic`, `recorded_at`, `craft_git_rev`, `notes`). Stable JSON (pretty, sorted keys), `format_version` 1; the loader rejects any other version. |
| `recording::sanitize` | What a cassette may contain: credential header values dropped at capture, response headers through an allow-list, request ids replaced by placeholders, no host, then a `craft_observability::Redactor` content pass and an opaque-token scrub. `sanitize::leaks` is the check run over every committed cassette. |
| `Cassette::mocked_transport(&opts)` / `into_mocked_transport()` | A strict `MockedTransport` serving the exchanges in order, each once. |
| `Cassette::mocked_server(&opts).await` / `into_mocked_server().await` | A strict loopback `MockedProviderServer` serving the same exchanges, so `ReqwestTransport` and the adapter run the full production path offline. |
| `Cassette::to_mocked_provider().await` | A `MockedProvider` whose scenarios are the **normalised** results (`normalized_results()`: every recorded response parsed by the real adapter), for runtime-level tests without HTTP. |
| `Golden`, `GoldenRecorder` | The normalised `ChatRequest` and outcome of every provider call of a scenario, stored next to the cassette as `<scenario>.expected.json`. A replay must reproduce it exactly. |

`ReplayOptions` controls a replay: `matching` (`Normalized`, the default: method, path and the
normalised body, that is model, stream flag, system text, message roles and content, tool names;
`Structure`: the same without text; `MethodAndPath`), `timing` (`Instant`, the default, or
`Recorded`, which replays the recorded inter-chunk delays and is virtual-time friendly) and
`rechunk(n)` (re-cut every body into `n`-byte chunks to stress the SSE and JSON parsers).
**Tool-call ids are never compared by the matcher**: they are values a model invented.

What uses it:

* `crates/craft-provider-testing/tests/live_anthropic.rs`: the live scenarios and the recorder.
  `#[ignore]` **and** gated on `CRAFT_LIVE_ANTHROPIC_BASE_URL`, so the default suite can neither run
  nor fail them (PRD 03 §8.7).
* `crates/craft-provider-testing/tests/recorded_anthropic.rs`: default suite. Every committed cassette
  under `crates/craft-provider-testing/fixtures/recorded/anthropic/` times {`MockedTransport`,
  re-chunked at 1, 7 and 64 bytes, recorded timing, `MockedProviderServer`, `MockedProvider`} must
  reproduce its golden; the adapter must still send the recorded wire requests (same path, same
  headers, equal JSON body); the built-in Anthropic emulation is compared structurally with the
  live payloads.
* `crates/craft-runtime/tests/agent_recorded.rs`: one recorded tool conversation of the real
  `AgentRunner`, replayed through `MockedProviderServer`.

Only the Anthropic Messages route has live coverage. The endpoint used for the recordings has no
OpenAI-compatible route, so there are **no OpenAI recordings**; `OpenAiCompatibleProvider` is covered
by hand-written fixtures and emulation only.

<!-- ===================== END SECTION: Live recording and replay ============ -->
