//! API tokens: creation, salted hashed storage, constant-time verification.
//!
//! A minted token string looks like `ctk_<id>_<secret>` where `id` is 32 hex
//! characters (the public record id is `tok_<id>`) and `secret` is 64 hex
//! characters (256 bits of CSPRNG output). A record stores a random 16-byte
//! **salt** and `SHA-256(salt || secret)`; the full token is returned
//! **once**, by [`TokenStore::create`], and exists nowhere else. Verification
//! hashes the presented secret with the record's salt and compares digests in
//! constant time, and does the same work for unknown ids so response time does
//! not reveal which ids exist.
//!
//! **Configuration tokens.** The token a deployment declares in its
//! configuration (`[server.auth] token = { env = ... }` or `{ file = ... }`)
//! is imported at startup by [`TokenStore::import_config`]: it acts as the
//! local owner with the `admin` scope, its record id is derived from the
//! (non-secret) configuration path, and it is stored salted and hashed like
//! any other token. Its value may have any shape, so a presented token that is
//! not a minted one is compared, in constant time, with every configuration
//! token. Rotating the secret replaces the record (a revoked one becomes
//! active again only with a **new** secret); removing it from the
//! configuration revokes it at the next start.
//!
//! Two stores implement [`TokenStore`] on the same core:
//!
//! * [`MemoryTokenStore`]: nothing survives a restart (tests, embedders);
//! * [`DurableTokenStore`]: write-through to an
//!   [`ApiTokenRepo`](craft_application::ports::ApiTokenRepo) (SQLite in the
//!   daemon). Its cache is loaded once at open; the daemon holds the instance
//!   lock, so it is the only writer and the cache is authoritative.
//!
//! Every request re-checks [`TokenStore::is_active`] (revocation takes
//! effect on the next request of a live connection), so lookups never touch
//! storage: only create, revoke, import and a coarse last-use update do.
//! Nothing here logs a token, a secret, a salt or a digest.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use craft_application::ports::{ApiTokenRecord, ApiTokenRepo, ApiTokenSource};
use craft_domain::ids::UserId;
use craft_observability::Secret;
use sha2::{Digest, Sha256};

use super::context::scopes;

/// Prefix of every minted token string.
pub const TOKEN_PREFIX: &str = "ctk_";
/// Prefix of token record ids on the wire.
pub const TOKEN_ID_PREFIX: &str = "tok_";
/// `last_used_at` is persisted at most this often per token.
const LAST_USE_RESOLUTION: Duration = Duration::seconds(60);
/// Bytes of salt per record.
const SALT_BYTES: usize = 16;
/// Configured tokens shorter than this are accepted with a warning.
const MIN_CONFIG_TOKEN_CHARS: usize = 24;

/// Why a presented token was not accepted, or a token operation failed. The
/// wire error for a failed authentication is always the same coarse
/// `authentication` error; the reason is for audit logs only.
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
    /// The token storage could not be written (create, revoke, import).
    #[error("token storage is unavailable")]
    Unavailable,
}

impl TokenError {
    /// Stable audit label (never sent to clients).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Expired => "expired",
            Self::Revoked => "revoked",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Where a token came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenSource {
    /// Minted by `auth.token.create`.
    Api,
    /// Imported from the configuration at startup.
    Config,
}

impl TokenSource {
    /// Wire label: `api` or `config`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Config => "config",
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
    /// Where it came from.
    pub source: TokenSource,
    /// Revocation time, if revoked.
    pub revoked_at: Option<DateTime<Utc>>,
    /// Last successful authentication (coarse).
    pub last_used_at: Option<DateTime<Utc>>,
}

impl TokenInfo {
    /// Whether the token may authenticate at `now`.
    #[must_use]
    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && self.expires_at.is_none_or(|t| t > now)
    }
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

/// A token declared in the configuration, resolved from its credential
/// reference by the composition root.
#[derive(Debug, Clone)]
pub struct ConfigToken {
    /// The configuration path that declared it (`server.auth.token`). Not
    /// secret; unique among configuration tokens.
    pub reference: String,
    /// The resolved value. `Debug` prints `[REDACTED]`.
    pub secret: Secret<String>,
}

/// What [`TokenStore::import_config`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConfigImport {
    /// Records created or replaced (new reference, or a rotated secret).
    pub imported: usize,
    /// Records already matching their configuration (left as they are,
    /// including a revocation).
    pub unchanged: usize,
    /// Records of references no longer configured, revoked now.
    pub retired: usize,
    /// Configured values refused (empty).
    pub rejected: usize,
}

