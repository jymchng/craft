//! Optional Craft-managed tmux configuration (PRD 07 §8.7).
//!
//! Nothing here happens unless the user opts in ([`ConfigOptIn`]). When they
//! do, a small, fixed set of options ([`MANAGED_OPTIONS`]) is set **on the
//! managed session only**:
//!
//! * always with `set-option -t <managed session>`: never `-g`, never a
//!   server option, never a file. `~/.tmux.conf` is not read or written by
//!   Craft, and the user's own sessions and servers are not addressed;
//! * only on a session that is provably Craft's, on a socket Craft chose
//!   (the configuration is refused on the user's default server);
//! * only where the session has **no value of its own** for the option. A
//!   value somebody set on the session is never overwritten;
//! * recorded in the registry before it is set, so that it can be reverted
//!   even after the TUI restarts.
//!
//! [`ManagedConfig::plan`] shows what would change without changing it.
//! [`ManagedConfig::revert`] removes exactly the values Craft set that are
//! still in place; a value the user has changed since is left as it is.

use super::command::{OptionName, OptionScope};
use super::error::TmuxError;
use super::exec::TmuxExec;
use super::ids::SessionId;
use super::ownership::TmuxGuard;
use super::registry::AppliedOption;

/// One option of the managed configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedOption {
    /// tmux session option name.
    pub name: &'static str,
    /// The value Craft sets.
    pub value: &'static str,
    /// Why.
    pub rationale: &'static str,
}

/// Every option Craft may set, and the only ones. Documented in
/// `docs/tui/tmux.md`; keep the two in step.
pub const MANAGED_OPTIONS: [ManagedOption; 3] = [
    ManagedOption {
        name: "history-limit",
        value: "50000",
        rationale: "keep enough scrollback in new managed windows for logs and captures \
                    (tmux's default is 2000 lines)",
    },
    ManagedOption {
        name: "renumber-windows",
        value: "on",
        rationale: "keep window numbers contiguous when a managed window closes",
    },
    ManagedOption {
        name: "status-left",
        value: "[craft] ",
        rationale: "make the managed session recognisable when attached",
    },
];

/// Evidence that the user asked for the managed configuration.
///
/// Construct it only in the code path of an explicit user action (a
/// configuration setting the user turned on, or `/tmux config apply`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigOptIn {
    _private: (),
}

impl ConfigOptIn {
    /// The user opted in.
    #[must_use]
    pub const fn by_user() -> Self {
        Self { _private: () }
    }
}

/// What applying would do to one option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanAction {
    /// The session has no value of its own: Craft would set it.
    Set,
    /// The session already has exactly this value: nothing to do.
    AlreadySet,
    /// The session has a different value of its own: it is kept.
    KeepExisting,
}

/// One line of a [`ConfigPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    /// Option name.
    pub option: &'static str,
    /// The value Craft would set.
    pub desired: &'static str,
    /// Why Craft sets it.
    pub rationale: &'static str,
    /// The session's own value, if it has one.
    pub session_value: Option<String>,
    /// The value in effect now (possibly inherited from the server's
    /// defaults or the user's configuration).
    pub effective: Option<String>,
    /// Whether Craft set the session's current value earlier.
    pub set_by_craft: bool,
    /// What applying would do.
    pub action: PlanAction,
}

/// What [`ManagedConfig::apply`] would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPlan {
    /// The managed session.
    pub session: SessionId,
    /// One item per managed option.
    pub items: Vec<PlanItem>,
}

impl ConfigPlan {
    /// Whether applying would change anything.
    #[must_use]
    pub fn changes_anything(&self) -> bool {
        self.items.iter().any(|item| item.action == PlanAction::Set)
    }
}

/// What an apply or revert did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfigReport {
    /// Options that were changed.
    pub changed: Vec<String>,
    /// Options that were left as they were, with the reason.
    pub kept: Vec<(String, String)>,
}

/// The managed configuration of one server's managed sessions.
#[derive(Debug)]
pub struct ManagedConfig<E> {
    guard: TmuxGuard<E>,
    options: Vec<ManagedOption>,
}

impl<E: TmuxExec> ManagedConfig<E> {
    /// The full managed configuration through `guard`.
    #[must_use]
    pub fn new(guard: TmuxGuard<E>) -> Self {
        Self {
            guard,
            options: MANAGED_OPTIONS.to_vec(),
        }
    }

