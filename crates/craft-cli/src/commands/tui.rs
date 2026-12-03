//! `craft` with no command: connect and hand the client to the terminal UI.
//!
//! Launch flags pick what the TUI opens: `--continue` the latest session of
//! the current directory's workspace, `--resume <id>` that session,
//! `--resume` alone the session picker. `--model` and the tool lists are
//! applied to the chosen session (`session.update`) before the TUI starts.

use craft_config::{CraftConfig, TuiSettings};
use craft_tui::commands::keybindings::KeybindingOverride;
use craft_tui::navigation::routes;
use craft_tui::themes::ThemeSpec;
use craft_tui::{
    ConfigIssue, Entry, NavigationSnapshot, Registries, TuiConfig, TuiError, TuiOptions,
};

use super::launch;
use crate::cli::{AgentsArgs, LaunchArgs};
use crate::connect::{self, ClientProfile, ConnectionKind};
use crate::context::Ctx;
use crate::error::{CliError, DAEMON_START_HINT, ExitCode};

/// Maps the `[tui]` section of the configuration onto the TUI's plain
/// configuration struct. The TUI reads no files itself; unset keys keep its
/// defaults. `--no-color` forces colour off.
#[must_use]
pub fn tui_config(settings: &TuiSettings, no_color: bool) -> TuiConfig {
    let mut config = TuiConfig::default();
    config.theme.clone_from(&settings.theme);
    config.animations.clone_from(&settings.animations);
    config.reduced_motion = settings.reduced_motion.unwrap_or(false);
    config.mouse = settings.mouse;
    config.editor_mode.clone_from(&settings.editor_mode);
    config.left_opens_hub = settings.left_opens_hub;
    config.hub_refresh_secs = settings.hub_refresh_secs;
    // `tui.hub_pins` is no longer read: pins are the principal's hub
    // preferences on the daemon (`hub.preferences.*`), shared by every client.
    config.bell = settings.bell.unwrap_or(false);
    config.status_line.clone_from(&settings.status_line);
    config.default_screen.clone_from(&settings.default_screen);
    config.ascii = settings.ascii;
    config.color = if no_color {
        Some(false)
    } else {
        settings.color
    };
    config.toast_secs = settings.toast_secs;
    config.refresh_secs = settings.refresh_secs;
    config.markdown = settings.markdown;
    config.syntax_highlighting = settings.syntax_highlighting;
    config.expand_tool_output = settings.expand_tool_output;
    config.tool_preview_lines = settings.tool_preview_lines;
    config.text_measure = settings.text_measure;
    config.composer_max_rows = settings.composer_max_rows;
    config.paste_collapse_lines = settings.paste_collapse_lines;
    config.alternate_screen = settings.alternate_screen;
    config.keyboard_enhancement = settings.keyboard_enhancement;
    config.keybindings = settings
        .keybindings
        .iter()
        .map(|binding| KeybindingOverride {
            scope: binding.scope.clone(),
            chord: binding.chord.clone(),
            command: binding.command.clone(),
        })
        .collect();
    config.custom_themes = settings
        .themes
        .iter()
        .map(|theme| ThemeSpec {
            id: theme.id.clone(),
            base: theme.base.clone(),
            tokens: theme.tokens.clone(),
        })
        .collect();
    config
}

/// The problems the TUI will find in `config` (the same validation it runs
/// at start-up), with each field named as it is written in the
/// configuration file (`tui.<field>`).
#[must_use]
pub fn tui_config_issues(config: &TuiConfig) -> Vec<ConfigIssue> {
    Registries::builtin()
        .apply_config(config)
        .issues
        .into_iter()
        .map(|issue| ConfigIssue::new(file_key(&issue.field), issue.problem))
        .collect()
}

/// `custom_themes[0]` is written `tui.themes[0]` in the file; every other
/// field keeps its name under `tui.`.
fn file_key(field: &str) -> String {
    match field.strip_prefix("custom_themes") {
        Some(rest) => format!("tui.themes{rest}"),
        None => format!("tui.{field}"),
    }
}

/// The options handed to the TUI, built from the configuration in effect.
/// Problems are printed (stderr) before the terminal is taken over; the TUI
/// shows them again as notifications and uses its defaults for them.
fn tui_options(ctx: &mut Ctx, config: &CraftConfig) -> TuiOptions {
    let tui = tui_config(&config.tui, ctx.global.no_color);
    for issue in tui_config_issues(&tui) {
        ctx.out.note(&format!("warning: {issue}"));
    }
    let options = TuiOptions::default().with_config(tui);
    match ctx.session_profile() {
        Some(profile) => options.with_session_profile(profile),
        None => options,
    }
}

