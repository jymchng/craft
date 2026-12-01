//! Composable request matching.
//!
//! A [`RequestMatcher`] is a conjunction ("and") of criteria; an empty matcher matches
//! every request. Every matcher can explain itself: [`RequestMatcher::explain`] returns
//! a [`MatchOutcome`] listing every criterion that failed, without short-circuiting.
//!
//! # JSON semantics
//!
//! * [`json_body`](RequestMatcher::json_body): structural equality of `serde_json`
//!   values. Object key order is irrelevant; array order matters; `1` and `1.0` are
//!   different numbers (as in `serde_json`).
//! * [`json_body_contains`](RequestMatcher::json_body_contains): **subset** semantics.
//!   - Objects: every key of the expected object must exist in the actual object with a
//!     matching (recursively subset) value. Extra actual keys are ignored.
//!   - Arrays: the expected elements must appear in the actual array **in order** as a
//!     (not necessarily contiguous) subsequence, each element matched with subset
//!     semantics. Extra actual elements are ignored. `[]` matches any array.
//!   - Scalars and `null`: must be equal. An expected `null` requires the key to exist.
//! * [`json_pointer`](RequestMatcher::json_pointer): the value at an RFC 6901 pointer
//!   must equal the expected value exactly.
//!
//! # Redaction
//!
//! Mismatch reasons describe *what* differed, not request bodies: JSON mismatches
//! name the pointer and the kind of difference, never the actual value. Header and
//! query values of sensitive names are shown as `[REDACTED]`; see
//! [`is_sensitive_name`].

use std::cell::OnceCell;
use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use serde_json::Value;
use url::Url;

use super::diagnostics::{is_sensitive_name, redacted_url, truncate_chars};
use super::request::RecordedRequest;

type Predicate = Arc<dyn Fn(&RecordedRequest) -> bool + Send + Sync>;

/// How a path is compared.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PathMatch {
    Exact(String),
    Prefix(String),
    Glob(String),
}

/// How a query parameter or header value is compared.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ValueMatch {
    Exact(String),
    Present,
    Absent,
    Contains(String),
}

#[derive(Clone)]
enum Criterion {
    Method(String),
    Url(String),
    Path(PathMatch),
    Query(String, ValueMatch),
    Header(String, ValueMatch),
    JsonBody(Value),
    JsonBodyContains(Value),
    JsonPointer(String, Value),
    JsonPointerPresent(String),
    Body(Bytes),
    BodyContains(Bytes),
    BodyEmpty,
    Sequence(u64),
    Custom(String, Predicate),
}

/// One failed criterion of a [`MatchOutcome::Mismatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MismatchReason {
    /// The criterion, for example ``method == "POST"`` or ``header `x-api-key` present``.
    pub criterion: String,
    /// What was observed instead; already free of body content and sensitive values.
    pub detail: String,
}

impl fmt::Display for MismatchReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.criterion, self.detail)
    }
}

/// The result of explaining a match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchOutcome {
    /// Every criterion held.
    Match,
    /// At least one criterion failed.
    Mismatch {
        /// Every failed criterion, in the order the criteria were added.
        reasons: Vec<MismatchReason>,
    },
}

impl MatchOutcome {
    /// Whether the request matched.
    #[must_use]
    pub fn is_match(&self) -> bool {
        matches!(self, Self::Match)
    }

    /// The failed criteria (empty for a match).
    #[must_use]
    pub fn reasons(&self) -> &[MismatchReason] {
        match self {
            Self::Match => &[],
            Self::Mismatch { reasons } => reasons,
        }
    }
}

/// A conjunction of request criteria.
///
/// Builder methods consume and return `self` so matchers compose fluently; all criteria
/// must hold ("and"). Use [`and`](Self::and) to combine two matchers.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::{IncomingRequest, RequestMatcher};
/// use serde_json::json;
///
/// let matcher = RequestMatcher::new()
///     .method("POST")
///     .path("/v1/chat/completions")
///     .header("content-type", "application/json")
///     .json_body_contains(json!({"model": "mock-model"}));
///
/// let req = IncomingRequest::parse("POST", "https://api.example.test/v1/chat/completions")
///     .unwrap()
///     .with_json_body(&json!({"model": "mock-model", "stream": true}))
///     .record(0, std::time::Duration::ZERO);
/// assert!(matcher.matches(&req));
///
/// let other = IncomingRequest::parse("GET", "https://api.example.test/v1/models")
///     .unwrap()
///     .record(1, std::time::Duration::ZERO);
/// assert!(!matcher.explain(&other).is_match());
/// ```
#[derive(Clone, Default)]
pub struct RequestMatcher {
    criteria: Vec<Criterion>,
}

