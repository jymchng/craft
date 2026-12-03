//! The method registry must cover every operation of PRD §9.4 (plus the
//! documented additions) and stay internally consistent.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use craft_protocol::methods::{AccessRequirement, Idempotency, Method, Request};
use serde_json::json;

/// PRD §9.4 verbatim, plus the session operations of §6.2.
const PRD_REQUIRED: &[&str] = &[
    // System
    "system.health",
    "system.info",
    "system.version",
    "system.capabilities",
    "system.shutdown",
    // Projects
    "project.create",
    "project.get",
    "project.list",
    "project.update",
    "project.delete",
    // Workspaces
    "workspace.create",
    "workspace.get",
    "workspace.list",
    "workspace.update",
    "workspace.delete",
    "workspace.snapshot",
    "workspace.restore",
    // Sessions (§9.4 and §6.2)
    "session.create",
    "session.get",
    "session.list",
    "session.update",
    "session.archive",
    "session.unarchive",
    "session.delete",
    "session.fork",
    "session.clone",
    "session.attach",
    "session.detach",
    "session.resume",
    "session.interrupt",
    "session.cancel",
    "session.terminate",
    "session.subscribe",
    "session.unsubscribe",
    "session.set_execution_mode",
    // Turns
    "turn.start",
    "turn.get",
    "turn.list",
    "turn.interrupt",
    "turn.cancel",
    "turn.steer",
    // Permissions
    "permission.list",
    "permission.get",
    "permission.approve",
    "permission.reject",
    "permission.update_policy",
    // Runtime
    "runtime.get",
    "runtime.list",
    "runtime.restart",
    "runtime.stop",
    "runtime.inspect",
    // Agents
    "agent.list",
    "agent.get",
    "agent.spawn",
    "agent.delegate",
    "agent.cancel",
    "agent.inspect",
    // Processes
    "process.list",
    "process.get",
    "process.start",
    "process.stop",
    "process.restart",
    "process.signal",
    "process.logs",
];

/// Additions required by the protocol task beyond §9.4.
const EXTRA_REQUIRED: &[&str] = &[
    "auth.authenticate",
    "auth.token.create",
    "auth.token.revoke",
    "client.hello",
    "client.list",
    "instructions.resolve",
    "event.replay",
    "event.list",
    "event.ack",
    "event.snapshot",
    "provider.list",
    "model.list",
    "artifact.get",
    "artifact.list",
    "skill.list",
    "profile.list",
    "session.set_profile",
    "workflow.list",
    "diagnostics.run",
    "diagnostics.session",
];

/// PRD §9.3 namespaces.
const PRD_NAMESPACES: &[&str] = &[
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
];

/// Namespaces added for background work (WP5): `monitor.list`,
/// `monitor.stop` (`tool.background` lives in the PRD `tool` namespace).
const BACKGROUND_NAMESPACES: &[&str] = &["monitor"];

/// Namespace of the configuration profiles (ADR 0031): `profile.list`.
const PROFILE_NAMESPACES: &[&str] = &["profile"];

/// Namespaces added by the PRD 04 debugging, replay and governance surface.
const DEBUGGING_NAMESPACES: &[&str] = &[
    "transcript",
    "execution",
    "provider_invocation",
    "tool_invocation",
    "trace",
    "span",
    "checkpoint",
    "replay",
    "retention",
    "redaction",
];

/// PRD 04 section 13 methods (REST routes mapped to JSON-RPC names).
const PRD04_REQUIRED: &[&str] = &[
    "transcript.get",
    "transcript.get_message",
    "execution.list",
    "execution.get",
    "execution.timeline",
    "provider_invocation.list",
    "provider_invocation.get",
    "tool_invocation.list",
    "tool_invocation.get",
    "trace.get",
    "span.get",
    "checkpoint.list",
    "checkpoint.get",
    "checkpoint.create",
    "replay.create",
    "replay.get",
    "replay.timeline",
    "replay.start",
    "replay.cancel",
    "replay.compare",
    "diagnostics.export",
    "artifact.read",
    "retention.get",
    "retention.set",
    "redaction.request",
];

#[test]
fn registry_covers_every_prd_method() {
    let registered: BTreeSet<&str> = Method::ALL.iter().map(|m| m.as_str()).collect();
    for name in PRD_REQUIRED
        .iter()
        .chain(EXTRA_REQUIRED)
        .chain(PRD04_REQUIRED)
    {
        assert!(
            registered.contains(name),
            "method `{name}` is not registered"
        );
    }
}

