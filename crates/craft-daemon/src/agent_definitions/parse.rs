//! Parsing and validation of one agent definition file (`<name>.md`).
//!
//! The file is YAML front matter between two `---` lines followed by a
//! Markdown body, the body being the agent's system prompt (Claude Code
//! `sub-agents#frontmatter-reference`). The front matter is parsed with
//! `serde-saphyr` (pure safe Rust, panic-free) under a parse **budget**
//! (depth, nodes, aliases, anchors, one document) so an alias bomb or deep
//! nesting is refused cheaply; the same parser and budget as Agent Skills
//! (ADR 0016).
//!
//! Field policy (Claude Code names, Craft meaning):
//!
//! | field | handling |
//! |---|---|
//! | `name` | required; 1 to 64 characters of ASCII letters, digits, `-`, `_`, `.`; starts with a letter or digit |
//! | `description` | required, non-empty; capped at 1024 characters (longer is cut with a warning) |
//! | `tools` | optional allow-list; a comma/space separated string or a list; Claude names are mapped (see [`super::tools`]) |
//! | `disallowedTools` | optional deny-list, mapped the same way |
//! | `model` | `inherit` (or absent) = the parent's model; anything else is kept as the model id or alias |
//! | `color` | one of the eight documented colours; anything else is a warning |
//! | `maxTurns` | positive integer: the most model calls per turn |
//! | `effort` | `low`, `medium`, `high` (`max`/`xhigh` = `high`) |
//! | `permissionMode` | one of the documented modes; recorded, not applied (warning) |
//! | `isolation` | `worktree`: the child gets its own Git worktree by default |
//! | `skills` | list of skill names loaded for the agent |
//! | documented but not supported (`hooks`, `mcpServers`, `memory`, `background`, `omitClaudeMd`, `initialPrompt`, `autoCompactWindow`, `experimental`) | ignored with an `unsupported_field` note |
//! | anything else | ignored with an `unknown_field` warning |

use std::collections::BTreeSet;
use std::path::Path;

use craft_domain::entities::{AgentDefinition, ReasoningEffort};
use craft_domain::names::{AgentId, ModelId, SkillId, ToolId};
use serde_json::Value;

use super::diagnostic::AgentDiagnostic;
use super::tools::{MappedTools, map_tool_list};

/// Resource limits of one definition file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefinitionLimits {
    /// Largest accepted file, in bytes (read is bounded by this).
    pub max_file_bytes: u64,
    /// Largest accepted front matter, in bytes.
    pub max_frontmatter_bytes: usize,
    /// Largest accepted body (system prompt), in bytes.
    pub max_body_bytes: usize,
    /// Most definition files read from one directory.
    pub max_files_per_dir: usize,
    /// Longest `description`, in characters.
    pub max_description_chars: usize,
}

impl Default for DefinitionLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 96 * 1024,
            max_frontmatter_bytes: 16 * 1024,
            max_body_bytes: 64 * 1024,
            max_files_per_dir: 256,
            max_description_chars: 1024,
        }
    }
}

/// Longest agent name.
pub const MAX_NAME_CHARS: usize = 64;

/// Colours documented for the `color` field.
pub const COLORS: &[&str] = &[
    "red", "blue", "green", "yellow", "purple", "orange", "pink", "cyan",
];

/// Permission modes documented for `permissionMode`.
const PERMISSION_MODES: &[&str] = &[
    "default",
    "acceptEdits",
    "auto",
    "dontAsk",
    "bypassPermissions",
    "plan",
    "manual",
];

/// Documented fields Craft does not apply.
const UNSUPPORTED_FIELDS: &[&str] = &[
    "hooks",
    "mcpServers",
    "memory",
    "background",
    "omitClaudeMd",
    "initialPrompt",
    "autoCompactWindow",
    "experimental",
];

/// A parsed, validated definition.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedAgent {
    /// The definition (instructions = body).
    pub definition: AgentDefinition,
    /// Non-fatal notes (unknown fields, unmapped tools, cut descriptions).
    pub warnings: Vec<AgentDiagnostic>,
}

/// Validate an agent name.
///
/// # Errors
///
/// A human-readable reason.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("must not be empty".to_owned());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("must be at most {MAX_NAME_CHARS} characters"));
    }
    if !name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return Err("must start with an ASCII letter or digit".to_owned());
    }
    if let Some(c) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
    {
        return Err(format!(
            "contains {c:?}; only ASCII letters, digits, `-`, `_` and `.` are allowed"
        ));
    }
    Ok(())
}

