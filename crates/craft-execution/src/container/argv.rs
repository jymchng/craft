//! Pure construction of Docker-compatible CLI argument vectors.
//!
//! Nothing in this module spawns a process or touches the file system. Every
//! flag and every value is a **separate** `argv` element, so no value can be
//! reinterpreted as another option or as shell syntax. Values that become
//! part of option arguments (image, names, user, network, mount paths) are
//! validated against strict allowlists first. Environment variable values are
//! kept out of `argv` (they travel in the CLI client's environment through
//! `-e NAME`), except when the name collides with a variable the client
//! itself needs (for example `PATH`), where `-e NAME=value` is used because
//! such names are not secrets.

use std::collections::BTreeMap;
use std::path::Path;

use craft_domain::ids::ExecutorId;

use super::config::{ContainerConfig, NetworkMode};
use crate::error::{ExecutionError, Result};

/// Label key identifying the owning executor.
pub const LABEL_EXECUTOR: &str = "craft.executor";
/// Label key marking every container craft created.
pub const LABEL_MANAGED: &str = "craft.managed";

/// A CLI invocation: arguments plus extra client-process environment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DockerInvocation {
    /// Arguments after the program name.
    pub args: Vec<String>,
    /// Additional environment for the **client** process (container
    /// environment values referenced by `-e NAME`).
    pub env: BTreeMap<String, String>,
}

fn invalid(what: &str, value: &str) -> ExecutionError {
    let shown: String = value.chars().take(64).collect();
    ExecutionError::InvalidInput(format!("invalid {what}: `{}`", shown.escape_debug()))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// Container / network name: `[A-Za-z0-9][A-Za-z0-9_.-]*`.
pub fn validate_name(what: &str, value: &str) -> Result<()> {
    let mut chars = value.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() && value.len() <= 128 && chars.all(is_name_char) => {
            Ok(())
        }
        _ => Err(invalid(what, value)),
    }
}

/// Image reference: allowlisted characters, never a leading `-`.
pub fn validate_image(value: &str) -> Result<()> {
    let ok = !value.is_empty()
        && value.len() <= 255
        && !value.starts_with(['-', '/', ':', '@'])
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | ':' | '.' | '_' | '-' | '@'));
    if ok {
        Ok(())
    } else {
        Err(invalid("image reference", value))
    }
}

/// Environment variable name: `[A-Za-z_][A-Za-z0-9_]*`.
pub fn validate_env_name(value: &str) -> Result<()> {
    let mut chars = value.chars();
    match chars.next() {
        Some(c)
            if (c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            Ok(())
        }
        _ => Err(invalid("environment variable name", value)),
    }
}

fn validate_user(value: &str) -> Result<()> {
    let ok = !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('-')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'));
    if ok {
        Ok(())
    } else {
        Err(invalid("user", value))
    }
}

fn validate_memory(value: &str) -> Result<()> {
    let lower = value.to_ascii_lowercase();
    let digits = lower.trim_end_matches(['b', 'k', 'm', 'g']);
    let suffix = &lower[digits.len()..];
    let ok = !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit())
        && suffix.len() <= 2
        && (suffix.is_empty() || matches!(suffix, "b" | "k" | "m" | "g" | "kb" | "mb" | "gb"));
    if ok {
        Ok(())
    } else {
        Err(invalid("memory limit", value))
    }
}

/// An absolute container path: `/`-rooted, no NUL/newline/control characters.
pub fn validate_container_path(what: &str, value: &str) -> Result<()> {
    if value.starts_with('/') && !value.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(invalid(what, value))
    }
}

/// A host path used as a bind-mount source. Rejects characters that the
/// `--volume host:container:mode` syntax would interpret.
pub fn validate_host_mount(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| invalid("mount path", &path.to_string_lossy()))?;
    let ok = text.starts_with('/')
        && !text
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | ',' | '"' | '\''));
    if ok {
        Ok(text.to_owned())
    } else {
        Err(invalid("mount path", text))
    }
}

