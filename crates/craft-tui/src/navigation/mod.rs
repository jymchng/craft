//! The navigation registry and navigation state (PRD 06 §7).
//!
//! A *route* is a destination: an id, display metadata, the context it needs
//! (for example "a session must be open"), optional guards, its breadcrumb
//! parent and its keyboard shortcut. Routes are registered in a
//! [`NavigationRegistry`]; the screen that renders a route is registered next
//! to it in the screen registry. The dispatcher navigates by looking routes
//! up, so adding a screen (built-in or from an extension) never touches a
//! central `match`.
//!
//! [`NavigationState`] is the UI state of navigation: current route, back
//! stack and recent destinations, all bounded. [`NavigationSnapshot`] is the
//! restorable essence (route plus session) that a host may persist.
//!
//! This module knows nothing about widgets (dependency rule §2.3.9).

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

/// Routes kept on the back stack.
pub const MAX_BACK_STACK: usize = 32;
/// Recent destinations remembered.
pub const MAX_RECENT: usize = 8;

/// Ids of the built-in routes.
pub mod routes {
    /// Home: overview and attention list.
    pub const HOME: &str = "home";
    /// Workspace selector.
    pub const WORKSPACES: &str = "workspaces";
    /// Session browser.
    pub const SESSIONS: &str = "sessions";
    /// New-session form.
    pub const NEW_SESSION: &str = "new-session";
    /// Conversation of the open session.
    pub const CONVERSATION: &str = "conversation";
    /// Execution monitor of the open session.
    pub const EXECUTIONS: &str = "executions";
    /// The agent hub: every session at a glance (a primary screen).
    pub const AGENTS: &str = "agents";
    /// Pending approvals of every session.
    pub const APPROVALS: &str = "approvals";
    /// Artifacts and file changes of the open session.
    pub const ARTIFACTS: &str = "artifacts";
    /// Settings.
    pub const SETTINGS: &str = "settings";
    /// Help and keyboard shortcuts.
    pub const HELP: &str = "help";
    /// Command palette.
    pub const PALETTE: &str = "palette";
    /// Model picker of the open session.
    pub const MODEL: &str = "model";
    /// Workspace diff of the open session.
    pub const DIFF: &str = "diff";
    /// Context and usage of the open session.
    pub const USAGE: &str = "usage";
    /// Rules in effect for the open session (`/permissions`).
    pub const PERMISSIONS: &str = "permissions";
    /// The skill catalog (`/skills`).
    pub const SKILLS: &str = "skills";
    /// One child agent of the open session (from the tasks dialog).
    pub const AGENT_DETAIL: &str = "agent-detail";
    /// The agent types a child can be delegated to (`/agents`).
    pub const AGENT_TYPES: &str = "agent-types";
}

/// Unique identifier of a route.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RouteId(pub String);

impl RouteId {
    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for RouteId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for RouteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a route needs to be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteContext {
    /// Nothing.
    None,
    /// A session must be open (or named by the navigation target).
    Session,
}

/// Facts a guard may look at. Deliberately small: guards decide on context
/// and negotiated capabilities, never on widget state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardContext {
    /// A session is open or is being opened by this navigation.
    pub has_session: bool,
    /// The server lets this client create sessions.
    pub can_create_sessions: bool,
    /// The connection is usable.
    pub connected: bool,
}

/// A navigation guard: `Err(reason)` refuses the navigation and the reason is
/// shown to the user.
pub type RouteGuard = Arc<dyn Fn(&GuardContext) -> Result<(), String> + Send + Sync>;

/// A registered destination.
#[derive(Clone)]
pub struct RouteDefinition {
    /// Unique id.
    pub id: RouteId,
    /// Display name (breadcrumbs, palette, menus).
    pub title: String,
    /// One-line description.
    pub description: String,
    /// Required context.
    pub context: RouteContext,
    /// Extra guards, checked in order after the context.
    pub guards: Vec<RouteGuard>,
    /// Breadcrumb parent (also where "back" goes when the back stack is empty).
    pub parent: Option<RouteId>,
    /// Default global shortcut, as accepted by `KeyChord::parse`.
    pub shortcut: Option<&'static str>,
    /// Whether the route is listed in menus and the palette.
    pub listed: bool,
    /// Id of the extension that owns the route, if any.
    pub extension: Option<String>,
}

impl fmt::Debug for RouteDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RouteDefinition")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("context", &self.context)
            .field("guards", &self.guards.len())
            .field("parent", &self.parent)
            .field("extension", &self.extension)
            .finish_non_exhaustive()
    }
}

