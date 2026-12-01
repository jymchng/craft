//! The registries of one TUI instance, assembled once at start-up.
//!
//! [`Registries`] bundles the navigation, screen, command, keybinding and
//! theme registries plus the registered extensions. It is built by
//! [`Registries::builtin`], extended by [`Registries::register_extension`]
//! and customised by [`Registries::apply_config`]; after that it is
//! immutable: the dispatcher and the shell only read it.

use std::sync::Arc;

use super::config::{ConfigIssue, TuiConfig};
use crate::actions::TuiAction;
use crate::animation::AnimationMode;
use crate::layouts::status::Segment;
use crate::commands::keybindings::{
    BindingSource, KeyChord, KeyScope, Keybinding, KeybindingRegistry,
};
use crate::commands::{CommandCategory, CommandDefinition, CommandId, CommandRegistry, builtin};
use crate::extensions::{self, ExtensionGrant, RegisteredExtension, TuiExtension};
use crate::navigation::{NavigationRegistry, RouteContext, RouteError, RouteId};
use crate::screens::{self, Screen, ScreenRegistry};
use crate::themes::{ThemeId, ThemeRegistry};

/// Validated settings derived from a [`TuiConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppliedConfig {
    /// Theme to activate, if a valid one was configured.
    pub theme: Option<ThemeId>,
    /// Start route, if a valid one was configured.
    pub default_screen: Option<RouteId>,
    /// Toast lifetime in seconds, if valid.
    pub toast_secs: Option<i64>,
    /// Refresh interval in seconds, if valid.
    pub refresh_secs: Option<i64>,
    /// Status-line segments, if valid ones were configured.
    pub status_segments: Option<Vec<String>>,
    /// Output lines of a collapsed tool result, if valid.
    pub preview_lines: Option<u16>,
    /// Text measure, if valid.
    pub measure: Option<u16>,
    /// Composer row limit, if valid.
    pub composer_rows: Option<u16>,
    /// Paste collapse threshold, if valid.
    pub paste_lines: Option<u16>,
    /// Animation mode, if a valid one was configured.
    pub animations: Option<AnimationMode>,
    /// Everything that was rejected (safe defaults are used instead).
    pub issues: Vec<ConfigIssue>,
}

/// Every registry of a TUI instance.
#[derive(Debug, Clone, Default)]
pub struct Registries {
    /// Routes.
    pub navigation: NavigationRegistry,
    /// Screens by route.
    pub screens: ScreenRegistry,
    /// Commands.
    pub commands: CommandRegistry,
    /// Keybindings.
    pub keys: KeybindingRegistry,
    /// Themes.
    pub themes: ThemeRegistry,
    /// Registered extensions.
    pub extensions: Vec<RegisteredExtension>,
    /// Problems found while registering (duplicate ids, refused bindings,
    /// extension failures). Shown to the user at start-up.
    pub problems: Vec<String>,
}

impl Registries {
    /// The built-in commands, screens, keybindings and themes.
    #[must_use]
    pub fn builtin() -> Self {
        let mut registries = Self::default();
        let problems = builtin::register_commands(&mut registries.commands);
        registries.problems.extend(problems);
        for screen in screens::builtin() {
            if let Err(error) = registries.register_screen(screen) {
                registries.problems.push(error.to_string());
            }
        }
        builtin::register_keybindings(&mut registries.keys);
        registries
    }

    /// Registers a screen and its route. When the route is listed and no
    /// `nav.<route>` command exists yet, one is created (and bound to the
    /// route's shortcut), so a new screen is reachable from the keyboard and
    /// the command registry without touching any other code.
    ///
    /// # Errors
    ///
    /// [`RouteError`] when the route id is invalid or taken.
    pub fn register_screen(&mut self, screen: Arc<dyn Screen>) -> Result<(), RouteError> {
        let route = screen.route();
        let id = route.id.clone();
        self.navigation.register(route)?;
        self.screens.insert(id.clone(), screen);
        self.ensure_navigation_command(&id);
        Ok(())
    }

