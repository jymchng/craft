//! Anthropic Messages API emulation.
//!
//! Wire formats follow the fixtures in `crates/craft-provider/tests/fixtures/anthropic/`
//! (`message_*.json`, `stream_text.sse`, `stream_tool_use.sse`, `stream_error.sse`,
//! `error_*.json`, `models.json`); `tests/server_wire_formats.rs` checks the shape of
//! every renderer against them and round-trips each through the real adapter.
//!
//! Notes on fidelity:
//!
//! * Content blocks keep their order (text, `thinking`, `tool_use`).
//! * `usage.input_tokens` on the wire excludes cache reads and writes (the adapter adds
//!   them back); [`Usage`] values passed to a [`Reply`] are the normalised ones.
//! * The Messages API always reports usage. In a stream the adapter therefore yields a
//!   zero usage even when the reply used [`Reply::no_usage`]; the non-streaming body omits
//!   the `usage` object in that case.
//! * [`FinishReason::ContentFilter`] has no Anthropic stop reason; it is sent as
//!   `content_filter`, which the adapter maps to `Other`. Use
//!   [`Reply::raw_finish_reason`] for any other provider-specific value.
//! * A tool call whose arguments are not valid JSON cannot be carried by the non-streaming
//!   form (`input` must be a JSON value); the raw text is sent as a JSON string there and
//!   verbatim in the stream's `partial_json`.

use craft_provider::{FinishReason, Usage};
use serde_json::{Value, json};

use super::reply::{Block, split_chars};
use super::{ApiError, ApiErrorKind, Reply, StreamOptions, sse_response};
use crate::common::{RecordedRequest, ResponseSpec, SseEvent};

const DEFAULT_ID: &str = "msg_mock_1";
const DEFAULT_REQUEST_ID: &str = "req_mock_1";

fn stop_reason(reply: &Reply) -> String {
    if let Some(raw) = reply.raw_finish() {
        return raw.to_owned();
    }
    match reply.resolved_finish() {
        FinishReason::Stop => "end_turn",
        FinishReason::Length => "max_tokens",
        FinishReason::ToolCalls => "tool_use",
        FinishReason::Refusal => "refusal",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::Other => "other",
    }
    .to_owned()
}

/// Wire usage: `input_tokens` excludes cache reads and writes.
fn usage_body(u: &Usage, output_tokens: u64) -> Value {
    let read = u.cache_read_tokens.unwrap_or(0);
    let write = u.cache_write_tokens.unwrap_or(0);
    let mut o = json!({
        "input_tokens": u.input_tokens.saturating_sub(read.saturating_add(write)),
        "output_tokens": output_tokens,
    });
    if let Some(w) = u.cache_write_tokens {
        o["cache_creation_input_tokens"] = w.into();
    }
    if let Some(r) = u.cache_read_tokens {
        o["cache_read_input_tokens"] = r.into();
    }
    o
}

fn block_json(b: &Block) -> Value {
    match b {
        Block::Text(t) => json!({"type": "text", "text": t}),
        Block::Reasoning { text, signature } => {
            let mut v = json!({"type": "thinking", "thinking": text});
            if let Some(s) = signature {
                v["signature"] = s.clone().into();
            }
            v
        }
        Block::Tool(t) => json!({
            "type": "tool_use", "id": t.id(), "name": t.name(), "input": t.arguments_value(),
        }),
    }
}

/// The JSON body of a non-streaming `POST /v1/messages` answer.
#[must_use]
pub fn message_body(reply: &Reply, model: &str) -> Value {
    let blocks = reply.blocks();
    let mut body = json!({
        "id": reply.id_or(DEFAULT_ID),
        "type": "message",
        "role": "assistant",
        "model": reply.model_or(model),
        "content": blocks.iter().map(block_json).collect::<Vec<_>>(),
        "stop_reason": stop_reason(reply),
        "stop_sequence": null,
    });
    if let Some(u) = reply.resolved_usage() {
        body["usage"] = usage_body(&u, u.output_tokens);
    }
    body
}

/// A non-streaming `200` answer.
#[must_use]
pub fn message(reply: &Reply, model: &str) -> ResponseSpec {
    let mut spec = ResponseSpec::json(200, message_body(reply, model));
    if let Some(id) = reply.request_id_header() {
        spec = spec.with_header("request-id", id);
    }
    spec
}

