//! Resolving where the daemon is and how to authenticate, then connecting.
//!
//! Endpoint precedence: `--socket` / `--url`, then `CRAFT_SOCKET`, then
//! `CRAFT_URL`, then `server.unix_socket` of the configuration, then the
//! default socket in the runtime directory.
//!
//! Token precedence: `--token-file`, then `CRAFT_TOKEN`, then the credential
//! reference `server.auth.token` (when `server.auth.mode = "token"`). A token
//! is never accepted as a command-line argument (it would leak through the
//! process list and shell history). Without a token the unix socket uses
//! local-owner authentication; the socket's owner and permissions are
//! validated first (see [`crate::ownership`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_client::{Auth, Client, ClientError, ConnectOptions, Endpoint, ReconnectPolicy, Secret};
use craft_config::{AuthMode, CraftConfig, CredentialRef};
use craft_protocol::capabilities::{CapabilitySet, names};
use craft_protocol::dto::{ClientInfo, ClientType};

use crate::context::Ctx;
use crate::error::{CliError, DAEMON_START_HINT, ExitCode};
use crate::ownership;

/// Environment variable holding the API token.
pub const TOKEN_ENV: &str = "CRAFT_TOKEN";
/// Environment variable naming the daemon unix socket.
pub const SOCKET_ENV: &str = "CRAFT_SOCKET";
/// Environment variable naming the daemon URL.
pub const URL_ENV: &str = "CRAFT_URL";

/// Where to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A unix domain socket.
    Unix(PathBuf),
    /// A `ws://`, `wss://`, `http://` or `https://` URL.
    Url(String),
}

/// Which setting selected the endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointSource {
    /// `--socket` or `--url`.
    Flag,
    /// `CRAFT_SOCKET` or `CRAFT_URL`.
    Env,
    /// `server.unix_socket`.
    Config,
    /// The runtime directory.
    Default,
}

/// The endpoint in effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEndpoint {
    /// Where to connect.
    pub target: Target,
    /// Which setting selected it.
    pub source: EndpointSource,
}

impl ResolvedEndpoint {
    /// Text for messages. URLs are shown without userinfo or query.
    #[must_use]
    pub fn describe(&self) -> String {
        match &self.target {
            Target::Unix(path) => path.display().to_string(),
            Target::Url(url) => redact_url(url),
        }
    }

    /// The socket path when the target is a unix socket.
    #[must_use]
    pub fn socket(&self) -> Option<&Path> {
        match &self.target {
            Target::Unix(path) => Some(path),
            Target::Url(_) => None,
        }
    }
}

/// Strips userinfo, query and fragment from a URL for display.
#[must_use]
pub fn redact_url(url: &str) -> String {
    let no_fragment = url.split('#').next().unwrap_or(url);
    let no_query = no_fragment.split('?').next().unwrap_or(no_fragment);
    match no_query.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = match rest.find('/') {
                Some(i) => rest.split_at(i),
                None => (rest, ""),
            };
            let host = authority.rsplit('@').next().unwrap_or(authority);
            format!("{scheme}://{host}{path}")
        }
        None => no_query.to_owned(),
    }
}

fn target_from_url(url: &str) -> Target {
    match url.strip_prefix("unix://") {
        Some(path) => Target::Unix(PathBuf::from(path)),
        None if url.starts_with('/') => Target::Unix(PathBuf::from(url)),
        None => Target::Url(url.to_owned()),
    }
}

/// Applies the endpoint precedence.
#[must_use]
pub fn resolve_endpoint(ctx: &Ctx, config: &CraftConfig) -> ResolvedEndpoint {
    if let Some(path) = &ctx.global.socket {
        return ResolvedEndpoint {
            target: Target::Unix(path.clone()),
            source: EndpointSource::Flag,
        };
    }
    if let Some(url) = &ctx.global.url {
        return ResolvedEndpoint {
            target: target_from_url(url),
            source: EndpointSource::Flag,
        };
    }
    if let Some(path) = ctx.env_var(SOCKET_ENV) {
        return ResolvedEndpoint {
            target: Target::Unix(PathBuf::from(path)),
            source: EndpointSource::Env,
        };
    }
    if let Some(url) = ctx.env_var(URL_ENV) {
        return ResolvedEndpoint {
            target: target_from_url(&url),
            source: EndpointSource::Env,
        };
    }
    let source = if config.server.unix_socket.is_some() {
        EndpointSource::Config
    } else {
        EndpointSource::Default
    };
    ResolvedEndpoint {
        target: Target::Unix(config.resolved_unix_socket(&ctx.paths)),
        source,
    }
}

