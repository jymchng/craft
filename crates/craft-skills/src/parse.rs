//! `SKILL.md` parsing and validation.
//!
//! A skill file is YAML front matter between two `---` lines followed by a
//! Markdown body. The front matter is parsed with `serde-saphyr` (pure safe
//! Rust, panic-free, with a parse budget against alias bombs and deep nesting;
//! see ADR 0016) into a JSON value and then validated field by field so every
//! problem becomes an actionable [`Diagnostic`].
//!
//! Field policy:
//!
//! | field | handling |
//! |---|---|
//! | `name` | required; 1 to 64 characters of `a-z`, `0-9` and `-`, no leading, trailing or doubled `-` |
//! | `description` | required, non-empty; longer than 1024 characters is a warning |
//! | `license`, `compatibility`, `argument-hint` | optional strings |
//! | `allowed-tools` | optional; a string (space or comma separated, `Tool(args)` kept whole) or a list |
//! | `disable-model-invocation` | optional bool: keep the skill out of the model's catalog |
//! | `metadata` | optional map, preserved; `metadata.internal` (`true`, `"true"`, `"1"`) hides the skill |
//! | anything else | preserved verbatim in [`SkillManifest::extra_fields`] |
//!
//! A `name` that differs from the directory name is a **warning**: the skill
//! is registered under its front-matter `name` (that is what the `skills` CLI
//! and the lock file use).

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::diagnostic::Diagnostic;
use crate::limits::SkillLimits;

/// Validated front matter of a skill.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SkillManifest {
    /// Unique skill name.
    pub name: String,
    /// What the skill does and when to use it.
    pub description: String,
    /// Licence text or SPDX identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Environment requirements, free text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<String>,
    /// Hint for the arguments the skill expects (shown by clients).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    /// Tools the skill declares it uses. While the skill is active they are
    /// pre-approved (no approval prompt), as in Claude Code; deny rules and
    /// the permission mode still apply.
    pub allowed_tools: Vec<String>,
    /// Keep the skill out of the model-visible catalog (user activation only).
    pub disable_model_invocation: bool,
    /// `metadata.internal`: hidden unless internal skills are enabled.
    pub internal: bool,
    /// The declared `metadata` map.
    pub metadata: BTreeMap<String, Value>,
    /// Unknown top-level fields, preserved verbatim.
    pub extra_fields: BTreeMap<String, Value>,
}

/// A parsed skill file.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSkill {
    /// Front matter.
    pub manifest: SkillManifest,
    /// Markdown body (without the front matter).
    pub body: String,
    /// Non-fatal problems.
    pub warnings: Vec<Diagnostic>,
}

/// Validate a skill name against the Agent Skills naming rules.
///
/// # Errors
///
/// A human-readable reason.
pub fn validate_name(name: &str, max_chars: usize) -> Result<(), String> {
    if name.is_empty() {
        return Err("must not be empty".to_owned());
    }
    if name.chars().count() > max_chars {
        return Err(format!("must be at most {max_chars} characters"));
    }
    if let Some(c) = name
        .chars()
        .find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-'))
    {
        return Err(format!(
            "contains {c:?}; only lowercase letters, digits and `-` are allowed"
        ));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err("must not start or end with `-`".to_owned());
    }
    if name.contains("--") {
        return Err("must not contain `--`".to_owned());
    }
    Ok(())
}

/// Split `text` into front matter and body.
fn split_frontmatter(text: &str) -> Result<(&str, &str), (&'static str, String)> {
    let (first, after) = match text.find('\n') {
        Some(i) => (&text[..i], &text[i + 1..]),
        None => (text, ""),
    };
    if first.trim_end() != "---" {
        return Err((
            "missing_frontmatter",
            "the file must start with a `---` line that opens the YAML front matter".to_owned(),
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
                    "the YAML front matter is not closed by a `---` line".to_owned(),
                ));
            }
        }
    }
}

