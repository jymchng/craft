# PRD 03: Provider Testing Strategy

## 1. Objective

Design and implement a comprehensive, deterministic, extensible provider-testing architecture for Craft.

The architecture must provide three complementary testing layers:

1. **MockedTransport** — a low-level mock of the HTTP/transport abstraction.
2. **MockedProvider** — a provider-level mock implementing Craft's production provider interface.
3. **MockedProviderServer** — a local HTTP server emulating provider APIs and exercising the actual production HTTP transport, serialization, deserialization, and streaming paths.

The testing system must allow developers to test provider integrations, agent execution, tool calling, streaming, error handling, retries, cancellation, and provider-specific behavior without external API access, real credentials, or network dependencies.

The implementation must be idiomatic Rust, asynchronous, deterministic, safe for concurrent tests, and compatible with Craft's existing architecture.

## 2. Architectural Principles

### 2.1 Three Distinct Testing Layers

The three components serve different purposes and must not be collapsed into one abstraction.

```text
                    Application / Agent Tests
                              |
                  +-----------+-----------+
                  |                       |
            MockedProvider          Real Provider Tests
                  |                       |
          Provider Interface       Provider Adapter
                                          |
                                  MockedTransport
                                          |
                                    HTTP Client
                                          |
                                  MockedProviderServer
                                          |
                                     Local HTTP
```

**MockedTransport**
- Tests provider adapters at the transport boundary.
- Does not require a network listener.
- Provides deterministic HTTP request/response simulation.

**MockedProvider**
- Tests the agent runtime and higher-level application behavior.
- Implements the same provider interface as production providers.
- Avoids HTTP serialization and protocol details when those are irrelevant to the test.

**MockedProviderServer**
- Tests actual provider adapters through their production HTTP client.
- Uses a real local HTTP listener.
- Exercises URL construction, headers, serialization, response parsing, streaming, and error handling.

Tests must use the lowest-cost layer that adequately validates the behavior. Critical provider integration behavior must also be covered by MockedProviderServer.

### 2.2 Production Abstractions Must Be Reused

- Do not introduce a separate testing-only provider interface.
- Do not modify production provider behavior merely to accommodate tests.
- Reuse the existing transport abstraction wherever possible.
- Reuse the production provider interface for MockedProvider.
- Avoid test-only conditionals in production code.
- Keep test utilities independent of individual provider implementations where practical.

### 2.3 Determinism

Tests must not depend on:
- External API availability.
- External credentials.
- Real network access.
- Fixed ports.
- Wall-clock timing assumptions.
- Random response ordering.
- Shared mutable global state.

Provide explicit controls for delays, timeouts, response ordering, and streaming behavior.

## 3. Crate and Module Organization

Inspect the existing Cargo workspace before deciding where the implementation belongs.

Prefer a dedicated testing crate if the existing architecture supports it:

```text
crates/
  craft-provider/
  craft-provider-openai/
  craft-provider-anthropic/
  craft-provider-testing/
```

Alternatively, if provider abstractions are organized differently, place the testing utilities in the appropriate existing crate.

The final organization should expose:

```rust
pub struct MockedTransport;
pub struct MockedTransportBuilder;

pub struct MockedProvider;
pub struct MockedProviderBuilder;

pub struct MockedProviderServer;
pub struct MockedProviderServerBuilder;
```

Additional supporting types may include:

```rust
pub struct MockRequest;
pub struct MockResponse;
pub struct MockExpectation;
pub struct MockScenario;
pub struct MockToolCall;
pub struct MockStreamChunk;
pub struct RequestMatcher;
pub struct ResponseSequence;
pub struct RecordedRequest;
pub struct MockServerConfig;
```

These names are illustrative. Follow existing Craft naming and module conventions.

Keep implementation details private unless a public API is necessary.

## 4. MockedTransport

### 4.1 Purpose

MockedTransport simulates the transport layer used by real provider adapters.

It must implement the same transport trait or abstraction used by production provider clients.

### 4.2 Request Interception

Capture outgoing requests, including:

- HTTP method.
- Full URL.
- Path.
- Query parameters.
- Headers.
- Request body.
- Content type.
- Request sequence number.

Provide safe access to request bodies and headers.

Sensitive values, including authorization headers and API keys, must be redacted in diagnostic output by default.

