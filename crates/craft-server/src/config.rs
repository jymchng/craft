//! Server configuration: listeners, authentication policy and limits.
//!
//! The defaults are the safe local ones: loopback TCP only, authentication
//! required, conservative frame, queue and rate limits. A non-loopback bind is
//! refused by [`ServerConfig::validate`] unless `allow_remote` is set **and**
//! authentication is required (PRD 21.3).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use crate::error::ServerError;

/// Whether credentials are required on network transports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthPolicy {
    /// Every connection must authenticate (API token, or `local_owner` on a
    /// verified local unix-socket peer). The default.
    #[default]
    Required,
    /// Loopback and unix-socket peers may use the `local_owner` credential
    /// without a token. Refused for non-loopback binds.
    LocalOwnerOnly,
}

/// TCP listener (HTTP, WebSocket and SSE share it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpConfig {
    /// Address to bind. Port `0` picks an ephemeral port (see
    /// [`crate::ServerHandle::local_addr`]).
    pub addr: SocketAddr,
}

/// Unix domain socket listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnixConfig {
    /// Socket path. The parent directory must be owned by the daemon user and
    /// not accessible by group or others.
    pub path: PathBuf,
    /// The uid whose processes may connect. `None` = the uid owning the
    /// socket file the server created, that is the daemon's effective uid.
    pub owner_uid: Option<u32>,
}

/// Per-connection and global limits. All are bounded; none can be disabled.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    /// Maximum size of one inbound frame in bytes (also the HTTP body limit).
    pub max_frame_bytes: usize,
    /// Maximum JSON nesting depth of an inbound frame.
    pub max_json_depth: usize,
    /// Concurrent in-flight requests per connection.
    pub max_inflight_requests: usize,
    /// Sustained requests per second per connection (token bucket refill).
    pub rate_per_second: f64,
    /// Token bucket capacity (burst).
    pub rate_burst: u32,
    /// Outbound queue length in messages per connection.
    pub outbound_queue_messages: usize,
    /// Outbound queue budget in bytes per connection.
    pub outbound_queue_bytes: usize,
    /// A connection with no inbound traffic for this long is pinged.
    pub ping_interval: Duration,
    /// A pinged connection that stays silent this long is closed.
    pub idle_timeout: Duration,
    /// Timeout of one write to the peer.
    pub write_timeout: Duration,
    /// Maximum simultaneous connections (all transports).
    pub max_connections: usize,
    /// Timeout of a server-initiated request (`permission.request`, ...).
    pub server_request_timeout: Duration,
    /// Pending server-initiated requests per connection.
    pub max_pending_server_requests: usize,
    /// Subscriptions per connection.
    pub max_subscriptions_per_connection: usize,
    /// Maximum events per `event.notify` batch.
    pub max_event_batch: usize,
    /// How long events are coalesced into one batch.
    pub batch_delay: Duration,
    /// Every failed authentication is answered after at least this delay.
    pub auth_failure_delay: Duration,
    /// Maximum number of authentication-failure audit lines per minute.
    pub auth_audit_per_minute: u32,
    /// Failed `auth.authenticate` calls one persistent connection may make;
    /// the next failure closes it (policy violation). Bounds online guessing
    /// per connection, on top of the uniform failure delay.
    pub max_auth_failures_per_connection: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_bytes: 4 * 1024 * 1024,
            max_json_depth: 64,
            max_inflight_requests: 64,
            rate_per_second: 200.0,
            rate_burst: 400,
            outbound_queue_messages: 512,
            outbound_queue_bytes: 16 * 1024 * 1024,
            ping_interval: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(90),
            write_timeout: Duration::from_secs(10),
            max_connections: 1024,
            server_request_timeout: Duration::from_secs(120),
            max_pending_server_requests: 16,
            max_subscriptions_per_connection: 32,
            max_event_batch: 100,
            batch_delay: Duration::from_millis(2),
            auth_failure_delay: Duration::from_millis(250),
            auth_audit_per_minute: 30,
            max_auth_failures_per_connection: 5,
        }
    }
}

