//! How `craft -p` answers an approval request that reaches it.
//!
//! The daemon applies the configured permission policy first: requests that
//! policy allows or denies never reach a client. What remains needs a person,
//! and a headless run has none, so it is decided here from the run's flags,
//! through `permission.approve` / `permission.reject` (audited with the run's
//! reason). Nothing ever waits silently.
//!
//! `--permission-mode plan` is enforced by the daemon: the run sets the
//! session's durable `plan` mode (`session.set_permission_mode`), so every
//! mutating action is denied there and never reaches this policy; a read that
//! still needs approval is approved here. The other modes are this
//! client-side mapping (`acceptEdits` / `bypassPermissions` would need
//! approval rights and, for `bypass`, an operator switch in the daemon).

use crate::cli::PermissionModeArg;

/// Permission categories `acceptEdits` approves.
const EDIT_CATEGORIES: [&str; 2] = ["filesystem_read", "filesystem_write"];
/// Permission categories `plan` approves (the daemon denies mutations).
const READ_CATEGORIES: [&str; 1] = ["filesystem_read"];

/// What to do with one approval request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Approve it (scope `once`), with this comment.
    Approve(String),
    /// Reject it, with this comment; the turn continues and the model is told.
    Reject(String),
    /// Reject it and end the run: the turn is cancelled, exit code 11.
    Fail(String),
}

/// The run's approval policy.
#[derive(Debug, Clone, Default)]
pub struct HeadlessPolicy {
    /// `--permission-mode`.
    pub mode: PermissionModeArg,
    /// `--allowedTools`, as craft tool ids.
    pub allowed_tools: Vec<String>,
}

impl HeadlessPolicy {
    /// Decides a request for `categories` made by `tool` (when known).
    #[must_use]
    pub fn decide(&self, categories: &[String], tool: Option<&str>) -> Decision {
        if let Some(tool) = tool
            && self.allowed_tools.iter().any(|allowed| allowed == tool)
        {
            return Decision::Approve(format!("craft -p: {tool} is in --allowedTools"));
        }
        match self.mode {
            PermissionModeArg::BypassPermissions => {
                Decision::Approve("craft -p --permission-mode bypassPermissions".to_owned())
            }
            PermissionModeArg::AcceptEdits
                if !categories.is_empty()
                    && categories
                        .iter()
                        .all(|c| EDIT_CATEGORIES.contains(&c.as_str())) =>
            {
                Decision::Approve("craft -p --permission-mode acceptEdits".to_owned())
            }
            PermissionModeArg::Plan
                if !categories.is_empty()
                    && categories
                        .iter()
                        .all(|c| READ_CATEGORIES.contains(&c.as_str())) =>
            {
                Decision::Approve("craft -p --permission-mode plan (read-only)".to_owned())
            }
            PermissionModeArg::DontAsk => Decision::Reject(
                "craft -p --permission-mode dontAsk: not pre-approved, so it was declined"
                    .to_owned(),
            ),
            PermissionModeArg::Default
            | PermissionModeArg::AcceptEdits
            | PermissionModeArg::Plan => Decision::Fail(
                "craft -p: nobody can approve this in a headless run; allow it with \
                 --allowedTools or --permission-mode"
                    .to_owned(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cats(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn default_mode_fails_unless_the_tool_is_allowed() {
        let policy = HeadlessPolicy {
            mode: PermissionModeArg::Default,
            allowed_tools: vec!["shell_run".into()],
        };
        let shell = cats(&["shell_execution"]);
        assert!(matches!(
            policy.decide(&shell, Some("shell_run")),
            Decision::Approve(_)
        ));
        assert!(matches!(
            policy.decide(&shell, Some("fs_write")),
            Decision::Fail(_)
        ));
        assert!(matches!(policy.decide(&shell, None), Decision::Fail(_)));
    }

    #[test]
    fn accept_edits_approves_only_file_access() {
        let policy = HeadlessPolicy {
            mode: PermissionModeArg::AcceptEdits,
            allowed_tools: vec![],
        };
        assert!(matches!(
            policy.decide(&cats(&["filesystem_write"]), Some("fs_write")),
            Decision::Approve(_)
        ));
        assert!(matches!(
            policy.decide(&cats(&["filesystem_write", "shell_execution"]), None),
            Decision::Fail(_)
        ));
        assert!(matches!(policy.decide(&[], None), Decision::Fail(_)));
    }

    #[test]
    fn plan_approves_reads_only() {
        let policy = HeadlessPolicy {
            mode: PermissionModeArg::Plan,
            allowed_tools: vec![],
        };
        assert!(matches!(
            policy.decide(&cats(&["filesystem_read"]), Some("fs_read")),
            Decision::Approve(_)
        ));
        assert!(matches!(
            policy.decide(&cats(&["filesystem_write"]), Some("fs_write")),
            Decision::Fail(_)
        ));
        assert!(matches!(policy.decide(&[], None), Decision::Fail(_)));
    }

    #[test]
    fn bypass_approves_and_dont_ask_rejects_everything() {
        let bypass = HeadlessPolicy {
            mode: PermissionModeArg::BypassPermissions,
            allowed_tools: vec![],
        };
        assert!(matches!(
            bypass.decide(&cats(&["credential_access"]), None),
            Decision::Approve(_)
        ));
        let dont_ask = HeadlessPolicy {
            mode: PermissionModeArg::DontAsk,
            allowed_tools: vec![],
        };
        assert!(matches!(
            dont_ask.decide(&cats(&["filesystem_write"]), None),
            Decision::Reject(_)
        ));
    }
}
