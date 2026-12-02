//! `auth.*`: authentication, token creation, listing and revocation.
//!
//! Failure policy: every failed `auth.authenticate` is answered with the same
//! coarse `authentication` error after the same delay
//! (`limits.auth_failure_delay`), whatever the reason (unknown token, wrong
//! secret, expired, revoked, ineligible peer). The precise reason goes to the
//! rate-limited audit log and a bounded metric label, never to the client.
//! A persistent connection that fails more than
//! `limits.max_auth_failures_per_connection` times is closed (policy
//! violation) after the answer, which bounds online guessing per connection.
//! Credential material is never logged or echoed.

use std::collections::BTreeSet;

use craft_protocol::ids::{TokenId, UserId as WireUserId};
use craft_protocol::jsonrpc::RpcError;
use craft_protocol::methods::{
    AuthAuthenticateResult, AuthTokenCreateResult, AuthTokenListParams, AuthTokenListResult,
    AuthTokenRevokeResult, Credentials, Request, Response, TokenSummary,
};

use super::Call;
use super::client::register_pending_client;
use crate::auth::{AuthContext, NewToken, TokenError, TokenInfo, scopes};
use crate::error_map::{
    authentication_error, authorization_error, not_implemented, validation_error,
};
use crate::mapping::{HandlerResult, wire};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    match request {
        Request::AuthAuthenticate(p) => authenticate(call, p.credentials).await,
        Request::AuthTokenCreate(p) => create_token(call, p).await,
        Request::AuthTokenRevoke(p) => revoke_token(call, p.token_id.as_str()).await,
        Request::AuthTokenList(p) => list_tokens(call, p).await,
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
    let failures = call.conn.note_auth_failure();
    // Uniform delay so timing does not reveal which check failed.
    tokio::time::sleep(shared.config.limits.auth_failure_delay).await;
    if call.conn.is_bidirectional()
        && failures > shared.config.limits.max_auth_failures_per_connection
    {
        // The answer is still queued by the dispatcher; the writer flushes
        // it on a policy-violation close.
        shared.metrics.auth_failure("too_many_failures");
        call.conn
            .close(crate::connection::CloseReason::PolicyViolation(
                "too many failed authentications".to_owned(),
            ));
    }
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
                        TokenError::Unavailable => "token_store_unavailable",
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
    let revoked = owned
        && shared
            .tokens
            .revoke(token_id, shared.now())
            .await
            .map_err(|e| crate::error_map::internal_error(&e.to_string(), None))?;
    if revoked {
        shared.connections.close_for_token(token_id);
    }
    Ok(Response::AuthTokenRevoke(AuthTokenRevokeResult { revoked }))
}

/// `auth.token.list`: metadata of the caller's tokens (an admin: every
/// user's, optionally narrowed to one). Never secrets or digests.
async fn list_tokens(call: &Call<'_>, p: AuthTokenListParams) -> HandlerResult<Response> {
    let shared = call.shared;
    let Some(auth) = &call.auth else {
        return Err(authentication_error("not_authenticated").into());
    };
    let requested = match &p.user_id {
        Some(u) => Some(crate::mapping::dom(u.as_str(), "user_id")?),
        None => None,
    };
    let user = if auth.is_admin() {
        requested
    } else {
        // Another user's tokens look like no tokens (no existence leak).
        match requested {
            Some(u) if u != auth.user_id => {
                return Ok(Response::AuthTokenList(AuthTokenListResult {
                    tokens: Vec::new(),
                }));
            }
            _ => Some(auth.user_id),
        }
    };
    let now = shared.now();
    let tokens = shared
        .tokens
        .list(user)
        .await
        .into_iter()
        .filter(|t| p.include_inactive || t.is_active(now))
        .map(|t| summary(&t))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Response::AuthTokenList(AuthTokenListResult { tokens }))
}

fn summary(t: &TokenInfo) -> Result<TokenSummary, crate::mapping::HandlerError> {
    Ok(TokenSummary {
        token_id: wire::<TokenId>(&t.id)?,
        user_id: wire::<WireUserId>(&t.user_id)?,
        name: t.name.clone(),
        scopes: t.scopes.iter().cloned().collect(),
        source: t.source.label().to_owned(),
        created_at: t.created_at,
        expires_at: t.expires_at,
        revoked_at: t.revoked_at,
        last_used_at: t.last_used_at,
    })
}
