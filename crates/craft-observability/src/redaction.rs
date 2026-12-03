//! Secret redaction for strings, JSON values and log output (PRD 21.4).
//!
//! The [`Redactor`] combines four mechanisms:
//!
//! 1. **Format rules**: well-known credential shapes (provider API keys, GitHub,
//!    Slack, AWS, JWTs, PEM private keys, `Authorization` headers, URL
//!    passwords).
//! 2. **Key-name rules**: `KEY=value`, `key: value` and JSON `"key": "value"`
//!    pairs whose key names a secret (`password`, `api_key`, `*_TOKEN`, ...).
//!    Token *counts* (`max_tokens`, `input_tokens`) and credential
//!    *references* (`api_key_env`) are deliberately not redacted.
//! 3. **Literal registration**: exact secret values loaded at runtime
//!    ([`Redactor::register_secret`]), regardless of context.
//! 4. **Extra patterns** from configuration.
//!
//! Redaction is best-effort defence in depth. The primary control is never
//! putting secrets into logs or events in the first place (see [`crate::Secret`]).

use std::borrow::Cow;
use std::sync::{PoisonError, RwLock};

use regex::{Captures, Regex, RegexBuilder};
use serde_json::Value;

/// Replacement marker for redacted content.
pub const REDACTED: &str = "[REDACTED]";

/// Registered literal secrets shorter than this are ignored: replacing very
/// short strings would corrupt unrelated text.
pub const MIN_LITERAL_SECRET_LEN: usize = 6;

/// Maximum compiled size of a user-supplied pattern.
const EXTRA_PATTERN_SIZE_LIMIT: usize = 256 * 1024;

/// Error building a [`Redactor`].
#[derive(Debug, thiserror::Error)]
pub enum RedactionError {
    /// A pattern is not a valid (or is an overly large) regex.
    #[error("invalid redaction pattern `{pattern}`: {message}")]
    InvalidPattern {
        /// The offending pattern.
        pattern: String,
        /// Compiler message.
        message: String,
    },
}

struct FormatRule {
    kind: &'static str,
    regex: Regex,
    /// Optional extra acceptance check on the whole match.
    accept: Option<fn(&str) -> bool>,
}

/// The compiled built-in rule set.
struct Rules {
    format_rules: Vec<FormatRule>,
    kv: Regex,
    auth_header: Regex,
    cookie_header: Regex,
    url_password: Regex,
    pem: Regex,
}

/// Scrubs secrets from text and JSON.
pub struct Redactor {
    /// `None` when redaction is disabled.
    rules: Option<Rules>,
    extra: Vec<Regex>,
    literals: RwLock<Vec<String>>,
}

impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Redactor")
            .field("enabled", &self.rules.is_some())
            .field("extra_patterns", &self.extra.len())
            .finish_non_exhaustive()
    }
}

fn has_digit(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_digit())
}

fn compile(pattern: &str) -> Result<Regex, RedactionError> {
    Regex::new(pattern).map_err(|e| RedactionError::InvalidPattern {
        pattern: pattern.to_owned(),
        message: e.to_string(),
    })
}

