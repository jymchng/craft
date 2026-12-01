//! Server specifications: the validated, compiled form of
//! `[[mcp.servers]]`, and credential resolution.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use craft_config::{CredentialRef, McpConnect, McpServerConfig, McpTransport};
use craft_observability::{Redactor, Secret};
use globset::{Glob, GlobSet, GlobSetBuilder};
use url::Url;

use crate::error::McpError;
use crate::protocol::ToolAnnotations;
use crate::transport::{HttpSpec, NamedValue, StdioSpec, TransportSpec};

/// Resolves credential references (environment variables, files, keyring
/// entries) to secrets when a server is connected. The composition root
/// provides the implementation; craft-mcp never reads credentials itself.
#[async_trait]
pub trait CredentialSource: Send + Sync + fmt::Debug {
    /// Resolve `reference`. The error message must not contain the secret.
    async fn resolve(&self, reference: &CredentialRef) -> Result<Secret<String>, String>;
}

/// A [`CredentialSource`] that resolves nothing (for configurations without
/// credential references).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCredentials;

#[async_trait]
impl CredentialSource for NoCredentials {
    async fn resolve(&self, _reference: &CredentialRef) -> Result<Secret<String>, String> {
        Err("no credential source is configured".to_owned())
    }
}

/// A compiled server configuration.
#[derive(Clone)]
pub struct ServerSpec {
    /// The configuration it was built from.
    pub config: McpServerConfig,
    url: Option<Url>,
    allow: Option<GlobSet>,
    deny: GlobSet,
    read_only: GlobSet,
}

impl fmt::Debug for ServerSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSpec")
            .field("name", &self.config.name)
            .field("transport", &self.config.transport)
            .field("enabled", &self.config.enabled)
            .finish_non_exhaustive()
    }
}

fn globs(name: &str, field: &str, patterns: &[String]) -> Result<GlobSet, McpError> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        let g = Glob::new(p).map_err(|e| {
            McpError::Config(format!(
                "mcp server `{name}`: {field}: invalid pattern `{p}`: {e}"
            ))
        })?;
        b.add(g);
    }
    b.build()
        .map_err(|e| McpError::Config(format!("mcp server `{name}`: {field}: {e}")))
}

/// Longest configurable timeout (one day): keeps every derived deadline far
/// from `Duration` overflow.
const MAX_TIMEOUT_SECS: u64 = 24 * 60 * 60;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n.clamp(1, MAX_TIMEOUT_SECS))
}

impl ServerSpec {
    /// Compile a configured server.
    ///
    /// # Errors
    ///
    /// [`McpError::Config`] for an invalid name, URL, missing command or glob.
    pub fn from_config(config: &McpServerConfig) -> Result<Self, McpError> {
        let name = &config.name;
        let name_ok = !name.is_empty()
            && name.len() <= 32
            && !name.contains("__")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !name_ok {
            return Err(McpError::Config(format!("invalid server name `{name}`")));
        }
        let url = match config.transport {
            McpTransport::Stdio => {
                if config
                    .command
                    .as_deref()
                    .is_none_or(|c| c.trim().is_empty())
                {
                    return Err(McpError::Config(format!(
                        "mcp server `{name}`: the stdio transport requires a command"
                    )));
                }
                None
            }
            McpTransport::Http => {
                let raw = config.url.as_deref().unwrap_or_default();
                let url = Url::parse(raw).map_err(|e| {
                    McpError::Config(format!("mcp server `{name}`: invalid url: {e}"))
                })?;
                if !matches!(url.scheme(), "http" | "https") {
                    return Err(McpError::Config(format!(
                        "mcp server `{name}`: the url must be http or https"
                    )));
                }
                if !url.username().is_empty() || url.password().is_some() {
                    return Err(McpError::Config(format!(
                        "mcp server `{name}`: credentials in the url are not allowed; use bearer_token or header_refs"
                    )));
                }
                Some(url)
            }
        };
        Ok(Self {
            allow: if config.allow_tools.is_empty() {
                None
            } else {
                Some(globs(name, "allow_tools", &config.allow_tools)?)
            },
            deny: globs(name, "deny_tools", &config.deny_tools)?,
            read_only: globs(name, "read_only_tools", &config.read_only_tools)?,
            url,
            config: config.clone(),
        })
    }