/// Storage of API tokens. Implementations MUST store only salted digests.
#[async_trait]
pub trait TokenStore: Send + Sync + std::fmt::Debug {
    /// Creates a token and returns its secret exactly once.
    async fn create(&self, new: NewToken, now: DateTime<Utc>) -> Result<CreatedToken, TokenError>;

    /// Verifies a presented token string.
    async fn verify(&self, presented: &str, now: DateTime<Utc>) -> Result<TokenInfo, TokenError>;

    /// Revokes a token by record id at `now`. Returns whether it was active
    /// (`false` for unknown or already revoked tokens).
    async fn revoke(&self, id: &str, now: DateTime<Utc>) -> Result<bool, TokenError>;

    /// Whether the token is still usable (not revoked, not expired).
    async fn is_active(&self, id: &str, now: DateTime<Utc>) -> bool;

    /// The token's metadata, if it exists (any state).
    async fn get(&self, id: &str) -> Option<TokenInfo>;

    /// Every token (any state) of `user`, or of every user with `None`,
    /// ordered by `(created_at, id)`.
    async fn list(&self, user: Option<UserId>) -> Vec<TokenInfo>;

    /// Imports the configuration-declared tokens; they act as `owner` with
    /// the `admin` scope. See the [module documentation](self).
    async fn import_config(
        &self,
        tokens: Vec<ConfigToken>,
        owner: UserId,
        now: DateTime<Utc>,
    ) -> Result<ConfigImport, TokenError>;
}

// ---- hashing ---------------------------------------------------------------

type Digest32 = [u8; 32];

fn salted_digest(salt: &[u8], secret: &str) -> Digest32 {
    let mut h = Sha256::new();
    h.update(salt);
    h.update(secret.as_bytes());
    h.finalize().into()
}

/// Constant-time equality of two digests (a stored digest of the wrong
/// length never matches, after the same amount of work).
fn ct_eq(a: &Digest32, b: &[u8]) -> bool {
    let mut diff = u8::from(b.len() != a.len());
    for (i, x) in a.iter().enumerate() {
        diff |= x ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

/// 256 bits from the OS CSPRNG, hex encoded.
fn random_hex_32() -> String {
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    format!("{}{}", a.simple(), b.simple())
}

/// A fresh random salt (CSPRNG).
fn random_salt() -> Vec<u8> {
    uuid::Uuid::new_v4().as_bytes()[..SALT_BYTES].to_vec()
}

fn parse_token(presented: &str) -> Option<(&str, &str)> {
    let rest = presented.strip_prefix(TOKEN_PREFIX)?;
    let (id, secret) = rest.split_once('_')?;
    let hex = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit());
    (hex(id, 32) && hex(secret, 64)).then_some((id, secret))
}

/// `tok_<hex>` for either spelling of an id.
fn record_id(id: &str) -> String {
    if id.starts_with(TOKEN_ID_PREFIX) {
        id.to_owned()
    } else {
        format!("{TOKEN_ID_PREFIX}{id}")
    }
}

/// The stable record id of a configuration token: derived from its
/// (non-secret) reference, never from its value.
fn config_record_id(reference: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"craft-config-token:");
    h.update(reference.as_bytes());
    let digest: Digest32 = h.finalize().into();
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{TOKEN_ID_PREFIX}{hex}")
}

fn info_of(r: &ApiTokenRecord) -> TokenInfo {
    TokenInfo {
        id: r.id.clone(),
        user_id: r.user_id,
        name: r.name.clone(),
        scopes: r.scopes.clone(),
        created_at: r.created_at,
        expires_at: r.expires_at,
        source: match r.source {
            ApiTokenSource::Api => TokenSource::Api,
            ApiTokenSource::Config { .. } => TokenSource::Config,
        },
        revoked_at: r.revoked_at,
        last_used_at: r.last_used_at,
    }
}

fn unavailable(what: &str, e: &craft_application::ports::PortError) -> TokenError {
    tracing::warn!(component = "server", error = %e, "token storage: {what} failed");
    TokenError::Unavailable
}

// ---- the shared core ---------------------------------------------------------