/// Complete server configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerConfig {
    /// TCP listener, if any.
    pub tcp: Option<TcpConfig>,
    /// Unix domain socket listener, if any.
    pub unix: Option<UnixConfig>,
    /// Windows named pipe name (`\\.\pipe\<name>`), if any.
    pub named_pipe: Option<String>,
    /// Explicit opt-in for a non-loopback TCP bind.
    pub allow_remote: bool,
    /// Authentication policy.
    pub auth: AuthPolicy,
    /// `Origin` values accepted on HTTP/WebSocket requests. A request that
    /// carries an `Origin` header not listed here is refused (browser
    /// cross-site request protection). Native clients send none.
    pub allowed_origins: Vec<String>,
    /// Display name of the implicit local owner user.
    pub local_owner_name: String,
    /// Limits.
    pub limits: Limits,
    /// Default deadline of [`crate::ServerHandle::shutdown`] when triggered by
    /// `system.shutdown`.
    pub shutdown_deadline: Duration,
    /// Server name reported by `system.info`.
    pub server_name: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            tcp: Some(TcpConfig {
                addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8787),
            }),
            unix: None,
            named_pipe: None,
            allow_remote: false,
            auth: AuthPolicy::Required,
            allowed_origins: Vec::new(),
            local_owner_name: "owner".to_owned(),
            limits: Limits::default(),
            shutdown_deadline: Duration::from_secs(10),
            server_name: "craft".to_owned(),
        }
    }
}

impl ServerConfig {
    /// A configuration with no listeners (add them with the builder-style
    /// setters).
    #[must_use]
    pub fn without_listeners() -> Self {
        Self {
            tcp: None,
            ..Self::default()
        }
    }

