//! Protocol fixtures and a server-less harness for in-crate tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::missing_panics_doc)]

use chrono::{DateTime, Utc};
use craft_protocol::dto::{ApprovalRequest, Session, SessionSnapshot, Turn};
use craft_protocol::events::EventEnvelope;
use craft_protocol::ids::SessionId;
use serde_json::{Value, json};

use crate::actions::{Effect, TuiAction};
use crate::app::Registries;
use crate::client::{ClientRequest, ClientResponse, Opened, RequestId, ResponseData};
use crate::dispatch;
use crate::events::{AppEvent, StreamEvent, TuiEvent, TuiFailure};
use crate::navigation::{RouteId, routes};
use crate::state::{AppState, Caps, ClientState};

pub const TS: &str = "2026-12-01T10:00:00Z";
pub const SES: &str = "ses_1";

pub fn now() -> DateTime<Utc> {
    TS.parse().unwrap()
}

pub fn sid(id: &str) -> SessionId {
    id.parse().unwrap()
}

pub fn session(id: &str, title: &str, status: &str) -> Session {
    serde_json::from_value(json!({
        "id": id, "owner_id": "usr_owner", "title": title, "status": status,
        "execution_mode": "foreground", "created_at": TS, "updated_at": TS,
        "last_event_sequence": 0
    }))
    .unwrap()
}

pub fn turn(session: &str, id: &str, sequence: u64, status: &str) -> Value {
    json!({"id": id, "session_id": session, "sequence": sequence, "status": status, "created_at": TS})
}

pub fn turn_dto(session: &str, id: &str, sequence: u64, status: &str) -> Turn {
    serde_json::from_value(turn(session, id, sequence, status)).unwrap()
}

pub fn item(
    session: &str,
    id: &str,
    sequence: u64,
    kind: &str,
    status: &str,
    payload: Value,
) -> Value {
    json!({
        "id": id, "session_id": session, "kind": kind, "status": status,
        "sequence": sequence, "created_at": TS, "payload": payload
    })
}

pub fn approval(session: &str, id: &str, action: &str) -> Value {
    json!({
        "id": id, "session_id": session, "action_description": action, "risk_level": "high",
        "requested_permissions": ["shell_execution"], "status": "pending", "created_at": TS
    })
}

pub fn approval_dto(session: &str, id: &str, action: &str) -> ApprovalRequest {
    serde_json::from_value(approval(session, id, action)).unwrap()
}

pub fn snapshot(session: Session, sequence: u64) -> SessionSnapshot {
    serde_json::from_value(json!({
        "session": session, "last_event_sequence": sequence, "generated_at": TS
    }))
    .unwrap()
}

pub fn event(session: &str, sequence: u64, event_type: &str, payload: Value) -> EventEnvelope {
    serde_json::from_value(json!({
        "event_id": format!("evt_{sequence}"), "event_type": event_type, "sequence": sequence,
        "session_id": session, "timestamp": TS, "correlation_id": "cor-test", "payload": payload
    }))
    .unwrap()
}

/// A dispatcher harness without a server: events in, effects out, with the
/// requests the dispatcher issued kept for inspection and answering.
pub struct Harness {
    pub state: AppState,
    pub registries: Registries,
    pub effects: Vec<Effect>,
    sequence: u64,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

impl Harness {
    /// A harness against a server with every capability except the agent
    /// hub's feed, seen markers and preferences (the phase 0 polling path);
    /// [`Harness::with_hub`] adds them.
    pub fn new() -> Self {
        let caps = Caps {
            hub: crate::state::HubCaps::default(),
            ..Caps::all()
        };
        Self::with_registries(Registries::builtin(), caps)
    }

    /// A harness against a server with every capability, the agent hub's
    /// feed, seen markers and preferences included.
    pub fn with_hub() -> Self {
        Self::with_registries(Registries::builtin(), Caps::all())
    }

    pub fn with_registries(registries: Registries, caps: Caps) -> Self {
        let client = ClientState::new(caps, "t");
        let state = AppState::new(client, RouteId::from(routes::CONVERSATION), now());
        Self {
            state,
            registries,
            effects: Vec::new(),
            sequence: 0,
        }
    }

