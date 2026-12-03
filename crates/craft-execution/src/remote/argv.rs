//! Pure construction of `ssh` invocations, remote command strings, remote
//! path handling and the fixed helper scripts. Nothing here performs I/O, so
//! every injection-safety property is unit-testable without a remote host.
//!
//! # Where injection safety comes from
//!
//! * The local `ssh` process is started with an argument vector (no local
//!   shell). Option values are validated and the destination follows `--`.
//! * The *remote* side receives one string that the remote login shell parses.
//!   Every caller-supplied element (program, arguments, paths, environment
//!   values) is passed through [`shell_quote`], which wraps it in POSIX single
//!   quotes. Inside single quotes nothing is special except `'` itself, which
//!   is emitted as `'\''`. NUL bytes are rejected because they cannot be
//!   represented in a command string.
//! * File helper scripts are **fixed text**; paths and numbers reach them as
//!   quoted positional parameters (`"$1"`), never by interpolation.
//!
//! The remote login shell must be POSIX-compatible (sh, dash, bash, zsh). A
//! login shell with different quoting rules (fish, csh) is not supported.

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::{ExecutionError, PathDenial, Result};
use crate::executor::Invocation;

use super::SshConfig;

/// Default environment variables forwarded to the local `ssh` client process.
pub const DEFAULT_CLIENT_ENV: &[&str] = &["PATH", "HOME", "SSH_AUTH_SOCK", "USER", "LANG"];

/// Exit status used by helper scripts: path does not exist.
pub(crate) const EXIT_NOT_FOUND: i32 = 44;
/// Exit status used by helper scripts: file larger than the limit.
pub(crate) const EXIT_TOO_LARGE: i32 = 46;
/// Exit status used by helper scripts: target is a directory.
pub(crate) const EXIT_IS_DIR: i32 = 47;
/// Exit status used by helper scripts: target already exists.
pub(crate) const EXIT_EXISTS: i32 = 48;
/// Exit status used by helper scripts: not a (regular file | directory).
pub(crate) const EXIT_WRONG_TYPE: i32 = 49;

/// Resolve a path through symlinks without requiring it to exist.
pub(crate) const SCRIPT_REALPATH: &str = r#"realpath -m -- "$1""#;

/// Read a file as hex (binary-safe through the lossy text capture).
/// `$1` path, `$2` byte limit.
pub(crate) const SCRIPT_READ: &str = r#"[ -e "$1" ] || exit 44
[ -f "$1" ] || exit 49
size=$(( $(wc -c < "$1") ))
if [ "$size" -gt "$2" ]; then echo "$size" >&2; exit 46; fi
head -c "$2" < "$1" | od -An -v -tx1 | tr -d ' \n'"#;

/// Atomic write: content on stdin. `$1` target, `$2` overwrite (1/0),
/// `$3` create parents (1/0). Prints `created=<0|1>`.
pub(crate) const SCRIPT_WRITE: &str = r#"set -e
target=$1; overwrite=$2; parents=$3
dir=$(dirname -- "$target"); base=$(basename -- "$target")
if [ "$parents" = 1 ]; then mkdir -p -- "$dir"; fi
[ -d "$dir" ] || exit 44
if [ -d "$target" ]; then exit 47; fi
existed=0
if [ -e "$target" ] || [ -L "$target" ]; then
  existed=1
  if [ "$overwrite" != 1 ]; then exit 48; fi
fi
tmp=$(mktemp "$dir/.$base.craft-tmp-XXXXXX")
trap 'rm -f -- "$tmp"' EXIT
cat > "$tmp"
if [ "$existed" = 1 ]; then
  chmod "$(stat -c %a -- "$target" 2>/dev/null || echo 644)" "$tmp" 2>/dev/null || true
else
  chmod 644 "$tmp"
fi
mv -f -- "$tmp" "$target"
echo "created=$((1 - existed))""#;

/// List a directory. `$1` directory, `$2` maximum depth. Lines are
/// `<type>|<size>|<path>`.
pub(crate) const SCRIPT_LIST: &str = r#"[ -e "$1" ] || exit 44
[ -d "$1" ] || exit 49
find "$1" -mindepth 1 -maxdepth "$2" -exec stat -c '%F|%s|%n' -- {} +"#;