    /// Restricts the configuration to the named options (the user may turn
    /// individual options off). Unknown names are ignored: only options of
    /// [`MANAGED_OPTIONS`] can ever be set.
    #[must_use]
    pub fn only(mut self, names: &[&str]) -> Self {
        self.options.retain(|option| names.contains(&option.name));
        self
    }

    /// The options this instance manages.
    #[must_use]
    pub fn options(&self) -> &[ManagedOption] {
        &self.options
    }

    /// Refuses unless `session` is provably Craft's on a socket Craft chose.
    async fn check(&self, session: SessionId) -> Result<(), TmuxError> {
        if self.guard.client().socket().is_default() {
            return Err(TmuxError::refused(
                "managed tmux configuration is only applied on Craft's own tmux socket, never on \
                 your default tmux server",
            ));
        }
        self.guard.prove(session).await.map(drop)
    }

    async fn recorded(&self, session: SessionId) -> Result<Vec<AppliedOption>, TmuxError> {
        let server = self.guard.client().server_identity().await?;
        let mut registry = self.guard.registry().lock().await;
        registry.refresh().await;
        Ok(registry
            .server(&server)
            .and_then(|record| record.sessions.iter().find(|s| s.id == session))
            .map(|record| record.config.clone())
            .unwrap_or_default())
    }

    async fn store(&self, session: SessionId, config: Vec<AppliedOption>) -> Result<(), TmuxError> {
        let server = self.guard.client().server_identity().await?;
        self.guard
            .registry()
            .lock()
            .await
            .update(|edit| edit.set_session_config(&server, session, config))
            .await
    }

    /// Inspects the session and reports what applying would change. Nothing
    /// is changed.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when the session is not Craft's or the socket
    /// is the user's; execution and registry errors.
    pub async fn plan(&self, session: SessionId) -> Result<ConfigPlan, TmuxError> {
        self.check(session).await?;
        let recorded = self.recorded(session).await?;
        let scope = OptionScope::Session(session);
        let mut items = Vec::new();
        for option in &self.options {
            let name = OptionName::new(option.name)?;
            let client = self.guard.client();
            let session_value = client.show_option(scope, &name, false).await?;
            let effective = client.show_option(scope, &name, true).await?;
            let set_by_craft = session_value.as_ref().is_some_and(|current| {
                recorded
                    .iter()
                    .any(|applied| applied.name == option.name && applied.value == *current)
            });
            let action = match session_value.as_deref() {
                None => PlanAction::Set,
                Some(current) if current == option.value => PlanAction::AlreadySet,
                Some(_) => PlanAction::KeepExisting,
            };
            items.push(PlanItem {
                option: option.name,
                desired: option.value,
                rationale: option.rationale,
                session_value,
                effective,
                set_by_craft,
                action,
            });
        }
        Ok(ConfigPlan { session, items })
    }

    /// Applies the configuration to the managed session.
    ///
    /// Only options the session has no value for are set; each is recorded
    /// (with the fact that there was no previous value) before it is set.
    ///
    /// # Errors
    /// As [`ManagedConfig::plan`]. If setting an option fails, the options
    /// set so far stay recorded and [`ManagedConfig::revert`] undoes them.
    pub async fn apply(
        &self,
        session: SessionId,
        _opt_in: ConfigOptIn,
    ) -> Result<ConfigReport, TmuxError> {
        let plan = self.plan(session).await?;
        let mut recorded = self.recorded(session).await?;
        let mut report = ConfigReport::default();
        let mut to_set = Vec::new();
        for item in &plan.items {
            match item.action {
                PlanAction::Set => {
                    recorded.retain(|applied| applied.name != item.option);
                    recorded.push(AppliedOption {
                        name: item.option.to_owned(),
                        value: item.desired.to_owned(),
                        previous: None,
                    });
                    to_set.push(item);
                }
                PlanAction::AlreadySet => report.kept.push((
                    item.option.to_owned(),
                    "the session already has this value".to_owned(),
                )),
                PlanAction::KeepExisting => report.kept.push((
                    item.option.to_owned(),
                    format!(
                        "the session has its own value `{}`; it was not overwritten",
                        item.session_value.as_deref().unwrap_or_default()
                    ),
                )),
            }
        }
        if to_set.is_empty() {
            return Ok(report);
        }
        // Record first: an option that is set but not recorded could never
        // be reverted, whereas a record without the option is harmless.
        self.store(session, recorded).await?;
        let scope = OptionScope::Session(session);
        for item in to_set {
            let name = OptionName::new(item.option)?;
            self.guard
                .client()
                .set_option(scope, &name, item.desired)
                .await?;
            report.changed.push(item.option.to_owned());
        }
        Ok(report)
    }

