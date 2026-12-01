//! Validated string identifiers ("names").
//!
//! Agents, providers, models, tools, skills and workflows are identified by
//! stable, human-meaningful names (`"claude-sonnet-4-5"`, `"fs.read"`,
//! `"mcp:github/create_issue"`), not UUIDs. They are validated on construction
//! and on deserialization.
//!
//! Rules: 1 to [`MAX_NAME_LEN`] characters; ASCII letters, digits and
//! `. _ - : / @ +`; must start with a letter or digit.

use std::fmt;
use std::str::FromStr;

use crate::errors::ValidationError;

/// Maximum length of a validated name.
pub const MAX_NAME_LEN: usize = 128;

fn validate_name(kind: &'static str, s: &str) -> Result<(), ValidationError> {
    if s.is_empty() {
        return Err(ValidationError::new(kind, "must not be empty"));
    }
    if s.len() > MAX_NAME_LEN {
        return Err(ValidationError::new(
            kind,
            format!("must be at most {MAX_NAME_LEN} characters"),
        ));
    }
    let mut chars = s.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return Err(ValidationError::new(
            kind,
            "must start with an ASCII letter or digit",
        ));
    }
    if let Some(bad) = s.chars().find(|c| {
        !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/' | '@' | '+'))
    }) {
        return Err(ValidationError::new(
            kind,
            format!("contains disallowed character {bad:?}"),
        ));
    }
    Ok(())
}

macro_rules! define_name {
    ($(#[$meta:meta])* $name:ident, $kind:literal) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// Validate and construct.
            pub fn new(value: impl Into<String>) -> Result<Self, ValidationError> {
                let value = value.into();
                validate_name($kind, &value)?;
                Ok(Self(value))
            }

            /// Borrow the underlying string.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($name), self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = ValidationError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::new(s)
            }
        }

        impl TryFrom<String> for $name {
            type Error = ValidationError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(n: $name) -> String {
                n.0
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = <String as serde::Deserialize>::deserialize(deserializer)?;
                Self::new(s).map_err(serde::de::Error::custom)
            }
        }
    };
}

define_name!(
    /// Name of an agent definition (e.g. `"researcher"`).
    AgentId,
    "agent_id"
);
define_name!(
    /// Name of a model provider (e.g. `"anthropic"`, `"openai-compatible"`).
    ProviderId,
    "provider_id"
);
define_name!(
    /// Name of a model as known to its provider (e.g. `"gpt-4.1"`).
    ModelId,
    "model_id"
);
define_name!(
    /// Stable name of a tool (e.g. `"fs.read"`, `"mcp:server/tool"`).
    ToolId,
    "tool_id"
);
define_name!(
    /// Name of a skill definition.
    SkillId,
    "skill_id"
);
define_name!(
    /// Name of a workflow definition.
    WorkflowId,
    "workflow_id"
);

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn accepts_realistic_names() {
        for s in [
            "claude-sonnet-4-5",
            "gpt-4.1",
            "fs.read",
            "mcp:github/create_issue",
            "a",
            "org@host+tag",
        ] {
            assert!(ToolId::new(s).is_ok(), "{s}");
        }
    }

    #[test]
    fn rejects_bad_names() {
        for s in [
            "",
            "-x",
            ".x",
            "a b",
            "a\nb",
            "naïve",
            &"x".repeat(MAX_NAME_LEN + 1),
        ] {
            assert!(AgentId::new(s).is_err(), "{s:?}");
        }
        assert!(ModelId::new("x".repeat(MAX_NAME_LEN)).is_ok());
    }

    #[test]
    fn deserialization_validates() {
        assert!(serde_json::from_str::<ToolId>("\"fs.read\"").is_ok());
        assert!(serde_json::from_str::<ToolId>("\"bad name\"").is_err());
        assert!(serde_json::from_str::<ToolId>("5").is_err());
    }

    proptest! {
        #[test]
        fn valid_names_roundtrip(s in "[a-zA-Z0-9][a-zA-Z0-9._:/@+-]{0,127}") {
            let id = SkillId::new(s.clone()).unwrap();
            prop_assert_eq!(id.to_string(), s.clone());
            let json = serde_json::to_string(&id).unwrap();
            prop_assert_eq!(serde_json::from_str::<SkillId>(&json).unwrap(), id.clone());
            prop_assert_eq!(s.parse::<SkillId>().unwrap(), id);
        }

        #[test]
        fn arbitrary_input_never_panics(s in ".{0,200}") {
            let _ = WorkflowId::new(s);
        }
    }
}