### 4.3 Request Matching

Support composable matching criteria:

- HTTP method.
- Full URL.
- URL path.
- Query parameters.
- Individual headers.
- Header presence.
- JSON body equality.
- JSON body field matching.
- Raw body matching.
- Request sequence.
- Custom predicates.

Matching should support exact and partial comparisons.

Example:

```rust
let transport = MockedTransport::builder()
    .expect_request()
        .method("POST")
        .path("/v1/chat/completions")
        .header("content-type", "application/json")
        .json_body_contains(json!({
            "model": "mock-model"
        }))
        .respond_with_json(200, response)
    .build();
```

### 4.4 Response Configuration

Support:

- JSON responses.
- Raw byte responses.
- Text responses.
- Empty responses.
- Custom HTTP status codes.
- Custom response headers.
- Content types.
- Delayed responses.
- Transport errors.
- Connection failures.
- Timeout simulation.
- Streaming byte sequences.
- Mid-stream errors.

### 4.5 Sequential Responses

Support ordered response definitions:

```rust
let transport = MockedTransport::builder()
    .respond_with_json(200, first_response)
    .respond_with_json(429, rate_limit_response)
    .respond_with_json(200, successful_response)
    .build();
```

The transport must define and document how responses are selected when requests are concurrent.

Do not silently introduce nondeterministic response assignment.

Support request-specific matching when response order alone is insufficient.

### 4.6 Strict and Permissive Modes

**Strict mode**
- Default mode.
- Unexpected requests produce explicit failures.
- Missing expected requests are detectable.
- Request matching is enforced.
- Exhausted response sequences produce explicit errors.
- Request-count mismatches can be asserted.

**Permissive mode**
- Unmatched requests receive a configured fallback response.
- Useful for exploratory tests.
- Must still record unmatched requests.

### 4.7 Assertions and Inspection

Provide APIs equivalent to:

```rust
transport.received_requests();
transport.request_count();
transport.assert_request_count(1);
transport.assert_all_expectations_matched();
transport.clear_requests();
```

Use asynchronous methods where necessary.

Avoid panics inside production transport execution. Return structured errors and let test assertions decide whether to panic.

## 5. MockedProvider

### 5.1 Purpose

MockedProvider simulates an AI provider at Craft's provider abstraction boundary.

It must implement the exact provider interface used by production provider adapters.

It must be usable by:
- Agent runtime tests.
- Conversation tests.
- Tool execution tests.
- Session lifecycle tests.
- Streaming tests.
- Orchestration tests.
- Retry and error-handling tests.

### 5.2 Configuration

Support configuration of:

- Provider identifier.
- Model identifier.
- Model metadata.
- Context window.
- Supported capabilities.
- Tool support.
- Streaming support.
- Structured output support.
- Generation defaults.
- Usage information.

### 5.3 Completion Responses

Support:

- Plain text completion.
- Empty completion.
- Multiple content blocks.
- Tool calls.
- Multiple tool calls.
- Mixed text and tool calls.
- Structured output.
- Configurable finish reasons.
- Configurable token usage.
- Provider metadata.
- Custom response metadata.

### 5.4 Tool Calls

Provide ergonomic tool-call configuration.

Example:

```rust
let provider = MockedProvider::builder()
    .model("mock-model")
    .respond_with_tool_calls(vec![
        MockToolCall::new("call-1", "get_weather")
            .arguments(json!({
                "city": "Singapore"
            })),
    ])
    .build();
```

Support:
- Multiple tool calls in one response.
- Stable tool-call identifiers.
- Configurable tool names.
- JSON arguments.
- Invalid arguments where needed for error tests.
- Tool-call streaming.
- Repeated tool calls across multiple agent turns.

### 5.5 Streaming

Support deterministic streaming responses.

Example:

```rust
let provider = MockedProvider::builder()
    .model("mock-model")
    .stream_chunks([
        MockStreamChunk::text("Hello"),
        MockStreamChunk::text(", "),
        MockStreamChunk::text("world!"),
    ])
    .build();
```

Support:
- Text deltas.
- Tool-call deltas.
- Partial tool-call arguments.
- Usage events.
- Finish events.
- Empty streams.
- Delayed chunks.
- Mid-stream errors.
- Stream cancellation.
- Configurable chunk ordering.

