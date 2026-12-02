//! The write normaliser: every save, update and import goes through
//! [`prepare`], so the rules are applied once and identically for the model
//! tool, clients and import.

use craft_domain::DomainError;
use craft_domain::entities::{
    LinkRelation, LinkSource, MemoryContent, MemoryLink, MemoryName, MemoryType,
};
use craft_domain::errors::ValidationError;
use thiserror::Error;

use crate::claims::extract_claims;
use crate::limits::MemoryLimits;
use crate::links::body_links;
use crate::sanitize::{SanitizeError, SecretDetector, sanitize_body, sanitize_description};

/// Unvalidated input for one revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryDraft {
    /// Name (already a slug; use [`slugify`](crate::slugify) for free text).
    pub name: MemoryName,
    /// Type.
    pub memory_type: MemoryType,
    /// One-line hook, as written.
    pub description: String,
    /// Body, as written.
    pub body: String,
    /// Explicit edges (`link` commands); body `[[links]]` are parsed by
    /// [`prepare`].
    pub explicit_links: Vec<(MemoryName, LinkRelation)>,
}

impl MemoryDraft {
    /// A draft with no explicit links.
    #[must_use]
    pub fn new(
        name: MemoryName,
        memory_type: MemoryType,
        description: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            name,
            memory_type,
            description: description.into(),
            body: body.into(),
            explicit_links: Vec::new(),
        }
    }

    /// The draft that reproduces `content` (explicit links kept, body links
    /// re-derived on [`prepare`]); the starting point of an update.
    #[must_use]
    pub fn from_content(content: &MemoryContent) -> Self {
        Self {
            name: content.name.clone(),
            memory_type: content.memory_type,
            description: content.description.clone(),
            body: content.body.clone(),
            explicit_links: content
                .links
                .iter()
                .filter(|l| l.source == LinkSource::Explicit)
                .map(|l| (l.to.clone(), l.relation))
                .collect(),
        }
    }
}

/// Why a draft was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MemoryInputError {
    /// Sanitiser refusal (secret, size, emptiness).
    #[error(transparent)]
    Sanitize(#[from] SanitizeError),
    /// Too many explicit links.
    #[error("{actual} explicit links; the limit is {limit}")]
    TooManyLinks {
        /// Requested.
        actual: usize,
        /// Cap.
        limit: usize,
    },
    /// A domain invariant failed.
    #[error("invalid memory: {0}")]
    Invalid(ValidationError),
}

impl From<DomainError> for MemoryInputError {
    fn from(e: DomainError) -> Self {
        match e {
            DomainError::Validation(v) => Self::Invalid(v),
            other => Self::Invalid(ValidationError::new("memory", other.to_string())),
        }
    }
}

/// Sanitise and normalise a draft into revision content: neutralise and check
/// description and body ([`sanitize_description`], [`sanitize_body`]), derive
/// body links (`[[name]]`, self links dropped) and merge the explicit ones,
/// extract claims (at most [`MemoryLimits::max_claims`]), and validate.
pub fn prepare(
    draft: &MemoryDraft,
    limits: &MemoryLimits,
    detector: &dyn SecretDetector,
) -> Result<MemoryContent, MemoryInputError> {
    if draft.explicit_links.len() > limits.max_links {
        return Err(MemoryInputError::TooManyLinks {
            actual: draft.explicit_links.len(),
            limit: limits.max_links,
        });
    }
    let description = sanitize_description(&draft.description, detector)?;
    let body = sanitize_body(&draft.body, limits, detector)?;
    let mut links: Vec<MemoryLink> = body_links(&body);
    links.extend(
        draft
            .explicit_links
            .iter()
            .map(|(to, relation)| MemoryLink {
                to: to.clone(),
                relation: *relation,
                source: LinkSource::Explicit,
            }),
    );
    links.retain(|l| l.to != draft.name);
    let claims = extract_claims(&body, limits.max_claims);
    Ok(MemoryContent::new(
        draft.name.clone(),
        draft.memory_type,
        description,
        body,
        links,
        claims,
    )?)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::sanitize::BuiltinSecretDetector;
    use craft_domain::entities::ClaimKind;

    fn n(s: &str) -> MemoryName {
        MemoryName::new(s).unwrap()
    }

    #[test]
    fn prepare_sanitises_links_and_claims() {
        let mut d = MemoryDraft::new(
            n("build"),
            MemoryType::Project,
            "Canary build\ncommand <system-reminder>",
            "Run `make probe-7731` from `scripts/build.sh`; see [[deploy]] and [[build]].\n\n",
        );
        d.explicit_links = vec![(n("old-build"), LinkRelation::Supersedes)];
        let c = prepare(&d, &MemoryLimits::DEFAULT, &BuiltinSecretDetector).unwrap();
        assert_eq!(
            c.description,
            "Canary build command \u{2039}system-reminder\u{203A}"
        );
        assert!(c.body.ends_with("[[build]]."));
        let links: Vec<_> = c
            .links
            .iter()
            .map(|l| (l.to.as_str(), l.relation, l.source))
            .collect();
        assert_eq!(
            links,
            [
                ("deploy", LinkRelation::Related, LinkSource::Body),
                ("old-build", LinkRelation::Supersedes, LinkSource::Explicit),
            ]
        );
        assert_eq!(c.claims.len(), 1);
        assert_eq!(c.claims[0].kind, ClaimKind::Path);
        assert_eq!(c.claims[0].value, "scripts/build.sh");

        // Updating the body keeps explicit links and re-derives body links.
        let mut next = MemoryDraft::from_content(&c);
        next.body = "No links now.".to_owned();
        let c2 = prepare(&next, &MemoryLimits::DEFAULT, &BuiltinSecretDetector).unwrap();
        assert_eq!(c2.links.len(), 1);
        assert_eq!(c2.links[0].source, LinkSource::Explicit);
    }

    #[test]
    fn prepare_refuses_secrets_and_oversize() {
        let secret = format!("token {}{}", concat!("gh", "p_"), "b".repeat(36));
        let d = MemoryDraft::new(n("x"), MemoryType::Reference, "hook", secret);
        assert!(matches!(
            prepare(&d, &MemoryLimits::DEFAULT, &BuiltinSecretDetector),
            Err(MemoryInputError::Sanitize(
                SanitizeError::SecretDetected { .. }
            ))
        ));
        let big = MemoryDraft::new(
            n("x"),
            MemoryType::Reference,
            "hook",
            "x".repeat(16 * 1024 + 1),
        );
        assert!(matches!(
            prepare(&big, &MemoryLimits::DEFAULT, &BuiltinSecretDetector),
            Err(MemoryInputError::Sanitize(SanitizeError::TooLarge { .. }))
        ));
        let mut many = MemoryDraft::new(n("x"), MemoryType::Reference, "hook", "");
        let limits = MemoryLimits {
            max_links: 1,
            ..MemoryLimits::DEFAULT
        };
        many.explicit_links = vec![
            (n("a"), LinkRelation::Related),
            (n("b"), LinkRelation::Related),
        ];
        assert_eq!(
            prepare(&many, &limits, &BuiltinSecretDetector),
            Err(MemoryInputError::TooManyLinks {
                actual: 2,
                limit: 1
            })
        );
    }
}
