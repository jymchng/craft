# Live testing, recording and replay

Craft's provider layer is tested offline (PRD 03): hand-written fixtures, `MockedTransport`,
`MockedProvider` and `MockedProviderServer`. This document covers the one place where **live**
model endpoints are involved: small, opt-in suites that run the production `AnthropicProvider`
against a real Anthropic Messages endpoint and the production `OpenAiCompatibleProvider` against a
real OpenAI-compatible Chat Completions endpoint, and the recorder that turns what they saw into
*cassettes*, so the same conversations run forever after as deterministic, offline tests.

Overview of the API: [`provider-testing.md`](provider-testing.md#live-recording-and-replay).
Code: `crates/craft-provider-testing/src/recording/`.

## What runs when

| Suite | Files | Network | Runs in `cargo test` |
|---|---|---|---|
| Live (Anthropic) | `crates/craft-provider-testing/tests/live_anthropic.rs`, `live_record_agent_tool_conversation` in `crates/craft-runtime/tests/agent_recorded.rs` | the live endpoint | **never**: `#[ignore]` and skipped unless `CRAFT_LIVE_ANTHROPIC_BASE_URL` is set |
| Live (OpenAI-compatible) | `crates/craft-provider-testing/tests/live_openai.rs`, the `live_openai_agent_*` tests of `crates/craft-runtime/tests/agent_recorded_openai.rs`, `live_daemon_turn_over_openai_compatible` in `crates/craft-daemon/tests/provider_openai_config.rs` | the live endpoint | **never**: `#[ignore]` and skipped unless `CRAFT_LIVE_OPENAI_BASE_URL` is set |
| Recorded | `crates/craft-provider-testing/tests/recorded_anthropic.rs`, `recorded_openai.rs`, the other tests of `agent_recorded.rs` and `agent_recorded_openai.rs` | loopback only | always; no environment needed |

The double gate is deliberate (PRD 03 §8.7). `cargo test -- --include-ignored` on a machine without
the endpoint prints `skipped: set CRAFT_LIVE_ANTHROPIC_BASE_URL to run the live tests` and passes.

## Running the live tests

```bash
# assert only (nothing is written)
CRAFT_LIVE_ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
  cargo test -p craft-provider-testing --test live_anthropic -- --ignored --nocapture

# one scenario
CRAFT_LIVE_ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
  cargo test -p craft-provider-testing --test live_anthropic -- --ignored --nocapture c_tool_call

# the agent-loop conversation
CRAFT_LIVE_ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
  cargo test -p craft-runtime --test agent_recorded -- --ignored --nocapture
```

| Variable | Meaning | Default |
|---|---|---|
| `CRAFT_LIVE_ANTHROPIC_BASE_URL` | Endpoint, with or without the `/v1` suffix. | unset: every live test is skipped |
| `CRAFT_LIVE_MODEL` | Model id. | `gpt-6-luna` |
| `CRAFT_LIVE_API_KEY` | API key sent as `x-api-key`. | the local endpoint's dummy key |
| `CRAFT_RECORD` | `1` writes or overwrites the cassettes and goldens. | off: assert only |
| `CRAFT_LIVE_ALLOW_NON_LOOPBACK` | `1` permits an endpoint that is not on the loopback interface. | off: such an endpoint is refused |

### OpenAI-compatible endpoint

```bash
# assert only: adapter scenarios, the agent loop, a whole daemon turn
CRAFT_LIVE_OPENAI_BASE_URL=http://127.0.0.1:4000/v1 \
  cargo test -p craft-provider-testing --test live_openai -- --ignored --nocapture
CRAFT_LIVE_OPENAI_BASE_URL=http://127.0.0.1:4000/v1 \
  cargo test -p craft-runtime --test agent_recorded_openai -- --ignored --nocapture
CRAFT_LIVE_OPENAI_BASE_URL=http://127.0.0.1:4000/v1 CRAFT_LIVE_OPENAI_API_KEY=unused \
  cargo test -p craft-daemon --test provider_openai_config -- --ignored --nocapture

# re-record (then run the offline suites with the variables unset)
CRAFT_LIVE_OPENAI_BASE_URL=http://127.0.0.1:4000/v1 CRAFT_RECORD=1 \
  cargo test -p craft-provider-testing --test live_openai -- --ignored --nocapture
CRAFT_LIVE_OPENAI_BASE_URL=http://127.0.0.1:4000/v1 CRAFT_RECORD=1 \
  cargo test -p craft-runtime --test agent_recorded_openai -- --ignored --nocapture
cargo test -p craft-provider-testing --test recorded_openai
cargo test -p craft-runtime --test agent_recorded_openai
```

| Variable | Meaning | Default |
|---|---|---|
| `CRAFT_LIVE_OPENAI_BASE_URL` | Endpoint, with or without the `/v1` suffix. | unset: every OpenAI live test is skipped |
| `CRAFT_LIVE_OPENAI_MODEL` | Model id. | `gpt-6-luna` |
| `CRAFT_LIVE_OPENAI_API_KEY` | Key sent as `authorization: Bearer`. The daemon test reads it through `api_key = { env = "CRAFT_LIVE_OPENAI_API_KEY" }` when set. | the endpoint's dummy key `unused` |
| `CRAFT_RECORD`, `CRAFT_LIVE_ALLOW_NON_LOOPBACK` | As above. | off |

Selecting such an endpoint for the daemon is a provider entry; the key stays in the environment:

```toml
[agent]
default_provider = "litellm"
default_model = "gpt-6-luna"

[[providers]]
name = "litellm"
kind = "openai_compatible"          # also: openai, openai-compatible
base_url = "http://127.0.0.1:4000/v1"
api_key = { env = "CRAFT_LIVE_OPENAI_API_KEY" }
default_model = "gpt-6-luna"
```

`an_openai_compatible_entry_with_an_env_key_is_selected` (default suite) loads exactly this TOML
and proves that the composed provider is `ProviderRouter` over `OpenAiCompatibleProvider`, reaching
the configured URL with the configured key and model.

Rules the live tests follow, and that new ones must follow:

* **Tiny synthetic prompts only.** Never repository content, user data or anything sensitive.
* **One request at a time.** A process-wide lock serialises the tests whatever `--test-threads` is.
  A full run is about 25 small requests per suite.
* **Small `max_tokens`**, a handful of scenarios.
* **Structural assertions only**: non-empty text, tool name and arguments that parse and match the
  schema, usage present, finish reason mapped, events well ordered (`Start` ... exactly one
  `Finish`). Never exact wording: the model is not deterministic.
* **Responses are untrusted data.** The recorder sanitises them (below) and the tests never act on
  their content.
* **A live failure is reported, not papered over.** If the endpoint is down the live tests fail with
  the transport error; the recorded suite is unaffected.

### Live scenarios

| Test | Scenario(s) recorded | What it does |
|---|---|---|
| `a_text_complete` | `text_complete` | plain non-streaming completion |
| `b_text_stream` | `text_stream` | streaming text |
| `c_tool_call_roundtrip` | `tool_call_roundtrip` | forced tool call, tool result sent back, final answer (2 requests) |
| `d_tool_call_stream` | `tool_call_stream` | streaming tool call with partial JSON arguments, streamed final answer (2 requests) |
| `e_multi_tool_calls` | `multi_tool_calls` | two cities, `tool_choice=auto`: records however many calls the model really issues |
| `f_multi_turn_system` | `multi_turn_system` | two turns with a system prompt |
| `g_max_tokens` | `max_tokens` | `max_tokens=5`: records what the endpoint does with the limit |
| `h1_error_unknown_model` | `error_unknown_model` | unknown model, non-streaming and streaming |
| `h2_error_wrong_path` | `error_wrong_path` | a `base_url` with a wrong path prefix |
| `h3_lenient_validation` | `lenient_validation` | an out-of-range `temperature`: records whether the endpoint validates |
| `i_cancel_mid_stream` | none | cancels a stream mid-body (stream handle, then call context); asserts one `Cancelled` item, a prompt end and that the HTTP body was dropped |
| `j_timeouts` | `timeout_response`, `timeout_idle` | 1 ms response-head timeout; 1 ms idle timeout mid-stream |
| `k_router` | none | the same endpoint through `ProviderRouter` with an `InvocationObserver`: one attempt per call, no retry of a client error |
| `live_record_agent_tool_conversation` (runtime) | `agent_get_time` | the real `AgentRunner`: user question, tool call, tool result, answer |

## Re-recording

```bash
CRAFT_LIVE_ANTHROPIC_BASE_URL=http://127.0.0.1:18765 CRAFT_RECORD=1 \
  cargo test -p craft-provider-testing --test live_anthropic -- --ignored --nocapture
CRAFT_LIVE_ANTHROPIC_BASE_URL=http://127.0.0.1:18765 CRAFT_RECORD=1 \
  cargo test -p craft-runtime --test agent_recorded -- --ignored --nocapture

# then, with the variable unset: the offline suite must pass against the new files
cargo test -p craft-provider-testing --test recorded_anthropic
cargo test -p craft-runtime --test agent_recorded
```

Record mode overwrites `crates/craft-provider-testing/fixtures/recorded/anthropic/<scenario>.cassette.json`
and `<scenario>.expected.json` (and `crates/craft-runtime/tests/fixtures/recorded/agent_get_time.cassette.json`).
Before a file is written, the live test itself

1. asserts that every response body ended (`RecordingTransport::in_flight() == 0`);
2. runs the leak check (`sanitize::leaks`) with the API key as a forbidden literal;
3. **replays the cassette it is about to write** through `MockedTransport` and requires the adapter to
   reproduce the live results exactly. A cassette that does not replay is never saved.

Model output differs on every run, so a re-recording changes the cassettes and goldens together. The
offline tests assert structure and the cassette/golden agreement, not wording, so they keep passing.
When they do not, the difference is real: either the adapter's wire format changed
(`the_adapter_still_sends_the_recorded_wire_requests` says what), or the endpoint's did.

To add a scenario: write a live test that opens a `Session`, makes its calls through `s.calls`
(the `GoldenRecorder`) and ends with `s.finish(notes)`; record; add the name to `SCENARIOS` in
`tests/recorded_support/mod.rs`. The generic replay tests then cover it automatically.

### Review checklist before committing a cassette

- [ ] `meta.origin` is `live` and `meta.notes` says what the scenario shows. A hand-written or
      generated cassette **must** be `origin: synthetic` (`CassetteMeta::synthetic`); the fixture
      test rejects synthetic files in `fixtures/recorded/`.
- [ ] `x-api-key` is `[REDACTED]`; there is no `authorization` header, no host name, no port.
- [ ] `meta.redacted_fields` and `meta.opaque_tokens_scrubbed` on each exchange are what you expect
      (non-zero means the content pass changed the body: read the result).
- [ ] The prompts are the synthetic ones from the test; nothing personal came back in the answers.
- [ ] The file is a few KB. A long body usually means a prompt that invites a long answer.
- [ ] Error bodies: free-text `message` fields contain nothing about the machine (use
      `sanitize::truncate_error_messages` if they do; the exchange is then flagged
      `error_message_truncated`).
- [ ] `cargo test -p craft-provider-testing --test recorded_anthropic` passes with
      `CRAFT_LIVE_ANTHROPIC_BASE_URL` unset.

## Cassette format (version 1)

Pretty-printed JSON, object keys sorted, trailing newline: re-recording gives reviewable diffs. The
loader rejects any other `format_version` (`CassetteError::UnsupportedVersion`) rather than guess.

```json
{
  "format_version": 1,
  "meta": {
    "scenario": "text_complete", "provider": "anthropic", "model": "gpt-6-luna",
    "endpoint_kind": "local-proxy", "origin": "live",
    "recorded_at": "2026-12-01T14:00:00Z", "craft_git_rev": "2010fd0", "notes": "..."
  },
  "exchanges": [
    {
      "request": {
        "method": "POST", "path": "/v1/messages",
        "headers": {"accept": "application/json", "anthropic-version": "2023-06-01",
                    "x-api-key": "[REDACTED]"},
        "body": {"kind": "json", "json": {"model": "gpt-6-luna", "max_tokens": 64, "messages": []}}
      },
      "response": {
        "kind": "http", "status": 200,
        "headers": {"content-type": "application/json", "request-id": "req_recorded_0000"},
        "body": {"kind": "json", "json": {"type": "message"}}
      },
      "meta": {"head_ms": 2103, "total_ms": 2104, "body_bytes": 310,
               "dropped_response_headers": ["date", "transfer-encoding"]}
    }
  ]
}
```

| Field | Notes |
|---|---|
| `request.path`, `request.query` | The host is never stored. Replay uses the placeholder host `recorded.invalid`. Sensitive query values are `[REDACTED]`. |
| `request.headers` | Lower-case names, what the adapter handed to the transport (`content-type` and `user-agent` are added below that seam by the HTTP client and are not part of the recording). |
| `request.body` | `{"kind": "json" \| "text" \| "base64" \| "empty"}`. |
| `response` | `{"kind": "http", status, headers, body}` or `{"kind": "transport_error", "error": "<kind>"}` when the call failed before a response head (`connect`, `timeout_response`, `timeout_idle`, `timeout_deadline`, `tls`, `io`, `cancelled`, ...). Only the kind is kept: messages can name hosts. |
| `response.body` | `json` (a complete JSON document; byte layout is not kept), `text`, `empty`, or `chunks`. |
| `chunks` | One entry per body chunk exactly as the transport delivered it: `{"text": "..", "delay_ms": 3}`. `delay_ms` is the silence before the chunk. A chunk that is not valid UTF-8 on its own (a multi-byte character cut by a boundary) is `{"base64": ".."}`. Event streams are always `chunks`. |
| `chunks.end` | `clean` (the server closed the body), `{"error": "<kind>"}` (the body failed mid-stream) or `dropped` (the consumer stopped reading before the server closed the body). Since the adapters read a stream to its end after the terminal event (bounded, see `provider-compatibility.md`), a successful stream is `clean`; the Anthropic cassettes recorded before that change end in `dropped`, which replays identically. A cancelled call is `dropped`, with a body that lacks the terminal event. |
| `meta` | `head_ms`, `total_ms`, `body_bytes`; `dropped_response_headers` (names only); `redacted_fields`, `opaque_tokens_scrubbed`, `error_message_truncated`, `body_truncated` when they apply. |

The golden next to a cassette (`<scenario>.expected.json`, `format_version` 1) holds, per provider
call: `call` (`complete` or `stream`), the normalised `ChatRequest`, the outcome (the normalised
`ChatResponse`, or `kind` / `status` / `retryable` of the `ProviderError`) and, for streams, the
run-length encoded kinds of the events received (`["start", "usage", "text_delta x9", "usage",
"finish"]`). The only normalisation is the request id (`<request-id>` when present).

## Sanitisation guarantees

Applied by the recorder, in this order; none of it is optional.

1. **At capture, before anything is stored**
   * Request headers: the value of every credential-bearing header (`authorization`,
     `proxy-authorization`, `x-api-key`, `api-key`, `cookie`, `set-cookie`, any name containing
     `key`, `token` or `secret`) is replaced by `[REDACTED]`. The name stays, so a replay can assert
     that the adapter authenticated.
   * Response headers: allow-list (`content-type`, `retry-after`, `retry-after-ms`, `cache-control`).
     Request-id headers (`request-id`, `x-request-id`, `x-amzn-requestid`, `cf-ray`) keep their name
     and get the placeholder `req_recorded_NNNN`. Everything else is dropped; only its name is noted.
   * URL: path and query only; no scheme, host or port.
   * Transport errors: the kind only.
2. **Content pass, when the cassette is taken** (`sanitize::redact`)
   * Opaque tokens: any run of 64 or more characters from `[A-Za-z0-9_+/=:.-]` (reasoning
     signatures, encrypted payloads) becomes `opaque_<first 16 hex digits of its SHA-256>`. The
     digest is deterministic, so a signature that is sent back in the next request still lines up,
     in the cassette and in the golden. Chunk boundaries are kept.
   * `craft_observability::Redactor`: registered literals (the API key) and the built-in secret
     formats, over header values, JSON bodies, text and streamed bodies. A streamed body is scanned
     as a whole, so a secret split across chunks is found; a body the redactor changed is stored as
     one chunk.
3. **Optional**: `sanitize::truncate_error_messages` cuts over-long provider error messages.

Tests that enforce this on every committed file: `committed_recordings_are_sanitised`
(`recorded_anthropic.rs`) and `the_agent_cassette_is_sanitised` (`agent_recorded.rs`) assert that the
dummy key, any `Bearer` value, the endpoint address and anything secret-shaped are absent, and that
running the content pass again changes nothing.

Limits: the redactor knows secret *formats* and registered literals, not meaning. A model that echoes
personal data from a prompt would be recorded, which is why prompts are synthetic. A literal shorter
than `craft_observability::MIN_LITERAL_SECRET_LEN` cannot be registered (it is still never recorded
as a header value).

## Replay semantics

All three replays serve the exchanges in recorded order, each exactly once, in strict mode: a request
that is not the next recorded one fails the call and is reported by the mock, it is never answered
with something else.

* **Matching** is on method, path and the normalised body (`shape::normalize_request`): model, stream
  flag, system text, message roles and content, tool names and arguments. **Tool-call ids are not
  compared.** In an adapter replay they would match anyway (the adapter echoes provider-assigned ids
  verbatim). In an agent-loop replay they never do: the runner sends its own per-run
  `ToolExecutionId` as the `tool_use` id. A replay must not fail on a value that carries no meaning.
  `RequestMatching::Structure` additionally ignores text (for prompts that contain timestamps).
* **Timing** is not reproduced unless `ReplayTiming::Recorded` is chosen.
* **JSON byte layout** is not reproduced; SSE bytes and chunk boundaries are.
* A **client-side transport failure** (`timeout_response`, `timeout_idle`) replays through
  `MockedTransport` only. A server cannot make its client time out, so those two cassettes are
  excluded from the server replay (`TRANSPORT_ONLY` in `tests/recorded_support/mod.rs`).

## Coverage

Covered live (and therefore by recordings): the Anthropic Messages route through `AnthropicProvider`:
request serialisation, authentication header, `anthropic-version`, non-streaming and SSE parsing,
tool calls in both forms, tool results, system prompt, multi-turn history, usage, finish reasons,
request ids, error mapping for the errors the endpoint produces, cancellation, timeouts, the router
and the agent loop.

Covered live since the LiteLLM endpoint became available: the Chat Completions route through
`OpenAiCompatibleProvider`, the same scenario set plus a malformed request, the agent loop through
`ProviderRouter` (tool round trip, streamed deltas, usage, cancellation, an error turn) and a whole
daemon turn configured from TOML.

**Not** covered live:

* OpenAI's own service. The OpenAI wire format recorded here is LiteLLM's translation of an
  Anthropic-format upstream (below).
* Anything the endpoint does not do (see the deviations below): authentication failures, rate
  limits, overload, context-length errors, server errors, `max_tokens` truncation, request
  validation. Those paths remain covered by the hand-written fixtures in
  `crates/craft-provider/tests/fixtures/anthropic/` and by `MockedProviderServer`'s emulation.
* Images, extended thinking requested by the client, `list_models`.

## The committed recordings

Recorded on **2026-12-01** against the local endpoint `http://127.0.0.1:18765` (a proxy that speaks
the Anthropic Messages API, `endpoint_kind: local-proxy`), model **`gpt-6-luna`**, craft revision
`ca1e1bd`. Files: `crates/craft-provider-testing/fixtures/recorded/anthropic/<scenario>.cassette.json`
and `.expected.json`; `crates/craft-runtime/tests/fixtures/recorded/agent_get_time.cassette.json`.

| Scenario | Requests | Cassette | What was recorded |
|---|---|---|---|
| `text_complete` | 1 | 2.1 KB | `200` JSON message, `end_turn`, usage |
| `text_stream` | 1 | 6.1 KB | `200` SSE in 17 chunks: `message_start`, 3 `ping`, text deltas, `message_delta`, `message_stop` |
| `tool_call_roundtrip` | 2 | 6.0 KB | forced `tool_use` (`tool_choice: tool`), then the answer after the `tool_result` |
| `tool_call_stream` | 2 | 12.0 KB | streamed `tool_use` whose arguments arrive in 8 `input_json_delta` fragments, then the streamed answer |
| `multi_tool_calls` | 3 | 10.0 KB | two cities with `tool_choice: auto`: the model called the tool **once per turn, twice in a row** (it did not issue parallel calls), then answered |
| `multi_turn_system` | 2 | 4.7 KB | two turns with a top-level `system` prompt |
| `max_tokens` | 1 | 2.3 KB | `max_tokens: 5` **ignored**: 83 output tokens, `end_turn` |
| `lenient_validation` | 1 | 2.2 KB | `temperature: 9` **accepted** with `200` |
| `error_unknown_model` | 2 | 3.4 KB | `400 invalid_request_error`, non-streaming and streaming (error message cut by the recorder) |
| `error_wrong_path` | 1 | 1.7 KB | `404` `{"type":"error","error":{"type":"not_found"}}` |
| `timeout_response` | 1 | 1.3 KB | no response: `transport_error: timeout_response` |
| `timeout_idle` | 1 | 3.1 KB | `200` SSE, 3 chunks, then `end: {"error": "timeout_idle"}`; holds a scrubbed reasoning signature |
| `agent_get_time` (runtime) | 2 | 10.7 KB | the agent loop: streamed `tool_use` of `get_time`, then the streamed answer after the `tool_result` |

### OpenAI-compatible recordings

Recorded on **2026-12-01** against `http://127.0.0.1:4000/v1`, a **LiteLLM 1.111** proxy in front
of the Anthropic-format endpoint above (`endpoint_kind: local-proxy`, model **`gpt-6-luna`**).
Files: `crates/craft-provider-testing/fixtures/recorded/openai/` and
`crates/craft-runtime/tests/fixtures/recorded/openai_agent_get_time.cassette.json`.

| Scenario | Requests | What was recorded |
|---|---|---|
| `text_complete`, `text_stream` | 1 each | `200`; the stream ends with a finish chunk, a usage chunk (`stream_options.include_usage`), `[DONE]`, then the body ends cleanly |
| `tool_call_roundtrip` | 2 | forced named tool (`tool_choice: {"type": "function", ...}`), `call_<32 hex>` id, then the answer |
| `tool_call_stream` | 2 | `tool_choice: "required"`; arguments in 8 fragments |
| `multi_tool_calls` | 3 | one call per turn, two turns, then the answer |
| `multi_turn_system` | 2 | system message plus history |
| `max_tokens` | 1 | `max_completion_tokens: 5` **ignored** (83 output tokens, `stop`) |
| `lenient_validation` | 1 | `temperature: 9` **accepted** with `200` |
| `error_unknown_model` | 2 | `400 invalid_request_error`, `code: "400"`, no request id |
| `error_wrong_path` | 1 | `404 {"detail": "Not Found"}` (FastAPI) => `Configuration` |
| `error_malformed_request` | 1 | a tool message answering no call: the upstream's error wrapped in `400 invalid_request_error` |
| `timeout_response`, `timeout_idle` | 1 each | client timeouts of 1 ms |
| `openai_agent_get_time` (runtime) | 2 | the agent loop through the router: streamed tool call, streamed answer |

Not recorded on purpose: the cancellation test (a cancelled stream is a prefix of a response, not a
conversation) and the router test (it issues the same requests as `text_complete` / `text_stream`;
the offline suite replays those cassettes through the router instead).

## Observed deviations of the endpoint from the Anthropic wire format

The endpoint is a local proxy, not `api.anthropic.com`. Everything below was observed on
2026-12-01 with `gpt-6-luna` and is pinned by the cassettes; none of it required a change to the
adapter.

**Envelope and headers**

* Success and `400` responses carry `request-id` (a UUID, where Anthropic sends `req_...`); the `404`
  for an unknown route carries none. No `anthropic-ratelimit-*` headers, no `retry-after`.
* Streaming responses: `content-type: text/event-stream`, `cache-control: no-cache`,
  `connection: keep-alive`, chunked transfer encoding.
* Message ids are `msg_<32 hex>`; **tool-use ids are `call_<32 hex>`**, not `toolu_...`.
* `model` echoes the requested id; `stop_sequence` is always `null`.

**Streaming**

* Event names and order are Anthropic's (`message_start`, `content_block_start`,
  `content_block_delta`, `content_block_stop`, `message_delta`, `message_stop`); every event has both
  the `event:` field and a matching `type` member. There is no `[DONE]` marker.
