//! JSON-RPC 2.0 envelopes with craft extensions.
//!
//! The wire format is JSON-RPC 2.0 with two documented extensions that plain
//! JSON-RPC peers can ignore:
//!
//! * a top-level `meta` member on requests and notifications ([`RequestMeta`]):
//!   `correlation_id`, `idempotency_key`, `protocol_version`;
//! * a top-level `meta` member on responses ([`ResponseMeta`]): the echoed
//!   `correlation_id` and an `idempotent_replay` flag.
//!
//! Unknown members are ignored when parsing (forward compatibility). Batches
//! (JSON arrays) are not supported and are rejected with `-32600`.
//!
//! [`Message`] parses any single inbound frame independent of transport
//! (WebSocket text frame, HTTP body, unix-socket line):
//!
//! ```
//! use craft_protocol::jsonrpc::{Message, Response};
//!
//! let frame = r#"{"jsonrpc":"2.0","id":1,"method":"system.health"}"#;
//! match Message::parse(frame).unwrap() {
//!     Message::Request(req) => {
//!         let reply = Response::success(req.id.clone(), serde_json::json!({"status":"ok"}));
//!         assert!(reply.to_json_string().contains("\"result\""));
//!     }
//!     _ => unreachable!(),
//! }
//!
//! // Malformed frames yield a ready-to-send error response.
//! let failure = Message::parse("{not json").unwrap_err();
//! assert_eq!(failure.error.code.as_i64(), -32700);
//! ```

use std::fmt;

use serde::de::Error as _;
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::error::{ErrorCode, ErrorData, ErrorKind};
use crate::ids::{CorrelationId, IdempotencyKey};
use crate::version::ProtocolVersion;

/// The literal `"2.0"` that every JSON-RPC 2.0 envelope carries.
///
/// Serializes as `"2.0"`; deserialization rejects any other value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct JsonRpcVersion;

impl Serialize for JsonRpcVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("2.0")
    }
}

impl<'de> Deserialize<'de> for JsonRpcVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        if raw == "2.0" {
            Ok(Self)
        } else {
            Err(D::Error::custom(format!(
                "unsupported jsonrpc version `{raw}`, expected \"2.0\""
            )))
        }
    }
}

/// JSON-RPC request identifier: an integer or a string (never null or fractional).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    /// Integer id.
    Number(i64),
    /// String id.
    String(String),
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(n) => write!(f, "{n}"),
            Self::String(s) => f.write_str(s),
        }
    }
}

impl From<i64> for RequestId {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}

impl From<&str> for RequestId {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for RequestId {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

/// Craft request metadata (top-level `meta` member of requests/notifications).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestMeta {
    /// Correlates this request with resulting events and logs. The server
    /// generates one when absent and echoes it in [`ResponseMeta`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<CorrelationId>,
    /// Makes a mutating request safe to retry; see [`IdempotencyKey`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<IdempotencyKey>,
    /// Protocol version the client believes it is speaking. Servers SHOULD
    /// reject a value that differs from the negotiated version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<ProtocolVersion>,
}

impl RequestMeta {
    /// True when no member is set (the member is then omitted on the wire).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.correlation_id.is_none()
            && self.idempotency_key.is_none()
            && self.protocol_version.is_none()
    }
}