    /// Makes a registered route reachable: creates its `nav.<route>` command
    /// (unless one exists or the route is unlisted) and binds the route's
    /// default shortcut. Bindings of extension routes are registered as
    /// extension bindings, so they can never take a key that is in use.
    fn ensure_navigation_command(&mut self, id: &RouteId) {
        let Some(route) = self.navigation.get(id) else {
            return;
        };
        let command_id = format!("nav.{id}");
        let shortcut = route.shortcut.and_then(KeyChord::parse);
        let owner = route.extension.clone();
        let exists = self
            .commands
            .get(&CommandId::from(command_id.as_str()))
            .is_some();
        if route.listed && !exists {
            let mut command = CommandDefinition::simple(
                &command_id,
                &format!("Go to {}", route.title),
                CommandCategory::Navigation,
                vec![TuiAction::navigate(id.as_str())],
            )
            .describe(&route.description);
            command.extension.clone_from(&owner);
            if let Err(error) = self.commands.register(command) {
                self.problems.push(error.to_string());
            }
        }
        if let Some(chord) = shortcut {
            let binding = Keybinding {
                scope: KeyScope::Global,
                chord,
                command: CommandId::from(command_id.as_str()),
                source: owner
                    .clone()
                    .map_or(BindingSource::Default, BindingSource::Extension),
            };
            if let Err(conflict) = self.keys.register(binding)
                && let Some(owner) = owner
            {
                self.problems
                    .push(format!("extension `{owner}`: {conflict}"));
            }
        }
    }

    /// Registers an extension with its grant. Never fails: refused
    /// registrations and panics are recorded in [`Registries::problems`].
    pub fn register_extension(&mut self, extension: Arc<dyn TuiExtension>, grant: ExtensionGrant) {
        let id = extension.id().to_owned();
        if self.extensions.iter().any(|e| e.extension.id() == id) {
            self.problems
                .push(format!("extension `{id}` is already registered"));
            return;
        }
        let problems = extensions::register(
            &extension,
            extensions::RegistrationTargets {
                commands: &mut self.commands,
                keys: &mut self.keys,
                navigation: &mut self.navigation,
                screens: &mut self.screens,
                themes: &mut self.themes,
            },
        );
        self.problems.extend(problems);
        let routes: Vec<RouteId> = self
            .navigation
            .routes()
            .iter()
            .filter(|route| route.extension.as_deref() == Some(id.as_str()))
            .map(|route| route.id.clone())
            .collect();
        for route in routes {
            self.ensure_navigation_command(&route);
        }
        self.extensions
            .push(RegisteredExtension { extension, grant });
    }

    /// A registered extension by id.
    #[must_use]
    pub fn extension(&self, id: &str) -> Option<&RegisteredExtension> {
        self.extensions.iter().find(|e| e.extension.id() == id)
    }