/// Connects and runs the TUI. Without a running daemon the exact command to
/// start one is printed (exit 3); the CLI never starts a daemon implicitly.
pub async fn run(ctx: &mut Ctx) -> Result<(), CliError> {
    run_with(ctx, &LaunchArgs::default()).await
}

/// `craft agents`: the terminal UI opened on the agent hub instead of a
/// conversation (`Esc` at the hub's root leaves; sessions keep running).
/// `--workspace <path>` scopes the hub to that directory tree (the feed's
/// `workspace_path_prefix`).
pub async fn run_agents(ctx: &mut Ctx, args: &AgentsArgs) -> Result<(), CliError> {
    let scope = args.workspace.as_deref().map(hub_scope).transpose()?;
    run_entry_with(ctx, &LaunchArgs::default(), Entry::Agents, scope).await
}

/// The absolute form of a `--workspace` path, resolved like the daemon
/// stores working directories (symlinks resolved when the path exists).
fn hub_scope(path: &std::path::Path) -> Result<String, CliError> {
    let absolute = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .map_err(|error| {
            CliError::usage(format!(
                "--workspace {}: cannot resolve the path ({error})",
                path.display()
            ))
        })?;
    absolute.to_str().map(str::to_owned).ok_or_else(|| {
        CliError::usage(format!(
            "--workspace {}: the path is not valid UTF-8",
            path.display()
        ))
    })
}

/// Rejects launch flags that need a session when none is chosen.
fn check_launch(launch: &LaunchArgs) -> Result<(), CliError> {
    if launch.prompt.is_some() {
        return Err(CliError::usage(
            "an initial prompt for the terminal UI is not supported yet; run one headless turn \
             with: craft -p \"<prompt>\"",
        ));
    }
    let picks_session = launch.continue_session || launch.resume_id().is_some();
    let needs_session = launch.model.is_some()
        || !launch.tools.is_empty()
        || !launch.disallowed_tools.is_empty()
        || launch.workspace.is_some();
    if needs_session && !picks_session {
        return Err(CliError::usage(
            "--model, --tools, --disallowedTools and --workspace apply to a session: add \
             --continue or --resume <id> (or use -p)",
        ));
    }
    Ok(())
}

/// Connects, resolves the launch flags and runs the TUI.
pub async fn run_with(ctx: &mut Ctx, launch: &LaunchArgs) -> Result<(), CliError> {
    run_entry(ctx, launch, Entry::Conversation).await
}

async fn run_entry(ctx: &mut Ctx, launch: &LaunchArgs, entry: Entry) -> Result<(), CliError> {
    run_entry_with(ctx, launch, entry, None).await
}

async fn run_entry_with(
    ctx: &mut Ctx,
    launch: &LaunchArgs,
    entry: Entry,
    hub_scope: Option<String>,
) -> Result<(), CliError> {
    check_launch(launch)?;
    let config = ctx.config_or_default();
    let (client, _) = connect::connect_with(ctx, ConnectionKind::Streaming, ClientProfile::tui())
        .await
        .map_err(|mut error| {
            if error.code == ExitCode::Connection {
                error.hint = Some(DAEMON_START_HINT.to_owned());
            }
            error
        })?;
    let mut options = tui_options(ctx, &config).with_entry(entry);
    if let Some(path) = hub_scope {
        options = options.with_hub_workspace(path);
    }
    let opened = if let Some(id) = launch.resume_id() {
        match launch::resume_target(&client, id).await {
            Ok(session) => Some(session),
            Err(error) => {
                client.close().await;
                return Err(error);
            }
        }
    } else if launch.continue_session {
        match launch::continue_target(ctx, &client, launch).await {
            Ok(session) => Some(session),
            Err(error) => {
                client.close().await;
                return Err(error);
            }
        }
    } else {
        None
    };
    match opened {
        Some(session) => {
            let session = match launch::apply_overrides(&client, launch, session).await {
                Ok(session) => session,
                Err(error) => {
                    client.close().await;
                    return Err(error);
                }
            };
            options = options.with_open_session(session.id.to_string());
        }
        None if launch.resume.is_some() => {
            options = options.with_restore(NavigationSnapshot {
                route: routes::SESSIONS.to_owned(),
                session: None,
            });
        }
        None => {}
    }
    match craft_tui::run(client, options).await {
        Ok(()) => Ok(()),
        Err(TuiError::Client(error)) => Err(error.into()),
        Err(error) => Err(CliError::generic(error.to_string())
            .with_hint("every TUI feature is also available as a command; see: craft --help")),
    }
}

#[cfg(test)]
mod tests {
    use craft_config::{TuiKeybinding, TuiTheme};

    use super::*;

    #[test]
    fn unset_settings_keep_the_tui_defaults() {
        let mapped = tui_config(&TuiSettings::default(), false);
        assert_eq!(mapped, TuiConfig::default());
        assert!(tui_config_issues(&mapped).is_empty());
    }