fn ev(kind: &str, data: &Value) -> SseEvent {
    SseEvent::json(data).event(kind)
}

fn delta(index: usize, delta: &Value) -> SseEvent {
    ev(
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": index, "delta": delta}),
    )
}

fn block_start(index: usize, block: &Value) -> SseEvent {
    ev(
        "content_block_start",
        &json!({"type": "content_block_start", "index": index, "content_block": block}),
    )
}

fn block_stop(index: usize) -> SseEvent {
    ev(
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": index}),
    )
}

/// The SSE events of a streamed answer, in order, including `message_stop` unless
/// [`StreamOptions::without_terminal_marker`] was used. Endings other than
/// [`StreamEnding::Complete`](super::StreamEnding) are applied by [`message_stream`], not
/// here.
#[must_use]
pub fn message_stream_events(reply: &Reply, model: &str, opts: &StreamOptions) -> Vec<SseEvent> {
    let usage = reply.resolved_usage();
    let mut events = Vec::new();

    let mut start = json!({
        "id": reply.id_or(DEFAULT_ID),
        "type": "message",
        "role": "assistant",
        "model": reply.model_or(model),
        "content": [],
        "stop_reason": null,
        "stop_sequence": null,
    });
    if let Some(u) = &usage {
        start["usage"] = usage_body(u, 1);
    }
    events.push(ev(
        "message_start",
        &json!({"type": "message_start", "message": start}),
    ));
    let blocks = reply.blocks();
    if opts.pings && blocks.is_empty() {
        events.push(ev("ping", &json!({"type": "ping"})));
    }

    for (index, block) in blocks.iter().enumerate() {
        let before = events.len();
        match block {
            Block::Text(t) => {
                events.push(block_start(index, &json!({"type": "text", "text": ""})));
                for piece in split_chars(t, opts.chunk_size) {
                    events.push(delta(index, &json!({"type": "text_delta", "text": piece})));
                }
            }
            Block::Reasoning { text, signature } => {
                events.push(block_start(
                    index,
                    &json!({"type": "thinking", "thinking": ""}),
                ));
                for piece in split_chars(text, opts.chunk_size) {
                    events.push(delta(
                        index,
                        &json!({"type": "thinking_delta", "thinking": piece}),
                    ));
                }
                if let Some(s) = signature {
                    events.push(delta(
                        index,
                        &json!({"type": "signature_delta", "signature": s}),
                    ));
                }
            }
            Block::Tool(t) => {
                events.push(block_start(
                    index,
                    &json!({"type": "tool_use", "id": t.id(), "name": t.name(), "input": {}}),
                ));
                events.push(delta(
                    index,
                    &json!({"type": "input_json_delta", "partial_json": ""}),
                ));
                for piece in split_chars(&t.arguments_text(), opts.chunk_size) {
                    events.push(delta(
                        index,
                        &json!({"type": "input_json_delta", "partial_json": piece}),
                    ));
                }
            }
        }
        // Like the real API, the first `ping` follows the first `content_block_start`.
        if opts.pings && index == 0 {
            events.insert(before + 1, ev("ping", &json!({"type": "ping"})));
        }
        events.push(block_stop(index));
    }

    let mut md = json!({
        "type": "message_delta",
        "delta": {"stop_reason": stop_reason(reply), "stop_sequence": null},
    });
    if let Some(u) = &usage {
        md["usage"] = json!({"output_tokens": u.output_tokens});
    }
    events.push(ev("message_delta", &md));
    if opts.terminal_marker {
        events.push(ev("message_stop", &json!({"type": "message_stop"})));
    }
    events
}

/// A streaming `200 text/event-stream` answer with the endings, pacing and splitting of
/// `opts`.
#[must_use]
pub fn message_stream(reply: &Reply, model: &str, opts: &StreamOptions) -> ResponseSpec {
    sse_response(
        message_stream_events(reply, model, opts),
        opts,
        error_event,
        reply.request_id_header(),
    )
}

fn model_entry(id: &str) -> Value {
    json!({"type": "model", "id": id, "display_name": id, "created_at": "2025-01-01T00:00:00Z"})
}

/// The body of a `GET /v1/models` page.
#[must_use]
pub fn models_body(page: &[String], has_more: bool) -> Value {
    json!({
        "data": page.iter().map(|id| model_entry(id)).collect::<Vec<_>>(),
        "has_more": has_more,
        "first_id": page.first(),
        "last_id": page.last(),
    })
}

