# Provider compatibility matrix

PRD 03 §7 and §14.4 require, for every provider adapter craft implements, a test for each
capability at two layers:

* **MockedTransport layer**: the production adapter over the in-memory `MockedTransport`
  (`crates/craft-provider-testing/tests/transport_*.rs`, the `mt_*` tests of
  `compatibility_matrix.rs`). The adapter's own unit-style suites over the scripted
  transport (`crates/craft-provider/tests/{anthropic,openai}_adapter.rs`) add depth but are not
  needed to fill a cell.
* **MockedProviderServer layer**: the production adapter over the real `ReqwestTransport`
  against a loopback `MockedProviderServer` (`server_*.rs`, the `srv_*` tests of
  `compatibility_matrix.rs`).

The last column says whether the capability is also covered by **live-recorded** traffic
(cassettes replayed offline, see [`live-testing.md`](live-testing.md)): the Anthropic Messages route
against a local Anthropic-compatible proxy, the Chat Completions route against a LiteLLM proxy.

Every reference is written `` `file::test` `` (file stem below the `tests/` directory of
`craft-provider`, `craft-provider-testing` or `craft-runtime`). The
test `compatibility_matrix::the_matrix_names_only_tests_that_exist` parses this file and fails
when a cell names a test that does not exist, when a supported capability has no test at one
of the two layers, or when a row is missing or duplicated. Rename a test, update this table.

## Adapters

| Adapter | Type | Wire API | Notes |
|---|---|---|---|
| `anthropic` | `AnthropicProvider` | Anthropic Messages (`POST {base_url}/messages`, SSE) | `x-api-key` + `anthropic-version`; a key is mandatory |
| `openai_compatible` | `OpenAiCompatibleProvider` | Chat Completions (`POST {base_url}/chat/completions`, SSE + `[DONE]`) | `Bearer` by default, custom header or none (`local_builder`) |

## Matrix