    #[test]
    fn every_setting_is_mapped() {
        let settings = TuiSettings {
            theme: Some("light".into()),
            animations: Some("reduced".into()),
            reduced_motion: Some(true),
            mouse: Some(true),
            bell: Some(true),
            status_line: Some(vec!["state".into(), "model".into()]),
            default_screen: Some("conversation".into()),
            ascii: Some(true),
            color: Some(true),
            toast_secs: Some(9),
            refresh_secs: Some(30),
            markdown: Some(false),
            syntax_highlighting: Some(false),
            expand_tool_output: Some(true),
            tool_preview_lines: Some(7),
            text_measure: Some(120),
            composer_max_rows: Some(6),
            paste_collapse_lines: Some(20),
            alternate_screen: Some(false),
            keyboard_enhancement: Some(false),
            editor_mode: Some("vim".into()),
            left_opens_hub: Some(false),
            hub_refresh_secs: Some(5),
            hub_pins: vec!["ses_00000000-0000-7000-8000-000000000000".into()],
            keybindings: vec![TuiKeybinding {
                scope: "component:composer".into(),
                chord: "ctrl+enter".into(),
                command: "composer.submit".into(),
            }],
            themes: vec![TuiTheme {
                id: "mine".into(),
                base: Some("light".into()),
                tokens: [("accent".to_owned(), "fg=#ff8800 bold".to_owned())].into(),
            }],
        };
        let mapped = tui_config(&settings, false);
        assert_eq!(mapped.theme.as_deref(), Some("light"));
        assert_eq!(mapped.animations.as_deref(), Some("reduced"));
        assert!(mapped.reduced_motion && mapped.bell);
        assert_eq!(mapped.mouse, Some(true));
        assert_eq!(mapped.editor_mode.as_deref(), Some("vim"));
        assert_eq!(
            (mapped.left_opens_hub, mapped.hub_refresh_secs),
            (Some(false), Some(5))
        );
        assert_eq!(
            mapped.status_line,
            Some(vec!["state".to_owned(), "model".to_owned()])
        );
        assert_eq!(mapped.default_screen.as_deref(), Some("conversation"));
        assert_eq!((mapped.ascii, mapped.color), (Some(true), Some(true)));
        assert_eq!(
            (mapped.toast_secs, mapped.refresh_secs),
            (Some(9), Some(30))
        );
        assert_eq!(
            (
                mapped.markdown,
                mapped.syntax_highlighting,
                mapped.expand_tool_output
            ),
            (Some(false), Some(false), Some(true))
        );
        assert_eq!(
            (
                mapped.tool_preview_lines,
                mapped.text_measure,
                mapped.composer_max_rows,
                mapped.paste_collapse_lines
            ),
            (Some(7), Some(120), Some(6), Some(20))
        );
        assert_eq!(
            (mapped.alternate_screen, mapped.keyboard_enhancement),
            (Some(false), Some(false))
        );
        assert_eq!(mapped.keybindings.len(), 1);
        assert_eq!(mapped.keybindings[0].command, "composer.submit");
        assert_eq!(mapped.custom_themes[0].id, "mine");
        assert_eq!(mapped.custom_themes[0].tokens["accent"], "fg=#ff8800 bold");
        let issues = tui_config_issues(&mapped);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn no_color_wins_over_the_configuration() {
        let settings = TuiSettings {
            color: Some(true),
            ..TuiSettings::default()
        };
        assert_eq!(tui_config(&settings, true).color, Some(false));
    }

    #[test]
    fn invalid_values_are_reported_with_their_configuration_key() {
        let settings = TuiSettings {
            theme: Some("neon".into()),
            animations: Some("wild".into()),
            status_line: Some(vec!["state".into(), "weather".into()]),
            toast_secs: Some(0),
            keybindings: vec![TuiKeybinding {
                scope: "component:composer".into(),
                chord: "ctrl+".into(),
                command: "composer.submit".into(),
            }],
            themes: vec![TuiTheme {
                id: "bad".into(),
                base: Some("nope".into()),
                tokens: Default::default(),
            }],
            ..TuiSettings::default()
        };
        let issues = tui_config_issues(&tui_config(&settings, false));
        let fields: Vec<&str> = issues.iter().map(|i| i.field.as_str()).collect();
        for expected in [
            "tui.theme",
            "tui.animations",
            "tui.status_line[1]",
            "tui.toast_secs",
            "tui.themes[0]",
            "tui.keybindings[0].chord",
        ] {
            assert!(
                fields.contains(&expected),
                "no issue for {expected}: {issues:?}"
            );
        }
        assert!(issues.iter().all(|i| !i.problem.is_empty()));
    }
}