impl Rules {
    fn compile() -> Result<Self, RedactionError> {
        let rule = |kind, pattern: &str, accept| -> Result<FormatRule, RedactionError> {
            Ok(FormatRule {
                kind,
                regex: compile(pattern)?,
                accept,
            })
        };
        let format_rules = vec![
            rule("anthropic_key", r"\bsk-ant-[A-Za-z0-9_\-]{20,}", None)?,
            rule(
                "openai_key",
                r"\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_\-]{20,}",
                Some(has_digit),
            )?,
            rule("github_token", r"\bgh[pousr]_[A-Za-z0-9]{30,}", None)?,
            rule("github_token", r"\bgithub_pat_[A-Za-z0-9_]{30,}", None)?,
            rule("slack_token", r"\bxox[abprs]-[A-Za-z0-9\-]{10,}", None)?,
            rule("slack_token", r"\bxapp-[0-9]-[A-Za-z0-9\-]{10,}", None)?,
            rule(
                "aws_access_key",
                r"\b(?:AKIA|ASIA|AGPA|AIDA|AROA|ANPA|ANVA|AIPA)[A-Z0-9]{16}\b",
                None,
            )?,
            rule("google_api_key", r"\bAIza[0-9A-Za-z_\-]{35}\b", None)?,
            rule(
                "stripe_key",
                r"\b[sr]k_(?:live|test)_[A-Za-z0-9]{16,}",
                None,
            )?,
            rule("npm_token", r"\bnpm_[A-Za-z0-9]{36}\b", None)?,
            rule("huggingface_token", r"\bhf_[A-Za-z0-9]{30,}\b", None)?,
            rule(
                "jwt",
                r"\beyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}",
                None,
            )?,
            rule(
                "bearer_token",
                r"(?i)\bbearer\s+[A-Za-z0-9._~+/=\-]{16,}",
                None,
            )?,
        ];
        Ok(Self {
            format_rules,
            // key, separator, value. The key name is classified in code.
            kv: compile(
                r#"(?P<key>[A-Za-z_][A-Za-z0-9_.\-]*)(?P<sep>["']?[ \t]*[=:][ \t]*)(?P<val>\\"[^\r\n]*?\\"|"(?:[^"\\\r\n]|\\.)*"|'(?:[^'\\\r\n]|\\.)*'|[^\s"',;&)\]}]+)"#,
            )?,
            auth_header: compile(
                r#"(?i)(?P<pre>\b(?:proxy-)?authorization["']?[ \t]*[=:][ \t]*["']?)(?P<val>[^\r\n"']+)"#,
            )?,
            cookie_header: compile(
                r#"(?i)(?P<pre>\b(?:set-)?cookie["']?[ \t]*:[ \t]*)(?P<val>[^\r\n]+)"#,
            )?,
            url_password: compile(
                r"(?P<pre>\b[A-Za-z][A-Za-z0-9+.\-]*://[^\s:/@]+:)(?P<pw>[^\s@/]+)(?P<post>@)",
            )?,
            pem: compile(
                r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|\z)",
            )?,
        })
    }
}

impl Redactor {
    /// A redactor with the built-in rules enabled.
    pub fn new() -> Result<Self, RedactionError> {
        Self::build(&[])
    }

    /// A redactor that returns its input unchanged.
    pub fn disabled() -> Self {
        Self {
            rules: None,
            extra: Vec::new(),
            literals: RwLock::new(Vec::new()),
        }
    }

    /// Builds a redactor from configuration.
    pub fn from_config(cfg: &craft_config::RedactionConfig) -> Result<Self, RedactionError> {
        if !cfg.enabled {
            return Ok(Self::disabled());
        }
        Self::build(&cfg.extra_patterns)
    }

    /// Builds an enabled redactor with extra regex patterns; every match is replaced.
    pub fn with_extra_patterns(patterns: &[String]) -> Result<Self, RedactionError> {
        Self::build(patterns)
    }

    fn build(patterns: &[String]) -> Result<Self, RedactionError> {
        let mut extra = Vec::with_capacity(patterns.len());
        for p in patterns {
            let re = RegexBuilder::new(p)
                .size_limit(EXTRA_PATTERN_SIZE_LIMIT)
                .build()
                .map_err(|e| RedactionError::InvalidPattern {
                    pattern: p.clone(),
                    message: e.to_string(),
                })?;
            if re.is_match("") {
                return Err(RedactionError::InvalidPattern {
                    pattern: p.clone(),
                    message: "pattern matches the empty string".to_owned(),
                });
            }
            extra.push(re);
        }
        Ok(Self {
            rules: Some(Rules::compile()?),
            extra,
            literals: RwLock::new(Vec::new()),
        })
    }

    /// Whether redaction is active.
    pub fn is_enabled(&self) -> bool {
        self.rules.is_some()
    }

