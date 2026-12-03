//! Shared test harness: a real server on an ephemeral TCP port and a temporary
//! unix socket, over `MemoryStore`-backed services.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

pub mod client;

use std::sync::Arc;
use std::time::Duration;

use craft_application::services::testing::Harness;
use craft_application::services::{RelayHandle, ServiceExtensions, Services};
use craft_server::{
    AuthPolicy, MemoryTokenStore, NewToken, Server, ServerConfig, ServerHandle, TokenStore,
};
use serde_json::{Value, json};
use tempfile::TempDir;

#[allow(unused_imports)]
pub use client::{Conn, Http, code, kind};

/// Options of [`TestServer::start`].
#[derive(Clone)]
pub struct Options {
    pub auth: AuthPolicy,
    pub unix: bool,
    pub tune: fn(&mut ServerConfig),
    /// Session-control ports (catalog, usage, inspector) for the services.
    pub extensions: fn(&Harness) -> ServiceExtensions,
    /// Attached as the server's skill catalog (`skill.list`).
    pub skills: Option<Arc<dyn craft_application::ports::SkillCatalog>>,
    /// Enable the agent-hub store (feed, attention, preferences) over the
    /// harness's memory backend.
    pub hub: bool,
    /// Attach the agentic memory service over the harness store (`memory.*`).
    pub memory: bool,
    /// Configuration profiles (`profile.list`, `session.set_profile`).
    pub profiles: Option<Arc<dyn craft_application::ports::ConfigProfileCatalog>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            auth: AuthPolicy::Required,
            unix: true,
            tune: |_| {},
            extensions: |_| ServiceExtensions::default(),
            skills: None,
            hub: false,
            memory: false,
            profiles: None,
        }
    }
}

pub struct TestServer {
    pub harness: Harness,
    pub handle: ServerHandle,
    pub tokens: Arc<dyn TokenStore>,
    pub dir: TempDir,
    pub services: Services,
}

impl TestServer {
    pub async fn start(opts: Options) -> Self {
        let harness = Harness::new().await;
        Self::start_on(
            harness,
            opts,
            TempDir::new().unwrap(),
            Arc::new(MemoryTokenStore::new()),
        )
        .await
    }

    /// Starts a server over an existing harness (restart tests).
    pub async fn start_on(
        harness: Harness,
        opts: Options,
        dir: TempDir,
        tokens: Arc<dyn TokenStore>,
    ) -> Self {
        let mut services =
            Services::new(Arc::clone(&harness.ctx)).with_extensions((opts.extensions)(&harness));
        if opts.hub {
            services = services.with_hub_state(Arc::new(harness.store.clone()));
        }
        if let Some(profiles) = opts.profiles.clone() {
            services = services.with_config_profiles(profiles);
        }
        let relay: RelayHandle = services.start_relay();
        let mut config = ServerConfig::loopback_ephemeral().with_auth(opts.auth);
        config.limits.auth_failure_delay = Duration::from_millis(20);
        config.limits.batch_delay = Duration::from_millis(1);
        if opts.unix {
            config = config.with_unix(dir.path().join("sock").join("craft.sock"));
        }
        (opts.tune)(&mut config);
        let mut builder = Server::builder()
            .services(services.clone())
            .config(config)
            .token_store(tokens.clone())
            .relay(relay);
        if let Some(skills) = opts.skills {
            builder = builder.skill_catalog(skills);
        }
        if opts.memory {
            builder = builder.memory_service(Arc::new(
                craft_application::services::AgenticMemoryService::new(
                    Arc::clone(&harness.ctx),
                    Arc::new(harness.store.clone()),
                ),
            ));
        }
        let server = builder.build().unwrap();
        let handle = server.serve().await.unwrap();
        Self {
            harness,
            handle,
            tokens,
            dir,
            services,
        }
    }

    pub fn http_base(&self) -> String {
        format!("http://{}", self.handle.local_addr().unwrap())
    }

    pub fn ws_url(&self) -> String {
        format!("ws://{}/ws", self.handle.local_addr().unwrap())
    }

    /// Mints an API token for the harness owner with `scopes`.
    pub async fn token(&self, scopes: &[&str]) -> String {
        let owner = self.handle.shared().local_owner().await.unwrap();
        let created = self
            .tokens
            .create(
                NewToken {
                    user_id: owner,
                    name: "test".to_owned(),
                    scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
                    expires_at: None,
                },
                self.handle.shared().now(),
            )
            .await
            .unwrap();
        created.token.expose().clone()
    }

    /// A connected, hello'd, authenticated unix-socket client (local owner).
    pub async fn unix_client(&self, caps: &[&str]) -> Conn {
        let conn = Conn::unix(self.handle.unix_path().unwrap()).await.unwrap();
        hello(&conn, caps).await;
        conn.call(
            "auth.authenticate",
            json!({"credentials": {"type": "local_owner"}}),
        )
        .await
        .unwrap();
        conn
    }

    /// A connected, hello'd WebSocket client authenticated with an API token.
    pub async fn ws_client(&self, caps: &[&str]) -> Conn {
        let token = self.token(&["admin"]).await;
        let conn = Conn::websocket(&self.ws_url(), Some(&token)).await.unwrap();
        hello(&conn, caps).await;
        conn
    }

    pub async fn shutdown(&self) {
        self.handle.shutdown(Duration::from_secs(5)).await;
    }
}

pub fn client_caps(caps: &[&str]) -> Value {
    json!(caps)
}

/// `client.hello` with `caps`; returns the result.
pub async fn hello(conn: &Conn, caps: &[&str]) -> Value {
    conn.call(
        "client.hello",
        json!({
            "client": {"client_type": "sdk", "name": "test", "version": "1.0.0"},
            "protocol": {"min": 1, "max": 1},
            "capabilities": caps,
        }),
    )
    .await
    .unwrap()
}

/// Reads one `event.notify` batch.
pub async fn batch(conn: &Conn) -> Value {
    conn.next_batch(Duration::from_secs(5))
        .await
        .expect("event batch")
}
