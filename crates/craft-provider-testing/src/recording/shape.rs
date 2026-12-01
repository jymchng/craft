//! Normalised views of wire payloads: what replay matches on and what structural
//! comparisons compare.
//!
//! * [`normalize_request`] reduces a chat request body (Anthropic Messages or OpenAI
//!   Chat Completions) to the fields that define *which* request it is: model, stream
//!   flag, system text, message roles and content, tool names. Tool-call **ids are
//!   dropped** on purpose (see [`RequestMatching`](super::RequestMatching)).
//! * [`key_paths`] lists the JSON pointer-like paths of a document with array indices
//!   erased, so two payloads can be compared structurally.
//! * [`sse_frames`] splits a recorded body into SSE events.

use std::collections::BTreeSet;

use craft_provider::SseParser;
use serde_json::{Map, Value, json};

/// How much of a request [`normalize_request`] keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// Roles, block types, tool names, model and stream flag only.
    Structure,
    /// Structure plus system text, message text, tool arguments and tool results.
    Content,
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn block(kind: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("type".to_owned(), Value::String(kind.to_owned()));
    m
}

fn normalize_block(raw: &Value, detail: Detail) -> Value {
    let kind = raw.get("type").and_then(Value::as_str).unwrap_or("unknown");
    let mut out = block(kind);
    let content = detail == Detail::Content;
    match kind {
        "text" if content => {
            out.insert(
                "text".into(),
                json!(text_of(raw.get("text").unwrap_or(raw))),
            );
        }
        "tool_use" => {
            out.insert("name".into(), raw.get("name").cloned().unwrap_or_default());
            if content {
                out.insert(
                    "input".into(),
                    raw.get("input").cloned().unwrap_or_default(),
                );
            }
        }
        "tool_result" if content => {
            out.insert(
                "content".into(),
                json!(text_of(raw.get("content").unwrap_or(&Value::Null))),
            );
            if raw.get("is_error").and_then(Value::as_bool) == Some(true) {
                out.insert("is_error".into(), json!(true));
            }
        }
        _ => {}
    }
    Value::Object(out)
}

fn normalize_message(raw: &Value, detail: Detail) -> Value {
    let role = raw.get("role").and_then(Value::as_str).unwrap_or("unknown");
    let mut blocks = Vec::new();
    let content = raw.get("content").unwrap_or(&Value::Null);
    if role == "tool" {
        // OpenAI: a tool result is its own message.
        let mut b = block("tool_result");
        if detail == Detail::Content {
            b.insert("content".into(), json!(text_of(content)));
        }
        blocks.push(Value::Object(b));
    } else {
        match content {
            Value::String(s) => {
                let mut b = block("text");
                if detail == Detail::Content {
                    b.insert("text".into(), json!(s));
                }
                blocks.push(Value::Object(b));
            }
            Value::Array(items) => {
                blocks.extend(items.iter().map(|b| normalize_block(b, detail)));
            }
            _ => {}
        }
    }
    // OpenAI: tool calls sit beside the content.
    if let Some(calls) = raw.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let f = call.get("function").unwrap_or(&Value::Null);
            let mut b = block("tool_use");
            b.insert("name".into(), f.get("name").cloned().unwrap_or_default());
            if detail == Detail::Content {
                let args = f.get("arguments").and_then(Value::as_str).unwrap_or("");
                let parsed = serde_json::from_str::<Value>(args).unwrap_or_else(|_| json!(args));
                b.insert("input".into(), parsed);
            }
            blocks.push(Value::Object(b));
        }
    }
    json!({"role": role, "content": blocks})
}

/// Reduces a chat request body to its identifying fields.
///
/// The result has the same shape for both dialects:
///
/// ```
/// use craft_provider_testing::recording::shape::{Detail, normalize_request};
/// use serde_json::json;
///
/// let anthropic = json!({
///     "model": "m", "max_tokens": 64, "stream": true, "system": "be brief",
///     "messages": [
///         {"role": "user", "content": "weather?"},
///         {"role": "assistant", "content": [
///             {"type": "tool_use", "id": "toolu_1", "name": "get_weather", "input": {"city": "Oslo"}}]},
///         {"role": "user", "content": [
///             {"type": "tool_result", "tool_use_id": "toolu_1", "content": "4C"}]}
///     ],
///     "tools": [{"name": "get_weather", "input_schema": {"type": "object"}}]
/// });
/// assert_eq!(
///     normalize_request(&anthropic, Detail::Content),
///     json!({
///         "model": "m", "stream": true, "system": "be brief",
///         "messages": [
///             {"role": "user", "content": [{"type": "text", "text": "weather?"}]},
///             {"role": "assistant", "content": [
///                 {"type": "tool_use", "name": "get_weather", "input": {"city": "Oslo"}}]},
///             {"role": "user", "content": [{"type": "tool_result", "content": "4C"}]}
///         ],
///         "tools": ["get_weather"]
///     })
/// );
/// ```
///
/// A body that is not a JSON object normalises to `null`.
#[must_use]
pub fn normalize_request(body: &Value, detail: Detail) -> Value {
    let Some(obj) = body.as_object() else {
        return Value::Null;
    };
    let mut out = Map::new();
    out.insert(
        "model".into(),
        obj.get("model").cloned().unwrap_or_default(),
    );
    out.insert(
        "stream".into(),
        json!(obj.get("stream").and_then(Value::as_bool).unwrap_or(false)),
    );
    if let Some(system) = obj.get("system") {
        out.insert(
            "system".into(),
            match detail {
                Detail::Content => json!(text_of(system)),
                Detail::Structure => json!(true),
            },
        );
    }
    let messages: Vec<Value> = obj
        .get("messages")
        .and_then(Value::as_array)
        .map(|ms| ms.iter().map(|m| normalize_message(m, detail)).collect())
        .unwrap_or_default();
    out.insert("messages".into(), Value::Array(messages));
    let tools: Vec<Value> = obj
        .get("tools")
        .and_then(Value::as_array)
        .map(|ts| {
            ts.iter()
                .map(|t| {
                    t.get("name")
                        .or_else(|| t.get("function").and_then(|f| f.get("name")))
                        .cloned()
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    out.insert("tools".into(), Value::Array(tools));
    Value::Object(out)
}

fn walk(value: &Value, path: &str, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let p = format!("{path}/{k}");
                out.insert(p.clone());
                walk(v, &p, out);
            }
        }
        Value::Array(items) => {
            let p = format!("{path}/[]");
            for v in items {
                walk(v, &p, out);
            }
        }
        _ => {}
    }
}

/// Every key path of `value`, with array indices written as `[]`.
///
/// ```
/// use craft_provider_testing::recording::shape::key_paths;
/// use serde_json::json;
///
/// let paths = key_paths(&json!({"a": [{"b": 1}, {"c": null}], "d": {}}));
/// assert_eq!(paths.into_iter().collect::<Vec<_>>(), ["/a", "/a/[]/b", "/a/[]/c", "/d"]);
/// ```
#[must_use]
pub fn key_paths(value: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    walk(value, "", &mut out);
    out
}

/// One SSE event of a recorded body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    /// The `event:` field.
    pub event: Option<String>,
    /// The joined `data:` lines.
    pub data: String,
}

