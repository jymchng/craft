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
