//! `[[name]]` links in memory bodies.
//!
//! A link names another memory by its slug; it may name one that does not
//! exist yet (Claude Code's rule). Links inside fenced code blocks and inline
//! code spans are text, not links. The inner text is slugified, so
//! `[[feedback_push-after-commit]]` (a Claude Code file name) links to
//! `feedback-push-after-commit`.

use craft_domain::entities::{LinkRelation, LinkSource, MemoryLink, MemoryName};

use crate::slug::slugify;

/// Visit the prose of `body`: every line segment outside fenced code blocks
/// and inline code spans, in order. `on_code` receives the inline code spans.
pub(crate) fn walk_prose(
    body: &str,
    mut on_prose: impl FnMut(&str),
    mut on_code: impl FnMut(&str),
) {
    let mut fence: Option<(char, usize)> = None;
    for line in body.split('\n') {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if indent <= 3 {
            let ch = trimmed.chars().next();
            if let Some(c @ ('`' | '~')) = ch {
                let run = trimmed.chars().take_while(|&x| x == c).count();
                if run >= 3 {
                    match fence {
                        None => {
                            fence = Some((c, run));
                            continue;
                        }
                        Some((fc, frun))
                            if fc == c && run >= frun && trimmed[run..].trim().is_empty() =>
                        {
                            fence = None;
                            continue;
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        if fence.is_some() {
            continue;
        }
        split_code_spans(line, &mut on_prose, &mut on_code);
    }
}

/// Split one line into prose and inline code spans (CommonMark backtick runs:
/// a span closes at the next run of the same length; an unclosed run is text).
fn split_code_spans(line: &str, on_prose: &mut impl FnMut(&str), on_code: &mut impl FnMut(&str)) {
    let bytes = line.as_bytes();
    let mut prose_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let open_len = bytes[i..].iter().take_while(|&&b| b == b'`').count();
        let content_start = i + open_len;
        // Find a closing run of exactly open_len backticks.
        let mut j = content_start;
        let mut close = None;
        while j < bytes.len() {
            if bytes[j] == b'`' {
                let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                if run == open_len {
                    close = Some(j);
                    break;
                }
                j += run;
            } else {
                j += 1;
            }
        }
        match close {
            Some(end) => {
                on_prose(&line[prose_start..i]);
                on_code(&line[content_start..end]);
                i = end + open_len;
                prose_start = i;
            }
            None => i = content_start,
        }
    }
    on_prose(&line[prose_start..]);
}

/// The distinct link targets of `body`, in order of first appearance.
#[must_use]
pub fn parse_links(body: &str) -> Vec<MemoryName> {
    let mut out: Vec<MemoryName> = Vec::new();
    walk_prose(
        body,
        |prose| {
            let mut rest = prose;
            while let Some(start) = rest.find("[[") {
                let after = &rest[start + 2..];
                let Some(end) = after.find("]]") else { break };
                let inner = &after[..end];
                // `[[a|label]]` (wiki alias) links to `a`.
                let target = inner.split('|').next().unwrap_or(inner);
                if !target.contains('[')
                    && let Some(name) = slugify(target)
                    && !out.contains(&name)
                {
                    out.push(name);
                }
                rest = &after[end + 2..];
            }
        },
        |_| {},
    );
    out
}

/// [`parse_links`] as `related` edges sourced from the body.
#[must_use]
pub fn body_links(body: &str) -> Vec<MemoryLink> {
    parse_links(body)
        .into_iter()
        .map(|to| MemoryLink {
            to,
            relation: LinkRelation::Related,
            source: LinkSource::Body,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(body: &str) -> Vec<String> {
        parse_links(body)
            .into_iter()
            .map(|n| n.as_str().to_owned())
            .collect()
    }

    #[test]
    fn finds_links_in_prose() {
        assert_eq!(
            names("See [[build-cmd]] and [[Deploy Steps]], again [[build-cmd]]."),
            ["build-cmd", "deploy-steps"]
        );
        assert_eq!(
            names("[[feedback_push-after-commit]]"),
            ["feedback-push-after-commit"]
        );
        assert_eq!(names("[[a|the a note]] [[]] [[ ]] [[!!]]"), ["a"]);
        assert_eq!(names("unclosed [[x and [y]]"), Vec::<String>::new());
    }

    #[test]
    fn skips_code() {
        let body = "Use `[[not-a-link]]` here.\n\
                    ```\n[[in-fence]]\n```\n\
                    ~~~~rust\n[[tilde]]\n~~~\nstill fenced [[x]]\n~~~~\n\
                    after [[yes]] and ``code ` [[no]]``.";
        assert_eq!(names(body), ["yes"]);
        // An unclosed backtick is text.
        assert_eq!(names("a ` b [[c]]"), ["c"]);
    }

    #[test]
    fn body_links_are_related() {
        let l = body_links("[[a]]");
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].relation, LinkRelation::Related);
        assert_eq!(l[0].source, LinkSource::Body);
    }
}
