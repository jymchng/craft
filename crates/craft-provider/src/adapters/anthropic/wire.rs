//! Messages API wire types and conversions. Private to the adapter.

use std::collections::BTreeMap;

use craft_domain::entities::{ModelCapabilities, ReasoningEffort};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::adapters::common::{
    endpoint_not_found, error_for_status, float, looks_like_context_length, mentions_model,
    merge_extra,
};
use crate::error::{ProviderError, ProviderResult};
use crate::types::{
    ChatRequest, ChatResponse, ContentBlock, FinishReason, ImageSource, Message, Metadata,
    ResponseFormat, Role, ToolChoice, Usage,
};

/// Smallest thinking budget the API accepts.
const MIN_THINKING_BUDGET: u32 = 1024;

#[derive(Debug, Clone, Copy)]
pub(super) struct WireOptions {
    /// `max_tokens` when the request does not set one (the API requires it).
    pub default_max_tokens: u32,
}

fn thinking_budget(effort: ReasoningEffort) -> u32 {
    match effort {
        ReasoningEffort::Minimal => 1024,
        ReasoningEffort::Low => 2048,
        ReasoningEffort::Medium => 8192,
        ReasoningEffort::High => 24_576,
    }
}

fn convert_image(source: &ImageSource) -> ProviderResult<Value> {
    match source {
        ImageSource::Base64 { media_type, data } => Ok(json!({
            "type": "image",
            "source": {"type": "base64", "media_type": media_type, "data": data},
        })),
        ImageSource::Reference { uri } => {
            if let Some(rest) = uri.strip_prefix("data:") {
                let (meta, data) = rest.split_once(',').ok_or_else(|| {
                    ProviderError::invalid_request("malformed data: URI in image reference")
                })?;
                let media_type = meta.strip_suffix(";base64").ok_or_else(|| {
                    ProviderError::invalid_request(
                        "only base64 data: URIs are supported for images",
                    )
                })?;
                Ok(json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": media_type, "data": data},
                }))
            } else if uri.starts_with("https://") || uri.starts_with("http://") {
                Ok(json!({"type": "image", "source": {"type": "url", "url": uri}}))
            } else {
                Err(ProviderError::invalid_request(
                    "image references must be http(s) URLs or data: URIs",
                ))
            }
        }
    }
}

fn convert_blocks(m: &Message) -> ProviderResult<Vec<Value>> {
    let mut results = Vec::new();
    let mut rest = Vec::new();
    for b in &m.content {
        match b {
            ContentBlock::Text { text } => {
                // The API rejects empty text blocks.
                if !text.is_empty() {
                    rest.push(json!({"type": "text", "text": text}));
                }
            }
            ContentBlock::Image { source } => {
                if m.role != Role::User {
                    return Err(ProviderError::invalid_request(
                        "images are only allowed in user messages",
                    ));
                }
                rest.push(convert_image(source)?);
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
                rest.push(json!({"type": "tool_use", "id": id, "name": name, "input": arguments}));
            }
            ContentBlock::ToolResult {
                id,
                content,
                is_error,
            } => {
                let mut v = json!({"type": "tool_result", "tool_use_id": id, "content": content});
                if *is_error {
                    v["is_error"] = true.into();
                }
                results.push(v);
            }
            ContentBlock::Reasoning {
                text,
                signature,
                redacted_data,
            } => {
                // Thinking blocks are only valid with their signature; ones that
                // came from another provider cannot be replayed and are dropped.
                if let Some(data) = redacted_data {
                    rest.push(json!({"type": "redacted_thinking", "data": data}));
                } else if let Some(sig) = signature.as_deref().filter(|sig| !sig.is_empty()) {
                    rest.push(json!({"type": "thinking", "thinking": text, "signature": sig}));
                }
            }
        }
    }
    // tool_result blocks must come first in the user turn that answers tool_use.
    results.extend(rest);
    Ok(results)
}