impl SseFrame {
    /// The data parsed as JSON, `None` for markers such as `[DONE]`.
    #[must_use]
    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.data).ok()
    }

    /// The event name: the `event:` field, else the `type` member of the JSON data.
    #[must_use]
    pub fn name(&self) -> String {
        self.event
            .clone()
            .or_else(|| {
                self.json()
                    .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned))
            })
            .unwrap_or_else(|| self.data.clone())
    }
}

/// Parses a complete SSE body with the production parser. An unterminated trailing
/// event is dropped, as the adapters do.
#[must_use]
pub fn sse_frames(body: &[u8]) -> Vec<SseFrame> {
    let mut parser = SseParser::new();
    parser
        .push(body)
        .unwrap_or_default()
        .into_iter()
        .map(|e| SseFrame {
            event: e.event,
            data: e.data,
        })
        .collect()
}

/// Collapses consecutive repeats: `[a, b, b, b, c]` becomes `["a", "b x3", "c"]`.
#[must_use]
pub fn run_length(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for n in names {
        match runs.last_mut() {
            Some((last, count)) if *last == n => *count += 1,
            _ => runs.push((n, 1)),
        }
    }
    runs.into_iter()
        .map(|(n, c)| if c == 1 { n } else { format!("{n} x{c}") })
        .collect()
}

/// Drops the ` xN` suffixes of [`run_length`]: the order of distinct runs only.
#[must_use]
pub fn without_counts(runs: &[String]) -> Vec<String> {
    runs.iter()
        .map(|r| match r.rsplit_once(" x") {
            Some((name, n)) if n.chars().all(|c| c.is_ascii_digit()) => name.to_owned(),
            _ => r.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_and_anthropic_requests_normalise_to_the_same_shape() {
        let openai = json!({
            "model": "m", "stream": false,
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "weather?"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "get_weather", "arguments": "{\"city\":\"Oslo\"}"}}]},
                {"role": "tool", "tool_call_id": "call_1", "content": "4C"}
            ],
            "tools": [{"type": "function", "function": {"name": "get_weather"}}]
        });
        let n = normalize_request(&openai, Detail::Content);
        assert_eq!(n["tools"], json!(["get_weather"]));
        assert_eq!(
            n["messages"][2],
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "name": "get_weather", "input": {"city": "Oslo"}}]})
        );
        assert_eq!(
            n["messages"][3],
            json!({"role": "tool", "content": [{"type": "tool_result", "content": "4C"}]})
        );
    }

    #[test]
    fn ids_never_survive_and_structure_drops_content() {
        let body = json!({
            "model": "m", "system": [{"type": "text", "text": "sys"}],
            "messages": [{"role": "assistant", "content": [
                {"type": "text", "text": "hello"},
                {"type": "tool_use", "id": "toolu_secret_id", "name": "t", "input": {"a": 1}}]}]
        });
        let full = normalize_request(&body, Detail::Content);
        assert!(!full.to_string().contains("toolu_secret_id"));
        assert_eq!(full["system"], json!("sys"));
        assert_eq!(full["stream"], json!(false));
        let s = normalize_request(&body, Detail::Structure);
        assert_eq!(
            s,
            json!({"model": "m", "stream": false, "system": true, "tools": [],
                   "messages": [{"role": "assistant", "content": [
                       {"type": "text"}, {"type": "tool_use", "name": "t"}]}]})
        );
        assert_eq!(normalize_request(&json!("x"), Detail::Content), Value::Null);
    }

    #[test]
    fn frames_and_runs() {
        let body = b"event: ping\ndata: {\"type\":\"ping\"}\n\ndata: {\"type\":\"x\"}\n\ndata: [DONE]\n\ndata: cut";
        let frames = sse_frames(body);
        let names: Vec<String> = frames.iter().map(SseFrame::name).collect();
        assert_eq!(names, ["ping", "x", "[DONE]"]);
        let runs = run_length(["a", "b", "b", "b", "c"].map(str::to_owned));
        assert_eq!(runs, ["a", "b x3", "c"]);
        assert_eq!(without_counts(&runs), ["a", "b", "c"]);
    }
}
