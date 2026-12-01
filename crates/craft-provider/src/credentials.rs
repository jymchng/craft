//! Credential resolution.
//!
//! A [`CredentialResolver`] turns a [`CredentialSpec`] (a *reference*, as stored in
//! configuration) into a [`Secret<String>`](craft_observability::Secret) at use time.
//! Secrets are never serialised, logged or put in errors; resolvers optionally
//! register every resolved value with a [`Redactor`] so that accidental leaks into
//! log text or error messages are scrubbed.
//!
//! Resolvers: [`EnvResolver`], [`FileResolver`] (refuses group/world-readable files
//! on Unix), [`ChainResolver`], and [`KeyringResolver`], a documented extension point
//! that returns `Unsupported` until an OS credential-store integration is added.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use craft_observability::{Redactor, Secret};
use serde::{Deserialize, Serialize};

use crate::error::{ProviderError, ProviderResult};

/// A reference to a credential. Never contains the secret itself.
///
/// Mirrors `craft_config::CredentialRef`; the composition root converts between the
/// two so this crate stays independent of configuration file concerns.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSpec {
    /// An environment variable.
    Env(String),
    /// A file whose (trimmed) contents are the secret.
    File(PathBuf),
    /// An OS credential-store entry.
    Keyring {
        /// Service name.
        service: String,
        /// Account name.
        account: String,
    },
}

impl From<&craft_config::CredentialRef> for CredentialSpec {
    fn from(r: &craft_config::CredentialRef) -> Self {
        match r {
            craft_config::CredentialRef::Env(n) => Self::Env(n.clone()),
            craft_config::CredentialRef::File(p) => Self::File(p.clone()),
            craft_config::CredentialRef::Keyring(r) => match r.split_once('/') {
                Some((service, account)) => Self::Keyring {
                    service: service.to_owned(),
                    account: account.to_owned(),
                },
                None => Self::Keyring {
                    service: r.clone(),
                    account: String::new(),
                },
            },
        }
    }
}

impl CredentialSpec {
    fn describe(&self) -> String {
        match self {
            Self::Env(n) => format!("environment variable {n}"),
            Self::File(p) => format!("file {}", p.display()),
            Self::Keyring { service, account } => format!("keyring entry {service}/{account}"),
        }
    }
}

/// Resolves credential references.
///
/// Implementations return [`ProviderError::unsupported`] for specs they do not
/// handle (so a [`ChainResolver`] can move on) and [`ProviderError::authentication`]
/// / [`ProviderError::configuration`] for specs they handle but cannot satisfy.
#[async_trait]
pub trait CredentialResolver: Send + Sync + std::fmt::Debug {
    /// Resolves `spec`.
    async fn resolve(&self, spec: &CredentialSpec) -> ProviderResult<Secret<String>>;
}

fn register(redactor: &Option<Arc<Redactor>>, secret: &Secret<String>) {
    if let Some(r) = redactor {
        r.register_secret(secret.expose());
    }
}

fn not_handled(spec: &CredentialSpec, who: &str) -> ProviderError {
    ProviderError::unsupported(
        "credential_source",
        format!("{who} cannot resolve a {}", spec.describe()),
    )
}

/// Reads secrets from environment variables.
#[derive(Debug, Clone, Default)]
pub struct EnvResolver {
    redactor: Option<Arc<Redactor>>,
}

impl EnvResolver {
    /// A resolver that does not register secrets.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers every resolved secret with `redactor`.
    #[must_use]
    pub fn with_redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.redactor = Some(redactor);
        self
    }
}

#[async_trait]
impl CredentialResolver for EnvResolver {
    async fn resolve(&self, spec: &CredentialSpec) -> ProviderResult<Secret<String>> {
        let CredentialSpec::Env(name) = spec else {
            return Err(not_handled(spec, "EnvResolver"));
        };
        match std::env::var(name) {
            Ok(v) if !v.trim().is_empty() => {
                let s = Secret::new(v.trim().to_owned());
                register(&self.redactor, &s);
                Ok(s)
            }
            Ok(_) | Err(std::env::VarError::NotPresent) => Err(ProviderError::authentication(
                format!("environment variable {name} is not set or empty"),
            )),
            Err(std::env::VarError::NotUnicode(_)) => Err(ProviderError::configuration(format!(
                "environment variable {name} is not valid UTF-8"
            ))),
        }
    }
}

