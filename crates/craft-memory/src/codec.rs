//! The Claude Code memory file layout, for `memory.export` and `memory.import`.
//!
//! One Markdown file per memory with YAML-style frontmatter, as Claude Code
//! writes it (observed on disk, capture `05` of the memory study):
//!
//! ```text
//! ---
//! name: probe-command-and-answer-style
//! description: Project canary build command and preferred terse response style.
//! metadata:
//!   node_type: memory
//!   type: project
//!   originSessionId: 31a32266-5cc6-4d35-beb6-f920d4530b7c
//!   modified: 2026-12-02T09:23:31.800Z
//! ---
//!
//! In this project, the canary build command is `make probe-7731`. ...
//! ```
//!
//! plus a `MEMORY.md` index with one `- [Title](file.md) — hook` line per file.
//!
//! The parser reads the subset of YAML this layout uses: top-level
//! `key: scalar` fields, one level of `key:` blocks of `key: scalar` fields,
//! plain, single-quoted and double-quoted scalars, and comments. Anything else
//! (lists, deeper nesting) is kept **verbatim** as [`Field::Raw`], so unknown
//! fields survive an import/export round trip. No YAML library is involved:
//! the input is untrusted and the layout is tiny.
//!
//! Round-trip guarantee: `MemoryFile::parse(&f.render()) == Ok(f)` for every
//! file whose keys are valid and whose scalars are single-line (tested by
//! property). Rendering chooses quoting itself, so `render(parse(text))` equals
//! `text` only when `text` used the same quoting (Claude Code's files do).

use chrono::{DateTime, SecondsFormat, Utc};
use craft_domain::entities::{MemoryEntry, MemoryName, MemoryType};
use thiserror::Error;

use crate::slug::slugify;

/// A frontmatter or `MEMORY.md` parse failure. Messages name the line, never
/// its content.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CodecError {
    /// The file does not start with a `---` line.
    #[error("missing frontmatter: the file must start with a `---` line")]
    MissingFrontmatter,
    /// No closing `---` line.
    #[error("unterminated frontmatter: no closing `---` line")]
    Unterminated,
    /// A frontmatter line is not `key: value`.
    #[error("frontmatter line {line} is not a `key: value` field")]
    BadLine {
        /// 1-based line number in the file.
        line: usize,
    },
    /// A quoted scalar is not closed or has a bad escape.
    #[error("frontmatter line {line} has a malformed quoted value")]
    BadQuote {
        /// 1-based line number in the file.
        line: usize,
    },
    /// A required field is missing or empty.
    #[error("frontmatter field `{0}` is missing")]
    MissingField(&'static str),
    /// A field has an unusable value.
    #[error("frontmatter field `{field}` is invalid: {reason}")]
    InvalidField {
        /// Field.
        field: &'static str,
        /// Why.
        reason: String,
    },
}

/// One frontmatter entry, in file order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    /// `key: value`.
    Scalar {
        /// Key.
        key: String,
        /// Decoded value.
        value: String,
    },
    /// `key:` followed by indented `key: value` fields.
    Block {
        /// Key.
        key: String,
        /// Nested fields (scalars, raw or comments).
        fields: Vec<Field>,
    },
    /// `key:` (or `key: value`) followed by indented lines that are not simple
    /// fields (a list, deeper nesting); kept verbatim. `text` is every line of
    /// the field after the key line, newline-separated.
    Raw {
        /// Key.
        key: String,
        /// Text after `key:` on the key line (may be empty).
        head: String,
        /// The following indented lines, verbatim.
        text: String,
    },
    /// A comment or blank line, verbatim.
    Verbatim(String),
}

/// Ordered frontmatter fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frontmatter {
    /// Fields in file order.
    pub fields: Vec<Field>,
}

impl Frontmatter {
    /// The scalar value of a top-level key.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.iter().find_map(|f| match f {
            Field::Scalar { key: k, value } if k == key => Some(value.as_str()),
            _ => None,
        })
    }

    /// The scalar value of `block.key`.
    #[must_use]
    pub fn get_in(&self, block: &str, key: &str) -> Option<&str> {
        self.fields.iter().find_map(|f| match f {
            Field::Block { key: b, fields } if b == block => fields.iter().find_map(|g| match g {
                Field::Scalar { key: k, value } if k == key => Some(value.as_str()),
                _ => None,
            }),
            _ => None,
        })
    }

    fn render_into(&self, out: &mut String) {
        for f in &self.fields {
            render_field(f, "", out);
        }
    }
}

