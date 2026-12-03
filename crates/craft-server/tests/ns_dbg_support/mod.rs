//! Fixtures of the runtime / agent / process / debugging namespace tests.
//!
//! A server on an ephemeral port and a temp unix socket over a `MemoryStore`
//! harness, with a [`FakeProcessControl`] attached; helpers seed the records
//! that have no create RPC straight into the repositories.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::{
    ExecutionRepo, ProcessRepo, ProviderInvocationRepo, RuntimeRepo, ToolExecutionRepo,
};
use craft_application::services::testing::Harness;
use craft_application::services::{Principal, Services};
use craft_domain::clock::Clock;
use craft_domain::entities::{
    Checkpoint, CheckpointKind, CheckpointPayload, Execution, Item, ItemPayload, NewSession,
    ProcessRecord, ProviderInvocation, Runtime, Session, ToolExecution, UserMessage,
};
use craft_domain::ids::{CheckpointId, SessionId, TurnId, UserId, WorkerId};
use craft_domain::names::{ModelId, ProviderId, ToolId};
use craft_domain::sequence::{Ordinal, Sequence};
use craft_protocol::methods::{Method, Response};
use craft_server::ports::FakeProcessControl;
use craft_server::{MemoryTokenStore, NewToken, Server, ServerConfig, ServerHandle, TokenStore};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::common::{Conn, code, hello, kind};

pub fn method(name: &str) -> Method {
    *Method::ALL
        .iter()
        .find(|m| m.as_str() == name)
        .unwrap_or_else(|| panic!("unknown method {name}"))
}

/// DTO conformance: the wire result must parse into the protocol's typed result.
pub fn conform(name: &str, result: &Value) {
    if let Err(e) = Response::parse(method(name), result.clone()) {
        panic!("`{name}` result does not match its protocol type: {e}\n{result:#}");
    }
}

pub struct Fx {
    pub harness: Harness,
    pub handle: ServerHandle,
    pub process: Arc<FakeProcessControl>,
    pub tokens: Arc<MemoryTokenStore>,
    pub services: Services,
    pub dir: TempDir,
    /// Local-owner unix client with every debugging capability.
    pub c: Conn,
}

pub const ALL_CAPS: &[&str] = &[
    "transcript.read",
    "debug.inspect",
    "streaming",
    "message.input",
];

impl Fx {
    pub async fn new() -> Self {
        let harness = Harness::new().await;
        let dir = TempDir::new().unwrap();
        let services = Services::new(Arc::clone(&harness.ctx));
        let process = Arc::new(FakeProcessControl::default());
        let tokens = Arc::new(MemoryTokenStore::new());
        let mut config = ServerConfig::loopback_ephemeral()
            .with_unix(dir.path().join("sock").join("craft.sock"));
        config.limits.auth_failure_delay = Duration::from_millis(20);
        let server = Server::builder()
            .services(services.clone())
            .config(config)
            .token_store(tokens.clone() as Arc<dyn TokenStore>)
            .process_control(process.clone())
            .build()
            .unwrap();
        let handle = server.serve().await.unwrap();
        let c = Conn::unix(handle.unix_path().unwrap()).await.unwrap();
        hello(&c, ALL_CAPS).await;
        // The owner's own (non-admin) token: operator access would make every
        // session visible and hide the "foreign session" failure paths.
        let owner = handle.shared().local_owner().await.unwrap();
        let created = tokens
            .create(
                NewToken {
                    user_id: owner,
                    name: "fx".to_owned(),
                    scopes: ["transcript.read", "debug.inspect", "trace.read"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    expires_at: None,
                },
                handle.shared().now(),
            )
            .await
            .unwrap();
        c.call(
            "auth.authenticate",
            json!({"credentials": {"type": "api_token", "token": created.token.expose()}}),
        )
        .await
        .unwrap();
        Self {
            harness,
            handle,
            process,
            tokens,
            services,
            dir,
            c,
        }
    }

    pub fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.harness.clock.now()
    }

    /// Calls and expects success; checks DTO conformance.
    pub async fn ok(&self, name: &str, params: Value) -> Value {
        let v = self
            .c
            .call(name, params)
            .await
            .unwrap_or_else(|e| panic!("`{name}` failed: {e}"));
        conform(name, &v);
        v
    }

    /// Calls and expects an error object.
    pub async fn err(&self, name: &str, params: Value) -> Value {
        match self.c.call(name, params).await {
            Ok(v) => panic!("`{name}` unexpectedly succeeded: {v}"),
            Err(e) => e,
        }
    }

    /// Calls and expects a specific JSON-RPC code.
    pub async fn err_code(&self, name: &str, params: Value, expected: i64) -> Value {
        let e = self.err(name, params).await;
        assert_eq!(code(&e), expected, "`{name}`: {e}");
        e
    }

