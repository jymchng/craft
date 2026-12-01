//! `auth.*` methods.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::{TokenId, UserId};

/// A secret string (token, proof). Its `Debug` and `Display` output is redacted
/// so it cannot leak into logs; serialization emits the real value because it
/// must reach the peer.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// Wraps a secret value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Exposes the secret. Call sites should be few and deliberate.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Credentials accepted by `auth.authenticate`.
///
/// Remote OAuth/OIDC flows will be added as new variants (additive change).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Credentials {
    /// Local owner identity on a protected local transport (unix socket / named
    /// pipe). `proof` is an optional filesystem-delivered nonce.
    LocalOwner {
        /// Optional proof of local access.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof: Option<Secret>,
    },
    /// A long-lived API token created with `auth.token.create`.
    ApiToken {
        /// The token secret.
        token: Secret,
    },
    /// A short-lived session credential previously returned by this method,
    /// used to re-authenticate after a reconnect.
    Session {
        /// The session credential.
        token: Secret,
    },
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LocalOwner { .. } => f.write_str("Credentials::LocalOwner"),
            Self::ApiToken { .. } => f.write_str("Credentials::ApiToken(<redacted>)"),
            Self::Session { .. } => f.write_str("Credentials::Session(<redacted>)"),
        }
    }
}

/// Params of `auth.authenticate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthAuthenticateParams {
    /// Credentials to verify.
    pub credentials: Credentials,
}

/// The authenticated actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    /// User id.
    pub user_id: UserId,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Roles granted (for example `owner`, `admin`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// Token scopes in effect, when authenticated with a scoped token.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

/// Result of `auth.authenticate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthAuthenticateResult {
    /// The authenticated actor.
    pub principal: Principal,
    /// Session credential for cheap re-authentication after reconnects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_token: Option<Secret>,
    /// Expiry of the session credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

/// Params of `auth.token.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTokenCreateParams {
    /// Human-readable name.
    pub name: String,
    /// Requested scopes; the server grants at most the caller's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    /// Optional expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

/// Result of `auth.token.create`. The secret is returned exactly once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTokenCreateResult {
    /// Token record id (safe to display and log).
    pub token_id: TokenId,
    /// The token secret; never retrievable again.
    pub token: Secret,
    /// Name.
    pub name: String,
    /// Granted scopes.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

/// Params of `auth.token.revoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTokenRevokeParams {
    /// Token record to revoke.
    pub token_id: TokenId,
}

/// Result of `auth.token.revoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTokenRevokeResult {
    /// True when the token was active and is now revoked; false if it was
    /// already revoked (idempotent).
    pub revoked: bool,
}

/// Params of `auth.token.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthTokenListParams {
    /// Only tokens of this user. Callers without the `admin` scope always see
    /// only their own user's tokens; an admin sees every user's unless this
    /// narrows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<UserId>,
    /// Include revoked and expired tokens (default: active ones only).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_inactive: bool,
}

/// One token as `auth.token.list` shows it: metadata only, never the secret
/// or anything derived from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSummary {
    /// Token record id.
    pub token_id: TokenId,
    /// The user the token acts as.
    pub user_id: UserId,
    /// Name.
    pub name: String,
    /// Granted scopes.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Where the token came from: `api` (`auth.token.create`) or `config`
    /// (imported from the server configuration at startup). Open-ended.
    pub source: String,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Revocation time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<DateTime<Utc>>,
    /// Last successful authentication (coarse, about a minute).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
}

/// Result of `auth.token.list`, ordered by creation time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTokenListResult {
    /// The tokens.
    #[serde(default)]
    pub tokens: Vec<TokenSummary>,
}
