//! JSON-RPC 2.0 framing for MCP: parsing hostile input and building outgoing
//! messages.
//!
//! [`parse_message`] never panics and never recurses on server-controlled
//! nesting before checking it: the size is checked first, then the nesting
//! depth with a linear scan, and only then is the text handed to `serde_json`.
//! Batches (JSON arrays) were removed from MCP in revision 2025-06-18 and are
//! rejected.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Version string of every message.
pub const JSONRPC_VERSION: &str = "2.0";

/// Standard JSON-RPC error codes used by this client.
pub mod codes {
    /// The method does not exist / is not supported.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// Invalid params.
    pub const INVALID_PARAMS: i64 = -32602;
    /// Internal error.
    pub const INTERNAL_ERROR: i64 = -32603;
}

/// A request id. MCP ids are strings or integers, never null.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    /// Integer id (the client only issues these).
    Number(i64),
    /// String id (servers may use these for their own requests).
    String(String),
}

impl RequestId {
    /// The client's own ids are non-negative integers.
    #[must_use]
    pub fn as_client_id(&self) -> Option<u64> {
        match self {
            Self::Number(n) => u64::try_from(*n).ok(),
            Self::String(_) => None,
        }
    }
}

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    /// Error code.
    pub code: i64,
    /// Message (untrusted text from the server).
    #[serde(default)]
    pub message: String,
    /// Optional data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// A message received from a server.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// A request the client must answer.
    Request {
        /// Id to answer with.
        id: RequestId,
        /// Method.
        method: String,
        /// Params.
        params: Option<Value>,
    },
    /// A notification.
    Notification {
        /// Method.
        method: String,
        /// Params.
        params: Option<Value>,
    },
    /// A response to one of the client's requests.
    Response {
        /// Id of the request.
        id: RequestId,
        /// Result or error.
        outcome: Result<Value, RpcError>,
    },
}

/// Why a message was not accepted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// Larger than the limit. A protocol violation.
    #[error("message of {size} bytes exceeds the limit of {limit} bytes")]
    TooLarge {
        /// Size seen so far.
        size: usize,
        /// The limit.
        limit: usize,
    },
    /// Nested deeper than the limit. A protocol violation.
    #[error("message nesting exceeds the limit of {limit}")]
    TooDeep {
        /// The limit.
        limit: usize,
    },
    /// Not JSON, not UTF-8, or not a JSON-RPC message.
    #[error("invalid message: {0}")]
    Invalid(String),
}

impl ParseError {
    /// Whether the error breaks the limits the client promised to enforce
    /// (the connection is then closed) rather than being a malformed line
    /// that can be skipped.
    #[must_use]
    pub const fn is_violation(&self) -> bool {
        matches!(self, Self::TooLarge { .. } | Self::TooDeep { .. })
    }
}

/// Nesting depth of a JSON text, computed without recursion and without
/// allocating. Brackets inside strings (including escaped quotes) are
/// ignored. Stops counting once `limit` is exceeded.
#[must_use]
pub fn json_depth_exceeds(bytes: &[u8], limit: usize) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// Parse one message. Never panics.
///
/// # Errors
///
/// See [`ParseError`].
pub fn parse_message(
    bytes: &[u8],
    max_bytes: usize,
    max_depth: usize,
) -> Result<Incoming, ParseError> {
    if bytes.len() > max_bytes {
        return Err(ParseError::TooLarge {
            size: bytes.len(),
            limit: max_bytes,
        });
    }
    if json_depth_exceeds(bytes, max_depth) {
        return Err(ParseError::TooDeep { limit: max_depth });
    }
    let value: Value =
        serde_json::from_slice(bytes).map_err(|e| ParseError::Invalid(format!("not JSON: {e}")))?;
    classify(value)
}

fn classify(value: Value) -> Result<Incoming, ParseError> {
    let Value::Object(mut map) = value else {
        return Err(ParseError::Invalid(
            "a message must be a JSON object (batches are not supported)".to_owned(),
        ));
    };
    if map.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Err(ParseError::Invalid("missing `jsonrpc: \"2.0\"`".to_owned()));
    }
    let id = match map.remove("id") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value::<RequestId>(v)
                .map_err(|_| ParseError::Invalid("id must be a string or integer".to_owned()))?,
        ),
    };
    if let Some(method) = map.remove("method") {
        let Value::String(method) = method else {
            return Err(ParseError::Invalid("method must be a string".to_owned()));
        };
        let params = map.remove("params");
        return Ok(match id {
            Some(id) => Incoming::Request { id, method, params },
            None => Incoming::Notification { method, params },
        });
    }
    let Some(id) = id else {
        return Err(ParseError::Invalid(
            "neither a request, a notification nor a response".to_owned(),
        ));
    };
    if let Some(error) = map.remove("error") {
        let error: RpcError = serde_json::from_value(error)
            .map_err(|_| ParseError::Invalid("malformed error object".to_owned()))?;
        return Ok(Incoming::Response {
            id,
            outcome: Err(error),
        });
    }
    match map.remove("result") {
        Some(result) => Ok(Incoming::Response {
            id,
            outcome: Ok(result),
        }),
        None => Err(ParseError::Invalid(
            "a response needs `result` or `error`".to_owned(),
        )),
    }
}

