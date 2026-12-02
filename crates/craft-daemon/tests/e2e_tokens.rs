//! End to end: durable API tokens (PRD §21).
//!
//! * a token minted with `auth.token.create` authenticates after a daemon
//!   restart, and so does its revocation (and `auth.token.list` shows both);
//! * revoking a token closes the live connections that use it;
//! * the token declared in `[server.auth] token` (a private file) is imported
//!   at startup: it authenticates as the local owner, is listed with source
//!   `config`, and never appears in any response.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

mod support;

use std::path::Path;
use std::time::Duration;

use craft_client::{Auth, Client, ConnectOptions, Endpoint, Secret};
use craft_config::{AuthMode, CraftConfig, CredentialRef};
use serde_json::json;
use support::{connect, mock, params, start, stop, within};

/// A fake configured token (never a real credential shape).
const CONFIG_TOKEN: &str = "test-token-configured-for-e2e";

fn config_with_token(root: &Path, base_url: &str) -> CraftConfig {
    let path = root.join("server-token");
    std::fs::write(&path, format!("{CONFIG_TOKEN}\n")).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut config = support::config(root, base_url, vec![]);
    config.server.auth.mode = AuthMode::Token;
    config.server.auth.token = Some(CredentialRef::File(path));
    config
}

async fn connect_with_token(socket: &Path, token: &str) -> Result<Client, String> {
    tokio::time::timeout(
        support::WAIT,
        Client::connect(
            ConnectOptions::new(Endpoint::Unix(socket.to_path_buf()))
                .with_auth(Auth::Token(Secret::new(token)))
                .with_capabilities(support::capabilities())
                .with_request_timeout(Duration::from_secs(20)),
        ),
    )
    .await
    .expect("connect finishes")
    .map_err(|e| e.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tokens_and_revocations_survive_a_restart_and_revocation_closes_connections() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let config = || config_with_token(root.path(), &provider.openai_base_url());

    // ---- first daemon: mint two tokens ----------------------------------
    let daemon = start(root.path(), config()).await;
    let owner = connect(daemon.socket_path()).await;
    let keep = owner
        .auth()
        .token_create(params(
            json!({ "name": "kept", "scopes": ["transcript.read"] }),
        ))
        .await
        .expect("auth.token.create");
    let doomed = owner
        .auth()
        .token_create(params(json!({ "name": "doomed" })))
        .await
        .expect("auth.token.create");
    let listed = owner
        .auth()
        .token_list(params(json!({})))
        .await
        .expect("auth.token.list");
    let names: Vec<&str> = listed.tokens.iter().map(|t| t.name.as_str()).collect();
    assert!(
        names.contains(&"kept") && names.contains(&"doomed"),
        "{names:?}"
    );
    let configured = listed
        .tokens
        .iter()
        .find(|t| t.source == "config")
        .expect("the configured token is listed");
    assert!(configured.scopes.contains(&"admin".to_owned()));
    // Metadata only: no response carries a secret or the configured value.
    let text = serde_json::to_string(&listed).unwrap();
    assert!(!text.contains(keep.token.expose()), "{text}");
    assert!(!text.contains(CONFIG_TOKEN), "{text}");

    // The configured token authenticates as the owner.
    let operator = connect_with_token(daemon.socket_path(), CONFIG_TOKEN)
        .await
        .expect("the configured token authenticates");
    operator
        .sessions()
        .list(params(json!({})))
        .await
        .expect("an admin token can list sessions");
    within("close", operator.close()).await;

    // Revoking a token closes the connection that uses it.
    let victim = connect_with_token(daemon.socket_path(), doomed.token.expose())
        .await
        .expect("a minted token authenticates");
    victim
        .sessions()
        .list(params(json!({})))
        .await
        .expect("works before revocation");
    let revoked = owner
        .auth()
        .token_revoke(params(json!({ "token_id": doomed.token_id })))
        .await
        .expect("auth.token.revoke");
    assert!(revoked.revoked);
    within("the revoked connection is refused", async {
        loop {
            if victim.sessions().list(params(json!({}))).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    drop(victim);
    within("close", owner.close()).await;
    stop(&daemon).await;
    drop(daemon);

    // ---- second daemon: the same tokens, the same states -------------------
    let daemon = start(root.path(), config()).await;
    let kept = connect_with_token(daemon.socket_path(), keep.token.expose())
        .await
        .expect("a minted token survives the restart");
    kept.sessions()
        .list(params(json!({})))
        .await
        .expect("still authorized");
    within("close", kept.close()).await;
    assert!(
        connect_with_token(daemon.socket_path(), doomed.token.expose())
            .await
            .is_err(),
        "a revocation survives the restart"
    );
    assert!(
        connect_with_token(daemon.socket_path(), "test-token-wrong")
            .await
            .is_err()
    );

    let owner = connect(daemon.socket_path()).await;
    let all = owner
        .auth()
        .token_list(params(json!({ "include_inactive": true })))
        .await
        .expect("auth.token.list");
    let doomed_after = all
        .tokens
        .iter()
        .find(|t| t.token_id == doomed.token_id)
        .expect("revoked tokens stay listed");
    assert!(doomed_after.revoked_at.is_some());
    let kept_after = all
        .tokens
        .iter()
        .find(|t| t.token_id == keep.token_id)
        .unwrap();
    assert!(kept_after.last_used_at.is_some(), "last use is recorded");
    let active = owner
        .auth()
        .token_list(params(json!({})))
        .await
        .expect("auth.token.list");
    assert!(active.tokens.iter().all(|t| t.revoked_at.is_none()));
    within("close", owner.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