    /// Validates `config` against the registries and applies what belongs to
    /// them (custom themes, keybinding overrides). Everything invalid becomes
    /// a [`ConfigIssue`] and is skipped.
    pub fn apply_config(&mut self, config: &TuiConfig) -> AppliedConfig {
        let mut applied = AppliedConfig::default();
        for (index, spec) in config.custom_themes.iter().enumerate() {
            if let Err(issues) = self.themes.register_spec(spec) {
                for issue in issues {
                    applied.issues.push(ConfigIssue::new(
                        format!("custom_themes[{index}]"),
                        format!("{issue}; the theme is ignored"),
                    ));
                }
            }
        }
        if let Some(theme) = &config.theme {
            let id = ThemeId(theme.clone());
            if self.themes.get(&id).is_some() {
                applied.theme = Some(id);
            } else {
                let known: Vec<String> =
                    self.themes.ids().iter().map(ToString::to_string).collect();
                applied.issues.push(ConfigIssue::new(
                    "theme",
                    format!(
                        "unknown theme `{theme}` (available: {}); using the default",
                        known.join(", ")
                    ),
                ));
            }
        }
        for (index, entry) in config.keybindings.iter().enumerate() {
            let field = |name: &str| format!("keybindings[{index}].{name}");
            let Some(scope) = KeyScope::parse(&entry.scope) else {
                applied.issues.push(ConfigIssue::new(
                    field("scope"),
                    format!(
                        "`{}` is not global, screen:<route> or component:<name>; binding ignored",
                        entry.scope
                    ),
                ));
                continue;
            };
            let Some(chord) = KeyChord::parse(&entry.chord) else {
                applied.issues.push(ConfigIssue::new(
                    field("chord"),
                    format!(
                        "`{}` is not a key such as ctrl+enter or f2; binding ignored",
                        entry.chord
                    ),
                ));
                continue;
            };
            if entry.command == "none" {
                self.keys.unbind(&scope, chord);
                continue;
            }
            let command = CommandId::from(entry.command.as_str());
            if self.commands.get(&command).is_none() {
                applied.issues.push(ConfigIssue::new(
                    field("command"),
                    format!(
                        "unknown command `{}`; binding ignored (see the help screen for ids)",
                        entry.command
                    ),
                ));
                continue;
            }
            // A user binding replaces whatever was there; the override is
            // recorded in the registry's conflict list for the help screen.
            let _ = self.keys.register(Keybinding {
                scope,
                chord,
                command,
                source: BindingSource::User,
            });
        }
        if let Some(route) = &config.default_screen {
            let id = RouteId(route.clone());
            match self.navigation.get(&id) {
                Some(definition) if definition.context == RouteContext::None => {
                    applied.default_screen = Some(id);
                }
                Some(_) => applied.issues.push(ConfigIssue::new(
                    "default_screen",
                    format!("`{route}` needs an open session and cannot be the start screen"),
                )),
                None => applied.issues.push(ConfigIssue::new(
                    "default_screen",
                    format!("unknown screen `{route}`; using the default"),
                )),
            }
        }
        let mut seconds = |field: &str, value: Option<u32>, max: u32| match value {
            Some(v) if (1..=max).contains(&v) => Some(i64::from(v)),
            Some(v) => {
                applied.issues.push(ConfigIssue::new(
                    field,
                    format!("{v} is outside 1..={max} seconds; using the default"),
                ));
                None
            }
            None => None,
        };
        applied.toast_secs = seconds("toast_secs", config.toast_secs, 60);
        applied.refresh_secs = seconds("refresh_secs", config.refresh_secs, 3600);
        if let Some(segments) = &config.status_line {
            let mut valid = Vec::new();
            for (index, id) in segments.iter().enumerate() {
                match Segment::parse(id) {
                    Some(segment) if !valid.contains(&segment.id().to_owned()) => {
                        valid.push(segment.id().to_owned());
                    }
                    Some(_) => {}
                    None => applied.issues.push(ConfigIssue::new(
                        format!("status_line[{index}]"),
                        format!(
                            "unknown segment `{id}` (known: {}); it is skipped",
                            Segment::ids().join(", ")
                        ),
                    )),
                }
            }
            if valid.is_empty() && !segments.is_empty() {
                applied.issues.push(ConfigIssue::new(
                    "status_line",
                    "no valid segment is left; using the default status line",
                ));
            } else if !valid.is_empty() {
                applied.status_segments = Some(valid);
            }
        }
        let mut ranged = |field: &str, value: Option<u16>, min: u16, max: u16| match value {
            Some(v) if (min..=max).contains(&v) => Some(v),
            Some(v) => {
                applied.issues.push(ConfigIssue::new(
                    field,
                    format!("{v} is outside {min}..={max}; using the default"),
                ));
                None
            }
            None => None,
        };
        applied.preview_lines = ranged("tool_preview_lines", config.tool_preview_lines, 1, 50);
        applied.measure = ranged("text_measure", config.text_measure, 40, 400);
        applied.composer_rows = ranged("composer_max_rows", config.composer_max_rows, 1, 50);
        applied.paste_lines = ranged("paste_collapse_lines", config.paste_collapse_lines, 1, 1000);
        if let Some(mode) = &config.animations {
            match AnimationMode::parse(mode) {
                Some(mode) => applied.animations = Some(mode),
                None => applied.issues.push(ConfigIssue::new(
                    "animations",
                    format!("`{mode}` is not full, reduced or off; using full"),
                )),
            }
        }
        if let Some(tmux) = &config.tmux
            && !tmux.is_object()
        {
            applied.issues.push(ConfigIssue::new(
                "tmux",
                "must be a table of tmux settings; it is passed to the tmux integration as is",
            ));
        }
        for id in config.extensions.keys() {
            if self.extension(id).is_none() {
                applied.issues.push(ConfigIssue::new(
                    format!("extensions.{id}"),
                    "no such extension is registered; its configuration is ignored",
                ));
            }
        }
        applied
    }
}
