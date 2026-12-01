//! OpenAI-compatible Chat Completions emulation.
//!
//! Wire formats follow the fixtures in `crates/craft-provider/tests/fixtures/openai/`
//! (`chat_basic.json`, `chat_tool_call.json`, `stream_text.sse`, `stream_tool_call.sse`,
//! `error_*.json`, `models.json`); `tests/server_wire_formats.rs` checks the shape of
//! every renderer against them and round-trips each through the real adapter.
//!
//! Projection of a [`Reply`] onto Chat Completions: reasoning text goes to
//! `reasoning_content`, all text blocks are concatenated into `content` (or `refusal`
//! when the finish reason is [`FinishReason::Refusal`]), tool calls follow in order.
//! Chat Completions cannot interleave text and tool calls, so a reply that does is
//! flattened the same way in the JSON and in the stream.

use craft_provider::{FinishReason, Usage};
use serde_json::{Map, Value, json};

use super::reply::{Block, split_chars};
use super::{ApiError, ApiErrorKind, Reply, StreamOptions, sse_response};
use crate::common::{RecordedRequest, ResponseSpec, SseEvent};

const CREATED: u64 = 1_735_000_000;
const DEFAULT_ID: &str = "chatcmpl-mock-1";
const FINGERPRINT: &str = "fp_mock";

fn finish_str(reply: &Reply) -> String {
    if let Some(raw) = reply.raw_finish() {
        return raw.to_owned();
    }
    match reply.resolved_finish() {
        FinishReason::Stop | FinishReason::Refusal => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::Other => "other",
    }
    .to_owned()
}

struct Projection {
    reasoning: String,
    text: String,
    tools: Vec<super::ToolCall>,
}

fn project(reply: &Reply) -> Projection {
    let mut p = Projection {
        reasoning: String::new(),
        text: String::new(),
        tools: Vec::new(),
    };
    for b in reply.blocks() {
        match b {
            Block::Text(t) => p.text.push_str(&t),
            Block::Reasoning { text, .. } => p.reasoning.push_str(&text),
            Block::Tool(t) => p.tools.push(t),
        }
    }
    p
}

fn usage_body(u: &Usage) -> Value {
    let mut o = json!({
        "prompt_tokens": u.input_tokens,
        "completion_tokens": u.output_tokens,
        "total_tokens": u.total_tokens,
    });
    if let Some(c) = u.cache_read_tokens {
        o["prompt_tokens_details"] = json!({"cached_tokens": c, "audio_tokens": 0});
    }
    if let Some(r) = u.reasoning_tokens {
        o["completion_tokens_details"] = json!({"reasoning_tokens": r, "audio_tokens": 0});
    }
    o
}

/// The JSON body of a non-streaming `POST /v1/chat/completions` answer.
#[must_use]
pub fn chat_completion_body(reply: &Reply, model: &str) -> Value {
    let p = project(reply);
    let refusal = reply.resolved_finish() == FinishReason::Refusal;
    let mut msg = Map::new();
    msg.insert("role".into(), "assistant".into());
    if refusal {
        msg.insert("content".into(), Value::Null);
        msg.insert("refusal".into(), p.text.clone().into());
    } else if p.text.is_empty() && !p.tools.is_empty() {
        msg.insert("content".into(), Value::Null);
    } else {
        msg.insert("content".into(), p.text.clone().into());
    }
    if !p.reasoning.is_empty() {
        msg.insert("reasoning_content".into(), p.reasoning.into());
    }
    if p.tools.is_empty() && !refusal {
        msg.insert("refusal".into(), Value::Null);
    }
    if !p.tools.is_empty() {
        let calls: Vec<Value> = p
            .tools
            .iter()
            .map(|t| {
                json!({
                    "id": t.id(),
                    "type": "function",
                    "function": {"name": t.name(), "arguments": t.arguments_text()},
                })
            })
            .collect();
        msg.insert("tool_calls".into(), Value::Array(calls));
    }
    let mut body = json!({
        "id": reply.id_or(DEFAULT_ID),
        "object": "chat.completion",
        "created": CREATED,
        "model": reply.model_or(model),
        "choices": [{
            "index": 0,
            "message": Value::Object(msg),
            "logprobs": null,
            "finish_reason": finish_str(reply),
        }],
    });
    if let Some(u) = reply.resolved_usage() {
        body["usage"] = usage_body(&u);
    }
    body["service_tier"] = "default".into();
    body["system_fingerprint"] = FINGERPRINT.into();
    body
}

