//! Text processing of one instruction file: HTML comment stripping, `@path`
//! import extraction and rule front matter.
//!
//! Markdown awareness is deliberately small: fenced code blocks (```` ``` ````
//! and `~~~`) and inline code spans (backticks) are recognised, everything
//! else is plain text. That is what Claude Code documents: imports are not
//! parsed inside code, a backticked `` `@README` `` stays literal, and HTML
//! comments are stripped except inside code blocks.

/// Whether `line` opens or closes a fenced code block; returns the fence
/// character and its run length.
fn fence(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    let c = t.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let run = t.chars().take_while(|&x| x == c).count();
    (run >= 3).then_some((c, run))
}

/// Tracks fenced code blocks line by line.
#[derive(Debug, Default)]
struct Fences {
    open: Option<(char, usize)>,
}

impl Fences {
    /// Feed one line; true when the line is inside (or delimits) a fence.
    fn code_line(&mut self, line: &str) -> bool {
        match (self.open, fence(line)) {
            (None, Some(f)) => {
                self.open = Some(f);
                true
            }
            (Some((c, n)), Some((c2, n2))) if c == c2 && n2 >= n => {
                // A closing fence has no info string.
                if line.trim().chars().all(|x| x == c) {
                    self.open = None;
                }
                true
            }
            (Some(_), _) => true,
            (None, None) => false,
        }
    }
}

/// Remove HTML comments (`<!-- ... -->`, possibly spanning lines) outside
/// fenced code blocks. A line that only held a comment disappears; comments
/// inside code blocks are kept verbatim.
#[must_use]
pub fn strip_html_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fences = Fences::default();
    let mut in_comment = false;
    for line in text.split_inclusive('\n') {
        if !in_comment && fences.code_line(line) {
            out.push_str(line);
            continue;
        }
        let mut kept = String::new();
        let mut rest = line;
        let mut removed = in_comment;
        loop {
            if in_comment {
                match rest.find("-->") {
                    Some(i) => {
                        rest = &rest[i + 3..];
                        in_comment = false;
                    }
                    None => break,
                }
            } else {
                match rest.find("<!--") {
                    Some(i) => {
                        kept.push_str(&rest[..i]);
                        rest = &rest[i + 4..];
                        in_comment = true;
                        removed = true;
                    }
                    None => {
                        kept.push_str(rest);
                        break;
                    }
                }
            }
        }
        if removed || in_comment {
            // Drop lines the comment emptied entirely.
            if kept.trim().is_empty() {
                continue;
            }
            if line.ends_with('\n') && !kept.ends_with('\n') {
                kept.push('\n');
            }
        }
        out.push_str(&kept);
    }
    out
}

/// One `@path` reference found in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRef {
    /// The path as written (escapes resolved, trailing punctuation removed).
    pub path: String,
    /// 1-based line number.
    pub line: usize,
}

/// Characters that end a sentence rather than a path.
const TRAILING: &[char] = &['.', ',', ';', ':', ')', ']', '!', '?', '"', '\''];

/// Every `@path` import of `text`, in order of appearance. An import starts
/// with `@` at the start of a line or after whitespace (so `user@example.com`
/// is not one), runs to the next unescaped whitespace (`\ ` is a literal
/// space) and is ignored inside fenced code blocks and inline code spans.
#[must_use]
pub fn find_imports(text: &str) -> Vec<ImportRef> {
    let mut out = Vec::new();
    let mut fences = Fences::default();
    for (n, line) in text.lines().enumerate() {
        if fences.code_line(line) {
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut in_code: Option<usize> = None;
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '`' {
                let run = chars[i..].iter().take_while(|&&x| x == '`').count();
                match in_code {
                    None => in_code = Some(run),
                    Some(r) if r == run => in_code = None,
                    Some(_) => {}
                }
                i += run;
                continue;
            }
            if c == '@' && in_code.is_none() && (i == 0 || chars[i - 1].is_whitespace()) {
                let mut path = String::new();
                let mut j = i + 1;
                while j < chars.len() {
                    match chars[j] {
                        '\\' if chars.get(j + 1) == Some(&' ') => {
                            path.push(' ');
                            j += 2;
                        }
                        ch if ch.is_whitespace() || ch == '`' => break,
                        ch => {
                            path.push(ch);
                            j += 1;
                        }
                    }
                }
                let trimmed = path.trim_end_matches(TRAILING);
                if !trimmed.is_empty() && !trimmed.starts_with('@') {
                    out.push(ImportRef {
                        path: trimmed.to_owned(),
                        line: n + 1,
                    });
                }
                i = j;
                continue;
            }
            i += 1;
        }
    }
    out
}

