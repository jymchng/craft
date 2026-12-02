//! A wrapper that never reveals its contents through formatting or serialisation.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::redaction::REDACTED;

/// Holds a sensitive value.
///
/// * `Debug` and `Display` print `[REDACTED]`.
/// * `Serialize` writes the string `"[REDACTED]"`, never the value.
/// * `Deserialize` is transparent so secrets can be read from input.
/// * The value is reachable only through the explicit [`Secret::expose`] /
///   [`Secret::into_inner`] calls, which makes every use greppable.
///
/// The value is not zeroised on drop (that requires `unsafe` or an extra
/// dependency); treat process memory as in scope for the OS, not for craft.
#[derive(Clone, Default)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    /// Wraps a value.
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Borrows the secret value. Use sparingly and never log the result.
    pub fn expose(&self) -> &T {
        &self.0
    }

    /// Consumes the wrapper and returns the value.
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl Secret<String> {
    /// Compares against `other` in time independent of where they differ
    /// (length differences are still observable).
    pub fn constant_time_eq(&self, other: &str) -> bool {
        let (a, b) = (self.0.as_bytes(), other.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl<T> Serialize for Secret<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(REDACTED)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Secret<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Secret)
    }
}

impl<T> From<T> for Secret<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_semantics() {
        let s = Secret::new("abcdef".to_owned());
        assert!(s.constant_time_eq("abcdef"));
        assert!(!s.constant_time_eq("abcdeg"));
        assert!(!s.constant_time_eq("abcde"));
    }
}
