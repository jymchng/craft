//! Environment filtering for spawned processes.
//!
//! The child environment is **built**, never inherited: it starts empty and
//! receives (a) allow-listed variables from the host environment, (b)
//! explicitly granted host variables, and (c) variables requested by the
//! caller. Secret-looking names are stripped from (b) and (c) unless the name
//! is explicitly granted, and code-loading variables (`LD_PRELOAD` and
//! friends) are always stripped unless the policy opts in.

use std::collections::{BTreeMap, BTreeSet};

use craft_observability::{Redactor, is_sensitive_key};

/// Variables inherited from the host by default.
pub const DEFAULT_ALLOWLIST: &[&str] = &[
    "PATH",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "TERM",
    "TZ",
    "TMPDIR",
    "USER",
    "LOGNAME",
    "SHELL",
    "COLORTERM",
    "NO_COLOR",
    // Windows essentials; harmless elsewhere.
    "SYSTEMROOT",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
    "WINDIR",
];

/// Variables that make a process load attacker-chosen code or alter shell
/// startup. Stripped unless explicitly allowed.
const LOADER_VARS: &[&str] = &[
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "LD_DEBUG",
    "BASH_ENV",
    "ENV",
    "PROMPT_COMMAND",
    "SHELLOPTS",
    "BASHOPTS",
    "PS4",
    "CDPATH",
    "GLIBC_TUNABLES",
];

fn is_loader_var(name: &str) -> bool {
    LOADER_VARS.contains(&name) || name.starts_with("DYLD_") || name.starts_with("BASH_FUNC_")
}

/// Why a variable was stripped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripReason {
    /// Name looks like a secret and was not granted.
    SecretName,
    /// Code-loading variable.
    LoaderVariable,
    /// Invalid variable name (empty, `=` or NUL).
    InvalidName,
}

/// Result of building an environment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BuiltEnv {
    /// The environment to give the child.
    pub vars: BTreeMap<String, String>,
    /// Names (not values) that were stripped, with the reason.
    pub stripped: Vec<(String, StripReason)>,
}

impl BuiltEnv {
    /// Names present in the child environment.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.vars.keys().cloned().collect()
    }

    /// Names that were stripped.
    #[must_use]
    pub fn stripped_names(&self) -> Vec<String> {
        self.stripped.iter().map(|(n, _)| n.clone()).collect()
    }
}

/// The environment policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvPolicy {
    allowlist: BTreeSet<String>,
    grants: BTreeSet<String>,
    home: Option<String>,
    allow_loader_vars: bool,
}

impl Default for EnvPolicy {
    fn default() -> Self {
        Self {
            allowlist: DEFAULT_ALLOWLIST.iter().map(|s| (*s).to_owned()).collect(),
            grants: BTreeSet::new(),
            home: None,
            allow_loader_vars: false,
        }
    }
}

