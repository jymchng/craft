//! Registry behaviour: uniqueness, ordering, validation, allow-lists.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use craft_application::ports::ToolScope;
use craft_domain::entities::{PermissionCategory, ReplayPolicy, SideEffectClass, ToolCategory};
use craft_domain::ids::SessionId;
use craft_domain::names::{AgentId, ToolId};
use craft_tools::{RegistryError, Tool, ToolRegistry};
use serde_json::json;

use common::{Behavior, TestTool};

fn tool(name: &str) -> Arc<TestTool> {
    TestTool::new(
        name,
        PermissionCategory::FilesystemRead,
        SideEffectClass::PureReadOnly,
        Behavior::Text(String::new()),
    )
}

fn ids(names: &[&str]) -> BTreeSet<ToolId> {
    names.iter().map(|n| ToolId::new(*n).unwrap()).collect()
}

#[test]
fn listing_is_sorted_by_name_regardless_of_registration_order() {
    let r = ToolRegistry::new();
    for n in ["zeta", "alpha", "mid", "beta"] {
        r.register(tool(n)).unwrap();
    }
    assert_eq!(r.names(), ["alpha", "beta", "mid", "zeta"]);
    assert_eq!(r.len(), 4);
    let listed: Vec<_> = r.list().iter().map(|t| t.meta().name.clone()).collect();
    assert_eq!(listed, ["alpha", "beta", "mid", "zeta"]);
}

#[test]
fn names_and_ids_are_unique_and_unregister_frees_them() {
    let r = ToolRegistry::new();
    r.register(tool("a")).unwrap();
    assert_eq!(
        r.register(tool("a")).unwrap_err(),
        RegistryError::Duplicate("a".into())
    );
    assert!(r.unregister("a").is_some());
    assert!(r.unregister("a").is_none());
    r.register(tool("a")).unwrap();
    assert!(r.get("a").is_some());
    assert!(r.get_by_id(&ToolId::new("a").unwrap()).is_some());
    assert!(r.get("missing").is_none());
}

#[test]
fn invalid_metadata_is_rejected_at_registration() {
    #[derive(Debug)]
    struct Raw(craft_tools::ToolMeta);
    #[async_trait::async_trait]
    impl Tool for Raw {
        fn meta(&self) -> &craft_tools::ToolMeta {
            &self.0
        }
        fn permission(
            &self,
            _: &serde_json::Value,
            _: &craft_tools::PermissionEnv<'_>,
        ) -> Result<craft_tools::ToolPermission, craft_tools::ToolError> {
            Err(craft_tools::ToolError::invalid("unused"))
        }
        async fn execute(
            &self,
            _: serde_json::Value,
            _: &craft_tools::ToolExecContext,
        ) -> Result<craft_tools::ToolOutput, craft_tools::ToolError> {
            Err(craft_tools::ToolError::Cancelled)
        }
    }
    let base = || {
        craft_tools::ToolMeta::new(
            "ok_name",
            ToolCategory::Custom,
            "desc",
            json!({"type": "object"}),
        )
        .unwrap()
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
    };
    let r = ToolRegistry::new();
    let mut bad_name = base();
    bad_name.name = "has space".into();
    let mut bad_desc = base();
    bad_desc.description = "  ".into();
    let no_perms = base().permissions([]);
    let bad_schema = craft_tools::ToolMeta {
        input_schema: json!({"type": "nonsense"}),
        ..base()
    };
    let mut bad_timeout = base();
    bad_timeout.timeout.default = std::time::Duration::ZERO;
    // A read-only tool must not re-execute without approval if it may have
    // external effects: SideEffecting + ReexecuteReadOnly is refused.
    let unsafe_replay = base()
        .side_effect(SideEffectClass::SideEffecting)
        .replay(ReplayPolicy::ReexecuteReadOnly);
    for m in [
        bad_name,
        bad_desc,
        no_perms,
        bad_schema,
        bad_timeout,
        unsafe_replay,
    ] {
        let err = r.register(Arc::new(Raw(m))).unwrap_err();
        assert!(matches!(err, RegistryError::InvalidTool { .. }), "{err:?}");
    }
    assert!(r.is_empty());
    r.register(Arc::new(Raw(base()))).unwrap();
}

#[test]
fn schemas_are_closed_unless_the_tool_opts_out() {
    let r = ToolRegistry::new();
    r.register(tool("closed")).unwrap();
    assert_eq!(
        r.get("closed").unwrap().advertised_schema()["additionalProperties"],
        json!(false)
    );
}

#[test]
fn allow_lists_intersect() {
    let r = ToolRegistry::new();
    for n in ["a", "b", "c", "d"] {
        r.register(tool(n)).unwrap();
    }
    let coder = AgentId::new("coder").unwrap();
    let session = SessionId::new();
    let names = |scope: &ToolScope| -> Vec<String> {
        r.visible(scope)
            .iter()
            .map(|t| t.meta().name.clone())
            .collect()
    };
    let scope = ToolScope {
        agent_id: Some(coder.clone()),
        session_id: Some(session),
        allowed: None,
    };
    assert_eq!(names(&scope), ["a", "b", "c", "d"], "no list: everything");

    r.set_agent_allowlist(coder.clone(), Some(ids(&["a", "b", "c"])));
    assert_eq!(names(&scope), ["a", "b", "c"]);
    r.set_session_allowlist(session, Some(ids(&["b", "c", "d"])));
    assert_eq!(names(&scope), ["b", "c"]);
    let narrowed = ToolScope {
        allowed: Some(ids(&["c", "d"])),
        ..scope.clone()
    };
    assert_eq!(names(&narrowed), ["c"]);
    assert!(r.resolve("c", &narrowed).is_some());
    assert!(
        r.resolve("b", &narrowed).is_none(),
        "visible filter applies to resolve"
    );
    assert!(r.resolve("d", &narrowed).is_none(), "agent list excludes d");

    // Other agents/sessions are unaffected by these lists.
    let other = ToolScope {
        agent_id: Some(AgentId::new("other").unwrap()),
        session_id: Some(SessionId::new()),
        allowed: None,
    };
    assert_eq!(names(&other), ["a", "b", "c", "d"]);
    r.set_agent_allowlist(coder, None);
    r.set_session_allowlist(session, None);
    assert_eq!(names(&scope), ["a", "b", "c", "d"]);
}

#[test]
fn tools_can_register_while_the_registry_is_shared() {
    let r = Arc::new(ToolRegistry::new());
    r.register(tool("builtin")).unwrap();
    let r2 = r.clone();
    std::thread::spawn(move || r2.register(tool("mcp_late")).unwrap())
        .join()
        .unwrap();
    assert_eq!(r.names(), ["builtin", "mcp_late"]);
}
