//! Tenancy, session, turn and item repositories for [`MemoryStore`].

use std::collections::HashSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{
    FencingToken, Item, Organization, Project, RedactionRecord, Session, TextSnapshot, Turn, User,
    Workspace,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{
    ItemId, OrganizationId, ProjectId, SessionId, TurnId, UserId, WorkspaceId,
};
use craft_domain::sequence::Ordinal;
use craft_domain::state::{SessionStatus, TurnStatus};

use super::state::{Rec, State};
use super::{MemoryStore, num_key, paginate, time_key};
use crate::ports::{
    AppendOptions, CreateTurnOutcome, ItemRepo, OrganizationRepo, Page, PageRequest, PortError,
    PortResult, ProjectRepo, Revision, SessionQuery, SessionRepo, SessionSortKey, SortDirection,
    TurnRepo, UserRepo, Versioned, WorkspaceRepo,
};

fn versioned<T: Clone>(r: &Rec<T>) -> Versioned<T> {
    Versioned::new(r.revision, r.value.clone())
}

// ---- tenancy -------------------------------------------------------------

#[async_trait]
impl OrganizationRepo for MemoryStore {
    async fn put(&self, organization: Organization) -> PortResult<()> {
        let mut st = self.lock();
        if st
            .organizations
            .values()
            .any(|o| o.slug == organization.slug && o.id != organization.id)
        {
            return Err(PortError::Constraint(format!(
                "organization slug `{}` is already taken",
                organization.slug
            )));
        }
        st.organizations.insert(organization.id, organization);
        Ok(())
    }

    async fn get(&self, id: &OrganizationId) -> PortResult<Organization> {
        self.lock()
            .organizations
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("organization", id))
    }

    async fn find_by_slug(&self, slug: &str) -> PortResult<Option<Organization>> {
        Ok(self
            .lock()
            .organizations
            .values()
            .find(|o| o.slug == slug)
            .cloned())
    }

    async fn list(&self, page: &PageRequest) -> PortResult<Page<Organization>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .organizations
            .values()
            .map(|o| (time_key(o.created_at), o.id.to_string(), o.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }
}

#[async_trait]
impl UserRepo for MemoryStore {
    async fn put(&self, user: User) -> PortResult<()> {
        let mut st = self.lock();
        st.users.insert(user.id, user);
        Ok(())
    }

    async fn get(&self, id: &UserId) -> PortResult<User> {
        self.lock()
            .users
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("user", id))
    }

    async fn find_by_identity(&self, provider: &str, subject: &str) -> PortResult<Option<User>> {
        Ok(self
            .lock()
            .users
            .values()
            .find(|u| {
                u.authentication_identity.provider == provider
                    && u.authentication_identity.subject == subject
            })
            .cloned())
    }
}

#[async_trait]
impl ProjectRepo for MemoryStore {
    async fn create(&self, project: Project) -> PortResult<()> {
        let mut st = self.lock();
        if st.projects.contains_key(&project.id) {
            return Err(PortError::already_exists("project", project.id));
        }
        st.projects.insert(project.id, project);
        Ok(())
    }

    async fn update(&self, project: Project) -> PortResult<()> {
        let mut st = self.lock();
        if !st.projects.contains_key(&project.id) {
            return Err(PortError::not_found("project", project.id));
        }
        st.projects.insert(project.id, project);
        Ok(())
    }