/// Reads secrets from files.
///
/// On Unix a file readable by group or others (mode bits `077`) is refused: a key
/// file that other users can read is already compromised, and silently using it
/// would hide that. Fix with `chmod 600`. On other platforms no permission check is
/// possible and the file is read as is.
#[derive(Debug, Clone, Default)]
pub struct FileResolver {
    redactor: Option<Arc<Redactor>>,
}

impl FileResolver {
    /// A resolver that does not register secrets.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers every resolved secret with `redactor`.
    #[must_use]
    pub fn with_redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.redactor = Some(redactor);
        self
    }
}

#[cfg(unix)]
fn check_permissions(path: &Path, meta: &std::fs::Metadata) -> ProviderResult<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(ProviderError::configuration(format!(
            "credential file {} has mode {:o}; it must not be accessible by group or others (chmod 600)",
            path.display(),
            mode & 0o777
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_permissions(_path: &Path, _meta: &std::fs::Metadata) -> ProviderResult<()> {
    Ok(())
}

/// Largest credential file accepted.
const MAX_CREDENTIAL_FILE_BYTES: u64 = 64 * 1024;

#[async_trait]
impl CredentialResolver for FileResolver {
    async fn resolve(&self, spec: &CredentialSpec) -> ProviderResult<Secret<String>> {
        let CredentialSpec::File(path) = spec else {
            return Err(not_handled(spec, "FileResolver"));
        };
        let io_err = |what: &str, e: std::io::Error| {
            ProviderError::configuration(format!(
                "cannot {what} credential file {}: {}",
                path.display(),
                e.kind()
            ))
        };
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|e| io_err("stat", e))?;
        if !meta.is_file() {
            return Err(ProviderError::configuration(format!(
                "credential path {} is not a regular file",
                path.display()
            )));
        }
        if meta.len() > MAX_CREDENTIAL_FILE_BYTES {
            return Err(ProviderError::configuration(format!(
                "credential file {} is larger than {MAX_CREDENTIAL_FILE_BYTES} bytes",
                path.display()
            )));
        }
        check_permissions(path, &meta)?;
        let text = tokio::fs::read_to_string(path)
            .await
            .map_err(|e| io_err("read", e))?;
        let value = text.trim();
        if value.is_empty() {
            return Err(ProviderError::authentication(format!(
                "credential file {} is empty",
                path.display()
            )));
        }
        let s = Secret::new(value.to_owned());
        register(&self.redactor, &s);
        Ok(s)
    }
}

/// OS credential store integration point.
///
/// **Not implemented.** This type exists so configuration that references a keyring
/// entry fails with a clear `Unsupported` error rather than being ignored. To add
/// support, implement [`CredentialResolver`] for a type wrapping a keyring crate
/// (for example macOS Keychain, Secret Service, Windows Credential Manager) and put
/// it in a [`ChainResolver`] ahead of this stub.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyringResolver;

#[async_trait]
impl CredentialResolver for KeyringResolver {
    async fn resolve(&self, spec: &CredentialSpec) -> ProviderResult<Secret<String>> {
        Err(ProviderError::unsupported(
            "keyring",
            format!(
                "OS keyring support is not implemented; cannot resolve {}",
                spec.describe()
            ),
        ))
    }
}

/// Tries resolvers in order, skipping ones that report `Unsupported` for the spec.
///
/// The first resolver that *handles* the spec decides: its error (for example a
/// missing variable) is returned and later resolvers are not consulted. If none
/// handles it, `Unsupported` is returned.
#[derive(Debug, Clone, Default)]
pub struct ChainResolver {
    resolvers: Vec<Arc<dyn CredentialResolver>>,
}

impl ChainResolver {
    /// An empty chain.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The standard chain: environment, file, then the keyring stub.
    #[must_use]
    pub fn standard(redactor: Option<Arc<Redactor>>) -> Self {
        let mut env = EnvResolver::new();
        let mut file = FileResolver::new();
        if let Some(r) = redactor {
            env = env.with_redactor(r.clone());
            file = file.with_redactor(r);
        }
        Self::new()
            .with(Arc::new(env))
            .with(Arc::new(file))
            .with(Arc::new(KeyringResolver))
    }

    /// Appends a resolver.
    #[must_use]
    pub fn with(mut self, resolver: Arc<dyn CredentialResolver>) -> Self {
        self.resolvers.push(resolver);
        self
    }
}

#[async_trait]
impl CredentialResolver for ChainResolver {
    async fn resolve(&self, spec: &CredentialSpec) -> ProviderResult<Secret<String>> {
        let mut last_unsupported = None;
        for r in &self.resolvers {
            match r.resolve(spec).await {
                Ok(s) => return Ok(s),
                Err(e) if matches!(e.kind(), crate::ProviderErrorKind::Unsupported { .. }) => {
                    last_unsupported = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_unsupported.unwrap_or_else(|| {
            ProviderError::unsupported(
                "credential_source",
                format!("no resolver is configured for {}", spec.describe()),
            )
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderErrorKind;

    #[tokio::test]
    async fn env_resolver() {
        // Unique name: no other test touches it.
        let var = "CRAFT_PROVIDER_TEST_ENV_RESOLVER_VALUE";
        let r = EnvResolver::new();
        let e = r
            .resolve(&CredentialSpec::Env(var.into()))
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Authentication));
        assert!(e.to_string().contains("authentication failed"));
        let e = r
            .resolve(&CredentialSpec::File("/x".into()))
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Unsupported { .. }));
    }

    #[tokio::test]
    async fn file_resolver_reads_and_registers() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("key");
        std::fs::write(&p, "  file-secret-value-123\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let red = Arc::new(Redactor::new().unwrap());
        let r = FileResolver::new().with_redactor(red.clone());
        let s = r.resolve(&CredentialSpec::File(p)).await.unwrap();
        assert_eq!(s.expose(), "file-secret-value-123");
        assert_eq!(red.registered_secret_count(), 1);
        assert!(!format!("{s:?} {s}").contains("file-secret-value-123"));
        assert_eq!(
            red.redact_str("x file-secret-value-123 y"),
            "x [REDACTED] y"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_resolver_refuses_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("key");
        std::fs::write(&p, "file-secret-value-123").unwrap();
        for mode in [0o644, 0o640, 0o604] {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
            let e = FileResolver::new()
                .resolve(&CredentialSpec::File(p.clone()))
                .await
                .unwrap_err();
            assert!(
                matches!(e.kind(), ProviderErrorKind::Configuration),
                "mode {mode:o}"
            );
            assert!(!e.to_string().contains("file-secret-value-123"));
        }
    }

    #[tokio::test]
    async fn file_resolver_errors() {
        let dir = tempfile::tempdir().unwrap();
        let r = FileResolver::new();
        assert!(
            r.resolve(&CredentialSpec::File(dir.path().join("missing")))
                .await
                .is_err()
        );
        assert!(
            r.resolve(&CredentialSpec::File(dir.path().to_path_buf()))
                .await
                .is_err()
        );
        let p = dir.path().join("empty");
        std::fs::write(&p, "  \n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(r.resolve(&CredentialSpec::File(p)).await.is_err());
    }

    #[tokio::test]
    async fn keyring_is_honestly_unsupported() {
        let e = KeyringResolver
            .resolve(&CredentialSpec::Keyring {
                service: "s".into(),
                account: "a".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Unsupported { .. }));
    }

    #[tokio::test]
    async fn chain_dispatches_by_spec_and_stops_at_first_handler() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k");
        std::fs::write(&p, "chain-secret-value").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let chain = ChainResolver::standard(None);
        assert_eq!(
            chain
                .resolve(&CredentialSpec::File(p))
                .await
                .unwrap()
                .expose(),
            "chain-secret-value"
        );
        let e = chain
            .resolve(&CredentialSpec::Env(
                "CRAFT_PROVIDER_TEST_CHAIN_UNSET".into(),
            ))
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Authentication));
        let e = chain
            .resolve(&CredentialSpec::Keyring {
                service: "s".into(),
                account: "a".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Unsupported { .. }));
        let e = ChainResolver::new()
            .resolve(&CredentialSpec::Env("X".into()))
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Unsupported { .. }));
    }

    #[test]
    fn config_ref_conversion() {
        let r = craft_config::CredentialRef::Keyring("svc/acct".into());
        assert_eq!(
            CredentialSpec::from(&r),
            CredentialSpec::Keyring {
                service: "svc".into(),
                account: "acct".into()
            }
        );
    }
}