fn render_field(f: &Field, indent: &str, out: &mut String) {
    match f {
        Field::Scalar { key, value } => {
            out.push_str(indent);
            out.push_str(key);
            out.push(':');
            if !value.is_empty() || needs_quotes(value) {
                out.push(' ');
                out.push_str(&quote(value));
            }
            out.push('\n');
        }
        Field::Block { key, fields } => {
            out.push_str(indent);
            out.push_str(key);
            out.push_str(":\n");
            let inner = format!("{indent}  ");
            for g in fields {
                render_field(g, &inner, out);
            }
        }
        Field::Raw { key, head, text } => {
            out.push_str(indent);
            out.push_str(key);
            out.push(':');
            if !head.is_empty() {
                out.push(' ');
                out.push_str(head);
            }
            out.push('\n');
            if !text.is_empty() {
                out.push_str(text);
                out.push('\n');
            }
        }
        Field::Verbatim(line) => {
            out.push_str(indent);
            out.push_str(line);
            out.push('\n');
        }
    }
}

/// Whether a scalar must be quoted to read back as the same string.
fn needs_quotes(v: &str) -> bool {
    if v.is_empty() {
        return true;
    }
    let first = v.chars().next().unwrap_or(' ');
    let reserved_start = matches!(
        first,
        '-' | '?'
            | ':'
            | ','
            | '['
            | ']'
            | '{'
            | '}'
            | '#'
            | '&'
            | '*'
            | '!'
            | '|'
            | '>'
            | '\''
            | '"'
            | '%'
            | '@'
            | '`'
    );
    let special = matches!(
        v.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "~" | "yes" | "no" | "on" | "off"
    );
    reserved_start
        || special
        || v != v.trim()
        || v.contains(": ")
        || v.contains(" #")
        || v.ends_with(':')
        || v.chars().any(char::is_control)
        || v.parse::<f64>().is_ok()
}

fn quote(v: &str) -> String {
    if !needs_quotes(v) {
        return v.to_owned();
    }
    let mut s = String::with_capacity(v.len() + 2);
    s.push('"');
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\t' => s.push_str("\\t"),
            '\r' => s.push_str("\\r"),
            c if c.is_control() => s.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

fn unquote(raw: &str, line: usize) -> Result<String, CodecError> {
    let bad = || CodecError::BadQuote { line };
    if let Some(rest) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        loop {
            match chars.next().ok_or_else(bad)? {
                '"' => break,
                '\\' => match chars.next().ok_or_else(bad)? {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '0' => out.push('\0'),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        let code = u32::from_str_radix(&hex, 16).map_err(|_| bad())?;
                        out.push(char::from_u32(code).ok_or_else(bad)?);
                    }
                    _ => return Err(bad()),
                },
                c => out.push(c),
            }
        }
        let tail = chars.as_str().trim();
        if tail.is_empty() || tail.starts_with('#') {
            Ok(out)
        } else {
            Err(bad())
        }
    } else if let Some(rest) = raw.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = rest.chars().peekable();
        loop {
            match chars.next().ok_or_else(bad)? {
                '\'' if chars.peek() == Some(&'\'') => {
                    chars.next();
                    out.push('\'');
                }
                '\'' => break,
                c => out.push(c),
            }
        }
        let tail: String = chars.collect();
        let tail = tail.trim();
        if tail.is_empty() || tail.starts_with('#') {
            Ok(out)
        } else {
            Err(bad())
        }
    } else {
        // Plain scalar: a ` #` starts a comment.
        let v = raw.find(" #").map_or(raw, |i| &raw[..i]);
        Ok(v.trim().to_owned())
    }
}