    /// A connection that negotiated `caps` and authenticates with a token of `scopes`.
    pub async fn token_conn(&self, scopes: &[&str], caps: &[&str]) -> Conn {
        let owner = self.handle.shared().local_owner().await.unwrap();
        let created = self
            .tokens
            .create(
                NewToken {
                    user_id: owner,
                    name: "t".to_owned(),
                    scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
                    expires_at: None,
                },
                self.handle.shared().now(),
            )
            .await
            .unwrap();
        let url = format!("ws://{}/ws", self.handle.local_addr().unwrap());
        let conn = Conn::websocket(&url, Some(created.token.expose()))
            .await
            .unwrap();
        hello(&conn, caps).await;
        conn
    }

    pub async fn shutdown(&self) {
        self.handle.shutdown(Duration::from_secs(5)).await;
    }

    // ---- seeding -----------------------------------------------------------

    /// A session owned by the local owner (visible to the client).
    pub async fn session(&self, title: &str) -> Session {
        self.harness.seed_session(title).await
    }

    /// A session owned by somebody else (invisible to the client).
    pub async fn foreign_session(&self) -> Session {
        let stranger: UserId = self.harness.stranger().user_id;
        let now = self.now();
        let session = Session::new_root(
            self.harness.project.id,
            self.harness.workspace.id,
            stranger,
            NewSession {
                title: Some("not yours".to_owned()),
                description: String::new(),
                execution_mode: craft_domain::entities::ExecutionMode::Background,
                config: Default::default(),
                tags: vec![],
            },
            now,
        )
        .unwrap();
        let (stored, _) =
            craft_application::ports::SessionRepo::create(&self.harness.store, session, vec![])
                .await
                .unwrap();
        stored.value
    }

    /// A running runtime of `session`.
    pub async fn runtime(&self, session: SessionId) -> Runtime {
        let now = self.now();
        let mut rt = Runtime::new(session, None, now);
        rt.assign_worker(WorkerId::new()).unwrap();
        rt.begin_start().unwrap();
        rt.mark_running(now).unwrap();
        RuntimeRepo::create(&self.harness.store, rt.clone())
            .await
            .unwrap();
        rt
    }

    pub async fn process_record(&self, rt: &Runtime) -> ProcessRecord {
        let rec = ProcessRecord::new(
            rt.id,
            rt.session_id,
            "cargo",
            vec!["test".to_owned()],
            "/work/demo",
            None,
            self.now(),
        )
        .unwrap();
        ProcessRepo::create(&self.harness.store, rec.clone())
            .await
            .unwrap();
        rec
    }

    pub async fn execution(&self, session: SessionId) -> Execution {
        let e = Execution::initial(session, "runtime-1", self.now()).unwrap();
        ExecutionRepo::create(&self.harness.store, e.clone())
            .await
            .unwrap();
        e
    }

    pub async fn provider_invocation(&self, e: &Execution) -> ProviderInvocation {
        let inv = ProviderInvocation::start(
            e.session_id,
            e.id,
            ProviderId::new("anthropic").unwrap(),
            ModelId::new("model-1").unwrap(),
            json!({"temperature": 0.2}),
            self.now(),
        );
        ProviderInvocationRepo::create(&self.harness.store, inv.clone())
            .await
            .unwrap();
        inv
    }

    pub async fn tool_execution(
        &self,
        session: SessionId,
        turn: TurnId,
        e: Option<&Execution>,
    ) -> ToolExecution {
        let mut t = ToolExecution::request(
            session,
            turn,
            ToolId::new("shell").unwrap(),
            json!({"cmd": "ls"}),
            self.now(),
        );
        t.execution_id = e.map(|e| e.id);
        ToolExecutionRepo::create(&self.harness.store, t.clone())
            .await
            .unwrap();
        t
    }

    pub async fn item(&self, session: SessionId, ordinal: u64, text: &str) -> Item {
        let item = Item::new(
            session,
            TurnId::new(),
            Ordinal::new(ordinal).unwrap(),
            ItemPayload::UserMessage(UserMessage {
                text: text.to_owned(),
                author: None,
                file_references: Vec::new(),
            }),
            self.now(),
        );
        craft_application::ports::ItemRepo::append(&self.harness.store, item.clone())
            .await
            .unwrap();
        item
    }

    pub async fn checkpoint(&self, session: SessionId, seq: u64) -> Checkpoint {
        let id = CheckpointId::new();
        let payload = CheckpointPayload::new(
            id,
            session,
            Sequence::new(seq).unwrap(),
            "runtime-1",
            self.now(),
        );
        let mut c = Checkpoint::new(
            session,
            CheckpointKind::AfterTurn,
            Some(Sequence::new(seq).unwrap()),
            serde_json::to_value(&payload).unwrap(),
            self.now(),
        );
        c.id = id;
        craft_application::ports::CheckpointStore::put(&self.harness.store, c.clone())
            .await
            .unwrap();
        c
    }
}

pub fn owner_principal(fx: &Fx) -> Principal {
    fx.harness.owner.clone()
}

pub fn kind_of(e: &Value) -> String {
    kind(e).to_owned()
}
