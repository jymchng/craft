//! Tenancy (organizations, users, projects, workspaces) and the session repository.
//!
//! A session write and the events that describe it share one `BEGIN IMMEDIATE` transaction
//! (ADR 0011): a crash can never leave state without history or history without state.
//! `sessions.last_event_sequence` is a mirror of the event stream head maintained by
//! [`events::append`]; callers cannot rewind it through `update`.

use std::collections::BTreeSet;

use async_trait::async_trait;
use craft_application::ports::{
    AppendOptions, ArchivedFilter, OrganizationRepo, Page, PageRequest, ParentFilter, PortError,
    PortResult, ProjectRepo, Revision, SessionFilter, SessionQuery, SessionRepo, SessionSortKey,
    SortDirection, UserRepo, Versioned, WorkspaceRepo,
};
use craft_domain::entities::{Organization, Project, Session, User, Workspace};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{OrganizationId, ProjectId, SessionId, UserId, WorkspaceId};
use craft_domain::sequence::Sequence;
use sqlx::SqliteConnection;

use crate::codec::{DbId, Val, enum_name, ts};
use crate::error::db;
use crate::events::{self, stream_state};
use crate::store::{Env, SqliteStore};
use crate::stored::{
    KeyKind, Keyset, exists, insert, keyset_page, load, load_opt, overwrite, query_docs,
    query_values, upsert,
};

// ---------------------------------------------------------------------------------------------
// Tenancy
// ---------------------------------------------------------------------------------------------

#[async_trait]
impl OrganizationRepo for SqliteStore {
    async fn put(&self, organization: Organization) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            let taken: Option<Vec<u8>> =
                sqlx::query_scalar("SELECT id FROM organizations WHERE slug = ? AND id <> ?")
                    .bind(organization.slug.as_str())
                    .bind(organization.id.to_db())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            if taken.is_some() {
                return Err(PortError::Constraint(format!(
                    "organization slug `{}` is already taken",
                    organization.slug
                )));
            }
            upsert(&mut tx, env, &organization).await.map(|_| ())
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &OrganizationId) -> PortResult<Organization> {
        let mut c = self.read_conn().await?;
        Ok(load::<Organization>(&mut c, *id).await?.value)
    }

    async fn find_by_slug(&self, slug: &str) -> PortResult<Option<Organization>> {
        let mut c = self.read_conn().await?;
        let mut rows = query_values::<Organization>(
            &mut c,
            "SELECT revision, doc FROM organizations WHERE slug = ?".to_owned(),
            &[Val::Text(slug.to_owned())],
        )
        .await?;
        Ok(rows.pop())
    }

    async fn list(&self, page: &PageRequest) -> PortResult<Page<Organization>> {
        let mut c = self.read_conn().await?;
        let p = keyset_page::<Organization>(
            &mut c,
            Keyset {
                table: "organizations",
                key: "created_at",
                kind: KeyKind::Int,
                filter: "1 = 1".to_owned(),
                binds: vec![],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }
}

#[async_trait]
impl UserRepo for SqliteStore {
    async fn put(&self, user: User) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = upsert(&mut tx, env, &user).await.map(|_| ());
        tx.finish(r).await
    }

    async fn get(&self, id: &UserId) -> PortResult<User> {
        let mut c = self.read_conn().await?;
        Ok(load::<User>(&mut c, *id).await?.value)
    }

    async fn find_by_identity(&self, provider: &str, subject: &str) -> PortResult<Option<User>> {
        let mut c = self.read_conn().await?;
        let mut rows = query_values::<User>(
            &mut c,
            "SELECT revision, doc FROM users WHERE auth_provider = ? AND auth_subject = ? \
             ORDER BY created_at, id LIMIT 1"
                .to_owned(),
            &[
                Val::Text(provider.to_owned()),
                Val::Text(subject.to_owned()),
            ],
        )
        .await?;
        Ok(rows.pop())
    }
}