/// Craft response metadata (top-level `meta` member of responses).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseMeta {
    /// Correlation id the server used for this request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<CorrelationId>,
    /// True when the response is a replay of the recorded outcome of an earlier
    /// request with the same idempotency key (no new side effects occurred).
    #[serde(default, skip_serializing_if = "is_false")]
    pub idempotent_replay: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` signature
fn is_false(value: &bool) -> bool {
    !*value
}

/// JSON-RPC error object.
///
/// `data` is kept as raw JSON on the wire so that malformed or foreign `data`
/// never prevents parsing of the response; use [`RpcError::error_data`] for the
/// typed craft view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message} (code {})", code.as_i64())]
pub struct RpcError {
    /// Numeric code.
    pub code: ErrorCode,
    /// Short human-readable message. Not intended for programmatic matching.
    pub message: String,
    /// Structured data; for craft errors this is an [`ErrorData`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    /// Creates an error from a raw code without structured data.
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Creates a craft error for `kind` with default code and retryability.
    #[must_use]
    pub fn from_kind(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self::new(kind.default_code(), message).with_error_data(&ErrorData::new(kind))
    }

    /// Attaches (replaces) typed [`ErrorData`].
    #[must_use]
    pub fn with_error_data(mut self, data: &ErrorData) -> Self {
        // Serializing a plain struct of strings/numbers/Values cannot fail.
        self.data = serde_json::to_value(data).ok();
        self
    }

    /// Updates the `details` of the typed data, creating it if absent.
    #[must_use]
    pub fn with_details(self, details: Value) -> Self {
        let data = self
            .error_data()
            .unwrap_or_else(|| ErrorData::new(self.code.kind()))
            .with_details(details);
        self.with_error_data(&data)
    }

    /// Sets the correlation id in the typed data.
    #[must_use]
    pub fn with_correlation_id(self, id: CorrelationId) -> Self {
        let data = self
            .error_data()
            .unwrap_or_else(|| ErrorData::new(self.code.kind()))
            .with_correlation_id(id);
        self.with_error_data(&data)
    }

    /// Overrides the retryable flag in the typed data.
    #[must_use]
    pub fn with_retryable(self, retryable: bool) -> Self {
        let data = self
            .error_data()
            .unwrap_or_else(|| ErrorData::new(self.code.kind()))
            .with_retryable(retryable);
        self.with_error_data(&data)
    }

    /// Parses the `data` member as craft [`ErrorData`], if present and valid.
    #[must_use]
    pub fn error_data(&self) -> Option<ErrorData> {
        self.data
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    /// The taxonomy kind: from typed data when present, else implied by the code.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.error_data()
            .map_or_else(|| self.code.kind(), |d| d.kind)
    }

    /// Whether the identical request may be retried after a backoff.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        self.error_data()
            .map_or_else(|| self.code.kind().default_retryable(), |d| d.retryable)
    }

    /// `-32700` parse error.
    #[must_use]
    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ParseError, message)
            .with_error_data(&ErrorData::new(ErrorKind::ProtocolFailure))
    }

    /// `-32600` invalid request.
    #[must_use]
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
            .with_error_data(&ErrorData::new(ErrorKind::ProtocolFailure))
    }

    /// `-32601` method not found.
    #[must_use]
    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            ErrorCode::MethodNotFound,
            format!("method not found: {method}"),
        )
        .with_error_data(
            &ErrorData::new(ErrorKind::ProtocolFailure)
                .with_details(serde_json::json!({ "method": method })),
        )
    }

    /// `-32602` invalid params.
    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParams, message)
            .with_error_data(&ErrorData::new(ErrorKind::Validation))
    }

    /// `-32603` internal error.
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InternalError, message)
            .with_error_data(&ErrorData::new(ErrorKind::Internal))
    }
}

/// A JSON-RPC request: expects exactly one [`Response`] with the same id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// Always `"2.0"`.
    pub jsonrpc: JsonRpcVersion,
    /// Request id, unique among the sender's in-flight requests.
    pub id: RequestId,
    /// Method name, e.g. `session.create`.
    pub method: String,
    /// Structured parameters (object or array). Absent means "no parameters".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    /// Craft metadata extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RequestMeta>,
}

impl Request {
    /// Creates a request without metadata.
    #[must_use]
    pub fn new(id: impl Into<RequestId>, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            id: id.into(),
            method: method.into(),
            params,
            meta: None,
        }
    }

    /// Attaches metadata (omitted when empty).
    #[must_use]
    pub fn with_meta(mut self, meta: RequestMeta) -> Self {
        self.meta = if meta.is_empty() { None } else { Some(meta) };
        self
    }
}

/// A JSON-RPC notification: no response is sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    /// Always `"2.0"`.
    pub jsonrpc: JsonRpcVersion,
    /// Method name, e.g. `event.notify`.
    pub method: String,
    /// Structured parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    /// Craft metadata extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RequestMeta>,
}

impl Notification {
    /// Creates a notification without metadata.
    #[must_use]
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            method: method.into(),
            params,
            meta: None,
        }
    }
}

/// Success or failure outcome of a [`Response`].
#[derive(Debug, Clone, PartialEq)]
pub enum ResponsePayload {
    /// The `result` member.
    Result(Value),
    /// The `error` member.
    Error(RpcError),
}

/// A JSON-RPC response.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    /// Id of the request being answered; `None` (serialized as `null`) only for
    /// errors where the request id could not be determined (parse errors).
    pub id: Option<RequestId>,
    /// Result or error.
    pub payload: ResponsePayload,
    /// Craft metadata extension.
    pub meta: Option<ResponseMeta>,
}

impl Response {
    /// Success response.
    #[must_use]
    pub fn success(id: impl Into<RequestId>, result: Value) -> Self {
        Self {
            id: Some(id.into()),
            payload: ResponsePayload::Result(result),
            meta: None,
        }
    }

    /// Error response for a known request id.
    #[must_use]
    pub fn failure(id: impl Into<RequestId>, error: RpcError) -> Self {
        Self {
            id: Some(id.into()),
            payload: ResponsePayload::Error(error),
            meta: None,
        }
    }

    /// Error response for a frame whose id could not be determined.
    #[must_use]
    pub fn failure_without_id(error: RpcError) -> Self {
        Self {
            id: None,
            payload: ResponsePayload::Error(error),
            meta: None,
        }
    }

    /// Attaches response metadata.
    #[must_use]
    pub fn with_meta(mut self, meta: ResponseMeta) -> Self {
        self.meta = Some(meta);
        self
    }

    /// Converts into a `Result`.
    ///
    /// # Errors
    ///
    /// Returns the [`RpcError`] if this is an error response.
    pub fn into_result(self) -> Result<Value, RpcError> {
        match self.payload {
            ResponsePayload::Result(v) => Ok(v),
            ResponsePayload::Error(e) => Err(e),
        }
    }

    /// Serializes to a JSON string (infallible for well-formed responses).
    #[must_use]
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| {
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"serialization failure"}}"#
                .to_owned()
        })
    }
}

impl Serialize for Response {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("jsonrpc", &JsonRpcVersion)?;
        map.serialize_entry("id", &self.id)?;
        match &self.payload {
            ResponsePayload::Result(v) => map.serialize_entry("result", v)?,
            ResponsePayload::Error(e) => map.serialize_entry("error", e)?,
        }
        if let Some(meta) = &self.meta {
            map.serialize_entry("meta", meta)?;
        }
        map.end()
    }
}

/// Deserializes a member that must distinguish "absent" from `null`.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct RawResponse {
    #[allow(dead_code)]
    jsonrpc: JsonRpcVersion,
    #[serde(default)]
    id: Option<RequestId>,
    #[serde(default, deserialize_with = "present")]
    result: Option<Value>,
    #[serde(default)]
    error: Option<RpcError>,
    #[serde(default)]
    meta: Option<ResponseMeta>,
}

impl<'de> Deserialize<'de> for Response {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawResponse::deserialize(deserializer)?;
        let payload = match (raw.result, raw.error) {
            (Some(result), None) => {
                if raw.id.is_none() {
                    return Err(D::Error::custom(
                        "success response must carry a non-null id",
                    ));
                }
                ResponsePayload::Result(result)
            }
            (None, Some(error)) => ResponsePayload::Error(error),
            (Some(_), Some(_)) => {
                return Err(D::Error::custom(
                    "response must not contain both `result` and `error`",
                ));
            }
            (None, None) => {
                return Err(D::Error::custom(
                    "response must contain either `result` or `error`",
                ));
            }
        };
        Ok(Self {
            id: raw.id,
            payload,
            meta: raw.meta,
        })
    }
}

/// Any single JSON-RPC frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// Request expecting a response.
    Request(Request),
    /// Fire-and-forget notification.
    Notification(Notification),
    /// Response to an earlier request.
    Response(Response),
}

/// Failure to parse an inbound frame, carrying the response to send back.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{error}")]
pub struct ParseFailure {
    /// The `-32700` / `-32600` error to report.
    pub error: RpcError,
    /// The request id, if it could be recovered from the malformed frame.
    pub id: Option<RequestId>,
}

impl ParseFailure {
    /// Builds the error [`Response`] to send to the peer.
    #[must_use]
    pub fn into_response(self) -> Response {
        Response {
            id: self.id,
            payload: ResponsePayload::Error(self.error),
            meta: None,
        }
    }
}

impl Message {
    /// Parses one frame from text.
    ///
    /// # Errors
    ///
    /// * `-32700` if `input` is not valid JSON;
    /// * `-32600` if it is valid JSON but not a single valid JSON-RPC 2.0
    ///   request, notification or response (arrays/batches are rejected).
    pub fn parse(input: &str) -> Result<Self, ParseFailure> {
        match serde_json::from_str::<Value>(input) {
            Ok(value) => Self::from_value(value),
            Err(e) => Err(ParseFailure {
                error: RpcError::parse_error(format!("invalid JSON: {e}")),
                id: None,
            }),
        }
    }

    /// Parses one frame from bytes.
    ///
    /// # Errors
    ///
    /// See [`Message::parse`]; invalid UTF-8 is a `-32700` parse error.
    pub fn parse_slice(input: &[u8]) -> Result<Self, ParseFailure> {
        match serde_json::from_slice::<Value>(input) {
            Ok(value) => Self::from_value(value),
            Err(e) => Err(ParseFailure {
                error: RpcError::parse_error(format!("invalid JSON: {e}")),
                id: None,
            }),
        }
    }

    /// Classifies and validates an already-parsed JSON value.
    ///
    /// # Errors
    ///
    /// `-32600` when the value is not a valid single JSON-RPC 2.0 frame.
    pub fn from_value(value: Value) -> Result<Self, ParseFailure> {
        let Value::Object(map) = &value else {
            let what = if value.is_array() {
                "batch requests are not supported"
            } else {
                "a JSON-RPC frame must be a JSON object"
            };
            return Err(invalid(what, None));
        };
        let id = recover_id(map);
        // A call carrying an `id` member is a request, even when the id has an
        // unsupported shape (null, fractional, boolean): that is rejected as an
        // invalid request instead of silently turning into a notification the
        // sender expects an answer to.
        let has_id = map.contains_key("id");
        let has_method = map.contains_key("method");
        let has_outcome = map.contains_key("result") || map.contains_key("error");
        match (has_method, has_outcome) {
            (true, true) => Err(invalid(
                "frame must not contain both `method` and `result`/`error`",
                id,
            )),
            (false, false) => Err(invalid(
                "frame must contain `method` or `result`/`error`",
                id,
            )),
            (false, true) => serde_json::from_value::<Response>(value)
                .map(Self::Response)
                .map_err(|e| invalid(&format!("invalid response: {e}"), id)),
            (true, false) => Self::parse_call(value, has_id, id),
        }
    }

    fn parse_call(value: Value, has_id: bool, id: Option<RequestId>) -> Result<Self, ParseFailure> {
        let validate = |method: &str, params: &Option<Value>| -> Result<(), ParseFailure> {
            if method.is_empty() {
                return Err(invalid("`method` must not be empty", id.clone()));
            }
            if let Some(p) = params
                && !(p.is_object() || p.is_array())
            {
                return Err(invalid(
                    "`params` must be an object or an array",
                    id.clone(),
                ));
            }
            Ok(())
        };
        if has_id {
            let request = serde_json::from_value::<Request>(value)
                .map_err(|e| invalid(&format!("invalid request: {e}"), id.clone()))?;
            validate(&request.method, &request.params)?;
            Ok(Self::Request(request))
        } else {
            let notification = serde_json::from_value::<Notification>(value)
                .map_err(|e| invalid(&format!("invalid notification: {e}"), id.clone()))?;
            validate(&notification.method, &notification.params)?;
            Ok(Self::Notification(notification))
        }
    }

    /// Serializes the frame to a compact JSON string.
    #[must_use]
    pub fn to_json_string(&self) -> String {
        match self {
            Self::Request(r) => serde_json::to_string(r),
            Self::Notification(n) => serde_json::to_string(n),
            Self::Response(r) => serde_json::to_string(r),
        }
        .unwrap_or_else(|_| {
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"serialization failure"}}"#
                .to_owned()
        })
    }
}

fn invalid(message: &str, id: Option<RequestId>) -> ParseFailure {
    ParseFailure {
        error: RpcError::invalid_request(message),
        id,
    }
}

fn recover_id(map: &Map<String, Value>) -> Option<RequestId> {
    match map.get("id") {
        Some(Value::Number(n)) => n.as_i64().map(RequestId::Number),
        Some(Value::String(s)) => Some(RequestId::String(s.clone())),
        _ => None,
    }
}

impl From<Request> for Message {
    fn from(value: Request) -> Self {
        Self::Request(value)
    }
}

impl From<Notification> for Message {
    fn from(value: Notification) -> Self {
        Self::Notification(value)
    }
}

impl From<Response> for Message {
    fn from(value: Response) -> Self {
        Self::Response(value)
    }
}