#[test]
fn every_prd_namespace_has_methods() {
    for ns in PRD_NAMESPACES
        .iter()
        .chain(BACKGROUND_NAMESPACES)
        .chain(PROFILE_NAMESPACES)
    {
        assert!(
            Method::in_namespace(ns).next().is_some(),
            "namespace `{ns}` has no methods"
        );
    }
    // Every registered method belongs to a documented namespace (plus diagnostics,
    // the PRD 04 debugging namespaces and the agent-hub namespaces, ADR 0022).
    for m in Method::ALL {
        let ns = m.namespace();
        assert!(
            PRD_NAMESPACES.contains(&ns)
                || ns == "diagnostics"
                || ns == "files"
                || ns == "instructions"
                || ns == "memory"
                || DEBUGGING_NAMESPACES.contains(&ns)
                || BACKGROUND_NAMESPACES.contains(&ns)
                || PROFILE_NAMESPACES.contains(&ns)
                || ["feed", "hub"].contains(&ns),
            "method {m} uses undocumented namespace {ns}"
        );
    }
}

#[test]
fn names_are_unique_lowercase_and_roundtrip() {
    let mut seen = BTreeSet::new();
    for m in Method::ALL {
        let name = m.as_str();
        assert!(seen.insert(name), "duplicate method name {name}");
        assert_eq!(
            name,
            name.to_ascii_lowercase(),
            "method names are lowercase"
        );
        assert!(name.contains('.'), "{name} must be namespaced");
        assert_eq!(name.parse::<Method>().unwrap(), *m);
        assert_eq!(m.spec().name(), name);
        assert_eq!(m.to_string(), name);
    }
    assert!("no.such_method".parse::<Method>().is_err());
}

#[test]
fn every_method_dispatches_without_method_not_found() {
    // With empty params each method either parses or fails as invalid params;
    // it must never be reported as an unknown method.
    for m in Method::ALL {
        match Request::parse(m.as_str(), None) {
            Ok(req) => assert_eq!(req.method(), *m),
            Err(e) => assert_eq!(
                e.code.as_i64(),
                -32602,
                "{m}: expected invalid_params, got {e:?}"
            ),
        }
    }
}

#[test]
fn positional_params_are_rejected() {
    let err = Request::parse("session.get", Some(json!(["ses_1"]))).unwrap_err();
    assert_eq!(err.code.as_i64(), -32602);
}

#[test]
fn unknown_params_fields_are_ignored() {
    let req = Request::parse(
        "session.get",
        Some(json!({"session_id": "ses_01J", "future_field": {"x": 1}})),
    )
    .unwrap();
    assert_eq!(req.method(), Method::SessionGet);
}

#[test]
fn wrong_id_prefix_is_a_validation_error() {
    let err = Request::parse("session.get", Some(json!({"session_id": "prj_01J"}))).unwrap_err();
    assert_eq!(err.code.as_i64(), -32602);
    assert!(err.message.contains("session id"), "{}", err.message);
}

#[test]
fn spec_metadata_matches_documented_policy() {
    // Only these methods may be called before authentication.
    let public: BTreeSet<&str> = Method::ALL
        .iter()
        .filter(|m| !m.spec().requires_auth())
        .map(|m| m.as_str())
        .collect();
    let expected: BTreeSet<&str> = [
        "system.health",
        "system.version",
        "auth.authenticate",
        "client.hello",
    ]
    .into_iter()
    .collect();
    assert_eq!(public, expected);

    // Destructive or control-plane operations need owner/admin.
    for (name, access) in [
        ("session.delete", AccessRequirement::Owner),
        ("session.terminate", AccessRequirement::Owner),
        ("system.shutdown", AccessRequirement::Admin),
        ("permission.approve", AccessRequirement::Approver),
        ("permission.reject", AccessRequirement::Approver),
        ("session.get", AccessRequirement::Observer),
        ("turn.start", AccessRequirement::Editor),
    ] {
        assert_eq!(
            name.parse::<Method>().unwrap().spec().access,
            access,
            "{name}"
        );
    }

    // Duplicate-command protection (AC-019): creation/start operations are keyed.
    for name in [
        "session.create",
        "turn.start",
        "session.fork",
        "agent.spawn",
        "process.start",
        "project.create",
    ] {
        assert_eq!(
            name.parse::<Method>().unwrap().spec().idempotency,
            Idempotency::Keyed,
            "{name}"
        );
    }
    // PRD §10.4: interrupts and permission decisions are naturally idempotent.
    for name in [
        "session.interrupt",
        "turn.interrupt",
        "permission.approve",
        "permission.reject",
    ] {
        assert!(
            name.parse::<Method>()
                .unwrap()
                .spec()
                .idempotency
                .safe_to_retry_without_key(),
            "{name}"
        );
    }
    // Reads never mutate.
    for m in Method::ALL {
        if m.as_str().ends_with(".get") || m.as_str().ends_with(".list") {
            assert_eq!(m.spec().idempotency, Idempotency::ReadOnly, "{m}");
        }
    }
}
