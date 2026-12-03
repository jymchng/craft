//! [`RedactorSecretDetector`]: the memory service's secret check backed by
//! the daemon's shared [`Redactor`].
//!
//! Memory content is refused (never stored) when it holds a secret-shaped
//! value. The built-in `craft-memory` rules cover the common credential
//! shapes; the daemon's redactor adds what only it knows: secrets registered
//! at runtime (provider keys loaded from the environment or a credential
//! store) and the operator's extra patterns from `[observability.redaction]`.
//! A value either of them would redact from a log line is refused as memory.

use std::borrow::Cow;
use std::sync::Arc;

use craft_memory::{BuiltinSecretDetector, SecretDetector};
use craft_observability::Redactor;

/// Rule name reported when the redactor (not a built-in rule) matched.
pub const REDACTOR_RULE: &str = "configured_secret";

/// Built-in rules first, then the shared redactor.
#[derive(Debug, Clone)]
pub struct RedactorSecretDetector {
    redactor: Arc<Redactor>,
}

impl RedactorSecretDetector {
    /// A detector over `redactor`.
    #[must_use]
    pub const fn new(redactor: Arc<Redactor>) -> Self {
        Self { redactor }
    }
}

impl SecretDetector for RedactorSecretDetector {
    fn detect(&self, text: &str) -> Option<&'static str> {
        if let Some(rule) = BuiltinSecretDetector.detect(text) {
            return Some(rule);
        }
        match self.redactor.redact_str(text) {
            Cow::Owned(_) => Some(REDACTOR_RULE),
            Cow::Borrowed(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn registered_secrets_and_builtin_shapes_are_detected() {
        let redactor = Arc::new(Redactor::new().unwrap());
        let literal = format!("{}{}", "loaded-at-runtime-", "q9x7");
        assert!(redactor.register_secret(&literal));
        let d = RedactorSecretDetector::new(Arc::clone(&redactor));
        assert_eq!(
            d.detect(&format!("the deploy key is {literal}")),
            Some(REDACTOR_RULE)
        );
        let token = format!("{}{}", concat!("gh", "p_"), "c".repeat(36));
        assert!(d.detect(&token).is_some());
        assert_eq!(d.detect("Run `make probe-7731` before pushing."), None);
    }
}