/// Container name for an executor.
#[must_use]
pub fn container_name(id: &ExecutorId) -> String {
    format!("craft-{id}")
}

/// `--label` value for the executor label.
#[must_use]
pub fn executor_label(id: &ExecutorId) -> String {
    format!("{LABEL_EXECUTOR}={id}")
}

fn push_env(
    args: &mut Vec<String>,
    env: &mut BTreeMap<String, String>,
    values: &BTreeMap<String, String>,
    reserved: &[String],
) -> Result<()> {
    for (name, value) in values {
        validate_env_name(name)?;
        if value.contains('\0') {
            return Err(invalid("environment variable value", name));
        }
        args.push("-e".to_owned());
        if reserved.iter().any(|r| r == name) {
            args.push(format!("{name}={value}"));
        } else {
            args.push(name.clone());
            env.insert(name.clone(), value.clone());
        }
    }
    Ok(())
}

/// `docker run -d ...`: create and start the long-lived container.
///
/// `host_mount` is mounted read-write at `config.workdir`. Options always
/// precede the image; the keep-alive command follows it.
pub fn run_container(
    config: &ContainerConfig,
    id: &ExecutorId,
    host_mount: &Path,
    image: &str,
    reserved_env: &[String],
) -> Result<DockerInvocation> {
    validate_image(image)?;
    validate_container_path("workdir", &config.workdir)?;
    let mount = validate_host_mount(host_mount)?;
    let name = container_name(id);
    validate_name("container name", &name)?;
    if config.keepalive.is_empty() || config.keepalive.iter().any(|a| a.contains('\0')) {
        return Err(invalid("keepalive command", ""));
    }

    let mut args: Vec<String> = ["run", "-d", "--name"].map(str::to_owned).into();
    args.push(name);
    args.extend(["--label".to_owned(), executor_label(id)]);
    args.extend(["--label".to_owned(), format!("{LABEL_MANAGED}=true")]);
    if config.init {
        args.push("--init".to_owned());
    }
    if let Some(memory) = &config.memory {
        validate_memory(memory)?;
        args.extend(["--memory".to_owned(), memory.clone()]);
    }
    if let Some(cpus) = config.cpus {
        if !cpus.is_finite() || cpus <= 0.0 || cpus > 4096.0 {
            return Err(invalid("cpu limit", &cpus.to_string()));
        }
        args.extend(["--cpus".to_owned(), cpus.to_string()]);
    }
    if let Some(pids) = config.pids_limit {
        if pids == 0 {
            return Err(invalid("pids limit", "0"));
        }
        args.extend(["--pids-limit".to_owned(), pids.to_string()]);
    }
    let network = match &config.network {
        NetworkMode::None => "none".to_owned(),
        NetworkMode::Bridge => "bridge".to_owned(),
        NetworkMode::Host => "host".to_owned(),
        NetworkMode::Named(n) => {
            validate_name("network name", n)?;
            n.clone()
        }
    };
    args.extend(["--network".to_owned(), network]);
    if let Some(user) = &config.user {
        validate_user(user)?;
        args.extend(["--user".to_owned(), user.clone()]);
    }
    if config.cap_drop_all {
        args.extend(["--cap-drop".to_owned(), "ALL".to_owned()]);
    }
    if config.no_new_privileges {
        args.extend(["--security-opt".to_owned(), "no-new-privileges".to_owned()]);
    }
    if config.read_only_rootfs {
        args.push("--read-only".to_owned());
        args.extend(["--tmpfs".to_owned(), "/tmp".to_owned()]);
    }
    args.extend(["-v".to_owned(), format!("{mount}:{}:rw", config.workdir)]);
    args.extend(["-w".to_owned(), config.workdir.clone()]);

    let mut env = BTreeMap::new();
    push_env(&mut args, &mut env, &config.env, reserved_env)?;

    args.push(image.to_owned());
    args.extend(config.keepalive.iter().cloned());
    Ok(DockerInvocation { args, env })
}

