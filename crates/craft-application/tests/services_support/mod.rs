//! Shared helpers for the session / turn / attachment service tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use chrono::Duration;
use craft_application::ports::{LeaseRepo, RuntimeRepo, SessionRepo};
use craft_application::services::testing::Harness;
use craft_application::services::{
    AttachmentService, CreateSession, Principal, ProjectService, SessionService, TurnService,
    WorkspaceService,
};
use craft_domain::entities::{ExecutionLease, FencingToken, Runtime, Session};
use craft_domain::events::EventType;
use craft_domain::ids::{SessionId, WorkerId};
use craft_domain::state::RuntimeStatus;

/// Services built over a harness.
pub struct Kit {
    pub h: Harness,
    pub projects: ProjectService,
    pub workspaces: WorkspaceService,
    pub sessions: SessionService,
    pub turns: TurnService,
    pub attachments: AttachmentService,
}

impl Kit {
    pub async fn new() -> Self {
        Self::from(Harness::new().await)
    }

    pub async fn with_limits(limits: craft_application::services::ServiceLimits) -> Self {
        Self::from(Harness::with_limits(limits).await)
    }

    fn from(h: Harness) -> Self {
        let ctx = Arc::clone(&h.ctx);
        Self {
            projects: ProjectService::new(ctx.clone()),
            workspaces: WorkspaceService::new(ctx.clone()),
            sessions: SessionService::new(ctx.clone()),
            turns: TurnService::new(ctx.clone()),
            attachments: AttachmentService::new(ctx),
            h,
        }
    }

    /// A session created through the service by the owner.
    pub async fn session(&self, title: &str) -> Session {
        self.sessions
            .create(
                &self.h.owner,
                CreateSession {
                    project_id: Some(self.h.project.id),
                    workspace_id: Some(self.h.workspace.id),
                    title: Some(title.to_owned()),
                    ..CreateSession::default()
                },
            )
            .await
            .expect("create session")
            .value
    }

    /// Current stored session.
    pub async fn session_ref(&self, id: SessionId) -> Session {
        SessionRepo::get(&self.h.store, &id).await.unwrap().value
    }

    /// Wire types of all persisted events of a session, in order.
    pub fn event_types(&self, session: &SessionId) -> Vec<EventType> {
        self.h
            .store
            .all_events(session)
            .iter()
            .filter_map(|e| e.envelope.known_type())
            .collect()
    }

    /// Create a running runtime with a live lease for `session`.
    pub async fn runtime_for(&self, session: &Session) -> (Runtime, FencingToken) {
        let now = craft_domain::clock::Clock::now(self.h.clock.as_ref());
        let mut rt = Runtime::new(session.id, None, now);
        rt.assign_worker(WorkerId::new()).unwrap();
        rt.begin_start().unwrap();
        rt.mark_running(now).unwrap();
        assert_eq!(rt.status, RuntimeStatus::Running);
        RuntimeRepo::create(&self.h.store, rt.clone())
            .await
            .unwrap();
        let token = rt.fencing_token().unwrap();
        LeaseRepo::issue(
            &self.h.store,
            ExecutionLease::issue(token, now, Duration::minutes(10)).unwrap(),
            now,
        )
        .await
        .unwrap();
        let cur = SessionRepo::get(&self.h.store, &session.id).await.unwrap();
        let mut s = cur.value;
        s.assign_runtime(Some(rt.id), now);
        SessionRepo::update(&self.h.store, s, cur.revision, vec![])
            .await
            .unwrap();
        (rt, token)
    }

    pub fn system(&self) -> Principal {
        Principal::system()
    }
}
