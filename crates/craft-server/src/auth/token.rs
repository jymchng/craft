//! API tokens: creation, hashed storage, constant-time verification.
//!
//! A token string looks like `ctk_<id>_<secret>` where `id` is 32 hex
//! characters (the public record id, `tok_<id>` on the wire) and `secret` is
//! 64 hex characters (256 bits of CSPRNG output). Only the SHA-256 digest of
//! the secret is stored; the full token is returned **once**, by
//! [`TokenStore::create`]. Verification hashes the presented secret and
//! compares digests in constant time, and does the same work for unknown ids
//! so response time does not reveal which ids exist.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::UserId;
use craft_observability::Secret;
use sha2::{Digest, Sha256};

/// Prefix of every token string.
pub const TOKEN_PREFIX: &str = "ctk_";
/// Prefix of token record ids on the wire.
pub const TOKEN_ID_PREFIX: &str = "tok_";

/// Why a presented token was not accepted. The wire error is always the same
/// coarse `authentication` error; the reason is for audit logs only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    /// Malformed, unknown, or wrong secret.
    #[error("invalid token")]
    Invalid,
    /// Past its expiry.
    #[error("expired token")]
    Expired,
    /// Revoked.
    #[error("revoked token")]
    Revoked,
}

impl TokenError {
    /// Stable audit label (never sent to clients).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Expired => "expired",
            Self::Revoked => "revoked",
        }
    }
}

/// Public metadata of a token (never contains the secret or its digest).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenInfo {
    /// Record id, `tok_<hex>`.
    pub id: String,
    /// The user the token acts as.
    pub user_id: UserId,
    /// Human label.
    pub name: String,
    /// Granted scopes (see [`crate::auth::scopes`]).
    pub scopes: BTreeSet<String>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Expiry, if any.
    pub expires_at: Option<DateTime<Utc>>,
}

/// A token to create.
#[derive(Debug, Clone)]
pub struct NewToken {
    /// The user the token acts as.
    pub user_id: UserId,
    /// Human label.
    pub name: String,
    /// Scopes.
    pub scopes: BTreeSet<String>,
    /// Expiry, if any.
    pub expires_at: Option<DateTime<Utc>>,
}

/// A freshly created token: the only place the secret ever exists.
#[derive(Debug, Clone)]
pub struct CreatedToken {
    /// Public metadata.
    pub info: TokenInfo,
    /// The full token string. `Debug` prints `[REDACTED]`.
    pub token: Secret<String>,
}

/// Storage of API tokens. Implementations MUST store only digests.
///
/// The in-memory [`MemoryTokenStore`] is the reference implementation; a
/// durable store (database table with a unique index on the id) is supplied by
/// the composition root.
#[async_trait]
pub trait TokenStore: Send + Sync + std::fmt::Debug {
    /// Creates a token and returns its secret exactly once.
    async fn create(&self, new: NewToken, now: DateTime<Utc>) -> Result<CreatedToken, TokenError>;

    /// Verifies a presented token string.
    async fn verify(&self, presented: &str, now: DateTime<Utc>) -> Result<TokenInfo, TokenError>;

    /// Revokes a token by record id. Returns whether it was active.
    async fn revoke(&self, id: &str) -> bool;

    /// Whether the token is still usable (not revoked, not expired).
    async fn is_active(&self, id: &str, now: DateTime<Utc>) -> bool;

    /// The token's metadata, if it exists (any state).
    async fn get(&self, id: &str) -> Option<TokenInfo>;
}

type Digest32 = [u8; 32];

fn digest(secret: &str) -> Digest32 {
    let mut h = Sha256::new();
    h.update(secret.as_bytes());
    h.finalize().into()
}

/// Constant-time equality of two digests.
fn ct_eq(a: &Digest32, b: &Digest32) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 256 bits from the OS CSPRNG, hex encoded.
fn random_hex_32() -> String {
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    format!("{}{}", a.simple(), b.simple())
}

fn parse_token(presented: &str) -> Option<(&str, &str)> {
    let rest = presented.strip_prefix(TOKEN_PREFIX)?;
    let (id, secret) = rest.split_once('_')?;
    let hex = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit());
    (hex(id, 32) && hex(secret, 64)).then_some((id, secret))
}

#[derive(Debug)]
struct Record {
    info: TokenInfo,
    digest: Digest32,
    revoked: bool,
}

/// In-memory [`TokenStore`].
#[derive(Debug, Default)]
pub struct MemoryTokenStore {
    records: Mutex<HashMap<String, Record>>,
}

impl MemoryTokenStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Record>> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl TokenStore for MemoryTokenStore {
    async fn create(&self, new: NewToken, now: DateTime<Utc>) -> Result<CreatedToken, TokenError> {
        let id_hex = uuid::Uuid::new_v4().simple().to_string();
        let secret = random_hex_32();
        let info = TokenInfo {
            id: format!("{TOKEN_ID_PREFIX}{id_hex}"),
            user_id: new.user_id,
            name: new.name,
            scopes: new.scopes,
            created_at: now,
            expires_at: new.expires_at,
        };
        let token = format!("{TOKEN_PREFIX}{id_hex}_{secret}");
        self.lock().insert(
            id_hex,
            Record {
                info: info.clone(),
                digest: digest(&secret),
                revoked: false,
            },
        );
        Ok(CreatedToken {
            info,
            token: Secret::new(token),
        })
    }

