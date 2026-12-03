//! Per-user service definitions: a systemd user unit (Linux) or a launchd
//! agent (macOS).
//!
//! `craft daemon install` only writes the definition and prints the commands
//! that enable it. It never needs root, never enables, starts or stops
//! anything, and never overwrites a definition that differs from the one it
//! would write. The service runs `craft daemon start --foreground`, so the
//! pid file, stale-file handling and ownership checks are the same as for a
//! manual start.

use std::path::{Path, PathBuf};

/// Service managers the CLI can write a definition for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceManager {
    /// systemd user units (`systemctl --user`).
    Systemd,
    /// launchd user agents.
    Launchd,
    /// No supported manager (Windows and other platforms).
    Unsupported,
}

impl ServiceManager {
    /// The manager of the platform this executable was built for.
    #[must_use]
    pub fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Systemd
        } else if cfg!(target_os = "macos") {
            Self::Launchd
        } else {
            Self::Unsupported
        }
    }

    /// Stable name used in output.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Launchd => "launchd",
            Self::Unsupported => "unsupported",
        }
    }
}

/// The systemd unit name.
pub const SYSTEMD_UNIT: &str = "craft.service";
/// The launchd label.
pub const LAUNCHD_LABEL: &str = "dev.craft.daemon";

/// What the service runs and with which environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    /// The `craft` executable.
    pub craft_exe: PathBuf,
    /// Daemon executable to pass as `--daemon-bin`, when not the default.
    pub daemon_bin: Option<PathBuf>,
    /// Environment of the service (the resolved `CRAFT_*_DIR` directories).
    pub environment: Vec<(String, String)>,
}

impl ServiceSpec {
    fn arguments(&self) -> Vec<String> {
        let mut args = vec![
            self.craft_exe.display().to_string(),
            "daemon".to_owned(),
            "start".to_owned(),
            "--foreground".to_owned(),
        ];
        if let Some(bin) = &self.daemon_bin {
            args.push("--daemon-bin".to_owned());
            args.push(bin.display().to_string());
        }
        args
    }
}

/// Where the definition lives, from the user's environment. `None` when the
/// manager is unsupported or neither variable is set.
#[must_use]
pub fn definition_path(
    manager: ServiceManager,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    match manager {
        ServiceManager::Systemd => {
            let base = match xdg_config_home.filter(|v| Path::new(v).is_absolute()) {
                Some(xdg) => PathBuf::from(xdg),
                None => PathBuf::from(home?).join(".config"),
            };
            Some(base.join("systemd").join("user").join(SYSTEMD_UNIT))
        }
        ServiceManager::Launchd => Some(
            PathBuf::from(home?)
                .join("Library")
                .join("LaunchAgents")
                .join(format!("{LAUNCHD_LABEL}.plist")),
        ),
        ServiceManager::Unsupported => None,
    }
}