/// A rule file split into its front matter and body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuleFile {
    /// `paths:` globs; empty for an unscoped rule.
    pub paths: Vec<String>,
    /// The body the model sees (front matter removed).
    pub body: String,
    /// The front matter could not be parsed (the rule is treated as
    /// unscoped and a diagnostic is reported).
    pub invalid_frontmatter: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(untagged)]
enum PathsField {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, serde::Deserialize)]
struct Frontmatter {
    #[serde(default)]
    paths: Option<PathsField>,
}

fn yaml_options() -> serde_saphyr::Options {
    serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: 8,
            max_nodes: 4_096,
            max_events: 16_384,
            max_aliases: 0,
            max_anchors: 0,
            max_documents: 1,
        },
    }
}

/// Split `text` into YAML front matter (between leading `---` lines) and the
/// body. Only `paths` is read; other keys are ignored, as in Claude Code.
#[must_use]
pub fn parse_rule(text: &str) -> RuleFile {
    let Some((fm, body)) = split_frontmatter(text) else {
        return RuleFile {
            paths: Vec::new(),
            body: text.to_owned(),
            invalid_frontmatter: None,
        };
    };
    if fm.trim().is_empty() {
        return RuleFile {
            body: body.to_owned(),
            ..RuleFile::default()
        };
    }
    match serde_saphyr::from_str_with_options::<Frontmatter>(fm, yaml_options()) {
        Ok(f) => {
            let paths = match f.paths {
                None => Vec::new(),
                Some(PathsField::One(s)) => s
                    .split(',')
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty())
                    .collect(),
                Some(PathsField::Many(v)) => v
                    .into_iter()
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty())
                    .collect(),
            };
            RuleFile {
                paths,
                body: body.to_owned(),
                invalid_frontmatter: None,
            }
        }
        Err(e) => RuleFile {
            paths: Vec::new(),
            body: body.to_owned(),
            invalid_frontmatter: Some(e.to_string()),
        },
    }
}

fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (first, after) = match text.find('\n') {
        Some(i) => (&text[..i], &text[i + 1..]),
        None => return None,
    };
    if first.trim_end() != "---" {
        return None;
    }
    let mut offset = 0;
    loop {
        let end = after[offset..].find('\n').map(|i| offset + i);
        let line = &after[offset..end.unwrap_or(after.len())];
        if matches!(line.trim_end(), "---" | "...") {
            let body = end.map_or("", |e| &after[e + 1..]);
            return Some((&after[..offset], body));
        }
        offset = end? + 1;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn paths(text: &str) -> Vec<String> {
        find_imports(text).into_iter().map(|i| i.path).collect()
    }

    #[test]
    fn comments_are_stripped_outside_code_only() {
        let text = "a\n<!-- hidden\nstill hidden -->\nb <!-- x --> c\n```\n<!-- kept -->\n```\n";
        let out = strip_html_comments(text);
        assert_eq!(out, "a\nb  c\n```\n<!-- kept -->\n```\n");
    }

    #[test]
    fn imports_skip_code_spans_fences_and_emails() {
        let text = "See @docs/a.md and `@README` and mail me@x.com.\n\
                    ```\n@in-fence.md\n```\n\
                    ~~~md\n@also-fenced.md\n~~~\n\
                    @b.md, then (@c.md) @my\\ file.md\n";
        assert_eq!(paths(text), ["docs/a.md", "b.md", "my file.md"]);
    }

    #[test]
    fn import_after_code_span_on_same_line_is_found() {
        assert_eq!(paths("`code` @x.md"), ["x.md"]);
        assert_eq!(paths("``a ` b`` @y.md"), ["y.md"]);
        assert_eq!(paths("@@weird"), Vec::<String>::new());
    }

    #[test]
    fn rule_frontmatter_forms() {
        let r = parse_rule("---\npaths: [\"**/*.py\", \"src/**\"]\n---\nUse black.\n");
        assert_eq!(r.paths, ["**/*.py", "src/**"]);
        assert_eq!(r.body, "Use black.\n");
        let r = parse_rule("---\npaths:\n  - a/**\n---\nbody");
        assert_eq!(r.paths, ["a/**"]);
        let r = parse_rule("---\npaths: \"x/*.rs, y/*.rs\"\nother: 1\n---\nb");
        assert_eq!(r.paths, ["x/*.rs", "y/*.rs"]);
        let r = parse_rule("no front matter");
        assert!(r.paths.is_empty());
        assert_eq!(r.body, "no front matter");
        let r = parse_rule("---\npaths: [unclosed\n---\nb");
        assert!(r.invalid_frontmatter.is_some());
        assert_eq!(r.body, "b");
    }
}