| Capability | Provider | Supported | MockedTransport | MockedProviderServer | Live-recorded |
|---|---|---|---|---|---|
| Authentication | anthropic | Yes (`x-api-key`) | `transport_anthropic_adapter::request_construction_and_authentication`, `compatibility_matrix::mt_auth_headers_are_present_exactly_as_the_provider_expects` | `server_adapters::wrong_api_key_is_a_native_401_that_maps_to_authentication`, `compatibility_matrix::srv_auth_headers_present_and_absent_over_http` | Yes (header recorded as `[REDACTED]`): `recorded_anthropic::the_adapter_still_sends_the_recorded_wire_requests`; failures not recordable (the endpoint does not authenticate) |
| Authentication | openai_compatible | Yes (`Bearer`, custom header, none) | `transport_openai_adapter::request_is_built_exactly_as_the_adapter_promises`, `compatibility_matrix::mt_auth_headers_are_present_exactly_as_the_provider_expects`, `compatibility_matrix::mt_keyless_endpoint_sends_no_credentials` | `server_adapters::wrong_api_key_is_a_native_401_that_maps_to_authentication`, `server_adapters::openai_without_a_key_requirement_accepts_anonymous_requests`, `compatibility_matrix::srv_auth_headers_present_and_absent_over_http`, `compatibility_matrix::srv_openai_query_and_custom_auth_header_over_http` | Yes (bearer recorded as `[REDACTED]`): `recorded_openai::the_adapter_still_sends_the_recorded_wire_requests` |
| Endpoint construction | anthropic | Yes | `compatibility_matrix::mt_endpoint_is_built_from_every_base_url_form`, `transport_anthropic_adapter::request_construction_and_authentication` | `compatibility_matrix::srv_endpoint_is_built_from_every_base_url_form`, `server_adapters::anthropic_models_are_paginated_through_the_adapter` | Yes: `recorded_anthropic::the_adapter_still_sends_the_recorded_wire_requests`, `recorded_anthropic::recorded_not_found_answers_map_to_the_documented_kinds` (wrong path) |
| Endpoint construction | openai_compatible | Yes (path prefix, fixed query) | `compatibility_matrix::mt_endpoint_is_built_from_every_base_url_form`, `transport_openai_adapter::request_is_built_exactly_as_the_adapter_promises` | `compatibility_matrix::srv_endpoint_is_built_from_every_base_url_form`, `compatibility_matrix::srv_openai_query_and_custom_auth_header_over_http` | Yes: `recorded_openai::the_adapter_still_sends_the_recorded_wire_requests`, `recorded_openai::recorded_errors_map_to_non_retryable_client_errors` (wrong path) |
| Request serialization | anthropic | Yes | `transport_anthropic_adapter::request_construction_and_authentication` | `server_adapters::text_completion_round_trip` | Yes: `recorded_anthropic::the_adapter_still_sends_the_recorded_wire_requests` |
| Request serialization | openai_compatible | Yes | `transport_openai_adapter::request_is_built_exactly_as_the_adapter_promises` | `server_adapters::text_completion_round_trip` | Yes: `recorded_openai::the_adapter_still_sends_the_recorded_wire_requests` |
| Response deserialization | anthropic | Yes | `transport_anthropic_adapter::text_completion`, `transport_anthropic_proxy_tolerance::tool_use_ids_need_no_toolu_prefix` | `server_adapters::malformed_json_is_a_response_parse_error`, `recorded_anthropic::server_replay_reproduces_the_live_results_over_real_http` | Yes: `recorded_anthropic::transport_replay_reproduces_the_live_results` |
| Response deserialization | openai_compatible | Yes | `transport_openai_adapter::fixture_json_can_also_be_built_from_the_typed_value` | `server_wire_formats::replayed_openai_fixtures_parse_like_emulated_ones`, `server_adapters::malformed_json_is_a_response_parse_error` | Yes (LiteLLM): `recorded_openai::transport_replay_reproduces_the_live_results`, `recorded_openai::server_replay_reproduces_the_live_results_over_real_http` |
| Text completion | anthropic | Yes | `transport_anthropic_adapter::text_completion` | `server_adapters::text_completion_round_trip` | Yes: `recorded_anthropic::every_recorded_response_is_fully_normalised` |
| Text completion | openai_compatible | Yes | `transport_openai_adapter::text_completion_with_usage` | `server_adapters::text_completion_round_trip` | Yes: `recorded_openai::every_recorded_response_is_fully_normalised` |
| Tool calls | anthropic | Yes | `transport_anthropic_adapter::tool_use_completion` | `server_adapters::tool_call_completion`, `server_adapters::multiple_and_mixed_tool_calls` | Yes: `recorded_anthropic::tool_conversations_carry_the_call_id_back` |
| Tool calls | openai_compatible | Yes | `transport_openai_adapter::tool_call_completion` | `server_adapters::tool_call_completion`, `server_adapters::multiple_and_mixed_tool_calls` | Yes: `recorded_openai::every_recorded_response_is_fully_normalised`, `agent_recorded_openai::the_agent_loop_replays_a_recorded_openai_tool_conversation` |
| Streaming | anthropic | Yes | `transport_anthropic_adapter::streaming_text_fixture_under_every_chunking`, `transport_anthropic_proxy_tolerance::pings_anywhere_are_ignored` | `server_adapters::streaming_text`, `server_connection_reuse::sequential_streamed_calls_share_one_connection` | Yes: `recorded_anthropic::rechunked_replay_reproduces_the_live_results` |
| Streaming | openai_compatible | Yes | `transport_openai_adapter::streaming_text_fixture_is_invariant_under_chunking` | `server_adapters::streaming_text`, `server_adapters::missing_terminal_marker`, `server_connection_reuse::sequential_streamed_calls_share_one_connection` | Yes: `recorded_openai::rechunked_replay_reproduces_the_live_results`, `recorded_openai::recorded_streams_end_cleanly_after_done` |
| Streaming tool calls | anthropic | Yes | `transport_anthropic_adapter::streaming_tool_use_fixture`, `transport_anthropic_proxy_tolerance::unsolicited_empty_thinking_does_not_break_a_tool_round_trip` | `server_adapters::streaming_tool_call_with_partial_arguments` | Yes: `recorded_anthropic::streamed_tool_arguments_arrived_as_partial_json` |
| Streaming tool calls | openai_compatible | Yes | `transport_openai_adapter::streaming_tool_call_from_scripted_partial_argument_deltas` | `server_adapters::streaming_tool_call_with_partial_arguments` | Yes: `recorded_openai::rechunked_replay_reproduces_the_live_results`, `agent_recorded_openai::the_openai_replay_is_independent_of_chunk_boundaries` |
| Usage extraction | anthropic | Yes | `transport_anthropic_adapter::text_completion`, `transport_anthropic_proxy_tolerance::usage_in_message_delta_replaces_the_message_start_estimate` | `server_adapters::usage_is_extracted`, `server_adapters::streaming_text` | Yes: `recorded_anthropic::every_recorded_response_is_fully_normalised` |
| Usage extraction | openai_compatible | Yes | `transport_openai_adapter::text_completion_with_usage` | `server_adapters::usage_is_extracted`, `server_adapters::streaming_text` | Yes (incl. LiteLLM cache counters): `recorded_openai::every_recorded_response_is_fully_normalised` |
| Finish-reason mapping | anthropic | Yes | `transport_anthropic_adapter::text_completion`, `transport_anthropic_adapter::tool_use_completion` | `server_adapters::finish_reasons_map_to_the_normalised_enum` | Partly (`end_turn`, `tool_use`; the endpoint ignores `max_tokens`): `recorded_anthropic::every_recorded_response_is_fully_normalised` |
| Finish-reason mapping | openai_compatible | Yes | `transport_openai_adapter::text_completion_with_usage`, `transport_openai_adapter::tool_call_completion` | `server_adapters::finish_reasons_map_to_the_normalised_enum` | Partly (`stop`, `tool_calls`; the endpoint ignores `max_completion_tokens`): `recorded_openai::every_recorded_response_is_fully_normalised`, `recorded_openai::deviations_of_the_endpoint_are_pinned` |
| Error parsing | anthropic | Yes | `transport_anthropic_adapter::auth_permission_and_invalid_request_errors`, `transport_anthropic_adapter::in_stream_overloaded_error`, `compatibility_matrix::mt_error_responses_keep_the_request_id` | `server_adapters::error_responses_map_to_error_kinds`, `server_adapters::provider_native_error_event_mid_stream`, `server_adapters::rate_limit_carries_retry_after` | Yes (400 unknown model, 404 unknown route): `recorded_anthropic::recorded_errors_map_to_non_retryable_client_errors`, `recorded_anthropic::recorded_not_found_answers_map_to_the_documented_kinds` |
| Error parsing | openai_compatible | Yes | `transport_openai_adapter::server_error_context_length_and_model_not_found_map`, `transport_openai_adapter::rate_limit_with_retry_after`, `compatibility_matrix::mt_error_responses_keep_the_request_id` | `server_adapters::error_responses_map_to_error_kinds`, `server_adapters::rate_limit_carries_retry_after` | Yes (400 unknown model, 400 malformed request, 404 unknown route): `recorded_openai::recorded_errors_map_to_non_retryable_client_errors`, `agent_recorded_openai::an_openai_error_answer_fails_the_turn_without_retry` |
| Timeout behaviour | anthropic | Yes (head, idle, total, deadline) | `transport_anthropic_adapter::slow_head_times_out`, `transport_anthropic_adapter::cancellation_mid_stream_and_idle_timeout`, `compatibility_matrix::mt_call_deadlines_are_honoured`, `compatibility_matrix::mt_transport_failures_map_to_provider_errors` | `server_adapters::response_timeout_when_the_server_answers_too_late`, `server_adapters::stream_idle_timeout_when_the_server_goes_quiet`, `compatibility_matrix::srv_timeouts_over_http` | Yes: `recorded_anthropic::recorded_timeouts_are_transport_failures` |
| Timeout behaviour | openai_compatible | Yes (head, idle, total, deadline) | `transport_openai_adapter::slow_response_head_hits_the_adapters_response_timeout`, `transport_openai_adapter::custom_adapter_timeouts_and_idle_stream_timeout`, `transport_openai_adapter::call_deadline_is_honoured`, `compatibility_matrix::mt_call_deadlines_are_honoured` | `server_adapters::response_timeout_when_the_server_answers_too_late`, `server_adapters::stream_idle_timeout_when_the_server_goes_quiet`, `compatibility_matrix::srv_timeouts_over_http` | Yes: `recorded_openai::recorded_timeouts_are_transport_failures` |
| Cancellation | anthropic | Yes | `transport_anthropic_adapter::cancellation_mid_stream_and_idle_timeout`, `compatibility_matrix::mt_cancelled_context_never_reaches_the_transport` | `server_adapters::cancelling_the_call_context_aborts_the_request`, `server_adapters::dropping_the_stream_cancels_the_server_side`, `compatibility_matrix::srv_cancelled_context_never_reaches_the_server`, `compatibility_matrix::srv_cancellation_while_waiting_for_the_head_is_prompt`, `server_connection_reuse::cancelling_after_the_terminal_event_is_prompt` | Live only, not recorded (a cancelled stream is a prefix, not a conversation): `live_anthropic::i_cancel_mid_stream`; offline over a replayed body: `recorded_anthropic::cancelling_a_replayed_stream_closes_the_connection` |
| Cancellation | openai_compatible | Yes | `transport_openai_adapter::cancelling_a_stalled_stream_is_prompt_and_frees_the_connection`, `compatibility_matrix::mt_cancelled_context_never_reaches_the_transport` | `server_adapters::cancelling_the_call_context_aborts_the_request`, `server_adapters::dropping_the_stream_cancels_the_server_side`, `compatibility_matrix::srv_cancelled_context_never_reaches_the_server`, `compatibility_matrix::srv_cancellation_while_waiting_for_the_head_is_prompt`, `server_connection_reuse::cancelling_after_the_terminal_event_is_prompt` | Live only, not recorded: `live_openai::i_cancel_mid_stream`, `agent_recorded_openai::live_openai_agent_cancel_mid_stream`; offline over a stalled replay: `agent_recorded_openai::cancelling_the_turn_mid_stream_over_openai` |