* **Three `ping` events follow `message_start` immediately**, before the first
  `content_block_start` (Anthropic sends one after the first block starts).
* **Usage placement differs.** `message_start.usage` has only `input_tokens` (an *estimate*: 22 where
  the final count was 18; 74 where it was 140) and `output_tokens: 0`. `message_delta.usage` carries
  the final `input_tokens`, `output_tokens`, `cache_creation_input_tokens` and
  `cache_read_input_tokens`. The adapter reports the final values.
* Tool arguments are streamed as small `input_json_delta` fragments (`{"`, `city`, `":"`, ...) with no
  leading empty fragment.
* **Unsolicited thinking blocks.** A response may start with a `thinking` content block although the
  request did not enable thinking: empty `thinking` text and a long opaque `signature` (sent as one
  `signature_delta`; the `content_block_start` already has `"signature": ""`). The adapter maps it to
  a reasoning block and the recorder replaces the signature by `opaque_<digest>`.

**Usage**

* Always present. Both cache counters are reported, as `0`.

**Validation and limits (the endpoint is lenient)**

* **`max_tokens` is not enforced**: a limit of 5 produced 83 output tokens and `end_turn`. The
  `max_tokens` => `FinishReason::Length` mapping therefore has **no live coverage**; it is covered by
  hand-written fixtures only.