pub(super) fn build_request_body(
    req: &ChatRequest,
    opts: WireOptions,
    stream: bool,
) -> ProviderResult<Value> {
    if matches!(req.response_format, ResponseFormat::JsonSchema { .. }) {
        return Err(ProviderError::unsupported(
            "structured_output",
            "the Messages API adapter does not support schema-constrained output; use a forced tool call",
        ));
    }
    if req.params.seed.is_some() {
        return Err(ProviderError::unsupported(
            "seed",
            "the Messages API has no sampling seed",
        ));
    }

    let mut system_parts: Vec<String> = Vec::new();
    if let Some(s) = &req.system {
        system_parts.push(s.clone());
    }
    let mut messages: Vec<(&'static str, Vec<Value>)> = Vec::new();
    for m in &req.messages {
        if m.role == Role::System {
            for b in &m.content {
                match b {
                    ContentBlock::Text { text } => system_parts.push(text.clone()),
                    _ => {
                        return Err(ProviderError::invalid_request(
                            "system messages may only contain text",
                        ));
                    }
                }
            }
            continue;
        }
        let role = if m.role == Role::Assistant {
            "assistant"
        } else {
            "user"
        };
        let blocks = convert_blocks(m)?;
        if blocks.is_empty() {
            continue;
        }
        match messages.last_mut() {
            Some((r, existing)) if *r == role => {
                // Consecutive same-role turns are merged; tool results stay first.
                let mut merged = blocks;
                let is_result = |v: &Value| v["type"] == "tool_result";
                let (mut results, others): (Vec<_>, Vec<_>) = existing
                    .drain(..)
                    .chain(merged.drain(..))
                    .partition(is_result);
                results.extend(others);
                *existing = results;
            }
            _ => messages.push((role, blocks)),
        }
    }
    if messages.is_empty() {
        return Err(ProviderError::invalid_request(
            "at least one non-system message with content is required",
        ));
    }

    let max_tokens = req.params.max_tokens.unwrap_or(opts.default_max_tokens);
    let mut body = Map::new();
    body.insert("model".into(), req.model.as_str().into());
    body.insert("max_tokens".into(), max_tokens.into());
    body.insert(
        "messages".into(),
        Value::Array(
            messages
                .into_iter()
                .map(|(role, content)| json!({"role": role, "content": content}))
                .collect(),
        ),
    );
    if !system_parts.is_empty() {
        body.insert("system".into(), system_parts.join("\n\n").into());
    }
    if stream {
        body.insert("stream".into(), true.into());
    }
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({"name": t.name, "description": t.description, "input_schema": t.parameters})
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
            body.insert("tool_choice".into(), json!({"type": "none"}));
        }
        ToolChoice::Required => {
            body.insert("tool_choice".into(), json!({"type": "any"}));
        }
        ToolChoice::Tool { name } => {
            body.insert("tool_choice".into(), json!({"type": "tool", "name": name}));
        }
    }
    let p = &req.params;
    if let Some(t) = p.temperature {
        body.insert("temperature".into(), float(t));
    }
    if let Some(t) = p.top_p {
        body.insert("top_p".into(), float(t));
    }
    if !p.stop.is_empty() {
        body.insert("stop_sequences".into(), json!(p.stop));
    }
    if let Some(effort) = p.reasoning_effort {
        let budget = thinking_budget(effort).min(max_tokens / 2);
        if budget < MIN_THINKING_BUDGET {
            return Err(ProviderError::invalid_request(format!(
                "max_tokens {max_tokens} is too small for extended thinking (needs at least {})",
                MIN_THINKING_BUDGET * 2
            )));
        }
        body.insert(
            "thinking".into(),
            json!({"type": "enabled", "budget_tokens": budget}),
        );
    }
    merge_extra(&mut body, &p.extra);
    Ok(Value::Object(body))
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(super) struct WireMessage {
    id: Option<String>,
    model: Option<String>,
    #[serde(default)]
    content: Vec<Value>,
    stop_reason: Option<String>,
    stop_sequence: Option<String>,
    usage: Option<WireUsage>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct WireUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub service_tier: Option<String>,
}