    async fn get(&self, id: &ProjectId) -> PortResult<Project> {
        self.lock()
            .projects
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("project", id))
    }

    async fn list_by_owner(&self, owner: &UserId, page: &PageRequest) -> PortResult<Page<Project>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .projects
            .values()
            .filter(|p| p.owner_id == *owner)
            .map(|p| (time_key(p.created_at), p.id.to_string(), p.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn delete(&self, id: &ProjectId) -> PortResult<()> {
        let mut st = self.lock();
        if st.workspaces.values().any(|w| w.project_id == *id)
            || st.sessions.values().any(|s| s.value.project_id == *id)
        {
            return Err(PortError::Constraint(format!(
                "project {id} still has workspaces or sessions"
            )));
        }
        st.projects.remove(id);
        Ok(())
    }
}

#[async_trait]
impl WorkspaceRepo for MemoryStore {
    async fn create(&self, workspace: Workspace) -> PortResult<()> {
        let mut st = self.lock();
        if !st.projects.contains_key(&workspace.project_id) {
            return Err(PortError::not_found("project", workspace.project_id));
        }
        if st.workspaces.contains_key(&workspace.id) {
            return Err(PortError::already_exists("workspace", workspace.id));
        }
        st.workspaces.insert(workspace.id, workspace);
        Ok(())
    }

    async fn update(&self, workspace: Workspace) -> PortResult<()> {
        let mut st = self.lock();
        if !st.workspaces.contains_key(&workspace.id) {
            return Err(PortError::not_found("workspace", workspace.id));
        }
        st.workspaces.insert(workspace.id, workspace);
        Ok(())
    }

    async fn get(&self, id: &WorkspaceId) -> PortResult<Workspace> {
        self.lock()
            .workspaces
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("workspace", id))
    }

    async fn list_by_project(
        &self,
        project: &ProjectId,
        page: &PageRequest,
    ) -> PortResult<Page<Workspace>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .workspaces
            .values()
            .filter(|w| w.project_id == *project)
            .map(|w| (time_key(w.created_at), w.id.to_string(), w.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn delete(&self, id: &WorkspaceId) -> PortResult<()> {
        let mut st = self.lock();
        if st.sessions.values().any(|s| s.value.workspace_id == *id) {
            return Err(PortError::Constraint(format!(
                "workspace {id} still has sessions"
            )));
        }
        st.workspaces.remove(id);
        Ok(())
    }
}

// ---- sessions ------------------------------------------------------------

fn session_sort_key(s: &Session, key: SessionSortKey) -> String {
    match key {
        SessionSortKey::LastActivity => time_key(s.updated_at),
        SessionSortKey::CreatedAt => time_key(s.created_at),
        SessionSortKey::Name => s.title.to_lowercase(),
        SessionSortKey::Status => s.status.as_str().to_owned(),
    }
}

fn child_sessions<'a>(st: &'a State, parent: &SessionId) -> Vec<&'a Rec<Session>> {
    st.sessions
        .values()
        .filter(|s| s.value.parent_session_id == Some(*parent))
        .collect()
}

#[async_trait]
impl SessionRepo for MemoryStore {
    async fn create(
        &self,
        session: Session,
        initial_events: Vec<NewEvent>,
    ) -> PortResult<(Versioned<Session>, Vec<Event>)> {
        let now = self.now();
        let mut st = self.lock();
        if st.sessions.contains_key(&session.id) {
            return Err(PortError::already_exists("session", session.id));
        }
        if let Some(parent) = session.parent_session_id {
            st.session(&parent)?;
        }
        let options = AppendOptions::default();
        // Validate the events before inserting anything.
        let plan = st.plan_append(&session.id, &initial_events, &options, now)?;
        let id = session.id;
        let mut session = session;
        session.last_event_sequence = st.logs.get(&id).and_then(|l| l.head);
        st.sessions.insert(id, Rec::new(session));
        let events = st.apply_append(&id, initial_events, &options, plan, now);
        let stored = st.session(&id).map(versioned)?;
        Ok((stored, events))
    }

    async fn get(&self, id: &SessionId) -> PortResult<Versioned<Session>> {
        self.lock().session(id).map(versioned)
    }

