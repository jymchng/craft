//! Addressing and discovery (MSG-11, MSG-12, MSG-13).
//!
//! A session is addressed by
//!
//! 1. its full id (`ses_…`);
//! 2. its short id: the last eight hex characters of the UUID, bare or in
//!    brackets (`[25bdbf01]`), as `session.peers` lists it;
//! 3. the listed form `name [shortid]`;
//! 4. its name (the session title), compared case-insensitively after
//!    trimming;
//! 5. `parent` (the caller's parent session).
//!
//! The candidates are the sessions the caller may see (the same visibility
//! as `session.list`), archived sessions excluded. A name or short id that
//! matches several sessions is an `ambiguous_target` error listing the
//! candidates; it never picks one.

use craft_domain::entities::{MessageRelation, Session, short_session_id};
use craft_domain::ids::SessionId;
use serde_json::json;

use crate::ports::{ArchivedFilter, PageRequest, SessionFilter, SessionQuery, Versioned};
use crate::services::error::{ErrorKind, ServiceError, ServiceResult};
use crate::services::principal::Principal;
use crate::services::session::SessionService;

/// One session as discovery lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerEntry {
    /// The session.
    pub session_id: SessionId,
    /// Its short id (address form).
    pub short_id: String,
    /// Its name (the title).
    pub name: String,
    /// Execution status.
    pub status: craft_domain::state::SessionStatus,
    /// How it relates to the asking session.
    pub relation: Option<MessageRelation>,
    /// Parent session, for children.
    pub parent_session_id: Option<SessionId>,
    /// When it was created.
    pub started_at: chrono::DateTime<chrono::Utc>,
    /// Last activity.
    pub last_activity_at: chrono::DateTime<chrono::Utc>,
}

impl PeerEntry {
    pub(crate) fn of(session: &Session, relation: Option<MessageRelation>) -> Self {
        Self {
            session_id: session.id,
            short_id: short_session_id(&session.id),
            name: session.title.clone(),
            status: session.status,
            relation,
            parent_session_id: session.parent_session_id,
            started_at: session.created_at,
            last_activity_at: session.updated_at,
        }
    }

    /// `name [shortid]`, the form other sessions use to address it.
    #[must_use]
    pub fn address(&self) -> String {
        format!("{} [{}]", self.name, self.short_id)
    }
}

/// The answer of `session.peers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerDirectory {
    /// The asking session itself (not a target).
    pub own: PeerEntry,
    /// Every other visible session, most recently active first.
    pub peers: Vec<PeerEntry>,
    /// More sessions exist than the directory bound shows.
    pub truncated: bool,
}

/// How `sender` relates to `recipient`.
#[must_use]
pub fn relation_of(sender: &Session, recipient: &Session) -> MessageRelation {
    if sender.parent_session_id == Some(recipient.id) {
        MessageRelation::Child
    } else if recipient.parent_session_id == Some(sender.id) {
        MessageRelation::Parent
    } else if sender.parent_session_id.is_some()
        && sender.parent_session_id == recipient.parent_session_id
    {
        MessageRelation::Sibling
    } else {
        MessageRelation::Peer
    }
}

/// Visible, unarchived sessions, most recently active first (bounded).
pub(crate) async fn visible_sessions(
    sessions: &SessionService,
    principal: &Principal,
    bound: usize,
) -> ServiceResult<(Vec<Versioned<Session>>, bool)> {
    let mut out = Vec::new();
    let mut page = PageRequest::first(200);
    loop {
        let p = sessions
            .list(
                principal,
                SessionQuery {
                    filter: SessionFilter {
                        archived: ArchivedFilter::Exclude,
                        ..SessionFilter::default()
                    },
                    page: page.clone(),
                    ..SessionQuery::default()
                },
            )
            .await?;
        out.extend(p.items);
        if out.len() >= bound {
            out.truncate(bound);
            return Ok((out, true));
        }
        match p.next_cursor {
            Some(c) => page = PageRequest::after(c, 200),
            None => return Ok((out, false)),
        }
    }
}

/// Resolve `to` among `candidates` for `sender` (the sender itself is never
/// a match).
pub(crate) fn resolve(
    to: &str,
    sender: Option<&Session>,
    candidates: &[Versioned<Session>],
) -> ServiceResult<SessionId> {
    let raw = to.trim();
    if raw.is_empty() {
        return Err(ServiceError::validation("to", "must not be blank"));
    }
    if raw.eq_ignore_ascii_case("parent") {
        return sender
            .and_then(|s| s.parent_session_id)
            .ok_or_else(|| no_target(raw, "this session has no parent"));
    }
    if let Ok(id) = raw.parse::<SessionId>() {
        return Ok(id);
    }
    let pool = candidates
        .iter()
        .map(|v| &v.value)
        .filter(|s| sender.is_none_or(|me| me.id != s.id));
    // `name [shortid]` or `[shortid]`.
    let (name_part, short_part) = split_address(raw);
    let matches: Vec<&Session> = match (name_part, short_part) {
        (name, Some(short)) => pool
            .filter(|s| short_session_id(&s.id) == short)
            .filter(|s| name.is_none_or(|n| names_equal(n, &s.title)))
            .collect(),
        (Some(name), None) if is_short_id(name) => {
            let by_short: Vec<&Session> = pool
                .clone()
                .filter(|s| short_session_id(&s.id) == name.to_ascii_lowercase())
                .collect();
            if by_short.is_empty() {
                pool.filter(|s| names_equal(name, &s.title)).collect()
            } else {
                by_short
            }
        }
        (Some(name), None) => pool.filter(|s| names_equal(name, &s.title)).collect(),
        (None, None) => Vec::new(),
    };
    match matches.as_slice() {
        [one] => Ok(one.id),
        [] => Err(no_target(raw, "no reachable session has that name or id")),
        many => Err(ambiguous(raw, many)),
    }
}