impl fmt::Debug for RequestMatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RequestMatcher({})", self.describe())
    }
}

impl RequestMatcher {
    /// A matcher with no criteria: matches every request.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Alias of [`new`](Self::new) that reads better at call sites.
    #[must_use]
    pub fn any() -> Self {
        Self::new()
    }

    fn with(mut self, c: Criterion) -> Self {
        self.criteria.push(c);
        self
    }

    /// HTTP method, case-insensitive (`"post"` matches `POST`).
    #[must_use]
    pub fn method(self, method: impl AsRef<str>) -> Self {
        self.with(Criterion::Method(method.as_ref().to_ascii_uppercase()))
    }

    /// The complete URL, including query string, must equal `url`. Both sides are
    /// normalised by URL parsing (for example a bare host gains a `/` path).
    #[must_use]
    pub fn url(self, url: impl Into<String>) -> Self {
        self.with(Criterion::Url(url.into()))
    }

    /// The URL path must equal `path` exactly (percent-encoded form, no query).
    #[must_use]
    pub fn path(self, path: impl Into<String>) -> Self {
        self.with(Criterion::Path(PathMatch::Exact(path.into())))
    }

    /// The URL path must start with `prefix`.
    #[must_use]
    pub fn path_prefix(self, prefix: impl Into<String>) -> Self {
        self.with(Criterion::Path(PathMatch::Prefix(prefix.into())))
    }

    /// The URL path must match a glob: `*` matches any run of characters except `/`,
    /// `**` matches any run including `/`, `?` matches one character except `/`.
    /// Everything else is literal.
    #[must_use]
    pub fn path_glob(self, pattern: impl Into<String>) -> Self {
        self.with(Criterion::Path(PathMatch::Glob(pattern.into())))
    }

    /// Query parameter `name` must have the value `value` (any of its values when the
    /// name is repeated).
    #[must_use]
    pub fn query(self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.with(Criterion::Query(
            name.into(),
            ValueMatch::Exact(value.into()),
        ))
    }

    /// Query parameter `name` must be present (with any value).
    #[must_use]
    pub fn query_present(self, name: impl Into<String>) -> Self {
        self.with(Criterion::Query(name.into(), ValueMatch::Present))
    }

    /// Query parameter `name` must not be present.
    #[must_use]
    pub fn query_absent(self, name: impl Into<String>) -> Self {
        self.with(Criterion::Query(name.into(), ValueMatch::Absent))
    }

    /// Header `name` (case-insensitive) must have exactly `value` (any of its values
    /// when repeated). The value comparison is case-sensitive.
    #[must_use]
    pub fn header(self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.with(Criterion::Header(
            name.into().to_ascii_lowercase(),
            ValueMatch::Exact(value.into()),
        ))
    }

    /// Header `name` must be present.
    #[must_use]
    pub fn header_present(self, name: impl Into<String>) -> Self {
        self.with(Criterion::Header(
            name.into().to_ascii_lowercase(),
            ValueMatch::Present,
        ))
    }

    /// Header `name` must be absent.
    #[must_use]
    pub fn header_absent(self, name: impl Into<String>) -> Self {
        self.with(Criterion::Header(
            name.into().to_ascii_lowercase(),
            ValueMatch::Absent,
        ))
    }

    /// Header `name` must have a value containing `needle`.
    #[must_use]
    pub fn header_contains(self, name: impl Into<String>, needle: impl Into<String>) -> Self {
        self.with(Criterion::Header(
            name.into().to_ascii_lowercase(),
            ValueMatch::Contains(needle.into()),
        ))
    }

    /// The body must be JSON equal to `expected` (see the [module docs](self)).
    #[must_use]
    pub fn json_body(self, expected: Value) -> Self {
        self.with(Criterion::JsonBody(expected))
    }