* Out-of-range `temperature` (9) is accepted. In direct probes the endpoint also accepted a missing
  `max_tokens`, `max_tokens: 0` and an unknown message role (the adapter cannot send those).
* **No authentication**: a request without `x-api-key` succeeds, so `Authentication` errors cannot be
  produced.
* No rate-limit, overload or context-length errors were observed.

**Errors**

* The error envelope is Anthropic's: `{"type": "error", "error": {"type", "message"}}`, without the
  top-level `request_id` member.
* **Unknown model: `400 invalid_request_error`**, where Anthropic answers `404 not_found_error`. The
  adapter consequently reports `ProviderErrorKind::InvalidRequest`, not `ModelNotFound`; a router
  fallback configured for `model_not_found` would not trigger against this endpoint. The message
  enumerates every model the proxy fronts (about 2.3 KB); the recorder keeps its first sentence.
* **Unknown route: `404` with `error.type: "not_found"`** (Anthropic: `not_found_error`).
* `POST /v1/chat/completions` is such an unknown route: there is no OpenAI-compatible API.

### Observed deviations of the OpenAI-compatible endpoint (LiteLLM)

Pinned by the cassettes and by `KNOWN_DIVERGENCES` in `recorded_openai.rs` (the structural
differences from `MockedProviderServer`'s OpenAI emulation):

* **Headers**: `request-id` (the upstream's) on success and on the malformed-request error, none on
  the unknown-model error; about twenty `x-litellm-*` / `llm_provider-*` headers, one of which names
  the upstream's address. The recorder drops them all (names only are kept).
* **Bodies**: `choices[].message.provider_specific_fields` (`citations`, `thinking_blocks`, both
  `null`); buffered tool calls carry `index`; no `system_fingerprint`, `service_tier`, `logprobs` or
  `refusal`.
* **Usage**: Anthropic-style counters next to OpenAI's: `cache_creation_input_tokens`,
  `cache_read_input_tokens`, `prompt_tokens_details.{cached_tokens, cache_creation_tokens,
  cache_write_tokens, text_tokens}`, `completion_tokens_details.{reasoning_tokens, text_tokens}`.
  `prompt_tokens` includes cached tokens. The adapter maps reads and writes
  (`cache_read_tokens`, `cache_write_tokens`); before this recording cache writes were dropped.
* **Streams**: no `finish_reason: null` keys on deltas; the first tool-call chunk carries `role`,
  `content: ""` and the call together (OpenAI sends a role-only chunk first); every tool-call delta
  repeats `content: ""`. The usage chunk (`choices: []`) follows the finish chunk; `[DONE]` closes
  the body.
* **Validation**: `max_completion_tokens` and `temperature` limits are not enforced (the upstream
  ignores them). An unknown model is `400 invalid_request_error` (OpenAI: `404 model_not_found`), so
  `FallbackPolicy::also_on("model_not_found")` does not fire. An unknown route is FastAPI's
  `404 {"detail": "Not Found"}`.

## Findings in craft

Found while recording the Anthropic cassettes. Items 1 to 3 are fixed (see
[`provider-compatibility.md`](provider-compatibility.md)); 4 and 5 are by design.

1. **Fixed: a wrong `base_url` path was reported as `model_not_found`.** In `AnthropicProvider`, a `404`
   whose body has an `error` object of a type the adapter does not single out falls through to the
   generic status table, where `404` means `ModelNotFound`; only a `404` *without* an `error` object
   becomes `Configuration` ("check the configured base_url"). This endpoint's unknown-route answer
   has an `error` object (type `not_found`), so a misconfigured base URL surfaces as a missing
   model. Anthropic's own `not_found_error` for a path would take the same route unless its message
   mentions a model. Pinned by `recorded_errors_map_to_non_retryable_client_errors`.
2. **Fixed: the adapter did not read a successful stream to its end.** It stops at `message_stop` and drops
   the body, so every live stream is recorded with `end: dropped`. Correct for the response; the
   HTTP/1.1 connection is probably not returned to the pool (the terminating chunk was not read), so
   each streamed call may pay for a new connection.
3. **Fixed: `ProviderRouter` tagged only non-streaming responses.** `complete()` adds `routed_provider` and
   `routed_attempt` to `provider_metadata`; a response accumulated from `stream()` has neither.
   Pinned by `recordings_replay_through_the_provider_router`.
4. **The agent loop names tool calls by its own id on the wire.** `AgentRunner` sends its
   `ToolExecutionId` (`tex_<uuid>`, minted per run) as the `tool_use` id and `tool_use_id`, not the
   id the model issued (`call_...`). The API only requires the two to agree, so this works; it does
   mean that no two runs send the same request bytes, which is why replay matching ignores
   tool-call ids. Pinned by `the_agent_loop_replays_a_recorded_tool_conversation`.
5. **The built-in Anthropic emulation differs structurally from this endpoint** in `ping` placement
   and usage placement (above). In both the emulation follows Anthropic's documented stream and the
   proxy deviates, so the emulation was left alone; the differences are listed in
   `KNOWN_DIVERGENCES` (`recorded_anthropic.rs`) and the test fails if the set changes.
   Non-streaming bodies have identical key paths.
6. **Open: durable invocation records name the router, not the provider that answered.** With the
   agent loop behind `ProviderRouter` (as the daemon composes it), every `ProviderInvocation` has
   `provider_id = "router"` (observed in `live_openai_agent_tool_conversation`). The served
   provider is in the response's `provider_metadata["routed_provider"]` (now for streams too) but
   does not reach the invocation record. Owned by `craft-runtime`; not changed here.