    async fn verify(&self, presented: &str, now: DateTime<Utc>) -> Result<TokenInfo, TokenError> {
        let Some((id, secret)) = parse_token(presented) else {
            // Same work as a well-formed miss.
            let _ = ct_eq(&digest(presented), &[0u8; 32]);
            return Err(TokenError::Invalid);
        };
        let presented_digest = digest(secret);
        let guard = self.lock();
        let (stored, record) = match guard.get(id) {
            Some(r) => (r.digest, Some(r)),
            None => ([0u8; 32], None),
        };
        let equal = ct_eq(&presented_digest, &stored);
        let Some(record) = record.filter(|_| equal) else {
            return Err(TokenError::Invalid);
        };
        if record.revoked {
            return Err(TokenError::Revoked);
        }
        if record.info.expires_at.is_some_and(|t| t <= now) {
            return Err(TokenError::Expired);
        }
        Ok(record.info.clone())
    }

    async fn revoke(&self, id: &str) -> bool {
        let key = id.strip_prefix(TOKEN_ID_PREFIX).unwrap_or(id);
        match self.lock().get_mut(key) {
            Some(r) if !r.revoked => {
                r.revoked = true;
                true
            }
            _ => false,
        }
    }

    async fn is_active(&self, id: &str, now: DateTime<Utc>) -> bool {
        let key = id.strip_prefix(TOKEN_ID_PREFIX).unwrap_or(id);
        self.lock()
            .get(key)
            .is_some_and(|r| !r.revoked && r.info.expires_at.is_none_or(|t| t > now))
    }

    async fn get(&self, id: &str) -> Option<TokenInfo> {
        let key = id.strip_prefix(TOKEN_ID_PREFIX).unwrap_or(id);
        self.lock().get(key).map(|r| r.info.clone())
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    fn new_token(expires: Option<DateTime<Utc>>) -> NewToken {
        NewToken {
            user_id: UserId::new(),
            name: "test".to_owned(),
            scopes: BTreeSet::new(),
            expires_at: expires,
        }
    }

    #[tokio::test]
    async fn create_verify_revoke() {
        let store = MemoryTokenStore::new();
        let now = Utc::now();
        let created = store.create(new_token(None), now).await.unwrap();
        let token = created.token.expose().clone();
        assert!(token.starts_with(TOKEN_PREFIX));
        assert_eq!(format!("{:?}", created.token), "Secret([REDACTED])");
        let info = store.verify(&token, now).await.unwrap();
        assert_eq!(info.id, created.info.id);
        assert!(store.is_active(&info.id, now).await);
        assert!(store.revoke(&info.id).await);
        assert!(!store.revoke(&info.id).await, "second revoke is a no-op");
        assert_eq!(store.verify(&token, now).await, Err(TokenError::Revoked));
        assert!(!store.is_active(&info.id, now).await);
    }

    #[tokio::test]
    async fn rejects_wrong_secret_malformed_and_unknown() {
        let store = MemoryTokenStore::new();
        let now = Utc::now();
        let created = store.create(new_token(None), now).await.unwrap();
        let token = created.token.expose().clone();
        let mut wrong = token.clone();
        wrong.pop();
        wrong.push(if token.ends_with('0') { '1' } else { '0' });
        assert_eq!(store.verify(&wrong, now).await, Err(TokenError::Invalid));
        assert_eq!(store.verify("garbage", now).await, Err(TokenError::Invalid));
        assert_eq!(store.verify("", now).await, Err(TokenError::Invalid));
        let other = format!("{TOKEN_PREFIX}{}_{}", "0".repeat(32), "0".repeat(64));
        assert_eq!(store.verify(&other, now).await, Err(TokenError::Invalid));
    }

    #[tokio::test]
    async fn expiry_is_enforced() {
        let store = MemoryTokenStore::new();
        let now = Utc::now();
        let created = store
            .create(new_token(Some(now + Duration::seconds(10))), now)
            .await
            .unwrap();
        let token = created.token.expose().clone();
        assert!(store.verify(&token, now).await.is_ok());
        let later = now + Duration::seconds(11);
        assert_eq!(store.verify(&token, later).await, Err(TokenError::Expired));
        assert!(!store.is_active(&created.info.id, later).await);
    }

    #[tokio::test]
    async fn tokens_are_unique_and_high_entropy() {
        let store = MemoryTokenStore::new();
        let now = Utc::now();
        let a = store.create(new_token(None), now).await.unwrap();
        let b = store.create(new_token(None), now).await.unwrap();
        assert_ne!(a.token.expose(), b.token.expose());
        assert_eq!(a.token.expose().len(), TOKEN_PREFIX.len() + 32 + 1 + 64);
    }
}