#[derive(Debug, Default)]
struct Cache {
    records: HashMap<String, ApiTokenRecord>,
    /// Last `last_used_at` written to the repository, per record.
    persisted_use: HashMap<String, DateTime<Utc>>,
}

/// Cache plus optional write-through repository.
struct Core {
    cache: Mutex<Cache>,
    repo: Option<Arc<dyn ApiTokenRepo>>,
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenStore")
            .field("durable", &self.repo.is_some())
            .field("records", &self.lock().records.len())
            .finish()
    }
}

impl Core {
    fn new(repo: Option<Arc<dyn ApiTokenRepo>>, records: Vec<ApiTokenRecord>) -> Self {
        let cache = Cache {
            persisted_use: records
                .iter()
                .filter_map(|r| r.last_used_at.map(|t| (r.id.clone(), t)))
                .collect(),
            records: records.into_iter().map(|r| (r.id.clone(), r)).collect(),
        };
        Self {
            cache: Mutex::new(cache),
            repo,
        }
    }

    /// Never held across an `.await`.
    fn lock(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn store_new(&self, record: &ApiTokenRecord) -> Result<(), TokenError> {
        if let Some(repo) = &self.repo {
            repo.create(record.clone())
                .await
                .map_err(|e| unavailable("create", &e))?;
        }
        Ok(())
    }

    async fn create(&self, new: NewToken, now: DateTime<Utc>) -> Result<CreatedToken, TokenError> {
        let id_hex = uuid::Uuid::new_v4().simple().to_string();
        let secret = random_hex_32();
        let salt = random_salt();
        let record = ApiTokenRecord {
            id: format!("{TOKEN_ID_PREFIX}{id_hex}"),
            user_id: new.user_id,
            name: new.name,
            scopes: new.scopes,
            source: ApiTokenSource::Api,
            digest: salted_digest(&salt, &secret).to_vec(),
            salt,
            created_at: now,
            expires_at: new.expires_at,
            revoked_at: None,
            last_used_at: None,
        };
        self.store_new(&record).await?;
        let info = info_of(&record);
        self.lock().records.insert(record.id.clone(), record);
        Ok(CreatedToken {
            info,
            token: Secret::new(format!("{TOKEN_PREFIX}{id_hex}_{secret}")),
        })
    }

    /// The record `presented` authenticates as, compared in constant time
    /// with the candidate minted record and with every configuration record.
    fn find(&self, presented: &str) -> Option<ApiTokenRecord> {
        let cache = self.lock();
        let mut found: Option<&ApiTokenRecord> = None;
        // A minted token: one candidate, by id. An unknown id costs the same
        // hash and comparison.
        if let Some((id_hex, secret)) = parse_token(presented) {
            let candidate = cache
                .records
                .get(&format!("{TOKEN_ID_PREFIX}{id_hex}"))
                .filter(|r| r.source == ApiTokenSource::Api);
            let salt = candidate.map_or(&[0u8; SALT_BYTES][..], |r| r.salt.as_slice());
            let digest = salted_digest(salt, secret);
            let stored = candidate.map_or(&[0u8; 32][..], |r| r.digest.as_slice());
            if ct_eq(&digest, stored) && candidate.is_some() {
                found = candidate;
            }
        } else {
            let _ = ct_eq(&salted_digest(&[0u8; SALT_BYTES], presented), &[0u8; 32]);
        }
        // Configuration tokens may have any shape: compare with all of them
        // (few), without stopping at a match.
        for r in cache
            .records
            .values()
            .filter(|r| matches!(r.source, ApiTokenSource::Config { .. }))
        {
            if ct_eq(&salted_digest(&r.salt, presented), &r.digest) && found.is_none() {
                found = Some(r);
            }
        }
        found.cloned()
    }

    async fn verify(&self, presented: &str, now: DateTime<Utc>) -> Result<TokenInfo, TokenError> {
        let Some(record) = self.find(presented) else {
            return Err(TokenError::Invalid);
        };
        if record.revoked_at.is_some() {
            return Err(TokenError::Revoked);
        }
        if record.expires_at.is_some_and(|t| t <= now) {
            return Err(TokenError::Expired);
        }
        self.note_use(&record.id, now).await;
        Ok(info_of(&record))
    }

    /// Record a successful authentication: always in the cache, in the
    /// repository at most once per [`LAST_USE_RESOLUTION`]. Best effort.
    async fn note_use(&self, id: &str, now: DateTime<Utc>) {
        let persist = {
            let mut cache = self.lock();
            if let Some(r) = cache.records.get_mut(id)
                && r.last_used_at.is_none_or(|t| t < now)
            {
                r.last_used_at = Some(now);
            }
            let due = cache
                .persisted_use
                .get(id)
                .is_none_or(|t| now.signed_duration_since(*t) >= LAST_USE_RESOLUTION);
            if due {
                cache.persisted_use.insert(id.to_owned(), now);
            }
            due && self.repo.is_some()
        };
        if persist
            && let Some(repo) = &self.repo
            && let Err(e) = repo.record_use(id, now).await
        {
            tracing::debug!(component = "server", error = %e, "token last-use update failed");
        }
    }

    async fn revoke(&self, id: &str, now: DateTime<Utc>) -> Result<bool, TokenError> {
        let id = record_id(id);
        let active = self
            .lock()
            .records
            .get(&id)
            .is_some_and(|r| r.revoked_at.is_none());
        if !active {
            return Ok(false);
        }
        if let Some(repo) = &self.repo {
            repo.revoke(&id, now)
                .await
                .map_err(|e| unavailable("revoke", &e))?;
        }
        let mut cache = self.lock();
        match cache.records.get_mut(&id) {
            Some(r) if r.revoked_at.is_none() => {
                r.revoked_at = Some(now);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn is_active(&self, id: &str, now: DateTime<Utc>) -> bool {
        self.lock()
            .records
            .get(&record_id(id))
            .is_some_and(|r| r.is_active(now))
    }

    fn get(&self, id: &str) -> Option<TokenInfo> {
        self.lock().records.get(&record_id(id)).map(info_of)
    }

    fn list(&self, user: Option<UserId>) -> Vec<TokenInfo> {
        let mut out: Vec<TokenInfo> = self
            .lock()
            .records
            .values()
            .filter(|r| user.is_none_or(|u| r.user_id == u))
            .map(info_of)
            .collect();
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        out
    }

    async fn import_config(
        &self,
        tokens: Vec<ConfigToken>,
        owner: UserId,
        now: DateTime<Utc>,
    ) -> Result<ConfigImport, TokenError> {
        let mut report = ConfigImport::default();
        let mut wanted = HashSet::new();
        for token in tokens {
            let value = token.secret.expose();
            if value.trim().is_empty() {
                report.rejected += 1;
                continue;
            }
            if value.chars().count() < MIN_CONFIG_TOKEN_CHARS {
                // Accepted (existing deployments keep working), but a short
                // shared secret is open to online guessing.
                tracing::warn!(
                    component = "server",
                    reference = %token.reference,
                    min_chars = MIN_CONFIG_TOKEN_CHARS,
                    "the configured token is short; use a long random value"
                );
            }
            let id = config_record_id(&token.reference);
            wanted.insert(id.clone());
            let existing = self.lock().records.get(&id).cloned();
            if let Some(r) = &existing
                && r.user_id == owner
                && ct_eq(&salted_digest(&r.salt, value), &r.digest)
            {
                report.unchanged += 1;
                continue;
            }
            let salt = random_salt();
            let record = ApiTokenRecord {
                id: id.clone(),
                user_id: owner,
                name: format!("configured ({})", token.reference),
                scopes: BTreeSet::from([scopes::ADMIN.to_owned()]),
                source: ApiTokenSource::Config {
                    reference: token.reference.clone(),
                },
                digest: salted_digest(&salt, value).to_vec(),
                salt,
                created_at: now,
                expires_at: None,
                revoked_at: None,
                last_used_at: None,
            };
            if let Some(repo) = &self.repo {
                repo.put(record.clone())
                    .await
                    .map_err(|e| unavailable("import", &e))?;
            }
            let mut cache = self.lock();
            cache.persisted_use.remove(&id);
            cache.records.insert(id, record);
            report.imported += 1;
        }
        // References no longer configured stop working.
        let stale: Vec<String> = self
            .lock()
            .records
            .values()
            .filter(|r| {
                matches!(r.source, ApiTokenSource::Config { .. })
                    && r.revoked_at.is_none()
                    && !wanted.contains(&r.id)
            })
            .map(|r| r.id.clone())
            .collect();
        for id in stale {
            if self.revoke(&id, now).await? {
                report.retired += 1;
            }
        }
        Ok(report)
    }
}

// ---- the two stores ------------------------------------------------------------

/// In-memory [`TokenStore`]: nothing survives a restart.
#[derive(Debug)]
pub struct MemoryTokenStore {
    core: Core,
}

impl Default for MemoryTokenStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryTokenStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self {
            core: Core::new(None, Vec::new()),
        }
    }
}

/// [`TokenStore`] over a durable
/// [`ApiTokenRepo`](craft_application::ports::ApiTokenRepo): tokens,
/// revocations and imports survive a restart. See the
/// [module documentation](self).
#[derive(Debug)]
pub struct DurableTokenStore {
    core: Core,
}

impl DurableTokenStore {
    /// Loads every stored record into the verification cache.
    ///
    /// # Errors
    ///
    /// [`TokenError::Unavailable`] when the records cannot be read.
    pub async fn open(repo: Arc<dyn ApiTokenRepo>) -> Result<Self, TokenError> {
        let records = repo.list().await.map_err(|e| unavailable("load", &e))?;
        Ok(Self {
            core: Core::new(Some(repo), records),
        })
    }
}

macro_rules! delegate_token_store {
    ($t:ty) => {
        #[async_trait]
        impl TokenStore for $t {
            async fn create(
                &self,
                new: NewToken,
                now: DateTime<Utc>,
            ) -> Result<CreatedToken, TokenError> {
                self.core.create(new, now).await
            }
            async fn verify(
                &self,
                presented: &str,
                now: DateTime<Utc>,
            ) -> Result<TokenInfo, TokenError> {
                self.core.verify(presented, now).await
            }
            async fn revoke(&self, id: &str, now: DateTime<Utc>) -> Result<bool, TokenError> {
                self.core.revoke(id, now).await
            }
            async fn is_active(&self, id: &str, now: DateTime<Utc>) -> bool {
                self.core.is_active(id, now)
            }
            async fn get(&self, id: &str) -> Option<TokenInfo> {
                self.core.get(id)
            }
            async fn list(&self, user: Option<UserId>) -> Vec<TokenInfo> {
                self.core.list(user)
            }
            async fn import_config(
                &self,
                tokens: Vec<ConfigToken>,
                owner: UserId,
                now: DateTime<Utc>,
            ) -> Result<ConfigImport, TokenError> {
                self.core.import_config(tokens, owner, now).await
            }
        }
    };
}

delegate_token_store!(MemoryTokenStore);
delegate_token_store!(DurableTokenStore);

#[cfg(test)]
mod tests {
    use craft_application::memory::MemoryStore;

    use super::*;

    fn new_token(expires: Option<DateTime<Utc>>) -> NewToken {
        NewToken {
            user_id: UserId::new(),
            name: "test".to_owned(),
            scopes: BTreeSet::new(),
            expires_at: expires,
        }
    }

    fn config_token(reference: &str, value: &str) -> ConfigToken {
        ConfigToken {
            reference: reference.to_owned(),
            secret: Secret::new(value.to_owned()),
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
        assert_eq!(info.source, TokenSource::Api);
        assert!(store.is_active(&info.id, now).await);
        assert!(store.revoke(&info.id, now).await.unwrap());
        assert!(
            !store.revoke(&info.id, now).await.unwrap(),
            "second revoke is a no-op"
        );
        assert_eq!(store.verify(&token, now).await, Err(TokenError::Revoked));
        assert!(!store.is_active(&info.id, now).await);
        assert_eq!(store.get(&info.id).await.unwrap().revoked_at, Some(now));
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

    #[tokio::test]
    async fn the_durable_store_keeps_only_salted_digests_and_survives_a_reopen() {
        let backend = MemoryStore::new();
        let repo: Arc<dyn ApiTokenRepo> = Arc::new(backend.clone());
        let now = Utc::now();
        let store = DurableTokenStore::open(Arc::clone(&repo)).await.unwrap();
        let a = store.create(new_token(None), now).await.unwrap();
        let b = store.create(new_token(None), now).await.unwrap();
        let token_a = a.token.expose().clone();

        // Stored: a 16-byte salt and a 32-byte digest, different per record
        // and never the secret.
        let stored = repo.get(&a.info.id).await.unwrap();
        let other = repo.get(&b.info.id).await.unwrap();
        assert_eq!(stored.salt.len(), SALT_BYTES);
        assert_eq!(stored.digest.len(), 32);
        assert_ne!(stored.salt, other.salt);
        let secret = token_a.rsplit('_').next().unwrap();
        assert_ne!(stored.digest, Sha256::digest(secret.as_bytes()).to_vec());
        assert!(!format!("{stored:?}").contains(secret));

        assert!(store.verify(&token_a, now).await.is_ok());
        assert!(store.revoke(&b.info.id, now).await.unwrap());

        // A new store over the same repository: what a restart sees.
        let reopened = DurableTokenStore::open(repo).await.unwrap();
        let info = reopened.verify(&token_a, now).await.unwrap();
        assert_eq!(info.id, a.info.id);
        assert!(info.last_used_at.is_some(), "last use was persisted");
        assert_eq!(
            reopened.verify(b.token.expose(), now).await,
            Err(TokenError::Revoked)
        );
        assert_eq!(reopened.list(None).await.len(), 2);
        assert_eq!(reopened.list(Some(a.info.user_id)).await.len(), 1);
    }

    #[tokio::test]
    async fn configuration_tokens_are_imported_rotated_and_retired() {
        let backend = MemoryStore::new();
        let repo: Arc<dyn ApiTokenRepo> = Arc::new(backend);
        let owner = UserId::new();
        let now = Utc::now();
        let store = DurableTokenStore::open(Arc::clone(&repo)).await.unwrap();

        // Any shape of value is accepted; it acts as the owner, as admin.
        let report = store
            .import_config(
                vec![config_token("server.auth.token", "test-token-one")],
                owner,
                now,
            )
            .await
            .unwrap();
        assert_eq!(report.imported, 1);
        let info = store.verify("test-token-one", now).await.unwrap();
        assert_eq!(info.user_id, owner);
        assert_eq!(info.source, TokenSource::Config);
        assert!(info.scopes.contains(scopes::ADMIN));
        assert_eq!(
            store.verify("test-token-two", now).await,
            Err(TokenError::Invalid)
        );
        let stored = repo.get(&info.id).await.unwrap();
        assert_ne!(stored.digest, Sha256::digest(b"test-token-one").to_vec());

        // A restart with the same value changes nothing, and a revocation
        // sticks until the value is rotated.
        assert!(store.revoke(&info.id, now).await.unwrap());
        let again = DurableTokenStore::open(Arc::clone(&repo)).await.unwrap();
        let report = again
            .import_config(
                vec![config_token("server.auth.token", "test-token-one")],
                owner,
                now,
            )
            .await
            .unwrap();
        assert_eq!(report.unchanged, 1);
        assert_eq!(
            again.verify("test-token-one", now).await,
            Err(TokenError::Revoked)
        );
        let report = again
            .import_config(
                vec![config_token("server.auth.token", "test-token-two")],
                owner,
                now,
            )
            .await
            .unwrap();
        assert_eq!(report.imported, 1);
        assert_eq!(
            again.verify("test-token-one", now).await,
            Err(TokenError::Invalid),
            "the old value is gone"
        );
        let rotated = again.verify("test-token-two", now).await.unwrap();
        assert_eq!(rotated.id, info.id, "the record id follows the reference");

        // Removed from the configuration: revoked at the next start; empty
        // values are refused.
        let report = again
            .import_config(vec![config_token("server.auth.token", "  ")], owner, now)
            .await
            .unwrap();
        assert_eq!(report.rejected, 1);
        assert_eq!(report.retired, 1);
        assert_eq!(
            again.verify("test-token-two", now).await,
            Err(TokenError::Revoked)
        );
    }

    #[test]
    fn ids_and_comparison_helpers() {
        assert_eq!(record_id("abc"), "tok_abc");
        assert_eq!(record_id("tok_abc"), "tok_abc");
        let a = config_record_id("server.auth.token");
        assert_eq!(a, config_record_id("server.auth.token"));
        assert_ne!(a, config_record_id("other"));
        assert_eq!(a.len(), TOKEN_ID_PREFIX.len() + 32);
        let d = salted_digest(b"salt", "x");
        assert!(ct_eq(&d, &d));
        assert!(!ct_eq(&d, &d[..31]));
        assert!(!ct_eq(&d, &salted_digest(b"salt2", "x")));
    }
}