    /// Registers an exact secret value to be scrubbed wherever it appears.
    /// Values shorter than [`MIN_LITERAL_SECRET_LEN`] are ignored. Returns
    /// whether the value was accepted.
    pub fn register_secret(&self, secret: &str) -> bool {
        let secret = secret.trim();
        if secret.len() < MIN_LITERAL_SECRET_LEN {
            return false;
        }
        let mut lits = self
            .literals
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if !lits.iter().any(|s| s == secret) {
            lits.push(secret.to_owned());
            // Longest first so a secret containing another is replaced whole.
            lits.sort_by_key(|s| std::cmp::Reverse(s.len()));
        }
        true
    }

    /// Number of registered literal secrets.
    pub fn registered_secret_count(&self) -> usize {
        self.literals
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Redacts a string. Returns the input borrowed when nothing changed.
    pub fn redact_str<'a>(&self, input: &'a str) -> Cow<'a, str> {
        self.redact_depth(input, 0)
    }

    fn redact_depth<'a>(&self, input: &'a str, depth: u8) -> Cow<'a, str> {
        let Some(rules) = &self.rules else {
            return Cow::Borrowed(input);
        };
        if input.is_empty() {
            return Cow::Borrowed(input);
        }
        let mut text = Cow::Borrowed(input);

        // Literals first: they are the most specific knowledge we have.
        {
            let lits = self.literals.read().unwrap_or_else(PoisonError::into_inner);
            for lit in lits.iter() {
                if text.contains(lit.as_str()) {
                    text = Cow::Owned(text.replace(lit.as_str(), REDACTED));
                }
            }
        }

        replace(&mut text, &rules.pem, |_| {
            "[REDACTED:private_key]".to_owned()
        });
        replace(&mut text, &rules.url_password, |c| {
            format!("{}{REDACTED}{}", &c["pre"], &c["post"])
        });
        replace(&mut text, &rules.auth_header, |c| {
            let val = &c["val"];
            let scheme = val.split_whitespace().next().filter(|s| {
                s.len() < val.trim_end().len()
                    && ["bearer", "basic", "token", "digest"]
                        .contains(&s.to_ascii_lowercase().as_str())
            });
            match scheme {
                Some(s) => format!("{}{s} {REDACTED}", &c["pre"]),
                None if val.contains(REDACTED) => c[0].to_owned(),
                None => format!("{}{REDACTED}", &c["pre"]),
            }
        });
        replace(&mut text, &rules.cookie_header, |c| {
            if c["val"].contains(REDACTED) {
                c[0].to_owned()
            } else {
                format!("{}{REDACTED}", &c["pre"])
            }
        });
        for rule in &rules.format_rules {
            replace(&mut text, &rule.regex, |c| {
                let m = &c[0];
                match rule.accept {
                    Some(f) if !f(m) => m.to_owned(),
                    _ => format!("[REDACTED:{}]", rule.kind),
                }
            });
        }
        replace(&mut text, &rules.kv, |c| {
            let val = &c["val"];
            if !is_sensitive_key(&c["key"]) {
                // The value may itself contain secrets (a log message, a URL
                // with a query string): scan it, one nesting level deeper.
                if depth < MAX_NESTING {
                    let (open, inner, close) = split_quotes(val);
                    if let Cow::Owned(new) = self.redact_depth(inner, depth + 1) {
                        return format!("{}{}{open}{new}{close}", &c["key"], &c["sep"]);
                    }
                }
                return c[0].to_owned();
            }
            if val.contains("[REDACTED") || is_benign_value(val) || is_reference_like(val) {
                return c[0].to_owned();
            }
            let (open, _, close) = split_quotes(val);
            format!("{}{}{open}{REDACTED}{close}", &c["key"], &c["sep"])
        });
        for re in &self.extra {
            replace(&mut text, re, |_| "[REDACTED:custom]".to_owned());
        }
        text
    }

    /// Redacts a JSON value, returning a new value.
    pub fn redact_value(&self, value: &Value) -> Value {
        let mut v = value.clone();
        self.redact_value_in_place(&mut v);
        v
    }

    /// Redacts a JSON value in place.
    ///
    /// * String values are scrubbed with [`Redactor::redact_str`].
    /// * Values under a sensitive object key are replaced entirely (including
    ///   every nested scalar of a sensitive container).
    /// * `{"name": "SOME_SECRET", "value": "..."}` pairs are redacted by name.
    ///
    /// Object keys themselves are left untouched.
    pub fn redact_value_in_place(&self, value: &mut Value) {
        if self.rules.is_none() {
            return;
        }
        self.redact_inner(value, false);
    }

    fn redact_inner(&self, value: &mut Value, sensitive: bool) {
        match value {
            Value::String(s) => {
                if sensitive {
                    if !is_benign_value(s) {
                        *s = REDACTED.to_owned();
                    }
                } else if let Cow::Owned(new) = self.redact_str(s) {
                    *s = new;
                }
            }
            Value::Number(_) if sensitive => *value = Value::String(REDACTED.to_owned()),
            Value::Array(items) => {
                for item in items {
                    self.redact_inner(item, sensitive);
                }
            }
            Value::Object(map) => {
                // Name/value pair shape, e.g. environment listings.
                let name_is_sensitive = ["name", "key", "env", "variable"]
                    .iter()
                    .filter_map(|k| map.get(*k).and_then(Value::as_str))
                    .any(is_sensitive_key);
                for (k, v) in map.iter_mut() {
                    let key_sensitive = sensitive
                        || is_sensitive_key(k)
                        || (name_is_sensitive && matches!(k.as_str(), "value" | "val" | "secret"));
                    self.redact_inner(v, key_sensitive);
                }
            }
            _ => {}
        }
    }
}