Every cell of both test layers is filled. The gaps are in the live-recorded column only.

## Gaps and why

* **OpenAI's own service is not recorded.** The OpenAI-compatible cassettes come from LiteLLM
  translating an Anthropic-format upstream; OpenAI-only fields (`system_fingerprint`, `logprobs`,
  `refusal`, audio token counts) are covered by fixtures and emulation only.
* **`FinishReason::Length`** has no live coverage for either adapter: both endpoints ignore output
  limits.
* **Anthropic authentication failures, rate limits, overload, context length, `max_tokens`
  truncation** were never produced by the recording endpoint (it does not authenticate,
  enforce limits or validate). They are covered by fixtures and emulation only.
* **Cancellation is not recorded** on purpose; `live_anthropic::i_cancel_mid_stream` runs it
  live and `recorded_anthropic::cancelling_a_replayed_stream_closes_the_connection` replays a
  prefix of a recorded stream over a socket.

## Behaviour pinned by the matrix tests

### Not-found mapping

| Answer | Adapter | Error kind |
|---|---|---|
| `404` `not_found_error` whose message names a model (`model: claude-x`) | anthropic | `ModelNotFound` |
| any other `404`: `not_found_error` without a model ("Not Found"), a proxy's `not_found` ("No route for ..."), an unrecognised type, HTML, plain text, empty body | anthropic | `Configuration` ("endpoint not found (HTTP 404); check the configured base_url and its path prefix") |
| `model_not_found` code (any status); `404` whose message names a model (OpenAI, vLLM, Ollama) | openai_compatible | `ModelNotFound` |
| any other `404` (unknown URL, plain text, empty body) | openai_compatible | `Configuration` (same message) |
| `400 invalid_request_error` "Unknown model ..." (lenient proxies) | both | `InvalidRequest` |