    /// The body must be JSON that *contains* `expected` with subset semantics (see the
    /// [module docs](self)).
    #[must_use]
    pub fn json_body_contains(self, expected: Value) -> Self {
        self.with(Criterion::JsonBodyContains(expected))
    }

    /// The body must be JSON and the value at the RFC 6901 `pointer` must equal
    /// `expected`. A missing pointer target is a mismatch.
    #[must_use]
    pub fn json_pointer(self, pointer: impl Into<String>, expected: Value) -> Self {
        self.with(Criterion::JsonPointer(pointer.into(), expected))
    }

    /// The body must be JSON with a value (possibly `null`) at the RFC 6901 `pointer`.
    #[must_use]
    pub fn json_pointer_present(self, pointer: impl Into<String>) -> Self {
        self.with(Criterion::JsonPointerPresent(pointer.into()))
    }

    /// The raw body must equal `body` byte for byte.
    #[must_use]
    pub fn body(self, body: impl Into<Bytes>) -> Self {
        self.with(Criterion::Body(body.into()))
    }

    /// The raw body must contain the byte sequence `needle`.
    #[must_use]
    pub fn body_contains(self, needle: impl Into<Bytes>) -> Self {
        self.with(Criterion::BodyContains(needle.into()))
    }

    /// The body must be empty.
    #[must_use]
    pub fn body_empty(self) -> Self {
        self.with(Criterion::BodyEmpty)
    }

    /// The request's [sequence number](RecordedRequest::sequence) must equal `n`
    /// (zero-based; counts every request the mock ever received).
    #[must_use]
    pub fn request_sequence(self, n: u64) -> Self {
        self.with(Criterion::Sequence(n))
    }

    /// A custom predicate. `label` appears in diagnostics.
    ///
    /// The predicate runs inside the mock's short critical section: keep it cheap and do
    /// not call back into the same mock.
    #[must_use]
    pub fn predicate(
        self,
        label: impl Into<String>,
        f: impl Fn(&RecordedRequest) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.with(Criterion::Custom(label.into(), Arc::new(f)))
    }

    /// Conjunction with another matcher: all criteria of both must hold.
    #[must_use]
    pub fn and(mut self, other: RequestMatcher) -> Self {
        self.criteria.extend(other.criteria);
        self
    }

    /// Whether the matcher has no criteria.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.criteria.is_empty()
    }

    /// Number of criteria.
    #[must_use]
    pub fn len(&self) -> usize {
        self.criteria.len()
    }

    /// A one-line description such as `method == "POST" && path == "/v1/x"`; `any request`
    /// for an empty matcher. Expected values of sensitive headers are redacted.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.criteria.is_empty() {
            return "any request".to_owned();
        }
        self.criteria
            .iter()
            .map(Criterion::describe)
            .collect::<Vec<_>>()
            .join(" && ")
    }

    /// Whether `req` satisfies every criterion.
    #[must_use]
    pub fn matches(&self, req: &RecordedRequest) -> bool {
        let ctx = EvalCtx::new(req);
        self.criteria.iter().all(|c| c.check(&ctx).is_ok())
    }

    /// Evaluates every criterion (no short-circuit) and reports each failure.
    #[must_use]
    pub fn explain(&self, req: &RecordedRequest) -> MatchOutcome {
        let ctx = EvalCtx::new(req);
        let reasons: Vec<MismatchReason> = self
            .criteria
            .iter()
            .filter_map(|c| {
                c.check(&ctx).err().map(|detail| MismatchReason {
                    criterion: c.describe(),
                    detail,
                })
            })
            .collect();
        if reasons.is_empty() {
            MatchOutcome::Match
        } else {
            MatchOutcome::Mismatch { reasons }
        }
    }
}

/// Lazily parsed request body, shared across criteria of one evaluation.
struct EvalCtx<'a> {
    req: &'a RecordedRequest,
    json: OnceCell<Option<Value>>,
}

impl<'a> EvalCtx<'a> {
    fn new(req: &'a RecordedRequest) -> Self {
        Self {
            req,
            json: OnceCell::new(),
        }
    }

