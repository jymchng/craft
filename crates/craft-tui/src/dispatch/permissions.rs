//! Permission modes, grant feedback, the rule listing and skills in the
//! dispatcher.
//!
//! Like the rest of the dispatcher this is pure: handlers check UI-level
//! preconditions (a session is open, the server lists the method) and emit
//! requests; the daemon enforces modes, decides grants and resolves skills,
//! and its refusals come back as typed failures matched on the JSON-RPC
//! code and `details`, never on message text.
//!
//! * **Modes.** Shift+Tab asks for the next mode of Claude Code's cycle
//!   (`default`, `accept_edits`, `plan`, then `bypass` only when
//!   `permission.list_policies` reports it enabled). While a change is on
//!   its way further presses are coalesced into
//!   [`PermissionsUi::wanted_mode`](crate::state::permissions::PermissionsUi),
//!   which the indicator shows, and sent when the change answers, so rapid
//!   presses never race each other on the wire.
//! * **Grants.** The answer of `permission.approve` says whether the
//!   requested "don't ask again" grant was created or why it was refused;
//!   a refused grant never undoes the approval, and the notice says both.
//! * **Feedback.** "No, and tell craft what to do differently" rejects and
//!   makes the next composer message the feedback: a steer while the turn
//!   still runs, else a new message.
//! * **Skills.** `/<skill-name> [arguments]` sends a turn that activates the
//!   skill through `turn.start` `skills`.

use craft_protocol::dto::{
    ApprovalRequest, ApprovalScope, ApprovalStatus, PermissionMode, SkillActivation,
};
use craft_protocol::ids::{PolicyId, SessionId};

use super::Cx;
use crate::actions::{AppCommand, ClientAction};
use crate::client::{ClientRequest, ResponseData};
use crate::events::{ErrorClass, FailureKind, TuiFailure};
use crate::navigation::routes;
use crate::state::permissions::{
    MAX_SKILL_ARGUMENT_BYTES, mode_of, mode_words, next_mode, split_slash,
};
use crate::state::{NOT_AVAILABLE, NoticeLevel};

/// `-32601`: the server does not implement the method.
const METHOD_NOT_FOUND: i64 = -32601;
/// `-32002`: the caller lacks the right.
const AUTHORIZATION: i64 = -32002;
/// `-32009`: the capability is switched off or not negotiated.
const UNSUPPORTED_CAPABILITY: i64 = -32009;

/// True for the requests this module answers.
pub(super) const fn is_permission(request: &ClientRequest) -> bool {
    matches!(
        request,
        ClientRequest::SetPermissionMode { .. }
            | ClientRequest::ListPolicies { .. }
            | ClientRequest::RevokePolicy { .. }
            | ClientRequest::ListSkills { .. }
    )
}

