//! State of permission modes, the rule listing (`/permissions`) and the
//! skill catalog (`/skills`, `/<skill-name>`).
//!
//! Two halves with different owners, like the rest of the state:
//!
//! * [`PermissionsCache`] is application state: the answers of
//!   `permission.list_policies` and `skill.list`, written only by the
//!   response reducer and tied to the session they were asked for.
//! * [`PermissionsUi`] is presentation state: the permission mode the user
//!   asked for while a change is on its way, the text `/plan <text>` sends
//!   once plan mode is on, the rejected approval whose feedback the composer
//!   collects, and the selections of the two overlays.
//!
//! The permission mode itself is durable session state on the daemon
//! (`Session::permission_mode`, `session.permission_mode.changed`); this
//! client only ever asks for a change and shows what the server reports.

use craft_protocol::dto::{
    DefinitionScope, EffectivePolicyRule, PermissionMode, PolicySource, Session, SkillInfo,
};
use craft_protocol::ids::{ApprovalId, SessionId};
use craft_protocol::methods::{PermissionListPoliciesResult, SkillListResult};

/// Rules asked for per `permission.list_policies` page.
pub const POLICY_PAGE: u32 = 200;
/// Pages of `permission.list_policies` followed at most.
pub const MAX_POLICY_PAGES: usize = 5;
/// Skills one `turn.start` may activate (the daemon's limit).
pub const MAX_TURN_SKILLS: usize = 16;
/// Bytes of argument text per activated skill (the daemon's limit).
pub const MAX_SKILL_ARGUMENT_BYTES: usize = 4 * 1024;

/// What the daemon said about the permissions and skills of the open
/// session (application layer).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PermissionsCache {
    /// The session these answers belong to.
    pub session: Option<SessionId>,
    /// `permission.list_policies` (every page that was followed).
    pub policies: Option<PermissionListPoliciesResult>,
    /// More rules exist than were loaded.
    pub policies_truncated: bool,
    /// Why the rules could not be listed.
    pub policies_error: Option<String>,
    /// `skill.list` with the session's workspace.
    pub skills: Option<SkillListResult>,
    /// Why the skills could not be listed.
    pub skills_error: Option<String>,
}

impl PermissionsCache {
    /// Forgets everything that belongs to the previous session.
    pub fn reset_session(&mut self, session: Option<SessionId>) {
        *self = Self {
            session,
            ..Self::default()
        };
    }

    /// Whether the operator enabled `bypass` (known from
    /// `permission.list_policies`; `false` until it was asked).
    #[must_use]
    pub fn bypass_enabled(&self) -> bool {
        self.policies
            .as_ref()
            .is_some_and(|p| p.bypass_mode_enabled)
    }

    /// The installed skill called `name`.
    #[must_use]
    pub fn skill(&self, name: &str) -> Option<&SkillInfo> {
        self.skills.as_ref()?.items.iter().find(|s| s.name == name)
    }
}

/// The tabs of the `/skills` overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillsTab {
    /// Installed skills with the selected one's details.
    #[default]
    Installed,
    /// Skills hidden by another of the same name.
    Shadowed,
    /// Lock entries whose skill is not installed.
    Missing,
    /// Problems found while loading.
    Problems,
}

impl SkillsTab {
    /// Every tab, in display order.
    pub const ALL: [Self; 4] = [
        Self::Installed,
        Self::Shadowed,
        Self::Missing,
        Self::Problems,
    ];

    /// The tab after (or before) this one.
    #[must_use]
    pub fn step(self, forward: bool) -> Self {
        let at = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        let len = Self::ALL.len();
        Self::ALL[if forward {
            (at + 1) % len
        } else {
            (at + len - 1) % len
        }]
    }
}

/// The `/skills` overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SkillsUi {
    /// Tab shown.
    pub tab: SkillsTab,
    /// Selected skill (Installed tab) or first row shown (other tabs).
    pub selected: usize,
}

/// The `/permissions` overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RulesUi {
    /// Selected rule, in display order ([`ordered_rules`]).
    pub selected: usize,
}

/// Presentation state of permission modes, rules and skills.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PermissionsUi {
    /// The mode the user asked for last while a change was on its way: the
    /// indicator shows it and it is sent once the pending change answered.
    pub wanted_mode: Option<PermissionMode>,
    /// Text of `/plan <text>`, sent as a message once plan mode is on.
    pub plan_text: Option<String>,
    /// The approval rejected with "No, and tell craft what to do
    /// differently": the next message from the composer is the feedback
    /// (a steer while the turn still runs).
    pub feedback: Option<ApprovalId>,
    /// The `/permissions` overlay.
    pub rules: RulesUi,
    /// The `/skills` overlay.
    pub skills: SkillsUi,
}

/// The permission mode of `session` (servers that predate modes report
/// none: `default`).
#[must_use]
pub fn mode_of(session: &Session) -> PermissionMode {
    session.permission_mode.unwrap_or(PermissionMode::Default)
}

/// The mode Shift+Tab moves to from `current`: Claude Code's cycle
/// default, accept edits, plan, then `bypass` only when the operator
/// enabled it, and back to default.
#[must_use]
pub fn next_mode(current: PermissionMode, bypass_enabled: bool) -> PermissionMode {
    match current {
        PermissionMode::Default => PermissionMode::AcceptEdits,
        PermissionMode::AcceptEdits => PermissionMode::Plan,
        PermissionMode::Plan if bypass_enabled => PermissionMode::Bypass,
        PermissionMode::Plan | PermissionMode::Bypass | PermissionMode::Unknown => {
            PermissionMode::Default
        }
    }
}