/// Stat one path. `$1` path. Prints `<type>|<size>|<mtime>|<octal mode>`.
pub(crate) const SCRIPT_STAT: &str = r#"[ -e "$1" ] || [ -L "$1" ] || exit 44
stat -c '%F|%s|%Y|%a' -- "$1""#;

/// Remove a path without following symlinks. `$1` path, `$2` recursive (1/0).
pub(crate) const SCRIPT_REMOVE: &str = r#"[ -e "$1" ] || [ -L "$1" ] || exit 44
if [ -L "$1" ] || [ ! -d "$1" ]; then
  rm -f -- "$1"
elif [ "$2" = 1 ]; then
  rm -rf -- "$1"
else
  rmdir -- "$1"
fi"#;

/// Create a directory. `$1` path, `$2` recursive (1/0).
pub(crate) const SCRIPT_MKDIR: &str = r#"if [ "$2" = 1 ]; then
  mkdir -p -- "$1"
else
  if [ -e "$1" ] || [ -L "$1" ]; then exit 48; fi
  [ -d "$(dirname -- "$1")" ] || exit 44
  mkdir -- "$1"
fi"#;

/// Quote one argument for a POSIX shell: wrap in single quotes and rewrite
/// each embedded `'` as `'\''`.
///
/// # Errors
/// [`ExecutionError::CommandRejected`] when `arg` contains a NUL byte.
pub fn shell_quote(arg: &str) -> Result<String> {
    if arg.contains('\0') {
        return Err(ExecutionError::CommandRejected(
            "argument contains a NUL byte".to_owned(),
        ));
    }
    Ok(format!("'{}'", arg.replace('\'', "'\\''")))
}

/// Whether `name` is a valid environment variable name.
#[must_use]
pub fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Validate an `ssh` destination host.
///
/// # Errors
/// `InvalidInput` for empty hosts, a leading `-`, or characters outside
/// `[A-Za-z0-9._:\-\[\]]`.
pub fn validate_host(host: &str) -> Result<()> {
    let ok = !host.is_empty()
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-' | '[' | ']'));
    if ok {
        Ok(())
    } else {
        Err(ExecutionError::InvalidInput(format!(
            "invalid ssh host `{}`",
            host.escape_debug()
        )))
    }
}

/// Validate a remote user name.
///
/// # Errors
/// `InvalidInput` for empty names, a leading `-`, whitespace, `@` or other
/// characters outside `[A-Za-z0-9._\-]`.
pub fn validate_user(user: &str) -> Result<()> {
    let ok = !user.is_empty()
        && !user.starts_with('-')
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(ExecutionError::InvalidInput(format!(
            "invalid ssh user `{}`",
            user.escape_debug()
        )))
    }
}

/// Validate a local path that is placed into an `ssh -o Key=value` option or
/// `-i`. It must be absolute (so it cannot start with `-`), valid UTF-8 and
/// free of characters that `ssh` option parsing treats specially.
///
/// # Errors
/// `InvalidInput` describing the violation.
pub fn validate_option_path(what: &str, path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| ExecutionError::InvalidInput(format!("{what} path is not valid UTF-8")))?;
    if !path.is_absolute() {
        return Err(ExecutionError::InvalidInput(format!(
            "{what} path must be absolute"
        )));
    }
    if text
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '%' | '$'))
    {
        return Err(ExecutionError::InvalidInput(format!(
            "{what} path contains whitespace, quotes, control characters, `%`, `$` or `\\`"
        )));
    }
    Ok(text.to_owned())
}

