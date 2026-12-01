//! Chat Completions wire types and conversions. Private to the adapter.

use std::collections::BTreeMap;

use craft_domain::entities::{ModelCapabilities, ReasoningEffort};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::adapters::common::{
    error_for_status, float, looks_like_context_length, mentions_model, merge_extra,
};
use crate::error::{ProviderError, ProviderResult};
use crate::types::{
    ChatRequest, ChatResponse, ContentBlock, FinishReason, ImageSource, Message, Metadata,
    ResponseFormat, Role, ToolChoice, Usage,
};

/// Which request field carries the output limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxTokensField {
    /// `max_completion_tokens` (current OpenAI; required by reasoning models).
    MaxCompletionTokens,
    /// `max_tokens` (legacy; what most local servers expect).
    MaxTokens,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct WireOptions {
    pub max_tokens_field: MaxTokensField,
    pub stream_usage: bool,
}

fn image_url(source: &ImageSource) -> ProviderResult<String> {
    match source {
        ImageSource::Base64 { media_type, data } => Ok(format!("data:{media_type};base64,{data}")),
        ImageSource::Reference { uri } => {
            if uri.starts_with("https://") || uri.starts_with("http://") || uri.starts_with("data:")
            {
                Ok(uri.clone())
            } else {
                Err(ProviderError::invalid_request(
                    "image references must be http(s) URLs or data: URIs",
                ))
            }
        }
    }
}

fn effort_str(e: ReasoningEffort) -> &'static str {
    match e {
        ReasoningEffort::Minimal => "minimal",
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
    }
}

fn convert_message(m: &Message, out: &mut Vec<Value>) -> ProviderResult<()> {
    let role = match m.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    let mut parts: Vec<Value> = Vec::new();
    let mut has_image = false;
    let mut text = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut tool_results: Vec<Value> = Vec::new();
    for b in &m.content {
        match b {
            ContentBlock::Text { text: t } => {
                text.push_str(t);
                parts.push(json!({"type": "text", "text": t}));
            }
            ContentBlock::Image { source } => {
                if m.role != Role::User {
                    return Err(ProviderError::invalid_request(
                        "images are only allowed in user messages",
                    ));
                }
                has_image = true;
                parts.push(json!({"type": "image_url", "image_url": {"url": image_url(source)?}}));
            }
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => {
                if m.role != Role::Assistant {
                    return Err(ProviderError::invalid_request(
                        "tool calls are only allowed in assistant messages",
                    ));
                }
                let args = serde_json::to_string(arguments).map_err(|_| {
                    ProviderError::invalid_request("tool call arguments are not serialisable")
                })?;
                tool_calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args},
                }));
            }
            ContentBlock::ToolResult { id, content, .. } => {
                tool_results.push(json!({"role": "tool", "tool_call_id": id, "content": content}));
            }
            // Chat Completions has no channel for returning reasoning; it is model
            // output, not input, so history drops it.
            ContentBlock::Reasoning { .. } => {}
        }
    }
    // Tool results must directly follow the assistant's tool_calls message.
    out.extend(tool_results);
    if m.role == Role::Tool {
        return Ok(());
    }
    if parts.is_empty() && tool_calls.is_empty() {
        // Only tool results were present.
        if m.content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
        {
            return Ok(());
        }
    }
    let mut msg = Map::new();
    msg.insert("role".into(), role.into());
    if has_image {
        msg.insert("content".into(), Value::Array(parts));
    } else if text.is_empty() && !tool_calls.is_empty() {
        msg.insert("content".into(), Value::Null);
    } else {
        msg.insert("content".into(), text.into());
    }
    if !tool_calls.is_empty() {
        msg.insert("tool_calls".into(), Value::Array(tool_calls));
    }
    out.push(Value::Object(msg));
    Ok(())
}

