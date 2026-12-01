//! In-process UI extensions (PRD 06 §13).
//!
//! An extension is a Rust value implementing [`TuiExtension`], handed to the
//! TUI by the host at start-up (no dynamic loading, no external processes).
//! It can register commands, keybindings, screens (and with them navigation
//! entries) and themes, and it can react to its own actions and events.
//!
//! # Isolation
//!
//! * **Scoped registration**: an extension never sees the registries. It gets
//!   scoped registrars that stamp everything with the extension id, refuse
//!   to replace built-in commands, routes or key bindings, and collect
//!   problems instead of failing.
//! * **Scoped capabilities**: what the actions emitted by an extension may do
//!   is decided by its [`ExtensionGrant`], per action category. Navigation,
//!   presentation and the extension's own actions are always allowed;
//!   application commands and client requests only when granted; system
//!   actions (quit) never.
//! * **Scoped state**: an extension handler receives only its own JSON store
//!   and a small read-only [`ExtensionView`]. It has no access to the
//!   application state, the client, the filesystem API of the TUI (there is
//!   none) or credentials.
//! * **Failure isolation**: every call into extension code goes through
//!   [`isolate`]. A panic is caught, reported as an extension error, and the
//!   extension is disabled; the TUI keeps running and the terminal is not
//!   torn down.

use std::cell::Cell;
use std::sync::Arc;

use crate::actions::{ActionCategory, ExtensionAction, TuiAction};
use crate::commands::keybindings::{
    BindingSource, KeyChord, KeyScope, Keybinding, KeybindingRegistry,
};
use crate::commands::{CommandCategory, CommandDefinition, CommandId, CommandRegistry};
use crate::events::ExtensionEvent;
use crate::navigation::NavigationRegistry;
use crate::screens::{Screen, ScreenRegistry};
use crate::themes::{ThemeRegistry, ThemeSpec};

/// What an extension's actions are allowed to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExtensionGrant {
    /// May emit application commands (send messages, approve, archive, ...).
    pub application_commands: bool,
    /// May emit client requests (open sessions, refresh, ...).
    pub client_requests: bool,
}

impl ExtensionGrant {
    /// Navigation and presentation only (the default).
    pub const UI_ONLY: Self = Self {
        application_commands: false,
        client_requests: false,
    };

    /// Whether an action of `category` emitted by the extension is admitted.
    #[must_use]
    pub const fn admits(&self, category: ActionCategory) -> bool {
        match category {
            ActionCategory::Navigation
            | ActionCategory::Presentation
            | ActionCategory::Extension => true,
            ActionCategory::ApplicationCommand => self.application_commands,
            ActionCategory::ClientRequest => self.client_requests,
            ActionCategory::System => false,
        }
    }
}

/// The read-only facts an extension handler may look at.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtensionView {
    /// Current route id.
    pub route: String,
    /// Id of the open session.
    pub session_id: Option<String>,
    /// Title of the open session.
    pub session_title: Option<String>,
    /// Status of the open session (wire name).
    pub session_status: Option<String>,
    /// The connection is up.
    pub connected: bool,
}

/// Registers commands on behalf of one extension.
#[derive(Debug)]
pub struct CommandRegistrar<'a> {
    extension: &'a str,
    registry: &'a mut CommandRegistry,
    problems: &'a mut Vec<String>,
}

impl CommandRegistrar<'_> {
    /// Registers a command owned by the extension. Ids and slash names that
    /// are already taken are refused (and reported).
    pub fn register(&mut self, mut command: CommandDefinition) {
        command.extension = Some(self.extension.to_owned());
        if command.category != CommandCategory::Interface {
            command.category = CommandCategory::Extension;
        }
        if let Err(error) = self.registry.register(command) {
            self.problems
                .push(format!("extension `{}`: {error}", self.extension));
        }
    }
}

/// Registers keybindings on behalf of one extension.
#[derive(Debug)]
pub struct KeybindingRegistrar<'a> {
    extension: &'a str,
    registry: &'a mut KeybindingRegistry,
    problems: &'a mut Vec<String>,
}

impl KeybindingRegistrar<'_> {
    /// Binds `chord` in `scope` to `command`. A chord that is already bound
    /// is refused (and reported): extensions cannot steal keys.
    pub fn bind(&mut self, scope: KeyScope, chord: KeyChord, command: &str) {
        let binding = Keybinding {
            scope,
            chord,
            command: CommandId::from(command),
            source: BindingSource::Extension(self.extension.to_owned()),
        };
        if let Err(conflict) = self.registry.register(binding) {
            self.problems
                .push(format!("extension `{}`: {conflict}", self.extension));
        }
    }
}

/// Registers screens (and their routes) on behalf of one extension.
pub struct ScreenRegistrar<'a> {
    extension: &'a str,
    navigation: &'a mut NavigationRegistry,
    screens: &'a mut ScreenRegistry,
    problems: &'a mut Vec<String>,
}

impl std::fmt::Debug for ScreenRegistrar<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenRegistrar")
            .field("extension", &self.extension)
            .finish_non_exhaustive()
    }
}

