//! The authenticated identity of a connection and its translation into an
//! application-layer [`Principal`].

use std::collections::BTreeSet;

use craft_application::services::{Grant, Principal};
use craft_domain::ids::{ClientId, CorrelationId, UserId};

use super::token::TokenInfo;

/// Token scopes. A scope is either [`ADMIN`](scopes::ADMIN) or the name of a
/// capability/grant in [`craft_protocol::capabilities::names`] (for example
/// `transcript.read`, `debug.inspect`, `raw_payload.read`).
pub mod scopes {
    use craft_protocol::capabilities::names;

    /// Server administrator: every grant, operator access to all sessions,
    /// `system.shutdown`, `diagnostics.run`.
    pub const ADMIN: &str = "admin";

    /// Whether `scope` is a scope this server understands.
    #[must_use]
    pub fn is_known(scope: &str) -> bool {
        scope == ADMIN
            || scope == craft_protocol::capabilities::grants::RAW_PAYLOAD_READ
            || names::ALL.contains(&scope)
    }
}

/// How the connection authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    /// Verified local peer (unix-socket uid or permitted loopback peer).
    LocalOwner,
    /// API bearer token.
    ApiToken,
}

/// Who a connection is, as established by authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    /// The user acting.
    pub user_id: UserId,
    /// How the user authenticated.
    pub method: AuthMethod,
    /// Record id (`tok_...`) of the token used, if any.
    pub token_id: Option<String>,
    scopes: BTreeSet<String>,
}

impl AuthContext {
    /// The local owner: every grant.
    #[must_use]
    pub fn local_owner(user_id: UserId) -> Self {
        Self {
            user_id,
            method: AuthMethod::LocalOwner,
            token_id: None,
            scopes: BTreeSet::from([scopes::ADMIN.to_owned()]),
        }
    }

    /// The identity behind a verified token.
    #[must_use]
    pub fn from_token(info: &TokenInfo) -> Self {
        Self {
            user_id: info.user_id,
            method: AuthMethod::ApiToken,
            token_id: Some(info.id.clone()),
            scopes: info.scopes.clone(),
        }
    }

    /// Whether this identity is a server administrator.
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.scopes.contains(scopes::ADMIN)
    }

    /// Whether the identity holds the grant `name` (admins hold all).
    #[must_use]
    pub fn has_grant(&self, name: &str) -> bool {
        self.is_admin() || self.scopes.contains(name)
    }

    /// Scopes as a sorted list (for `auth.authenticate` results).
    #[must_use]
    pub fn scope_list(&self) -> Vec<String> {
        self.scopes.iter().cloned().collect()
    }

    /// Roles shown to clients.
    #[must_use]
    pub fn roles(&self) -> Vec<String> {
        let mut roles = vec![match self.method {
            AuthMethod::LocalOwner => "owner".to_owned(),
            AuthMethod::ApiToken => "token".to_owned(),
        }];
        if self.is_admin() {
            roles.push("admin".to_owned());
        }
        roles
    }

    /// Whether this identity may hand out every scope in `requested`
    /// (no privilege escalation through token creation).
    #[must_use]
    pub fn can_grant(&self, requested: &BTreeSet<String>) -> bool {
        self.is_admin() || requested.is_subset(&self.scopes)
    }

    /// The application principal for one request.
    #[must_use]
    pub fn principal(
        &self,
        client: Option<ClientId>,
        correlation: Option<CorrelationId>,
    ) -> Principal {
        let mut p = Principal::user(self.user_id);
        p.client_id = client;
        p.correlation_id = correlation;
        if self.is_admin() {
            p = p.with_grant(Grant::Operator);
        }
        if self.has_grant(craft_protocol::capabilities::grants::RAW_PAYLOAD_READ) {
            p = p.with_grant(Grant::RawPayloadRead);
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_follow_scopes() {
        let user = UserId::new();
        let info = TokenInfo {
            id: "tok_x".into(),
            user_id: user,
            name: "t".into(),
            scopes: BTreeSet::from(["transcript.read".to_owned()]),
            created_at: chrono::Utc::now(),
            expires_at: None,
            source: super::super::token::TokenSource::Api,
            revoked_at: None,
            last_used_at: None,
        };
        let ctx = AuthContext::from_token(&info);
        assert!(ctx.has_grant("transcript.read"));
        assert!(!ctx.has_grant("debug.inspect"));
        assert!(!ctx.is_admin());
        let p = ctx.principal(None, None);
        assert!(!p.is_operator());
        assert!(!p.can_read_raw_payload());
        let owner = AuthContext::local_owner(user);
        assert!(owner.has_grant("debug.inspect"));
        assert!(owner.principal(None, None).is_operator());
        assert!(owner.principal(None, None).can_read_raw_payload());
    }

    #[test]
    fn no_privilege_escalation() {
        let user = UserId::new();
        let info = TokenInfo {
            id: "tok_x".into(),
            user_id: user,
            name: "t".into(),
            scopes: BTreeSet::from(["transcript.read".to_owned()]),
            created_at: chrono::Utc::now(),
            expires_at: None,
            source: super::super::token::TokenSource::Api,
            revoked_at: None,
            last_used_at: None,
        };
        let ctx = AuthContext::from_token(&info);
        assert!(ctx.can_grant(&BTreeSet::from(["transcript.read".to_owned()])));
        assert!(!ctx.can_grant(&BTreeSet::from(["admin".to_owned()])));
    }

    #[test]
    fn known_scopes() {
        assert!(scopes::is_known("admin"));
        assert!(scopes::is_known("raw_payload.read"));
        assert!(scopes::is_known("debug.inspect"));
        assert!(!scopes::is_known("root"));
    }
}
