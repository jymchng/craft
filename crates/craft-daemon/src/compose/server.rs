//! Server configuration: listeners and limits from `[server]`, with the
//! command-line overrides applied, and the configuration-declared API tokens.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_config::{AuthMode, CraftConfig, CraftPaths};
use craft_observability::Redactor;
use craft_provider::{ChainResolver, CredentialResolver, CredentialSpec};
use craft_server::{ConfigToken, ServerConfig};

use crate::error::DaemonError;

/// Which TCP listener the daemon opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Listen {
    /// `[server] host` / `port` from the configuration.
    #[default]
    FromConfig,
    /// No TCP listener: unix socket only.
    Disabled,
    /// An explicit address (`--listen host:port`; port `0` picks a free one).
    Addr(SocketAddr),
}

/// The socket the daemon listens on: the override, else `[server]
/// unix_socket`, else `CraftPaths::socket_path()`.
#[must_use]
pub fn socket_path(config: &CraftConfig, paths: &CraftPaths, socket: Option<&PathBuf>) -> PathBuf {
    socket
        .cloned()
        .unwrap_or_else(|| config.resolved_unix_socket(paths))
}

/// Build the server configuration.
///
/// # Errors
///
/// [`DaemonError::Config`] when the listeners are unsafe (a non-loopback bind
/// without `allow_remote` and token authentication) or `host` is not an IP.
pub fn config(
    config: &CraftConfig,
    socket: PathBuf,
    listen: Listen,
) -> Result<ServerConfig, DaemonError> {
    let invalid = |e: craft_server::ServerError| DaemonError::Config(e.to_string());
    let mut server = ServerConfig::from_craft_config(&config.server, Some(socket.clone()))
        .map_err(invalid)?
        .with_unix(socket);
    match listen {
        Listen::FromConfig => {}
        Listen::Disabled => server.tcp = None,
        Listen::Addr(addr) => server = server.with_tcp(addr),
    }
    // How long `system.shutdown` and the daemon wait for in-flight requests.
    server.shutdown_deadline = Duration::from_secs(config.shutdown.connection_drain_seconds);
    server.validate().map_err(invalid)?;
    Ok(server)
}

/// The configuration path of the server's bearer token reference.
pub const AUTH_TOKEN_REFERENCE: &str = "server.auth.token";

/// Resolve the token references declared in `[server.auth]` (`env` or
/// `file`; the file must be private, `chmod 600`). The values are registered
/// with `redactor` and are only ever handed to the token store, which keeps a
/// salted digest; they are never logged.
///
/// # Errors
///
/// [`DaemonError::Config`] when `mode = "token"` and the reference cannot be
/// resolved (missing variable, unreadable or public file, keyring). With
/// `mode = "none"` an unresolvable reference is only warned about: no token
/// is imported (a previously imported one is revoked by the import).
pub async fn config_tokens(
    config: &CraftConfig,
    redactor: &Arc<Redactor>,
) -> Result<Vec<ConfigToken>, DaemonError> {
    let Some(reference) = &config.server.auth.token else {
        return Ok(Vec::new());
    };
    let resolver = ChainResolver::standard(Some(Arc::clone(redactor)));
    match resolver.resolve(&CredentialSpec::from(reference)).await {
        Ok(secret) => Ok(vec![ConfigToken {
            reference: AUTH_TOKEN_REFERENCE.to_owned(),
            secret,
        }]),
        Err(e) if config.server.auth.mode == AuthMode::Token => Err(DaemonError::Config(format!(
            "{AUTH_TOKEN_REFERENCE}: cannot resolve the token reference: {e}"
        ))),
        Err(e) => {
            tracing::warn!(
                component = "daemon",
                reference = AUTH_TOKEN_REFERENCE,
                error = %e,
                "configured token reference cannot be resolved; it is not imported"
            );
            Ok(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listeners_follow_the_overrides() {
        let cfg = CraftConfig::default();
        let paths = CraftPaths::rooted("/tmp/craft-test-root");
        let socket = socket_path(&cfg, &paths, None);
        assert_eq!(socket, paths.socket_path());

        let from_config = config(&cfg, socket.clone(), Listen::FromConfig).unwrap();
        assert_eq!(from_config.tcp.unwrap().addr.port(), cfg.server.port);
        assert_eq!(from_config.unix.as_ref().unwrap().path, socket);

        let disabled = config(&cfg, socket.clone(), Listen::Disabled).unwrap();
        assert!(disabled.tcp.is_none());

        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let explicit = config(&cfg, socket.clone(), Listen::Addr(addr)).unwrap();
        assert_eq!(explicit.tcp.unwrap().addr, addr);

        let custom = PathBuf::from("/tmp/elsewhere/craft.sock");
        assert_eq!(socket_path(&cfg, &paths, Some(&custom)), custom);
    }

    #[tokio::test]
    async fn token_references_resolve_from_private_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let redactor = Arc::new(Redactor::new().unwrap());
        let mut cfg = CraftConfig::default();
        assert!(config_tokens(&cfg, &redactor).await.unwrap().is_empty());

        let path = dir.path().join("token");
        std::fs::write(&path, "test-token-from-file\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        cfg.server.auth.mode = AuthMode::Token;
        cfg.server.auth.token = Some(craft_config::CredentialRef::File(path.clone()));
        let tokens = config_tokens(&cfg, &redactor).await.unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].reference, AUTH_TOKEN_REFERENCE);
        assert_eq!(tokens[0].secret.expose(), "test-token-from-file");
        assert!(!format!("{tokens:?}").contains("test-token-from-file"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(matches!(
                config_tokens(&cfg, &redactor).await,
                Err(DaemonError::Config(_))
            ));
            // Without token mode an unusable reference is skipped, not fatal.
            cfg.server.auth.mode = AuthMode::None;
            assert!(config_tokens(&cfg, &redactor).await.unwrap().is_empty());
        }
    }

    #[test]
    fn a_remote_bind_without_authentication_is_refused() {
        let cfg = CraftConfig::default();
        let addr: SocketAddr = "0.0.0.0:0".parse().unwrap();
        let err = config(&cfg, PathBuf::from("/tmp/x/craft.sock"), Listen::Addr(addr));
        assert!(matches!(err, Err(DaemonError::Config(_))));
    }
}
