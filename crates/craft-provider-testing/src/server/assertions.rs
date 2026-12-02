//! Reusable assertions over recorded requests ([`RequestAssertions`]).
//!
//! Every assertion exists twice: `check_*` returns a structured [`AssertionError`] (so a
//! test can assert on the failure itself, and the mock never panics), `assert_*` panics
//! with that message. Failure messages are actionable (request line, what was expected,
//! what was found) and never print secrets or request bodies: credentials are compared
//! without being printed, bodies are described by JSON pointers and kinds of difference
//! only, and every free-text fragment passes through the server's
//! [`Diagnostics`] redactor.

use std::fmt;

use serde_json::Value;

use crate::common::{Diagnostics, MockEngine, RecordedRequest, RequestMatcher, json_subset_diff};

/// A failed request assertion. `Display` is the full, redacted diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssertionError(String);

impl AssertionError {
    /// The diagnostic text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssertionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AssertionError {}

/// Assertions on one recorded request. Obtained from
/// [`MockedProviderServer::request`](super::MockedProviderServer::request).
///
/// The `assert_*` methods **panic** with the diagnostic (they are for tests); the
/// `check_*` methods return it. Both chain: `assert_*` returns `&Self`.
///
/// ```
/// # use craft_provider_testing::server::MockedProviderServer;
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let server = MockedProviderServer::builder().permissive().build().await.unwrap();
/// // (a client talks to the server here)
/// let r = server.request(0);
/// assert!(r.check_method("POST").is_err()); // nothing was recorded: structured failure
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct RequestAssertions {
    request: Option<RecordedRequest>,
    index: usize,
    recorded: usize,
    diag: Diagnostics,
}

type Check = Result<(), AssertionError>;

impl RequestAssertions {
    pub(crate) fn new(
        request: Option<RecordedRequest>,
        index: usize,
        recorded: usize,
        diag: Diagnostics,
    ) -> Self {
        Self {
            request,
            index,
            recorded,
            diag,
        }
    }

    /// The recorded request, if there is one at this index.
    #[must_use]
    pub fn request(&self) -> Option<&RecordedRequest> {
        self.request.as_ref()
    }

    fn req(&self) -> Result<&RecordedRequest, AssertionError> {
        self.request.as_ref().ok_or_else(|| {
            AssertionError(format!(
                "no recorded request at index {} ({} recorded)",
                self.index, self.recorded
            ))
        })
    }

    fn fail(&self, req: &RecordedRequest, what: impl fmt::Display) -> AssertionError {
        AssertionError(format!(
            "request #{} ({} {}) {}",
            req.sequence(),
            req.method(),
            req.path(),
            self.diag.redact(&what.to_string())
        ))
    }

    fn json(&self, req: &RecordedRequest) -> Result<Value, AssertionError> {
        req.json_body().map_err(|e| {
            self.fail(
                req,
                format!(
                    "has a body that is not valid JSON ({} bytes): {e}",
                    req.body().len()
                ),
            )
        })
    }

    fn pass(&self, r: Check) -> &Self {
        if let Err(e) = r {
            panic!("{e}");
        }
        self
    }

    // ----- method, path, query ------------------------------------------------------

    /// The HTTP method equals `expected` (case-insensitive).
    ///
    /// # Errors
    /// [`AssertionError`] naming both methods.
    pub fn check_method(&self, expected: &str) -> Check {
        let r = self.req()?;
        if r.method().eq_ignore_ascii_case(expected) {
            Ok(())
        } else {
            Err(self.fail(r, format!("expected method {expected}, got {}", r.method())))
        }
    }

    /// Panicking form of [`check_method`](Self::check_method).
    pub fn assert_method(&self, expected: &str) -> &Self {
        self.pass(self.check_method(expected))
    }

    /// The path (without query) equals `expected`.
    ///
    /// # Errors
    /// [`AssertionError`] naming both paths.
    pub fn check_path(&self, expected: &str) -> Check {
        let r = self.req()?;
        if r.path() == expected {
            Ok(())
        } else {
            Err(self.fail(r, format!("expected path {expected}, got {}", r.path())))
        }
    }

    /// Panicking form of [`check_path`](Self::check_path).
    pub fn assert_path(&self, expected: &str) -> &Self {
        self.pass(self.check_path(expected))
    }

    /// A query parameter has the (percent-decoded) value.
    ///
    /// # Errors
    /// [`AssertionError`] when the parameter is missing or differs.
    pub fn check_query(&self, name: &str, expected: &str) -> Check {
        let r = self.req()?;
        match r.query_param(name) {
            None => Err(self.fail(r, format!("has no query parameter `{name}`"))),
            Some(v) if v == expected => Ok(()),
            Some(v) => Err(self.fail(
                r,
                format!(
                    "query parameter `{name}`: expected `{}`, got `{}`",
                    self.diag.redact_named(name, expected),
                    self.diag.redact_named(name, v)
                ),
            )),
        }
    }