fn is_key(k: &str) -> bool {
    !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

/// Split `key: rest` (or `key:`); `None` when the line is not a field.
fn split_field(line: &str) -> Option<(&str, &str)> {
    let (k, rest) = line.split_once(':')?;
    if !is_key(k) {
        return None;
    }
    if rest.is_empty() {
        return Some((k, ""));
    }
    rest.strip_prefix(' ').map(|r| (k, r.trim_end()))
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_comment_or_blank(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

fn parse_fields(lines: &[&str], first_line_no: usize) -> Result<Vec<Field>, CodecError> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let line_no = first_line_no + i;
        if is_comment_or_blank(line) {
            out.push(Field::Verbatim(line.to_owned()));
            i += 1;
            continue;
        }
        if indent_of(line) != 0 {
            return Err(CodecError::BadLine { line: line_no });
        }
        let (key, rest) = split_field(line).ok_or(CodecError::BadLine { line: line_no })?;
        // Collect the indented continuation lines.
        let mut j = i + 1;
        while j < lines.len() && (indent_of(lines[j]) > 0 || lines[j].trim().is_empty()) {
            j += 1;
        }
        // Trailing blank lines belong to the next field, not this one.
        while j > i + 1 && lines[j - 1].trim().is_empty() {
            j -= 1;
        }
        let children = &lines[i + 1..j];
        if children.is_empty() {
            out.push(Field::Scalar {
                key: key.to_owned(),
                value: unquote(rest, line_no)?,
            });
        } else if rest.is_empty()
            && children.iter().all(|c| {
                indent_of(c) == 2 && (split_field(&c[2..]).is_some() || is_comment_or_blank(c))
            })
            && children.iter().all(|c| {
                // A nested key line must not open a deeper block.
                split_field(c.trim_start())
                    .is_none_or(|(_, r)| !r.is_empty() || is_comment_or_blank(c))
            })
        {
            let mut fields = Vec::with_capacity(children.len());
            for (n, c) in children.iter().enumerate() {
                let cno = line_no + 1 + n;
                if is_comment_or_blank(c) {
                    fields.push(Field::Verbatim(c.trim_start_matches(' ').to_owned()));
                    continue;
                }
                let (k, r) = split_field(&c[2..]).ok_or(CodecError::BadLine { line: cno })?;
                fields.push(Field::Scalar {
                    key: k.to_owned(),
                    value: unquote(r, cno)?,
                });
            }
            out.push(Field::Block {
                key: key.to_owned(),
                fields,
            });
        } else {
            out.push(Field::Raw {
                key: key.to_owned(),
                head: rest.to_owned(),
                text: children.join("\n"),
            });
        }
        i = j;
    }
    Ok(out)
}

/// One memory file: frontmatter plus Markdown body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryFile {
    /// Frontmatter.
    pub frontmatter: Frontmatter,
    /// Body without the separating blank line and the final newline.
    pub body: String,
}