/// Maximum depth of quoted/nested values rescanned by key-value redaction.
/// Bounds recursion on adversarial input.
const MAX_NESTING: u8 = 4;

/// Splits `"abc"` / `'abc'` into (`"`, `abc`, `"`); unquoted values come back whole.
fn split_quotes(v: &str) -> (&str, &str, &str) {
    // JSON-escaped quotes (`\"..\"`), as found inside serialised log lines.
    if v.len() >= 4 && v.starts_with("\\\"") && v.ends_with("\\\"") {
        return (&v[..2], &v[2..v.len() - 2], &v[v.len() - 2..]);
    }
    let b = v.as_bytes();
    match (b.first(), b.last()) {
        (Some(q @ (b'"' | b'\'')), Some(l)) if b.len() >= 2 && q == l => {
            (&v[..1], &v[1..v.len() - 1], &v[v.len() - 1..])
        }
        _ => ("", v, ""),
    }
}

fn replace<F>(text: &mut Cow<'_, str>, re: &Regex, f: F)
where
    F: Fn(&Captures<'_>) -> String,
{
    if !re.is_match(text) {
        return;
    }
    let replaced = re.replace_all(text, |c: &Captures<'_>| f(c)).into_owned();
    *text = Cow::Owned(replaced);
}

fn is_benign_value(v: &str) -> bool {
    let t = v.trim_matches(|c| c == '"' || c == '\'').trim();
    t.is_empty()
        || matches!(
            t.to_ascii_lowercase().as_str(),
            "true"
                | "false"
                | "null"
                | "none"
                | "nil"
                | "undefined"
                | "bearer"
                | "basic"
                | "[redacted]"
        )
}

/// Unquoted values that are references or code rather than literals:
/// `$VAR`, `${VAR}`, `<placeholder>`, `%s`, `{}`, and call expressions such as
/// `lexer.next_token(`. Quoted literals are never treated as references.
fn is_reference_like(v: &str) -> bool {
    let quoted = v.starts_with('"') || v.starts_with('\'');
    !quoted && (v.starts_with(['$', '{', '<', '%']) || v.contains('('))
}

/// Splits an identifier into lowercase words on non-alphanumerics and
/// lower-to-upper camelCase boundaries: `apiKey` and `API_KEY` both yield
/// `["api", "key"]`.
fn words(key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in key.chars() {
        if !c.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_ascii_lowercase();
        cur.push(c.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Whether a key/variable name denotes a secret value.
///
/// Matches names such as `password`, `DB_PASSWD`, `client_secret`, `apiKey`,
/// `GITHUB_TOKEN`, `x-api-key`, `AWS_SECRET_ACCESS_KEY`. Does not match
/// counters (`max_tokens`, `token_count`), metadata (`token_type`) or
/// references to credentials (`api_key_env`, `token_file`).
pub fn is_sensitive_key(key: &str) -> bool {
    let w = words(key);
    if w.is_empty() {
        return false;
    }
    const BENIGN_QUALIFIERS: &[&str] = &[
        "count",
        "limit",
        "max",
        "min",
        "usage",
        "budget",
        "total",
        "type",
        "expires",
        "expiry",
        "ttl",
        "env",
        "file",
        "path",
        "ref",
        "name",
        "var",
        "id",
        "length",
        "len",
        "size",
        "estimate",
        "estimated",
        "tokens",
        "input",
        "output",
        "cache",
        "cached",
        "prompt",
        "completion",
        "reasoning",
    ];
    if w.iter().any(|s| BENIGN_QUALIFIERS.contains(&s.as_str())) {
        return false;
    }
    const SINGLE: &[&str] = &[
        "password",
        "passwd",
        "pwd",
        "passphrase",
        "secret",
        "secrets",
        "credential",
        "credentials",
        "apikey",
        "token",
        "bearer",
        "cookie",
        "authorization",
    ];
    if w.iter().any(|s| SINGLE.contains(&s.as_str())) {
        return true;
    }
    const KEY_PREFIX: &[&str] = &[
        "api",
        "access",
        "private",
        "secret",
        "auth",
        "signing",
        "encryption",
        "ssh",
        "session",
        "master",
    ];
    w.windows(2)
        .any(|p| p[1] == "key" && KEY_PREFIX.contains(&p[0].as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_patterns_compile() {
        assert!(Redactor::new().unwrap().is_enabled());
    }

    #[test]
    fn key_name_classification() {
        for k in [
            "password",
            "PASSWORD",
            "db_passwd",
            "client_secret",
            "apiKey",
            "API_KEY",
            "ANTHROPIC_API_KEY",
            "x-api-key",
            "GITHUB_TOKEN",
            "access_token",
            "AWS_SECRET_ACCESS_KEY",
            "private_key",
            "authToken",
            "Authorization",
            "ssh_key",
            "secret",
            "refresh_token",
        ] {
            assert!(is_sensitive_key(k), "{k} should be sensitive");
        }
        for k in [
            "max_tokens",
            "input_tokens",
            "token_count",
            "token_type",
            "api_key_env",
            "token_file",
            "author",
            "monkey",
            "keyboard",
            "key",
            "tokenizer",
            "username",
            "path",
            "secret_name",
            "cache_read_input_tokens",
            "session_id",
            "authority",
            "",
            "turn_id",
        ] {
            assert!(!is_sensitive_key(k), "{k} should not be sensitive");
        }
    }

    #[test]
    fn unchanged_input_is_borrowed() {
        let r = Redactor::new().unwrap();
        assert!(matches!(
            r.redact_str("nothing to see here"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn disabled_redactor_is_identity() {
        let r = Redactor::disabled();
        assert_eq!(r.redact_str("password=hunter2"), "password=hunter2");
        let v = serde_json::json!({"password": "x"});
        assert_eq!(r.redact_value(&v), v);
    }

    #[test]
    fn extra_patterns_validated() {
        assert!(Redactor::with_extra_patterns(&["(".to_owned()]).is_err());
        assert!(
            Redactor::with_extra_patterns(&["a*".to_owned()]).is_err(),
            "empty-matching pattern"
        );
        let r = Redactor::with_extra_patterns(&[r"ACME-\d{6}".to_owned()]).unwrap();
        assert_eq!(
            r.redact_str("id ACME-123456 end"),
            "id [REDACTED:custom] end"
        );
    }

    #[test]
    fn literal_registration() {
        let r = Redactor::new().unwrap();
        assert!(!r.register_secret("abc"));
        assert!(r.register_secret("correct-horse-battery"));
        assert!(r.register_secret("correct-horse-battery")); // idempotent
        assert_eq!(r.registered_secret_count(), 1);
        assert_eq!(
            r.redact_str("pw is correct-horse-battery!"),
            "pw is [REDACTED]!"
        );
    }
}