pub(super) fn build_request_body(
    req: &ChatRequest,
    opts: WireOptions,
    stream: bool,
) -> ProviderResult<Value> {
    let mut messages = Vec::new();
    if let Some(sys) = &req.system {
        messages.push(json!({"role": "system", "content": sys}));
    }
    for m in &req.messages {
        convert_message(m, &mut messages)?;
    }
    let mut body = Map::new();
    body.insert("model".into(), req.model.as_str().into());
    body.insert("messages".into(), Value::Array(messages));
    if stream {
        body.insert("stream".into(), true.into());
        if opts.stream_usage {
            body.insert("stream_options".into(), json!({"include_usage": true}));
        }
    }
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.name, "description": t.description, "parameters": t.parameters}})
            })
            .collect();
        body.insert("tools".into(), Value::Array(tools));
    }
    match &req.tool_choice {
        ToolChoice::Auto => {}
        other if req.tools.is_empty() => {
            return Err(ProviderError::invalid_request(format!(
                "tool_choice {other:?} requires at least one tool"
            )));
        }
        ToolChoice::None => {
            body.insert("tool_choice".into(), "none".into());
        }
        ToolChoice::Required => {
            body.insert("tool_choice".into(), "required".into());
        }
        ToolChoice::Tool { name } => {
            body.insert(
                "tool_choice".into(),
                json!({"type": "function", "function": {"name": name}}),
            );
        }
    }
    let p = &req.params;
    if let Some(t) = p.temperature {
        body.insert("temperature".into(), float(t));
    }
    if let Some(t) = p.top_p {
        body.insert("top_p".into(), float(t));
    }
    if let Some(n) = p.max_tokens {
        let key = match opts.max_tokens_field {
            MaxTokensField::MaxCompletionTokens => "max_completion_tokens",
            MaxTokensField::MaxTokens => "max_tokens",
        };
        body.insert(key.into(), n.into());
    }
    if !p.stop.is_empty() {
        body.insert("stop".into(), json!(p.stop));
    }
    if let Some(s) = p.seed {
        body.insert("seed".into(), s.into());
    }
    if let Some(e) = p.reasoning_effort {
        body.insert("reasoning_effort".into(), effort_str(e).into());
    }
    if let ResponseFormat::JsonSchema {
        name,
        schema,
        strict,
    } = &req.response_format
    {
        body.insert(
            "response_format".into(),
            json!({"type": "json_schema",
                   "json_schema": {"name": name, "schema": schema, "strict": strict}}),
        );
    }
    merge_extra(&mut body, &p.extra);
    Ok(Value::Object(body))
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(super) struct WireResponse {
    id: Option<String>,
    model: Option<String>,
    #[serde(default)]
    choices: Vec<WireChoice>,
    usage: Option<WireUsage>,
    /// Unknown top-level fields are kept in `provider_metadata`.
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize)]
struct WireChoice {
    message: Option<WireMessage>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireMessage {
    content: Option<Value>,
    #[serde(default)]
    tool_calls: Vec<WireToolCall>,
    reasoning_content: Option<String>,
    refusal: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireToolCall {
    id: Option<String>,
    function: Option<WireFunction>,
}

#[derive(Debug, Deserialize)]
struct WireFunction {
    name: Option<String>,
    arguments: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub(super) struct WireUsage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    total_tokens: Option<u64>,
    prompt_tokens_details: Option<PromptDetails>,
    completion_tokens_details: Option<CompletionDetails>,
    /// Anthropic-style counters some proxies (LiteLLM) add at the top level.
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct PromptDetails {
    cached_tokens: Option<u64>,
    /// Prompt-cache writes, as LiteLLM reports them (both spellings occur).
    cache_creation_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct CompletionDetails {
    reasoning_tokens: Option<u64>,
}

impl WireUsage {
    pub(super) fn into_usage(self) -> Option<Usage> {
        if self.prompt_tokens.is_none()
            && self.completion_tokens.is_none()
            && self.total_tokens.is_none()
        {
            return None;
        }
        let input = self.prompt_tokens.unwrap_or(0);
        let output = self.completion_tokens.unwrap_or(0);
        let mut u = Usage::reported(input, output);
        if let Some(t) = self.total_tokens {
            u.total_tokens = t;
        }
        // `prompt_tokens` already includes cached tokens (OpenAI semantics, kept by
        // LiteLLM), so reads and writes are reported alongside, never added.
        let details = self.prompt_tokens_details.as_ref();
        u.cache_read_tokens = details
            .and_then(|d| d.cached_tokens)
            .or(self.cache_read_input_tokens);
        u.cache_write_tokens = details
            .and_then(|d| d.cache_creation_tokens.or(d.cache_write_tokens))
            .or(self.cache_creation_input_tokens);
        u.reasoning_tokens = self
            .completion_tokens_details
            .and_then(|d| d.reasoning_tokens);
        Some(u)
    }
}

pub(super) fn map_finish(raw: &str) -> FinishReason {
    match raw {
        "stop" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        _ => FinishReason::Other,
    }
}

fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    }
}

pub(super) fn parse_arguments(name: &str, raw: Option<Value>) -> ProviderResult<Value> {
    match raw {
        None | Some(Value::Null) => Ok(Value::Object(Map::new())),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(Value::Object(Map::new())),
        Some(Value::String(s)) => serde_json::from_str(&s).map_err(|e| {
            ProviderError::from_json_error(&format!("arguments of tool call {name:?}"), &e)
        }),
        Some(other) => Ok(other),
    }
}

impl WireResponse {
    pub(super) fn into_response(self, request_id: Option<String>) -> ProviderResult<ChatResponse> {
        let mut metadata: Metadata = self.extra;
        let n_choices = self.choices.len();
        let Some(choice) = self.choices.into_iter().next() else {
            return Err(ProviderError::response_parse(
                "response contains no choices",
            ));
        };
        if n_choices > 1 {
            metadata.insert("ignored_choices".into(), json!(n_choices - 1));
        }
        let mut content = Vec::new();
        let mut finish = choice
            .finish_reason
            .as_deref()
            .map_or(FinishReason::Other, map_finish);
        if let Some(msg) = choice.message {
            if let Some(r) = msg.reasoning_content.filter(|r| !r.is_empty()) {
                content.push(ContentBlock::Reasoning {
                    text: r,
                    signature: None,
                    redacted_data: None,
                });
            }
            if let Some(text) = msg
                .content
                .as_ref()
                .map(content_text)
                .filter(|t| !t.is_empty())
            {
                content.push(ContentBlock::Text { text });
            }
            if let Some(refusal) = msg.refusal.filter(|r| !r.is_empty()) {
                content.push(ContentBlock::Text { text: refusal });
                finish = FinishReason::Refusal;
            }
            for (i, call) in msg.tool_calls.into_iter().enumerate() {
                let f = call
                    .function
                    .ok_or_else(|| ProviderError::response_parse("tool call has no function"))?;
                let name = f
                    .name
                    .filter(|n| !n.is_empty())
                    .ok_or_else(|| ProviderError::response_parse("tool call has no name"))?;
                let arguments = parse_arguments(&name, f.arguments)?;
                content.push(ContentBlock::ToolCall {
                    id: call.id.unwrap_or_else(|| format!("call_{i}")),
                    name,
                    arguments,
                });
            }
        }
        Ok(ChatResponse {
            id: self.id,
            model: self.model.unwrap_or_default(),
            content,
            finish_reason: finish,
            raw_finish_reason: choice.finish_reason,
            usage: self.usage.and_then(WireUsage::into_usage),
            request_id,
            provider_metadata: metadata,
        })
    }
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(super) struct WireModelList {
    #[serde(default)]
    pub data: Vec<WireModel>,
}

#[derive(Debug, Deserialize)]
pub(super) struct WireModel {
    pub id: String,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Extracts `(message, code, type)` from the several error shapes in the wild:
/// `{"error": {"message", "code", "type"}}`, `{"error": "text"}` and the flat
/// `{"message", "code", "type"}` used by vLLM.
fn error_fields(v: &Value) -> (Option<String>, Option<String>, Option<String>) {
    let obj = match v.get("error") {
        Some(Value::String(s)) => return (Some(s.clone()), None, None),
        Some(o @ Value::Object(_)) => o,
        _ => v,
    };
    let s = |k: &str| match obj.get(k) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    (s("message"), s("code"), s("type"))
}

pub(super) fn error_from_fields(
    status: u16,
    message: Option<String>,
    code: Option<String>,
    ty: Option<String>,
) -> ProviderError {
    let msg = message.unwrap_or_default();
    let code_s = code.as_deref().unwrap_or("");
    let ty_s = ty.as_deref().unwrap_or("");
    let e = match code_s {
        "context_length_exceeded" | "string_above_max_length" => {
            ProviderError::context_length_exceeded(&msg)
        }
        "model_not_found" => ProviderError::model_not_found(&msg),
        "insufficient_quota" | "billing_not_active" | "billing_hard_limit_reached" => {
            ProviderError::authorization(&msg)
        }
        "invalid_api_key" => ProviderError::authentication(&msg),
        _ if matches!(status, 400 | 413 | 422) && looks_like_context_length(&msg) => {
            ProviderError::context_length_exceeded(&msg)
        }
        // Any other 404 is the endpoint, not the model: `error_for_status` reports
        // it as a configuration error without echoing the body.
        _ if status == 404 && mentions_model(&msg) => ProviderError::model_not_found(&msg),
        _ if status == 0 => match (code_s, ty_s) {
            ("rate_limit_exceeded", _) | (_, "rate_limit_error") => {
                ProviderError::rate_limited(None, &msg)
            }
            (_, "invalid_request_error") => ProviderError::invalid_request(&msg),
            (_, "authentication_error") => ProviderError::authentication(&msg),
            _ => ProviderError::server(500, &msg),
        },
        _ => return error_for_status(status, &msg, None),
    };
    if status == 0 {
        e
    } else {
        e.with_status(status)
    }
}

/// Parses a non-2xx response body.
pub(super) fn parse_error(status: u16, body: &[u8]) -> ProviderError {
    let parsed = serde_json::from_slice::<Value>(body).ok();
    let Some(v) = parsed.filter(|v| v.is_object()) else {
        return error_for_status(status, "", None);
    };
    let (message, code, ty) = error_fields(&v);
    error_from_fields(status, message, code, ty)
}

/// Parses an `error` object delivered inside a 200 stream.
pub(super) fn stream_error(v: &Value) -> ProviderError {
    let (message, code, ty) = error_fields(&json!({"error": v}));
    error_from_fields(0, message, code, ty)
}

// ---------------------------------------------------------------------------
// Built-in model table
// ---------------------------------------------------------------------------

fn caps(
    context: u32,
    out: u32,
    image: bool,
    reasoning: bool,
    structured: bool,
) -> ModelCapabilities {
    ModelCapabilities {
        context_window: context,
        max_output_tokens: Some(out),
        tool_calling: true,
        streaming: true,
        image_input: image,
        reasoning,
        structured_output: structured,
        provider_specific: Metadata::new(),
    }
}

/// Well-known OpenAI models. Values are best-effort defaults that can drift; callers
/// override them with `model_capabilities(..)`.
pub(super) fn builtin_capabilities(model: &str) -> Option<ModelCapabilities> {
    let m = model.to_ascii_lowercase();
    let m = m.rsplit('/').next().unwrap_or(&m);
    Some(if m.starts_with("gpt-5") {
        caps(400_000, 128_000, true, true, true)
    } else if m.starts_with("gpt-4.1") {
        caps(1_047_576, 32_768, true, false, true)
    } else if m.starts_with("gpt-4o") {
        caps(128_000, 16_384, true, false, true)
    } else if m.starts_with("o1") || m.starts_with("o3") || m.starts_with("o4") {
        caps(200_000, 100_000, true, true, true)
    } else if m.starts_with("gpt-4-turbo") {
        caps(128_000, 4_096, true, false, false)
    } else if m.starts_with("gpt-3.5-turbo") {
        caps(16_385, 4_096, false, false, false)
    } else {
        return None;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ToolDefinition;
    use craft_domain::names::ModelId;

    fn opts() -> WireOptions {
        WireOptions {
            max_tokens_field: MaxTokensField::MaxCompletionTokens,
            stream_usage: true,
        }
    }

    fn req(messages: Vec<Message>) -> ChatRequest {
        ChatRequest::new(ModelId::new("gpt-4o").unwrap(), messages)
    }

    #[test]
    fn tool_round_trip_messages() {
        let r = req(vec![
            Message::user("weather?"),
            Message::assistant_blocks(vec![
                ContentBlock::text("let me check"),
                ContentBlock::tool_call("c1", "weather", json!({"city": "SG"})),
            ]),
            Message::tool_results(vec![ContentBlock::tool_result("c1", "sunny")]),
        ]);
        let b = build_request_body(&r, opts(), false).unwrap();
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(
            msgs[1]["tool_calls"][0]["function"]["arguments"],
            "{\"city\":\"SG\"}"
        );
        assert_eq!(msgs[1]["content"], "let me check");
        assert_eq!(
            msgs[2],
            json!({"role":"tool","tool_call_id":"c1","content":"sunny"})
        );
    }

    #[test]
    fn assistant_with_only_tool_calls_has_null_content() {
        let r = req(vec![
            Message::user("x"),
            Message::assistant_blocks(vec![ContentBlock::tool_call("c", "t", json!({}))]),
        ]);
        let b = build_request_body(&r, opts(), false).unwrap();
        assert!(b["messages"][1]["content"].is_null());
    }

    #[test]
    fn params_and_options() {
        let mut r = req(vec![Message::user("x")]);
        r.system = Some("be brief".into());
        r.params.max_tokens = Some(10);
        r.params.temperature = Some(0.25);
        r.params.reasoning_effort = Some(ReasoningEffort::Low);
        r.params.stop = vec!["END".into()];
        r.params.extra.insert("user".into(), json!("u1"));
        r.params.extra.insert("model".into(), json!("evil"));
        r.tools
            .push(ToolDefinition::new("t", "d", json!({"type": "object"})));
        r.tool_choice = ToolChoice::Required;
        let b = build_request_body(&r, opts(), true).unwrap();
        assert_eq!(b["model"], "gpt-4o");
        assert_eq!(
            b["messages"][0],
            json!({"role":"system","content":"be brief"})
        );
        assert_eq!(b["max_completion_tokens"], 10);
        assert_eq!(b["reasoning_effort"], "low");
        assert_eq!(b["stream"], true);
        assert_eq!(b["stream_options"]["include_usage"], true);
        assert_eq!(b["tool_choice"], "required");
        assert_eq!(b["user"], "u1");
        assert_eq!(
            b["model"], "gpt-4o",
            "extra must not override adapter fields"
        );
        let legacy = WireOptions {
            max_tokens_field: MaxTokensField::MaxTokens,
            stream_usage: false,
        };
        let b = build_request_body(&r, legacy, true).unwrap();
        assert_eq!(b["max_tokens"], 10);
        assert!(b.get("stream_options").is_none());
    }

    #[test]
    fn tool_choice_without_tools_rejected() {
        let mut r = req(vec![Message::user("x")]);
        r.tool_choice = ToolChoice::Required;
        assert!(build_request_body(&r, opts(), false).is_err());
    }

    #[test]
    fn images_become_content_parts() {
        let r = req(vec![Message {
            role: Role::User,
            content: vec![
                ContentBlock::text("what is this"),
                ContentBlock::Image {
                    source: ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: "AAAA".into(),
                    },
                },
            ],
        }]);
        let b = build_request_body(&r, opts(), false).unwrap();
        assert_eq!(
            b["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AAAA"
        );
        let bad = req(vec![Message {
            role: Role::User,
            content: vec![ContentBlock::Image {
                source: ImageSource::Reference {
                    uri: "file:///etc/passwd".into(),
                },
            }],
        }]);
        assert!(build_request_body(&bad, opts(), false).is_err());
    }

    #[test]
    fn json_schema_format() {
        let mut r = req(vec![Message::user("x")]);
        r.response_format = ResponseFormat::JsonSchema {
            name: "out".into(),
            schema: json!({"type": "object"}),
            strict: true,
        };
        let b = build_request_body(&r, opts(), false).unwrap();
        assert_eq!(b["response_format"]["json_schema"]["name"], "out");
        assert_eq!(b["response_format"]["json_schema"]["strict"], true);
    }

    #[test]
    fn finish_mapping() {
        assert_eq!(map_finish("stop"), FinishReason::Stop);
        assert_eq!(map_finish("length"), FinishReason::Length);
        assert_eq!(map_finish("tool_calls"), FinishReason::ToolCalls);
        assert_eq!(map_finish("function_call"), FinishReason::ToolCalls);
        assert_eq!(map_finish("content_filter"), FinishReason::ContentFilter);
        assert_eq!(map_finish("novel"), FinishReason::Other);
    }

    #[test]
    fn error_shapes() {
        use crate::ProviderErrorKind as K;
        let e = parse_error(400, br#"{"error":{"message":"maximum context length is 10 tokens","code":"context_length_exceeded"}}"#);
        assert!(matches!(e.kind(), K::ContextLengthExceeded));
        let e = parse_error(400, br#"{"object":"error","message":"This model's maximum context length is 8192","type":"BadRequestError","code":400}"#);
        assert!(matches!(e.kind(), K::ContextLengthExceeded));
        let e = parse_error(
            404,
            br#"{"error":{"message":"The model `x` does not exist","code":"model_not_found"}}"#,
        );
        assert!(matches!(e.kind(), K::ModelNotFound));
        let e = parse_error(404, b"<html>nope</html>");
        assert!(matches!(e.kind(), K::Configuration));
        let e = parse_error(429, br#"{"error":{"message":"You exceeded your current quota","code":"insufficient_quota"}}"#);
        assert!(matches!(e.kind(), K::Authorization));
        let e = parse_error(
            429,
            br#"{"error":{"message":"slow","type":"requests","code":"rate_limit_exceeded"}}"#,
        );
        assert!(matches!(e.kind(), K::RateLimited { .. }));
        let e = parse_error(401, br#"{"error":"bad key"}"#);
        assert!(matches!(e.kind(), K::Authentication));
        let e = parse_error(502, b"");
        assert!(matches!(e.kind(), K::Server { status: 502 }));
        let e = stream_error(&json!({"message": "overloaded", "type": "server_error"}));
        assert!(matches!(e.kind(), K::Server { .. }));
        assert!(e.is_retryable());
    }

    #[test]
    fn builtin_table() {
        assert!(builtin_capabilities("gpt-4o-mini").unwrap().image_input);
        assert!(builtin_capabilities("o3-mini").unwrap().reasoning);
        assert!(builtin_capabilities("llama3:8b").is_none());
    }
}