impl ScreenRegistrar<'_> {
    /// Registers a screen and its route, owned by the extension. Route ids
    /// that are already taken are refused (and reported).
    pub fn register(&mut self, screen: Arc<dyn Screen>) {
        let mut route = screen.route();
        route.extension = Some(self.extension.to_owned());
        let id = route.id.clone();
        match self.navigation.register(route) {
            Ok(()) => self.screens.insert(id, screen),
            Err(error) => self
                .problems
                .push(format!("extension `{}`: {error}", self.extension)),
        }
    }
}

/// Registers themes on behalf of one extension.
#[derive(Debug)]
pub struct ThemeRegistrar<'a> {
    extension: &'a str,
    registry: &'a mut ThemeRegistry,
    problems: &'a mut Vec<String>,
}

impl ThemeRegistrar<'_> {
    /// Validates and registers a theme. Invalid specs and ids of built-in
    /// themes are refused (and reported).
    pub fn register(&mut self, spec: &ThemeSpec) {
        let builtin = crate::themes::Theme::builtins()
            .iter()
            .any(|theme| theme.id.0 == spec.id);
        if builtin {
            self.problems.push(format!(
                "extension `{}`: theme `{}` is built in and cannot be replaced",
                self.extension, spec.id
            ));
            return;
        }
        if let Err(issues) = self.registry.register_spec(spec) {
            for issue in issues {
                self.problems
                    .push(format!("extension `{}`: {issue}", self.extension));
            }
        }
    }
}

/// A UI extension. Every method has a default, so an extension implements
/// only the extension points it uses.
pub trait TuiExtension: Send + Sync {
    /// Unique id (lowercase, no whitespace).
    fn id(&self) -> &str;

    /// Registers the extension's commands.
    fn register_commands(&self, _registrar: &mut CommandRegistrar<'_>) {}

    /// Registers the extension's keybindings.
    fn register_keybindings(&self, _registrar: &mut KeybindingRegistrar<'_>) {}

    /// Registers the extension's screens (and navigation entries).
    fn register_screens(&self, _registrar: &mut ScreenRegistrar<'_>) {}

    /// Registers the extension's themes.
    fn register_themes(&self, _registrar: &mut ThemeRegistrar<'_>) {}

    /// Handles an [`ExtensionAction`] addressed to this extension. `store` is
    /// the extension's private presentation state. The returned actions are
    /// filtered by the extension's [`ExtensionGrant`].
    fn handle_action(
        &self,
        _store: &mut serde_json::Value,
        _action: &ExtensionAction,
        _view: &ExtensionView,
    ) -> Vec<TuiAction> {
        Vec::new()
    }

    /// Handles an [`ExtensionEvent`] raised for this extension.
    fn handle_event(
        &self,
        _store: &mut serde_json::Value,
        _event: &ExtensionEvent,
        _view: &ExtensionView,
    ) -> Vec<TuiAction> {
        Vec::new()
    }
}

/// A registered extension with its grant.
#[derive(Clone)]
pub struct RegisteredExtension {
    /// The extension.
    pub extension: Arc<dyn TuiExtension>,
    /// What its actions may do.
    pub grant: ExtensionGrant,
}

impl std::fmt::Debug for RegisteredExtension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredExtension")
            .field("id", &self.extension.id())
            .field("grant", &self.grant)
            .finish()
    }
}

/// The mutable registries an extension registers into.
pub(crate) struct RegistrationTargets<'a> {
    pub commands: &'a mut CommandRegistry,
    pub keys: &'a mut KeybindingRegistry,
    pub navigation: &'a mut NavigationRegistry,
    pub screens: &'a mut ScreenRegistry,
    pub themes: &'a mut ThemeRegistry,
}

/// Runs every registration hook of `extension`, isolated. Returns the
/// problems (refused registrations, a panic).
pub(crate) fn register(
    extension: &Arc<dyn TuiExtension>,
    targets: RegistrationTargets<'_>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let id = extension.id().to_owned();
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return vec![format!("`{id}` is not a valid extension id")];
    }
    let outcome = isolate(|| {
        extension.register_commands(&mut CommandRegistrar {
            extension: &id,
            registry: targets.commands,
            problems: &mut problems,
        });
        extension.register_screens(&mut ScreenRegistrar {
            extension: &id,
            navigation: targets.navigation,
            screens: targets.screens,
            problems: &mut problems,
        });
        extension.register_keybindings(&mut KeybindingRegistrar {
            extension: &id,
            registry: targets.keys,
            problems: &mut problems,
        });
        extension.register_themes(&mut ThemeRegistrar {
            extension: &id,
            registry: targets.themes,
            problems: &mut problems,
        });
    });
    if let Err(panic) = outcome {
        problems.push(format!(
            "extension `{id}` panicked during registration: {panic}"
        ));
    }
    problems
}

thread_local! {
    static ISOLATION_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// True while the current thread is inside [`isolate`]. The terminal panic
/// hook consults this so that a caught extension panic neither restores the
/// terminal nor prints over the UI.
#[must_use]
pub fn isolation_active() -> bool {
    ISOLATION_DEPTH.with(|depth| depth.get() > 0)
}

/// Runs extension code, converting a panic into an error message.
///
/// # Errors
///
/// The panic message when `f` panicked.
pub fn isolate<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    ISOLATION_DEPTH.with(|depth| depth.set(depth.get() + 1));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    ISOLATION_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    result.map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_owned())
    })
}