impl WireUsage {
    /// Merges a later (cumulative) snapshot over `self`.
    pub(super) fn merge(&mut self, newer: &WireUsage) {
        macro_rules! take {
            ($f:ident) => {
                if newer.$f.is_some() {
                    self.$f = newer.$f;
                }
            };
        }
        take!(input_tokens);
        take!(output_tokens);
        take!(cache_creation_input_tokens);
        take!(cache_read_input_tokens);
        if newer.service_tier.is_some() {
            self.service_tier.clone_from(&newer.service_tier);
        }
    }

    /// Normalises: `input_tokens` includes cache reads and writes.
    pub(super) fn to_usage(&self) -> Usage {
        let read = self.cache_read_input_tokens.unwrap_or(0);
        let write = self.cache_creation_input_tokens.unwrap_or(0);
        let input = self.input_tokens.unwrap_or(0) + read + write;
        let mut u = Usage::reported(input, self.output_tokens.unwrap_or(0));
        u.cache_read_tokens = self.cache_read_input_tokens;
        u.cache_write_tokens = self.cache_creation_input_tokens;
        u
    }
}

pub(super) fn map_stop_reason(raw: &str) -> FinishReason {
    match raw {
        "end_turn" | "stop_sequence" => FinishReason::Stop,
        "max_tokens" => FinishReason::Length,
        "tool_use" => FinishReason::ToolCalls,
        "refusal" => FinishReason::Refusal,
        _ => FinishReason::Other,
    }
}