impl MemoryFile {
    /// Render: `---`, the fields, `---`, a blank line, the body, a newline. An
    /// empty body renders no blank line.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::from("---\n");
        self.frontmatter.render_into(&mut out);
        out.push_str("---\n");
        if !self.body.is_empty() {
            out.push('\n');
            out.push_str(&self.body);
            out.push('\n');
        }
        out
    }

    /// Parse a file. `\r\n` line endings are accepted.
    pub fn parse(text: &str) -> Result<Self, CodecError> {
        let text = text.replace("\r\n", "\n");
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
        let rest = text
            .strip_prefix("---\n")
            .ok_or(CodecError::MissingFrontmatter)?;
        let (fm, body) = if let Some(body) = rest.strip_prefix("---\n") {
            ("", body)
        } else if rest == "---" {
            ("", "")
        } else {
            let end = rest.find("\n---\n").map(|i| (i, i + 5)).or_else(|| {
                rest.strip_suffix("\n---")
                    .map(|head| (head.len(), rest.len()))
            });
            let (fm_end, body_start) = end.ok_or(CodecError::Unterminated)?;
            (&rest[..fm_end], &rest[body_start..])
        };
        let lines: Vec<&str> = if fm.is_empty() {
            Vec::new()
        } else {
            fm.split('\n').collect()
        };
        let fields = parse_fields(&lines, 2)?;
        let body = body.strip_prefix('\n').unwrap_or(body);
        let body = body.strip_suffix('\n').unwrap_or(body);
        Ok(Self {
            frontmatter: Frontmatter { fields },
            body: body.to_owned(),
        })
    }

    /// The Claude Code file of `entry`: `name`, `description`, then `metadata`
    /// with `node_type: memory`, `type`, `originSessionId` (when the current
    /// revision was written in a session) and `modified` (ISO 8601, ms, `Z`).
    #[must_use]
    pub fn from_entry(entry: &MemoryEntry) -> Self {
        let scalar = |k: &str, v: String| Field::Scalar {
            key: k.to_owned(),
            value: v,
        };
        let mut meta = vec![
            scalar("node_type", "memory".to_owned()),
            scalar("type", entry.content.memory_type.as_str().to_owned()),
        ];
        if let Some(s) = entry.origin.session_id {
            meta.push(scalar("originSessionId", s.to_string()));
        }
        meta.push(scalar("modified", format_modified(entry.modified_at)));
        Self {
            frontmatter: Frontmatter {
                fields: vec![
                    scalar("name", entry.content.name.as_str().to_owned()),
                    scalar("description", entry.content.description.clone()),
                    Field::Block {
                        key: "metadata".to_owned(),
                        fields: meta,
                    },
                ],
            },
            body: entry.content.body.clone(),
        }
    }

    /// The memory this file describes, for import. The name is the
    /// frontmatter `name` (or `fallback_name`, usually the file stem),
    /// slugified; the type is `metadata.type` or a top-level `type`. Text is
    /// returned unsanitised: the caller runs [`prepare`](crate::prepare).
    pub fn to_import(&self, fallback_name: Option<&str>) -> Result<ImportedMemory, CodecError> {
        let fm = &self.frontmatter;
        let raw_name = fm
            .get("name")
            .filter(|n| !n.trim().is_empty())
            .or(fallback_name)
            .ok_or(CodecError::MissingField("name"))?;
        let name = slugify(raw_name).ok_or_else(|| CodecError::InvalidField {
            field: "name",
            reason: "has no letters or digits".to_owned(),
        })?;
        let description = fm
            .get("description")
            .filter(|d| !d.trim().is_empty())
            .ok_or(CodecError::MissingField("description"))?
            .to_owned();
        let type_text = fm
            .get_in("metadata", "type")
            .or_else(|| fm.get("type"))
            .ok_or(CodecError::MissingField("type"))?;
        let memory_type = MemoryType::parse(type_text).map_err(|e| CodecError::InvalidField {
            field: "type",
            reason: e.message,
        })?;
        let modified = fm
            .get_in("metadata", "modified")
            .or_else(|| fm.get("modified"))
            .and_then(|m| DateTime::parse_from_rfc3339(m).ok())
            .map(|d| d.with_timezone(&Utc));
        Ok(ImportedMemory {
            name,
            memory_type,
            description,
            body: self.body.clone(),
            modified,
        })
    }
}

/// `modified` as Claude Code writes it: `2026-12-02T09:23:31.800Z`.
#[must_use]
pub fn format_modified(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A memory read from an exported file, before sanitising.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedMemory {
    /// Slugified name.
    pub name: MemoryName,
    /// Type.
    pub memory_type: MemoryType,
    /// Description as written.
    pub description: String,
    /// Body as written.
    pub body: String,
    /// `modified`, when present and valid.
    pub modified: Option<DateTime<Utc>>,
}

/// One line of `MEMORY.md`: `- [Title](file.md) — hook`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryMdLine {
    /// Link text.
    pub title: String,
    /// Relative file name.
    pub file: String,
    /// One-line hook (may be empty).
    pub hook: String,
}

impl MemoryMdLine {
    /// The line for `entry`: title from the name, file `<name>.md`, the
    /// description as hook.
    #[must_use]
    pub fn from_entry(entry: &MemoryEntry) -> Self {
        Self {
            title: title_from_name(&entry.content.name),
            file: file_name(&entry.content.name),
            hook: entry.content.description.clone(),
        }
    }

    /// Render the line.
    #[must_use]
    pub fn render(&self) -> String {
        if self.hook.is_empty() {
            format!("- [{}]({})", self.title, self.file)
        } else {
            format!("- [{}]({}) — {}", self.title, self.file, self.hook)
        }
    }