    /// Loopback TCP on an ephemeral port (tests, embedding).
    #[must_use]
    pub fn loopback_ephemeral() -> Self {
        Self::without_listeners().with_tcp(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
    }

    /// Sets the TCP listener.
    #[must_use]
    pub fn with_tcp(mut self, addr: SocketAddr) -> Self {
        self.tcp = Some(TcpConfig { addr });
        self
    }

    /// Sets the unix socket listener.
    #[must_use]
    pub fn with_unix(mut self, path: impl Into<PathBuf>) -> Self {
        self.unix = Some(UnixConfig {
            path: path.into(),
            owner_uid: None,
        });
        self
    }

    /// Sets the authentication policy.
    #[must_use]
    pub fn with_auth(mut self, auth: AuthPolicy) -> Self {
        self.auth = auth;
        self
    }

    /// Builds a configuration from the `[server]` section of the craft
    /// configuration file. `unix_default` is used when `unix_socket` is unset
    /// (typically `CraftPaths::socket_path()`).
    ///
    /// # Errors
    ///
    /// [`ServerError::Config`] when `host` is not an IP address or the result
    /// is unsafe (see [`ServerConfig::validate`]).
    pub fn from_craft_config(
        cfg: &craft_config::ServerConfig,
        unix_default: Option<PathBuf>,
    ) -> Result<Self, ServerError> {
        let ip: IpAddr = cfg.host.parse().map_err(|_| {
            ServerError::Config(format!("`server.host` is not an IP address: {}", cfg.host))
        })?;
        let mut out = Self::without_listeners().with_tcp(SocketAddr::new(ip, cfg.port));
        out.allow_remote = cfg.allow_remote;
        out.auth = match cfg.auth.mode {
            craft_config::AuthMode::None => AuthPolicy::LocalOwnerOnly,
            craft_config::AuthMode::Token => AuthPolicy::Required,
        };
        if let Some(path) = cfg.unix_socket.clone().or(unix_default) {
            out = out.with_unix(path);
        }
        out.validate()?;
        Ok(out)
    }

    /// Checks that the configuration is safe to serve.
    ///
    /// # Errors
    ///
    /// [`ServerError::Config`] when no listener is configured, when a
    /// non-loopback address is bound without `allow_remote`, or when a
    /// non-loopback address is bound without authentication required, or
    /// when a limit is zero.
    pub fn validate(&self) -> Result<(), ServerError> {
        if self.tcp.is_none() && self.unix.is_none() && self.named_pipe.is_none() {
            return Err(ServerError::Config("no listener configured".to_owned()));
        }
        if let Some(tcp) = &self.tcp
            && !tcp.addr.ip().is_loopback()
        {
            if !self.allow_remote {
                return Err(ServerError::Config(format!(
                    "refusing to bind non-loopback address {}: set `allow_remote` explicitly",
                    tcp.addr
                )));
            }
            if self.auth != AuthPolicy::Required {
                return Err(ServerError::Config(format!(
                    "refusing to bind non-loopback address {} without authentication",
                    tcp.addr
                )));
            }
        }
        let l = &self.limits;
        let zero = [
            ("max_frame_bytes", l.max_frame_bytes),
            ("max_json_depth", l.max_json_depth),
            ("max_inflight_requests", l.max_inflight_requests),
            ("outbound_queue_messages", l.outbound_queue_messages),
            ("outbound_queue_bytes", l.outbound_queue_bytes),
            ("max_connections", l.max_connections),
            ("max_event_batch", l.max_event_batch),
        ];
        if let Some((name, _)) = zero.iter().find(|(_, v)| *v == 0) {
            return Err(ServerError::Config(format!(
                "limit `{name}` must be positive"
            )));
        }
        // `!(x > 0)` also refuses NaN, which would silently disable the
        // token bucket.
        if !(l.rate_per_second.is_finite() && l.rate_per_second > 0.0) || l.rate_burst == 0 {
            return Err(ServerError::Config(
                "rate limit must have a positive, finite rate and a positive burst".to_owned(),
            ));
        }
        if l.max_auth_failures_per_connection == 0 {
            return Err(ServerError::Config(
                "limit `max_auth_failures_per_connection` must be positive".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_loopback_and_valid() {
        assert!(ServerConfig::default().validate().is_ok());
    }

    #[test]
    fn rate_limits_must_be_positive_and_finite() {
        for rate in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut c = ServerConfig::default();
            c.limits.rate_per_second = rate;
            assert!(c.validate().is_err(), "rate {rate} must be refused");
        }
        let mut c = ServerConfig::default();
        c.limits.max_auth_failures_per_connection = 0;
        assert!(c.validate().is_err());
    }

    #[test]
    fn non_loopback_requires_opt_in_and_auth() {
        let addr: SocketAddr = "0.0.0.0:9000".parse().unwrap();
        let cfg = ServerConfig::without_listeners().with_tcp(addr);
        assert!(cfg.validate().is_err(), "no allow_remote");
        let mut cfg = cfg;
        cfg.allow_remote = true;
        assert!(cfg.validate().is_ok(), "auth required by default");
        cfg.auth = AuthPolicy::LocalOwnerOnly;
        assert!(cfg.validate().is_err(), "remote without auth");
    }

    #[test]
    fn from_craft_config_maps_modes() {
        let mut c = craft_config::ServerConfig::default();
        let s = ServerConfig::from_craft_config(&c, None).unwrap();
        assert_eq!(s.auth, AuthPolicy::LocalOwnerOnly);
        c.host = "10.0.0.5".to_owned();
        assert!(ServerConfig::from_craft_config(&c, None).is_err());
        c.allow_remote = true;
        c.auth.mode = craft_config::AuthMode::Token;
        assert!(ServerConfig::from_craft_config(&c, None).is_ok());
        c.host = "nope".to_owned();
        assert!(ServerConfig::from_craft_config(&c, None).is_err());
    }
}