The emitted events must conform to Craft's production streaming event types.

### 5.6 Scenario Sequences

Support multiple responses across successive invocations:

```rust
let provider = MockedProvider::builder()
    .scenario()
        .respond_with_tool_calls(tool_calls)
    .scenario()
        .respond_with_text("The task is complete.")
    .build();
```

Each invocation must consume the next matching scenario deterministically.

Define behavior for:
- Exhausted scenarios.
- Concurrent invocations.
- Scenario matching.
- Repeated scenarios.
- Explicit fallback responses.

### 5.7 Error Simulation

Support structured provider errors, including:

- Authentication failures.
- Authorization failures.
- Invalid requests.
- Rate limits.
- Context-length errors.
- Model-not-found errors.
- Server errors.
- Network failures.
- Timeouts.
- Response parsing failures.
- Stream interruptions.
- Cancellation.

Preserve the distinction between provider errors, transport errors, and runtime errors.

### 5.8 Request Recording

Record provider invocations, including:

- Provider identifier.
- Model identifier.
- Input messages.
- Tool definitions.
- Generation parameters.
- Streaming configuration.
- Invocation sequence.
- Result or error.

Provide inspection and assertion APIs.

Sensitive prompt content should not be printed automatically in error diagnostics.

## 6. MockedProviderServer

### 6.1 Purpose

MockedProviderServer simulates a real provider API using a local HTTP server.

Its primary purpose is to test production provider adapters through the actual HTTP transport stack.

### 6.2 Server Lifecycle

Requirements:

- Asynchronous startup.
- Bind to `127.0.0.1:0` by default.
- Expose the actual bound address.
- Expose a base URL.
- Support explicit graceful shutdown.
- Support concurrent requests.
- Avoid fixed-port assumptions.
- Avoid global mutable state.
- Isolate each server instance.
- Provide useful startup errors.
- Avoid leaked background tasks.

Example:

```rust
let server = MockedProviderServer::builder()
    .build()
    .await?;

let base_url = server.base_url();

let provider = OpenAIProvider::builder()
    .api_key("test-key")
    .base_url(base_url)
    .build();
```

Account for Rust's asynchronous lifecycle constraints. Document what happens when a server handle is dropped without explicit shutdown.

### 6.3 Route Configuration

Support:

- HTTP method matching.
- Exact path matching.
- Path parameters if needed.
- Query parameter matching.
- Header matching.
- JSON body matching.
- Raw body matching.
- Custom response handlers.
- Sequential responses.
- Configurable delays.
- Custom status codes.
- Custom response headers.
- JSON and raw responses.

### 6.4 Provider API Compatibility

The server must be configurable to emulate supported provider APIs.

At minimum, implement the routes and payload formats required by the provider adapters currently present in Craft.

Do not assume all providers use the same:
- Endpoint paths.
- Authentication headers.
- Request formats.
- Response formats.
- Error schemas.
- Streaming protocols.
- Finish-reason semantics.
- Usage representations.

Provider-specific protocol behavior must be tested against realistic fixtures.

### 6.5 Streaming and SSE

Support Server-Sent Events where required.

The server must be capable of emitting:

- Multiple SSE events.
- Incremental text deltas.
- Tool-call deltas.
- Partial tool-call arguments.
- Usage events.
- Finish events.
- Provider-specific terminal markers.
- Delayed events.
- Empty streams.
- Mid-stream failures.
- Connection closure.
- Cancellation.

Ensure correct:
- `Content-Type`.
- Event framing.
- Newline delimiters.
- Data serialization.
- Event ordering.
- Terminal event behavior.

Do not buffer the entire stream before returning it to the client.

### 6.6 Request Recording

Capture every incoming request.

Provide APIs equivalent to:

```rust
server.received_requests().await;
server.request_count().await;
server.clear_requests().await;
server.wait_for_request().await;
```

Recorded requests should contain:

- Method.
- Path.
- Query parameters.
- Headers.
- Body.
- Sequence number.
- Timestamp where useful.
- Matched route or expectation.

Ensure concurrent request recording is safe.

### 6.7 Assertions

Provide reusable assertions for:

- Request count.
- HTTP method.
- Endpoint path.
- Authentication header.
- Content type.
- Request body.
- Model selection.
- Message serialization.
- Tool definitions.
- Generation parameters.
- Request ordering.