impl EnvPolicy {
    /// Add names to the inherited allowlist.
    #[must_use]
    pub fn allow<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowlist.extend(names.into_iter().map(Into::into));
        self
    }

    /// Explicitly grant names: they are inherited from the host and exempt
    /// from secret-name stripping (their values are registered with the
    /// redactor). Mirrors `execution.env_passthrough` in configuration.
    #[must_use]
    pub fn grant<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.grants.extend(names.into_iter().map(Into::into));
        self
    }

    /// Set `HOME` for children to this directory. `HOME` is never inherited
    /// from the host.
    #[must_use]
    pub fn home(mut self, home: impl Into<String>) -> Self {
        self.home = Some(home.into());
        self
    }

    /// Permit code-loading variables such as `LD_PRELOAD`.
    #[must_use]
    pub const fn allow_loader_vars(mut self, allow: bool) -> Self {
        self.allow_loader_vars = allow;
        self
    }

    /// Whether `name` is explicitly granted.
    #[must_use]
    pub fn is_granted(&self, name: &str) -> bool {
        self.grants.contains(name)
    }

    /// Build the child environment from `host` and the caller's `requested`
    /// variables (requested values win). Granted secret values are
    /// registered with `redactor`.
    pub fn build<'a, H>(
        &self,
        host: H,
        requested: &BTreeMap<String, String>,
        redactor: &Redactor,
    ) -> BuiltEnv
    where
        H: IntoIterator<Item = (&'a String, &'a String)>,
    {
        let mut out = BuiltEnv::default();
        for (name, value) in host {
            if self.allowlist.contains(name) {
                if name != "HOME" {
                    out.vars.insert(name.clone(), value.clone());
                }
            } else if self.grants.contains(name) {
                if is_sensitive_key(name) {
                    redactor.register_secret(value);
                }
                out.vars.insert(name.clone(), value.clone());
            }
        }
        if let Some(home) = &self.home {
            out.vars.insert("HOME".to_owned(), home.clone());
        }
        for (name, value) in requested {
            if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                out.stripped.push((name.clone(), StripReason::InvalidName));
                continue;
            }
            if is_loader_var(name) && !self.allow_loader_vars {
                out.stripped
                    .push((name.clone(), StripReason::LoaderVariable));
                continue;
            }
            if is_sensitive_key(name) {
                if self.grants.contains(name) {
                    redactor.register_secret(value);
                } else {
                    out.stripped.push((name.clone(), StripReason::SecretName));
                    continue;
                }
            }
            out.vars.insert(name.clone(), value.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> BTreeMap<String, String> {
        [
            ("PATH", "/usr/bin"),
            ("HOME", "/home/host"),
            ("LANG", "C"),
            ("GITHUB_TOKEN", "dummy-token-value"),
            ("RANDOM_VAR", "x"),
            ("MY_API_KEY", "dummy-api-key"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
    }

    #[test]
    fn allowlist_kept_rest_dropped() {
        let r = Redactor::new().unwrap();
        let built = EnvPolicy::default().build(&host(), &BTreeMap::new(), &r);
        assert_eq!(built.vars.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(built.vars.get("LANG").map(String::as_str), Some("C"));
        assert!(!built.vars.contains_key("HOME"));
        assert!(!built.vars.contains_key("GITHUB_TOKEN"));
        assert!(!built.vars.contains_key("RANDOM_VAR"));
    }

    #[test]
    fn home_is_configured_not_inherited() {
        let r = Redactor::new().unwrap();
        let built = EnvPolicy::default()
            .home("/sandbox/home")
            .build(&host(), &BTreeMap::new(), &r);
        assert_eq!(
            built.vars.get("HOME").map(String::as_str),
            Some("/sandbox/home")
        );
    }

    #[test]
    fn requested_secret_stripped_unless_granted() {
        let r = Redactor::new().unwrap();
        let req: BTreeMap<_, _> = [
            ("SERVICE_TOKEN".to_owned(), "dummy-token-1234".to_owned()),
            ("PLAIN".to_owned(), "1".to_owned()),
        ]
        .into();
        let built = EnvPolicy::default().build(&host(), &req, &r);
        assert!(!built.vars.contains_key("SERVICE_TOKEN"));
        assert_eq!(built.vars.get("PLAIN").map(String::as_str), Some("1"));
        assert_eq!(built.stripped_names(), vec!["SERVICE_TOKEN".to_owned()]);

        let built = EnvPolicy::default()
            .grant(["SERVICE_TOKEN"])
            .build(&host(), &req, &r);
        assert!(built.vars.contains_key("SERVICE_TOKEN"));
        assert_eq!(r.redact_str("x dummy-token-1234 y"), "x [REDACTED] y");
    }

    #[test]
    fn granted_host_secret_is_passed_and_registered() {
        let r = Redactor::new().unwrap();
        let built = EnvPolicy::default()
            .grant(["MY_API_KEY"])
            .build(&host(), &BTreeMap::new(), &r);
        assert_eq!(
            built.vars.get("MY_API_KEY").map(String::as_str),
            Some("dummy-api-key")
        );
        assert!(!built.vars.contains_key("GITHUB_TOKEN"));
        assert!(r.registered_secret_count() >= 1);
    }

    #[test]
    fn loader_vars_stripped() {
        let r = Redactor::new().unwrap();
        let req: BTreeMap<_, _> = [
            ("LD_PRELOAD".to_owned(), "/tmp/x.so".to_owned()),
            ("DYLD_INSERT_LIBRARIES".to_owned(), "/tmp/x".to_owned()),
            ("BAD=NAME".to_owned(), "1".to_owned()),
        ]
        .into();
        let built = EnvPolicy::default().build(&host(), &req, &r);
        assert!(!built.vars.contains_key("LD_PRELOAD"));
        assert_eq!(built.stripped.len(), 3);
        let built = EnvPolicy::default()
            .allow_loader_vars(true)
            .build(&host(), &req, &r);
        assert!(built.vars.contains_key("LD_PRELOAD"));
    }
}
