//! Turn-scoped pre-approvals: the tools an activated skill lists in
//! `allowed-tools` run without an approval prompt while the turn runs.
//!
//! This follows Claude Code: a skill's `allowed-tools` **pre-approves** the
//! listed tools for as long as the skill is active. It never removes tools
//! from the turn.
//!
//! # Precedence
//!
//! A pre-approval only replaces the approval prompt that the **default**
//! policy would cause:
//!
//! 1. Every configured or granted rule is resolved first. A `Deny` rule wins,
//!    and an explicit `Ask` rule still asks.
//! 2. Only a unit (one simple command, one path, one URL) that no rule
//!    matched, with the default policy `Ask`, is checked against the
//!    pre-approvals. A matching pre-approval makes it `Allow`.
//! 3. The session's permission mode applies afterwards, so `plan` mode still
//!    denies every mutation.
//!
//! A pre-approval never counts as a path-specific rule: a path outside the
//! workspace still asks. Commands with constructs that cannot be matched
//! safely (substitutions, redirections, ...) still ask.
//!
//! # Mapping `allowed-tools` entries
//!
//! | Entry | Craft tools | Target pattern |
//! |---|---|---|
//! | `Bash` | `shell_run`, `shell_bg_start`, `shell_bg_logs`, `shell_bg_stop` | none |
//! | `Bash(git add:*)` | `shell_run`, `shell_bg_start` | command `git add *` |
//! | `Bash(npm test)` | `shell_run`, `shell_bg_start` | command `npm test` (exact) |
//! | `Read`, `Write`, `Edit`, `MultiEdit`, `Glob`, `Grep`, `LS` | `fs_read`, `fs_write`, `fs_edit`, `fs_edit`, `fs_glob`, `fs_grep`, `fs_list` | none |
//! | `Read(src/**)` (same for the other file tools) | as above | path, relative to the workspace (`./x`, `x` and `/x`; `//x` is absolute) |
//! | `WebFetch` / `WebFetch(domain:example.com)` | `http_fetch` | none / host `example.com` |
//! | a Craft tool id (`fs_read`, `git_status`, `mcp__server__tool`) | that tool | none |
//! | a tool glob (`mcp__github__*`) | tools matching the glob | none |
//!
//! Anything else (an unknown `Tool(...)` specifier, a bare `*`, a pattern
//! that does not compile) is ignored and reported in
//! [`PreApprovalSet::ignored`].

use chrono::{DateTime, Utc};
use craft_domain::entities::{
    CategoryFilter, PermissionPolicy, PolicyEffect, PolicyScope, TargetFilter,
};
use craft_domain::ids::{PolicyId, SessionId, UserId};
use craft_domain::names::ToolId;
use serde::{Deserialize, Serialize};

use crate::engine::PolicyRule;
use crate::matcher::{PatternKind, TargetPattern};

/// Craft tools that run a shell command line (the `Bash(...)` specifier
/// applies to these).
const COMMAND_TOOLS: [&str; 2] = ["shell_run", "shell_bg_start"];

/// Where a pre-approval comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PreApprovalSource {
    /// An activated skill's `allowed-tools`.
    Skill {
        /// Skill name.
        name: String,
    },
}

impl PreApprovalSource {
    /// A skill source.
    #[must_use]
    pub fn skill(name: impl Into<String>) -> Self {
        Self::Skill { name: name.into() }
    }

    /// Short label for reasons and audit (`skill lint`).
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Skill { name } => format!("skill `{name}`"),
        }
    }

    /// The skill name, for a skill source.
    #[must_use]
    pub fn skill_name(&self) -> Option<&str> {
        match self {
            Self::Skill { name } => Some(name),
        }
    }
}

/// One pre-approval: an `Allow` rule plus where it came from.
///
/// Only rules with [`PolicyEffect::Allow`] are honoured by the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreApproval {
    /// The rule (scope, tool filter, target pattern). Its policy id is what
    /// `permission.evaluated` reports as the deciding policy.
    pub rule: PolicyRule,
    /// Where it came from.
    pub source: PreApprovalSource,
    /// The entry as declared (`Bash(git add:*)`), for listings.
    pub declared: String,
}

impl PreApproval {
    /// Policy id.
    #[must_use]
    pub fn id(&self) -> PolicyId {
        self.rule.policy.id
    }
}

/// The pre-approvals built from one skill's `allowed-tools`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreApprovalSet {
    /// Usable pre-approvals.
    pub approvals: Vec<PreApproval>,
    /// Entries that were ignored, with the reason.
    pub ignored: Vec<(String, String)>,
}