Assertions must produce actionable diagnostic messages.

### 6.8 Security

- Never require real credentials.
- Support clearly identifiable dummy API keys.
- Redact authorization headers in diagnostics.
- Bind to loopback by default.
- Do not expose the mock server publicly by default.
- Avoid logging sensitive request bodies automatically.

## 7. Provider Compatibility Matrix

Create a compatibility matrix covering every provider adapter currently implemented in Craft.

For each provider, test:

| Capability | Required |
|---|---|
| Authentication | Yes |
| Endpoint construction | Yes |
| Request serialization | Yes |
| Response deserialization | Yes |
| Text completion | Yes |
| Tool calls | If supported |
| Streaming | If supported |
| Streaming tool calls | If supported |
| Usage extraction | If supported |
| Finish-reason mapping | Yes |
| Error parsing | Yes |
| Timeout behavior | Yes |
| Cancellation | Yes |

Tests must reflect actual provider capabilities rather than assuming feature parity.

When adding a new provider, its compatibility tests must be added as part of the implementation.

## 8. Testing Strategy

### 8.1 MockedTransport Unit Tests

Test:

- Request matching.
- Method matching.
- URL and path matching.
- Header matching.
- Query matching.
- JSON body matching.
- Raw body matching.
- Response selection.
- Response sequencing.
- Strict mode.
- Permissive mode.
- Unexpected requests.
- Missing expectations.
- Exhausted sequences.
- Transport errors.
- Delays.
- Concurrent requests.
- Streaming responses.
- Streaming failures.
- Request recording.
- Secret redaction.

### 8.2 MockedProvider Unit Tests

Test:

- Basic text completion.
- Empty completion.
- Multiple tool calls.
- Structured output.
- Response metadata.
- Usage reporting.
- Finish reasons.
- Sequential scenarios.
- Scenario exhaustion.
- Provider errors.
- Streaming chunks.
- Tool-call streaming.
- Mid-stream failures.
- Cancellation.
- Concurrent invocations.
- Request recording.

### 8.3 MockedProviderServer Unit Tests

Test:

- Ephemeral port allocation.
- Base URL construction.
- Route matching.
- Method matching.
- Header matching.
- Body matching.
- JSON responses.
- Raw responses.
- Custom status codes.
- Delayed responses.
- Concurrent requests.
- Request recording.
- SSE framing.
- Streaming delivery.
- Mid-stream errors.
- Graceful shutdown.
- Task cleanup.

### 8.4 Provider Adapter Integration Tests

For every provider adapter, use MockedTransport to test:

- Request construction.
- Authentication.
- Serialization.
- Response parsing.
- Error mapping.
- Streaming parsing.

Use MockedProviderServer to verify the complete HTTP integration path.

### 8.5 Agent Runtime Integration Tests

Use MockedProvider to test:

- Basic agent completion.
- Multi-turn conversations.
- Tool execution cycles.
- Multiple tool calls.
- Tool failures.
- Provider errors.
- Retry behavior.
- Streaming to consumers.
- Cancellation.
- Session interruption.
- Session recovery where supported.
- Parent-child agent interactions.
- Concurrent sessions.
- Event emission.

### 8.6 End-to-End Tests

Create end-to-end tests combining:

- Agent runtime.
- Provider abstraction.
- MockedProviderServer.
- Production HTTP transport.
- Session persistence.
- Event streaming.

These tests must not call external provider APIs.

### 8.7 No Live Credentials

The standard test suite must never require:
- OpenAI API keys.
- Anthropic API keys.
- Other provider credentials.
- External network access.

If optional live-provider tests exist, isolate them behind explicit feature flags or environment checks. They must never run as part of the default test suite.

## 9. Test Fixtures

Create reusable fixtures for common provider scenarios.

Include:

- Basic text response.
- Empty response.
- Tool-call response.
- Multiple tool-call response.
- Streaming text response.
- Streaming tool-call response.
- Rate-limit error.
- Authentication error.
- Invalid request error.
- Server error.
- Malformed response.
- Context-length error.
- Usage-bearing response.

Organize fixtures by provider where wire formats differ.

Prefer typed Rust fixtures for simple cases and JSON fixture files for realistic protocol payloads.

Avoid duplicating large JSON payloads across test modules.

