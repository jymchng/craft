//! A tiny secret wrapper so credentials never reach `Debug` output or logs.
//!
//! The SDK deliberately has no dependency on `craft-observability`; this type is
//! the SDK's own redaction primitive.

use std::fmt;

/// A secret string (API token, session credential). `Debug` and `Display` never
/// reveal the value; use [`Secret::expose`] at the single place it must be sent.
///
/// ```
/// use craft_client::Secret;
///
/// let token = Secret::new("test-token");
/// assert_eq!(format!("{token:?}"), "Secret(<redacted>)");
/// assert_eq!(token.to_string(), "<redacted>");
/// assert_eq!(token.expose(), "test-token");
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a secret value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret value. Handle with care: never log or format it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<Secret> for craft_protocol::methods::Secret {
    fn from(value: Secret) -> Self {
        Self::new(value.0)
    }
}
