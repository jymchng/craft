//! Near-duplicate candidates for `already_exists`: the existing entry of the
//! same name first, then entries whose name and description share the most
//! words with the new content (Jaccard similarity of word sets). The caller
//! (usually the model) updates one of them instead of saving a duplicate.
//! Deterministic: ties are broken by name and id.

use std::collections::BTreeSet;

use craft_domain::entities::{MemoryContent, MemoryEntry};

/// Words shorter than this are ignored.
const MIN_WORD: usize = 3;
/// Least similarity of a candidate that is not a name match.
const MIN_SCORE: f64 = 0.34;

fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= MIN_WORD)
        .map(str::to_lowercase)
        .collect()
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let score = a.intersection(b).count() as f64 / union as f64;
    score
}

/// Up to `n` entries of `candidates` similar to `content`.
pub(crate) fn near_duplicates(
    candidates: &[MemoryEntry],
    content: &MemoryContent,
    n: usize,
) -> Vec<MemoryEntry> {
    let probe = words(&format!("{} {}", content.name, content.description));
    let mut scored: Vec<(f64, &MemoryEntry)> = candidates
        .iter()
        .filter(|e| e.is_active())
        .filter_map(|e| {
            if e.content.name == content.name {
                return Some((2.0, e));
            }
            let s = jaccard(
                &probe,
                &words(&format!("{} {}", e.content.name, e.content.description)),
            );
            (s >= MIN_SCORE).then_some((s, e))
        })
        .collect();
    scored.sort_by(|(sa, a), (sb, b)| {
        sb.total_cmp(sa)
            .then_with(|| a.content.name.cmp(&b.content.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    scored.into_iter().take(n).map(|(_, e)| e.clone()).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use chrono::Utc;
    use craft_domain::entities::{MemoryActor, MemoryName, MemoryOrigin, MemoryScope, MemoryType};
    use craft_domain::ids::{MemoryId, ProjectId};

    fn entry(name: &str, description: &str) -> MemoryEntry {
        let content = MemoryContent::new(
            MemoryName::new(name).unwrap(),
            MemoryType::Project,
            description,
            "body",
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        MemoryEntry::first_revision(
            MemoryId::new(),
            MemoryScope::Project {
                project_id: ProjectId::new(),
            },
            content,
            MemoryOrigin::new(MemoryActor::User),
            Utc::now(),
            1,
        )
        .0
    }

    #[test]
    fn name_match_first_then_similar_descriptions() {
        let existing = vec![
            entry("deploy-steps", "How the staging deploy works"),
            entry("build-command", "Canary build command for the probe"),
            entry("canary-build", "Canary build command uses make probe"),
            entry("style", "Answer tersely"),
        ];
        let probe = entry("build-command", "Canary build command is make probe");
        let got: Vec<_> = near_duplicates(&existing, &probe.content, 3)
            .into_iter()
            .map(|e| e.content.name.to_string())
            .collect();
        assert_eq!(got, ["build-command", "canary-build"]);
        assert!(near_duplicates(&existing, &probe.content, 0).is_empty());
    }
}