    fn json(&self) -> Option<&Value> {
        self.json.get_or_init(|| self.req.json_body().ok()).as_ref()
    }
}

impl Criterion {
    fn describe(&self) -> String {
        match self {
            Self::Method(m) => format!("method == {m:?}"),
            Self::Url(u) => format!("url == {:?}", describe_url(u)),
            Self::Path(PathMatch::Exact(p)) => format!("path == {p:?}"),
            Self::Path(PathMatch::Prefix(p)) => format!("path starts with {p:?}"),
            Self::Path(PathMatch::Glob(p)) => format!("path matches glob {p:?}"),
            Self::Query(n, v) => format!("query `{n}` {}", describe_value(n, v)),
            Self::Header(n, v) => format!("header `{n}` {}", describe_value(n, v)),
            Self::JsonBody(_) => "json body equals expected".to_owned(),
            Self::JsonBodyContains(_) => "json body contains expected".to_owned(),
            Self::JsonPointer(p, _) => format!("json pointer `{p}` equals expected"),
            Self::JsonPointerPresent(p) => format!("json pointer `{p}` present"),
            Self::Body(b) => format!("body == {} bytes", b.len()),
            Self::BodyContains(b) => format!("body contains {} bytes", b.len()),
            Self::BodyEmpty => "body is empty".to_owned(),
            Self::Sequence(n) => format!("request sequence == {n}"),
            Self::Custom(label, _) => format!("predicate `{label}`"),
        }
    }

    /// `Ok(())` when satisfied, else a detail string safe for diagnostics.
    fn check(&self, ctx: &EvalCtx<'_>) -> Result<(), String> {
        let req = ctx.req;
        match self {
            Self::Method(m) => {
                if req.method().eq_ignore_ascii_case(m) {
                    Ok(())
                } else {
                    Err(format!("got {}", req.method()))
                }
            }
            Self::Url(expected) => {
                let same = match Url::parse(expected) {
                    Ok(u) => &u == req.url(),
                    Err(_) => expected == req.url().as_str(),
                };
                if same {
                    Ok(())
                } else {
                    Err(format!("got {}", req.redacted_url()))
                }
            }
            Self::Path(p) => {
                let ok = match p {
                    PathMatch::Exact(e) => req.path() == e,
                    PathMatch::Prefix(e) => req.path().starts_with(e.as_str()),
                    PathMatch::Glob(g) => glob_match(g, req.path()),
                };
                if ok {
                    Ok(())
                } else {
                    Err(format!("got {:?}", req.path()))
                }
            }
            Self::Query(name, vm) => {
                let values: Vec<&str> = req.query_values(name).collect();
                check_values(name, vm, &values)
            }
            Self::Header(name, vm) => {
                let values: Vec<&str> = req.header_values(name).collect();
                check_values(name, vm, &values)
            }
            Self::JsonBody(expected) => match ctx.json() {
                None => Err("body is not valid JSON".to_owned()),
                Some(actual) => match json_equal_diff(expected, actual, "") {
                    None => Ok(()),
                    Some(d) => Err(d),
                },
            },
            Self::JsonBodyContains(expected) => match ctx.json() {
                None => Err("body is not valid JSON".to_owned()),
                Some(actual) => match json_subset_diff(expected, actual, "") {
                    None => Ok(()),
                    Some(d) => Err(d),
                },
            },
            Self::JsonPointer(ptr, expected) => match ctx.json() {
                None => Err("body is not valid JSON".to_owned()),
                Some(actual) => match actual.pointer(ptr) {
                    None => Err(format!("pointer `{ptr}` does not resolve")),
                    Some(v) if v == expected => Ok(()),
                    Some(v) => Err(format!(
                        "value at `{ptr}` differs (expected {}, got {})",
                        json_type(expected),
                        json_type(v)
                    )),
                },
            },
            Self::JsonPointerPresent(ptr) => match ctx.json() {
                None => Err("body is not valid JSON".to_owned()),
                Some(actual) => {
                    if actual.pointer(ptr).is_some() {
                        Ok(())
                    } else {
                        Err(format!("pointer `{ptr}` does not resolve"))
                    }
                }
            },
            Self::Body(expected) => {
                if req.body() == expected {
                    Ok(())
                } else {
                    Err(format!("got {} bytes", req.body().len()))
                }
            }
            Self::BodyContains(needle) => {
                if contains_subslice(req.body(), needle) {
                    Ok(())
                } else {
                    Err(format!("not found in {} body bytes", req.body().len()))
                }
            }
            Self::BodyEmpty => {
                if req.body().is_empty() {
                    Ok(())
                } else {
                    Err(format!("got {} bytes", req.body().len()))
                }
            }
            Self::Sequence(n) => {
                if req.sequence() == *n {
                    Ok(())
                } else {
                    Err(format!("got {}", req.sequence()))
                }
            }
            Self::Custom(_, f) => {
                if f(req) {
                    Ok(())
                } else {
                    Err("predicate returned false".to_owned())
                }
            }
        }
    }
}

