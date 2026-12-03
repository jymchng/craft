//! Deterministic text matching shared by memory search, auto-recall and the
//! near-duplicate hints of `memory save`.
//!
//! * [`tokenize`] splits text the way SQLite's FTS5 `unicode61` tokenizer
//!   does by default (runs of alphanumeric characters, lowercased), so the
//!   SQLite ranker and the in-memory ranker see the same terms.
//! * [`query_terms`] turns free text (a user message, a search query) into at
//!   most [`MAX_QUERY_TERMS`] distinct, searchable terms: stop words and
//!   one-character tokens are dropped, the order of first appearance is kept.
//!   The output is a pure function of the input.
//! * [`score_terms`] is the in-memory ranker (name, description and body
//!   weighted 5 : 3 : 1, like the SQLite `bm25` weights).
//! * [`similarity`] is the Jaccard overlap used for near-duplicate hints.
//!
//! Terms contain only alphanumeric characters, so a store can quote them in a
//! full-text query without any escaping problem.

use std::collections::BTreeSet;

/// Most terms a query keeps.
pub const MAX_QUERY_TERMS: usize = 24;
/// Longest term kept (longer tokens are noise: hashes, base64).
pub const MAX_TERM_CHARS: usize = 48;

/// Weight of a name match.
pub const NAME_WEIGHT: f64 = 5.0;
/// Weight of a description match.
pub const DESCRIPTION_WEIGHT: f64 = 3.0;
/// Weight of a body match.
pub const BODY_WEIGHT: f64 = 1.0;

/// English function words that carry no topic. Kept short and fixed: changing
/// it changes recall results, so it is part of the deterministic contract.
const STOP_WORDS: &[&str] = &[
    "a", "about", "after", "again", "all", "also", "am", "an", "and", "any", "are", "as", "at",
    "be", "been", "before", "but", "by", "can", "could", "did", "do", "does", "doing", "done",
    "for", "from", "get", "got", "had", "has", "have", "he", "her", "here", "him", "his", "how",
    "i", "if", "in", "into", "is", "it", "its", "just", "let", "like", "make", "me", "more", "my",
    "need", "no", "not", "now", "of", "on", "one", "only", "or", "our", "out", "please", "should",
    "so", "some", "than", "that", "the", "their", "them", "then", "there", "these", "they", "this",
    "those", "to", "too", "up", "us", "use", "very", "want", "was", "we", "were", "what", "when",
    "where", "which", "while", "who", "why", "will", "with", "would", "yes", "you", "your",
];