/// What every rule of a pre-approval set shares.
#[derive(Debug, Clone, Copy)]
pub struct PreApprovalContext {
    /// Session the rules are scoped to.
    pub session_id: SessionId,
    /// Recorded as the rules' author (the session owner).
    pub created_by: UserId,
    /// Creation time.
    pub now: DateTime<Utc>,
}

/// One target refinement of an entry.
enum Spec {
    None,
    Pattern(TargetPattern),
}

/// Claude Code tool names and the Craft tools they stand for.
#[must_use]
pub fn tool_alias(name: &str) -> &'static [&'static str] {
    match name {
        "Bash" => &[
            "shell_run",
            "shell_bg_start",
            "shell_bg_logs",
            "shell_bg_stop",
        ],
        "Read" => &["fs_read"],
        "Write" => &["fs_write"],
        "Edit" | "MultiEdit" => &["fs_edit"],
        "Glob" => &["fs_glob"],
        "Grep" => &["fs_grep"],
        "LS" => &["fs_list"],
        "WebFetch" => &["http_fetch"],
        _ => &[],
    }
}

/// Split `Tool(spec)` into `("Tool", Some("spec"))`.
fn split_entry(entry: &str) -> Result<(&str, Option<&str>), String> {
    let entry = entry.trim();
    match entry.find('(') {
        None => Ok((entry, None)),
        Some(open) => {
            let Some(inner) = entry[open + 1..].strip_suffix(')') else {
                return Err("unbalanced parentheses".to_owned());
            };
            Ok((entry[..open].trim(), Some(inner.trim())))
        }
    }
}

/// `Bash(...)` specifier to a command pattern: `git add:*` is the prefix
/// `git add`, anything else is a Craft command pattern as written.
fn command_spec(spec: &str) -> Result<TargetPattern, String> {
    let source = match spec.strip_suffix(":*") {
        Some(prefix) if !prefix.trim().is_empty() => format!("{} *", prefix.trim()),
        Some(_) => return Err("empty command prefix".to_owned()),
        None => spec.to_owned(),
    };
    TargetPattern::parse(PatternKind::Command, &source).map_err(|e| e.to_string())
}

/// File-tool specifier to a path pattern. `//x` is absolute; `./x`, `/x` and
/// `x` are relative to the workspace root (Claude Code reads `/x` relative
/// to the project). `~` is not supported.
fn path_spec(spec: &str) -> Result<TargetPattern, String> {
    if spec.starts_with('~') {
        return Err("home-relative paths are not supported".to_owned());
    }
    let source = if let Some(abs) = spec.strip_prefix("//") {
        format!("/{abs}")
    } else {
        spec.trim_start_matches("./")
            .trim_start_matches('/')
            .to_owned()
    };
    if source.is_empty() {
        return Err("empty path".to_owned());
    }
    TargetPattern::parse(PatternKind::Path, &source).map_err(|e| e.to_string())
}

fn host_spec(spec: &str) -> Result<TargetPattern, String> {
    let Some(host) = spec.strip_prefix("domain:") else {
        return Err("expected `domain:<host>`".to_owned());
    };
    TargetPattern::parse(PatternKind::Network, host.trim()).map_err(|e| e.to_string())
}

fn is_tool_word(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '*' | '?'))
}

/// Resolve one entry into `(tool filter, tool glob, spec)` triples.
fn resolve_entry(entry: &str) -> Result<Vec<(TargetFilter, Option<TargetPattern>)>, String> {
    let (name, spec) = split_entry(entry)?;
    if !is_tool_word(name) {
        return Err("not a tool name".to_owned());
    }
    let aliases = tool_alias(name);
    let spec = match (name, spec) {
        (_, None) => Spec::None,
        ("Bash", Some(s)) => Spec::Pattern(command_spec(s)?),
        ("Read" | "Write" | "Edit" | "MultiEdit" | "Glob" | "Grep" | "LS", Some(s)) => {
            Spec::Pattern(path_spec(s)?)
        }
        ("WebFetch", Some(s)) => Spec::Pattern(host_spec(s)?),
        (_, Some(_)) => return Err("unsupported tool specifier".to_owned()),
    };
    let tools: Vec<&str> = match (&spec, name) {
        (Spec::Pattern(TargetPattern::Command(_)), _) => COMMAND_TOOLS.to_vec(),
        _ if !aliases.is_empty() => aliases.to_vec(),
        _ => Vec::new(),
    };
    if tools.is_empty() {
        // A Craft tool id or a tool glob.
        if name.contains(['*', '?']) {
            let pattern =
                TargetPattern::parse(PatternKind::Tool, name).map_err(|e| e.to_string())?;
            if let TargetPattern::Tool(p) = &pattern
                && !p.is_narrow()
            {
                return Err("a bare wildcard is not accepted".to_owned());
            }
            return Ok(vec![(TargetFilter::Any, Some(pattern))]);
        }
        let id = ToolId::new(name).map_err(|e| e.to_string())?;
        return Ok(vec![(TargetFilter::Tool(id), None)]);
    }
    tools
        .into_iter()
        .map(|t| {
            let id = ToolId::new(t).map_err(|e| e.to_string())?;
            let pattern = match &spec {
                Spec::None => None,
                Spec::Pattern(p) => Some(p.clone()),
            };
            Ok((TargetFilter::Tool(id), pattern))
        })
        .collect()
}

