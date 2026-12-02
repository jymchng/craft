//! Free text to [`MemoryName`] slugs.
//!
//! Used by import (Claude Code names such as `feedback_push-after-commit`), by
//! `[[link]]` parsing and by clients that let a person type a title.

use craft_domain::entities::{MAX_MEMORY_NAME_LEN, MemoryName};

/// Lowercase ASCII letters and digits; every other run of characters becomes
/// one `-`; leading and trailing `-` are dropped; the result is cut to
/// [`MAX_MEMORY_NAME_LEN`] at a `-` boundary when possible. `None` when nothing
/// is left (the text had no ASCII letter or digit).
#[must_use]
pub fn slugify(text: &str) -> Option<MemoryName> {
    let mut out = String::with_capacity(text.len().min(MAX_MEMORY_NAME_LEN + 1));
    let mut pending_dash = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(c.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
        if out.len() > MAX_MEMORY_NAME_LEN {
            break;
        }
    }
    if out.len() > MAX_MEMORY_NAME_LEN {
        let cut = &out[..MAX_MEMORY_NAME_LEN];
        // Prefer a word boundary when it keeps at least half the budget.
        let cut = match cut.rfind('-') {
            Some(i) if i >= MAX_MEMORY_NAME_LEN / 2 => &cut[..i],
            _ => cut,
        };
        out = cut.trim_end_matches('-').to_owned();
    }
    MemoryName::new(out).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use proptest::prelude::*;

    #[test]
    fn examples() {
        let s = |t: &str| slugify(t).map(|n| n.as_str().to_owned());
        assert_eq!(
            s("Push after each commit").as_deref(),
            Some("push-after-each-commit")
        );
        assert_eq!(
            s("feedback_push-after-commit").as_deref(),
            Some("feedback-push-after-commit")
        );
        assert_eq!(s("  --A__b--  ").as_deref(), Some("a-b"));
        assert_eq!(s("Café au lait").as_deref(), Some("caf-au-lait"));
        assert_eq!(s("../../etc/passwd").as_deref(), Some("etc-passwd"));
        assert_eq!(s("日本語"), None);
        assert_eq!(s(""), None);
        let long = "word ".repeat(40);
        let slug = slugify(&long).unwrap();
        assert!(slug.as_str().len() <= MAX_MEMORY_NAME_LEN);
        assert!(slug.as_str().ends_with("word"));
    }

    proptest! {
        #[test]
        fn output_is_always_a_valid_name_or_none(s in ".{0,200}") {
            if let Some(n) = slugify(&s) {
                prop_assert!(MemoryName::new(n.as_str()).is_ok());
                // Idempotent.
                prop_assert_eq!(slugify(n.as_str()), Some(n));
            }
        }
    }
}