fn envelope() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(
        "jsonrpc".to_owned(),
        Value::String(JSONRPC_VERSION.to_owned()),
    );
    m
}

/// A request.
#[must_use]
pub fn request(id: u64, method: &str, params: Option<Value>) -> Value {
    let mut m = envelope();
    m.insert("id".to_owned(), Value::from(id));
    m.insert("method".to_owned(), Value::String(method.to_owned()));
    if let Some(p) = params {
        m.insert("params".to_owned(), p);
    }
    Value::Object(m)
}

/// A notification.
#[must_use]
pub fn notification(method: &str, params: Option<Value>) -> Value {
    let mut m = envelope();
    m.insert("method".to_owned(), Value::String(method.to_owned()));
    if let Some(p) = params {
        m.insert("params".to_owned(), p);
    }
    Value::Object(m)
}

/// A successful response to a server request.
#[must_use]
pub fn response(id: &RequestId, result: Value) -> Value {
    let mut m = envelope();
    m.insert(
        "id".to_owned(),
        serde_json::to_value(id).unwrap_or(Value::Null),
    );
    m.insert("result".to_owned(), result);
    Value::Object(m)
}

/// An error response to a server request.
#[must_use]
pub fn error_response(id: &RequestId, code: i64, message: &str) -> Value {
    let mut m = envelope();
    m.insert(
        "id".to_owned(),
        serde_json::to_value(id).unwrap_or(Value::Null),
    );
    let mut e = Map::new();
    e.insert("code".to_owned(), Value::from(code));
    e.insert("message".to_owned(), Value::String(message.to_owned()));
    m.insert("error".to_owned(), Value::Object(e));
    Value::Object(m)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse(v: &str) -> Result<Incoming, ParseError> {
        parse_message(v.as_bytes(), 1024, 8)
    }

    #[test]
    fn classifies_requests_notifications_and_responses() {
        assert!(matches!(
            parse(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).unwrap(),
            Incoming::Request {
                id: RequestId::Number(1),
                ..
            }
        ));
        assert!(matches!(
            parse(r#"{"jsonrpc":"2.0","method":"notifications/x","params":{}}"#).unwrap(),
            Incoming::Notification { .. }
        ));
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":"a","result":{"ok":true}}"#).unwrap(),
            Incoming::Response {
                id: RequestId::String("a".into()),
                outcome: Ok(json!({"ok": true}))
            }
        );
        let Incoming::Response {
            outcome: Err(e), ..
        } = parse(r#"{"jsonrpc":"2.0","id":2,"error":{"code":-1,"message":"no"}}"#).unwrap()
        else {
            panic!()
        };
        assert_eq!(e.code, -1);
    }

    #[test]
    fn rejects_malformed_input() {
        for bad in [
            "",
            "nope",
            "[]",
            r#"[{"jsonrpc":"2.0","id":1,"method":"x"}]"#,
            r#"{"id":1,"method":"x"}"#,
            r#"{"jsonrpc":"1.0","id":1,"method":"x"}"#,
            r#"{"jsonrpc":"2.0","id":1}"#,
            r#"{"jsonrpc":"2.0","id":{},"result":1}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":5}"#,
            r#"{"jsonrpc":"2.0","method":"x","id":1.5}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":"x"}"#,
        ] {
            let e = parse(bad).unwrap_err();
            assert!(!e.is_violation(), "{bad}: {e}");
        }
    }

    #[test]
    fn size_and_depth_are_violations() {
        let big = format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":"{}"}}"#,
            "x".repeat(2000)
        );
        assert!(parse(&big).unwrap_err().is_violation());
        let deep = format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":{}1{}}}"#,
            "[".repeat(20),
            "]".repeat(20)
        );
        assert!(matches!(parse(&deep), Err(ParseError::TooDeep { .. })));
        // Brackets inside strings do not count.
        let quoted = format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":"{}\"{}"}}"#,
            "[".repeat(20),
            "{".repeat(20)
        );
        assert!(parse(&quoted).is_ok());
    }

    #[test]
    fn builds_messages() {
        assert_eq!(
            request(3, "tools/list", None),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"})
        );
        assert_eq!(
            notification("notifications/initialized", None),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        );
        assert_eq!(
            error_response(
                &RequestId::String("s".into()),
                codes::METHOD_NOT_FOUND,
                "no"
            ),
            json!({"jsonrpc": "2.0", "id": "s", "error": {"code": -32601, "message": "no"}})
        );
        assert_eq!(
            response(&RequestId::Number(7), json!({})),
            json!({"jsonrpc": "2.0", "id": 7, "result": {}})
        );
    }
}