impl Cx<'_> {
    /// The reads: the rules in effect and the skill catalog.
    pub(super) fn permission_read(&mut self, action: &ClientAction) {
        let caps = self.state.client.caps.controls;
        let session = self.open_id();
        match action {
            ClientAction::LoadPolicies => match (caps.list_policies, session) {
                (true, Some(session_id)) => {
                    self.request(ClientRequest::ListPolicies { session_id });
                }
                (false, _) => self.notify(
                    NoticeLevel::Info,
                    format!("The permission rules are {NOT_AVAILABLE}"),
                ),
                (true, None) => {}
            },
            ClientAction::LoadSkills => {
                if caps.skill_list {
                    self.request(ClientRequest::ListSkills {
                        session_id: session,
                    });
                } else {
                    self.notify(
                        NoticeLevel::Info,
                        format!("The skill list is {NOT_AVAILABLE}"),
                    );
                }
            }
            _ => {}
        }
    }

    /// The permission commands on the open session.
    pub(super) fn permission_command(&mut self, session_id: SessionId, command: AppCommand) {
        match command {
            AppCommand::CyclePermissionMode => {
                if !self.modes_listed() {
                    return;
                }
                let bypass = self.state.app.permissions.bypass_enabled();
                let next = next_mode(self.shown_mode(), bypass);
                self.ask_mode(session_id, next);
            }
            AppCommand::SetPermissionMode(mode) => {
                if self.modes_listed() {
                    self.ask_mode(session_id, mode);
                }
            }
            AppCommand::Plan(text) => {
                if !self.modes_listed() {
                    if let Some(text) = text {
                        self.state.ui.conversation.composer.set_text(&text);
                    }
                    return;
                }
                let planning = self.shown_mode() == PermissionMode::Plan;
                match text {
                    Some(text) if planning => {
                        self.send_turn(session_id, text, Vec::new());
                    }
                    Some(text) => {
                        self.state.ui.permissions.plan_text = Some(text);
                        self.ask_mode(session_id, PermissionMode::Plan);
                    }
                    None if planning => self.ask_mode(session_id, PermissionMode::Default),
                    None => self.ask_mode(session_id, PermissionMode::Plan),
                }
            }
            AppCommand::RevokeGrant(policy_id) => self.revoke(session_id, &policy_id),
            AppCommand::ActivateSkill {
                name,
                arguments,
                line,
            } => self.activate_skill(session_id, name, arguments, line),
            _ => {}
        }
    }

    /// The mode the indicator shows: the one asked for while a change is on
    /// its way, else the session's.
    fn shown_mode(&self) -> PermissionMode {
        self.state.ui.permissions.wanted_mode.unwrap_or_else(|| {
            self.state
                .view()
                .map_or(PermissionMode::Default, |v| mode_of(&v.session))
        })
    }

    fn modes_listed(&mut self) -> bool {
        let listed = self.state.client.caps.controls.set_permission_mode;
        if !listed {
            self.notify(
                NoticeLevel::Warn,
                format!("Permission modes are {NOT_AVAILABLE}"),
            );
        }
        listed
    }

    /// Asks for `mode`, or remembers it while another change is pending.
    fn ask_mode(&mut self, session_id: SessionId, mode: PermissionMode) {
        let pending = self
            .state
            .client
            .is_pending(|r| matches!(r, ClientRequest::SetPermissionMode { .. }));
        if pending {
            self.state.ui.permissions.wanted_mode = Some(mode);
            return;
        }
        let current = self
            .state
            .view()
            .map_or(PermissionMode::Default, |v| mode_of(&v.session));
        if mode == current {
            self.state.ui.permissions.wanted_mode = None;
            self.after_mode(current);
            return;
        }
        self.state.ui.permissions.wanted_mode = Some(mode);
        if self
            .request(ClientRequest::SetPermissionMode { session_id, mode })
            .is_none()
        {
            self.state.ui.permissions.wanted_mode = None;
            self.notify(
                NoticeLevel::Error,
                "Too many requests are pending; try again",
            );
        }
    }

    /// The session is in `mode` now: send the text `/plan <text>` kept.
    fn after_mode(&mut self, mode: PermissionMode) {
        if mode == PermissionMode::Plan
            && let Some(text) = self.state.ui.permissions.plan_text.take()
            && let Some(session_id) = self.open_id()
        {
            self.send_turn(session_id, text, Vec::new());
        }
    }

    fn revoke(&mut self, session_id: SessionId, policy_id: &PolicyId) {
        if !self.state.client.caps.controls.update_policy {
            self.notify(
                NoticeLevel::Warn,
                format!(
                    "Revoking grants is {NOT_AVAILABLE} (`permission.update_policy` is not \
                     listed)"
                ),
            );
            return;
        }
        let rule = self
            .state
            .app
            .permissions
            .policies
            .as_ref()
            .and_then(|p| p.items.iter().find(|r| &r.id == policy_id))
            .cloned();
        let Some(rule) = rule else {
            self.notify(NoticeLevel::Info, "That rule is no longer listed");
            return;
        };
        if !crate::state::permissions::revocable(&rule) {
            self.notify(
                NoticeLevel::Warn,
                "Only grants can be revoked here; configured rules live in the daemon's \
                 configuration file",
            );
            return;
        }
        self.request(ClientRequest::RevokePolicy {
            session_id,
            scope: rule.scope,
            scope_id: rule.scope_id,
            policy_id: rule.id,
        });
    }

    fn activate_skill(
        &mut self,
        session_id: SessionId,
        name: String,
        arguments: Option<String>,
        line: String,
    ) {
        let skill = self.state.app.permissions.skill(&name).cloned();
        let Some(skill) = skill else {
            self.state.ui.conversation.composer.set_text(&line);
            self.notify(
                NoticeLevel::Warn,
                format!("/{name}: no such skill (try /skills)"),
            );
            return;
        };
        if !skill.available {
            self.state.ui.conversation.composer.set_text(&line);
            let why = skill
                .problem
                .unwrap_or_else(|| "it cannot be activated".to_owned());
            self.notify(
                NoticeLevel::Warn,
                format!("/{name}: the skill is unavailable: {why}"),
            );
            return;
        }
        if arguments
            .as_ref()
            .is_some_and(|a| a.len() > MAX_SKILL_ARGUMENT_BYTES)
        {
            self.state.ui.conversation.composer.set_text(&line);
            self.notify(
                NoticeLevel::Warn,
                format!(
                    "/{name}: the arguments are longer than {} KiB",
                    MAX_SKILL_ARGUMENT_BYTES / 1024
                ),
            );
            return;
        }
        let activation = SkillActivation { name, arguments };
        self.send_turn(session_id, line, vec![activation]);
    }

    /// A composer line `/<name> ...` that names an installed skill rather
    /// than a command becomes the skill's activation. Commands win over
    /// skills of the same name.
    pub(super) fn skill_line(&self, line: &str) -> Option<AppCommand> {
        let (name, args) = split_slash(line)?;
        if self.reg.commands.by_slash(&name).is_some() {
            return None;
        }
        let skill = self.state.app.permissions.skill(&name)?;
        Some(AppCommand::ActivateSkill {
            name: skill.name.clone(),
            arguments: (!args.is_empty()).then(|| args.to_owned()),
            line: line.trim().to_owned(),
        })
    }

    /// The rejection of `approval` from the conversation's prompt: the next
    /// composer message is the feedback.
    pub(super) fn expect_feedback(&mut self, approval: &ApprovalRequest) {
        if self.on_conversation() && self.state.session_id() == Some(&approval.session_id) {
            self.state.ui.permissions.feedback = Some(approval.id.clone());
        }
    }

    /// Takes the pending feedback, if any: true when `text` was sent as
    /// the feedback (a steer of the running turn).
    pub(super) fn send_feedback(&mut self, text: &str) -> bool {
        if self.state.ui.permissions.feedback.take().is_none() {
            return false;
        }
        let running = self
            .state
            .view()
            .is_some_and(|v| v.running_turn().is_some());
        if running && let Some(session_id) = self.open_id() {
            self.steer(session_id, text.to_owned());
            return true;
        }
        false
    }
}

