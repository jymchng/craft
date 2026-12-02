//! [`RedactingSanitizer`]: the export sanitizer of a composed daemon. It
//! applies the shared secret [`Redactor`] (configured patterns, registered
//! secrets, sensitive keys) and then the key-name rules, and counts every
//! value it changed.

use std::sync::Arc;

use craft_application::ports::{KeyNameSanitizer, PayloadSanitizer};
use craft_observability::Redactor;
use serde_json::Value;

/// Redactor-backed [`PayloadSanitizer`].
#[derive(Debug, Clone)]
pub struct RedactingSanitizer {
    redactor: Arc<Redactor>,
}

impl RedactingSanitizer {
    /// Sanitize with `redactor`.
    #[must_use]
    pub fn new(redactor: Arc<Redactor>) -> Self {
        Self { redactor }
    }
}

fn changed(a: &Value, b: &Value) -> u64 {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => x
            .iter()
            .map(|(k, v)| y.get(k).map_or(1, |w| changed(v, w)))
            .sum(),
        (Value::Array(x), Value::Array(y)) => {
            x.iter()
                .zip(y.iter())
                .map(|(v, w)| changed(v, w))
                .sum::<u64>()
                + u64::from(x.len() != y.len())
        }
        (x, y) => u64::from(x != y),
    }
}

impl PayloadSanitizer for RedactingSanitizer {
    fn sanitize_value(&self, value: &Value) -> (Value, u64) {
        let redacted = self.redactor.redact_value(value);
        let first = changed(value, &redacted);
        let (keyed, second) = KeyNameSanitizer.sanitize_value(&redacted);
        (keyed, first + second)
    }

    fn sanitize_text(&self, text: &str) -> (String, u64) {
        let out = self.redactor.redact_str(text).into_owned();
        let n = u64::from(out != text);
        (out, n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn registered_secrets_and_keys_are_redacted_and_counted() {
        let r = Arc::new(Redactor::new().unwrap());
        let secret = format!("{}{}", "dummy-export-", "credential-0123456789");
        r.register_secret(&secret);
        let s = RedactingSanitizer::new(r);
        let (v, n) = s.sanitize_value(&json!({
            "text": format!("the key is {secret} ok"),
            "api_key": "x",
            "count": 3
        }));
        let out = v.to_string();
        assert!(!out.contains(&secret), "{out}");
        assert_eq!(v["count"], 3);
        assert!(n >= 2);
    }
}
