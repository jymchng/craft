//! Model-visible names of MCP tools: `mcp__<server>__<tool>`.
//!
//! Names must satisfy every provider (`[A-Za-z0-9_-]`, at most 64
//! characters) and be **stable** (the same server tool always gets the same
//! name, so permission rules such as `tool = "mcp__github__create_issue"` and
//! grants keep matching) and **collision-safe** (a server can never take over
//! another server's or a built-in tool's name).
//!
//! * Characters outside `[A-Za-z0-9_-]` become `_`.
//! * A name that had to be changed, was too long, or collides gets a suffix
//!   derived from a hash of the original `(server, tool)` pair, so it is still
//!   deterministic.
//! * Within one server, tools whose names needed no change are named first,
//!   so `a_b` keeps `mcp__s__a_b` even when the server also offers `a.b`.

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

/// Prefix of every MCP tool name.
pub const TOOL_PREFIX: &str = "mcp__";
/// Separator between server and tool.
pub const SEPARATOR: &str = "__";
/// Longest tool name every provider accepts.
pub const MAX_TOOL_NAME: usize = 64;
/// Length of the hash suffix (`_` + 8 hex digits).
const SUFFIX_LEN: usize = 9;

/// Replace characters outside `[A-Za-z0-9_-]` with `_`.
#[must_use]
pub fn sanitize_component(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() { "_".to_owned() } else { out }
}

fn short_hash(server: &str, tool: &str) -> String {
    let mut h = Sha256::new();
    h.update(server.as_bytes());
    h.update([0u8]);
    h.update(tool.as_bytes());
    let digest = h.finalize();
    digest
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn prefix(server: &str) -> String {
    let mut server = sanitize_component(server);
    // A server name is validated to at most 32 characters; keep that bound
    // here too so the tool part always has room.
    server.truncate(32);
    format!("{TOOL_PREFIX}{server}{SEPARATOR}")
}

/// The plain name of `tool` on `server`, if it needs no change: the tool name
/// is already in the allowed alphabet and the result fits.
#[must_use]
pub fn plain_name(server: &str, tool: &str) -> Option<String> {
    let clean = sanitize_component(tool);
    let name = format!("{}{clean}", prefix(server));
    (clean == tool && name.len() <= MAX_TOOL_NAME).then_some(name)
}

/// The hashed (always unique per original pair) name of `tool` on `server`.
#[must_use]
pub fn hashed_name(server: &str, tool: &str) -> String {
    let p = prefix(server);
    let mut clean = sanitize_component(tool);
    let room = MAX_TOOL_NAME.saturating_sub(p.len() + SUFFIX_LEN);
    clean.truncate(room);
    format!("{p}{clean}_{}", short_hash(server, tool))
}

/// Assign a distinct name to every tool of one server, deterministically.
/// Returns `(original, name)` pairs in the order of `tools`.
#[must_use]
pub fn assign_names(server: &str, tools: &[&str]) -> Vec<(String, String)> {
    let mut taken = BTreeSet::new();
    let mut names: Vec<Option<String>> = vec![None; tools.len()];
    // Pass 1: names that need no change, in a deterministic order.
    let mut order: Vec<usize> = (0..tools.len()).collect();
    order.sort_by(|a, b| tools[*a].cmp(tools[*b]));
    for &i in &order {
        if let Some(n) = plain_name(server, tools[i])
            && taken.insert(n.clone())
        {
            names[i] = Some(n);
        }
    }
    // Pass 2: everything else gets the hashed name.
    for &i in &order {
        if names[i].is_none() {
            let mut n = hashed_name(server, tools[i]);
            let mut salt = 0u32;
            while !taken.insert(n.clone()) {
                // A 32-bit hash collision within one server: derive another.
                salt += 1;
                n = hashed_name(server, &format!("{}#{salt}", tools[i]));
            }
            names[i] = Some(n);
        }
    }
    tools
        .iter()
        .zip(names)
        .map(|(t, n)| ((*t).to_owned(), n.unwrap_or_else(|| hashed_name(server, t))))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn valid(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= MAX_TOOL_NAME
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }

    #[test]
    fn plain_names_are_kept() {
        assert_eq!(
            plain_name("github", "create_issue").as_deref(),
            Some("mcp__github__create_issue")
        );
        assert_eq!(plain_name("github", "create.issue"), None);
        assert_eq!(plain_name("s", &"x".repeat(80)), None);
    }

    #[test]
    fn sanitised_long_and_colliding_names_are_distinct_valid_and_stable() {
        let tools = ["a.b", "a_b", "a b", &"y".repeat(200), "ünïcode", ""];
        let named = assign_names("srv", &tools);
        let again = assign_names("srv", &tools);
        assert_eq!(named, again, "deterministic");
        let names: BTreeSet<_> = named.iter().map(|(_, n)| n.clone()).collect();
        assert_eq!(names.len(), tools.len(), "distinct: {named:?}");
        for (_, n) in &named {
            assert!(valid(n), "{n}");
            assert!(n.starts_with("mcp__srv__"), "{n}");
        }
        // The exact name wins the plain slot.
        assert_eq!(named[1].1, "mcp__srv__a_b");
        // Order of discovery does not matter.
        let reversed: Vec<&str> = tools.iter().rev().copied().collect();
        let mut r = assign_names("srv", &reversed);
        r.reverse();
        assert_eq!(r, named);
    }

    #[test]
    fn hashed_names_differ_per_server() {
        assert_ne!(hashed_name("a", "t.x"), hashed_name("b", "t.x"));
        assert!(valid(&hashed_name(&"s".repeat(40), &"t".repeat(100))));
    }
}