/// Build the pre-approvals of one source from its `allowed-tools` entries.
#[must_use]
pub fn pre_approvals_from_allowed_tools(
    source: &PreApprovalSource,
    entries: &[String],
    ctx: PreApprovalContext,
) -> PreApprovalSet {
    let mut out = PreApprovalSet::default();
    for entry in entries {
        match resolve_entry(entry) {
            Ok(targets) => {
                for (target, pattern) in targets {
                    out.approvals.push(PreApproval {
                        rule: PolicyRule {
                            policy: PermissionPolicy {
                                id: PolicyId::new(),
                                scope: PolicyScope::Session(ctx.session_id),
                                category: CategoryFilter::Any,
                                target,
                                effect: PolicyEffect::Allow,
                                expires_at: None,
                                reason: Some(format!(
                                    "{}: allowed-tools `{}`",
                                    source.label(),
                                    entry.trim()
                                )),
                                created_by: ctx.created_by,
                                created_at: ctx.now,
                            },
                            pattern,
                        },
                        source: source.clone(),
                        declared: entry.trim().to_owned(),
                    });
                }
            }
            Err(why) => out.ignored.push((entry.clone(), why)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::clock::test_epoch;

    fn build(entries: &[&str]) -> PreApprovalSet {
        pre_approvals_from_allowed_tools(
            &PreApprovalSource::skill("lint"),
            &entries.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            PreApprovalContext {
                session_id: SessionId::new(),
                created_by: UserId::new(),
                now: test_epoch(),
            },
        )
    }

    fn tools(set: &PreApprovalSet) -> Vec<String> {
        set.approvals
            .iter()
            .map(|a| match &a.rule.policy.target {
                TargetFilter::Tool(t) => t.to_string(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn bash_prefix_maps_to_command_tools_with_a_prefix_pattern() {
        let set = build(&["Bash(git add:*)"]);
        assert_eq!(tools(&set), ["shell_run", "shell_bg_start"]);
        for a in &set.approvals {
            let Some(TargetPattern::Command(p)) = &a.rule.pattern else {
                panic!("command pattern expected");
            };
            assert_eq!(p.source(), "git add *");
            assert_eq!(a.declared, "Bash(git add:*)");
            assert_eq!(a.rule.policy.effect, PolicyEffect::Allow);
            assert_eq!(
                a.rule.policy.reason.as_deref(),
                Some("skill `lint`: allowed-tools `Bash(git add:*)`")
            );
        }
        assert!(set.ignored.is_empty());
    }

    #[test]
    fn names_aliases_ids_and_globs() {
        let set = build(&[
            "Bash",
            "Read",
            "fs_grep",
            "mcp__github__*",
            "WebFetch(domain:docs.rs)",
        ]);
        assert_eq!(
            tools(&set)[..6],
            [
                "shell_run",
                "shell_bg_start",
                "shell_bg_logs",
                "shell_bg_stop",
                "fs_read",
                "fs_grep"
            ]
        );
        assert!(matches!(
            set.approvals[6].rule.pattern,
            Some(TargetPattern::Tool(_))
        ));
        assert!(matches!(
            set.approvals[7].rule.pattern,
            Some(TargetPattern::Network(_))
        ));
    }

    #[test]
    fn path_specifiers_are_workspace_relative() {
        let set = build(&["Read(./src/**)", "Edit(/docs/*.md)", "Read(//etc/hosts)"]);
        let sources: Vec<&str> = set
            .approvals
            .iter()
            .map(|a| a.rule.pattern.as_ref().unwrap().source())
            .collect();
        assert_eq!(sources, ["src/**", "docs/*.md", "/etc/hosts"]);
    }

    #[test]
    fn unusable_entries_are_ignored() {
        let set = build(&[
            "*",
            "Bash(ls; rm -rf /)",
            "Task(explore)",
            "Read(~/.ssh/**)",
            "Bash(:*)",
            "Bash(git",
            "WebFetch(example.com)",
        ]);
        assert!(set.approvals.is_empty(), "{:?}", set.approvals);
        assert_eq!(set.ignored.len(), 7);
    }
}
