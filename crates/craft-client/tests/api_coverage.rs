//! The typed API wraps every method of the protocol registry exactly once.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use craft_client::WRAPPED_METHODS;
use craft_protocol::methods::Method;

#[test]
fn wrappers_cover_exactly_the_registry() {
    let wrapped: Vec<Method> = WRAPPED_METHODS.iter().map(|(_, m)| *m).collect();
    let unique: BTreeSet<Method> = wrapped.iter().copied().collect();
    assert_eq!(unique.len(), wrapped.len(), "a method is wrapped twice");
    let registry: BTreeSet<Method> = Method::ALL.iter().copied().collect();
    let missing: Vec<_> = registry.difference(&unique).collect();
    assert!(
        missing.is_empty(),
        "methods without a typed wrapper: {missing:?}"
    );
    assert!(unique.difference(&registry).next().is_none());
}

#[test]
fn wire_names_in_the_table_match_the_registry() {
    for (wire, method) in WRAPPED_METHODS {
        assert_eq!(*wire, method.as_str());
    }
}

#[test]
fn every_namespace_of_the_prd_is_exposed() {
    let namespaces: BTreeSet<&str> = WRAPPED_METHODS
        .iter()
        .map(|(wire, _)| wire.split('.').next().unwrap())
        .collect();
    for expected in [
        "system",
        "auth",
        "client",
        "project",
        "workspace",
        "session",
        "turn",
        "item",
        "runtime",
        "agent",
        "tool",
        "process",
        "permission",
        "provider",
        "model",
        "skill",
        "workflow",
        "artifact",
        "event",
        "transcript",
        "execution",
        "provider_invocation",
        "tool_invocation",
        "trace",
        "span",
        "checkpoint",
        "replay",
        "diagnostics",
        "retention",
        "redaction",
    ] {
        assert!(
            namespaces.contains(expected),
            "namespace `{expected}` missing"
        );
    }
}
