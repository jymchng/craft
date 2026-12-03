//! Argument validation: schema, size and nesting limits.
//!
//! Model-generated arguments are untrusted. Before anything else happens to a
//! call the runtime checks them here: bounded size, bounded nesting, then the
//! tool's JSON Schema (draft 2020-12, no remote `$ref` resolution). Error
//! messages never echo the offending *values* (they may be secrets); they name
//! the JSON pointer and the violated keyword only.

use jsonschema::{Draft, Validator};
use serde_json::{Map, Value};

/// Default maximum size of the serialized arguments (256 KiB).
pub const DEFAULT_MAX_ARGUMENT_BYTES: usize = 256 * 1024;
/// Maximum nesting depth of the arguments.
pub const MAX_ARGUMENT_DEPTH: usize = 32;
/// At most this many violations are reported to the model.
const MAX_REPORTED_ERRORS: usize = 5;

/// A compiled input schema.
#[derive(Debug)]
pub struct CompiledSchema {
    validator: Validator,
}

impl CompiledSchema {
    /// Compile `schema` (draft 2020-12). Remote references are not resolved.
    ///
    /// # Errors
    ///
    /// The schema is not a valid JSON Schema.
    pub fn compile(schema: &Value) -> Result<Self, String> {
        let validator = jsonschema::options()
            .with_draft(Draft::Draft202012)
            .build(schema)
            .map_err(|e| e.masked().to_string())?;
        Ok(Self { validator })
    }

    /// Validate `args`; on failure return up to five value-free messages.
    ///
    /// # Errors
    ///
    /// The list of violations.
    pub fn validate(&self, args: &Value) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        for e in self.validator.iter_errors(args) {
            if errors.len() == MAX_REPORTED_ERRORS {
                errors.push("further violations omitted".to_owned());
                break;
            }
            let at = e.instance_path().to_string();
            let msg = e.masked().to_string();
            errors.push(if at.is_empty() {
                msg
            } else {
                format!("at `{at}`: {msg}")
            });
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// Close the top-level object of an input schema: when it describes an object
/// and says nothing about `additionalProperties`, set it to `false` so unknown
/// arguments are rejected instead of silently ignored.
#[must_use]
pub fn close_schema(mut schema: Value) -> Value {
    if let Value::Object(map) = &mut schema {
        let is_object = map.get("type").and_then(Value::as_str) == Some("object");
        if is_object && !map.contains_key("additionalProperties") {
            map.insert("additionalProperties".to_owned(), Value::Bool(false));
        }
    }
    schema
}

/// An empty-object schema for tools without arguments.
#[must_use]
pub fn empty_object_schema() -> Value {
    let mut m = Map::new();
    m.insert("type".to_owned(), Value::String("object".to_owned()));
    m.insert("properties".to_owned(), Value::Object(Map::new()));
    m.insert("additionalProperties".to_owned(), Value::Bool(false));
    Value::Object(m)
}

/// Serialized size and nesting checks.
///
/// # Errors
///
/// A model-safe message.
pub fn check_limits(args: &Value, max_bytes: usize) -> Result<usize, String> {
    if !args.is_object() {
        return Err("arguments must be a JSON object".to_owned());
    }
    let size = serde_json::to_vec(args).map_or(usize::MAX, |v| v.len());
    if size > max_bytes {
        return Err(format!(
            "arguments are too large ({size} bytes; the limit is {max_bytes})"
        ));
    }
    if depth(args, 0) > MAX_ARGUMENT_DEPTH {
        return Err(format!(
            "arguments are nested too deeply (limit {MAX_ARGUMENT_DEPTH})"
        ));
    }
    Ok(size)
}

fn depth(v: &Value, level: usize) -> usize {
    if level > MAX_ARGUMENT_DEPTH {
        return level;
    }
    match v {
        Value::Array(a) => a.iter().map(|x| depth(x, level + 1)).max().unwrap_or(level),
        Value::Object(o) => o
            .values()
            .map(|x| depth(x, level + 1))
            .max()
            .unwrap_or(level),
        _ => level,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn schema() -> CompiledSchema {
        CompiledSchema::compile(&close_schema(json!({
            "type": "object",
            "properties": {"path": {"type": "string", "maxLength": 8}, "n": {"type": "integer", "minimum": 1}},
            "required": ["path"]
        })))
        .unwrap()
    }

    #[test]
    fn accepts_valid_and_rejects_unknown_wrong_type_missing() {
        let s = schema();
        assert!(s.validate(&json!({"path": "a", "n": 3})).is_ok());
        assert!(s.validate(&json!({"path": "a", "extra": 1})).is_err());
        assert!(s.validate(&json!({"path": 5})).is_err());
        assert!(s.validate(&json!({"n": 1})).is_err());
        assert!(s.validate(&json!({"path": "a", "n": 0})).is_err());
    }

    #[test]
    fn messages_do_not_echo_values() {
        let s = schema();
        let errs = s
            .validate(&json!({"path": "super-secret-token-value"}))
            .unwrap_err();
        assert!(errs.iter().all(|e| !e.contains("super-secret")), "{errs:?}");
    }

    #[test]
    fn bad_schema_is_rejected_at_compile_time() {
        assert!(CompiledSchema::compile(&json!({"type": "nonsense"})).is_err());
    }

    #[test]
    fn size_depth_and_shape_limits() {
        assert!(check_limits(&json!([1]), 100).is_err());
        assert!(check_limits(&json!({"a": "x".repeat(200)}), 100).is_err());
        let mut v = json!(1);
        for _ in 0..40 {
            v = json!({ "k": v });
        }
        assert!(check_limits(&v, 1_000_000).is_err());
        assert!(check_limits(&json!({"a": 1}), 100).is_ok());
    }
}