fn yaml_options() -> serde_saphyr::Options {
    serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: 32,
            max_nodes: 10_000,
            max_events: 50_000,
            max_aliases: 64,
            max_anchors: 64,
            max_documents: 1,
        },
        duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
    }
}

/// Split a `allowed-tools` string on whitespace and commas, keeping
/// parenthesised arguments (`Bash(git add:*)`) together.
#[must_use]
pub fn split_tool_list(s: &str) -> Vec<String> {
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

fn optional_string(
    obj: &mut serde_json::Map<String, Value>,
    key: &str,
    path: &Path,
    warnings: &mut Vec<Diagnostic>,
) -> Option<String> {
    match obj.remove(key)? {
        Value::String(s) => Some(s),
        Value::Null => None,
        v @ (Value::Bool(_) | Value::Number(_)) => Some(v.to_string()),
        _ => {
            warnings.push(
                Diagnostic::warning(
                    "invalid_field",
                    path,
                    format!("`{key}` must be a string; the value is ignored"),
                )
                .with_hint(format!("write `{key}: \"...\"`")),
            );
            None
        }
    }
}

/// Make untrusted text safe to show in a terminal or a prompt: drop terminal
/// escape sequences and control characters, collapse whitespace and newlines
/// into single spaces.
#[must_use]
pub fn sanitize_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI (`ESC [ ... final`) or a two-character escape.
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
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            continue;
        }
        out.push(c);
    }
    out.trim_end().to_owned()
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.trim(), "true" | "1"),
        Value::Number(n) => n.as_u64() == Some(1),
        _ => false,
    }
}