impl WireMessage {
    pub(super) fn into_response(self, request_id: Option<String>) -> ProviderResult<ChatResponse> {
        let mut metadata: Metadata = self.extra;
        metadata.remove("type");
        metadata.remove("role");
        if let Some(s) = self.stop_sequence {
            metadata.insert("stop_sequence".into(), s.into());
        }
        let mut content = Vec::new();
        let mut citations = Vec::new();
        let mut unknown = Vec::new();
        for block in self.content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if let Some(c) = block.get("citations").filter(|c| !c.is_null()) {
                        citations.push(c.clone());
                    }
                    content.push(ContentBlock::Text {
                        text: text.to_owned(),
                    });
                }
                Some("tool_use") => {
                    let id = block.get("id").and_then(Value::as_str);
                    let name = block.get("name").and_then(Value::as_str);
                    let (Some(id), Some(name)) = (id, name) else {
                        return Err(ProviderError::response_parse(
                            "tool_use block lacks id or name",
                        ));
                    };
                    content.push(ContentBlock::ToolCall {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        arguments: block.get("input").cloned().unwrap_or_else(|| json!({})),
                    });
                }
                Some("thinking") => content.push(ContentBlock::Reasoning {
                    text: block
                        .get("thinking")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    signature: block
                        .get("signature")
                        .and_then(Value::as_str)
                        .filter(|sig| !sig.is_empty())
                        .map(str::to_owned),
                    redacted_data: None,
                }),
                Some("redacted_thinking") => content.push(ContentBlock::Reasoning {
                    text: String::new(),
                    signature: None,
                    redacted_data: block.get("data").and_then(Value::as_str).map(str::to_owned),
                }),
                _ => unknown.push(block),
            }
        }
        if let Some(tier) = self.usage.as_ref().and_then(|u| u.service_tier.clone()) {
            metadata.insert("service_tier".into(), tier.into());
        }
        if !citations.is_empty() {
            metadata.insert("citations".into(), Value::Array(citations));
        }
        if !unknown.is_empty() {
            metadata.insert("unsupported_content_blocks".into(), Value::Array(unknown));
        }
        let finish = self
            .stop_reason
            .as_deref()
            .map_or(FinishReason::Other, map_stop_reason);
        Ok(ChatResponse {
            id: self.id,
            model: self.model.unwrap_or_default(),
            content,
            finish_reason: finish,
            raw_finish_reason: self.stop_reason,
            usage: self.usage.as_ref().map(WireUsage::to_usage),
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
    #[serde(default)]
    pub has_more: bool,
    pub last_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct WireModel {
    pub id: String,
    pub display_name: Option<String>,
    pub max_input_tokens: Option<u32>,
    pub max_tokens: Option<u32>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Classifies by Anthropic error type; `status == 0` for in-stream errors.
pub(super) fn classify(status: u16, ty: &str, message: &str) -> ProviderError {
    let e = match ty {
        "authentication_error" => ProviderError::authentication(message),
        "permission_error" | "billing_error" => ProviderError::authorization(message),
        "rate_limit_error" => ProviderError::rate_limited(None, message),
        "overloaded_error" => ProviderError::server(529, message),
        "api_error" => ProviderError::server(if status == 0 { 500 } else { status }, message),
        "timeout_error" => ProviderError::timeout(message),
        "request_too_large" => ProviderError::invalid_request(message),
        "not_found_error" if mentions_model(message) => ProviderError::model_not_found(message),
        "invalid_request_error" if looks_like_context_length(message) => {
            ProviderError::context_length_exceeded(message)
        }
        "invalid_request_error" => ProviderError::invalid_request(message),
        _ if status == 0 => ProviderError::server(500, message),
        _ => return error_for_status(status, message, None),
    };
    if status == 0 {
        e
    } else {
        e.with_status(status)
    }
}

pub(super) fn parse_error(status: u16, body: &[u8]) -> ProviderError {
    let v = serde_json::from_slice::<Value>(body).ok();
    let err = v
        .as_ref()
        .and_then(|v| v.get("error"))
        .filter(|e| e.is_object());
    let Some(err) = err else {
        return error_for_status(status, "", None);
    };
    let ty = err.get("type").and_then(Value::as_str).unwrap_or("");
    let msg = err.get("message").and_then(Value::as_str).unwrap_or("");
    // A 404 is a missing model only when Anthropic says so (`not_found_error` naming
    // the model). Everything else that is not found is the endpoint itself: a proxy's
    // unknown route (`not_found`), Anthropic's own unknown path, any other type.
    let e = if status == 404 && !(ty == "not_found_error" && mentions_model(msg)) {
        endpoint_not_found()
    } else {
        classify(status, ty, msg)
    };
    match v
        .as_ref()
        .and_then(|v| v.get("request_id"))
        .and_then(Value::as_str)
    {
        Some(id) => e.with_request_id(id),
        None => e,
    }
}

// ---------------------------------------------------------------------------
// Built-in model table
// ---------------------------------------------------------------------------

fn caps(max_out: u32, reasoning: bool) -> ModelCapabilities {
    ModelCapabilities {
        context_window: 200_000,
        max_output_tokens: Some(max_out),
        tool_calling: true,
        streaming: true,
        image_input: true,
        reasoning,
        structured_output: false,
        provider_specific: Metadata::new(),
    }
}

/// Well-known Claude models; best-effort defaults, overridable by the caller.
pub(super) fn builtin_capabilities(model: &str) -> Option<ModelCapabilities> {
    let m = model.to_ascii_lowercase();
    if !m.starts_with("claude") {
        return None;
    }
    Some(if m.contains("opus-4-5") {
        caps(64_000, true)
    } else if m.contains("opus-4") {
        caps(32_000, true)
    } else if m.contains("sonnet-4") || m.contains("haiku-4") || m.contains("3-7-sonnet") {
        caps(64_000, true)
    } else if m.contains("3-5-sonnet") || m.contains("3-5-haiku") {
        caps(8_192, false)
    } else if m.contains("claude-3-") {
        caps(4_096, false)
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
            default_max_tokens: 4096,
        }
    }

    fn req(messages: Vec<Message>) -> ChatRequest {
        ChatRequest::new(ModelId::new("claude-sonnet-4-5").unwrap(), messages)
    }

    #[test]
    fn system_hoisted_and_max_tokens_defaulted() {
        let mut r = req(vec![Message::system("rule"), Message::user("hi")]);
        r.system = Some("top".into());
        let b = build_request_body(&r, opts(), false).unwrap();
        assert_eq!(b["system"], "top\n\nrule");
        assert_eq!(b["max_tokens"], 4096);
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
        assert_eq!(b["messages"][0]["content"][0]["text"], "hi");
        assert!(b.get("stream").is_none());
    }

    #[test]
    fn tool_cycle_and_merging() {
        let r = req(vec![
            Message::user("go"),
            Message::assistant_blocks(vec![
                ContentBlock::tool_call("a", "t1", json!({"x": 1})),
                ContentBlock::tool_call("b", "t2", json!({})),
            ]),
            Message::tool_results(vec![ContentBlock::tool_result("a", "ra")]),
            Message::tool_results(vec![ContentBlock::tool_error("b", "boom")]),
            Message::user("and then?"),
        ]);
        let b = build_request_body(&r, opts(), false).unwrap();
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3, "consecutive user turns merge");
        let last = msgs[2]["content"].as_array().unwrap();
        assert_eq!(last[0]["type"], "tool_result");
        assert_eq!(last[1]["type"], "tool_result");
        assert_eq!(last[1]["is_error"], true);
        assert_eq!(last[2]["type"], "text");
        assert_eq!(msgs[1]["content"][0]["input"], json!({"x": 1}));
    }

    #[test]
    fn tools_and_choice() {
        let mut r = req(vec![Message::user("x")]);
        r.tools
            .push(ToolDefinition::new("t", "d", json!({"type": "object"})));
        r.tool_choice = ToolChoice::Tool { name: "t".into() };
        let b = build_request_body(&r, opts(), true).unwrap();
        assert_eq!(b["tools"][0]["input_schema"], json!({"type": "object"}));
        assert_eq!(b["tool_choice"], json!({"type": "tool", "name": "t"}));
        assert_eq!(b["stream"], true);
        r.tool_choice = ToolChoice::Required;
        assert_eq!(
            build_request_body(&r, opts(), false).unwrap()["tool_choice"]["type"],
            "any"
        );
        r.tools.clear();
        assert!(build_request_body(&r, opts(), false).is_err());
    }

    #[test]
    fn unsupported_features_error() {
        let mut r = req(vec![Message::user("x")]);
        r.params.seed = Some(1);
        let e = build_request_body(&r, opts(), false).unwrap_err();
        assert!(matches!(
            e.kind(),
            crate::ProviderErrorKind::Unsupported { .. }
        ));
        let mut r = req(vec![Message::user("x")]);
        r.response_format = ResponseFormat::JsonSchema {
            name: "n".into(),
            schema: json!({}),
            strict: false,
        };
        assert!(build_request_body(&r, opts(), false).is_err());
    }

    #[test]
    fn thinking_budget_clamped_and_validated() {
        let mut r = req(vec![Message::user("x")]);
        r.params.reasoning_effort = Some(ReasoningEffort::High);
        r.params.max_tokens = Some(8000);
        let b = build_request_body(&r, opts(), false).unwrap();
        assert_eq!(b["thinking"]["budget_tokens"], 4000);
        r.params.max_tokens = Some(1500);
        assert!(build_request_body(&r, opts(), false).is_err());
    }

    #[test]
    fn images_and_thinking_replay() {
        let r = req(vec![
            Message {
                role: Role::User,
                content: vec![ContentBlock::Image {
                    source: ImageSource::Reference {
                        uri: "data:image/png;base64,AAAA".into(),
                    },
                }],
            },
            Message::assistant_blocks(vec![
                ContentBlock::Reasoning {
                    text: "t".into(),
                    signature: Some("sig".into()),
                    redacted_data: None,
                },
                ContentBlock::Reasoning {
                    text: "foreign".into(),
                    signature: None,
                    redacted_data: None,
                },
                ContentBlock::text("a"),
            ]),
            Message::user("next"),
        ]);
        let b = build_request_body(&r, opts(), false).unwrap();
        assert_eq!(
            b["messages"][0]["content"][0]["source"]["media_type"],
            "image/png"
        );
        let asst = b["messages"][1]["content"].as_array().unwrap();
        assert_eq!(asst.len(), 2);
        assert_eq!(asst[0]["signature"], "sig");
    }

    #[test]
    fn usage_normalisation() {
        let u = WireUsage {
            input_tokens: Some(10),
            output_tokens: Some(5),
            cache_creation_input_tokens: Some(3),
            cache_read_input_tokens: Some(7),
            service_tier: None,
        }
        .to_usage();
        assert_eq!(u.input_tokens, 20);
        assert_eq!(u.total_tokens, 25);
        assert_eq!(u.cache_read_tokens, Some(7));
        assert_eq!(u.cache_write_tokens, Some(3));
    }

    #[test]
    fn stop_reasons() {
        assert_eq!(map_stop_reason("end_turn"), FinishReason::Stop);
        assert_eq!(map_stop_reason("stop_sequence"), FinishReason::Stop);
        assert_eq!(map_stop_reason("max_tokens"), FinishReason::Length);
        assert_eq!(map_stop_reason("tool_use"), FinishReason::ToolCalls);
        assert_eq!(map_stop_reason("refusal"), FinishReason::Refusal);
        assert_eq!(map_stop_reason("pause_turn"), FinishReason::Other);
    }

    #[test]
    fn error_classification() {
        use crate::ProviderErrorKind as K;
        let body = |ty: &str, msg: &str| {
            json!({"type":"error","error":{"type":ty,"message":msg},"request_id":"req_1"})
                .to_string()
                .into_bytes()
        };
        let e = parse_error(401, &body("authentication_error", "invalid x-api-key"));
        assert!(matches!(e.kind(), K::Authentication));
        assert_eq!(e.request_id(), Some("req_1"));
        assert!(matches!(
            parse_error(403, &body("permission_error", "no")).kind(),
            K::Authorization
        ));
        assert!(matches!(
            parse_error(429, &body("rate_limit_error", "slow")).kind(),
            K::RateLimited { .. }
        ));
        assert!(matches!(
            parse_error(529, &body("overloaded_error", "busy")).kind(),
            K::Server { status: 529 }
        ));
        assert!(matches!(
            parse_error(500, &body("api_error", "oops")).kind(),
            K::Server { status: 500 }
        ));
        assert!(matches!(
            parse_error(
                400,
                &body(
                    "invalid_request_error",
                    "prompt is too long: 300000 tokens > 200000 maximum"
                )
            )
            .kind(),
            K::ContextLengthExceeded
        ));
        assert!(matches!(
            parse_error(400, &body("invalid_request_error", "bad field")).kind(),
            K::InvalidRequest
        ));
        assert!(matches!(
            parse_error(404, &body("not_found_error", "model: nope")).kind(),
            K::ModelNotFound
        ));
        assert!(matches!(
            parse_error(404, b"<html>").kind(),
            K::Configuration
        ));
        assert!(matches!(
            classify(0, "overloaded_error", "x").kind(),
            K::Server { status: 529 }
        ));
        assert!(classify(0, "overloaded_error", "x").is_retryable());
    }

    #[test]
    fn builtin_table() {
        assert!(builtin_capabilities("claude-sonnet-4-5").unwrap().reasoning);
        assert!(
            !builtin_capabilities("claude-3-5-haiku-latest")
                .unwrap()
                .reasoning
        );
        assert!(builtin_capabilities("gpt-4o").is_none());
    }
}
