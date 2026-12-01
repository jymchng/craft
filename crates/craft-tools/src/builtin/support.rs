//! Helpers shared by the built-in tools.

use craft_domain::entities::PermissionCategory;
use craft_permissions::Target;
use serde_json::{Map, Value, json};

use crate::error::ToolError;
use crate::tool::{PermissionEnv, ToolPermission};

/// Bytes inspected when deciding whether content is binary.
const BINARY_SNIFF_BYTES: usize = 8000;

/// Heuristic binary detection: a NUL byte in the first 8000 bytes (the same
/// rule git uses).
pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(BINARY_SNIFF_BYTES).any(|&b| b == 0)
}

/// An object schema with the given properties and required names. The
/// registry closes it (`additionalProperties: false`).
pub(crate) fn object_schema(props: Value, required: &[&str]) -> Value {
    let mut m = Map::new();
    m.insert("type".to_owned(), json!("object"));
    m.insert("properties".to_owned(), props);
    if !required.is_empty() {
        m.insert("required".to_owned(), json!(required));
    }
    Value::Object(m)
}

/// A permission on the (lexically resolved) path `raw`.
pub(crate) fn path_permission(
    env: &PermissionEnv<'_>,
    category: PermissionCategory,
    raw: &str,
) -> Result<ToolPermission, ToolError> {
    let p = env.resolve_path(raw)?;
    Ok(ToolPermission::new(
        category,
        Target::Path(p.to_string_lossy().into_owned()),
    ))
}

/// Render a path relative to the workspace root for display, falling back to
/// the path itself.
pub(crate) fn display_rel(root: &str, p: &std::path::Path) -> String {
    p.strip_prefix(root)
        .map_or_else(|_| p.display().to_string(), |r| r.display().to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn binary_detection() {
        assert!(looks_binary(b"ab\0cd"));
        assert!(!looks_binary("héllo\n".as_bytes()));
        let mut late = vec![b'a'; 9000];
        late.push(0);
        assert!(!looks_binary(&late), "only the head is sniffed");
    }
}
