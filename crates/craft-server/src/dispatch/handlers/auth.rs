//! `auth.*`: authentication, token creation and revocation.
//!
//! Failure policy: every failed `auth.authenticate` is answered with the same
//! coarse `authentication` error after the same delay
//! (`limits.auth_failure_delay`), whatever the reason (unknown token, wrong
//! secret, expired, revoked, ineligible peer). The precise reason goes to the
//! rate-limited audit log and a bounded metric label, never to the client.
//! Credential material is never logged or echoed.

use std::collections::BTreeSet;

use craft_protocol::ids::{TokenId, UserId as WireUserId};
use craft_protocol::jsonrpc::RpcError;
use craft_protocol::methods::{
    AuthAuthenticateResult, AuthTokenCreateResult, AuthTokenRevokeResult, Credentials, Request,
    Response,
};

use super::Call;
use super::client::register_pending_client;
use crate::auth::{AuthContext, NewToken, TokenError, scopes};
use crate::error_map::{
    authentication_error, authorization_error, not_implemented, validation_error,
};
use crate::mapping::{HandlerResult, wire};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    match request {
        Request::AuthAuthenticate(p) => authenticate(call, p.credentials).await,
        Request::AuthTokenCreate(p) => create_token(call, p).await,
        Request::AuthTokenRevoke(p) => revoke_token(call, p.token_id.as_str()).await,
        other => Err(not_implemented(other.method().as_str(), "not an auth method").into()),
    }
}

async fn fail(call: &Call<'_>, reason: &'static str) -> RpcError {
    let shared = call.shared;
    shared.audit.failure(
        &format!("{:?}", call.conn.transport()),
        &call.conn.peer().description,
        reason,
    );
    shared.metrics.auth_failure(reason);
    // Uniform delay so timing does not reveal which check failed.
    tokio::time::sleep(shared.config.limits.auth_failure_delay).await;
    authentication_error("invalid_credentials")
}

async fn authenticate(call: &Call<'_>, credentials: Credentials) -> HandlerResult<Response> {
    let shared = call.shared;
    let (auth, expires_at) = match credentials {
        Credentials::LocalOwner { .. } => {
            if !call.conn.peer().local_owner_eligible {
                return Err(fail(call, "local_owner_ineligible").await.into());
            }
            let user = shared.local_owner().await.map_err(|e| {
                crate::error_map::internal_error(
                    &e.to_string(),
                    Some(&call.correlation.to_string()),
                )
            })?;
            (AuthContext::local_owner(user), None)
        }
        Credentials::ApiToken { token } => {
            match shared.tokens.verify(token.expose(), shared.now()).await {
                Ok(info) => (AuthContext::from_token(&info), info.expires_at),
                Err(e) => {
                    let reason = match e {
                        TokenError::Invalid => "token_invalid",
                        TokenError::Expired => "token_expired",
                        TokenError::Revoked => "token_revoked",
                    };
                    return Err(fail(call, reason).await.into());
                }
            }
        }
        Credentials::Session { .. } => {
            // Extension point: a session-credential verifier plugs in here.
            return Err(fail(call, "unsupported_credential_type").await.into());
        }
        // `Credentials` is exhaustive today; a future credential type this
        // server does not know is simply not accepted.
        #[allow(unreachable_patterns)]
        _ => return Err(fail(call, "unsupported_credential_type").await.into()),
    };
    call.conn.set_auth(Some(auth.clone()));
    // A hello that arrived before authentication registers its client now.
    register_pending_client(call.shared, call.conn, &auth).await?;
    Ok(Response::AuthAuthenticate(AuthAuthenticateResult {
        principal: craft_protocol::methods::Principal {
            user_id: wire::<WireUserId>(&auth.user_id)?,
            display_name: None,
            roles: auth.roles(),
            scopes: auth.scope_list(),
        },
        session_token: None,
        expires_at,
    }))
}

async fn create_token(
    call: &Call<'_>,
    p: craft_protocol::methods::AuthTokenCreateParams,
) -> HandlerResult<Response> {
    let shared = call.shared;
    let Some(auth) = &call.auth else {
        return Err(authentication_error("not_authenticated").into());
    };
    let name = p.name.trim();
    if name.is_empty() || name.chars().count() > 128 {
        return Err(validation_error("name", "must be 1-128 characters").into());
    }
    if let Some(bad) = p.scopes.iter().find(|s| !scopes::is_known(s)) {
        return Err(validation_error("scopes", &format!("unknown scope `{bad}`")).into());
    }
    let requested: BTreeSet<String> = p.scopes.iter().cloned().collect();
    if !auth.can_grant(&requested) {
        return Err(authorization_error("scopes held by the caller").into());
    }
    let now = shared.now();
    if p.expires_at.is_some_and(|t| t <= now) {
        return Err(validation_error("expires_at", "must be in the future").into());
    }
    let created = shared
        .tokens
        .create(
            NewToken {
                user_id: auth.user_id,
                name: name.to_owned(),
                scopes: requested,
                expires_at: p.expires_at,
            },
            now,
        )
        .await
        .map_err(|e| crate::error_map::internal_error(&e.to_string(), None))?;
    Ok(Response::AuthTokenCreate(AuthTokenCreateResult {
        token_id: wire::<TokenId>(&created.info.id)?,
        token: craft_protocol::methods::Secret::new(created.token.expose().clone()),
        name: created.info.name,
        scopes: created.info.scopes.into_iter().collect(),
        created_at: created.info.created_at,
        expires_at: created.info.expires_at,
    }))
}

async fn revoke_token(call: &Call<'_>, token_id: &str) -> HandlerResult<Response> {
    let shared = call.shared;
    let Some(auth) = &call.auth else {
        return Err(authentication_error("not_authenticated").into());
    };
    // A caller may revoke its own user's tokens; admins any token. Anything
    // else looks like an unknown token (no existence leak).
    let owned = match shared.tokens.get(token_id).await {
        Some(info) => auth.is_admin() || info.user_id == auth.user_id,
        None => false,
    };
    let revoked = owned && shared.tokens.revoke(token_id).await;
    if revoked {
        shared.connections.close_for_token(token_id);
    }
    Ok(Response::AuthTokenRevoke(AuthTokenRevokeResult { revoked }))
}