/// Build the full `ssh` argument vector ending in `-- <destination>
/// <remote_command>`.
///
/// # Errors
/// Validation failures from [`SshConfig::validate`].
pub fn ssh_args(config: &SshConfig, remote_command: &str) -> Result<Vec<String>> {
    config.validate()?;
    if remote_command.contains('\0') {
        return Err(ExecutionError::CommandRejected(
            "remote command contains a NUL byte".to_owned(),
        ));
    }
    let mut args: Vec<String> = Vec::new();
    for option in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "ForwardAgent=no",
        "ForwardX11=no",
        "ClearAllForwardings=yes",
        "PasswordAuthentication=no",
        "KbdInteractiveAuthentication=no",
    ] {
        args.push("-o".to_owned());
        args.push(option.to_owned());
    }
    args.push("-o".to_owned());
    args.push(format!(
        "ConnectTimeout={}",
        config.connect_timeout.as_secs().max(1)
    ));
    if let Some(known_hosts) = &config.known_hosts_file {
        let path = validate_option_path("known_hosts_file", known_hosts)?;
        args.push("-o".to_owned());
        args.push(format!("UserKnownHostsFile={path}"));
    }
    if let Some(identity) = &config.identity_file {
        let path = validate_option_path("identity_file", identity)?;
        args.push("-o".to_owned());
        args.push("IdentitiesOnly=yes".to_owned());
        args.push("-i".to_owned());
        args.push(path);
    }
    if let Some(port) = config.port {
        args.push("-p".to_owned());
        args.push(port.to_string());
    }
    args.push("--".to_owned());
    args.push(config.destination());
    args.push(remote_command.to_owned());
    Ok(args)
}

/// Compose the remote command line for a bounded command:
/// `cd <cwd> && exec env -- NAME=value... <program> <args...>`, every element
/// quoted.
///
/// # Errors
/// `CommandRejected` for NUL bytes, invalid environment names, an empty argv,
/// or a program name containing `=` (which `env` would treat as an
/// assignment and shift the command).
pub fn compose_remote_command(
    cwd: &str,
    env: &BTreeMap<String, String>,
    invocation: &Invocation,
) -> Result<String> {
    let (program, args): (String, Vec<String>) = match invocation {
        Invocation::Argv { argv } => {
            let Some(program) = argv.first() else {
                return Err(ExecutionError::CommandRejected("empty argv".to_owned()));
            };
            if program.is_empty() || program.contains('=') {
                return Err(ExecutionError::CommandRejected(
                    "program name must be non-empty and must not contain `=`".to_owned(),
                ));
            }
            (program.clone(), argv[1..].to_vec())
        }
        Invocation::Shell { script } => ("sh".to_owned(), vec!["-c".to_owned(), script.clone()]),
    };
    let mut command = format!("cd {} && exec env --", shell_quote(cwd)?);
    for (name, value) in env {
        if !is_valid_env_name(name) {
            return Err(ExecutionError::CommandRejected(format!(
                "invalid environment variable name `{}`",
                name.escape_debug()
            )));
        }
        command.push(' ');
        command.push_str(&shell_quote(&format!("{name}={value}"))?);
    }
    command.push(' ');
    command.push_str(&shell_quote(&program)?);
    for arg in &args {
        command.push(' ');
        command.push_str(&shell_quote(arg)?);
    }
    Ok(command)
}

/// Compose the remote command that runs a fixed helper `script` with
/// positional `args`: `exec sh -c <script> sh <args...>`.
///
/// # Errors
/// `CommandRejected` for NUL bytes.
pub fn compose_helper_command(script: &str, args: &[&str]) -> Result<String> {
    let mut command = format!("exec sh -c {} sh", shell_quote(script)?);
    for arg in args {
        command.push(' ');
        command.push_str(&shell_quote(arg)?);
    }
    Ok(command)
}

/// Lexically normalise a remote POSIX path against `base` (used for relative
/// input). `.` and empty components are dropped, `..` pops; popping past `/`
/// is an escape and is refused.
///
/// # Errors
/// `Invalid` for empty paths or paths containing NUL/newline; `OutsideRoots`
/// for `..` past the filesystem root.
pub fn normalize_remote_path(path: &str, base: &str) -> std::result::Result<String, PathDenial> {
    if path.is_empty() || path.contains(['\0', '\n']) {
        return Err(PathDenial::Invalid);
    }
    let joined = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("{base}/{path}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for component in joined.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(PathDenial::OutsideRoots);
                }
            }
            other => parts.push(other),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

