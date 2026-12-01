//! W3C Trace Context compatible trace and span identifiers (PRD 04 §3.1, §6.2).
//!
//! * [`TraceId`] -- 16 bytes, rendered as **32 lowercase hex characters**.
//! * [`SpanId`] -- 8 bytes, rendered as **16 lowercase hex characters**.
//!
//! Both reject the all-zero value (invalid per the W3C spec) and any
//! non-canonical spelling (upper case, wrong length), so a parse/format
//! roundtrip is exact and the values can be placed unchanged into a
//! `traceparent` header or an OpenTelemetry exporter.
//!
//! These are *correlation* identifiers: they never carry meaning, are never used
//! for ordering and must not be used as metric labels (high cardinality).

use std::fmt;
use std::str::FromStr;

use thiserror::Error;
use uuid::Uuid;

/// Error returned when parsing a [`TraceId`] or [`SpanId`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TraceIdParseError {
    /// Wrong number of characters.
    #[error("expected {expected} lowercase hex characters, got {actual}")]
    Length {
        /// Required length.
        expected: usize,
        /// Length of the input.
        actual: usize,
    },
    /// A character outside `[0-9a-f]`.
    #[error("identifier must be lowercase hex")]
    NotLowerHex,
    /// All zeroes are reserved as "invalid" by W3C Trace Context.
    #[error("the all-zero identifier is invalid")]
    AllZero,
}

fn parse_hex<const N: usize>(s: &str) -> Result<[u8; N], TraceIdParseError> {
    if s.len() != N * 2 {
        return Err(TraceIdParseError::Length {
            expected: N * 2,
            actual: s.len(),
        });
    }
    let mut out = [0u8; N];
    let bytes = s.as_bytes();
    for (i, chunk) in bytes.chunks_exact(2).enumerate() {
        let hi = hex_val(chunk[0])?;
        let lo = hex_val(chunk[1])?;
        out[i] = (hi << 4) | lo;
    }
    if out.iter().all(|b| *b == 0) {
        return Err(TraceIdParseError::AllZero);
    }
    Ok(out)
}

const fn hex_val(b: u8) -> Result<u8, TraceIdParseError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err(TraceIdParseError::NotLowerHex),
    }
}

fn write_hex(f: &mut fmt::Formatter<'_>, bytes: &[u8]) -> fmt::Result {
    for b in bytes {
        write!(f, "{b:02x}")?;
    }
    Ok(())
}

macro_rules! define_trace_id {
    ($(#[$meta:meta])* $name:ident, $len:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name([u8; $len]);

        impl $name {
            /// Number of bytes.
            pub const BYTES: usize = $len;

            /// Wrap raw bytes. The all-zero value is rejected.
            pub fn from_bytes(bytes: [u8; $len]) -> Result<Self, TraceIdParseError> {
                if bytes.iter().all(|b| *b == 0) {
                    Err(TraceIdParseError::AllZero)
                } else {
                    Ok(Self(bytes))
                }
            }

            /// The raw bytes.
            #[must_use]
            pub const fn as_bytes(&self) -> &[u8; $len] {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write_hex(f, &self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}(", stringify!($name))?;
                write_hex(f, &self.0)?;
                f.write_str(")")
            }
        }

        impl FromStr for $name {
            type Err = TraceIdParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                parse_hex::<$len>(s).map(Self)
            }
        }

        impl TryFrom<String> for $name {
            type Error = TraceIdParseError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                value.parse()
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> String {
                id.to_string()
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = <std::borrow::Cow<'de, str> as serde::Deserialize>::deserialize(deserializer)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

define_trace_id!(
    /// W3C trace id: 32 lowercase hex characters, never all zero.
    TraceId,
    16
);
define_trace_id!(
    /// W3C span id: 16 lowercase hex characters, never all zero.
    SpanId,
    8
);

impl TraceId {
    /// Generate a fresh random trace id.
    #[must_use]
    pub fn new() -> Self {
        // A random (v4) UUID has 122 random bits and is never all zero
        // (its version nibble is fixed to 4).
        Self(*Uuid::new_v4().as_bytes())
    }
}

impl Default for TraceId {
    fn default() -> Self {
        Self::new()
    }
}

impl SpanId {
    /// Generate a fresh random span id.
    #[must_use]
    pub fn new() -> Self {
        // Take the second half of a random UUID: bytes 8.. contain the UUID
        // variant bits (`10xx`), so the value is never all zero.
        let uuid = Uuid::new_v4();
        let mut out = [0u8; 8];
        out.copy_from_slice(&uuid.as_bytes()[8..]);
        Self(out)
    }
}

impl Default for SpanId {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn lengths_and_charset() {
        let t = TraceId::new();
        let s = TraceId::new();
        assert_eq!(t.to_string().len(), 32);
        assert_eq!(s.to_string().len(), 32);
        assert_eq!(SpanId::new().to_string().len(), 16);
        assert!(
            t.to_string()
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_ne!(t, s);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(
            "0".repeat(32).parse::<TraceId>(),
            Err(TraceIdParseError::AllZero)
        );
        assert_eq!(
            "0".repeat(16).parse::<SpanId>(),
            Err(TraceIdParseError::AllZero)
        );
        assert!(matches!(
            "abc".parse::<TraceId>(),
            Err(TraceIdParseError::Length { .. })
        ));
        assert_eq!(
            "A".repeat(32).parse::<TraceId>(),
            Err(TraceIdParseError::NotLowerHex)
        );
        assert_eq!(
            "g".repeat(16).parse::<SpanId>(),
            Err(TraceIdParseError::NotLowerHex)
        );
        // A trace id is not a span id.
        assert!(TraceId::new().to_string().parse::<SpanId>().is_err());
    }

    #[test]
    fn w3c_example_roundtrips() {
        let t: TraceId = "0af7651916cd43dd8448eb211c80319c".parse().unwrap();
        let s: SpanId = "b7ad6b7169203331".parse().unwrap();
        assert_eq!(t.to_string(), "0af7651916cd43dd8448eb211c80319c");
        assert_eq!(s.to_string(), "b7ad6b7169203331");
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            "\"0af7651916cd43dd8448eb211c80319c\""
        );
        assert_eq!(
            serde_json::from_str::<SpanId>("\"b7ad6b7169203331\"").unwrap(),
            s
        );
    }

    proptest! {
        #[test]
        fn roundtrip(bytes in any::<[u8; 16]>(), small in any::<[u8; 8]>()) {
            if let Ok(t) = TraceId::from_bytes(bytes) {
                prop_assert_eq!(t.to_string().parse::<TraceId>().unwrap(), t);
                let j = serde_json::to_string(&t).unwrap();
                prop_assert_eq!(serde_json::from_str::<TraceId>(&j).unwrap(), t);
            }
            if let Ok(s) = SpanId::from_bytes(small) {
                prop_assert_eq!(s.to_string().parse::<SpanId>().unwrap(), s);
            }
        }

        #[test]
        fn arbitrary_strings_never_panic(s in ".{0,40}") {
            let _ = s.parse::<TraceId>();
            let _ = s.parse::<SpanId>();
        }
    }
}