    /// Undoes what [`ManagedConfig::apply`] did to the session.
    ///
    /// An option is restored only if it still has the value Craft set. If it
    /// was changed since, it is left as it is. Either way Craft stops
    /// tracking it.
    ///
    /// # Errors
    /// As [`ManagedConfig::plan`].
    pub async fn revert(&self, session: SessionId) -> Result<ConfigReport, TmuxError> {
        self.check(session).await?;
        let recorded = self.recorded(session).await?;
        let scope = OptionScope::Session(session);
        let mut report = ConfigReport::default();
        for applied in &recorded {
            let name = OptionName::new(applied.name.clone())?;
            let client = self.guard.client();
            let current = client.show_option(scope, &name, false).await?;
            if current.as_deref() != Some(applied.value.as_str()) {
                report.kept.push((
                    applied.name.clone(),
                    "it was changed after Craft set it; left as it is".to_owned(),
                ));
                continue;
            }
            match &applied.previous {
                Some(previous) => client.set_option(scope, &name, previous).await?,
                None => client.unset_option(scope, &name).await?,
            }
            report.changed.push(applied.name.clone());
        }
        if !recorded.is_empty() {
            self.store(session, Vec::new()).await?;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::tmux::command::{NewSession, PaneCommand};
    use crate::tmux::fixtures::{FakeTmux, client_for, user_client_for};
    use crate::tmux::ids::WorkspaceId;

    async fn setup(fake: &FakeTmux, dir: &TempDir) -> (ManagedConfig<FakeTmux>, SessionId) {
        let guard = TmuxGuard::open(client_for(fake), dir.path().join("registry.json"))
            .await
            .unwrap();
        let created = guard
            .create_session(
                &spec(),
                Some(&WorkspaceId::new("ws").unwrap()),
                Some("shell"),
            )
            .await
            .unwrap();
        (ManagedConfig::new(guard), created.session)
    }

    fn spec() -> NewSession {
        NewSession {
            name: "craft-main".into(),
            window_name: None,
            start_dir: std::env::temp_dir(),
            size: None,
            command: PaneCommand::DefaultShell,
        }
    }

    #[test]
    fn the_managed_set_is_small_and_session_scoped() {
        assert_eq!(MANAGED_OPTIONS.len(), 3);
        for option in MANAGED_OPTIONS {
            assert!(OptionName::new(option.name).is_ok());
            assert!(!option.name.starts_with('@'));
            assert!(!option.rationale.is_empty());
        }
    }

    #[tokio::test]
    async fn plan_inspects_without_changing_anything() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, session) = setup(&fake, &dir).await;
        let before = fake.commands_named("set-option").len();
        let plan = config.plan(session).await.unwrap();
        assert!(plan.changes_anything());
        assert_eq!(plan.items.len(), 3);
        let history = &plan.items[0];
        assert_eq!(history.option, "history-limit");
        assert_eq!(history.session_value, None);
        assert_eq!(history.effective.as_deref(), Some("2000"));
        assert_eq!(history.action, PlanAction::Set);
        assert!(!history.set_by_craft);
        assert_eq!(fake.commands_named("set-option").len(), before);
        assert!(
            fake.session_options(session)
                .keys()
                .all(|k| k.starts_with('@'))
        );
    }