    pub fn event(&mut self, event: TuiEvent) -> &mut Self {
        let effects = dispatch::handle_event(&mut self.state, &self.registries, event);
        self.effects.extend(effects);
        self
    }

    pub fn events(&mut self, events: impl IntoIterator<Item = TuiEvent>) -> &mut Self {
        for event in events {
            self.event(event);
        }
        self
    }

    pub fn action(&mut self, action: impl Into<TuiAction>) -> &mut Self {
        let effects = dispatch::dispatch(&mut self.state, &self.registries, action.into());
        self.effects.extend(effects);
        self
    }

    /// Types `text` and presses Enter (which executes slash commands).
    pub fn command(&mut self, text: &str) -> &mut Self {
        self.events(super::typed(text));
        self.event(super::key(crossterm::event::KeyCode::Enter))
    }

    /// Requests issued so far and not yet taken.
    pub fn requests(&self) -> Vec<(RequestId, ClientRequest)> {
        self.effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Request { id, request } => Some((*id, request.clone())),
                _ => None,
            })
            .collect()
    }

    /// Removes and returns the newest issued request matching `predicate`.
    pub fn take_request(
        &mut self,
        predicate: impl Fn(&ClientRequest) -> bool,
    ) -> Option<(RequestId, ClientRequest)> {
        let index = self.effects.iter().rposition(
            |effect| matches!(effect, Effect::Request { request, .. } if predicate(request)),
        )?;
        match self.effects.remove(index) {
            Effect::Request { id, request } => Some((id, request)),
            _ => None,
        }
    }

    pub fn respond(&mut self, id: RequestId, data: ResponseData) -> &mut Self {
        self.event(TuiEvent::Background(ClientResponse {
            id,
            result: Ok(data),
        }))
    }

    pub fn fail(&mut self, id: RequestId, failure: TuiFailure) -> &mut Self {
        self.event(TuiEvent::Background(ClientResponse {
            id,
            result: Err(failure),
        }))
    }

    /// Opens `SES` from `snapshot` and switches the stream to live.
    pub fn open(&mut self, snapshot: SessionSnapshot) -> &mut Self {
        let session_id = snapshot.session.id.clone();
        self.sequence = snapshot.last_event_sequence;
        self.action(TuiAction::open_session(
            routes::CONVERSATION,
            session_id.clone(),
        ));
        let (id, _) = self
            .take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
            .expect("an OpenSession request");
        self.respond(
            id,
            ResponseData::Opened(Box::new(Opened {
                snapshot,
                attachment: None,
                live: true,
            })),
        );
        self.stream(
            &session_id,
            StreamEvent::Live {
                head_sequence: self.sequence,
            },
        )
    }

    /// Opens a fresh running-less session called "Fix the bug".
    pub fn open_default(&mut self) -> &mut Self {
        self.open(snapshot(session(SES, "Fix the bug", "created"), 0))
    }

    pub fn stream(&mut self, session: &SessionId, event: StreamEvent) -> &mut Self {
        self.event(TuiEvent::Application(AppEvent::Session {
            session_id: session.clone(),
            event,
        }))
    }

    /// Delivers the next durable event of `SES`.
    pub fn emit(&mut self, event_type: &str, payload: Value) -> &mut Self {
        self.sequence += 1;
        let envelope = event(SES, self.sequence, event_type, payload);
        self.stream(&sid(SES), StreamEvent::Event(Box::new(envelope)))
    }

    /// Texts of the notifications raised so far.
    pub fn notices(&self) -> Vec<String> {
        self.state
            .ui
            .notifications
            .log
            .iter()
            .map(|n| n.text.clone())
            .collect()
    }

    pub fn last_notice(&self) -> String {
        self.notices().last().cloned().unwrap_or_default()
    }

    pub fn composer(&self) -> String {
        self.state.ui.conversation.composer.text()
    }

    pub fn route(&self) -> &str {
        self.state.ui.navigation.current().as_str()
    }

    pub fn screen(&self, width: u16, height: u16) -> String {
        super::render_to_string(&self.state, &self.registries, width, height)
    }
}