/// A non-streaming `200` answer.
#[must_use]
pub fn chat_completion(reply: &Reply, model: &str) -> ResponseSpec {
    let mut spec = ResponseSpec::json(200, chat_completion_body(reply, model));
    if let Some(id) = reply.request_id_header() {
        spec = spec.with_header("x-request-id", id);
    }
    spec
}

fn chunk(reply: &Reply, model: &str, choices: Value) -> Value {
    json!({
        "id": reply.id_or(DEFAULT_ID),
        "object": "chat.completion.chunk",
        "created": CREATED,
        "model": reply.model_or(model),
        "choices": choices,
    })
}

fn delta_chunk(reply: &Reply, model: &str, delta: Value) -> SseEvent {
    SseEvent::json(&chunk(
        reply,
        model,
        json!([{"index": 0, "delta": delta, "finish_reason": null}]),
    ))
}

/// The SSE events of a streamed answer, in order, including the trailing `[DONE]` unless
/// [`StreamOptions::without_terminal_marker`] was used. Endings other than
/// [`StreamEnding::Complete`](super::StreamEnding) are applied by [`chat_stream`], not
/// here.
#[must_use]
pub fn chat_stream_events(reply: &Reply, model: &str, opts: &StreamOptions) -> Vec<SseEvent> {
    let p = project(reply);
    let refusal = reply.resolved_finish() == FinishReason::Refusal;
    let mut events = Vec::new();

    // The first chunk announces the role (and the system fingerprint), as the real API does.
    let mut first = chunk(
        reply,
        model,
        json!([{"index": 0, "delta": {"role": "assistant", "content": "", "refusal": null},
                "finish_reason": null}]),
    );
    first["system_fingerprint"] = FINGERPRINT.into();
    events.push(SseEvent::json(&first));

    for piece in split_chars(&p.reasoning, opts.chunk_size) {
        events.push(delta_chunk(
            reply,
            model,
            json!({"reasoning_content": piece}),
        ));
    }
    for piece in split_chars(&p.text, opts.chunk_size) {
        let delta = if refusal {
            json!({"refusal": piece})
        } else {
            json!({"content": piece})
        };
        events.push(delta_chunk(reply, model, delta));
    }
    for (i, t) in p.tools.iter().enumerate() {
        events.push(delta_chunk(
            reply,
            model,
            json!({"tool_calls": [{"index": i, "id": t.id(), "type": "function",
                "function": {"name": t.name(), "arguments": ""}}]}),
        ));
        for piece in split_chars(&t.arguments_text(), opts.chunk_size) {
            events.push(delta_chunk(
                reply,
                model,
                json!({"tool_calls": [{"index": i, "function": {"arguments": piece}}]}),
            ));
        }
    }
    events.push(SseEvent::json(&chunk(
        reply,
        model,
        json!([{"index": 0, "delta": {}, "finish_reason": finish_str(reply)}]),
    )));
    if opts.include_usage
        && let Some(u) = reply.resolved_usage()
    {
        let mut c = chunk(reply, model, json!([]));
        c["usage"] = usage_body(&u);
        events.push(SseEvent::json(&c));
    }
    if opts.terminal_marker {
        events.push(SseEvent::done());
    }
    events
}

/// A streaming `200 text/event-stream` answer with the endings, pacing and splitting of
/// `opts`.
#[must_use]
pub fn chat_stream(reply: &Reply, model: &str, opts: &StreamOptions) -> ResponseSpec {
    sse_response(
        chat_stream_events(reply, model, opts),
        opts,
        error_event,
        reply.request_id_header(),
    )
}

/// The body of `GET /v1/models`.
#[must_use]
pub fn models_body(ids: &[String]) -> Value {
    json!({
        "object": "list",
        "data": ids.iter().map(|id| model_body(id)).collect::<Vec<_>>(),
    })
}

/// The body of `GET /v1/models/{id}`.
#[must_use]
pub fn model_body(id: &str) -> Value {
    json!({"id": id, "object": "model", "created": CREATED, "owned_by": "system"})
}