/// Reads a token file: the content without surrounding whitespace. The file
/// must be private to the current user; its content is never echoed.
pub fn read_token_file(path: &Path) -> Result<Secret, CliError> {
    ownership::check_private_file(path).map_err(|why| {
        CliError::new(ExitCode::Auth, format!("refusing to use token file: {why}"))
            .with_hint(format!("chmod 600 {}", path.display()))
    })?;
    let text = std::fs::read_to_string(path).map_err(|e| {
        CliError::new(
            ExitCode::Auth,
            format!("cannot read token file {}: {e}", path.display()),
        )
    })?;
    let token = text.trim();
    if token.is_empty() {
        return Err(CliError::new(
            ExitCode::Auth,
            format!("token file {} is empty", path.display()),
        ));
    }
    Ok(Secret::new(token))
}

/// Applies the token precedence. `Ok(None)` means "no token configured".
pub fn resolve_token(ctx: &Ctx, config: &CraftConfig) -> Result<Option<Secret>, CliError> {
    if let Some(path) = &ctx.global.token_file {
        return read_token_file(path).map(Some);
    }
    if let Some(token) = ctx.env_var(TOKEN_ENV) {
        return Ok(Some(Secret::new(token)));
    }
    if config.server.auth.mode != AuthMode::Token {
        return Ok(None);
    }
    match &config.server.auth.token {
        None => Ok(None),
        Some(CredentialRef::Env(name)) => Ok(ctx.env_var(name).map(Secret::new)),
        Some(CredentialRef::File(path)) => read_token_file(path).map(Some),
        Some(CredentialRef::Keyring(_)) => Err(CliError::unsupported(
            "server.auth.token refers to the OS keyring, which this client cannot read",
        )
        .with_hint("pass the token with --token-file or the CRAFT_TOKEN environment variable")),
    }
}

/// The capabilities this client declares. Interactive ones
/// (`interactive_approval`, `message.input`) are deliberately absent: the CLI
/// decides approvals with explicit `craft permission` commands, never through
/// a server-initiated prompt.
#[must_use]
pub fn client_capabilities() -> CapabilitySet {
    CapabilitySet::try_from_names([
        names::SESSION_ATTACH,
        names::SESSION_SUBSCRIBE,
        names::SESSION_CREATE,
        names::PERMISSION_APPROVE,
        names::STREAMING,
        names::RUNTIME_INSPECT,
        names::TRANSCRIPT_READ,
        names::DEBUG_INSPECT,
        names::REPLAY_CREATE,
        names::REPLAY_RUN,
        names::ARTIFACT_READ,
        names::DIAGNOSTICS_EXPORT,
        names::TRACE_READ,
    ])
    .unwrap_or_default()
}