fn describe_url(expected: &str) -> String {
    Url::parse(expected).map_or_else(|_| truncate_chars(expected, 120), |u| redacted_url(&u))
}

fn describe_value(name: &str, vm: &ValueMatch) -> String {
    match vm {
        ValueMatch::Exact(v) => {
            if is_sensitive_name(name) {
                "== [REDACTED]".to_owned()
            } else {
                format!("== {:?}", truncate_chars(v, 80))
            }
        }
        ValueMatch::Present => "present".to_owned(),
        ValueMatch::Absent => "absent".to_owned(),
        ValueMatch::Contains(v) => {
            if is_sensitive_name(name) {
                "contains [REDACTED]".to_owned()
            } else {
                format!("contains {:?}", truncate_chars(v, 80))
            }
        }
    }
}

fn check_values(name: &str, vm: &ValueMatch, values: &[&str]) -> Result<(), String> {
    let shown = |v: &str| {
        if is_sensitive_name(name) {
            craft_observability::REDACTED.to_owned()
        } else {
            format!("{:?}", truncate_chars(v, 80))
        }
    };
    let observed = || {
        if values.is_empty() {
            "absent".to_owned()
        } else {
            format!(
                "got [{}]",
                values
                    .iter()
                    .map(|v| shown(v))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    };
    match vm {
        ValueMatch::Present => {
            if values.is_empty() {
                Err("absent".to_owned())
            } else {
                Ok(())
            }
        }
        ValueMatch::Absent => {
            if values.is_empty() {
                Ok(())
            } else {
                Err(format!("present with {} value(s)", values.len()))
            }
        }
        ValueMatch::Exact(expected) => {
            if values.iter().any(|v| v == expected) {
                Ok(())
            } else {
                Err(observed())
            }
        }
        ValueMatch::Contains(needle) => {
            if values.iter().any(|v| v.contains(needle.as_str())) {
                Ok(())
            } else {
                Err(observed())
            }
        }
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle)
}

/// Glob matching used by [`RequestMatcher::path_glob`]. `*` = run of non-`/`
/// characters, `**` = any run, `?` = one non-`/` character.
///
/// Public so that other mock layers share one definition.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::glob_match;
/// assert!(glob_match("/v1/*/completions", "/v1/chat/completions"));
/// assert!(!glob_match("/v1/*", "/v1/a/b"));
/// assert!(glob_match("/v1/**", "/v1/a/b"));
/// assert!(glob_match("/v?/x", "/v1/x"));
/// ```
#[must_use]
pub fn glob_match(pattern: &str, text: &str) -> bool {
    #[derive(Clone, Copy)]
    enum Tok {
        Lit(char),
        One,
        Star,
        DoubleStar,
    }
    let mut toks = Vec::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => {
                if chars.peek() == Some(&'*') {
                    while chars.peek() == Some(&'*') {
                        chars.next();
                    }
                    toks.push(Tok::DoubleStar);
                } else {
                    toks.push(Tok::Star);
                }
            }
            '?' => toks.push(Tok::One),
            c => toks.push(Tok::Lit(c)),
        }
    }
    let text: Vec<char> = text.chars().collect();
    // dp[j]: pattern prefix i matches text prefix j.
    let mut dp = vec![false; text.len() + 1];
    dp[0] = true;
    for tok in &toks {
        let mut next = vec![false; text.len() + 1];
        match tok {
            Tok::Lit(c) => {
                for j in 0..text.len() {
                    next[j + 1] = dp[j] && text[j] == *c;
                }
            }
            Tok::One => {
                for j in 0..text.len() {
                    next[j + 1] = dp[j] && text[j] != '/';
                }
            }
            Tok::Star => {
                for j in 0..=text.len() {
                    next[j] = dp[j] || (j > 0 && next[j - 1] && text[j - 1] != '/');
                }
            }
            Tok::DoubleStar => {
                for j in 0..=text.len() {
                    next[j] = dp[j] || (j > 0 && next[j - 1]);
                }
            }
        }
        dp = next;
    }
    dp[text.len()]
}

fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn escape_pointer_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn at(ptr: &str) -> String {
    if ptr.is_empty() {
        "at root".to_owned()
    } else {
        format!("at `{ptr}`")
    }
}

/// Subset comparison; returns a description of the first difference, or `None` when
/// `actual` contains `expected`. Never includes values, only pointers and types.
///
/// Semantics are documented in the [module docs](self).
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::json_subset_diff;
/// use serde_json::json;
///
/// let actual = json!({"model": "m", "messages": [{"role": "system"}, {"role": "user", "content": "hi"}]});
/// assert!(json_subset_diff(&json!({"messages": [{"role": "user"}]}), &actual, "").is_none());
/// assert!(json_subset_diff(&json!({"messages": [{"role": "tool"}]}), &actual, "").is_some());
/// ```
#[must_use]
pub fn json_subset_diff(expected: &Value, actual: &Value, ptr: &str) -> Option<String> {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for (k, ev) in e {
                let child = format!("{ptr}/{}", escape_pointer_token(k));
                match a.get(k) {
                    None => return Some(format!("missing key {}", at(&child))),
                    Some(av) => {
                        if let Some(d) = json_subset_diff(ev, av, &child) {
                            return Some(d);
                        }
                    }
                }
            }
            None
        }
        (Value::Array(e), Value::Array(a)) => {
            let mut j = 0usize;
            for (i, ev) in e.iter().enumerate() {
                let mut found = false;
                while j < a.len() {
                    let ok = json_subset_diff(ev, &a[j], "").is_none();
                    j += 1;
                    if ok {
                        found = true;
                        break;
                    }
                }
                if !found {
                    return Some(format!(
                        "expected array element {i} not found in order among {} actual element(s) {}",
                        a.len(),
                        at(ptr)
                    ));
                }
            }
            None
        }
        (e, a) if json_type(e) == json_type(a) => {
            if e == a {
                None
            } else {
                Some(format!("value differs {}", at(ptr)))
            }
        }
        (e, a) => Some(format!(
            "type differs {} (expected {}, got {})",
            at(ptr),
            json_type(e),
            json_type(a)
        )),
    }
}

/// Strict structural equality with a description of the first difference.
fn json_equal_diff(expected: &Value, actual: &Value, ptr: &str) -> Option<String> {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for (k, ev) in e {
                let child = format!("{ptr}/{}", escape_pointer_token(k));
                match a.get(k) {
                    None => return Some(format!("missing key {}", at(&child))),
                    Some(av) => {
                        if let Some(d) = json_equal_diff(ev, av, &child) {
                            return Some(d);
                        }
                    }
                }
            }
            for k in a.keys() {
                if !e.contains_key(k) {
                    let child = format!("{ptr}/{}", escape_pointer_token(k));
                    return Some(format!("unexpected key {}", at(&child)));
                }
            }
            None
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                return Some(format!(
                    "array length differs {} (expected {}, got {})",
                    at(ptr),
                    e.len(),
                    a.len()
                ));
            }
            for (i, (ev, av)) in e.iter().zip(a).enumerate() {
                if let Some(d) = json_equal_diff(ev, av, &format!("{ptr}/{i}")) {
                    return Some(d);
                }
            }
            None
        }
        (e, a) if json_type(e) == json_type(a) => {
            if e == a {
                None
            } else {
                Some(format!("value differs {}", at(ptr)))
            }
        }
        (e, a) => Some(format!(
            "type differs {} (expected {}, got {})",
            at(ptr),
            json_type(e),
            json_type(a)
        )),
    }
}