/// Split `text` into lowercase alphanumeric tokens (FTS5 `unicode61` style).
#[must_use]
pub fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(|t| {
            // Lowercasing can introduce combining marks (`İ`); keep the
            // alphanumeric characters only so every token is a literal term.
            t.to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .collect()
}

fn is_searchable(token: &str) -> bool {
    let n = token.chars().count();
    (2..=MAX_TERM_CHARS).contains(&n) && !STOP_WORDS.contains(&token)
}

/// The distinct searchable terms of `text`, in order of first appearance, at
/// most `max` (and never more than [`MAX_QUERY_TERMS`]).
#[must_use]
pub fn query_terms(text: &str, max: usize) -> Vec<String> {
    let max = max.min(MAX_QUERY_TERMS);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for t in tokenize(text) {
        if out.len() >= max {
            break;
        }
        if is_searchable(&t) && seen.insert(t.clone()) {
            out.push(t);
        }
    }
    out
}

/// Keep only terms a full-text store can match literally (alphanumeric,
/// lowercase, bounded), de-duplicated in order. Stores call this on input
/// they did not produce themselves.
#[must_use]
pub fn clean_terms(terms: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    terms
        .iter()
        .map(|t| t.to_lowercase())
        .filter(|t| {
            !t.is_empty()
                && t.chars().count() <= MAX_TERM_CHARS
                && t.chars().all(char::is_alphanumeric)
        })
        .filter(|t| seen.insert(t.clone()))
        .take(MAX_QUERY_TERMS)
        .collect()
}

/// In-memory relevance of a document to `terms`: weighted term frequencies of
/// name, description and body. `0.0` means no term matched.
#[must_use]
pub fn score_terms(terms: &[String], name: &str, description: &str, body: &str) -> f64 {
    if terms.is_empty() {
        return 0.0;
    }
    let count = |text: &str| -> Vec<usize> {
        let tokens = tokenize(text);
        terms
            .iter()
            .map(|t| tokens.iter().filter(|x| *x == t).count())
            .collect()
    };
    let (n, d, b) = (count(name), count(description), count(body));
    let mut score = 0.0;
    for i in 0..terms.len() {
        // Saturating term frequency (BM25-like): repeating a word does not
        // dominate the ranking.
        let sat = |tf: usize| -> f64 {
            #[allow(clippy::cast_precision_loss)]
            let tf = tf as f64;
            tf / (tf + 1.0)
        };
        score += NAME_WEIGHT * sat(n[i]) + DESCRIPTION_WEIGHT * sat(d[i]) + BODY_WEIGHT * sat(b[i]);
    }
    score
}

/// Jaccard similarity of the searchable terms of two texts (0.0 to 1.0).
#[must_use]
pub fn similarity(a: &str, b: &str) -> f64 {
    let a: BTreeSet<String> = query_terms(a, MAX_QUERY_TERMS).into_iter().collect();
    let b: BTreeSet<String> = query_terms(b, MAX_QUERY_TERMS).into_iter().collect();
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(&b).count();
    let union = a.union(&b).count();
    #[allow(clippy::cast_precision_loss)]
    {
        inter as f64 / union as f64
    }
}

/// The first line of `body` that contains one of `terms` (or the first
/// non-empty line), shortened to `max_chars`: the snippet a search hit shows.
#[must_use]
pub fn snippet(body: &str, terms: &[String], max_chars: usize) -> String {
    let hit = body.lines().map(str::trim).find(|line| {
        let tokens = tokenize(line);
        terms.iter().any(|t| tokens.contains(t))
    });
    let line = hit
        .or_else(|| body.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or_default();
    if line.chars().count() <= max_chars {
        line.to_owned()
    } else {
        let mut s: String = line.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use proptest::prelude::*;

    #[test]
    fn tokenizes_like_unicode61() {
        assert_eq!(
            tokenize("Run `cargo-nextest` in src/lib.rs, build_probe_helper!"),
            vec![
                "run", "cargo", "nextest", "in", "src", "lib", "rs", "build", "probe", "helper"
            ]
        );
        assert_eq!(tokenize("Ünïcode ÄBC"), vec!["ünïcode", "äbc"]);
    }

    #[test]
    fn query_terms_drop_stop_words_and_keep_order() {
        assert_eq!(
            query_terms("How do I run the release build? The RELEASE build!", 10),
            vec!["run", "release", "build"]
        );
        assert_eq!(query_terms("a b c", 10), Vec::<String>::new());
        assert_eq!(query_terms("alpha beta gamma", 2), vec!["alpha", "beta"]);
        let long = "x".repeat(MAX_TERM_CHARS + 1);
        assert!(query_terms(&long, 10).is_empty());
    }

    #[test]
    fn clean_terms_refuses_query_syntax() {
        let raw = vec![
            "Alpha".to_owned(),
            "beta\"".to_owned(),
            "NEAR(".to_owned(),
            "alpha".to_owned(),
            String::new(),
        ];
        assert_eq!(clean_terms(&raw), vec!["alpha"]);
    }

    #[test]
    fn scoring_prefers_name_then_description_then_body() {
        let t = vec!["deploy".to_owned()];
        let name = score_terms(&t, "deploy-steps", "", "");
        let desc = score_terms(&t, "x", "how to deploy", "");
        let body = score_terms(&t, "x", "", "deploy with make");
        assert!(name > desc && desc > body && body > 0.0);
        assert!(score_terms(&t, "x", "y", "z").abs() < f64::EPSILON);
    }

    #[test]
    fn similarity_is_symmetric_jaccard() {
        let a = "release build with cargo dist";
        let b = "cargo dist release build";
        assert!((similarity(a, b) - 1.0).abs() < f64::EPSILON);
        assert!((similarity(a, "unrelated words entirely") - 0.0).abs() < f64::EPSILON);
        assert!((similarity(a, b) - similarity(b, a)).abs() < f64::EPSILON);
    }

    #[test]
    fn snippet_picks_the_matching_line() {
        let body = "First line.\nThe deploy runs on Fridays.\nLast.";
        assert_eq!(
            snippet(body, &["deploy".to_owned()], 80),
            "The deploy runs on Fridays."
        );
        assert_eq!(snippet(body, &["zzz".to_owned()], 5), "Firs…");
    }

    proptest! {
        #[test]
        fn query_terms_are_clean_and_bounded(s in ".{0,400}") {
            let terms = query_terms(&s, 100);
            prop_assert!(terms.len() <= MAX_QUERY_TERMS);
            prop_assert_eq!(clean_terms(&terms), terms.clone());
            prop_assert_eq!(query_terms(&s, 100), terms);
        }
    }
}