"Names a model" means a word of the message, outside any URL path, contains `model`, so
"No route for GET /v1/models" is a wrong endpoint, not a missing model. The configuration
error never echoes the body; the provider's request id (header or body) is kept.

Consequence for routing: a fallback configured with `FallbackPolicy::also_on("model_not_found")`
fires for a real missing model, not for a misconfigured base URL, and **not against a lenient
proxy** that answers an unknown model with `400 invalid_request_error`
(`recorded_anthropic::recorded_errors_map_to_non_retryable_client_errors`).

### Stream termination and connection reuse

After the terminal event (`message_stop`; `[DONE]` or the end of the body after a
`finish_reason`) the adapter delivers the final events first, then, when the consumer polls
again, reads the rest of the body to its end within a bounded budget (64 KiB and 250 ms). A body
that ends in time leaves the HTTP/1.1 connection reusable; a server that keeps the body open
costs at most the time budget, after which the body is dropped (the connection closes, as
before). Cancelling or dropping the stream during that wait stops it at once. A consumer that
drops the stream right after `Finish` without polling again still forfeits the connection
unless the end of the body had already arrived (the adapter consumes it without waiting before
yielding `Finish`).

Measured with `server_connection_reuse` (5 sequential calls through one adapter):

| Calls | Before | After |
|---|---|---|
| buffered, both adapters | 1 connection | 1 connection |
| streamed, anthropic (end of body right after the terminal event) | 2 connections | 1 connection |
| streamed, openai_compatible (same) | 2 connections | 1 connection |
| streamed, end of body 20 ms after the terminal event, both adapters | 5 | 1 |
| streamed, body never ends (2 calls), both adapters | 2 (stream ended at once after `Finish`) | 2 (stream ends 250 ms after `Finish`, about 290-380 ms measured on a loaded machine) |

