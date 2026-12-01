//! The live client registry (presence).
//!
//! Presence is **informational only**: a client appears when it says hello,
//! its `last_seen` moves with traffic and it disappears when its connection
//! closes. None of that touches sessions, runtimes, turns or attachments:
//! closing a connection never stops anything (PRD 6.5, 10.5, 34.2).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use craft_domain::ids::{ClientId, UserId};
use craft_protocol::dto::{ClientInfo, Presence, PresenceStatus};
use craft_protocol::events::PresenceNotifyParams;
use craft_protocol::ids::ClientId as WireClientId;
use craft_protocol::jsonrpc::Notification;

use super::ctx::ConnectionCtx;
use super::outbound::CloseReason;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One registered client connection.
#[derive(Debug, Clone)]
pub struct ClientEntry {
    /// The connection.
    pub ctx: ConnectionCtx,
    /// Registered client id.
    pub client_id: ClientId,
    /// Owner of the client.
    pub user_id: UserId,
    /// Client identification from hello.
    pub info: ClientInfo,
    /// Presence status.
    pub status: PresenceStatus,
    /// First seen.
    pub connected_at: DateTime<Utc>,
    /// Last traffic.
    pub last_seen: DateTime<Utc>,
    /// Sessions the client attached to through this connection.
    pub attached: BTreeSet<String>,
    /// Id of the token the connection authenticated with.
    pub token_id: Option<String>,
}

impl ClientEntry {
    /// The protocol presence record.
    #[must_use]
    pub fn presence(&self) -> Option<Presence> {
        Some(Presence {
            client_id: WireClientId::new(self.client_id.to_string()).ok()?,
            user_id: craft_protocol::ids::UserId::new(self.user_id.to_string()).ok(),
            info: self.info.clone(),
            status: self.status,
            attached_session_ids: self
                .attached
                .iter()
                .filter_map(|s| craft_protocol::ids::SessionId::new(s.clone()).ok())
                .collect(),
            last_seen_at: self.last_seen,
        })
    }
}

/// Registry of connected clients, keyed by connection id.
#[derive(Debug, Default)]
pub struct ClientRegistry {
    entries: Mutex<HashMap<String, ClientEntry>>,
}

impl ClientRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers (or replaces) the client of a connection and tells the other
    /// connections of the same user.
    pub fn register(&self, entry: ClientEntry) {
        let conn_id = entry.ctx.id().to_owned();
        let user = entry.user_id;
        let presence = entry.presence();
        lock(&self.entries).insert(conn_id.clone(), entry);
        if let Some(p) = presence {
            self.notify_others(&user, &conn_id, p);
        }
    }

    /// Removes the client of a connection (connection closed or `client.bye`).
    /// Returns the removed entry.
    pub fn remove(&self, conn_id: &str) -> Option<ClientEntry> {
        let removed = lock(&self.entries).remove(conn_id);
        if let Some(entry) = &removed
            && let Some(mut p) = entry.presence()
        {
            p.status = PresenceStatus::Disconnected;
            self.notify_others(&entry.user_id, conn_id, p);
        }
        removed
    }

    /// Updates `last_seen`.
    pub fn touch(&self, conn_id: &str, now: DateTime<Utc>) {
        if let Some(e) = lock(&self.entries).get_mut(conn_id) {
            e.last_seen = now;
        }
    }

    /// Sets the presence status and notifies the user's other connections.
    pub fn set_status(
        &self,
        conn_id: &str,
        status: PresenceStatus,
        now: DateTime<Utc>,
    ) -> Option<Presence> {
        let (presence, user) = {
            let mut map = lock(&self.entries);
            let e = map.get_mut(conn_id)?;
            e.status = status;
            e.last_seen = now;
            (e.presence()?, e.user_id)
        };
        self.notify_others(&user, conn_id, presence.clone());
        Some(presence)
    }

    /// Records that the connection's client attached to `session`.
    pub fn note_attached(&self, conn_id: &str, session: &str) {
        if let Some(e) = lock(&self.entries).get_mut(conn_id) {
            e.attached.insert(session.to_owned());
        }
    }

    /// Records that the connection's client detached from `session`.
    pub fn note_detached(&self, conn_id: &str, session: &str) {
        if let Some(e) = lock(&self.entries).get_mut(conn_id) {
            e.attached.remove(session);
        }
    }

    /// Entries of `user`, ordered by connection time.
    #[must_use]
    pub fn of_user(&self, user: &UserId) -> Vec<ClientEntry> {
        let mut out: Vec<ClientEntry> = lock(&self.entries)
            .values()
            .filter(|e| e.user_id == *user)
            .cloned()
            .collect();
        out.sort_by_key(|e| (e.connected_at, e.ctx.id().to_owned()));
        out
    }

    /// Number of registered clients.
    #[must_use]
    pub fn len(&self) -> usize {
        lock(&self.entries).len()
    }

    /// Whether no client is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn notify_others(&self, user: &UserId, except_conn: &str, presence: Presence) {
        let params = PresenceNotifyParams {
            session_id: None,
            presence,
        };
        let notification = craft_protocol::events::ServerNotification::Presence(params)
            .into_notification();
        self.send_informational(user, except_conn, &notification);
    }

    /// Sends `notification` to the user's other bidirectional connections. It is
    /// dropped (never queued beyond the bound, never closing the connection)
    /// when a queue is full: presence is ephemeral.
    fn send_informational(&self, user: &UserId, except_conn: &str, notification: &Notification) {
        let Ok(text) = serde_json::to_string(notification) else {
            return;
        };
        let targets: Vec<ConnectionCtx> = lock(&self.entries)
            .values()
            .filter(|e| e.user_id == *user && e.ctx.id() != except_conn && e.ctx.is_bidirectional())
            .map(|e| e.ctx.clone())
            .collect();
        for ctx in targets {
            let _ = ctx.outbound().try_send(text.clone());
        }
    }
}

/// Every live connection (hello or not), for admission control, revocation
/// and shutdown broadcasts.
#[derive(Debug)]
pub struct ConnectionTable {
    max: usize,
    map: Mutex<HashMap<String, ConnectionCtx>>,
}

impl ConnectionTable {
    /// A table admitting at most `max` connections.
    #[must_use]
    pub fn new(max: usize) -> Self {
        Self {
            max,
            map: Mutex::new(HashMap::new()),
        }
    }

    /// Admits a connection. `false` when the limit is reached.
    pub fn try_track(&self, ctx: &ConnectionCtx) -> bool {
        let mut map = lock(&self.map);
        if map.len() >= self.max {
            return false;
        }
        map.insert(ctx.id().to_owned(), ctx.clone());
        true
    }

    /// Forgets a connection.
    pub fn untrack(&self, id: &str) {
        lock(&self.map).remove(id);
    }

    /// Number of live connections.
    #[must_use]
    pub fn len(&self) -> usize {
        lock(&self.map).len()
    }

    /// Whether there are no live connections.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Snapshot of the live connections.
    #[must_use]
    pub fn all(&self) -> Vec<ConnectionCtx> {
        lock(&self.map).values().cloned().collect()
    }

    /// Closes every connection authenticated with token `token_id`.
    pub fn close_for_token(&self, token_id: &str) -> usize {
        let victims: Vec<ConnectionCtx> = self
            .all()
            .into_iter()
            .filter(|c| c.auth().and_then(|a| a.token_id).as_deref() == Some(token_id))
            .collect();
        for ctx in &victims {
            ctx.close(CloseReason::CredentialRevoked);
        }
        victims.len()
    }
}