    #[tokio::test]
    async fn apply_sets_only_unset_options_and_revert_restores() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, session) = setup(&fake, &dir).await;
        // The session already has its own status-left: it must survive.
        fake.force_session_option(session, "status-left", "mine ");

        let report = config.apply(session, ConfigOptIn::by_user()).await.unwrap();
        assert_eq!(report.changed, ["history-limit", "renumber-windows"]);
        assert_eq!(report.kept.len(), 1);
        assert_eq!(report.kept[0].0, "status-left");
        let options = fake.session_options(session);
        assert_eq!(options["history-limit"], "50000");
        assert_eq!(options["renumber-windows"], "on");
        assert_eq!(options["status-left"], "mine ", "never overwritten");

        // Every write was scoped to the managed session.
        for command in fake.commands_named("set-option") {
            assert!(
                !command.iter().any(|arg| arg == "-g" || arg == "-s"),
                "{command:?}"
            );
            assert!(
                command.windows(2).any(|pair| pair[0] == "-t"),
                "{command:?}"
            );
        }

        // Applying again is a no-op, and the plan says Craft set the values.
        let again = config.apply(session, ConfigOptIn::by_user()).await.unwrap();
        assert!(again.changed.is_empty());
        let plan = config.plan(session).await.unwrap();
        assert!(!plan.changes_anything());
        assert!(plan.items[0].set_by_craft);
        assert_eq!(plan.items[0].action, PlanAction::AlreadySet);
        assert!(!plan.items[2].set_by_craft);
        assert_eq!(plan.items[2].action, PlanAction::KeepExisting);

        // The user changes one option after Craft set it.
        fake.force_session_option(session, "renumber-windows", "off");
        let reverted = config.revert(session).await.unwrap();
        assert_eq!(reverted.changed, ["history-limit"]);
        assert_eq!(reverted.kept.len(), 1);
        assert_eq!(reverted.kept[0].0, "renumber-windows");
        let options = fake.session_options(session);
        assert!(!options.contains_key("history-limit"), "back to inherited");
        assert_eq!(
            options["renumber-windows"], "off",
            "the user's change stays"
        );
        assert_eq!(options["status-left"], "mine ");

        // Nothing is tracked any more.
        assert_eq!(
            config.revert(session).await.unwrap(),
            ConfigReport::default()
        );
    }

    #[tokio::test]
    async fn revert_works_after_a_restart_of_the_tui() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, session) = setup(&fake, &dir).await;
        config.apply(session, ConfigOptIn::by_user()).await.unwrap();
        drop(config);

        let guard = TmuxGuard::open(client_for(&fake), dir.path().join("registry.json"))
            .await
            .unwrap();
        let config = ManagedConfig::new(guard);
        let reverted = config.revert(session).await.unwrap();
        assert_eq!(reverted.changed.len(), 3);
        assert!(
            fake.session_options(session)
                .keys()
                .all(|k| k.starts_with('@'))
        );
    }

    #[tokio::test]
    async fn a_failed_apply_can_still_be_reverted() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, session) = setup(&fake, &dir).await;
        // Let the first managed option through and fail the second.
        let config = config.only(&["history-limit", "renumber-windows"]);
        assert_eq!(config.options().len(), 2);
        let result = {
            // `fail_next` matches the next set-option, so apply one first.
            let single = ManagedConfig::new(config.guard.clone()).only(&["history-limit"]);
            single.apply(session, ConfigOptIn::by_user()).await.unwrap();
            fake.fail_next("set-option", "value is invalid: on");
            config.apply(session, ConfigOptIn::by_user()).await
        };
        assert!(matches!(result, Err(TmuxError::CommandFailed { .. })));
        let options = fake.session_options(session);
        assert_eq!(options["history-limit"], "50000");
        assert!(!options.contains_key("renumber-windows"));
        // Revert undoes what was set and tolerates the record of what was not.
        let reverted = config.revert(session).await.unwrap();
        assert_eq!(reverted.changed, ["history-limit"]);
        assert_eq!(reverted.kept.len(), 1);
        assert!(!fake.session_options(session).contains_key("history-limit"));
    }

    #[tokio::test]
    async fn configuration_is_refused_outside_craft_owned_sessions() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, session) = setup(&fake, &dir).await;
        let (user_session, _, _) = fake.user_session("mine");

        // A session Craft did not create, even on the managed socket.
        for result in [
            config.plan(user_session).await.map(drop),
            config
                .apply(user_session, ConfigOptIn::by_user())
                .await
                .map(drop),
            config.revert(user_session).await.map(drop),
        ] {
            assert!(
                matches!(result, Err(TmuxError::Refused { .. })),
                "{result:?}"
            );
        }
        assert!(fake.session_options(user_session).is_empty());

        // The user's default server, even for a session Craft created there.
        let guard = TmuxGuard::open(user_client_for(&fake), dir.path().join("registry.json"))
            .await
            .unwrap();
        assert!(guard.prove(session).await.is_ok(), "same fake server");
        let on_default = ManagedConfig::new(guard);
        let error = on_default
            .apply(session, ConfigOptIn::by_user())
            .await
            .unwrap_err();
        assert!(matches!(&error, TmuxError::Refused { reason } if reason.contains("default")));
        assert!(!fake.session_options(session).contains_key("history-limit"));
    }
}