"Before" depended on timing: with the end of the body in the same read as the terminal event the
old adapter sometimes left a reusable connection (2 connections for 5 calls), with any delay never.
Live, every successful stream of the OpenAI-compatible recordings ends `clean`
(`recorded_openai::recorded_streams_end_cleanly_after_done`).

### Router metadata

`ProviderRouter` adds `routed_provider` and `routed_attempt` to `provider_metadata` for both
`complete()` and `stream()`. A stream carries them as a `ProviderMetadata` event immediately
before `Finish`, so `StreamAccumulator` rebuilds a response whose `provider_metadata` equals the
buffered one (`router::streamed_responses_carry_the_same_routing_metadata_as_complete`,
`recorded_anthropic::recordings_replay_through_the_provider_router`).

### Proxy tolerance (Anthropic)

Pinned in `transport_anthropic_proxy_tolerance.rs` from deviations observed live
([`live-testing.md`](live-testing.md#observed-deviations-of-the-endpoint-from-the-anthropic-wire-format)):
tool-use ids that do not start with `toolu_`; `ping` events anywhere in the stream (before the
first block, between deltas, after `message_delta`); usage estimated in `message_start` and
final in `message_delta` (the final values win, also for the cache counters); unsolicited empty
`thinking` blocks carrying only a signature (no assistant text, replayed with the signature on
the next turn, tool round trips unaffected); a missing `request-id` header.