/// Whether `path` equals `root` or lies below it (component-wise).
#[must_use]
pub fn path_within(path: &str, root: &str) -> bool {
    if root == "/" {
        return path.starts_with('/');
    }
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The parent directory and final component of a normalised absolute path.
#[must_use]
pub fn split_parent(path: &str) -> Option<(String, String)> {
    let (parent, name) = path.rsplit_once('/')?;
    if name.is_empty() {
        return None;
    }
    let parent = if parent.is_empty() { "/" } else { parent };
    Some((parent.to_owned(), name.to_owned()))
}

/// Decode the lowercase/uppercase hex produced by [`SCRIPT_READ`].
///
/// # Errors
/// `Backend` for odd length or non-hex characters.
pub fn decode_hex(text: &str) -> Result<Vec<u8>> {
    let bytes = text.trim().as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(ExecutionError::Backend(
            "remote returned malformed hex (odd length)".to_owned(),
        ));
    }
    let nibble = |b: u8| -> Result<u8> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            b'A'..=b'F' => Ok(b - b'A' + 10),
            _ => Err(ExecutionError::Backend(
                "remote returned malformed hex".to_owned(),
            )),
        }
    };
    bytes
        .chunks(2)
        .map(|pair| Ok((nibble(pair[0])? << 4) | nibble(pair[1])?))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;

    fn config() -> SshConfig {
        SshConfig::new("build.example.org", [PathBuf::from("/srv/ws")])
    }

    fn argv(invocation: &[&str]) -> Invocation {
        Invocation::Argv {
            argv: invocation.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn quote_basic_and_embedded_quote() {
        assert_eq!(shell_quote("abc").unwrap(), "'abc'");
        assert_eq!(shell_quote("it's").unwrap(), r"'it'\''s'");
        assert_eq!(shell_quote("").unwrap(), "''");
        assert!(shell_quote("a\0b").is_err());
    }

    /// The quoted forms must survive a real POSIX shell unchanged.
    #[cfg(unix)]
    #[test]
    fn quoting_round_trips_through_a_real_shell() {
        let hostile = [
            "plain",
            "with space",
            "semi;colon && pipe | redirect > /tmp/x",
            "$(touch /tmp/craft-pwned)",
            "`touch /tmp/craft-pwned`",
            "${HOME} $HOME ~ * ? [a] !",
            "it's \"quoted\" \\ back",
            "new\nline\ttab",
            "-rf --no-preserve-root",
            "'",
            "''",
            "'; echo injected; '",
            "unicodé ✓",
        ];
        for text in hostile {
            let quoted = shell_quote(text).unwrap();
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("printf %s {quoted}"))
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(out.stdout).unwrap(),
                text,
                "round trip failed for {text:?}"
            );
        }
        assert!(!std::path::Path::new("/tmp/craft-pwned").exists());
    }

    #[cfg(unix)]
    #[test]
    fn composed_command_runs_program_with_exact_arguments() {
        // Execute the composed string with a real shell, replacing `env`
        // semantics faithfully: `printf` receives exact argv.
        let invocation = argv(&["printf", "%s|", "a b", "$(id)", "x;y", "it's", "-n"]);
        let command = compose_remote_command("/tmp", &BTreeMap::new(), &invocation).unwrap();
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "a b|$(id)|x;y|it's|-n|"
        );
    }

    #[cfg(unix)]
    #[test]
    fn composed_command_passes_env_values_verbatim() {
        let mut env = BTreeMap::new();
        env.insert(
            "GREETING".to_owned(),
            "hi 'there' $USER; rm -rf /".to_owned(),
        );
        let command = compose_remote_command(
            "/tmp",
            &env,
            &Invocation::Shell {
                script: "printf %s \"$GREETING\"".to_owned(),
            },
        )
        .unwrap();
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "hi 'there' $USER; rm -rf /"
        );
    }

    #[test]
    fn composed_command_shape() {
        let mut env = BTreeMap::new();
        env.insert("A".to_owned(), "1".to_owned());
        let command =
            compose_remote_command("/srv/ws", &env, &argv(&["ls", "-la", "a b"])).unwrap();
        assert_eq!(
            command,
            "cd '/srv/ws' && exec env -- 'A=1' 'ls' '-la' 'a b'"
        );
        let shell = compose_remote_command(
            "/srv/ws",
            &BTreeMap::new(),
            &Invocation::Shell {
                script: "echo hi".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(shell, "cd '/srv/ws' && exec env -- 'sh' '-c' 'echo hi'");
    }

    #[test]
    fn composed_command_rejections() {
        let empty = BTreeMap::new();
        assert!(compose_remote_command("/w", &empty, &argv(&[])).is_err());
        assert!(compose_remote_command("/w", &empty, &argv(&["FOO=bar", "sh"])).is_err());
        assert!(compose_remote_command("/w", &empty, &argv(&["a\0b"])).is_err());
        assert!(compose_remote_command("/w\0", &empty, &argv(&["ls"])).is_err());
        for bad in ["", "1A", "A B", "A=B", "A;rm", "a-b", "$(x)"] {
            let mut env = BTreeMap::new();
            env.insert(bad.to_owned(), "v".to_owned());
            assert!(
                compose_remote_command("/w", &env, &argv(&["ls"])).is_err(),
                "{bad:?}"
            );
        }
        let mut env = BTreeMap::new();
        env.insert("OK".to_owned(), "v\0".to_owned());
        assert!(compose_remote_command("/w", &env, &argv(&["ls"])).is_err());
    }

    #[test]
    fn ssh_args_contain_every_hardening_option_in_order() {
        let mut cfg = config();
        cfg.user = Some("deploy".into());
        cfg.port = Some(2222);
        cfg.identity_file = Some(PathBuf::from("/home/u/.ssh/id_test"));
        cfg.known_hosts_file = Some(PathBuf::from("/home/u/.ssh/known_hosts_test"));
        cfg.connect_timeout = Duration::from_secs(7);
        let args = ssh_args(&cfg, "true").unwrap();
        let joined = args.join(" ");
        for expected in [
            "-o BatchMode=yes",
            "-o StrictHostKeyChecking=yes",
            "-o ForwardAgent=no",
            "-o ForwardX11=no",
            "-o ClearAllForwardings=yes",
            "-o PasswordAuthentication=no",
            "-o KbdInteractiveAuthentication=no",
            "-o ConnectTimeout=7",
            "-o UserKnownHostsFile=/home/u/.ssh/known_hosts_test",
            "-o IdentitiesOnly=yes -i /home/u/.ssh/id_test",
            "-p 2222",
        ] {
            assert!(
                joined.contains(expected),
                "missing `{expected}` in {joined}"
            );
        }
        assert!(!args.iter().any(|a| a == "-t" || a == "-tt" || a == "-T"));
        // `--`, destination, remote command are the last three elements.
        let n = args.len();
        assert_eq!(&args[n - 3..], ["--", "deploy@build.example.org", "true"]);
        assert_eq!(args.iter().filter(|a| *a == "--").count(), 1);
    }

    #[test]
    fn ssh_args_minimal() {
        let args = ssh_args(&config(), "true").unwrap();
        assert!(!args.iter().any(|a| a == "-i" || a == "-p"));
        assert!(!args.iter().any(|a| a.starts_with("UserKnownHostsFile")));
        assert_eq!(args[args.len() - 2], "build.example.org");
    }

    #[test]
    fn hostile_hosts_and_users_are_rejected() {
        for host in [
            "",
            "-oProxyCommand=touch /tmp/x",
            "-v",
            "host name",
            "host;id",
            "host`id`",
            "a@b",
            "host\n",
            "$(id)",
            "ho'st",
        ] {
            assert!(validate_host(host).is_err(), "{host:?}");
            let mut cfg = config();
            cfg.host = host.to_owned();
            assert!(ssh_args(&cfg, "true").is_err(), "{host:?}");
        }
        for host in ["example.org", "10.0.0.1", "::1", "[::1]", "my-host_1.local"] {
            assert!(validate_host(host).is_ok(), "{host}");
        }
        for user in ["", "-oProxyCommand=x", "a b", "a@b", "a;b", "a\nb", "$(id)"] {
            assert!(validate_user(user).is_err(), "{user:?}");
        }
        assert!(validate_user("deploy.user-1_x").is_ok());
    }

    #[test]
    fn hostile_option_paths_are_rejected() {
        for bad in [
            "relative/key",
            "-oProxyCommand=x",
            "/tmp/a b",
            "/tmp/a\"b",
            "/tmp/a'b",
            "/tmp/a%hb",
            "/tmp/$HOME",
            "/tmp/a\nb",
            "/tmp/a\\b",
        ] {
            let mut cfg = config();
            cfg.identity_file = Some(PathBuf::from(bad));
            assert!(ssh_args(&cfg, "true").is_err(), "identity {bad:?}");
            let mut cfg = config();
            cfg.known_hosts_file = Some(PathBuf::from(bad));
            assert!(ssh_args(&cfg, "true").is_err(), "known_hosts {bad:?}");
        }
    }

    #[test]
    fn remote_command_with_nul_is_rejected() {
        assert!(ssh_args(&config(), "a\0b").is_err());
    }

    #[test]
    fn normalisation() {
        let n = |p: &str| normalize_remote_path(p, "/srv/ws");
        assert_eq!(n("a/b").unwrap(), "/srv/ws/a/b");
        assert_eq!(n("./a//b/").unwrap(), "/srv/ws/a/b");
        assert_eq!(n("a/../b").unwrap(), "/srv/ws/b");
        assert_eq!(n("../x").unwrap(), "/srv/x");
        assert_eq!(n("/etc/passwd").unwrap(), "/etc/passwd");
        assert_eq!(n("/a/../../x"), Err(PathDenial::OutsideRoots));
        assert_eq!(n(""), Err(PathDenial::Invalid));
        assert_eq!(n("a\0b"), Err(PathDenial::Invalid));
        assert_eq!(n("a\nb"), Err(PathDenial::Invalid));
        assert_eq!(n("/").unwrap(), "/");
    }

    #[test]
    fn containment_is_component_wise() {
        assert!(path_within("/srv/ws", "/srv/ws"));
        assert!(path_within("/srv/ws/a", "/srv/ws"));
        assert!(!path_within("/srv/ws2", "/srv/ws"));
        assert!(!path_within("/srv", "/srv/ws"));
        assert!(path_within("/anything", "/"));
        assert_eq!(
            split_parent("/srv/ws/a").unwrap(),
            ("/srv/ws".to_owned(), "a".to_owned())
        );
        assert_eq!(
            split_parent("/a").unwrap(),
            ("/".to_owned(), "a".to_owned())
        );
        assert!(split_parent("/").is_none());
    }

    #[test]
    fn helper_command_quotes_every_argument() {
        let command = compose_helper_command(SCRIPT_REALPATH, &["/a b/'c'"]).unwrap();
        assert!(command.starts_with("exec sh -c '"));
        assert!(command.ends_with(r"' sh '/a b/'\''c'\'''"));
        assert!(compose_helper_command("true", &["a\0"]).is_err());
    }

    #[test]
    fn hex_decoding() {
        assert_eq!(decode_hex("00ff7a").unwrap(), vec![0, 255, 0x7a]);
        assert_eq!(decode_hex("00FF\n").unwrap(), vec![0, 255]);
        assert_eq!(decode_hex("").unwrap(), Vec::<u8>::new());
        assert!(decode_hex("abc").is_err());
        assert!(decode_hex("zz").is_err());
    }

    /// The fixed scripts must at least be valid shell syntax.
    #[cfg(unix)]
    #[test]
    fn scripts_are_syntactically_valid_sh() {
        for script in [
            SCRIPT_REALPATH,
            SCRIPT_READ,
            SCRIPT_WRITE,
            SCRIPT_LIST,
            SCRIPT_STAT,
            SCRIPT_REMOVE,
            SCRIPT_MKDIR,
        ] {
            let status = std::process::Command::new("/bin/sh")
                .args(["-n", "-c", script])
                .status()
                .unwrap();
            assert!(status.success(), "syntax error in:\n{script}");
        }
    }
}