/// A `200` page of `ids` honouring the request's `limit` (default 20, at most 1000) and
/// `after_id` query parameters, so the adapter's pagination loop is exercised.
#[must_use]
pub fn models_page(ids: &[String], req: &RecordedRequest) -> ResponseSpec {
    let limit = req
        .query_param("limit")
        .and_then(|l| l.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 1000);
    let start = req
        .query_param("after_id")
        .and_then(|after| ids.iter().position(|i| i == after))
        .map_or(0, |p| p + 1);
    let end = (start + limit).min(ids.len());
    let page = ids.get(start..end).unwrap_or(&[]);
    ResponseSpec::json(200, models_body(page, end < ids.len()))
}

/// The body of an error response in Anthropic's schema.
#[must_use]
pub fn error_body(err: &ApiError) -> Value {
    let (ty, message): (&str, &str) = match err.kind {
        ApiErrorKind::Authentication => ("authentication_error", "invalid x-api-key"),
        ApiErrorKind::Permission => (
            "permission_error",
            "Your API key does not have permission to use the specified resource.",
        ),
        ApiErrorKind::InvalidRequest => ("invalid_request_error", "Invalid request."),
        ApiErrorKind::ModelNotFound => ("not_found_error", "model: not found"),
        ApiErrorKind::RateLimited => (
            "rate_limit_error",
            "Number of request tokens has exceeded your per-minute rate limit.",
        ),
        ApiErrorKind::ContextLengthExceeded => (
            "invalid_request_error",
            "prompt is too long: 215000 tokens > 200000 maximum",
        ),
        ApiErrorKind::Server(_) => ("api_error", "Internal server error"),
        ApiErrorKind::Overloaded => ("overloaded_error", "Overloaded"),
    };
    json!({
        "type": "error",
        "error": {"type": ty, "message": err.message.clone().unwrap_or_else(|| message.to_owned())},
        "request_id": err.request_id.clone().unwrap_or_else(|| DEFAULT_REQUEST_ID.to_owned()),
    })
}

fn status_of(err: &ApiError) -> u16 {
    match err.kind {
        ApiErrorKind::Authentication => 401,
        ApiErrorKind::Permission => 403,
        ApiErrorKind::InvalidRequest | ApiErrorKind::ContextLengthExceeded => 400,
        ApiErrorKind::ModelNotFound => 404,
        ApiErrorKind::RateLimited => 429,
        ApiErrorKind::Server(s) => s,
        ApiErrorKind::Overloaded => 529,
    }
}

/// An error response with the right status, schema and (when set) `retry-after`.
#[must_use]
pub fn error(err: &ApiError) -> ResponseSpec {
    let mut spec = ResponseSpec::json(status_of(err), error_body(err));
    if let Some(r) = err.retry_after_header() {
        spec = spec.with_header("retry-after", r);
    }
    spec.with_header(
        "request-id",
        err.request_id
            .clone()
            .unwrap_or_else(|| DEFAULT_REQUEST_ID.to_owned()),
    )
}

/// An error delivered inside a `200` stream: `event: error`.
#[must_use]
pub fn error_event(err: &ApiError) -> SseEvent {
    ev("error", &error_body(err))
}

/// Checks `x-api-key` and the mandatory `anthropic-version` header.
///
/// # Errors
/// A native [`ApiError`]: `401 authentication_error` for a missing or wrong key,
/// `400 invalid_request_error` for a missing version. The key is never part of the
/// message.
pub fn check_auth(req: &RecordedRequest, key: &str) -> Result<(), ApiError> {
    match req.header("x-api-key") {
        None => {
            return Err(ApiError::authentication().message("x-api-key header is required"));
        }
        Some(v) if v.expose() != key => return Err(ApiError::authentication()),
        Some(_) => {}
    }
    if req.header("anthropic-version").is_none() {
        return Err(ApiError::invalid_request(
            "anthropic-version: header is required",
        ));
    }
    Ok(())
}

/// Whether the request body asks for a streamed answer (`"stream": true`).
#[must_use]
pub fn wants_stream(req: &RecordedRequest) -> bool {
    req.json_body()
        .ok()
        .and_then(|v| v.get("stream").and_then(Value::as_bool))
        .unwrap_or(false)
}
