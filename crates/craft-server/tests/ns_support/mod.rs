//! Fixtures shared by the `ns_*` namespace conformance tests.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use craft_application::ports::{SessionRepo, UserRepo};
use craft_domain::entities::{AuthenticationIdentity, User};
use craft_domain::ids::UserId;
use craft_protocol::methods::{Method, Response};
use craft_server::NewToken;
use serde_json::{Value, json};

use crate::common::{Conn, Options, TestServer, code, hello, kind};

/// The method named `name`.
pub fn method(name: &str) -> Method {
    *Method::ALL
        .iter()
        .find(|m| m.as_str() == name)
        .unwrap_or_else(|| panic!("unknown method {name}"))
}

/// DTO conformance: the wire result must parse into the protocol's typed
/// result for `name`.
pub fn conform(name: &str, result: &Value) {
    if let Err(e) = Response::parse(method(name), result.clone()) {
        panic!("`{name}` result does not match its protocol type: {e}\n{result:#}");
    }
}

/// A server with an authenticated local-owner unix client and the seeded
/// project and workspace.
pub struct Fx {
    pub ts: TestServer,
    pub c: Conn,
    pub project: String,
    pub workspace: String,
}

impl Fx {
    pub async fn new() -> Self {
        Self::with(Options::default()).await
    }

    pub async fn with(opts: Options) -> Self {
        let ts = TestServer::start(opts).await;
        let c = ts
            .unix_client(&["streaming", "message.input", "session.subscribe"])
            .await;
        let project = ts.harness.project.id.to_string();
        let workspace = ts.harness.workspace.id.to_string();
        Self {
            ts,
            c,
            project,
            workspace,
        }
    }

    /// Calls `method` on the owner connection, checks DTO conformance and
    /// returns the result.
    pub async fn ok(&self, name: &str, params: Value) -> Value {
        ok_on(&self.c, name, params).await
    }

    /// Calls and expects an error; returns the error object.
    pub async fn err(&self, name: &str, params: Value) -> Value {
        self.c
            .call(name, params)
            .await
            .expect_err(&format!("`{name}` should fail"))
    }

    /// Creates a session in the seeded project and returns its id.
    pub async fn session(&self) -> String {
        self.session_titled("test session").await
    }

    pub async fn session_titled(&self, title: &str) -> String {
        let r = self
            .ok(
                "session.create",
                json!({"project_id": self.project, "workspace_id": self.workspace, "title": title}),
            )
            .await;
        r["session"]["id"].as_str().unwrap().to_owned()
    }

    /// Starts a turn and returns (turn id, result).
    pub async fn turn(&self, session: &str, text: &str) -> (String, Value) {
        let r = self
            .ok(
                "turn.start",
                json!({"session_id": session, "input": {"text": text}, "queue_if_busy": true}),
            )
            .await;
        (r["turn"]["id"].as_str().unwrap().to_owned(), r)
    }

    /// A second user with a token of `scopes`, connected over WebSocket.
    pub async fn other_user(&self, scopes: &[&str]) -> Conn {
        let now = self.ts.handle.shared().now();
        let user = User::new(
            "other",
            AuthenticationIdentity {
                provider: "test".to_owned(),
                subject: format!("other-{}", uuid_like()),
            },
            now,
        )
        .unwrap();
        let id: UserId = user.id;
        UserRepo::put(&self.ts.harness.store, user).await.unwrap();
        let created = self
            .ts
            .tokens
            .create(
                NewToken {
                    user_id: id,
                    name: "other".to_owned(),
                    scopes: scopes
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect::<BTreeSet<_>>(),
                    expires_at: None,
                },
                now,
            )
            .await
            .unwrap();
        let conn = Conn::websocket(&self.ts.ws_url(), Some(created.token.expose()))
            .await
            .unwrap();
        hello(&conn, &["streaming"]).await;
        conn
    }

    /// Current revision of a session in the store.
    pub async fn revision(&self, session: &str) -> u64 {
        let id = session.parse().unwrap();
        SessionRepo::get(&self.ts.harness.store, &id)
            .await
            .unwrap()
            .revision
            .get()
    }
}

fn uuid_like() -> String {
    format!("{:?}", std::time::SystemTime::now())
        .chars()
        .filter(char::is_ascii_digit)
        .collect()
}

/// Calls on any connection with DTO conformance.
pub async fn ok_on(conn: &Conn, name: &str, params: Value) -> Value {
    let result = conn
        .call(name, params)
        .await
        .unwrap_or_else(|e| panic!("`{name}` failed: {e:#}"));
    conform(name, &result);
    result
}

/// Asserts the error object has the given code and craft kind.
pub fn assert_err(err: &Value, want_code: i64, want_kind: &str) {
    assert_eq!(code(err), want_code, "{err:#}");
    assert_eq!(kind(err), want_kind, "{err:#}");
}

/// `invalid_params` (-32602): malformed identifier.
pub fn assert_invalid_params(err: &Value) {
    assert_eq!(code(err), -32602, "{err:#}");
}