/// Words for a mode in messages ("Switched to accept edits").
#[must_use]
pub const fn mode_words(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Default => "default mode (ask before acting)",
        PermissionMode::AcceptEdits => "accept edits",
        PermissionMode::Plan => "plan mode",
        PermissionMode::Bypass => "bypass permissions",
        PermissionMode::Unknown => "an unknown mode",
    }
}

/// The footer text of a mode without its glyph, as Claude Code words it
/// (`accept edits on`, `plan mode on`); `None` for the default mode, which
/// shows nothing.
#[must_use]
pub const fn indicator_words(mode: PermissionMode) -> Option<&'static str> {
    match mode {
        PermissionMode::Default => None,
        PermissionMode::AcceptEdits => Some("accept edits on"),
        PermissionMode::Plan => Some("plan mode on"),
        PermissionMode::Bypass => Some("bypass permissions on"),
        PermissionMode::Unknown => Some("unknown permission mode"),
    }
}

/// The heading of a rule source in `/permissions`.
#[must_use]
pub const fn source_heading(source: PolicySource) -> &'static str {
    match source {
        PolicySource::Config => "Configured rules (daemon configuration)",
        PolicySource::Grant => "Grants (workspace and project)",
        PolicySource::Session => "Session grants",
        PolicySource::Unknown => "Other sources (newer server)",
    }
}

const fn source_rank(source: PolicySource) -> u8 {
    match source {
        PolicySource::Config => 0,
        PolicySource::Grant => 1,
        PolicySource::Session => 2,
        PolicySource::Unknown => 3,
    }
}

/// The rules in display order: grouped by source (config, grant, session,
/// others), the server's order within a group.
#[must_use]
pub fn ordered_rules(result: &PermissionListPoliciesResult) -> Vec<&EffectivePolicyRule> {
    let mut rules: Vec<&EffectivePolicyRule> = result.items.iter().collect();
    rules.sort_by_key(|rule| source_rank(rule.source));
    rules
}

/// Whether a rule can be revoked from the TUI: grants only (configured
/// rules live in the daemon's configuration file).
#[must_use]
pub fn revocable(rule: &EffectivePolicyRule) -> bool {
    matches!(rule.source, PolicySource::Grant | PolicySource::Session) && !rule.expired
}

/// What a rule applies to, in one phrase: the command, pattern or tool,
/// else the category, else everything.
#[must_use]
pub fn rule_target(rule: &EffectivePolicyRule) -> String {
    let what = rule
        .command
        .clone()
        .or_else(|| rule.pattern.clone())
        .or_else(|| rule.tool.clone());
    match (what, rule.category) {
        (Some(what), Some(category)) => format!("{} {what}", category.as_str().replace('_', " ")),
        (Some(what), None) => what,
        (None, Some(category)) => format!("any {}", category.as_str().replace('_', " ")),
        (None, None) => "everything".to_owned(),
    }
}

/// The word for a skill's provenance.
#[must_use]
pub const fn scope_word(scope: DefinitionScope) -> &'static str {
    match scope {
        DefinitionScope::Builtin => "built-in",
        DefinitionScope::User => "user",
        DefinitionScope::Project => "project",
        DefinitionScope::Unknown => "other",
    }
}

/// Splits a composer line `/<name> [arguments]` into the name (lower case,
/// as slash commands are matched) and the arguments.
#[must_use]
pub fn split_slash(line: &str) -> Option<(String, &str)> {
    let body = line.trim().strip_prefix('/')?;
    let (name, args) = match body.split_once(char::is_whitespace) {
        Some((name, args)) => (name, args.trim()),
        None => (body, ""),
    };
    (!name.is_empty()).then(|| (name.to_ascii_lowercase(), args))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_cycle_follows_claude_code_and_offers_bypass_only_when_enabled() {
        let mut mode = PermissionMode::Default;
        let mut seen = Vec::new();
        for _ in 0..4 {
            mode = next_mode(mode, false);
            seen.push(mode);
        }
        assert_eq!(
            seen,
            [
                PermissionMode::AcceptEdits,
                PermissionMode::Plan,
                PermissionMode::Default,
                PermissionMode::AcceptEdits
            ]
        );
        assert_eq!(
            next_mode(PermissionMode::Plan, true),
            PermissionMode::Bypass
        );
        assert_eq!(
            next_mode(PermissionMode::Bypass, true),
            PermissionMode::Default
        );
        assert_eq!(
            next_mode(PermissionMode::Unknown, true),
            PermissionMode::Default
        );
        assert_eq!(indicator_words(PermissionMode::Default), None);
        assert_eq!(
            indicator_words(PermissionMode::AcceptEdits),
            Some("accept edits on")
        );
    }

    #[test]
    fn slash_lines_split_into_name_and_arguments() {
        assert_eq!(
            split_slash("/Shout  hello world "),
            Some(("shout".to_owned(), "hello world"))
        );
        assert_eq!(split_slash("/review"), Some(("review".to_owned(), "")));
        assert_eq!(split_slash("/"), None);
        assert_eq!(split_slash("hello"), None);
    }

    #[test]
    fn skills_tabs_wrap() {
        assert_eq!(SkillsTab::Installed.step(false), SkillsTab::Problems);
        assert_eq!(SkillsTab::Problems.step(true), SkillsTab::Installed);
    }
}