/// What became of an approval decision this client made, as a notice.
#[must_use]
pub(super) fn decision_notice(
    approval: &ApprovalRequest,
    scope: Option<ApprovalScope>,
    grant: Option<&craft_protocol::dto::GrantResult>,
    feedback: bool,
) -> (NoticeLevel, String) {
    let action = &approval.action_description;
    match approval.status {
        ApprovalStatus::Approved => {
            let wider = scope.filter(|s| *s != ApprovalScope::Once);
            match (wider, grant) {
                (Some(_), Some(grant)) if grant.created => (
                    NoticeLevel::Success,
                    format!("Approved: {action}; {}", allowed_words(grant.scope)),
                ),
                (Some(scope), Some(grant)) => {
                    let reason = grant
                        .refused_reason
                        .clone()
                        .or_else(|| grant.refused_code.clone())
                        .unwrap_or_else(|| "the server refused the grant".to_owned());
                    (
                        NoticeLevel::Warn,
                        format!(
                            "Approved once: {action}. Not remembered {}: {reason}",
                            scope_words(scope)
                        ),
                    )
                }
                (Some(scope), None) => (
                    NoticeLevel::Success,
                    format!(
                        "Approved: {action} (approval {} was requested; the server does not \
                         report whether that grant was created)",
                        scope_words(scope)
                    ),
                ),
                (None, _) => (NoticeLevel::Success, format!("Approved: {action}")),
            }
        }
        ApprovalStatus::Rejected if feedback => (
            NoticeLevel::Info,
            format!("Rejected: {action}. Tell craft what to do differently below"),
        ),
        status => {
            let mut text = status.as_str().replace('_', " ");
            if let Some(first) = text.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            (NoticeLevel::Info, format!("{text}: {action}"))
        }
    }
}