#[async_trait]
impl ProjectRepo for SqliteStore {
    async fn create(&self, project: Project) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = insert(&mut tx, env, &project).await.map(|_| ());
        tx.finish(r).await
    }

    async fn update(&self, project: Project) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            let stored = load::<Project>(&mut tx, project.id).await?;
            overwrite(&mut tx, env, &project, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &ProjectId) -> PortResult<Project> {
        let mut c = self.read_conn().await?;
        Ok(load::<Project>(&mut c, *id).await?.value)
    }

    async fn list_by_owner(&self, owner: &UserId, page: &PageRequest) -> PortResult<Page<Project>> {
        let mut c = self.read_conn().await?;
        let p = keyset_page::<Project>(
            &mut c,
            Keyset {
                table: "projects",
                key: "created_at",
                kind: KeyKind::Int,
                filter: "owner_id = ?".to_owned(),
                binds: vec![Val::Blob(owner.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }

    async fn delete(&self, id: &ProjectId) -> PortResult<()> {
        let id = *id;
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            let used: Option<i64> = sqlx::query_scalar(
                "SELECT 1 WHERE EXISTS (SELECT 1 FROM workspaces WHERE project_id = ?1) \
                 OR EXISTS (SELECT 1 FROM sessions WHERE project_id = ?1)",
            )
            .bind(id.to_db())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            if used.is_some() {
                return Err(PortError::Constraint(format!(
                    "project {id} still has workspaces or sessions"
                )));
            }
            sqlx::query("DELETE FROM projects WHERE id = ?")
                .bind(id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }
}

#[async_trait]
impl WorkspaceRepo for SqliteStore {
    async fn create(&self, workspace: Workspace) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            if !exists::<Project>(&mut tx, workspace.project_id).await? {
                return Err(PortError::not_found("project", workspace.project_id));
            }
            insert(&mut tx, env, &workspace).await.map(|_| ())
        }
        .await;
        tx.finish(r).await
    }

    async fn update(&self, workspace: Workspace) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            let stored = load::<Workspace>(&mut tx, workspace.id).await?;
            overwrite(&mut tx, env, &workspace, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &WorkspaceId) -> PortResult<Workspace> {
        let mut c = self.read_conn().await?;
        Ok(load::<Workspace>(&mut c, *id).await?.value)
    }

    async fn list_by_project(
        &self,
        project: &ProjectId,
        page: &PageRequest,
    ) -> PortResult<Page<Workspace>> {
        let mut c = self.read_conn().await?;
        let p = keyset_page::<Workspace>(
            &mut c,
            Keyset {
                table: "workspaces",
                key: "created_at",
                kind: KeyKind::Int,
                filter: "project_id = ?".to_owned(),
                binds: vec![Val::Blob(project.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }

    async fn delete(&self, id: &WorkspaceId) -> PortResult<()> {
        let id = *id;
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            let used: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM sessions WHERE workspace_id = ? LIMIT 1")
                    .bind(id.to_db())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            if used.is_some() {
                return Err(PortError::Constraint(format!(
                    "workspace {id} still has sessions"
                )));
            }
            sqlx::query("DELETE FROM workspaces WHERE id = ?")
                .bind(id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }
}

// ---------------------------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------------------------

/// Replace the tag rows of a session.
pub(crate) async fn sync_tags(
    c: &mut SqliteConnection,
    id: SessionId,
    tags: &[String],
) -> PortResult<()> {
    sqlx::query("DELETE FROM session_tags WHERE session_id = ?")
        .bind(id.to_db())
        .execute(&mut *c)
        .await
        .map_err(db)?;
    let unique: BTreeSet<&str> = tags.iter().map(String::as_str).collect();
    for tag in unique {
        sqlx::query("INSERT INTO session_tags (session_id, tag) VALUES (?, ?)")
            .bind(id.to_db())
            .bind(tag)
            .execute(&mut *c)
            .await
            .map_err(db)?;
    }
    Ok(())
}

/// Create-or-replace a session row as the unit of work does (the caller checked preconditions).
/// `last_event_sequence` is taken from the stored row or, for a new row, from the event stream.
pub(crate) async fn put_session(
    c: &mut SqliteConnection,
    env: Env,
    session: Session,
    precondition: craft_application::ports::Precondition,
) -> PortResult<Revision> {
    use craft_application::ports::Precondition;
    let stored = load_opt::<Session>(c, session.id).await?;
    let stored_rev = stored.as_ref().map(|s| s.revision);
    match (precondition, stored_rev) {
        (Precondition::None, _) | (Precondition::MustNotExist, None) => {}
        (Precondition::MustNotExist, Some(_)) => {
            return Err(PortError::already_exists("session", session.id));
        }
        (Precondition::Revision(_), None) => {
            return Err(PortError::not_found("session", session.id));
        }
        (Precondition::Revision(want), Some(have)) if want == have => {}
        (Precondition::Revision(want), Some(have)) => {
            return Err(PortError::conflict("session", want, have));
        }
    }
    let mut session = session;
    session.last_event_sequence = match &stored {
        Some(s) => s.value.last_event_sequence,
        None => stream_state(c, session.id)
            .await?
            .and_then(|(h, _)| Sequence::new(h).ok()),
    };
    let revision = match stored_rev {
        None => insert(c, env, &session).await?,
        Some(current) => {
            let next = current.next();
            overwrite(c, env, &session, next).await?;
            next
        }
    };
    sync_tags(c, session.id, &session.tags).await?;
    Ok(revision)
}

fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Translate a [`SessionFilter`] into a `WHERE` fragment and its binds.
fn session_where(f: &SessionFilter) -> PortResult<(String, Vec<Val>)> {
    let mut parts: Vec<String> = vec!["1 = 1".to_owned()];
    let mut binds: Vec<Val> = Vec::new();
    if let Some(p) = f.project_id {
        parts.push("project_id = ?".into());
        binds.push(Val::Blob(p.to_db()));
    }
    if let Some(w) = f.workspace_id {
        parts.push("workspace_id = ?".into());
        binds.push(Val::Blob(w.to_db()));
    }
    if !f.statuses.is_empty() {
        parts.push(format!(
            "status IN ({})",
            vec!["?"; f.statuses.len()].join(", ")
        ));
        binds.extend(f.statuses.iter().map(|s| Val::Text(s.as_str().to_owned())));
    }
    if let Some(m) = f.execution_mode {
        parts.push("execution_mode = ?".into());
        binds.push(Val::Text(enum_name(&m)?));
    }
    if let Some(a) = &f.agent_id {
        parts.push("agent_profile = ?".into());
        binds.push(Val::Text(a.to_string()));
    }
    match f.parent {
        ParentFilter::Any => {}
        ParentFilter::RootsOnly => parts.push("parent_session_id IS NULL".into()),
        ParentFilter::ChildrenOf(p) => {
            parts.push("parent_session_id = ?".into());
            binds.push(Val::Blob(p.to_db()));
        }
    }
    if let Some(o) = f.owner_id {
        parts.push("owner_id = ?".into());
        binds.push(Val::Blob(o.to_db()));
    }
    for (col, op, t) in [
        ("created_at", ">=", f.created_after),
        ("created_at", "<", f.created_before),
        ("updated_at", ">=", f.last_activity_after),
        ("updated_at", "<", f.last_activity_before),
    ] {
        if let Some(t) = t {
            parts.push(format!("{col} {op} ?"));
            binds.push(Val::Int(ts(t)?));
        }
    }
    for tag in &f.tags {
        parts.push(
            "EXISTS (SELECT 1 FROM session_tags t WHERE t.session_id = sessions.id AND t.tag = ?)"
                .into(),
        );
        binds.push(Val::Text(tag.clone()));
    }
    match f.archived {
        ArchivedFilter::Exclude => parts.push("archived_at IS NULL".into()),
        ArchivedFilter::Only => parts.push("archived_at IS NOT NULL".into()),
        ArchivedFilter::Include => {}
    }
    if let Some(needle) = &f.title_contains {
        parts.push("title_sort LIKE ? ESCAPE '\\'".into());
        binds.push(Val::Text(format!(
            "%{}%",
            like_escape(&needle.to_lowercase())
        )));
    }
    Ok((parts.join(" AND "), binds))
}

fn session_select() -> String {
    "SELECT revision, doc, last_event_sequence FROM sessions".to_owned()
}

#[async_trait]
impl SessionRepo for SqliteStore {
    async fn create(
        &self,
        session: Session,
        initial_events: Vec<NewEvent>,
    ) -> PortResult<(Versioned<Session>, Vec<Event>)> {
        let (env, now) = (self.env(), self.now());
        let mut tx = self.begin_write().await?;
        let r = async {
            if exists::<Session>(&mut tx, session.id).await? {
                return Err(PortError::already_exists("session", session.id));
            }
            if let Some(parent) = session.parent_session_id
                && !exists::<Session>(&mut tx, parent).await?
            {
                return Err(PortError::not_found("session", parent));
            }
            let id = session.id;
            put_session(
                &mut tx,
                env,
                session,
                craft_application::ports::Precondition::MustNotExist,
            )
            .await?;
            let appended = events::append(
                &mut tx,
                env,
                id,
                initial_events,
                &AppendOptions::default(),
                now,
            )
            .await?;
            Ok((load::<Session>(&mut tx, id).await?, appended))
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &SessionId) -> PortResult<Versioned<Session>> {
        let mut c = self.read_conn().await?;
        load::<Session>(&mut c, *id).await
    }

    async fn list(&self, query: &SessionQuery) -> PortResult<Page<Versioned<Session>>> {
        let (filter, binds) = session_where(&query.filter)?;
        let (key, kind) = match query.sort {
            SessionSortKey::LastActivity => ("updated_at", KeyKind::Int),
            SessionSortKey::CreatedAt => ("created_at", KeyKind::Int),
            SessionSortKey::Name => ("title_sort", KeyKind::Text),
            SessionSortKey::Status => ("status", KeyKind::Text),
        };
        let mut c = self.read_conn().await?;
        keyset_page::<Session>(
            &mut c,
            Keyset {
                table: "sessions",
                key,
                kind,
                filter,
                binds,
                direction: query.direction,
            },
            &query.page,
        )
        .await
    }

    async fn update(
        &self,
        session: Session,
        expected: Revision,
        events: Vec<NewEvent>,
    ) -> PortResult<(Versioned<Session>, Vec<Event>)> {
        let (env, now) = (self.env(), self.now());
        let mut tx = self.begin_write().await?;
        let r = async {
            let id = session.id;
            put_session(
                &mut tx,
                env,
                session,
                craft_application::ports::Precondition::Revision(expected),
            )
            .await?;
            let appended =
                events::append(&mut tx, env, id, events, &AppendOptions::default(), now).await?;
            Ok((load::<Session>(&mut tx, id).await?, appended))
        }
        .await;
        tx.finish(r).await
    }

    async fn delete(
        &self,
        id: &SessionId,
        expected: Revision,
        tombstone: NewEvent,
    ) -> PortResult<Event> {
        let (id, env, now) = (*id, self.env(), self.now());
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = load::<Session>(&mut tx, id).await?;
            if current.revision != expected {
                return Err(PortError::conflict("session", expected, current.revision));
            }
            let mut appended = events::append(
                &mut tx,
                env,
                id,
                vec![tombstone],
                &AppendOptions::default(),
                now,
            )
            .await?;
            // Soft-referenced aggregates are removed explicitly; turns, items, executions,
            // attachments and tags go with the row (ON DELETE CASCADE). The event log stays.
            for table in [
                "approval_requests",
                "tool_executions",
                "provider_invocations",
                "processes",
            ] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DELETE FROM {table} WHERE session_id = ?"
                )))
                .bind(id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
            sqlx::query("DELETE FROM leases WHERE session_id = ?")
                .bind(id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            sqlx::query("DELETE FROM sessions WHERE id = ?")
                .bind(id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            appended
                .pop()
                .ok_or_else(|| PortError::Other("tombstone was not appended".to_owned()))
        }
        .await;
        tx.finish(r).await
    }

    async fn children(
        &self,
        parent: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Session>>> {
        let mut c = self.read_conn().await?;
        keyset_page::<Session>(
            &mut c,
            Keyset {
                table: "sessions",
                key: "created_at",
                kind: KeyKind::Int,
                filter: "parent_session_id = ?".to_owned(),
                binds: vec![Val::Blob(parent.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await
    }

    async fn ancestors(&self, id: &SessionId) -> PortResult<Vec<SessionId>> {
        let mut c = self.read_conn().await?;
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cursor = *id;
        loop {
            let row: Option<Option<Vec<u8>>> =
                sqlx::query_scalar("SELECT parent_session_id FROM sessions WHERE id = ?")
                    .bind(cursor.to_db())
                    .fetch_optional(&mut *c)
                    .await
                    .map_err(db)?;
            let Some(parent) = row else {
                return Err(PortError::not_found("session", cursor));
            };
            let Some(parent) = parent else { break };
            let parent = SessionId::from_db(&parent)?;
            if !seen.insert(parent.to_string()) {
                return Err(PortError::Corrupt("session parent cycle".to_owned()));
            }
            out.push(parent);
            cursor = parent;
        }
        Ok(out)
    }

    async fn descendants(
        &self,
        root: &SessionId,
        max_depth: Option<u32>,
    ) -> PortResult<Vec<Session>> {
        let mut c = self.read_conn().await?;
        if !exists::<Session>(&mut c, *root).await? {
            return Err(PortError::not_found("session", *root));
        }
        let mut out = Vec::new();
        let mut level = vec![*root];
        let mut depth = 0u32;
        while !level.is_empty() && max_depth.is_none_or(|m| depth < m) {
            let marks = vec!["?"; level.len()].join(", ");
            let binds: Vec<Val> = level.iter().map(|s| Val::Blob(s.to_db())).collect();
            let rows = query_docs::<Session>(
                &mut c,
                format!(
                    "{} WHERE parent_session_id IN ({marks}) ORDER BY created_at, id",
                    session_select()
                ),
                &binds,
            )
            .await?;
            level = rows.iter().map(|r| r.value.id).collect();
            out.extend(rows.into_iter().map(|r| r.value));
            depth += 1;
        }
        Ok(out)
    }

    async fn count_active_children(&self, parent: &SessionId) -> PortResult<u32> {
        let mut c = self.read_conn().await?;
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sessions WHERE parent_session_id = ? \
             AND status NOT IN ('cancelled', 'completed', 'failed')",
        )
        .bind(parent.to_db())
        .fetch_one(&mut *c)
        .await
        .map_err(db)?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }
}