## 10. Concurrency and Isolation

The testing framework must support parallel execution by Cargo's test runner.

Requirements:

- No global mutable mock state.
- No shared fixed ports.
- Independent server instances.
- Thread-safe request recording.
- Deterministic response assignment.
- Safe concurrent invocation handling.
- No test-order dependency.
- No hidden reliance on Tokio runtime globals.
- Clean shutdown of spawned tasks.

Use appropriate synchronization primitives and avoid holding locks across unnecessary `.await` points.

Document concurrency semantics for each builder and scenario API.

## 11. Error Handling and Diagnostics

Errors must be actionable and identify:

- Which expectation failed.
- Which request was received.
- Which response was expected.
- Which scenario was selected.
- Whether an expectation was exhausted.
- Whether a request was unexpected.
- Whether a stream terminated unexpectedly.

Avoid panicking inside reusable mock implementations.

Expose structured errors that can be asserted in tests.

Diagnostic output must redact secrets.

## 12. Dependencies and Implementation Constraints

Before introducing dependencies:

1. Inspect existing Cargo workspace dependencies.
2. Reuse the existing HTTP client and server stack where practical.
3. Reuse existing async runtime conventions.
4. Avoid introducing duplicate HTTP abstractions.
5. Justify any additional dependency.

Requirements:

- Stable Rust.
- Tokio-compatible asynchronous APIs.
- No unnecessary unsafe code.
- No unnecessary runtime reflection.
- No production-only dependency on test infrastructure.
- Clear feature-gating if optional dependencies are required.

Keep the testing crate's dependency direction clean.

Production provider crates must not depend on MockedProviderServer or other testing-only components.

## 13. Documentation

Document:

- Purpose of each testing layer.
- When to use MockedTransport.
- When to use MockedProvider.
- When to use MockedProviderServer.
- Basic setup examples.
- Request matching.
- Response configuration.
- Streaming scenarios.
- Tool-call scenarios.
- Error simulation.
- Request inspection.
- Assertions.
- Server lifecycle.
- Concurrency behavior.
- Provider-specific testing.
- Adding a new provider's test suite.

Include complete examples that compile.

Update relevant crate documentation and project-level documentation.

## 14. Acceptance Criteria

### 14.1 MockedTransport

- [ ] Implements the production transport abstraction.
- [ ] Supports request interception.
- [ ] Supports composable request matching.
- [ ] Supports JSON and raw responses.
- [ ] Supports custom status codes and headers.
- [ ] Supports transport errors and timeouts.
- [ ] Supports deterministic response sequencing.
- [ ] Supports streaming responses and failures.
- [ ] Supports strict and permissive modes.
- [ ] Records requests.
- [ ] Provides expectation assertions.
- [ ] Redacts sensitive headers by default.
- [ ] Is safe for concurrent tests.

### 14.2 MockedProvider

- [ ] Implements the production provider interface.
- [ ] Supports configurable model metadata.
- [ ] Supports text completions.
- [ ] Supports tool calls.
- [ ] Supports multiple tool calls.
- [ ] Supports streaming.
- [ ] Supports usage and finish reasons.
- [ ] Supports structured provider errors.
- [ ] Supports deterministic scenario sequencing.
- [ ] Supports request inspection.
- [ ] Supports concurrent invocation semantics.
- [ ] Does not require network access.

### 14.3 MockedProviderServer

- [ ] Starts an asynchronous local HTTP server.
- [ ] Uses an ephemeral port by default.
- [ ] Exposes a usable base URL.
- [ ] Supports configurable routes.
- [ ] Supports request matching.
- [ ] Supports configurable response sequences.
- [ ] Supports provider-compatible JSON responses.
- [ ] Supports provider-compatible error responses.
- [ ] Supports SSE and streaming where required.
- [ ] Captures incoming requests.
- [ ] Provides request assertions.
- [ ] Supports graceful shutdown.
- [ ] Does not leak background tasks.
- [ ] Is isolated across parallel tests.

### 14.4 Provider Coverage

- [ ] Every existing provider adapter has MockedTransport integration tests.
- [ ] Every existing provider adapter has MockedProviderServer integration tests.
- [ ] Authentication behavior is tested.
- [ ] Request serialization is tested.
- [ ] Response deserialization is tested.
- [ ] Error mapping is tested.
- [ ] Streaming is tested where supported.
- [ ] Tool calls are tested where supported.
- [ ] Usage and finish-reason mapping are tested where supported.