/// The identity announced in `client.hello`.
#[must_use]
pub fn client_info() -> ClientInfo {
    ClientInfo {
        client_type: ClientType::Cli,
        name: Some("craft".to_owned()),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

/// The identity the TUI announces: a `tui` client named `craft-tui`.
#[must_use]
pub fn tui_client_info() -> ClientInfo {
    ClientInfo {
        client_type: ClientType::Tui,
        name: Some("craft-tui".to_owned()),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

/// Who is connecting: the identity and the capabilities it declares.
#[derive(Debug, Clone)]
pub struct ClientProfile {
    /// Sent in `client.hello`.
    pub info: ClientInfo,
    /// Declared capabilities.
    pub capabilities: CapabilitySet,
}

impl ClientProfile {
    /// The command-line client ([`client_info`], [`client_capabilities`]).
    #[must_use]
    pub fn cli() -> Self {
        Self {
            info: client_info(),
            capabilities: client_capabilities(),
        }
    }

    /// The terminal UI: a `tui` client with the capabilities the TUI
    /// recommends (`craft_tui::recommended_capabilities`), so the server
    /// sends it what its screens render (rich diffs, terminal output,
    /// notifications) and nothing it does not.
    #[must_use]
    pub fn tui() -> Self {
        Self {
            info: tui_client_info(),
            capabilities: craft_tui::recommended_capabilities(),
        }
    }
}

/// How long-lived the connection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    /// A command that issues a few requests and exits: no reconnection, so an
    /// unreachable daemon fails immediately.
    OneShot,
    /// A streaming command (`attach --follow`): the SDK reconnects and resumes
    /// subscriptions, giving up after a bounded number of attempts.
    Streaming,
}

fn base_options(
    endpoint: Endpoint,
    timeout: Duration,
    kind: ConnectionKind,
    profile: ClientProfile,
) -> ConnectOptions {
    let reconnect = match kind {
        ConnectionKind::OneShot => ReconnectPolicy::disabled(),
        ConnectionKind::Streaming => ReconnectPolicy {
            max_attempts: Some(8),
            ..ReconnectPolicy::default()
        },
    };
    ConnectOptions::new(endpoint)
        .with_client_info(profile.info)
        .with_capabilities(profile.capabilities)
        .with_request_timeout(timeout)
        .with_connect_timeout(timeout.min(Duration::from_secs(10)))
        .with_reconnect(reconnect)
}

fn validate_socket(path: &Path) -> Result<(), CliError> {
    if std::fs::symlink_metadata(path).is_err() {
        return Err(CliError::connection(format!(
            "the daemon is not running (no socket at {})",
            path.display()
        )));
    }
    ownership::check_socket(path).map_err(|why| {
        CliError::new(
            ExitCode::Auth,
            format!("refusing to connect to an untrusted socket: {why}"),
        )
        .with_hint(
            "the socket must belong to you and be private; check `craft doctor`, or point \
             --socket at the right daemon",
        )
    })
}

/// Connects to the daemon selected by the flags, environment and
/// configuration, authenticates, and returns the client plus the endpoint.
pub async fn connect_as(
    ctx: &mut Ctx,
    kind: ConnectionKind,
) -> Result<(Client, ResolvedEndpoint), CliError> {
    connect_with(ctx, kind, ClientProfile::cli()).await
}

/// Like [`connect_as`], announcing `profile` instead of the CLI's identity.
pub async fn connect_with(
    ctx: &mut Ctx,
    kind: ConnectionKind,
    profile: ClientProfile,
) -> Result<(Client, ResolvedEndpoint), CliError> {
    let config = ctx.config_or_default();
    let resolved = resolve_endpoint(ctx, &config);
    let token = resolve_token(ctx, &config)?;
    let endpoint = match &resolved.target {
        Target::Unix(path) => {
            validate_socket(path)?;
            Endpoint::Unix(path.clone())
        }
        Target::Url(url) => Endpoint::parse(url).map_err(|e| {
            CliError::usage(format!("invalid daemon URL `{}`: {e}", redact_url(url)))
        })?,
    };
    let auth = match (token, &resolved.target) {
        (Some(token), _) => Auth::Token(token),
        (None, Target::Unix(_)) => Auth::LocalOwnerSocket,
        (None, Target::Url(_)) => Auth::None,
    };
    let options = base_options(endpoint, ctx.request_timeout(), kind, profile).with_auth(auth);
    tracing::debug!(endpoint = %resolved.describe(), "connecting to the daemon");
    let runtime_dir_problem = match ctx.paths.runtime_dir_outcome() {
        Some(Err(error)) if matches!(resolved.target, Target::Unix(_)) => Some(error.to_string()),
        _ => None,
    };
    let client = Client::connect(options).await.map_err(|e| {
        let mut error = CliError::from(e);
        if error.code == ExitCode::Connection {
            error.message = format!("{} ({})", error.message, resolved.describe());
            // No usable runtime directory: no daemon can be started either
            // until it is fixed, so that is the advice.
            error.hint = Some(runtime_dir_problem.map_or_else(
                || DAEMON_START_HINT.to_owned(),
                |problem| format!("{problem}; then {DAEMON_START_HINT}"),
            ));
        }
        error
    })?;
    Ok((client, resolved))
}

/// Connects for a one-shot command.
pub async fn connect(ctx: &mut Ctx) -> Result<Client, CliError> {
    connect_as(ctx, ConnectionKind::OneShot)
        .await
        .map(|(client, _)| client)
}

/// Connects to a unix socket without authenticating, for health probes
/// (`system.health` and `system.version` are public methods). The caller has
/// already validated the socket.
pub async fn probe(socket: &Path, timeout: Duration) -> Result<Client, ClientError> {
    let options = base_options(
        Endpoint::Unix(socket.to_path_buf()),
        timeout,
        ConnectionKind::OneShot,
        ClientProfile::cli(),
    )
    .with_auth(Auth::None);
    Client::connect(options).await
}

/// Connects to a unix socket as the local owner, for daemon management
/// (`system.shutdown`, `system.info`, counting sessions).
pub async fn connect_local_owner(socket: &Path, timeout: Duration) -> Result<Client, ClientError> {
    let options = base_options(
        Endpoint::Unix(socket.to_path_buf()),
        timeout,
        ConnectionKind::OneShot,
        ClientProfile::cli(),
    )
    .with_auth(Auth::LocalOwnerSocket);
    Client::connect(options).await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_config::CraftPaths;

    use super::*;
    use crate::cli::GlobalArgs;
    use crate::output::Output;

    fn ctx(global: GlobalArgs, env: &'static [(&'static str, &'static str)]) -> Ctx {
        let (out, _, _) = Output::buffered(false, true);
        Ctx::new(global, CraftPaths::rooted("/craft-root"), out).with_env(Arc::new(move |name| {
            env.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }))
    }

    #[test]
    fn endpoint_precedence() {
        let config = CraftConfig::default();
        let default = resolve_endpoint(&ctx(GlobalArgs::default(), &[]), &config);
        assert_eq!(default.source, EndpointSource::Default);
        assert_eq!(
            default.target,
            Target::Unix(PathBuf::from("/craft-root/run/craft.sock"))
        );

        let mut configured = CraftConfig::default();
        configured.server.unix_socket = Some(PathBuf::from("/cfg/craft.sock"));
        let from_config = resolve_endpoint(&ctx(GlobalArgs::default(), &[]), &configured);
        assert_eq!(from_config.source, EndpointSource::Config);

        let env = &[
            ("CRAFT_SOCKET", "/env/craft.sock"),
            ("CRAFT_URL", "ws://h:1/rpc"),
        ];
        let from_env = resolve_endpoint(&ctx(GlobalArgs::default(), env), &configured);
        assert_eq!(
            from_env.target,
            Target::Unix(PathBuf::from("/env/craft.sock"))
        );
        assert_eq!(from_env.source, EndpointSource::Env);

        let flag = GlobalArgs {
            url: Some("ws://flag:2/rpc".into()),
            ..GlobalArgs::default()
        };
        let from_flag = resolve_endpoint(&ctx(flag, env), &configured);
        assert_eq!(from_flag.target, Target::Url("ws://flag:2/rpc".into()));
        assert_eq!(from_flag.source, EndpointSource::Flag);

        let unix_url = GlobalArgs {
            url: Some("unix:///tmp/x.sock".into()),
            ..GlobalArgs::default()
        };
        assert_eq!(
            resolve_endpoint(&ctx(unix_url, &[]), &config).target,
            Target::Unix(PathBuf::from("/tmp/x.sock"))
        );
    }

    #[test]
    fn urls_are_shown_without_credentials() {
        assert_eq!(
            redact_url("wss://user:pass@host:9/rpc?token=abc#frag"),
            "wss://host:9/rpc"
        );
        assert_eq!(redact_url("ws://host"), "ws://host");
    }

    #[test]
    fn token_precedence_and_sources() {
        let config = CraftConfig::default();
        assert!(
            resolve_token(&ctx(GlobalArgs::default(), &[]), &config)
                .unwrap()
                .is_none()
        );

        let env = &[("CRAFT_TOKEN", "env-token"), ("MY_TOKEN", "ref-token")];
        let token = resolve_token(&ctx(GlobalArgs::default(), env), &config).unwrap();
        assert_eq!(
            token.map(|t| t.expose().to_owned()),
            Some("env-token".to_owned())
        );

        let mut with_ref = CraftConfig::default();
        with_ref.server.auth.mode = AuthMode::Token;
        with_ref.server.auth.token = Some(CredentialRef::Env("MY_TOKEN".into()));
        let only_ref = &[("MY_TOKEN", "ref-token")];
        let token = resolve_token(&ctx(GlobalArgs::default(), only_ref), &with_ref).unwrap();
        assert_eq!(
            token.map(|t| t.expose().to_owned()),
            Some("ref-token".to_owned())
        );

        with_ref.server.auth.token = Some(CredentialRef::Keyring("craft/token".into()));
        let err = resolve_token(&ctx(GlobalArgs::default(), &[]), &with_ref).unwrap_err();
        assert_eq!(err.code, ExitCode::Unsupported);
    }

    #[cfg(unix)]
    #[test]
    fn token_file_must_be_private_and_is_trimmed() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("token");
        std::fs::write(&file, "  file-token\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = read_token_file(&file).unwrap_err();
        assert_eq!(err.code, ExitCode::Auth);
        assert!(!err.message.contains("file-token"));
        assert!(err.hint.unwrap().contains("chmod 600"));

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_token_file(&file).unwrap().expose(), "file-token");

        let flag = GlobalArgs {
            token_file: Some(file),
            ..GlobalArgs::default()
        };
        let env = &[("CRAFT_TOKEN", "env-token")];
        let token = resolve_token(&ctx(flag, env), &CraftConfig::default()).unwrap();
        assert_eq!(
            token.unwrap().expose(),
            "file-token",
            "--token-file beats the environment"
        );
    }

    #[test]
    fn the_tui_announces_itself_with_its_own_capabilities() {
        let tui = ClientProfile::tui();
        assert_eq!(tui.info.client_type, ClientType::Tui);
        assert_eq!(tui.capabilities, craft_tui::recommended_capabilities());
        assert!(tui.capabilities.contains(names::STREAMING));
        assert_eq!(ClientProfile::cli().info.client_type, ClientType::Cli);
    }

    #[test]
    fn interactive_capabilities_are_not_declared() {
        let caps = client_capabilities();
        assert!(caps.contains(names::SESSION_SUBSCRIBE));
        assert!(!caps.contains(names::INTERACTIVE_APPROVAL));
        assert!(!caps.contains(names::MESSAGE_INPUT));
    }
}