/// What to run inside the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecRequest<'a> {
    /// Container name.
    pub container: &'a str,
    /// Absolute container working directory.
    pub workdir: &'a str,
    /// Keep stdin open (`-i`).
    pub interactive: bool,
    /// Variables for the command.
    pub env: &'a BTreeMap<String, String>,
    /// Program and arguments, passed verbatim.
    pub command: &'a [String],
}

/// `docker exec [-i] -w DIR [-e NAME ...] CONTAINER COMMAND...`.
///
/// Everything after the container name belongs to the command; the docker CLI
/// stops option parsing there, so a command element beginning with `-` is not
/// an option.
pub fn exec(request: &ExecRequest<'_>, reserved_env: &[String]) -> Result<DockerInvocation> {
    validate_name("container name", request.container)?;
    validate_container_path("working directory", request.workdir)?;
    if request.command.is_empty() || request.command.iter().any(|a| a.contains('\0')) {
        return Err(invalid("command", ""));
    }
    let mut args = vec!["exec".to_owned()];
    if request.interactive {
        args.push("-i".to_owned());
    }
    args.extend(["-w".to_owned(), request.workdir.to_owned()]);
    let mut env = BTreeMap::new();
    push_env(&mut args, &mut env, request.env, reserved_env)?;
    args.push(request.container.to_owned());
    args.extend(request.command.iter().cloned());
    Ok(DockerInvocation { args, env })
}

/// `docker rm -f NAME`.
pub fn remove(container: &str) -> Result<DockerInvocation> {
    validate_name("container name", container)?;
    Ok(DockerInvocation {
        args: vec!["rm".to_owned(), "-f".to_owned(), container.to_owned()],
        env: BTreeMap::new(),
    })
}

/// `docker inspect --format {{.State.Running}} NAME`.
pub fn inspect_running(container: &str) -> Result<DockerInvocation> {
    validate_name("container name", container)?;
    Ok(DockerInvocation {
        args: vec![
            "inspect".to_owned(),
            "--format".to_owned(),
            "{{.State.Running}}".to_owned(),
            container.to_owned(),
        ],
        env: BTreeMap::new(),
    })
}

/// `docker ps -aq --filter label=...`: list containers created by craft,
/// optionally only those of one executor.
pub fn list_orphans(executor: Option<&ExecutorId>) -> DockerInvocation {
    let filter = executor.map_or_else(
        || format!("label={LABEL_MANAGED}=true"),
        |id| format!("label={}", executor_label(id)),
    );
    DockerInvocation {
        args: vec![
            "ps".to_owned(),
            "-aq".to_owned(),
            "--filter".to_owned(),
            filter,
        ],
        env: BTreeMap::new(),
    }
}