fn split_address(raw: &str) -> (Option<&str>, Option<String>) {
    if let Some(open) = raw.rfind('[')
        && raw.ends_with(']')
    {
        let short = raw[open + 1..raw.len() - 1].trim().to_ascii_lowercase();
        let name = raw[..open].trim();
        if is_short_id(&short) {
            return ((!name.is_empty()).then_some(name), Some(short));
        }
    }
    (Some(raw), None)
}

fn is_short_id(s: &str) -> bool {
    s.len() == craft_domain::entities::SHORT_ID_LEN && s.chars().all(|c| c.is_ascii_hexdigit())
}

fn names_equal(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn no_target(to: &str, why: &str) -> ServiceError {
    ServiceError::new(
        ErrorKind::NotFound,
        format!("no session `{to}` is reachable: {why}; list sessions with session.peers"),
    )
    .with_detail("reason", "no_such_target")
    .with_detail("to", to)
}

fn ambiguous(to: &str, many: &[&Session]) -> ServiceError {
    let candidates: Vec<serde_json::Value> = many
        .iter()
        .take(20)
        .map(|s| {
            json!({
                "session_id": s.id.to_string(),
                "short_id": short_session_id(&s.id),
                "name": s.title,
                "status": s.status.to_string(),
            })
        })
        .collect();
    let listed: Vec<String> = many
        .iter()
        .take(5)
        .map(|s| format!("{} [{}]", s.title, short_session_id(&s.id)))
        .collect();
    ServiceError::validation(
        "to",
        format!(
            "`{to}` matches {} sessions ({}); address one by its short id",
            many.len(),
            listed.join(", ")
        ),
    )
    .with_detail("reason", "ambiguous_target")
    .with_detail("candidates", serde_json::Value::Array(candidates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::entities::NewSession;
    use craft_domain::ids::{ProjectId, UserId, WorkspaceId};

    fn session(title: &str) -> Versioned<Session> {
        let s = Session::new_root(
            ProjectId::new(),
            WorkspaceId::new(),
            UserId::new(),
            NewSession {
                title: Some(title.to_owned()),
                ..NewSession::default()
            },
            chrono::Utc::now(),
        )
        .unwrap();
        Versioned {
            value: s,
            revision: crate::ports::Revision::INITIAL,
        }
    }

    #[test]
    fn resolves_names_ids_and_short_ids() {
        let a = session("alpha");
        let b = session("Beta Worker");
        let all = vec![a.clone(), b.clone()];
        assert_eq!(resolve("alpha", None, &all).unwrap(), a.value.id);
        assert_eq!(resolve(" beta worker ", None, &all).unwrap(), b.value.id);
        let short = short_session_id(&b.value.id);
        assert_eq!(resolve(&short, None, &all).unwrap(), b.value.id);
        assert_eq!(
            resolve(&format!("Beta Worker [{short}]"), None, &all).unwrap(),
            b.value.id
        );
        assert_eq!(
            resolve(&a.value.id.to_string(), None, &all).unwrap(),
            a.value.id
        );
    }

    #[test]
    fn ambiguity_lists_candidates_and_never_picks() {
        let a = session("worker");
        let b = session("worker");
        let all = vec![a.clone(), b];
        let e = resolve("worker", None, &all).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Validation);
        assert_eq!(e.details()["reason"], "ambiguous_target");
        assert_eq!(e.details()["candidates"].as_array().unwrap().len(), 2);
        // The short id disambiguates.
        let short = short_session_id(&a.value.id);
        assert_eq!(
            resolve(&format!("worker [{short}]"), None, &all).unwrap(),
            a.value.id
        );
    }

    #[test]
    fn unknown_and_self_are_not_targets() {
        let a = session("alpha");
        let all = vec![a.clone()];
        let e = resolve("nobody", None, &all).unwrap_err();
        assert_eq!(e.details()["reason"], "no_such_target");
        let e = resolve("alpha", Some(&a.value), &all).unwrap_err();
        assert_eq!(e.details()["reason"], "no_such_target");
        let e = resolve("parent", Some(&a.value), &all).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::NotFound);
    }
}