    /// Parse one line; `None` for lines that are not index entries.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let rest = line.trim().strip_prefix("- [")?;
        let (title, rest) = rest.split_once("](")?;
        let (file, rest) = rest.split_once(')')?;
        let rest = rest.trim();
        let hook = rest
            .strip_prefix('—')
            .or_else(|| rest.strip_prefix("--"))
            .or_else(|| rest.strip_prefix('-'))
            .or_else(|| rest.strip_prefix(':'))
            .unwrap_or(rest)
            .trim();
        Some(Self {
            title: title.to_owned(),
            file: file.trim().to_owned(),
            hook: hook.to_owned(),
        })
    }
}

/// `MEMORY.md` for `entries` (active only), sorted by name.
#[must_use]
pub fn render_memory_md(entries: &[MemoryEntry]) -> String {
    let mut active: Vec<&MemoryEntry> = entries.iter().filter(|e| e.is_active()).collect();
    active.sort_by(|a, b| a.content.name.cmp(&b.content.name).then(a.id.cmp(&b.id)));
    let mut out = String::new();
    for e in active {
        out.push_str(&MemoryMdLine::from_entry(e).render());
        out.push('\n');
    }
    out
}

/// The entry lines of a `MEMORY.md`.
#[must_use]
pub fn parse_memory_md(text: &str) -> Vec<MemoryMdLine> {
    text.lines().filter_map(MemoryMdLine::parse).collect()
}

/// `probe-command-and-answer-style` -> `Probe command and answer style`.
#[must_use]
pub fn title_from_name(name: &MemoryName) -> String {
    let spaced = name.as_str().replace('-', " ");
    let mut chars = spaced.chars();
    chars.next().map_or_else(String::new, |c| {
        c.to_ascii_uppercase().to_string() + chars.as_str()
    })
}