impl RouteDefinition {
    /// A listed route without context requirements.
    #[must_use]
    pub fn new(id: &str, title: &str, description: &str) -> Self {
        Self {
            id: RouteId::from(id),
            title: title.to_owned(),
            description: description.to_owned(),
            context: RouteContext::None,
            guards: Vec::new(),
            parent: None,
            shortcut: None,
            listed: true,
            extension: None,
        }
    }

    /// Requires an open session.
    #[must_use]
    pub fn needs_session(mut self) -> Self {
        self.context = RouteContext::Session;
        self
    }

    /// Sets the breadcrumb parent.
    #[must_use]
    pub fn parent(mut self, parent: &str) -> Self {
        self.parent = Some(RouteId::from(parent));
        self
    }

    /// Sets the default global shortcut.
    #[must_use]
    pub fn shortcut(mut self, chord: &'static str) -> Self {
        self.shortcut = Some(chord);
        self
    }

    /// Adds a guard.
    #[must_use]
    pub fn guard(
        mut self,
        guard: impl Fn(&GuardContext) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.guards.push(Arc::new(guard));
        self
    }

    /// Hides the route from menus and the palette.
    #[must_use]
    pub fn unlisted(mut self) -> Self {
        self.listed = false;
        self
    }

    /// Checks the required context and every guard.
    ///
    /// # Errors
    ///
    /// The reason the route cannot be shown right now.
    pub fn check(&self, context: &GuardContext) -> Result<(), String> {
        if self.context == RouteContext::Session && !context.has_session {
            return Err(format!("{} needs an open session", self.title));
        }
        self.guards.iter().try_for_each(|guard| guard(context))
    }
}

/// Why a route could not be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouteError {
    /// The id is already taken.
    #[error("route `{0}` is already registered")]
    Duplicate(RouteId),
    /// The id is empty or contains whitespace.
    #[error("`{0}` is not a valid route id")]
    InvalidId(String),
}

/// Every known route.
#[derive(Debug, Clone, Default)]
pub struct NavigationRegistry {
    routes: Vec<RouteDefinition>,
}

impl NavigationRegistry {
    /// Registers a route.
    ///
    /// # Errors
    ///
    /// [`RouteError`] for an invalid or duplicate id.
    pub fn register(&mut self, route: RouteDefinition) -> Result<(), RouteError> {
        let id = route.id.as_str();
        if id.is_empty() || id.chars().any(char::is_whitespace) {
            return Err(RouteError::InvalidId(id.to_owned()));
        }
        if self.get(&route.id).is_some() {
            return Err(RouteError::Duplicate(route.id));
        }
        self.routes.push(route);
        Ok(())
    }

    /// A route by id.
    #[must_use]
    pub fn get(&self, id: &RouteId) -> Option<&RouteDefinition> {
        self.routes.iter().find(|r| &r.id == id)
    }

    /// Every route, in registration order.
    #[must_use]
    pub fn routes(&self) -> &[RouteDefinition] {
        &self.routes
    }

    /// The breadcrumb trail of `id`: titles from the root to the route.
    #[must_use]
    pub fn breadcrumbs(&self, id: &RouteId) -> Vec<String> {
        let mut trail = Vec::new();
        let mut cursor = self.get(id);
        while let Some(route) = cursor {
            if trail.len() >= 8 {
                break;
            }
            trail.push(route.title.clone());
            cursor = route.parent.as_ref().and_then(|parent| self.get(parent));
        }
        trail.reverse();
        trail
    }
}

/// The restorable essence of the navigation state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NavigationSnapshot {
    /// Route id.
    pub route: String,
    /// Session that was open.
    pub session: Option<String>,
}

/// Where the user is and where they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationState {
    current: RouteId,
    back: Vec<RouteId>,
    recent: VecDeque<RouteId>,
}

impl NavigationState {
    /// Starts at `route` with an empty history.
    #[must_use]
    pub fn new(route: RouteId) -> Self {
        Self {
            current: route,
            back: Vec::new(),
            recent: VecDeque::new(),
        }
    }

    /// The current route.
    #[must_use]
    pub fn current(&self) -> &RouteId {
        &self.current
    }

    /// The back stack, oldest first.
    #[must_use]
    pub fn back_stack(&self) -> &[RouteId] {
        &self.back
    }

    /// Recent destinations, most recent first (the current route excluded).
    pub fn recent(&self) -> impl Iterator<Item = &RouteId> {
        self.recent.iter().filter(|r| **r != self.current)
    }