/// A `200` model list.
#[must_use]
pub fn models(ids: &[String]) -> ResponseSpec {
    ResponseSpec::json(200, models_body(ids))
}

/// The body of an error response in OpenAI's schema.
#[must_use]
pub fn error_body(err: &ApiError) -> Value {
    let (ty, code, message): (&str, Value, &str) = match err.kind {
        ApiErrorKind::Authentication => (
            "invalid_request_error",
            json!("invalid_api_key"),
            "Incorrect API key provided. You can find your API key at https://platform.openai.com/account/api-keys.",
        ),
        ApiErrorKind::Permission => (
            "invalid_request_error",
            json!("permission_denied"),
            "You are not allowed to perform this operation.",
        ),
        ApiErrorKind::InvalidRequest => ("invalid_request_error", Value::Null, "Invalid request."),
        ApiErrorKind::ModelNotFound => (
            "invalid_request_error",
            json!("model_not_found"),
            "The model does not exist or you do not have access to it.",
        ),
        ApiErrorKind::RateLimited => (
            "requests",
            json!("rate_limit_exceeded"),
            "Rate limit reached for requests. Please try again later.",
        ),
        ApiErrorKind::ContextLengthExceeded => (
            "invalid_request_error",
            json!("context_length_exceeded"),
            "This model's maximum context length is 128000 tokens. However, your messages resulted in 130021 tokens. Please reduce the length of the messages.",
        ),
        ApiErrorKind::Server(_) => (
            "server_error",
            Value::Null,
            "The server had an error while processing your request. Sorry about that!",
        ),
        ApiErrorKind::Overloaded => (
            "server_error",
            Value::Null,
            "The engine is currently overloaded, please try again later.",
        ),
    };
    let param = match err.kind {
        ApiErrorKind::ContextLengthExceeded => json!("messages"),
        _ => Value::Null,
    };
    json!({"error": {
        "message": err.message.clone().unwrap_or_else(|| message.to_owned()),
        "type": ty,
        "param": param,
        "code": code,
    }})
}

fn status_of(err: &ApiError) -> u16 {
    match err.kind {
        ApiErrorKind::Authentication => 401,
        ApiErrorKind::Permission => 403,
        ApiErrorKind::InvalidRequest | ApiErrorKind::ContextLengthExceeded => 400,
        ApiErrorKind::ModelNotFound => 404,
        ApiErrorKind::RateLimited => 429,
        ApiErrorKind::Server(s) => s,
        ApiErrorKind::Overloaded => 503,
    }
}

/// An error response with the right status, schema and (when set) `retry-after` /
/// `x-request-id` headers.
#[must_use]
pub fn error(err: &ApiError) -> ResponseSpec {
    let mut spec = ResponseSpec::json(status_of(err), error_body(err));
    if let Some(r) = err.retry_after_header() {
        spec = spec.with_header("retry-after", r);
    }
    if let Some(id) = &err.request_id {
        spec = spec.with_header("x-request-id", id.clone());
    }
    spec
}

/// An error delivered inside a `200` stream: `data: {"error": {..}}`.
#[must_use]
pub fn error_event(err: &ApiError) -> SseEvent {
    SseEvent::json(&error_body(err))
}

/// Checks `Authorization: Bearer <key>`.
///
/// # Errors
/// An [`ApiError::authentication`] in OpenAI's wording for a missing or wrong key. The
/// key itself is never part of the message.
pub fn check_auth(req: &RecordedRequest, key: &str) -> Result<(), ApiError> {
    match req.header("authorization") {
        None => Err(ApiError::authentication().message(
            "You didn't provide an API key. You need to provide your API key in an Authorization header using Bearer auth (i.e. Authorization: Bearer YOUR_KEY).",
        )),
        Some(v) if v.expose().strip_prefix("Bearer ").is_some_and(|k| k == key) => Ok(()),
        Some(_) => Err(ApiError::authentication()),
    }
}

/// Whether the request body asks for a streamed answer (`"stream": true`).
#[must_use]
pub fn wants_stream(req: &RecordedRequest) -> bool {
    req.json_body()
        .ok()
        .and_then(|v| v.get("stream").and_then(Value::as_bool))
        .unwrap_or(false)
}