/// Parse and validate the text of a `SKILL.md`.
///
/// `path` is used in diagnostics; `dir_name` (the skill directory name) is
/// compared with `name`.
///
/// # Errors
///
/// Every fatal problem; the skill is unavailable.
pub fn parse_skill_md(
    path: &Path,
    text: &str,
    dir_name: Option<&str>,
    limits: &SkillLimits,
) -> Result<ParsedSkill, Vec<Diagnostic>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (fm, body) =
        split_frontmatter(text).map_err(|(code, msg)| {
            vec![Diagnostic::error(code, path, msg).with_hint(
                "start SKILL.md with `---`, then `name:` and `description:`, then `---`",
            )]
        })?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    if fm.len() > limits.max_frontmatter_bytes {
        return Err(vec![Diagnostic::error(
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
        return Err(vec![
            Diagnostic::error(
                "body_too_large",
                path,
                format!(
                    "the body is {} bytes; the limit is {}",
                    body.len(),
                    limits.max_body_bytes
                ),
            )
            .with_hint("move long material into references/ files the agent reads on demand"),
        ]);
    }
    let value: Value = if fm.trim().is_empty() {
        Value::Null
    } else {
        serde_saphyr::from_str_with_options(fm, yaml_options()).map_err(|e| {
            let msg = e.to_string();
            let msg: String = msg.chars().take(600).collect();
            vec![Diagnostic::error(
                "invalid_yaml",
                path,
                format!("the front matter is not valid YAML: {msg}"),
            )]
        })?
    };
    let Value::Object(mut obj) = value else {
        return Err(vec![
            Diagnostic::error(
                "frontmatter_not_a_map",
                path,
                "the front matter must be a YAML mapping",
            )
            .with_hint("write `name: my-skill` and `description: ...` between the `---` lines"),
        ]);
    };

    let name = match obj.remove("name") {
        Some(Value::String(s)) => {
            let s = s.trim().to_owned();
            if let Err(why) = validate_name(&s, limits.max_name_chars) {
                errors.push(
                    Diagnostic::error("invalid_name", path, format!("`name` {why}"))
                        .for_skill(s.clone())
                        .with_hint(
                            "use lowercase letters, digits and single hyphens, e.g. `pdf-tools`",
                        ),
                );
            }
            Some(s)
        }
        Some(_) => {
            errors.push(Diagnostic::error(
                "invalid_name",
                path,
                "`name` must be a string",
            ));
            None
        }
        None => {
            errors.push(
                Diagnostic::error("missing_name", path, "the required field `name` is missing")
                    .with_hint(dir_name.map_or_else(
                        || "add `name: <skill-name>`".to_owned(),
                        |d| format!("add `name: {d}`"),
                    )),
            );
            None
        }
    };
    let description = match obj.remove("description") {
        Some(Value::String(s)) if !sanitize_text(&s).is_empty() => Some(sanitize_text(&s)),
        Some(Value::String(_)) => {
            errors.push(Diagnostic::error(
                "missing_description",
                path,
                "`description` is empty",
            ));
            None
        }
        Some(_) => {
            errors.push(Diagnostic::error(
                "missing_description",
                path,
                "`description` must be a string",
            ));
            None
        }
        None => {
            errors.push(
                Diagnostic::error(
                    "missing_description",
                    path,
                    "the required field `description` is missing",
                )
                .with_hint("describe what the skill does and when to use it"),
            );
            None
        }
    };
    if let (Some(n), Some(d)) = (&name, dir_name)
        && n != d
    {
        warnings.push(
            Diagnostic::warning(
                "name_mismatch",
                path,
                format!(
                    "`name` is `{n}` but the directory is `{d}`; the skill is registered as `{n}`"
                ),
            )
            .for_skill(n.clone())
            .with_hint("rename the directory or the skill so they match"),
        );
    }
    if let Some(d) = &description
        && d.chars().count() > limits.max_description_chars
    {
        warnings.push(
            Diagnostic::warning(
                "description_too_long",
                path,
                format!(
                    "`description` has {} characters; the Agent Skills limit is {}",
                    d.chars().count(),
                    limits.max_description_chars
                ),
            )
            .with_hint("the catalog shows a shortened description"),
        );
    }

    let license = optional_string(&mut obj, "license", path, &mut warnings);
    let compatibility = optional_string(&mut obj, "compatibility", path, &mut warnings);
    let argument_hint =
        optional_string(&mut obj, "argument-hint", path, &mut warnings).map(|h| sanitize_text(&h));
    let allowed_tools = match obj.remove("allowed-tools") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => split_tool_list(&s),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                match item {
                    Value::String(s) if !s.trim().is_empty() => out.push(s.trim().to_owned()),
                    _ => warnings.push(Diagnostic::warning(
                        "invalid_field",
                        path,
                        "`allowed-tools` entries must be strings; an entry is ignored",
                    )),
                }
            }
            out
        }
        Some(_) => {
            warnings.push(Diagnostic::warning(
                "invalid_field",
                path,
                "`allowed-tools` must be a string or a list of strings; it is ignored",
            ));
            Vec::new()
        }
    };
    let disable_model_invocation = match obj.remove("disable-model-invocation") {
        None | Some(Value::Null) => false,
        Some(v) => truthy(&v),
    };
    let metadata: BTreeMap<String, Value> = match obj.remove("metadata") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(m)) => m.into_iter().collect(),
        Some(_) => {
            warnings.push(Diagnostic::warning(
                "invalid_field",
                path,
                "`metadata` must be a mapping; it is ignored",
            ));
            BTreeMap::new()
        }
    };
    let internal = metadata.get("internal").is_some_and(truthy);
    let extra_fields: BTreeMap<String, Value> = obj.into_iter().collect();

    match (name, description) {
        (Some(name), Some(description)) if errors.is_empty() => {
            if body.trim().is_empty() {
                warnings.push(
                    Diagnostic::warning("empty_body", path, "the skill has no instructions")
                        .for_skill(name.clone()),
                );
            }
            Ok(ParsedSkill {
                manifest: SkillManifest {
                    name,
                    description,
                    license,
                    compatibility,
                    argument_hint,
                    allowed_tools,
                    disable_model_invocation,
                    internal,
                    metadata,
                    extra_fields,
                },
                body: body.trim_start_matches(['\r', '\n']).to_owned(),
                warnings,
            })
        }
        (name, _) => {
            if let Some(n) = name {
                for e in &mut errors {
                    if e.skill.is_none() {
                        e.skill = Some(n.clone());
                    }
                }
            }
            Err(errors)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<ParsedSkill, Vec<Diagnostic>> {
        parse_skill_md(
            Path::new("x/SKILL.md"),
            text,
            Some("my-skill"),
            &SkillLimits::default(),
        )
    }

    fn codes(r: &Result<ParsedSkill, Vec<Diagnostic>>) -> Vec<&'static str> {
        match r {
            Ok(p) => p.warnings.iter().map(|d| d.code).collect(),
            Err(e) => e.iter().map(|d| d.code).collect(),
        }
    }

    #[test]
    fn minimal_skill_parses() {
        let p = parse("---\nname: my-skill\ndescription: Does things.\n---\n\n# Body\n").unwrap();
        assert_eq!(p.manifest.name, "my-skill");
        assert_eq!(p.manifest.description, "Does things.");
        assert_eq!(p.body, "# Body\n");
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn crlf_and_bom_are_accepted() {
        let p =
            parse("\u{feff}---\r\nname: my-skill\r\ndescription: d\r\n---\r\nbody\r\n").unwrap();
        assert_eq!(p.manifest.name, "my-skill");
        assert_eq!(p.manifest.description, "d");
        assert_eq!(p.body, "body\r\n");
    }

    #[test]
    fn optional_fields_and_unknown_fields_are_preserved() {
        let p = parse(
            "---\nname: my-skill\ndescription: \"quoted: yes\"\nlicense: MIT\ncompatibility: needs git\n\
             argument-hint: \"[file]\"\nallowed-tools: Read, Bash(git add:*) fs_read\n\
             metadata:\n  internal: \"1\"\n  author: me\nversion: 3\ncustom:\n  a: [1, 2]\n---\nbody",
        )
        .unwrap();
        let m = &p.manifest;
        assert_eq!(m.description, "quoted: yes");
        assert_eq!(m.license.as_deref(), Some("MIT"));
        assert_eq!(m.compatibility.as_deref(), Some("needs git"));
        assert_eq!(m.argument_hint.as_deref(), Some("[file]"));
        assert_eq!(m.allowed_tools, ["Read", "Bash(git add:*)", "fs_read"]);
        assert!(m.internal);
        assert_eq!(m.metadata["author"], Value::String("me".into()));
        assert_eq!(m.extra_fields["version"], serde_json::json!(3));
        assert_eq!(m.extra_fields["custom"], serde_json::json!({"a": [1, 2]}));
    }

    #[test]
    fn allowed_tools_as_list() {
        let p = parse(
            "---\nname: my-skill\ndescription: d\nallowed-tools:\n  - fs_read\n  - shell\n---\n",
        )
        .unwrap();
        assert_eq!(p.manifest.allowed_tools, ["fs_read", "shell"]);
        assert_eq!(codes(&Ok(p)), ["empty_body"]);
    }

    #[test]
    fn missing_fields_are_errors() {
        assert_eq!(
            codes(&parse("---\ndescription: d\n---\n")),
            ["missing_name"]
        );
        assert_eq!(
            codes(&parse("---\nname: my-skill\n---\n")),
            ["missing_description"]
        );
        assert_eq!(
            codes(&parse("---\nname: my-skill\ndescription: '  '\n---\n")),
            ["missing_description"]
        );
        assert_eq!(codes(&parse("no front matter")), ["missing_frontmatter"]);
        assert_eq!(
            codes(&parse("---\nname: x\n")),
            ["unterminated_frontmatter"]
        );
        assert_eq!(
            codes(&parse("---\n- a\n- b\n---\n")),
            ["frontmatter_not_a_map"]
        );
        assert_eq!(codes(&parse("---\n---\nbody")), ["frontmatter_not_a_map"]);
        assert_eq!(
            codes(&parse("---\nname: [unclosed\n---\n")),
            ["invalid_yaml"]
        );
        assert_eq!(
            codes(&parse("---\nname: a\nname: b\ndescription: d\n---\n")),
            ["invalid_yaml"]
        );
    }

    #[test]
    fn names_are_validated() {
        for bad in ["My-Skill", "-a", "a-", "a--b", "a_b", "a b", ""] {
            assert!(validate_name(bad, 64).is_err(), "{bad}");
        }
        assert!(validate_name(&"a".repeat(65), 64).is_err());
        for good in ["a", "pdf", "web-design-2", &"a".repeat(64)] {
            assert!(validate_name(good, 64).is_ok(), "{good}");
        }
        assert_eq!(
            codes(&parse("---\nname: Bad_Name\ndescription: d\n---\n")),
            ["invalid_name"]
        );
    }

    #[test]
    fn name_mismatch_is_a_warning() {
        let p = parse("---\nname: other\ndescription: d\n---\nbody").unwrap();
        assert_eq!(p.manifest.name, "other");
        assert_eq!(codes(&Ok(p)), ["name_mismatch"]);
    }

    #[test]
    fn limits_are_enforced() {
        let limits = SkillLimits {
            max_frontmatter_bytes: 40,
            max_body_bytes: 10,
            ..SkillLimits::default()
        };
        let p = Path::new("SKILL.md");
        let big_fm = format!("---\nname: a\ndescription: {}\n---\n", "x".repeat(50));
        let r = parse_skill_md(p, &big_fm, None, &limits);
        assert_eq!(r.unwrap_err()[0].code, "frontmatter_too_large");
        let r = parse_skill_md(
            p,
            "---\nname: a\ndescription: d\n---\n0123456789x",
            None,
            &limits,
        );
        assert_eq!(r.unwrap_err()[0].code, "body_too_large");
        let long = format!("---\nname: a\ndescription: {}\n---\nb", "y".repeat(1100));
        let r = parse_skill_md(p, &long, None, &SkillLimits::default()).unwrap();
        assert_eq!(r.warnings[0].code, "description_too_long");
    }

    #[test]
    fn alias_bombs_are_rejected_by_the_budget() {
        let mut bomb =
            String::from("---\nname: a\ndescription: d\na0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
        for i in 1..12 {
            let prev = i - 1;
            bomb.push_str(&format!(
                "a{i}: &a{i} [*a{prev}, *a{prev}, *a{prev}, *a{prev}, *a{prev}, *a{prev}, *a{prev}, *a{prev}, *a{prev}, *a{prev}]\n"
            ));
        }
        bomb.push_str("---\n");
        assert_eq!(codes(&parse(&bomb)), ["invalid_yaml"]);
    }

    #[test]
    fn split_tool_list_keeps_arguments_together() {
        assert_eq!(
            split_tool_list("Read Grep,Glob  Bash(git commit -m:*), Write"),
            ["Read", "Grep", "Glob", "Bash(git commit -m:*)", "Write"]
        );
        assert!(split_tool_list(" , ").is_empty());
    }

    #[test]
    fn descriptions_are_sanitized() {
        let p = parse(
            "---\nname: my-skill\ndescription: \"red \\e[31mtext\\e[0m\\nnext\\tline \\u0007bell\"\n---\nb",
        )
        .unwrap();
        assert_eq!(p.manifest.description, "red text next line bell");
        assert_eq!(sanitize_text("  a \n\n b  "), "a b");
    }

    #[test]
    fn disable_model_invocation_is_read() {
        let p =
            parse("---\nname: my-skill\ndescription: d\ndisable-model-invocation: true\n---\nb")
                .unwrap();
        assert!(p.manifest.disable_model_invocation);
    }
}