/// "for this session", "in this workspace", ...
#[must_use]
pub fn scope_words(scope: ApprovalScope) -> &'static str {
    match scope {
        ApprovalScope::Session => "for this session",
        ApprovalScope::Workspace => "in this workspace",
        ApprovalScope::Project => "in this project",
        ApprovalScope::Once | ApprovalScope::Unknown => "for this request",
    }
}

fn allowed_words(scope: ApprovalScope) -> String {
    format!("allowed {} from now on", scope_words(scope))
}

/// Reduces a successful answer. Returns the pair when it is not a
/// permission request.
pub(super) fn on_success(
    cx: &mut Cx<'_>,
    request: ClientRequest,
    data: ResponseData,
) -> Option<(ClientRequest, ResponseData)> {
    match (request, data) {
        (ClientRequest::SetPermissionMode { .. }, ResponseData::PermissionModeSet(session)) => {
            let session = *session;
            let applied = mode_of(&session);
            if let Some(view) = cx.state.app.open.as_mut()
                && view.session.id == session.id
                && view.session.revision <= session.revision
            {
                view.session = session.clone();
                view.touch();
            }
            let open = cx.state.session_id() == Some(&session.id);
            let session_id = session.id.clone();
            cx.state.app.upsert_session(session);
            let wanted = cx.state.ui.permissions.wanted_mode.take();
            let now = cx.state.now;
            cx.state.ui.notifications.log_only(
                NoticeLevel::Info,
                format!("Permission mode: {}", mode_words(applied)),
                now,
            );
            match wanted {
                Some(next) if next != applied && open => cx.ask_mode(session_id, next),
                _ if open => cx.after_mode(applied),
                _ => {}
            }
        }
        (
            ClientRequest::ListPolicies { session_id },
            ResponseData::Policies { result, truncated },
        ) => {
            if cx.state.session_id() == Some(&session_id) {
                let permissions = &mut cx.state.app.permissions;
                permissions.policies = Some(*result);
                permissions.policies_truncated = truncated;
                permissions.policies_error = None;
                let len = permissions.policies.as_ref().map_or(0, |p| p.items.len());
                let rules = &mut cx.state.ui.permissions.rules;
                rules.selected = rules.selected.min(len.saturating_sub(1));
            }
        }
        (ClientRequest::RevokePolicy { .. }, ResponseData::Revoked) => {
            cx.notify(NoticeLevel::Success, "Grant revoked");
            cx.push(ClientAction::LoadPolicies);
        }
        (ClientRequest::ListSkills { session_id }, ResponseData::Skills(result)) => {
            if cx.state.session_id().cloned() == session_id {
                let permissions = &mut cx.state.app.permissions;
                permissions.skills = Some(*result);
                permissions.skills_error = None;
            }
        }
        (request, data) => return Some((request, data)),
    }
    None
}

fn missing(failure: &TuiFailure) -> bool {
    failure.rpc_code == Some(METHOD_NOT_FOUND)
        || (failure.is_unsupported() && failure.rpc_code.is_none())
}

fn denied(failure: &TuiFailure) -> bool {
    failure.rpc_code == Some(AUTHORIZATION) || failure.class == ErrorClass::Authorization
}

/// Why `mode` was refused, in words.
#[must_use]
pub fn mode_refusal(mode: PermissionMode, failure: &TuiFailure) -> String {
    let words = mode_words(mode);
    if missing(failure) {
        return format!("Permission modes are {NOT_AVAILABLE}");
    }
    if denied(failure) {
        let need = match mode {
            PermissionMode::AcceptEdits | PermissionMode::Bypass => {
                "it pre-approves actions, so it needs the right to decide approvals (owner)"
            }
            _ => "it needs editor access to the session",
        };
        return format!("Cannot switch to {words}: not allowed for this client; {need}");
    }
    if mode == PermissionMode::Bypass
        && (failure.rpc_code == Some(UNSUPPORTED_CAPABILITY) || failure.is_unsupported())
    {
        return "Cannot switch to bypass permissions: the daemon operator has not enabled it \
                (`permissions.allow_bypass_mode`)"
            .to_owned();
    }
    format!("Cannot switch to {words}: {}", failure.message)
}

