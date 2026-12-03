//! Mapping of `tools` / `disallowedTools` entries to Craft tool ids.
//!
//! Agent files written for Claude Code name Claude's tools (`Read`, `Bash`,
//! ...). Where Craft has an obvious equivalent the entry maps to it; Craft
//! tool ids (`fs_read`) and MCP tool names (`mcp__<server>__<tool>`, the same
//! scheme in both products) pass through unchanged. Anything else is ignored
//! with an `unknown_tool` warning.
//!
//! Scoped entries (`Bash(git status:*)`) are **dropped** with a warning:
//! mapping them to the unscoped tool would widen what the author allowed.
//! The one exception is `Agent(...)` / `Task(...)`, whose parenthesised list
//! Claude Code itself ignores in a sub-agent definition (A6), so it maps to
//! the delegation tools.
//!
//! | Claude Code | Craft |
//! |---|---|
//! | `Read` | `fs_read` |
//! | `Write` | `fs_write` |
//! | `Edit`, `MultiEdit` | `fs_edit` |
//! | `Glob` | `fs_glob` |
//! | `Grep` | `fs_grep` |
//! | `LS` | `fs_list` |
//! | `Bash` | `shell_run`, `shell_bg_start`, `shell_bg_logs`, `shell_bg_stop` |
//! | `BashOutput` | `shell_bg_logs` |
//! | `KillShell`, `KillBash` | `shell_bg_stop` |
//! | `WebFetch` | `http_fetch` |
//! | `Agent`, `Task` | `delegate`, `delegation_status`, `delegation_message` |
//! | `SendMessage` | `delegation_message` |

use std::collections::BTreeSet;
use std::path::Path;

use craft_domain::names::ToolId;

use super::diagnostic::AgentDiagnostic;
use super::parse::sanitize_line;

/// The result of mapping one list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MappedTools {
    /// Craft tool ids.
    pub tools: BTreeSet<ToolId>,
    /// Entries that were dropped, and why.
    pub notes: Vec<ToolNote>,
}

/// A dropped entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolNote {
    /// `unknown_tool` or `scoped_tool_dropped`.
    pub code: &'static str,
    /// Message.
    pub message: String,
}

impl ToolNote {
    /// As a warning on `path`.
    #[must_use]
    pub fn at(self, path: &Path) -> AgentDiagnostic {
        AgentDiagnostic::warning(self.code, path, self.message)
    }
}

/// Craft ids for a Claude Code tool name, `None` when there is no mapping.
#[must_use]
pub fn claude_tool(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "Read" => &["fs_read"],
        "Write" => &["fs_write"],
        "Edit" | "MultiEdit" => &["fs_edit"],
        "Glob" => &["fs_glob"],
        "Grep" => &["fs_grep"],
        "LS" => &["fs_list"],
        "Bash" => &[
            "shell_run",
            "shell_bg_start",
            "shell_bg_logs",
            "shell_bg_stop",
        ],
        "BashOutput" => &["shell_bg_logs"],
        "KillShell" | "KillBash" => &["shell_bg_stop"],
        "WebFetch" => &["http_fetch"],
        "Agent" | "Task" => &["delegate", "delegation_status", "delegation_message"],
        "SendMessage" => &["delegation_message"],
        _ => return None,
    })
}

/// Is `s` a Craft-native tool id (lowercase snake case) or an MCP name?
fn native(s: &str) -> bool {
    let snake = !s.is_empty()
        && s.len() <= 64
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    let mcp = s.starts_with("mcp__")
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    snake || mcp
}

/// Map a list of entries.
#[must_use]
pub fn map_tool_list(entries: &[String]) -> MappedTools {
    let mut out = MappedTools::default();
    for raw in entries {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        let (base, scoped) = match entry.find('(') {
            Some(i) => (entry[..i].trim(), true),
            None => (entry, false),
        };
        if scoped && !matches!(base, "Agent" | "Task") {
            out.notes.push(ToolNote {
                code: "scoped_tool_dropped",
                message: format!(
                    "scoped tool pattern {:?} is not supported; the entry is ignored (mapping it \
                     to the whole tool would widen it)",
                    sanitize_line(entry)
                ),
            });
            continue;
        }
        if let Some(ids) = claude_tool(base) {
            for id in ids {
                if let Ok(t) = ToolId::new(*id) {
                    out.tools.insert(t);
                }
            }
            continue;
        }
        if native(base)
            && let Ok(t) = ToolId::new(base)
        {
            out.tools.insert(t);
            continue;
        }
        out.notes.push(ToolNote {
            code: "unknown_tool",
            message: format!(
                "tool {:?} has no craft equivalent; ignored",
                sanitize_line(entry)
            ),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(m: &MappedTools) -> Vec<&str> {
        m.tools.iter().map(ToolId::as_str).collect()
    }

    #[test]
    fn claude_names_map_and_native_names_pass_through() {
        let m = map_tool_list(&[
            "Read".into(),
            "Grep".into(),
            "fs_list".into(),
            "mcp__github__create_issue".into(),
        ]);
        assert_eq!(
            ids(&m),
            vec!["fs_grep", "fs_list", "fs_read", "mcp__github__create_issue"]
        );
        assert!(m.notes.is_empty());
    }

    #[test]
    fn bash_maps_to_the_shell_tools() {
        let m = map_tool_list(&["Bash".into()]);
        assert_eq!(
            ids(&m),
            vec![
                "shell_bg_logs",
                "shell_bg_start",
                "shell_bg_stop",
                "shell_run"
            ]
        );
    }

    #[test]
    fn unknown_and_scoped_entries_are_dropped_with_a_note() {
        let m = map_tool_list(&[
            "WebSearch".into(),
            "Bash(git status:*)".into(),
            "Agent(worker, researcher)".into(),
            "Fs_Read".into(),
        ]);
        assert_eq!(
            ids(&m),
            vec!["delegate", "delegation_message", "delegation_status"]
        );
        let codes: Vec<_> = m.notes.iter().map(|n| n.code).collect();
        assert_eq!(
            codes,
            vec!["unknown_tool", "scoped_tool_dropped", "unknown_tool"]
        );
    }
}
