//! Screens and the screen registry (PRD 06 §7).
//!
//! A [`Screen`] is the unit the navigation registry routes to. It is a
//! stateless object with four responsibilities, all pure:
//!
//! * describe its route ([`Screen::route`]): id, title, context, guards;
//! * say which key scopes are active while it has the focus
//!   ([`Screen::key_scopes`]);
//! * reduce presentation actions on *its own* sub-state of
//!   [`UiState`] and answer with follow-up typed actions
//!   ([`Screen::update`]); it gets the application and client layers
//!   read-only and can never reach the client;
//! * render itself ([`Screen::render`]) from `&AppState`.
//!
//! The dispatcher and the shell only ever talk to `dyn Screen` looked up by
//! route id, so registering a new screen (built-in or from an extension)
//! requires no change to any central `match`.
//!
//! The interface is conversation-first: the conversation is the one
//! [`Presentation::Primary`] screen and everything else is a temporary
//! [`Presentation::Overlay`] drawn above it. There is no permanent sidebar.
//! The screens here are intentionally plain; the visual phase restyles them
//! behind the same contract.

pub mod agents;
pub mod approvals;
pub mod conversation;
pub mod diff;
pub mod help;
pub mod info;
pub mod model;
pub mod new_session;
pub mod palette;
pub mod permissions;
pub mod rewind;
pub mod sessions;
pub mod skills;
pub mod subagents;
pub mod tasks;
pub mod usage;

use std::sync::Arc;

use ratatui::Frame;
use ratatui::layout::Rect;

use crate::actions::{TuiAction, UiAction};
use crate::commands::CommandRegistry;
use crate::commands::keybindings::{KeyScope, KeybindingRegistry};
use crate::navigation::{NavigationRegistry, RouteDefinition, RouteId};
use crate::state::{AppState, ApplicationCache, ClientState, UiState};
use crate::themes::{ColorDepth, Glyphs, Theme};

/// How a screen is placed in the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presentation {
    /// Fills the body of the shell (the conversation).
    Primary,
    /// A temporary panel above the primary screen.
    Overlay,
}

/// What a screen may read while rendering.
#[derive(Debug, Clone, Copy)]
pub struct RenderContext<'a> {
    /// The whole state, read-only.
    pub state: &'a AppState,
    /// The active theme.
    pub theme: &'a Theme,
    /// The active glyph set (Unicode or ASCII).
    pub glyphs: Glyphs,
    /// How many colours the terminal shows.
    pub depth: ColorDepth,
    /// Commands (for help and hints).
    pub commands: &'a CommandRegistry,
    /// Keybindings (for help and hints).
    pub keys: &'a KeybindingRegistry,
    /// Routes (for breadcrumbs and menus).
    pub navigation: &'a NavigationRegistry,
}

/// What a screen may read while reducing a presentation action.
#[derive(Debug, Clone, Copy)]
pub struct UpdateContext<'a> {
    /// Application state, read-only.
    pub app: &'a ApplicationCache,
    /// Client state, read-only.
    pub client: &'a ClientState,
    /// Commands, read-only.
    pub commands: &'a CommandRegistry,
    /// Keybindings, read-only.
    pub keys: &'a KeybindingRegistry,
    /// The active theme (layout needs the same styles as rendering to share
    /// its cache).
    pub theme: &'a Theme,
    /// The active glyph set.
    pub glyphs: Glyphs,
    /// Rows that fit in the screen's area (for paging).
    pub page: usize,
    /// The wall clock of the state (double-press windows).
    pub now: chrono::DateTime<chrono::Utc>,
}

/// A destination of the navigation registry. See the module documentation.
pub trait Screen: Send + Sync {
    /// The route this screen serves.
    fn route(&self) -> RouteDefinition;

    /// Placement in the shell.
    fn presentation(&self) -> Presentation {
        Presentation::Overlay
    }

    /// Key scopes active while this screen has the focus, most specific
    /// first (`Global` is appended by the dispatcher). The default is the
    /// screen's own scope followed by the shared list navigation scope.
    fn key_scopes(&self, _state: &AppState) -> Vec<KeyScope> {
        vec![
            KeyScope::screen(self.route().id.as_str()),
            KeyScope::component("list"),
        ]
    }

    /// Actions to dispatch when the screen is navigated to (typically a
    /// refresh of the data it shows).
    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        Vec::new()
    }

    /// Reduces a presentation action on the screen's own UI sub-state and
    /// returns follow-up actions. Must be deterministic and must not block.
    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction>;

    /// Draws the screen into `area`. No I/O; must not panic for any `area`.
    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect);
}

/// The screens of every registered route.
#[derive(Clone, Default)]
pub struct ScreenRegistry {
    screens: Vec<(RouteId, Arc<dyn Screen>)>,
}

impl std::fmt::Debug for ScreenRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.screens.iter().map(|(id, _)| id))
            .finish()
    }
}

impl ScreenRegistry {
    /// Associates `screen` with the route `id` (replacing a previous one).
    pub fn insert(&mut self, id: RouteId, screen: Arc<dyn Screen>) {
        self.screens.retain(|(existing, _)| existing != &id);
        self.screens.push((id, screen));
    }

    /// The screen of a route.
    #[must_use]
    pub fn get(&self, id: &RouteId) -> Option<&Arc<dyn Screen>> {
        self.screens
            .iter()
            .find(|(existing, _)| existing == id)
            .map(|(_, screen)| screen)
    }

    /// The default primary screen (the conversation: the first registered).
    #[must_use]
    pub fn primary(&self) -> Option<&Arc<dyn Screen>> {
        self.screens
            .iter()
            .map(|(_, screen)| screen)
            .find(|screen| screen.presentation() == Presentation::Primary)
    }
}

/// The built-in screens, in registration order.
#[must_use]
pub fn builtin() -> Vec<Arc<dyn Screen>> {
    vec![
        Arc::new(conversation::ConversationScreen),
        Arc::new(agents::AgentsScreen),
        Arc::new(sessions::SessionsScreen),
        Arc::new(approvals::ApprovalsScreen),
        Arc::new(help::HelpScreen),
        Arc::new(palette::PaletteScreen),
        Arc::new(tasks::TasksScreen),
        Arc::new(new_session::NewSessionScreen),
        Arc::new(info::InfoScreen),
        Arc::new(model::ModelScreen),
        Arc::new(diff::DiffScreen),
        Arc::new(usage::UsageScreen),
        Arc::new(permissions::PermissionsScreen),
        Arc::new(skills::SkillsScreen),
        Arc::new(subagents::detail::AgentDetailScreen),
        Arc::new(subagents::types::AgentTypesScreen),
    ]
}

/// Moves a list selection by `delta` rows within `len` rows.
#[must_use]
pub fn move_selection(selected: usize, delta: isize, len: usize) -> usize {
    let last = len.saturating_sub(1);
    selected.saturating_add_signed(delta).min(last)
}
