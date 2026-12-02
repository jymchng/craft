//! Authentication and principal resolution.
//!
//! * **Local owner** — a unix-socket peer whose uid (from `SO_PEERCRED`,
//!   `UnixStream::peer_cred`) equals the daemon owner's uid may present the
//!   `local_owner` credential. With [`crate::AuthPolicy::LocalOwnerOnly`]
//!   loopback TCP peers may too (the default developer setup).
//! * **API tokens** — bearer secrets minted by `auth.token.create`, or
//!   declared in the configuration and imported at startup (see [`token`]);
//!   stored as salted digests, durable with [`DurableTokenStore`]; required
//!   for every non-local peer. Presented as
//!   `Authorization: Bearer <token>` on HTTP/WebSocket/SSE requests
//!   (authenticating the connection up front) or as an `api_token`
//!   credential of `auth.authenticate`.
//! * **Session credentials** (`Credentials::Session`) are an extension point:
//!   a verifier that exchanges a short-lived session credential for a
//!   principal can be plugged in here later. They are rejected today.
//! * **OAuth / OIDC** will be added as new credential types; the
//!   [`AuthContext`] they would produce is the same.
//!
//! Tokens are never logged; failures are audited through [`AuthAudit`]
//! (rate limited, no credential material) and answered after a uniform delay.

pub mod audit;
pub mod context;
pub mod token;

pub use audit::AuthAudit;
pub use context::{AuthContext, AuthMethod, scopes};
pub use token::{
    ConfigImport, ConfigToken, CreatedToken, DurableTokenStore, MemoryTokenStore, NewToken,
    TokenError, TokenInfo, TokenSource, TokenStore,
};