    /// Server name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.config.name
    }

    /// Whether the server is connected at daemon start.
    #[must_use]
    pub fn eager(&self) -> bool {
        self.config.enabled && self.config.connect == McpConnect::Eager
    }

    /// Startup timeout.
    #[must_use]
    pub fn startup_timeout(&self) -> Duration {
        secs(self.config.startup_timeout_seconds)
    }

    /// Request timeout.
    #[must_use]
    pub fn request_timeout(&self) -> Duration {
        secs(self.config.request_timeout_seconds)
    }

    /// Tool call timeout.
    #[must_use]
    pub fn tool_timeout(&self) -> Duration {
        secs(self.config.tool_timeout_seconds)
    }

    /// Whether the tool (by its MCP name) is offered.
    #[must_use]
    pub fn offers(&self, tool: &str) -> bool {
        !self.deny.is_match(tool) && self.allow.as_ref().is_none_or(|a| a.is_match(tool))
    }

    /// Whether the tool is treated as read-only: listed by the user, or
    /// annotated `readOnlyHint` by a server the user trusts.
    #[must_use]
    pub fn read_only(&self, tool: &str, annotations: Option<&ToolAnnotations>) -> bool {
        self.read_only.is_match(tool)
            || (self.config.trust
                && annotations.is_some_and(|a| {
                    a.read_only_hint == Some(true) && a.destructive_hint != Some(true)
                }))
    }

    async fn secret(
        &self,
        credentials: &dyn CredentialSource,
        redactor: &Redactor,
        reference: &CredentialRef,
    ) -> Result<Secret<String>, McpError> {
        let secret =
            credentials
                .resolve(reference)
                .await
                .map_err(|reason| McpError::Credential {
                    server: self.config.name.clone(),
                    reason: crate::sanitize::one_line(&reason, 256),
                })?;
        redactor.register_secret(secret.expose());
        Ok(secret)
    }

    /// Resolve credentials and build the transport parameters. Every resolved
    /// secret is registered with `redactor` before it is used.
    ///
    /// # Errors
    ///
    /// [`McpError::Credential`] when a reference cannot be resolved.
    pub async fn resolve(
        &self,
        credentials: &dyn CredentialSource,
        redactor: &Redactor,
        parent_env: impl IntoIterator<Item = (String, String)>,
    ) -> Result<TransportSpec, McpError> {
        let c = &self.config;
        match c.transport {
            McpTransport::Stdio => {
                let mut explicit: Vec<NamedValue> =
                    c.env.iter().map(|(k, v)| NamedValue::plain(k, v)).collect();
                for (k, r) in &c.env_refs {
                    let s = self.secret(credentials, redactor, r).await?;
                    explicit.push(NamedValue::secret(k, s));
                }
                Ok(TransportSpec::Stdio(StdioSpec {
                    program: c.command.clone().unwrap_or_default(),
                    args: c.args.clone(),
                    cwd: c.cwd.clone(),
                    env: StdioSpec::environment(parent_env, &c.env_passthrough, explicit),
                }))
            }
            McpTransport::Http => {
                let mut headers: Vec<NamedValue> = c
                    .headers
                    .iter()
                    .map(|(k, v)| NamedValue::plain(k, v))
                    .collect();
                for (k, r) in &c.header_refs {
                    let s = self.secret(credentials, redactor, r).await?;
                    headers.push(NamedValue::secret(k, s));
                }
                if let Some(r) = &c.bearer_token {
                    let s = self.secret(credentials, redactor, r).await?;
                    headers.retain(|h| !h.name.eq_ignore_ascii_case("authorization"));
                    headers.push(NamedValue::secret(
                        "Authorization",
                        Secret::new(format!("Bearer {}", s.expose())),
                    ));
                }
                let url = self
                    .url
                    .clone()
                    .ok_or_else(|| McpError::Config("missing url".to_owned()))?;
                Ok(TransportSpec::Http(HttpSpec {
                    url,
                    headers,
                    connect_timeout: self.startup_timeout().min(Duration::from_secs(10)),
                }))
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::*;

    #[derive(Debug)]
    struct Map(BTreeMap<String, String>);

    #[async_trait]
    impl CredentialSource for Map {
        async fn resolve(&self, r: &CredentialRef) -> Result<Secret<String>, String> {
            match r {
                CredentialRef::Env(n) => self
                    .0
                    .get(n)
                    .map(|v| Secret::new(v.clone()))
                    .ok_or_else(|| format!("{n} is not set")),
                _ => Err("unsupported".into()),
            }
        }
    }

    fn stdio(name: &str) -> McpServerConfig {
        McpServerConfig {
            name: name.into(),
            command: Some("server".into()),
            ..McpServerConfig::default()
        }
    }

    #[test]
    fn rejects_bad_names_and_urls() {
        assert!(ServerSpec::from_config(&stdio("ok-1")).is_ok());
        for bad in ["", "a b", "a__b", &"x".repeat(33)] {
            assert!(ServerSpec::from_config(&stdio(bad)).is_err(), "{bad:?}");
        }
        let mut http = stdio("h");
        http.transport = McpTransport::Http;
        http.url = Some("ftp://x/".into());
        assert!(ServerSpec::from_config(&http).is_err());
        http.url = Some("https://user:pw@x/".into());
        assert!(ServerSpec::from_config(&http).is_err());
        http.url = Some("https://x/mcp".into());
        assert!(ServerSpec::from_config(&http).is_ok());
    }

    #[test]
    fn allow_deny_and_read_only() {
        let mut c = stdio("s");
        c.allow_tools = vec!["get_*".into(), "list".into()];
        c.deny_tools = vec!["get_secret*".into()];
        c.read_only_tools = vec!["list".into()];
        let s = ServerSpec::from_config(&c).unwrap();
        assert!(s.offers("get_issue"));
        assert!(s.offers("list"));
        assert!(!s.offers("delete"));
        assert!(!s.offers("get_secret_value"));
        assert!(s.read_only("list", None));
        let hint = ToolAnnotations {
            read_only_hint: Some(true),
            ..ToolAnnotations::default()
        };
        // An untrusted server's hint is ignored.
        assert!(!s.read_only("get_issue", Some(&hint)));
        c.trust = true;
        let s = ServerSpec::from_config(&c).unwrap();
        assert!(s.read_only("get_issue", Some(&hint)));
        let destructive = ToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(true),
            ..ToolAnnotations::default()
        };
        assert!(!s.read_only("get_issue", Some(&destructive)));
    }

    #[tokio::test]
    async fn environment_is_an_allow_list_and_secrets_are_registered() {
        let mut c = stdio("s");
        c.env.insert("PLAIN".into(), "1".into());
        c.env.insert("PATH".into(), "/custom".into());
        c.env_refs
            .insert("API_TOKEN".into(), CredentialRef::Env("SRC".into()));
        c.env_passthrough = vec!["EXTRA".into()];
        let s = ServerSpec::from_config(&c).unwrap();
        let creds = Map(BTreeMap::from([(
            "SRC".to_owned(),
            "s3cr3t-value-for-the-server".to_owned(),
        )]));
        let redactor = Arc::new(Redactor::new().unwrap());
        let parent = vec![
            ("PATH".to_owned(), "/usr/bin".to_owned()),
            ("HOME".to_owned(), "/home/u".to_owned()),
            ("AWS_SECRET_ACCESS_KEY".to_owned(), "leak".to_owned()),
            ("EXTRA".to_owned(), "yes".to_owned()),
        ];
        let TransportSpec::Stdio(spec) = s.resolve(&creds, &redactor, parent).await.unwrap() else {
            panic!()
        };
        let env: BTreeMap<_, _> = spec
            .env
            .iter()
            .map(|v| (v.name.clone(), v.value.expose().clone()))
            .collect();
        assert_eq!(env.get("PATH").map(String::as_str), Some("/custom"));
        assert_eq!(env.get("HOME").map(String::as_str), Some("/home/u"));
        assert_eq!(env.get("EXTRA").map(String::as_str), Some("yes"));
        assert_eq!(env.get("PLAIN").map(String::as_str), Some("1"));
        assert!(!env.contains_key("AWS_SECRET_ACCESS_KEY"));
        assert_eq!(
            env.get("API_TOKEN").map(String::as_str),
            Some("s3cr3t-value-for-the-server")
        );
        // Registered with the redactor, hidden from Debug.
        assert!(
            !redactor
                .redact_str("x s3cr3t-value-for-the-server y")
                .contains("s3cr3t")
        );
        assert!(!format!("{spec:?}").contains("s3cr3t"));

        // A missing credential fails without leaking anything.
        let err = s
            .resolve(&Map(BTreeMap::new()), &redactor, Vec::new())
            .await
            .unwrap_err();
        assert!(matches!(err, McpError::Credential { .. }), "{err}");
    }

    #[tokio::test]
    async fn http_headers_and_bearer_token() {
        let mut c = stdio("h");
        c.transport = McpTransport::Http;
        c.url = Some("https://mcp.example/mcp".into());
        c.headers.insert("X-Client".into(), "craft".into());
        c.bearer_token = Some(CredentialRef::Env("TOK".into()));
        let s = ServerSpec::from_config(&c).unwrap();
        let creds = Map(BTreeMap::from([(
            "TOK".to_owned(),
            "bearer-secret-123456".to_owned(),
        )]));
        let redactor = Redactor::new().unwrap();
        let TransportSpec::Http(h) = s.resolve(&creds, &redactor, Vec::new()).await.unwrap() else {
            panic!()
        };
        let auth = h
            .headers
            .iter()
            .find(|h| h.name == "Authorization")
            .unwrap();
        assert!(auth.secret);
        assert_eq!(auth.value.expose(), "Bearer bearer-secret-123456");
        assert!(!format!("{h:?}").contains("bearer-secret"));
    }
}