/// Split `text` into front matter and body.
fn split_frontmatter(text: &str) -> Result<(&str, &str), (&'static str, &'static str)> {
    let (first, after) = match text.find('\n') {
        Some(i) => (&text[..i], &text[i + 1..]),
        None => (text, ""),
    };
    if first.trim_end() != "---" {
        return Err((
            "missing_frontmatter",
            "the file must start with a `---` line that opens the YAML front matter",
        ));
    }
    let mut offset = 0;
    loop {
        let end = after[offset..].find('\n').map(|i| offset + i);
        let line = &after[offset..end.unwrap_or(after.len())];
        if matches!(line.trim_end(), "---" | "...") {
            let body = end.map_or("", |e| &after[e + 1..]);
            return Ok((&after[..offset], body));
        }
        match end {
            Some(e) => offset = e + 1,
            None => {
                return Err((
                    "unterminated_frontmatter",
                    "the YAML front matter is not closed by a `---` line",
                ));
            }
        }
    }
}

fn yaml_options() -> serde_saphyr::Options {
    serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: 16,
            max_nodes: 4_000,
            max_events: 20_000,
            max_aliases: 16,
            max_anchors: 16,
            max_documents: 1,
        },
        duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
    }
}

/// Drop terminal escape sequences and control characters and collapse
/// whitespace: front-matter text is shown in terminals and tool descriptions.
#[must_use]
pub fn sanitize_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for f in chars.by_ref() {
                    if ('@'..='~').contains(&f) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
            continue;
        }
        if c.is_control() || c.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        out.push(c);
    }
    out.trim_end().to_owned()
}

/// A scalar or list front-matter value as a list of strings.
fn string_list(v: Value) -> Option<Vec<String>> {
    match v {
        Value::String(s) => Some(split_list(&s)),
        Value::Array(items) => {
            let mut out = Vec::new();
            for i in items {
                match i {
                    Value::String(s) => out.extend(split_list(&s)),
                    Value::Null => {}
                    _ => return None,
                }
            }
            Some(out)
        }
        Value::Null => Some(Vec::new()),
        _ => None,
    }
}

/// Split a comma/space separated list, keeping `Tool(args)` whole.
#[must_use]
pub fn split_list(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            c if depth == 0 && (c.is_whitespace() || c == ',') => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn as_text(v: Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s),
        v @ (Value::Bool(_) | Value::Number(_)) => Some(v.to_string()),
        _ => None,
    }
}