    /// Panicking form of [`check_query`](Self::check_query).
    pub fn assert_query(&self, name: &str, expected: &str) -> &Self {
        self.pass(self.check_query(name, expected))
    }

    // ----- headers -------------------------------------------------------------------

    /// A header (name is case-insensitive) is present.
    ///
    /// # Errors
    /// [`AssertionError`] when it is missing.
    pub fn check_header_present(&self, name: &str) -> Check {
        let r = self.req()?;
        if r.header(name).is_some() {
            Ok(())
        } else {
            Err(self.fail(r, format!("has no `{name}` header")))
        }
    }

    /// Panicking form of [`check_header_present`](Self::check_header_present).
    pub fn assert_header_present(&self, name: &str) -> &Self {
        self.pass(self.check_header_present(name))
    }

    /// A header equals `expected`. Values of sensitive headers are never printed.
    ///
    /// # Errors
    /// [`AssertionError`] when the header is missing or differs.
    pub fn check_header(&self, name: &str, expected: &str) -> Check {
        let r = self.req()?;
        match r.header(name) {
            None => Err(self.fail(r, format!("has no `{name}` header"))),
            Some(v) if v.expose() == expected => Ok(()),
            Some(v) => Err(self.fail(
                r,
                format!(
                    "header `{name}`: expected `{}`, got `{}`",
                    self.diag.redact_named(name, expected),
                    if v.is_sensitive() {
                        craft_observability::REDACTED.to_owned()
                    } else {
                        self.diag.redact_named(name, v.expose())
                    }
                ),
            )),
        }
    }

    /// Panicking form of [`check_header`](Self::check_header).
    pub fn assert_header(&self, name: &str, expected: &str) -> &Self {
        self.pass(self.check_header(name, expected))
    }

    /// `Authorization: Bearer <key>` carries exactly `key`. Neither value is printed.
    ///
    /// # Errors
    /// [`AssertionError`] saying whether the header is missing, uses another scheme, or
    /// carries a different token.
    pub fn check_bearer_token(&self, key: &str) -> Check {
        let r = self.req()?;
        match r.header("authorization") {
            None => Err(self.fail(r, "has no `authorization` header")),
            Some(v) => match v.expose().strip_prefix("Bearer ") {
                None => Err(self.fail(r, "authorization header does not use the `Bearer` scheme")),
                Some(t) if t == key => Ok(()),
                Some(_) => Err(self.fail(
                    r,
                    "authorization bearer token differs from the expected key ([REDACTED])",
                )),
            },
        }
    }

    /// Panicking form of [`check_bearer_token`](Self::check_bearer_token).
    pub fn assert_bearer_token(&self, key: &str) -> &Self {
        self.pass(self.check_bearer_token(key))
    }

    /// The API-key header `name` (for example `x-api-key`) carries exactly `key`. Neither
    /// value is printed.
    ///
    /// # Errors
    /// [`AssertionError`] when the header is missing or carries a different key.
    pub fn check_api_key(&self, name: &str, key: &str) -> Check {
        let r = self.req()?;
        match r.header(name) {
            None => Err(self.fail(r, format!("has no `{name}` header"))),
            Some(v) if v.expose() == key => Ok(()),
            Some(_) => Err(self.fail(
                r,
                format!("`{name}` differs from the expected key ([REDACTED])"),
            )),
        }
    }

    /// Panicking form of [`check_api_key`](Self::check_api_key).
    pub fn assert_api_key(&self, name: &str, key: &str) -> &Self {
        self.pass(self.check_api_key(name, key))
    }