    /// Forward navigation: pushes the current route on the back stack.
    /// Navigating to the current route is a no-op.
    pub fn go(&mut self, route: RouteId) {
        if route == self.current {
            return;
        }
        let previous = std::mem::replace(&mut self.current, route);
        self.back.push(previous.clone());
        if self.back.len() > MAX_BACK_STACK {
            self.back.remove(0);
        }
        self.remember(previous);
        self.remember(self.current.clone());
    }

    /// Back navigation. Returns false when the back stack is empty.
    pub fn back(&mut self) -> bool {
        match self.back.pop() {
            Some(route) => {
                let left = std::mem::replace(&mut self.current, route);
                self.remember(left);
                true
            }
            None => false,
        }
    }

    /// Removes `route` from the history (its context disappeared).
    pub fn forget(&mut self, route: &RouteId) {
        self.back.retain(|r| r != route);
        self.recent.retain(|r| r != route);
    }

    fn remember(&mut self, route: RouteId) {
        self.recent.retain(|r| r != &route);
        self.recent.push_front(route);
        self.recent.truncate(MAX_RECENT);
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn ctx(has_session: bool) -> GuardContext {
        GuardContext {
            has_session,
            can_create_sessions: false,
            connected: true,
        }
    }

    fn registry() -> NavigationRegistry {
        let mut registry = NavigationRegistry::default();
        registry
            .register(RouteDefinition::new("home", "Home", "overview"))
            .unwrap();
        registry
            .register(RouteDefinition::new("sessions", "Sessions", "browse").parent("home"))
            .unwrap();
        registry
            .register(
                RouteDefinition::new("conversation", "Conversation", "talk")
                    .parent("sessions")
                    .needs_session(),
            )
            .unwrap();
        registry
    }

    #[test]
    fn registration_rejects_duplicates_and_bad_ids() {
        let mut registry = registry();
        assert_eq!(
            registry.register(RouteDefinition::new("home", "Again", "")),
            Err(RouteError::Duplicate("home".into()))
        );
        assert_eq!(
            registry.register(RouteDefinition::new("two words", "X", "")),
            Err(RouteError::InvalidId("two words".into()))
        );
        assert_eq!(registry.routes().len(), 3);
    }

    #[test]
    fn breadcrumbs_follow_parents() {
        let registry = registry();
        assert_eq!(
            registry.breadcrumbs(&"conversation".into()),
            ["Home", "Sessions", "Conversation"]
        );
        assert!(registry.breadcrumbs(&"missing".into()).is_empty());
    }

    #[test]
    fn context_and_guards_are_checked() {
        let registry = registry();
        let conversation = registry.get(&"conversation".into()).unwrap();
        assert!(conversation.check(&ctx(true)).is_ok());
        assert_eq!(
            conversation.check(&ctx(false)).unwrap_err(),
            "Conversation needs an open session"
        );
        let guarded = RouteDefinition::new("new", "New session", "").guard(|c| {
            if c.can_create_sessions {
                Ok(())
            } else {
                Err("not allowed".to_owned())
            }
        });
        assert_eq!(guarded.check(&ctx(true)).unwrap_err(), "not allowed");
    }

    #[test]
    fn forward_back_and_recent() {
        let mut nav = NavigationState::new("home".into());
        nav.go("sessions".into());
        nav.go("conversation".into());
        nav.go("conversation".into());
        assert_eq!(nav.back_stack().len(), 2);
        let recent: Vec<&str> = nav.recent().map(RouteId::as_str).collect();
        assert_eq!(recent, ["sessions", "home"]);
        assert!(nav.back());
        assert_eq!(nav.current().as_str(), "sessions");
        assert!(nav.back());
        assert!(!nav.back());
        assert_eq!(nav.current().as_str(), "home");
        assert_eq!(nav.recent().next().map(RouteId::as_str), Some("sessions"));
        nav.forget(&"conversation".into());
        assert!(nav.recent().all(|r| r.as_str() != "conversation"));
    }

    proptest! {
        #[test]
        fn history_is_bounded(steps in proptest::collection::vec((0u8..40, any::<bool>()), 0..300)) {
            let mut nav = NavigationState::new("r0".into());
            for (route, back) in steps {
                if back {
                    nav.back();
                } else {
                    nav.go(RouteId(format!("r{route}")));
                }
                prop_assert!(nav.back_stack().len() <= MAX_BACK_STACK);
                prop_assert!(nav.recent().count() <= MAX_RECENT);
            }
        }
    }
}
