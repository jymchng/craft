//! Per-principal hub preferences: pins, manual order, grouping.
//!
//! Small and validated. Session ids in the lists are not checked for
//! visibility: they only order rows the principal can already see, and an
//! id of an invisible or deleted session is ignored by clients.

use std::collections::HashSet;

use craft_domain::ids::SessionId;
use serde::{Deserialize, Serialize};

use super::super::error::{ServiceError, ServiceResult};

/// Most pinned sessions.
pub const MAX_PINNED: usize = 100;
/// Most sessions with a manual position.
pub const MAX_ORDERED: usize = 1000;
/// Most collapsed groups.
pub const MAX_COLLAPSED: usize = 32;
/// Longest group key.
pub const MAX_GROUP_KEY: usize = 64;

/// How the hub groups rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupMode {
    /// By attention and status (`Needs you`, `Running`, ...).
    #[default]
    Status,
    /// By workspace.
    Workspace,
}

/// A principal's hub preferences.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubPreferences {
    /// Pinned sessions, in pin order.
    #[serde(default)]
    pub pinned: Vec<SessionId>,
    /// Manual order (earlier first); sessions not listed keep the default
    /// order after the listed ones.
    #[serde(default)]
    pub order: Vec<SessionId>,
    /// Grouping.
    #[serde(default)]
    pub group_mode: GroupMode,
    /// Collapsed group keys (`needs_you`, `running`, `workspace:<id>`, ...):
    /// `[a-z0-9_:.-]`, at most 64 bytes each.
    #[serde(default)]
    pub collapsed_groups: Vec<String>,
}

impl HubPreferences {
    /// Enforce the bounds and uniqueness rules.
    pub fn validate(&self) -> ServiceResult<()> {
        if self.pinned.len() > MAX_PINNED {
            return Err(ServiceError::validation(
                "pinned",
                format!("at most {MAX_PINNED} sessions"),
            ));
        }
        if self.order.len() > MAX_ORDERED {
            return Err(ServiceError::validation(
                "order",
                format!("at most {MAX_ORDERED} sessions"),
            ));
        }
        unique(&self.pinned, "pinned")?;
        unique(&self.order, "order")?;
        if self.collapsed_groups.len() > MAX_COLLAPSED {
            return Err(ServiceError::validation(
                "collapsed_groups",
                format!("at most {MAX_COLLAPSED} groups"),
            ));
        }
        let mut seen = HashSet::new();
        for g in &self.collapsed_groups {
            let ok = !g.is_empty()
                && g.len() <= MAX_GROUP_KEY
                && g.bytes().all(|b| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || matches!(b, b'_' | b':' | b'.' | b'-')
                });
            if !ok {
                return Err(ServiceError::validation(
                    "collapsed_groups",
                    "group keys are 1-64 characters of [a-z0-9_:.-]",
                ));
            }
            if !seen.insert(g.as_str()) {
                return Err(ServiceError::validation(
                    "collapsed_groups",
                    "duplicate group key",
                ));
            }
        }
        Ok(())
    }
}

fn unique(ids: &[SessionId], field: &str) -> ServiceResult<()> {
    let mut seen = HashSet::with_capacity(ids.len());
    if ids.iter().all(|id| seen.insert(*id)) {
        Ok(())
    } else {
        Err(ServiceError::validation(field, "duplicate session id"))
    }
}

/// Preferences with their revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferencesView {
    /// The preferences (defaults when never set).
    pub preferences: HubPreferences,
    /// Revision (0 when never set).
    pub revision: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation() {
        let s = SessionId::new();
        let ok = HubPreferences {
            pinned: vec![s],
            order: vec![s],
            group_mode: GroupMode::Workspace,
            collapsed_groups: vec!["needs_you".into(), "workspace:ws_1".into()],
        };
        assert!(ok.validate().is_ok());
        let dup = HubPreferences {
            pinned: vec![s, s],
            ..HubPreferences::default()
        };
        assert!(dup.validate().is_err());
        let bad = HubPreferences {
            collapsed_groups: vec!["Needs You".into()],
            ..HubPreferences::default()
        };
        assert!(bad.validate().is_err());
        let many = HubPreferences {
            pinned: (0..=MAX_PINNED).map(|_| SessionId::new()).collect(),
            ..HubPreferences::default()
        };
        assert!(many.validate().is_err());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        assert!(serde_json::from_str::<HubPreferences>(r#"{"pinned":[],"x":1}"#).is_err());
        let p: HubPreferences = serde_json::from_str("{}").expect("defaults");
        assert_eq!(p, HubPreferences::default());
    }
}