    async fn list(&self, query: &SessionQuery) -> PortResult<Page<Versioned<Session>>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .sessions
            .values()
            .filter(|r| query.filter.matches(&r.value))
            .map(|r| {
                (
                    session_sort_key(&r.value, query.sort),
                    r.value.id.to_string(),
                    versioned(r),
                )
            })
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        if query.direction == SortDirection::Descending {
            rows.reverse();
        }
        paginate(rows, query.direction, &query.page)
    }

    async fn update(
        &self,
        session: Session,
        expected: Revision,
        events: Vec<NewEvent>,
    ) -> PortResult<(Versioned<Session>, Vec<Event>)> {
        let now = self.now();
        let mut st = self.lock();
        let current = st.session(&session.id)?;
        if current.revision != expected {
            return Err(PortError::conflict("session", expected, current.revision));
        }
        let options = AppendOptions::default();
        let plan = st.plan_append(&session.id, &events, &options, now)?;
        let id = session.id;
        let mut session = session;
        // The event store owns `last_event_sequence`.
        session.last_event_sequence = st.session(&id)?.value.last_event_sequence;
        st.sessions.insert(
            id,
            Rec {
                revision: expected.next(),
                value: session,
            },
        );
        let appended = st.apply_append(&id, events, &options, plan, now);
        let stored = st.session(&id).map(versioned)?;
        Ok((stored, appended))
    }

    async fn delete(
        &self,
        id: &SessionId,
        expected: Revision,
        tombstone: NewEvent,
    ) -> PortResult<Event> {
        let now = self.now();
        let mut st = self.lock();
        let current = st.session(id)?;
        if current.revision != expected {
            return Err(PortError::conflict("session", expected, current.revision));
        }
        let options = AppendOptions::default();
        let plan = st.plan_append(id, std::slice::from_ref(&tombstone), &options, now)?;
        let mut appended = st.apply_append(id, vec![tombstone], &options, plan, now);
        st.cascade_delete_session(id);
        appended
            .pop()
            .ok_or_else(|| PortError::Other("tombstone was not appended".to_owned()))
    }

    async fn children(
        &self,
        parent: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Session>>> {
        let st = self.lock();
        let mut rows: Vec<_> = child_sessions(&st, parent)
            .into_iter()
            .map(|r| {
                (
                    time_key(r.value.created_at),
                    r.value.id.to_string(),
                    versioned(r),
                )
            })
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn ancestors(&self, id: &SessionId) -> PortResult<Vec<SessionId>> {
        let st = self.lock();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = st.session(id)?.value.parent_session_id;
        while let Some(p) = cur {
            if !seen.insert(p) {
                return Err(PortError::Corrupt("session parent cycle".to_owned()));
            }
            out.push(p);
            cur = st.session(&p)?.value.parent_session_id;
        }
        Ok(out)
    }

    async fn descendants(
        &self,
        root: &SessionId,
        max_depth: Option<u32>,
    ) -> PortResult<Vec<Session>> {
        let st = self.lock();
        st.session(root)?;
        let mut out = Vec::new();
        let mut level = vec![*root];
        let mut depth = 0u32;
        while !level.is_empty() && max_depth.is_none_or(|m| depth < m) {
            let mut next: Vec<&Rec<Session>> =
                level.iter().flat_map(|p| child_sessions(&st, p)).collect();
            next.sort_by(|a, b| {
                (a.value.created_at, a.value.id.to_string())
                    .cmp(&(b.value.created_at, b.value.id.to_string()))
            });
            level = next.iter().map(|r| r.value.id).collect();
            out.extend(next.into_iter().map(|r| r.value.clone()));
            depth += 1;
        }
        Ok(out)
    }

    async fn count_active_children(&self, parent: &SessionId) -> PortResult<u32> {
        let st = self.lock();
        let n = child_sessions(&st, parent)
            .into_iter()
            .filter(|r| r.value.status != SessionStatus::Cancelled)
            .filter(|r| {
                !matches!(
                    r.value.status,
                    SessionStatus::Completed | SessionStatus::Failed
                )
            })
            .count();
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }
}

// ---- turns ---------------------------------------------------------------

impl State {
    fn executing_turn_of(
        &self,
        session: &SessionId,
        except: Option<&TurnId>,
    ) -> Option<&Rec<Turn>> {
        self.turns.values().find(|t| {
            t.value.session_id == *session
                && t.value.status.is_executing()
                && except != Some(&t.value.id)
        })
    }
}

#[async_trait]
impl TurnRepo for MemoryStore {
    async fn create(&self, turn: Turn) -> PortResult<CreateTurnOutcome> {
        let mut st = self.lock();
        st.session(&turn.session_id)?;
        if let Some(key) = &turn.idempotency_key
            && let Some(existing) = st.turns.values().find(|t| {
                t.value.session_id == turn.session_id
                    && t.value.idempotency_key.as_ref() == Some(key)
            })
        {
            return Ok(CreateTurnOutcome::Duplicate(versioned(existing)));
        }
        if st.turns.contains_key(&turn.id) {
            return Err(PortError::already_exists("turn", turn.id));
        }
        if st
            .turns
            .values()
            .any(|t| t.value.session_id == turn.session_id && t.value.ordinal == turn.ordinal)
        {
            return Err(PortError::already_exists(
                "turn",
                format!("{} ordinal {}", turn.session_id, turn.ordinal),
            ));
        }
        let id = turn.id;
        st.turns.insert(id, Rec::new(turn));
        Ok(CreateTurnOutcome::Created(
            st.turns
                .get(&id)
                .map(versioned)
                .ok_or_else(|| PortError::Other("turn vanished after insert".to_owned()))?,
        ))
    }

    async fn get(&self, id: &TurnId) -> PortResult<Versioned<Turn>> {
        self.lock()
            .turns
            .get(id)
            .map(versioned)
            .ok_or_else(|| PortError::not_found("turn", id))
    }

    async fn find_by_idempotency_key(
        &self,
        session: &SessionId,
        key: &IdempotencyKey,
    ) -> PortResult<Option<Versioned<Turn>>> {
        Ok(self
            .lock()
            .turns
            .values()
            .find(|t| {
                t.value.session_id == *session && t.value.idempotency_key.as_ref() == Some(key)
            })
            .map(versioned))
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Turn>>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .turns
            .values()
            .filter(|t| t.value.session_id == *session)
            .map(|t| {
                (
                    num_key(t.value.ordinal.get()),
                    t.value.id.to_string(),
                    versioned(t),
                )
            })
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn active_turn(&self, session: &SessionId) -> PortResult<Option<Versioned<Turn>>> {
        Ok(self.lock().executing_turn_of(session, None).map(versioned))
    }

    async fn update(&self, turn: Turn, expected: Revision) -> PortResult<Versioned<Turn>> {
        let mut st = self.lock();
        let current = st
            .turns
            .get(&turn.id)
            .ok_or_else(|| PortError::not_found("turn", turn.id))?;
        if current.revision != expected {
            return Err(PortError::conflict("turn", expected, current.revision));
        }
        if turn.status.is_executing()
            && let Some(other) = st.executing_turn_of(&turn.session_id, Some(&turn.id))
        {
            return Err(PortError::conflict(
                "turn",
                "no other executing turn",
                format!("turn {} is {}", other.value.id, other.value.status),
            ));
        }
        let id = turn.id;
        st.turns.insert(
            id,
            Rec {
                revision: expected.next(),
                value: turn,
            },
        );
        st.turns
            .get(&id)
            .map(versioned)
            .ok_or_else(|| PortError::Other("turn vanished after update".to_owned()))
    }

    async fn acquire_turn_lease(
        &self,
        turn: &TurnId,
        token: &FencingToken,
        now: DateTime<Utc>,
    ) -> PortResult<Versioned<Turn>> {
        let mut st = self.lock();
        // 1. The lease must be the caller's and live.
        st.validate_fencing(token, now)?;
        // 2. The turn must be queued in the token's session.
        let current = st
            .turns
            .get(turn)
            .ok_or_else(|| PortError::not_found("turn", turn))?;
        if current.value.session_id != token.session_id {
            return Err(PortError::conflict(
                "turn",
                format!("turn of {}", token.session_id),
                format!("turn of {}", current.value.session_id),
            ));
        }
        if current.value.status != TurnStatus::Queued {
            return Err(PortError::conflict(
                "turn",
                "status queued",
                current.value.status,
            ));
        }
        // 3. No other turn may occupy the slot.
        if let Some(other) = st.executing_turn_of(&token.session_id, Some(turn)) {
            return Err(PortError::conflict(
                "turn",
                "no other executing turn",
                format!("turn {} is {}", other.value.id, other.value.status),
            ));
        }
        // 4. Start the turn and take the session slot.
        let mut updated = current.value.clone();
        let revision = current.revision;
        updated
            .start(token.runtime_id, now)
            .map_err(PortError::from)?;
        st.turns.insert(
            *turn,
            Rec {
                revision: revision.next(),
                value: updated,
            },
        );
        if let Some(s) = st.sessions.get_mut(&token.session_id) {
            s.value.current_turn_id = Some(*turn);
            s.value.updated_at = now;
            s.revision = s.revision.next();
        }
        st.turns
            .get(turn)
            .map(versioned)
            .ok_or_else(|| PortError::Other("turn vanished after lease".to_owned()))
    }
}

// ---- items ---------------------------------------------------------------

#[async_trait]
impl ItemRepo for MemoryStore {
    async fn next_ordinal(&self, session: &SessionId) -> PortResult<Ordinal> {
        let st = self.lock();
        let max = st
            .items
            .values()
            .filter(|i| i.value.session_id == *session)
            .map(|i| i.value.ordinal.get())
            .max()
            .unwrap_or(0);
        Ordinal::new(max + 1).map_err(|e| PortError::Constraint(e.to_string()))
    }

    async fn append(&self, item: Item) -> PortResult<Versioned<Item>> {
        let mut st = self.lock();
        st.session(&item.session_id)?;
        if st.items.contains_key(&item.id) {
            return Err(PortError::already_exists("item", item.id));
        }
        let id = item.id;
        st.put_item(item)?;
        st.items
            .get(&id)
            .map(versioned)
            .ok_or_else(|| PortError::Other("item vanished after append".to_owned()))
    }

    async fn get(&self, id: &ItemId) -> PortResult<Versioned<Item>> {
        self.lock()
            .items
            .get(id)
            .map(versioned)
            .ok_or_else(|| PortError::not_found("item", id))
    }

    async fn update(&self, item: Item, expected: Revision) -> PortResult<Versioned<Item>> {
        let mut st = self.lock();
        let current = st
            .items
            .get(&item.id)
            .ok_or_else(|| PortError::not_found("item", item.id))?;
        if current.revision != expected {
            return Err(PortError::conflict("item", expected, current.revision));
        }
        // A settled item never goes back to a live status.
        if current.value.status.is_settled() && !item.status.is_settled() {
            return Err(PortError::conflict(
                "item",
                "settled item stays settled",
                format!("update to {}", item.status),
            ));
        }
        let id = item.id;
        st.put_item(item)?;
        st.items
            .get(&id)
            .map(versioned)
            .ok_or_else(|| PortError::Other("item vanished after update".to_owned()))
    }

    async fn update_streaming_snapshot(
        &self,
        id: &ItemId,
        snapshot: TextSnapshot,
    ) -> PortResult<Versioned<Item>> {
        let mut st = self.lock();
        let rec = st
            .items
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("item", id))?;
        let text = rec
            .value
            .payload
            .streaming_text_mut()
            .ok_or_else(|| PortError::Constraint("item does not stream text".to_owned()))?;
        if text.adopt_snapshot(snapshot).map_err(PortError::from)? {
            rec.revision = rec.revision.next();
        }
        Ok(versioned(rec))
    }

    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<Item>> {
        let st = self.lock();
        let mut items: Vec<Item> = st
            .items
            .values()
            .filter(|i| i.value.turn_id == *turn)
            .map(|i| i.value.clone())
            .collect();
        items.sort_by_key(|i| i.ordinal);
        Ok(items)
    }

    async fn redact(&self, id: &ItemId, record: &RedactionRecord) -> PortResult<Versioned<Item>> {
        let mut st = self.lock();
        let rec = st
            .items
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("item", id))?;
        let mut item = rec.value.clone();
        item.redact(record).map_err(PortError::from)?;
        rec.value = item;
        rec.revision = rec.revision.next();
        let out = versioned(rec);
        st.redactions.push(record.clone());
        Ok(out)
    }
}