### 14.5 Runtime Coverage

- [ ] Agent runtime tests can use MockedProvider.
- [ ] Tool execution cycles are tested.
- [ ] Multi-turn conversations are tested.
- [ ] Streaming behavior is tested.
- [ ] Error and retry behavior is tested.
- [ ] Cancellation behavior is tested.
- [ ] Concurrent sessions are tested.

### 14.6 Quality

- [ ] All new public APIs have Rust documentation.
- [ ] All examples compile.
- [ ] Unit tests pass.
- [ ] Integration tests pass.
- [ ] Clippy passes without warnings.
- [ ] Formatting passes.
- [ ] No external credentials are required.
- [ ] Default test suite does not require external network access.
- [ ] Documentation is updated.

## 15. Implementation Workflow

The implementing agent must follow this sequence.

### Phase 1: Repository Investigation

Inspect:

- Cargo workspace structure.
- Existing provider traits.
- Existing transport abstractions.
- Existing HTTP clients.
- Existing streaming types.
- Existing provider implementations.
- Existing error types.
- Existing test conventions.
- Existing feature flags.

Do not assume the conceptual API in this PRD matches existing names or types.

Record findings and identify architectural gaps before implementation.

### Phase 2: Architecture and API Design

Produce:

- Proposed crate/module structure.
- Public API design.
- Dependency analysis.
- Transport integration design.
- Mock provider integration design.
- Local server lifecycle design.
- Concurrency and isolation strategy.

Ensure the three layers remain distinct.

### Phase 3: MockedTransport

Implement MockedTransport and its complete unit test suite.

Validate it against at least one existing production provider adapter.

### Phase 4: MockedProvider

Implement MockedProvider using the actual provider abstraction.

Add unit tests and agent-runtime integration tests.

### Phase 5: MockedProviderServer

Implement the local HTTP server.

Add route configuration, request recording, streaming support, and lifecycle tests.

### Phase 6: Provider Compatibility

Add MockedTransport and MockedProviderServer tests for every existing provider adapter.

Use realistic provider request and response fixtures.

### Phase 7: Documentation and Examples

Add complete documentation and examples for all three layers.

### Phase 8: Final Verification

Run all applicable workspace quality gates:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo check --workspace --all-targets --all-features
cargo test --workspace --all-features
```

If the workspace has optional features that cannot be enabled together, document and run the appropriate feature matrix.

Do not claim success for tests that were not executed.

## 16. Subagent Orchestration

Use subagents extensively where parallel work is beneficial.

Suggested workstreams:

1. **Architecture investigator**
   - Inspect provider interfaces and transport abstractions.
   - Recommend crate placement and API boundaries.

2. **MockedTransport implementation**
   - Implement transport mocking, matching, sequencing, and assertions.

3. **MockedProvider implementation**
   - Implement provider-level scenarios and streaming behavior.

4. **MockedProviderServer implementation**
   - Implement the local HTTP server, routing, request capture, and SSE.

5. **Provider compatibility testing**
   - Build fixtures and integration tests for existing providers.

6. **Documentation and review**
   - Review API ergonomics, concurrency, lifecycle, and documentation.

Parallel implementation must use separate Git worktrees when agents modify files concurrently.

Before delegation:
- Establish interfaces and ownership boundaries.
- Assign explicit file and module ownership.
- Define acceptance criteria for each workstream.
- Avoid multiple agents modifying the same files.
- Require each agent to report changed files and test results.

The main agent owns architecture decisions, integration, conflict resolution, and final verification.

## 17. Definition of Done

This PRD is complete only when:

1. MockedTransport is usable with production provider adapters.
2. MockedProvider is usable anywhere the production provider interface is accepted.
3. MockedProviderServer can exercise production provider clients through a real local HTTP server.
4. Streaming and tool-call behavior are testable at all relevant layers.
5. Every existing provider has meaningful integration coverage.
6. Agent-runtime tests can run without external AI services.
7. Tests are deterministic and safe under parallel execution.
8. Documentation includes working examples.
9. All required workspace quality gates pass.

The final implementation must deliver a reusable provider-testing foundation, not merely a collection of test-specific mocks.