/// Reduces a failed permission request. Returns whether "retry" may repeat
/// it.
pub(super) fn on_failure(
    cx: &mut Cx<'_>,
    request: &ClientRequest,
    failure: &TuiFailure,
    level: NoticeLevel,
    message: String,
) -> bool {
    let now = cx.state.now;
    match request {
        ClientRequest::SetPermissionMode { mode, .. } => {
            let ui = &mut cx.state.ui.permissions;
            ui.wanted_mode = None;
            if let Some(text) = ui.plan_text.take() {
                let composer = &mut cx.state.ui.conversation.composer;
                if composer.is_empty() {
                    composer.set_text(&text);
                }
            }
            let level = if denied(failure) {
                NoticeLevel::Error
            } else {
                NoticeLevel::Warn
            };
            cx.notify(level, mode_refusal(*mode, failure));
            false
        }
        ClientRequest::ListPolicies { .. } => {
            let reason = if missing(failure) {
                format!("The permission rules are {NOT_AVAILABLE}")
            } else if denied(failure) {
                "This client may not list the session's rules".to_owned()
            } else {
                format!("The rules could not be loaded: {}", failure.message)
            };
            cx.state.app.permissions.policies_error = Some(reason.clone());
            if cx.state.ui.navigation.current().as_str() == routes::PERMISSIONS {
                cx.notify(level, reason);
            } else {
                cx.state.ui.notifications.log_only(level, message, now);
            }
            failure.is_retryable()
        }
        ClientRequest::RevokePolicy { .. } => {
            let text = if missing(failure) {
                format!("Revoking grants is {NOT_AVAILABLE}")
            } else if denied(failure) {
                "Cannot revoke the grant: only the owner of its scope may".to_owned()
            } else if failure.kind == FailureKind::NotFound {
                "That grant no longer exists".to_owned()
            } else {
                format!("The grant was not revoked: {}", failure.message)
            };
            cx.notify(NoticeLevel::Warn, text);
            cx.push(ClientAction::LoadPolicies);
            false
        }
        ClientRequest::ListSkills { .. } => {
            let reason = if missing(failure) {
                format!("The skill list is {NOT_AVAILABLE}")
            } else {
                format!("The skills could not be listed: {}", failure.message)
            };
            cx.state.app.permissions.skills_error = Some(reason.clone());
            if cx.state.ui.navigation.current().as_str() == routes::SKILLS {
                cx.notify(level, reason);
            } else {
                cx.state.ui.notifications.log_only(level, message, now);
            }
            false
        }
        _ => {
            cx.notify(level, message);
            true
        }
    }
}

/// A session event was applied: a grant this client cannot see being made
/// may change the rules, so a shown listing is refreshed.
pub(super) fn after_event(cx: &mut Cx<'_>, event_type: &str, live: bool) {
    if live
        && event_type == "permission.approved"
        && cx.state.ui.navigation.current().as_str() == routes::PERMISSIONS
    {
        cx.push(ClientAction::LoadPolicies);
    }
}

/// A session was opened (or closed with `None`): answers about the previous
/// one are dropped; the rules (for the `bypass` switch) and the skills (for
/// `/<skill-name>` completion) of the new one are asked for.
pub(super) fn session_changed(cx: &mut Cx<'_>, session: Option<SessionId>) {
    let opened = session.is_some();
    cx.state.app.permissions.reset_session(session);
    cx.state.ui.permissions = crate::state::permissions::PermissionsUi::default();
    if opened {
        let caps = cx.state.client.caps.controls;
        if caps.list_policies {
            cx.push(ClientAction::LoadPolicies);
        }
        if caps.skill_list {
            cx.push(ClientAction::LoadSkills);
        }
    }
}

/// A grant was created by this client's decision: a loaded listing is
/// refreshed.
pub(super) fn after_grant(cx: &mut Cx<'_>) {
    if cx.state.app.permissions.policies.is_some() {
        cx.push(ClientAction::LoadPolicies);
    }
}

#[cfg(test)]
mod tests;