/// Quotes one word for a systemd command line or `Environment=` value.
fn systemd_quote(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 2);
    out.push('"');
    for c in word.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            // `%` introduces specifiers and `$` variable expansion.
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The systemd user unit.
#[must_use]
pub fn systemd_unit(spec: &ServiceSpec) -> String {
    let exec: Vec<String> = spec.arguments().iter().map(|a| systemd_quote(a)).collect();
    let mut unit = String::from(
        "# Written by `craft daemon install`. Remove with `craft daemon uninstall`.\n\
         [Unit]\n\
         Description=craft coding-agent daemon\n\
         Documentation=https://example.invalid/craft\n\n\
         [Service]\n\
         Type=simple\n",
    );
    unit.push_str(&format!("ExecStart={}\n", exec.join(" ")));
    for (key, value) in &spec.environment {
        unit.push_str(&format!(
            "Environment={}\n",
            systemd_quote(&format!("{key}={value}"))
        ));
    }
    unit.push_str(
        "Restart=on-failure\n\
         RestartSec=2\n\
         # SIGTERM goes to `craft`, which forwards it to the daemon and waits.\n\
         KillMode=mixed\n\
         TimeoutStopSec=45\n\n\
         [Install]\n\
         WantedBy=default.target\n",
    );
    unit
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The launchd agent property list.
#[must_use]
pub fn launchd_plist(spec: &ServiceSpec) -> String {
    let mut plist = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <!-- Written by `craft daemon install`. Remove with `craft daemon uninstall`. -->\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    plist.push_str(&format!(
        "  <key>Label</key>\n  <string>{LAUNCHD_LABEL}</string>\n"
    ));
    plist.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for arg in spec.arguments() {
        plist.push_str(&format!("    <string>{}</string>\n", xml_escape(&arg)));
    }
    plist.push_str("  </array>\n");
    if !spec.environment.is_empty() {
        plist.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        for (key, value) in &spec.environment {
            plist.push_str(&format!(
                "    <key>{}</key>\n    <string>{}</string>\n",
                xml_escape(key),
                xml_escape(value)
            ));
        }
        plist.push_str("  </dict>\n");
    }
    plist.push_str(
        "  <key>RunAtLoad</key>\n  <true/>\n\
         \x20 <key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>\n\
         \x20 <key>ProcessType</key>\n  <string>Background</string>\n\
         </dict>\n</plist>\n",
    );
    plist
}

/// The definition for `manager`, or `None` when unsupported.
#[must_use]
pub fn definition(manager: ServiceManager, spec: &ServiceSpec) -> Option<String> {
    match manager {
        ServiceManager::Systemd => Some(systemd_unit(spec)),
        ServiceManager::Launchd => Some(launchd_plist(spec)),
        ServiceManager::Unsupported => None,
    }
}

/// The commands the user runs after `install` (never run by the CLI).
#[must_use]
pub fn enable_steps(manager: ServiceManager, path: &Path) -> Vec<String> {
    match manager {
        ServiceManager::Systemd => vec![
            "systemctl --user daemon-reload".to_owned(),
            format!("systemctl --user enable --now {SYSTEMD_UNIT}"),
            "loginctl enable-linger \"$USER\"   # optional: keep it running after logout"
                .to_owned(),
        ],
        ServiceManager::Launchd => vec![format!(
            "launchctl bootstrap gui/$(id -u) {}",
            path.display()
        )],
        ServiceManager::Unsupported => unsupported_steps(),
    }
}

/// The commands the user runs before `uninstall` removes the definition.
#[must_use]
pub fn disable_steps(manager: ServiceManager, path: &Path) -> Vec<String> {
    match manager {
        ServiceManager::Systemd => vec![
            format!("systemctl --user disable --now {SYSTEMD_UNIT}"),
            "systemctl --user daemon-reload".to_owned(),
        ],
        ServiceManager::Launchd => {
            vec![format!("launchctl bootout gui/$(id -u) {}", path.display())]
        }
        ServiceManager::Unsupported => unsupported_steps(),
    }
}

fn unsupported_steps() -> Vec<String> {
    vec![
        "no per-user service manager is supported on this platform".to_owned(),
        "run `craft daemon start` at login, for example from Task Scheduler on Windows".to_owned(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> ServiceSpec {
        ServiceSpec {
            craft_exe: PathBuf::from("/opt/my tools/craft"),
            daemon_bin: Some(PathBuf::from("/opt/craft-daemon")),
            environment: vec![("CRAFT_DATA_DIR".into(), "/data/100% \"mine\"".into())],
        }
    }

    #[test]
    fn systemd_unit_quotes_and_runs_in_foreground() {
        let unit = systemd_unit(&spec());
        assert!(unit.contains(
            "ExecStart=\"/opt/my tools/craft\" \"daemon\" \"start\" \"--foreground\" \
             \"--daemon-bin\" \"/opt/craft-daemon\"\n"
        ));
        assert!(unit.contains("Environment=\"CRAFT_DATA_DIR=/data/100%% \\\"mine\\\"\"\n"));
        assert!(unit.contains("WantedBy=default.target"));
        assert!(
            !unit.contains("User="),
            "a user unit never names a user or needs root"
        );
    }

    #[test]
    fn launchd_plist_escapes_xml() {
        let mut s = spec();
        s.environment = vec![("A&B".into(), "<v>".into())];
        let plist = launchd_plist(&s);
        assert!(plist.contains("<string>dev.craft.daemon</string>"));
        assert!(plist.contains("<string>/opt/my tools/craft</string>"));
        assert!(plist.contains("<key>A&amp;B</key>"));
        assert!(plist.contains("<string>&lt;v&gt;</string>"));
        assert!(plist.trim_end().ends_with("</plist>"));
    }

    #[test]
    fn definition_paths_follow_the_environment() {
        assert_eq!(
            definition_path(ServiceManager::Systemd, Some("/xdg"), Some("/home/u")),
            Some(PathBuf::from("/xdg/systemd/user/craft.service"))
        );
        assert_eq!(
            definition_path(ServiceManager::Systemd, Some("relative"), Some("/home/u")),
            Some(PathBuf::from("/home/u/.config/systemd/user/craft.service"))
        );
        assert_eq!(
            definition_path(ServiceManager::Launchd, None, Some("/Users/u")),
            Some(PathBuf::from(
                "/Users/u/Library/LaunchAgents/dev.craft.daemon.plist"
            ))
        );
        assert_eq!(definition_path(ServiceManager::Systemd, None, None), None);
        assert_eq!(
            definition_path(ServiceManager::Unsupported, None, Some("/h")),
            None
        );
        assert!(definition(ServiceManager::Unsupported, &spec()).is_none());
    }

    #[test]
    fn steps_never_use_sudo() {
        for manager in [ServiceManager::Systemd, ServiceManager::Launchd] {
            let path = PathBuf::from("/p/unit");
            for step in enable_steps(manager, &path)
                .iter()
                .chain(&disable_steps(manager, &path))
            {
                assert!(!step.contains("sudo"), "{step}");
            }
        }
    }
}