/// Parse and validate the text of an agent definition file. `path` is used
/// in diagnostics only.
///
/// # Errors
///
/// Every fatal problem; the definition is unavailable.
#[allow(clippy::too_many_lines)]
pub fn parse_agent_md(
    path: &Path,
    text: &str,
    limits: &DefinitionLimits,
) -> Result<ParsedAgent, Vec<AgentDiagnostic>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (fm, body) =
        split_frontmatter(text).map_err(|(code, msg)| {
            vec![AgentDiagnostic::error(code, path, msg).with_hint(
                "start the file with `---`, then `name:` and `description:`, then `---`",
            )]
        })?;
    if fm.len() > limits.max_frontmatter_bytes {
        return Err(vec![AgentDiagnostic::error(
            "frontmatter_too_large",
            path,
            format!(
                "the front matter is {} bytes; the limit is {}",
                fm.len(),
                limits.max_frontmatter_bytes
            ),
        )]);
    }
    if body.len() > limits.max_body_bytes {
        return Err(vec![AgentDiagnostic::error(
            "body_too_large",
            path,
            format!(
                "the system prompt is {} bytes; the limit is {}",
                body.len(),
                limits.max_body_bytes
            ),
        )]);
    }
    let value: Value = if fm.trim().is_empty() {
        Value::Null
    } else {
        serde_saphyr::from_str_with_options(fm, yaml_options()).map_err(|e| {
            let msg: String = e.to_string().chars().take(400).collect();
            vec![AgentDiagnostic::error(
                "invalid_yaml",
                path,
                format!(
                    "the front matter is not valid YAML: {}",
                    sanitize_line(&msg)
                ),
            )]
        })?
    };
    let Value::Object(mut obj) = value else {
        return Err(vec![AgentDiagnostic::error(
            "frontmatter_not_a_map",
            path,
            "the front matter must be a YAML mapping",
        )]);
    };

    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let name = match obj.remove("name").and_then(as_text) {
        Some(s) => {
            let s = s.trim().to_owned();
            if let Err(why) = validate_name(&s) {
                errors.push(
                    AgentDiagnostic::error("invalid_name", path, format!("`name` {why}"))
                        .with_hint(
                            "use lowercase letters, digits and hyphens, e.g. `code-reviewer`",
                        ),
                );
            }
            Some(s)
        }
        None => {
            errors.push(AgentDiagnostic::error(
                "missing_name",
                path,
                "`name` is required",
            ));
            None
        }
    };
    let description = match obj.remove("description").and_then(as_text) {
        Some(s) if !s.trim().is_empty() => {
            let clean = sanitize_line(&s);
            if clean.chars().count() > limits.max_description_chars {
                warnings.push(AgentDiagnostic::warning(
                    "description_truncated",
                    path,
                    format!(
                        "`description` is longer than {} characters; it was cut",
                        limits.max_description_chars
                    ),
                ));
                clean.chars().take(limits.max_description_chars).collect()
            } else {
                clean
            }
        }
        _ => {
            errors.push(AgentDiagnostic::error(
                "missing_description",
                path,
                "`description` is required and must be a non-empty string",
            ));
            String::new()
        }
    };

    let mut tools_restricted = false;
    let mut allowed: BTreeSet<ToolId> = BTreeSet::new();
    if let Some(v) = obj.remove("tools") {
        match string_list(v) {
            Some(list) => {
                let MappedTools { tools, notes } = map_tool_list(&list);
                tools_restricted = true;
                allowed = tools;
                warnings.extend(notes.into_iter().map(|n| n.at(path)));
            }
            None => errors.push(AgentDiagnostic::error(
                "invalid_tools",
                path,
                "`tools` must be a comma separated string or a list of strings",
            )),
        }
    }
    let mut disallowed: BTreeSet<ToolId> = BTreeSet::new();
    if let Some(v) = obj.remove("disallowedTools") {
        match string_list(v) {
            Some(list) => {
                let MappedTools { tools, notes } = map_tool_list(&list);
                disallowed = tools;
                warnings.extend(notes.into_iter().map(|n| n.at(path)));
            }
            None => errors.push(AgentDiagnostic::error(
                "invalid_tools",
                path,
                "`disallowedTools` must be a comma separated string or a list of strings",
            )),
        }
    }

    let model = match obj.remove("model").and_then(as_text) {
        None => None,
        Some(m) if m.trim().is_empty() || m.trim() == "inherit" => None,
        Some(m) => match ModelId::new(m.trim()) {
            Ok(id) => Some(id),
            Err(e) => {
                errors.push(AgentDiagnostic::error(
                    "invalid_model",
                    path,
                    format!("`model` is not a valid model id: {}", e.message),
                ));
                None
            }
        },
    };

    let color = match obj.remove("color").and_then(as_text) {
        None => None,
        Some(c) => {
            let c = c.trim().to_ascii_lowercase();
            if COLORS.contains(&c.as_str()) {
                Some(c)
            } else {
                warnings.push(AgentDiagnostic::warning(
                    "invalid_color",
                    path,
                    format!("`color` must be one of {}; ignored", COLORS.join(", ")),
                ));
                None
            }
        }
    };

    let max_turns = match obj.remove("maxTurns") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(n) if n > 0 => Some(n),
            _ => {
                errors.push(AgentDiagnostic::error(
                    "invalid_max_turns",
                    path,
                    "`maxTurns` must be a positive integer",
                ));
                None
            }
        },
    };

    let reasoning_effort = match obj.remove("effort").and_then(as_text) {
        None => None,
        Some(e) => match e.trim() {
            "low" => Some(ReasoningEffort::Low),
            "medium" => Some(ReasoningEffort::Medium),
            "high" | "xhigh" | "max" => Some(ReasoningEffort::High),
            _ => {
                warnings.push(AgentDiagnostic::warning(
                    "invalid_effort",
                    path,
                    "`effort` must be low, medium, high, xhigh or max; ignored",
                ));
                None
            }
        },
    };

    let permission_mode = match obj.remove("permissionMode").and_then(as_text) {
        None => None,
        Some(m) => {
            let m = m.trim().to_owned();
            if PERMISSION_MODES.contains(&m.as_str()) {
                warnings.push(AgentDiagnostic::note(
                    "permission_mode_not_applied",
                    path,
                    "`permissionMode` is recorded but not applied: a child's tool calls follow \
                     the session's approval policy",
                ));
                Some(m)
            } else {
                warnings.push(AgentDiagnostic::warning(
                    "invalid_permission_mode",
                    path,
                    format!(
                        "`permissionMode` must be one of {}",
                        PERMISSION_MODES.join(", ")
                    ),
                ));
                None
            }
        }
    };

    let worktree_isolation = match obj.remove("isolation").and_then(as_text) {
        None => false,
        Some(i) if i.trim() == "worktree" => true,
        Some(i) if i.trim() == "none" => false,
        Some(_) => {
            warnings.push(AgentDiagnostic::warning(
                "invalid_isolation",
                path,
                "`isolation` must be `worktree`; ignored",
            ));
            false
        }
    };

    let mut skills = Vec::new();
    if let Some(v) = obj.remove("skills") {
        match string_list(v) {
            Some(list) => {
                for s in list {
                    match SkillId::new(&s) {
                        Ok(id) => skills.push(id),
                        Err(_) => warnings.push(AgentDiagnostic::warning(
                            "invalid_skill",
                            path,
                            format!("skill name {:?} is not valid; ignored", sanitize_line(&s)),
                        )),
                    }
                }
            }
            None => warnings.push(AgentDiagnostic::warning(
                "invalid_skills",
                path,
                "`skills` must be a list of names; ignored",
            )),
        }
    }

    for key in obj.keys() {
        let shown = sanitize_line(key);
        if UNSUPPORTED_FIELDS.contains(&key.as_str()) {
            warnings.push(AgentDiagnostic::note(
                "unsupported_field",
                path,
                format!("`{shown}` is not supported by craft; ignored"),
            ));
        } else {
            warnings.push(AgentDiagnostic::warning(
                "unknown_field",
                path,
                format!("unknown field `{shown}`; ignored"),
            ));
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }
    let Some(name) = name else {
        return Err(errors);
    };
    let id = AgentId::new(&name).map_err(|e| {
        vec![AgentDiagnostic::error(
            "invalid_name",
            path,
            format!("`name` {}", e.message),
        )]
    })?;
    let display: String = name.chars().take(128).collect();
    let mut definition = AgentDefinition::new(id, display, description, body.trim().to_owned())
        .map_err(|e| {
            vec![AgentDiagnostic::error(
                "invalid_definition",
                path,
                e.to_string(),
            )]
        })?;
    // A tool that is both allowed and denied is denied.
    allowed.retain(|t| !disallowed.contains(t));
    definition.allowed_tools = allowed.into_iter().collect();
    definition.tools_restricted = tools_restricted;
    definition.disallowed_tools = disallowed.into_iter().collect();
    definition.can_delegate = !tools_restricted
        || definition
            .allowed_tools
            .iter()
            .any(|t| t.as_str() == "delegate");
    definition.default_model = model;
    definition.reasoning_effort = reasoning_effort;
    definition.color = color;
    definition.max_turns = max_turns;
    definition.permission_mode = permission_mode;
    definition.worktree_isolation = worktree_isolation;
    definition.skills = skills;
    Ok(ParsedAgent {
        definition,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<ParsedAgent, Vec<AgentDiagnostic>> {
        parse_agent_md(Path::new("a.md"), text, &DefinitionLimits::default())
    }

    fn codes(d: &[AgentDiagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code.as_str()).collect()
    }

    #[test]
    fn minimal_definition() {
        let p =
            parse("---\nname: reviewer\ndescription: Reviews code\n---\nYou review.\n").unwrap();
        assert_eq!(p.definition.id.as_str(), "reviewer");
        assert_eq!(p.definition.instructions, "You review.");
        assert!(!p.definition.tools_restricted);
        assert!(p.definition.can_delegate);
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn full_front_matter() {
        let p = parse(
            "---\nname: reviewer\ndescription: Reviews code\ntools: Read, Grep, Glob, Bash\n\
             model: sonnet\ncolor: Purple\nmaxTurns: 7\neffort: max\n\
             permissionMode: plan\nisolation: worktree\nmemory: user\nfoo: 1\n---\nBody",
        )
        .unwrap();
        let d = &p.definition;
        let tools: Vec<_> = d.allowed_tools.iter().map(|t| t.as_str()).collect();
        assert!(tools.contains(&"fs_read") && tools.contains(&"fs_grep"));
        assert!(tools.contains(&"shell_run"));
        assert!(!tools.contains(&"fs_write"));
        assert!(d.tools_restricted);
        assert!(!d.can_delegate);
        assert_eq!(d.default_model.as_ref().unwrap().as_str(), "sonnet");
        assert_eq!(d.color.as_deref(), Some("purple"));
        assert_eq!(d.max_turns, Some(7));
        assert_eq!(d.reasoning_effort, Some(ReasoningEffort::High));
        assert_eq!(d.permission_mode.as_deref(), Some("plan"));
        assert!(d.worktree_isolation);
        let c = codes(&p.warnings);
        assert!(c.contains(&"unsupported_field"), "{c:?}");
        assert!(c.contains(&"unknown_field"), "{c:?}");
        assert!(c.contains(&"permission_mode_not_applied"), "{c:?}");
    }

    #[test]
    fn tools_as_list_and_inherit_model() {
        let p = parse(
            "---\nname: a\ndescription: d\ntools:\n  - Read\n  - fs_list\nmodel: inherit\n\
             disallowedTools: [Read]\n---\n",
        )
        .unwrap();
        let tools: Vec<_> = p
            .definition
            .allowed_tools
            .iter()
            .map(|t| t.as_str())
            .collect();
        assert_eq!(tools, vec!["fs_list"]);
        assert_eq!(p.definition.disallowed_tools.len(), 1);
        assert!(p.definition.default_model.is_none());
    }

    #[test]
    fn only_unknown_tools_means_no_tools_not_all_tools() {
        let p =
            parse("---\nname: a\ndescription: d\ntools: WebSearch, NotebookEdit\n---\n").unwrap();
        assert!(p.definition.tools_restricted);
        assert!(p.definition.allowed_tools.is_empty());
        assert!(codes(&p.warnings).contains(&"unknown_tool"));
    }

    #[test]
    fn front_matter_errors() {
        assert_eq!(
            codes(&parse("no front matter").unwrap_err()),
            vec!["missing_frontmatter"]
        );
        assert_eq!(
            codes(&parse("---\nname: a\n").unwrap_err()),
            vec!["unterminated_frontmatter"]
        );
        assert_eq!(
            codes(&parse("---\n- a\n---\n").unwrap_err()),
            vec!["frontmatter_not_a_map"]
        );
        let e = parse("---\ndescription: d\n---\n").unwrap_err();
        assert_eq!(codes(&e), vec!["missing_name"]);
        let e = parse("---\nname: bad name!\ndescription: \"\"\n---\n").unwrap_err();
        assert_eq!(codes(&e), vec!["invalid_name", "missing_description"]);
        let e = parse("---\nname: a\ndescription: d\nmaxTurns: -1\n---\n").unwrap_err();
        assert_eq!(codes(&e), vec!["invalid_max_turns"]);
        let e = parse("---\nname: a\nname: b\ndescription: d\n---\n").unwrap_err();
        assert_eq!(codes(&e), vec!["invalid_yaml"]);
        let e = parse("---\nname: [a\n---\n").unwrap_err();
        assert_eq!(codes(&e), vec!["invalid_yaml"]);
    }

    #[test]
    fn alias_bomb_is_refused() {
        let mut y =
            String::from("---\nname: a\ndescription: d\na0: &a0 [x, x, x, x, x, x, x, x]\n");
        for i in 1..12 {
            let p = i - 1;
            y.push_str(&format!(
                "a{i}: &a{i} [*a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}]\n"
            ));
        }
        y.push_str("---\n");
        let e = parse(&y).unwrap_err();
        assert_eq!(codes(&e), vec!["invalid_yaml"]);
    }

    #[test]
    fn deep_nesting_is_refused() {
        let mut y = String::from("---\nname: a\ndescription: d\nx: ");
        y.push_str(&"[".repeat(200));
        y.push_str(&"]".repeat(200));
        y.push_str("\n---\n");
        let e = parse(&y).unwrap_err();
        assert_eq!(codes(&e), vec!["invalid_yaml"]);
    }

    #[test]
    fn size_caps() {
        let limits = DefinitionLimits {
            max_body_bytes: 10,
            max_frontmatter_bytes: 64,
            ..DefinitionLimits::default()
        };
        let e = parse_agent_md(
            Path::new("a.md"),
            "---\nname: a\ndescription: d\n---\nthis body is far too long",
            &limits,
        )
        .unwrap_err();
        assert_eq!(codes(&e), vec!["body_too_large"]);
        let long = format!("---\nname: a\ndescription: {}\n---\n", "d".repeat(100));
        let e = parse_agent_md(Path::new("a.md"), &long, &limits).unwrap_err();
        assert_eq!(codes(&e), vec!["frontmatter_too_large"]);
    }

    #[test]
    fn description_is_sanitized_and_cut() {
        let long = format!(
            "---\nname: a\ndescription: \"x\\e[31m{}\"\n---\n",
            "y".repeat(2000)
        );
        let p = parse(&long).unwrap();
        assert!(!p.definition.description.contains('\u{1b}'));
        assert_eq!(p.definition.description.chars().count(), 1024);
        assert!(codes(&p.warnings).contains(&"description_truncated"));
    }
}