/// Export file name of a memory: `<name>.md` (names are slugs, so this is
/// always a single safe path segment).
#[must_use]
pub fn file_name(name: &MemoryName) -> String {
    format!("{}.md", name.as_str())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use craft_domain::entities::{
        MemoryActor, MemoryContent, MemoryOrigin, MemoryScope, MemoryStatus,
    };
    use craft_domain::ids::{MemoryId, ProjectId, SessionId};
    use proptest::prelude::*;

    /// Capture 05, "on disk" block (Claude Code 2.1.334), verbatim.
    const CAPTURE_05: &str = "---\n\
name: probe-command-and-answer-style\n\
description: Project canary build command and preferred terse response style.\n\
metadata:\n\
\x20 node_type: memory\n\
\x20 type: project\n\
\x20 originSessionId: 31a32266-5cc6-4d35-beb6-f920d4530b7c\n\
\x20 modified: 2026-12-02T09:23:31.800Z\n\
---\n\
\n\
In this project, the canary build command is `make probe-7731`. The user prefers terse answers with no preamble.\n\
\n\
**Why:** These are durable project workflow and communication preferences for future sessions.\n\
**How to apply:** Use `make probe-7731` when referring to or running the canary build, and answer concisely without introductory preamble.\n";

    const CAPTURE_05_INDEX: &str = "- [Probe command and answer style](probe-command-and-answer-style.md) — project canary build command and terse response preference.\n";

    fn scalar(k: &str, v: &str) -> Field {
        Field::Scalar {
            key: k.to_owned(),
            value: v.to_owned(),
        }
    }

    #[test]
    fn capture_05_parses_and_renders_byte_for_byte() {
        let f = MemoryFile::parse(CAPTURE_05).unwrap();
        assert_eq!(
            f.frontmatter.get("name"),
            Some("probe-command-and-answer-style")
        );
        assert_eq!(f.frontmatter.get_in("metadata", "type"), Some("project"));
        assert_eq!(
            f.frontmatter.get_in("metadata", "modified"),
            Some("2026-12-02T09:23:31.800Z")
        );
        assert!(f.body.starts_with("In this project"));
        assert!(f.body.ends_with("introductory preamble."));
        assert_eq!(f.render(), CAPTURE_05);

        let imported = f.to_import(None).unwrap();
        assert_eq!(imported.name.as_str(), "probe-command-and-answer-style");
        assert_eq!(imported.memory_type, MemoryType::Project);
        assert_eq!(
            imported.modified.map(format_modified).as_deref(),
            Some("2026-12-02T09:23:31.800Z")
        );
    }

    #[test]
    fn rendering_an_entry_produces_the_claude_code_layout() {
        let body = "In this project, the canary build command is `make probe-7731`. The user prefers terse answers with no preamble.\n\n**Why:** These are durable project workflow and communication preferences for future sessions.\n**How to apply:** Use `make probe-7731` when referring to or running the canary build, and answer concisely without introductory preamble.";
        let name = MemoryName::new("probe-command-and-answer-style").unwrap();
        let session = SessionId::new();
        let modified = DateTime::parse_from_rfc3339("2026-12-02T09:23:31.800Z")
            .unwrap()
            .with_timezone(&Utc);
        let entry = MemoryEntry {
            id: MemoryId::new(),
            scope: MemoryScope::Project {
                project_id: ProjectId::new(),
            },
            content: MemoryContent::new(
                name,
                MemoryType::Project,
                "Project canary build command and preferred terse response style.",
                body,
                vec![],
                vec![],
            )
            .unwrap(),
            status: MemoryStatus::Active,
            revision: 2,
            change_seq: 7,
            created_at: modified,
            modified_at: modified,
            verified_at: None,
            origin: MemoryOrigin::new(MemoryActor::Model).in_session(session),
        };
        let expected =
            CAPTURE_05.replace("31a32266-5cc6-4d35-beb6-f920d4530b7c", &session.to_string());
        assert_eq!(MemoryFile::from_entry(&entry).render(), expected);
        // The index line uses the same layout; only the hook differs (ours is
        // the description).
        let line = MemoryMdLine::from_entry(&entry);
        assert_eq!(line.title, "Probe command and answer style");
        assert_eq!(line.file, "probe-command-and-answer-style.md");
        let observed = parse_memory_md(CAPTURE_05_INDEX);
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].title, line.title);
        assert_eq!(observed[0].file, line.file);
        assert_eq!(format!("{}\n", observed[0].render()), CAPTURE_05_INDEX);
        assert_eq!(
            render_memory_md(std::slice::from_ref(&entry)),
            format!("{}\n", line.render())
        );
        let mut deleted = entry;
        deleted.status = MemoryStatus::Deleted;
        assert_eq!(render_memory_md(&[deleted]), "");
    }

    #[test]
    fn hash_in_values_and_quoting() {
        let f = MemoryFile {
            frontmatter: Frontmatter {
                fields: vec![
                    scalar("name", "x"),
                    scalar("description", "use # sparingly: really #1"),
                    scalar("a", "C# is fine"),
                    scalar("b", "true"),
                    scalar("c", "42"),
                    scalar("d", " padded "),
                    scalar("e", "say \"hi\" \\ there"),
                    scalar("f", ""),
                    scalar("g", "- dash"),
                ],
            },
            body: "b".to_owned(),
        };
        let text = f.render();
        assert!(text.contains("a: C# is fine\n"), "{text}");
        assert!(
            text.contains("description: \"use # sparingly: really #1\"\n"),
            "{text}"
        );
        assert!(text.contains("b: \"true\"\n"));
        assert_eq!(MemoryFile::parse(&text).unwrap(), f);
        // Plain values drop YAML comments; quoted ones keep `#`.
        let g =
            MemoryFile::parse("---\nname: x # comment\ndescription: 'it''s # here'\n---\nbody\n")
                .unwrap();
        assert_eq!(g.frontmatter.get("name"), Some("x"));
        assert_eq!(g.frontmatter.get("description"), Some("it's # here"));
    }

    #[test]
    fn unknown_fields_are_kept() {
        let text = "---\n\
name: n\n\
# a comment\n\
tags:\n\
\x20 - one\n\
\x20 - two\n\
description: d\n\
metadata:\n\
\x20 type: user\n\
\x20 custom: kept\n\
deep:\n\
\x20 a:\n\
\x20   b: c\n\
x-extra: q\n\
---\n\
\n\
body\n";
        let f = MemoryFile::parse(text).unwrap();
        assert_eq!(f.render(), text);
        assert_eq!(f.frontmatter.get_in("metadata", "custom"), Some("kept"));
        assert!(matches!(&f.frontmatter.fields[2], Field::Raw { key, .. } if key == "tags"));
        assert!(matches!(&f.frontmatter.fields[5], Field::Raw { key, .. } if key == "deep"));
        let imp = f.to_import(None).unwrap();
        assert_eq!(imp.memory_type, MemoryType::User);
        assert_eq!(imp.body, "body");
    }

    #[test]
    fn missing_and_malformed() {
        assert_eq!(
            MemoryFile::parse("no frontmatter"),
            Err(CodecError::MissingFrontmatter)
        );
        assert_eq!(
            MemoryFile::parse("---\nname: x\n"),
            Err(CodecError::Unterminated)
        );
        assert_eq!(
            MemoryFile::parse("---\nnot a field\n---\n"),
            Err(CodecError::BadLine { line: 2 })
        );
        assert_eq!(
            MemoryFile::parse("---\nname: \"open\n---\n"),
            Err(CodecError::BadQuote { line: 2 })
        );
        let only = MemoryFile::parse("---\n---\n").unwrap();
        assert!(only.frontmatter.fields.is_empty() && only.body.is_empty());
        let f = MemoryFile::parse("---\nname: x\n---\n").unwrap();
        assert_eq!(
            f.to_import(None),
            Err(CodecError::MissingField("description"))
        );
        let f = MemoryFile::parse("---\ndescription: d\nmetadata:\n  type: user\n---\n").unwrap();
        assert_eq!(
            f.to_import(Some("feedback_push-after-commit"))
                .unwrap()
                .name
                .as_str(),
            "feedback-push-after-commit"
        );
        assert_eq!(f.to_import(None), Err(CodecError::MissingField("name")));
        let f = MemoryFile::parse("---\nname: x\ndescription: d\ntype: other\n---\n").unwrap();
        assert!(matches!(
            f.to_import(None),
            Err(CodecError::InvalidField { field: "type", .. })
        ));
        // CRLF files parse.
        let crlf = MemoryFile::parse("---\r\nname: x\r\n---\r\n\r\nb\r\n").unwrap();
        assert_eq!(crlf.body, "b");
    }

    #[test]
    fn memory_md_variants() {
        let lines = parse_memory_md(
            "# Index\n- [A](a.md) — hook a\n- [B](b.md) - hook b\n- [C](c.md)\nprose\n",
        );
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].hook, "hook a");
        assert_eq!(lines[1].hook, "hook b");
        assert_eq!(lines[2].hook, "");
        assert_eq!(lines[2].render(), "- [C](c.md)");
    }

    fn arb_value() -> impl Strategy<Value = String> {
        // Single-line values from a palette that stresses quoting.
        proptest::collection::vec(
            prop_oneof![
                Just("a".to_owned()),
                Just(" ".to_owned()),
                Just("#".to_owned()),
                Just(":".to_owned()),
                Just("\"".to_owned()),
                Just("'".to_owned()),
                Just("\\".to_owned()),
                Just("-".to_owned()),
                Just("é".to_owned()),
                Just("1".to_owned()),
                Just("\t".to_owned()),
            ],
            0..12,
        )
        .prop_map(|v| v.concat())
    }

    fn arb_key() -> impl Strategy<Value = String> {
        "[a-z][a-zA-Z0-9_]{0,10}"
    }

    proptest! {
        #[test]
        fn render_then_parse_is_lossless(
            top in proptest::collection::vec((arb_key(), arb_value()), 0..6),
            meta in proptest::collection::vec((arb_key(), arb_value()), 0..4),
            body in "[a-z #`*\\n\\-]{0,120}",
        ) {
            let mut fields: Vec<Field> = top.into_iter().map(|(k, v)| scalar(&k, &v)).collect();
            if !meta.is_empty() {
                fields.push(Field::Block {
                    key: "metadata".to_owned(),
                    fields: meta.into_iter().map(|(k, v)| scalar(&k, &v)).collect(),
                });
            }
            let f = MemoryFile { frontmatter: Frontmatter { fields }, body };
            prop_assert_eq!(MemoryFile::parse(&f.render()), Ok(f));
        }
    }
}
