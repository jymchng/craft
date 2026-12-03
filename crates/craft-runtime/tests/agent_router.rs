//! End-to-end style wiring: the loop talks to the production `ProviderRouter`,
//! which routes to a `MockedProvider` (the loopback `MockedProviderServer` is
//! not available yet, so the HTTP transport is not exercised here).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::sync::Arc;

use craft_domain::entities::{ItemKind, SideEffectClass};
use craft_domain::names::ProviderId;
use craft_observability::RetryPolicy;
use craft_provider::{Provider, ProviderBinding, ProviderRegistry, ProviderRouter};
use craft_provider_testing::provider::{MockToolCall, MockedProvider};
use craft_runtime::seam::TurnEnd;
use serde_json::json;
use support_agent::{Behavior, ScriptedToolHost, World, WorldOptions};

#[tokio::test]
async fn the_loop_runs_through_the_provider_router() {
    let mock = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c1", "read").arguments(json!({"p": "a"}))])
        .scenario()
        .respond_with_text("routed answer")
        .build()
        .unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    registry.register(Arc::new(mock.clone())).unwrap();
    let router = ProviderRouter::builder(registry)
        .id(ProviderId::new("router").unwrap())
        .default_binding(ProviderBinding::new(mock.provider_id().clone()))
        // The loop retries; the router must not retry on top of it.
        .retry_policy(RetryPolicy::none())
        .build()
        .unwrap();
    let router: Arc<dyn Provider> = Arc::new(router);

    let host = ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Text("file contents".into()),
        SideEffectClass::PureReadOnly,
    );
    let w = World::with_options(
        mock.clone(),
        host,
        WorldOptions {
            provider_override: Some(router),
            ..WorldOptions::default()
        },
    )
    .await;
    w.user_says("read a").await;

    assert_eq!(w.run().await, TurnEnd::Completed);

    mock.assert_invocation_count(2);
    let kinds: Vec<_> = w.items().await.iter().map(|i| i.kind()).collect();
    assert_eq!(
        kinds,
        vec![
            ItemKind::UserMessage,
            ItemKind::ToolCall,
            ItemKind::ToolResult,
            ItemKind::AssistantMessage
        ]
    );
    // Attempt records exist for each routed call and name the router.
    let invs = w.invocations().await;
    assert_eq!(invs.len(), 2);
    assert!(invs.iter().all(|i| i.provider_id.as_str() == "router"));
}