/// `docker rm -f ID...` for container ids returned by [`list_orphans`].
pub fn remove_many(ids: &[String]) -> Result<DockerInvocation> {
    let mut args = vec!["rm".to_owned(), "-f".to_owned()];
    for id in ids {
        // Ids come from the CLI, but are still validated before reuse.
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(invalid("container id", id));
        }
        args.push(id.clone());
    }
    Ok(DockerInvocation {
        args,
        env: BTreeMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> ExecutorId {
        ExecutorId::new()
    }

    fn cfg() -> ContainerConfig {
        ContainerConfig::new("alpine:3.20")
    }

    fn run(config: &ContainerConfig) -> Result<DockerInvocation> {
        run_container(config, &id(), Path::new("/home/u/ws"), &config.image, &[])
    }

    fn pos(args: &[String], needle: &str) -> usize {
        args.iter()
            .position(|a| a == needle)
            .unwrap_or_else(|| panic!("`{needle}` missing from {args:?}"))
    }

    fn has_pair(args: &[String], a: &str, b: &str) -> bool {
        args.windows(2).any(|w| w[0] == a && w[1] == b)
    }

    #[test]
    fn default_run_has_hardening_and_required_flags() {
        let executor = id();
        let inv = run_container(
            &cfg(),
            &executor,
            Path::new("/home/u/ws"),
            "alpine:3.20",
            &[],
        )
        .unwrap();
        let a = &inv.args;
        assert_eq!(&a[..3], ["run", "-d", "--name"]);
        assert_eq!(a[3], format!("craft-{executor}"));
        assert!(has_pair(
            a,
            "--label",
            &format!("craft.executor={executor}")
        ));
        assert!(has_pair(a, "--label", "craft.managed=true"));
        assert!(a.contains(&"--init".to_owned()));
        assert!(has_pair(a, "--network", "bridge"));
        assert!(has_pair(a, "--cap-drop", "ALL"));
        assert!(has_pair(a, "--security-opt", "no-new-privileges"));
        assert!(has_pair(a, "-v", "/home/u/ws:/workspace:rw"));
        assert!(has_pair(a, "-w", "/workspace"));
        assert!(!a.contains(&"--read-only".to_owned()));
        assert!(!a.contains(&"--memory".to_owned()));
        assert!(!a.contains(&"--cpus".to_owned()));
        assert!(!a.contains(&"--pids-limit".to_owned()));
        assert!(!a.contains(&"--user".to_owned()));
        assert!(inv.env.is_empty());
        // Image last before the keep-alive command; options before the image.
        let image = pos(a, "alpine:3.20");
        assert_eq!(a[image + 1..], ["tail", "-f", "/dev/null"]);
        for flag in ["--name", "--label", "--network", "--cap-drop", "-v", "-w"] {
            assert!(pos(a, flag) < image, "{flag} must precede the image");
        }
    }

    #[test]
    fn every_optional_flag_appears_when_configured() {
        let mut c = cfg();
        c.memory = Some("512m".into());
        c.cpus = Some(1.5);
        c.pids_limit = Some(128);
        c.network = NetworkMode::None;
        c.user = Some("1000:1000".into());
        c.read_only_rootfs = true;
        c.init = false;
        c.cap_drop_all = false;
        c.no_new_privileges = false;
        let a = run(&c).unwrap().args;
        assert!(has_pair(&a, "--memory", "512m"));
        assert!(has_pair(&a, "--cpus", "1.5"));
        assert!(has_pair(&a, "--pids-limit", "128"));
        assert!(has_pair(&a, "--network", "none"));
        assert!(has_pair(&a, "--user", "1000:1000"));
        assert!(a.contains(&"--read-only".to_owned()));
        assert!(has_pair(&a, "--tmpfs", "/tmp"));
        assert!(!a.contains(&"--init".to_owned()));
        assert!(!a.contains(&"--cap-drop".to_owned()));
        assert!(!a.contains(&"--security-opt".to_owned()));
        assert!(c.has_resource_limits());
    }

    #[test]
    fn network_modes() {
        for (mode, expected) in [
            (NetworkMode::Bridge, "bridge"),
            (NetworkMode::Host, "host"),
            (NetworkMode::None, "none"),
            (NetworkMode::Named("my-net_1.x".into()), "my-net_1.x"),
        ] {
            let mut c = cfg();
            c.network = mode;
            assert!(has_pair(&run(&c).unwrap().args, "--network", expected));
        }
    }

    #[test]
    fn hostile_values_are_rejected_not_passed_through() {
        for image in [
            "--privileged",
            "-v",
            "alpine --privileged",
            "alpine;rm -rf /",
            "alpine\n--privileged",
            "$(id)",
            "`id`",
            "",
            "a b",
            "alpine'x",
            "/abs",
        ] {
            let mut c = cfg();
            c.image = image.into();
            assert!(run(&c).is_err(), "image {image:?} must be rejected");
        }
        for net in [
            "--privileged",
            "host --x",
            "a:b",
            "container:other",
            "",
            "-x",
            "a;b",
            "a b",
        ] {
            let mut c = cfg();
            c.network = NetworkMode::Named(net.into());
            assert!(run(&c).is_err(), "network {net:?}");
        }
        for user in ["-u", "root --privileged", "a b", "", "$(id)", "root\n"] {
            let mut c = cfg();
            c.user = Some(user.into());
            assert!(run(&c).is_err(), "user {user:?}");
        }
        for mem in ["", "m", "512 m", "--x", "5x", "1e9", "512mm", "-1"] {
            let mut c = cfg();
            c.memory = Some(mem.into());
            assert!(run(&c).is_err(), "memory {mem:?}");
        }
        for cpus in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut c = cfg();
            c.cpus = Some(cpus);
            assert!(run(&c).is_err(), "cpus {cpus}");
        }
        let mut c = cfg();
        c.pids_limit = Some(0);
        assert!(run(&c).is_err());
        let mut c = cfg();
        c.workdir = "relative".into();
        assert!(run(&c).is_err());
        let mut c = cfg();
        c.keepalive = vec![];
        assert!(run(&c).is_err());
    }

    #[test]
    fn mount_paths_cannot_inject_volume_options() {
        for path in [
            "/ws:/etc:rw",
            "/ws,readonly",
            "/ws\"x",
            "/ws'x",
            "/ws\nx",
            "/ws\0x",
            "relative/ws",
            "",
        ] {
            let c = cfg();
            let r = run_container(&c, &id(), Path::new(path), "alpine:3.20", &[]);
            assert!(r.is_err(), "mount {path:?}");
        }
        // Spaces and unicode are fine: still exactly one argv element.
        let inv = run_container(
            &cfg(),
            &id(),
            Path::new("/home/my user/ws é"),
            "alpine:3.20",
            &[],
        )
        .unwrap();
        assert!(has_pair(
            &inv.args,
            "-v",
            "/home/my user/ws é:/workspace:rw"
        ));
    }

    #[test]
    fn env_values_stay_out_of_argv() {
        let mut c = cfg();
        c.env.insert("API_TOKEN".into(), "dummy-token-value".into());
        c.env.insert("PLAIN".into(), "x y; $(id)".into());
        let inv = run(&c).unwrap();
        assert!(has_pair(&inv.args, "-e", "API_TOKEN"));
        assert!(has_pair(&inv.args, "-e", "PLAIN"));
        let joined = inv.args.join("\u{1}");
        assert!(!joined.contains("dummy-token-value"));
        assert!(!joined.contains("$(id)"));
        assert_eq!(
            inv.env.get("API_TOKEN").map(String::as_str),
            Some("dummy-token-value")
        );
        assert_eq!(inv.env.get("PLAIN").map(String::as_str), Some("x y; $(id)"));
    }

    #[test]
    fn env_names_are_validated() {
        for name in ["", "1A", "A-B", "A B", "A=B", "-e", "A\n", "A;B", "$(id)"] {
            let mut c = cfg();
            c.env.insert(name.into(), "v".into());
            assert!(run(&c).is_err(), "name {name:?}");
        }
        let mut c = cfg();
        c.env.insert("OK".into(), "a\0b".into());
        assert!(run(&c).is_err());
    }

    #[test]
    fn reserved_names_are_inlined_because_the_client_needs_them() {
        let mut c = cfg();
        c.env.insert("PATH".into(), "/custom/bin".into());
        c.env.insert("OTHER".into(), "1".into());
        let inv =
            run_container(&c, &id(), Path::new("/ws"), "alpine:3.20", &["PATH".into()]).unwrap();
        assert!(has_pair(&inv.args, "-e", "PATH=/custom/bin"));
        assert!(has_pair(&inv.args, "-e", "OTHER"));
        assert!(!inv.env.contains_key("PATH"));
        assert!(inv.env.contains_key("OTHER"));
    }

    #[test]
    fn exec_keeps_every_command_element_whole() {
        let env: BTreeMap<String, String> = [("A".to_owned(), "1".to_owned())].into();
        let command: Vec<String> = [
            "sh",
            "-c",
            "echo $(id); rm -rf / && `x`",
            "--privileged",
            "-e",
            "a b",
            "'q'",
            "\"d\"",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        let inv = exec(
            &ExecRequest {
                container: "craft-exe_01",
                workdir: "/workspace/sub dir",
                interactive: true,
                env: &env,
                command: &command,
            },
            &[],
        )
        .unwrap();
        let a = &inv.args;
        assert_eq!(a[0], "exec");
        assert_eq!(a[1], "-i");
        assert!(has_pair(a, "-w", "/workspace/sub dir"));
        assert!(has_pair(a, "-e", "A"));
        let c = pos(a, "craft-exe_01");
        assert_eq!(a[c + 1..], command[..]);
        // No option appears after the container name except as part of the command.
        assert!(a[..c].iter().filter(|x| x.starts_with('-')).count() == 3);
    }

    #[test]
    fn exec_without_stdin_and_env() {
        let env = BTreeMap::new();
        let inv = exec(
            &ExecRequest {
                container: "c1",
                workdir: "/w",
                interactive: false,
                env: &env,
                command: &["true".to_owned()],
            },
            &[],
        )
        .unwrap();
        assert_eq!(inv.args, ["exec", "-w", "/w", "c1", "true"]);
    }

    #[test]
    fn exec_rejects_bad_container_workdir_command_and_env() {
        let env = BTreeMap::new();
        let req = |container, workdir, command: &'static [String]| {
            exec(
                &ExecRequest {
                    container,
                    workdir,
                    interactive: false,
                    env: &env,
                    command,
                },
                &[],
            )
        };
        assert!(req("--rm", "/w", &[]).is_err());
        assert!(req("c1;x", "/w", &[]).is_err());
        assert!(req("c1", "w", &[]).is_err());
        assert!(req("c1", "/w", &[]).is_err());
        assert!(req("c1", "/w\n", &[]).is_err());
        let bad: BTreeMap<String, String> = [("A B".to_owned(), "1".to_owned())].into();
        assert!(
            exec(
                &ExecRequest {
                    container: "c1",
                    workdir: "/w",
                    interactive: false,
                    env: &bad,
                    command: &["x".to_owned()],
                },
                &[]
            )
            .is_err()
        );
    }

    #[test]
    fn rm_inspect_and_orphan_listing() {
        assert_eq!(remove("c1").unwrap().args, ["rm", "-f", "c1"]);
        assert!(remove("-f").is_err());
        assert!(remove("a b").is_err());
        assert_eq!(
            inspect_running("c1").unwrap().args,
            ["inspect", "--format", "{{.State.Running}}", "c1"]
        );
        let executor = id();
        assert_eq!(
            list_orphans(Some(&executor)).args,
            [
                "ps",
                "-aq",
                "--filter",
                &format!("label=craft.executor={executor}")
            ]
        );
        assert_eq!(
            list_orphans(None).args,
            ["ps", "-aq", "--filter", "label=craft.managed=true"]
        );
        assert_eq!(
            remove_many(&["abc123".into(), "def456".into()])
                .unwrap()
                .args,
            ["rm", "-f", "abc123", "def456"]
        );
        assert!(remove_many(&["--all".into()]).is_err());
        assert!(remove_many(&["a b".into()]).is_err());
    }

    #[test]
    fn container_name_is_valid_and_deterministic() {
        let executor = id();
        let n = container_name(&executor);
        assert_eq!(n, container_name(&executor));
        validate_name("name", &n).unwrap();
        assert!(n.starts_with("craft-exe_"));
    }
}