    /// The `content-type` media type equals `expected` (parameters such as `charset` are
    /// ignored).
    ///
    /// # Errors
    /// [`AssertionError`] naming both media types.
    pub fn check_content_type(&self, expected: &str) -> Check {
        let r = self.req()?;
        let media = r.content_type().map(|c| {
            c.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
        match media {
            Some(m) if m == expected.to_ascii_lowercase() => Ok(()),
            Some(m) => Err(self.fail(r, format!("expected content-type {expected}, got {m}"))),
            None => Err(self.fail(r, format!("expected content-type {expected}, got none"))),
        }
    }

    /// Panicking form of [`check_content_type`](Self::check_content_type).
    pub fn assert_content_type(&self, expected: &str) -> &Self {
        self.pass(self.check_content_type(expected))
    }

    // ----- body ----------------------------------------------------------------------

    /// The JSON body contains `expected` as a subset (objects: expected keys match
    /// recursively; arrays: expected elements appear in order as a subsequence; scalars:
    /// equal). The failure names JSON pointers and kinds of difference, never values.
    ///
    /// # Errors
    /// [`AssertionError`] when the body is not JSON or the subset does not hold.
    pub fn check_json_contains(&self, expected: &Value) -> Check {
        let r = self.req()?;
        let actual = self.json(r)?;
        match json_subset_diff(expected, &actual, "") {
            None => Ok(()),
            Some(diff) => Err(self.fail(
                r,
                format!("body does not contain the expected JSON: {diff}"),
            )),
        }
    }

    /// Panicking form of [`check_json_contains`](Self::check_json_contains).
    pub fn assert_json_contains(&self, expected: &Value) -> &Self {
        self.pass(self.check_json_contains(expected))
    }

    /// The value at the JSON pointer equals `expected`.
    ///
    /// # Errors
    /// [`AssertionError`] when the body is not JSON, the pointer is absent, or the values
    /// differ. Only numbers and booleans are echoed.
    pub fn check_json_pointer(&self, pointer: &str, expected: &Value) -> Check {
        let r = self.req()?;
        let body = self.json(r)?;
        match body.pointer(pointer) {
            None => Err(self.fail(r, format!("body has nothing at {pointer}"))),
            Some(v) if v == expected => Ok(()),
            Some(v) => Err(self.fail(
                r,
                format!(
                    "body at {pointer} differs from the expected value (expected {}, found {})",
                    describe_value(expected),
                    describe_value(v)
                ),
            )),
        }
    }

    /// Panicking form of [`check_json_pointer`](Self::check_json_pointer).
    pub fn assert_json_pointer(&self, pointer: &str, expected: &Value) -> &Self {
        self.pass(self.check_json_pointer(pointer, expected))
    }

    /// The selected model (`/model`) equals `expected`.
    ///
    /// # Errors
    /// [`AssertionError`] naming both models.
    pub fn check_model(&self, expected: &str) -> Check {
        let r = self.req()?;
        let body = self.json(r)?;
        match body.get("model").and_then(Value::as_str) {
            Some(m) if m == expected => Ok(()),
            Some(m) => Err(self.fail(r, format!("expected model `{expected}`, got `{m}`"))),
            None => Err(self.fail(r, "body has no string `model`")),
        }
    }

    /// Panicking form of [`check_model`](Self::check_model).
    pub fn assert_model(&self, expected: &str) -> &Self {
        self.pass(self.check_model(expected))
    }

    /// Some message with `role` contains `text`. Works for both providers: string or
    /// block `content`, the top-level Anthropic `system`, and tool results (OpenAI
    /// `role: "tool"`, Anthropic `tool_result` blocks, which `role: "tool"` also matches).
    /// The failure lists roles and counts, not message content.
    ///
    /// # Errors
    /// [`AssertionError`] when no message with that role contains the text.
    pub fn check_messages_contain(&self, role: &str, text: &str) -> Check {
        let r = self.req()?;
        let body = self.json(r)?;
        let messages = body.get("messages").and_then(Value::as_array);
        let mut roles: Vec<String> = Vec::new();
        let mut found = false;
        if let Some(ms) = messages {
            for m in ms {
                let mrole = m.get("role").and_then(Value::as_str).unwrap_or("?");
                roles.push(mrole.to_owned());
                let content = m.get("content").unwrap_or(&Value::Null);
                if mrole == role && collect_text(content).contains(text) {
                    found = true;
                }
                if role == "tool" && mrole == "user" && tool_result_text(content).contains(text) {
                    found = true;
                }
            }
        }
        if role == "system"
            && let Some(sys) = body.get("system")
            && collect_text(sys).contains(text)
        {
            found = true;
        }
        if found {
            Ok(())
        } else {
            Err(self.fail(
                r,
                format!(
                    "no `{role}` message contains the expected text `{}` ({} message(s) with roles {roles:?}; \
                     the system prompt is {})",
                    self.diag.redact(text),
                    roles.len(),
                    if body.get("system").is_some() { "present" } else { "absent" },
                ),
            ))
        }
    }

    /// Panicking form of [`check_messages_contain`](Self::check_messages_contain).
    pub fn assert_messages_contain(&self, role: &str, text: &str) -> &Self {
        self.pass(self.check_messages_contain(role, text))
    }

    /// The request declares tools with all of these names (OpenAI
    /// `tools[].function.name`, Anthropic `tools[].name`).
    ///
    /// # Errors
    /// [`AssertionError`] naming the missing tools and the declared ones.
    pub fn check_tools(&self, names: &[&str]) -> Check {
        let r = self.req()?;
        let body = self.json(r)?;
        let declared: Vec<String> = body
            .get("tools")
            .and_then(Value::as_array)
            .map(|ts| {
                ts.iter()
                    .filter_map(|t| {
                        t.pointer("/function/name")
                            .or_else(|| t.get("name"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let missing: Vec<&&str> = names
            .iter()
            .filter(|n| !declared.iter().any(|d| d == **n))
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(self.fail(
                r,
                format!("tool definitions {missing:?} are missing (declared: {declared:?})"),
            ))
        }
    }

    /// Panicking form of [`check_tools`](Self::check_tools).
    pub fn assert_tools(&self, names: &[&str]) -> &Self {
        self.pass(self.check_tools(names))
    }

    /// A generation parameter equals `expected`: `name` is a top-level body key
    /// (`temperature`, `max_tokens`, `max_completion_tokens`, `top_p`, `stop`, ...) or a
    /// JSON pointer starting with `/`.
    ///
    /// # Errors
    /// [`AssertionError`] when the parameter is absent or differs (numbers and booleans
    /// are echoed).
    pub fn check_param(&self, name: &str, expected: &Value) -> Check {
        let pointer = if name.starts_with('/') {
            name.to_owned()
        } else {
            format!("/{name}")
        };
        self.check_json_pointer(&pointer, expected)
    }

    /// Panicking form of [`check_param`](Self::check_param).
    pub fn assert_param(&self, name: &str, expected: &Value) -> &Self {
        self.pass(self.check_param(name, expected))
    }

    /// The request asks for a streamed answer (`"stream": true`) or not.
    ///
    /// # Errors
    /// [`AssertionError`] when the flag differs.
    pub fn check_streaming(&self, expected: bool) -> Check {
        let r = self.req()?;
        let body = self.json(r)?;
        let actual = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
        if actual == expected {
            Ok(())
        } else {
            Err(self.fail(r, format!("expected streaming={expected}, got {actual}")))
        }
    }

    /// Panicking form of [`check_streaming`](Self::check_streaming).
    pub fn assert_streaming(&self, expected: bool) -> &Self {
        self.pass(self.check_streaming(expected))
    }

    /// The request satisfies `matcher` (any [`RequestMatcher`] criterion).
    ///
    /// # Errors
    /// [`AssertionError`] listing every failed criterion (no values).
    pub fn check_matches(&self, matcher: &RequestMatcher) -> Check {
        let r = self.req()?;
        match matcher.explain(r) {
            crate::common::MatchOutcome::Match => Ok(()),
            crate::common::MatchOutcome::Mismatch { reasons } => {
                let reasons = self.diag.redact_reasons(reasons);
                Err(self.fail(
                    r,
                    format!("does not match: {}", self.diag.render_reasons(&reasons)),
                ))
            }
        }
    }

    /// Panicking form of [`check_matches`](Self::check_matches).
    pub fn assert_matches(&self, matcher: &RequestMatcher) -> &Self {
        self.pass(self.check_matches(matcher))
    }
}

/// A short description that is safe to print: numbers and booleans verbatim, everything
/// else by type.
fn describe_value(v: &Value) -> String {
    match v {
        Value::Number(_) | Value::Bool(_) | Value::Null => v.to_string(),
        Value::String(s) => format!("a string of {} chars", s.chars().count()),
        Value::Array(a) => format!("an array of {} element(s)", a.len()),
        Value::Object(o) => format!("an object with {} key(s)", o.len()),
    }
}

/// All user-visible text in a message `content` value (string, or blocks with `text` /
/// `content` / `thinking`).
fn collect_text(v: &Value) -> String {
    let mut out = String::new();
    fn walk(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => {
                out.push_str(s);
                out.push('\n');
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => {
                for key in ["text", "content", "thinking"] {
                    if let Some(x) = o.get(key) {
                        walk(x, out);
                    }
                }
            }
            _ => {}
        }
    }
    walk(v, &mut out);
    out
}

/// The text of `tool_result` blocks in an Anthropic user message.
fn tool_result_text(content: &Value) -> String {
    let Some(blocks) = content.as_array() else {
        return String::new();
    };
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        .map(|b| collect_text(b.get("content").unwrap_or(&Value::Null)))
        .collect()
}

/// Greedy subsequence match of `matchers` against the recorded requests.
pub(crate) fn check_in_order(
    engine: &MockEngine,
    matchers: &[RequestMatcher],
) -> Result<(), AssertionError> {
    let requests = engine.received_requests();
    let mut next = 0usize;
    for (i, m) in matchers.iter().enumerate() {
        match requests
            .iter()
            .enumerate()
            .skip(next)
            .find(|(_, r)| m.matches(r))
        {
            Some((pos, _)) => next = pos + 1,
            None => {
                let anywhere = requests.iter().any(|r| m.matches(r));
                return Err(AssertionError(format!(
                    "request ordering violated: expectation #{i} (`{}`) {} ({} request(s) recorded)",
                    engine.diagnostics().redact(&m.describe()),
                    if anywhere {
                        format!("only matches requests that arrived before request index {next}")
                    } else {
                        "matches no recorded request".to_owned()
                    },
                    requests.len()
                )));
            }
        }
    }
    Ok(())
}
