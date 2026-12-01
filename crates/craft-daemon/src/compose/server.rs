//! Server configuration: listeners and limits from `[server]`, with the
//! command-line overrides applied.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use craft_config::{CraftConfig, CraftPaths};
use craft_server::ServerConfig;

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

    #[test]
    fn a_remote_bind_without_authentication_is_refused() {
        let cfg = CraftConfig::default();
        let addr: SocketAddr = "0.0.0.0:0".parse().unwrap();
        let err = config(&cfg, PathBuf::from("/tmp/x/craft.sock"), Listen::Addr(addr));
        assert!(matches!(err, Err(DaemonError::Config(_))));
    }
}
