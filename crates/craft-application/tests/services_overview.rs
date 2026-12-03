//! Agent-hub capabilities over the in-memory backend: the durable feed
//! (replay then live, visibility, workspace filter, cursors), attention and
//! `mark_seen`, preferences, the activity line and usage aggregate, suggested
//! titles and cross-session approvals.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod services_ops_support;

use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::{
    ActivityKind, AppendOptions, Attention, FeedKind, HubStateStore, SessionRepo, WorkspaceRepo,
};
use craft_application::services::relay::OutboxRelay;
use craft_application::services::testing::Harness;
use craft_application::services::transitions::move_session;
use craft_application::services::{
    CreateSession, ErrorKind, FeedFilter, FeedFrame, GroupMode, HubPreferences, Principal,
    RelayHandle, Services, SessionPatch, StartTurn,
};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    ApprovalRule, NewSession, Session, TitleSource, TokenUsage, Workspace, WorkspaceKind,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    ErrorPayload, PermissionRequestedPayload, ToolExecutionStartedPayload, TurnCompletedPayload,
};
use craft_domain::ids::{SessionId, ToolExecutionId, TurnId};
use craft_domain::names::{AgentId, ToolId};
use craft_domain::sequence::Sequence;
use craft_domain::state::{ApprovalStatus, SessionStatus};

struct Fx {
    h: Harness,
    svc: Services,
    relay: RelayHandle,
}

async fn fixture() -> Fx {
    let h = Harness::new().await;
    let svc = Services::new(h.ctx.clone()).with_hub_state(Arc::new(h.store.clone()));
    let relay = OutboxRelay::manual(h.ctx.clone(), svc.relay_sink());
    Fx { h, svc, relay }
}

impl Fx {
    async fn drain(&self) {
        self.relay.drain().await.unwrap();
    }

    async fn append(&self, session: SessionId, turn: Option<TurnId>, payload: EventPayload) {
        let cmd = self.h.ctx.system_command("test");
        let mut ev = self.h.ctx.event(&cmd, session, payload).unwrap();
        if let Some(t) = turn {
            ev = ev.with_turn(t);
        }
        self.h
            .ctx
            .ports
            .events
            .append(&session, vec![ev], AppendOptions::default())
            .await
            .unwrap();
    }

    /// Move the session's status with its `session.status.changed` event.
    async fn status(&self, session: SessionId, to: SessionStatus) {
        let cur = SessionRepo::get(&self.h.store, &session).await.unwrap();
        let mut s = cur.value.clone();
        let cmd = self.h.ctx.system_command("test");
        let ev = move_session(&self.h.ctx, &cmd, &mut s, to, None).unwrap();
        SessionRepo::update(&self.h.store, s, cur.revision, ev.into_iter().collect())
            .await
            .unwrap();
    }

    async fn walk(&self, session: SessionId, path: &[SessionStatus]) {
        for to in path {
            self.status(session, *to).await;
        }
    }

    async fn attention(&self, who: &Principal, session: SessionId) -> Attention {
        let s = SessionRepo::get(&self.h.store, &session).await.unwrap();
        self.svc
            .overview
            .annotate(who, std::slice::from_ref(&s.value))
            .await
            .unwrap()
            .get(&session)
            .map(|o| o.attention)
            .unwrap()
    }

    async fn session_in(&self, workspace: &Workspace, title: &str) -> Session {
        let _ = workspace;
        self.h.seed_session(title).await
    }
}

fn completed(input: u64, cost: u64) -> EventPayload {
    EventPayload::TurnCompleted(TurnCompletedPayload {
        token_usage: TokenUsage {
            input_tokens: input,
            output_tokens: 10,
            cached_input_tokens: 0,
            reasoning_tokens: 0,
        },
        cost_micro_usd: cost,
    })
}

async fn collect(
    sub: &mut craft_application::services::FeedSubscription,
    n: usize,
) -> Vec<craft_application::ports::FeedEntry> {
    let mut out = Vec::new();
    while out.len() < n {
        match tokio::time::timeout(Duration::from_secs(5), sub.next())
            .await
            .expect("feed frame in time")
        {
            Some(FeedFrame::Entry(e)) => out.push(*e),
            Some(FeedFrame::Live) => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
    out
}

#[tokio::test]
async fn feed_replays_then_goes_live_without_gaps_or_duplicates() {
    let fx = fixture().await;
    let a = fx.h.seed_session("a").await;
    let b = fx.h.seed_session("b").await;
    fx.walk(a.id, &[SessionStatus::Queued, SessionStatus::Running])
        .await;
    fx.drain().await;
    let head = fx.svc.overview.feed_head().await.unwrap();
    assert!(head >= 4, "created x2 + status x2, got {head}");

    // Replay from the start, then live while producers keep appending.
    let mut sub = fx
        .svc
        .overview
        .subscribe(&fx.h.owner, Some(0), FeedFilter::default())
        .await
        .unwrap();
    let first = collect(&mut sub, 4).await;
    assert_eq!(first[0].entry.kind, FeedKind::SessionCreated);
    let producer = {
        let svc_relay = &fx;
        async move {
            for i in 0..20u64 {
                let s = if i % 2 == 0 { a.id } else { b.id };
                svc_relay
                    .append(s, None, EventPayload::TurnStarted(Default::default()))
                    .await;
                if i % 3 == 0 {
                    svc_relay.drain().await;
                }
            }
            svc_relay.drain().await;
        }
    };
    let (rest, ()) = tokio::join!(collect(&mut sub, 20), producer);
    let all: Vec<u64> = first.iter().chain(&rest).map(|e| e.feed_sequence).collect();
    assert!(
        all.windows(2).all(|w| w[0] < w[1]),
        "strictly increasing, no duplicates: {all:?}"
    );
    // Exactly what the store holds.
    let stored: Vec<u64> =
        fx.h.store
            .read_feed(None, None, 1000)
            .await
            .unwrap()
            .iter()
            .map(|e| e.feed_sequence)
            .collect();
    assert_eq!(all, stored, "no gaps");
    // Redelivery by the relay is idempotent: nothing new appears.
    let before = fx.svc.overview.feed_head().await.unwrap();
    let all_events = fx.h.store.all_events(&a.id);
    fx.svc.relay_sink().deliver(&all_events).await.unwrap();
    assert_eq!(fx.svc.overview.feed_head().await.unwrap(), before);
    assert_eq!(sub.delivered_through(), Some(before));
}

#[tokio::test]
async fn feed_respects_visibility() {
    let fx = fixture().await;
    let mine = fx.h.seed_session("mine").await;
    let shared = fx.h.seed_session("shared").await;
    fx.drain().await;
    let stranger = fx.h.stranger();
    let member = fx.h.member(&shared, AccessLevel::Observer);

    let page = fx
        .svc
        .overview
        .replay(&stranger, None, 100, FeedFilter::default())
        .await
        .unwrap();
    assert!(
        page.entries.is_empty(),
        "another principal's sessions are invisible"
    );
    assert_eq!(page.through, page.head, "the cursor still advances");

    let page = fx
        .svc
        .overview
        .replay(&member, None, 100, FeedFilter::default())
        .await
        .unwrap();
    assert!(!page.entries.is_empty());
    assert!(
        page.entries
            .iter()
            .all(|e| e.entry.session_id == Some(shared.id))
    );

    // Live: the stranger's subscription stays silent while the owner's sees it.
    let mut strange = fx
        .svc
        .overview
        .subscribe(&stranger, None, FeedFilter::default())
        .await
        .unwrap();
    assert_eq!(strange.next().await, Some(FeedFrame::Live));
    fx.status(mine.id, SessionStatus::Queued).await;
    fx.drain().await;
    assert!(
        tokio::time::timeout(Duration::from_millis(200), strange.next())
            .await
            .is_err(),
        "nothing visible arrives"
    );
    assert_eq!(
        strange.delivered_through(),
        Some(fx.svc.overview.feed_head().await.unwrap())
    );

    // Principal entries (attention) are private.
    fx.svc
        .overview
        .mark_seen(&fx.h.owner, &mine.id, None)
        .await
        .unwrap();
    let other_view = fx
        .svc
        .overview
        .replay(&member, None, 100, FeedFilter::default())
        .await
        .unwrap();
    assert!(
        other_view
            .entries
            .iter()
            .all(|e| e.entry.kind != FeedKind::Attention)
    );
    // And a stranger cannot mark a session it cannot see.
    let err = fx
        .svc
        .overview
        .mark_seen(&stranger, &mine.id, None)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn feed_filters_by_workspace_path_prefix() {
    let fx = fixture().await;
    let now = craft_domain::clock::Clock::now(fx.h.clock.as_ref());
    let other_ws = Workspace::new(
        fx.h.project.id,
        "other",
        WorkspaceKind::LocalDirectory,
        "/work/demo-two",
        now,
    )
    .unwrap();
    WorkspaceRepo::create(&fx.h.store, other_ws.clone())
        .await
        .unwrap();
    let in_demo = fx.session_in(&fx.h.workspace, "in demo").await;
    let other = Session::new_root(
        fx.h.project.id,
        other_ws.id,
        fx.h.owner.user_id,
        NewSession {
            title: Some("in demo-two".into()),
            ..NewSession::default()
        },
        now,
    )
    .unwrap();
    let cmd = fx.h.ctx.system_command("test");
    let created = fx
        .h
        .ctx
        .event(
            &cmd,
            other.id,
            EventPayload::SessionCreated(craft_domain::events::payloads::SessionCreatedPayload {
                project_id: other.project_id,
                workspace_id: other.workspace_id,
                owner_id: other.owner_id,
                parent_session_id: None,
                title: other.title.clone(),
                execution_mode: other.execution_mode,
            }),
        )
        .unwrap();
    SessionRepo::create(&fx.h.store, other.clone(), vec![created])
        .await
        .unwrap();
    fx.drain().await;

    let only = |prefix: &str| FeedFilter {
        workspace_path_prefix: Some(prefix.to_owned()),
        ..FeedFilter::default()
    };
    let page = fx
        .svc
        .overview
        .replay(&fx.h.owner, None, 100, only("/work/demo/"))
        .await
        .unwrap();
    assert!(!page.entries.is_empty());
    assert!(
        page.entries
            .iter()
            .all(|e| e.entry.session_id == Some(in_demo.id)),
        "component-wise prefix: /work/demo does not match /work/demo-two"
    );
    let page = fx
        .svc
        .overview
        .replay(&fx.h.owner, None, 100, only("/work"))
        .await
        .unwrap();
    assert_eq!(page.entries.len(), 2);
    let page = fx
        .svc
        .overview
        .replay(&fx.h.owner, None, 100, only("/elsewhere"))
        .await
        .unwrap();
    assert!(page.entries.is_empty());
}

#[tokio::test]
async fn feed_cursor_errors() {
    let fx = fixture().await;
    fx.h.seed_session("a").await;
    fx.h.seed_session("b").await;
    fx.drain().await;
    let head = fx.svc.overview.feed_head().await.unwrap();
    let err = fx
        .svc
        .overview
        .subscribe(&fx.h.owner, Some(head + 10), FeedFilter::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::CursorInvalid);
    let err = fx
        .svc
        .overview
        .replay(&fx.h.owner, Some(head + 1), 10, FeedFilter::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::CursorInvalid);
    // Retention: cursors below the floor are expired; the head stays.
    let system = Principal::system();
    assert!(fx.svc.overview.prune_feed(&fx.h.owner, 1).await.is_err());
    fx.svc.overview.prune_feed(&system, 1).await.unwrap();
    let err = fx
        .svc
        .overview
        .subscribe(&fx.h.owner, Some(0), FeedFilter::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::CursorExpired);
    assert!(
        fx.svc
            .overview
            .subscribe(&fx.h.owner, Some(1), FeedFilter::default())
            .await
            .is_ok()
    );
    assert!(
        fx.svc
            .overview
            .subscribe(&fx.h.owner, None, FeedFilter::default())
            .await
            .is_ok(),
        "no cursor: the retained feed"
    );
}

#[tokio::test]
async fn attention_follows_status_and_mark_seen() {
    let fx = fixture().await;
    let s = fx.h.seed_session("work").await;
    let other = fx.h.member(&s, AccessLevel::Observer);
    fx.drain().await;
    assert_eq!(fx.attention(&fx.h.owner, s.id).await, Attention::None);

    fx.walk(
        s.id,
        &[
            SessionStatus::Queued,
            SessionStatus::Running,
            SessionStatus::WaitingForApproval,
        ],
    )
    .await;
    fx.drain().await;
    assert_eq!(
        fx.attention(&fx.h.owner, s.id).await,
        Attention::NeedsApproval
    );
    // Seeing a waiting session does not clear the need.
    fx.svc
        .overview
        .mark_seen(&fx.h.owner, &s.id, None)
        .await
        .unwrap();
    assert_eq!(
        fx.attention(&fx.h.owner, s.id).await,
        Attention::NeedsApproval
    );

    fx.walk(s.id, &[SessionStatus::Running, SessionStatus::Completed])
        .await;
    fx.drain().await;
    assert_eq!(
        fx.attention(&fx.h.owner, s.id).await,
        Attention::CompletedUnseen
    );
    assert_eq!(fx.attention(&other, s.id).await, Attention::CompletedUnseen);
    let seen = fx
        .svc
        .overview
        .mark_seen(&fx.h.owner, &s.id, None)
        .await
        .unwrap();
    assert_eq!(seen.attention, Attention::None);
    assert_eq!(fx.attention(&fx.h.owner, s.id).await, Attention::None);
    // Per principal: the other principal still has it.
    assert_eq!(fx.attention(&other, s.id).await, Attention::CompletedUnseen);
    // Markers never move back, and cannot run ahead of the head.
    let back = fx
        .svc
        .overview
        .mark_seen(&fx.h.owner, &s.id, Some(Sequence::new(1).unwrap()))
        .await
        .unwrap();
    assert_eq!(back.seen_sequence, seen.seen_sequence);
    let err = fx
        .svc
        .overview
        .mark_seen(&fx.h.owner, &s.id, Some(Sequence::new(999).unwrap()))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);

    // A later failure is unseen again.
    fx.walk(
        s.id,
        &[
            SessionStatus::Queued,
            SessionStatus::Running,
            SessionStatus::Failed,
        ],
    )
    .await;
    fx.drain().await;
    assert_eq!(fx.attention(&fx.h.owner, s.id).await, Attention::Failed);
    fx.svc
        .overview
        .mark_seen(&fx.h.owner, &s.id, None)
        .await
        .unwrap();
    assert_eq!(fx.attention(&fx.h.owner, s.id).await, Attention::None);

    // The owner's attention entries are in its feed.
    let page = fx
        .svc
        .overview
        .replay(&fx.h.owner, None, 500, FeedFilter::default())
        .await
        .unwrap();
    let attention: Vec<_> = page
        .entries
        .iter()
        .filter(|e| e.entry.kind == FeedKind::Attention)
        .collect();
    assert_eq!(attention.len(), 4);
    assert_eq!(
        attention.last().unwrap().entry.data.attention,
        Some(Attention::None)
    );
}

#[tokio::test]
async fn preferences_round_trip_and_compare_and_set() {
    let fx = fixture().await;
    let s = fx.h.seed_session("pinned").await;
    let empty = fx.svc.overview.preferences(&fx.h.owner).await.unwrap();
    assert_eq!(empty.revision, 0);
    assert_eq!(empty.preferences, HubPreferences::default());
    let prefs = HubPreferences {
        pinned: vec![s.id],
        order: vec![s.id],
        group_mode: GroupMode::Workspace,
        collapsed_groups: vec!["idle".into()],
    };
    let v = fx
        .svc
        .overview
        .set_preferences(&fx.h.owner, prefs.clone(), Some(0))
        .await
        .unwrap();
    assert_eq!(v.revision, 1);
    let got = fx.svc.overview.preferences(&fx.h.owner).await.unwrap();
    assert_eq!(got.preferences, prefs);
    assert_eq!(got.revision, 1);
    // Stale guard.
    let err = fx
        .svc
        .overview
        .set_preferences(&fx.h.owner, HubPreferences::default(), Some(0))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::SessionConflict);
    // Invalid documents are refused.
    let err = fx
        .svc
        .overview
        .set_preferences(
            &fx.h.owner,
            HubPreferences {
                pinned: vec![s.id, s.id],
                ..HubPreferences::default()
            },
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    // Per principal.
    let other = fx.h.stranger();
    assert_eq!(
        fx.svc.overview.preferences(&other).await.unwrap().revision,
        0
    );
    // A preferences entry reaches only the owner's feed.
    let page = fx
        .svc
        .overview
        .replay(&fx.h.owner, None, 100, FeedFilter::default())
        .await
        .unwrap();
    let p = page
        .entries
        .iter()
        .find(|e| e.entry.kind == FeedKind::Preferences)
        .unwrap();
    assert_eq!(p.entry.data.revision, Some(1));
    let page = fx
        .svc
        .overview
        .replay(&other, None, 100, FeedFilter::default())
        .await
        .unwrap();
    assert!(page.entries.is_empty());
}

#[tokio::test]
async fn activity_line_and_usage_follow_events() {
    let fx = fixture().await;
    let s = fx.h.seed_session("busy").await;
    let turn = TurnId::new();
    fx.append(
        s.id,
        Some(turn),
        EventPayload::TurnStarted(Default::default()),
    )
    .await;
    fx.drain().await;
    let st = fx.h.store.session_state(&s.id).await.unwrap().unwrap();
    assert_eq!(st.activity.as_ref().unwrap().kind, ActivityKind::Responding);

    fx.append(
        s.id,
        Some(turn),
        EventPayload::ToolExecutionStarted(ToolExecutionStartedPayload {
            tool_execution_id: ToolExecutionId::new(),
            tool_id: ToolId::new("fs.read").unwrap(),
            input_summary: format!("src/lib.rs\n\u{1b}[31m{}", "x".repeat(400)),
        }),
    )
    .await;
    fx.drain().await;
    let st = fx.h.store.session_state(&s.id).await.unwrap().unwrap();
    let a = st.activity.unwrap();
    assert_eq!(a.kind, ActivityKind::Tool);
    assert!(
        a.text.starts_with("running fs.read: src/lib.rs"),
        "{}",
        a.text
    );
    assert!(a.text.chars().count() <= 120, "bounded");
    assert!(!a.text.chars().any(char::is_control), "single safe line");

    let now = craft_domain::clock::Clock::now(fx.h.clock.as_ref());
    fx.append(
        s.id,
        Some(turn),
        EventPayload::PermissionRequested(PermissionRequestedPayload {
            approval_id: craft_domain::ids::ApprovalId::new(),
            tool_execution_id: None,
            requesting_agent: AgentId::new("coder").unwrap(),
            action_description: "run cargo test".into(),
            risk_level: craft_domain::entities::RiskLevel::Medium,
            requested_permissions: vec![],
            request_payload_summary: "cargo test".into(),
            rule: ApprovalRule::AnyApprover,
            expires_at: now + chrono::Duration::minutes(5),
            approval: None,
        }),
    )
    .await;
    fx.drain().await;
    let st = fx.h.store.session_state(&s.id).await.unwrap().unwrap();
    assert_eq!(
        st.activity.as_ref().unwrap().text,
        "waiting for approval: run cargo test"
    );

    fx.append(s.id, Some(turn), completed(100, 250)).await;
    fx.append(s.id, Some(TurnId::new()), completed(50, 50))
        .await;
    fx.drain().await;
    let st = fx.h.store.session_state(&s.id).await.unwrap().unwrap();
    assert_eq!(st.activity.as_ref().unwrap().kind, ActivityKind::Done);
    assert_eq!(st.usage.input_tokens, 150);
    assert_eq!(st.usage.output_tokens, 20);
    assert_eq!(st.usage.cost_micros, 300);
    assert_eq!(st.usage.turns, 2);

    fx.append(
        s.id,
        None,
        EventPayload::TurnFailed(ErrorPayload {
            error: craft_domain::entities::ErrorInfo::new("provider", "provider timeout"),
        }),
    )
    .await;
    fx.drain().await;
    let st = fx.h.store.session_state(&s.id).await.unwrap().unwrap();
    assert_eq!(
        st.activity.as_ref().unwrap().text,
        "failed: provider timeout"
    );
    // Redelivery never double counts.
    let events = fx.h.store.all_events(&s.id);
    fx.svc.relay_sink().deliver(&events).await.unwrap();
    let again = fx.h.store.session_state(&s.id).await.unwrap().unwrap();
    assert_eq!(again.usage, st.usage);
    // Annotations expose the same line.
    let sv = SessionRepo::get(&fx.h.store, &s.id).await.unwrap();
    let o = fx
        .svc
        .overview
        .annotate(&fx.h.owner, std::slice::from_ref(&sv.value))
        .await
        .unwrap();
    let o = o.get(&s.id).unwrap();
    assert_eq!(o.usage.unwrap().turns, 2);
    assert_eq!(o.activity.as_ref().unwrap().kind, ActivityKind::Failed);
}

async fn untitled_with_turn(fx: &Fx, title: Option<&str>, text: &str) -> (SessionId, TurnId) {
    let created = fx
        .svc
        .sessions
        .create(
            &fx.h.owner,
            CreateSession {
                project_id: Some(fx.h.project.id),
                workspace_id: Some(fx.h.workspace.id),
                title: title.map(str::to_owned),
                ..CreateSession::default()
            },
        )
        .await
        .unwrap();
    let started = fx
        .svc
        .turns
        .start(
            &fx.h.owner,
            StartTurn {
                session_id: created.value.id,
                text: text.to_owned(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    (created.value.id, started.turn.value.id)
}

#[tokio::test]
async fn suggested_title_never_overwrites_a_user_title() {
    let fx = fixture().await;
    // Placeholder: the first turn's message becomes the title.
    let (s, turn) = untitled_with_turn(&fx, None, "fix the flaky checkout test.\nDetails…").await;
    let before = SessionRepo::get(&fx.h.store, &s).await.unwrap();
    assert_eq!(before.value.title_source, TitleSource::Placeholder);
    fx.append(s, Some(turn), completed(1, 1)).await;
    fx.drain().await;
    let after = SessionRepo::get(&fx.h.store, &s).await.unwrap();
    assert_eq!(after.value.title, "Fix the flaky checkout test");
    assert_eq!(after.value.title_source, TitleSource::Suggested);
    // The change is an ordinary session.updated event and reaches the feed.
    fx.drain().await;
    let page = fx
        .svc
        .overview
        .replay(&fx.h.owner, None, 500, FeedFilter::default())
        .await
        .unwrap();
    assert!(
        page.entries
            .iter()
            .any(|e| e.entry.kind == FeedKind::SessionUpdated
                && e.entry.data.title.as_deref() == Some("Fix the flaky checkout test"))
    );
    // A second completion does not suggest again.
    fx.append(s, Some(turn), completed(1, 1)).await;
    fx.drain().await;
    assert_eq!(
        SessionRepo::get(&fx.h.store, &s).await.unwrap().value.title,
        "Fix the flaky checkout test"
    );

    // A title given at creation is never replaced.
    let (u, turn) = untitled_with_turn(&fx, Some("my title"), "rename me please").await;
    fx.append(u, Some(turn), completed(1, 1)).await;
    fx.drain().await;
    let kept = SessionRepo::get(&fx.h.store, &u).await.unwrap();
    assert_eq!(kept.value.title, "my title");
    assert_eq!(kept.value.title_source, TitleSource::User);

    // A rename that lands before the suggestion wins.
    let (r, turn) = untitled_with_turn(&fx, None, "something long enough").await;
    fx.svc
        .sessions
        .update(
            &fx.h.owner,
            &r,
            SessionPatch {
                title: Some("renamed by hand".into()),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap();
    fx.append(r, Some(turn), completed(1, 1)).await;
    fx.drain().await;
    let renamed = SessionRepo::get(&fx.h.store, &r).await.unwrap();
    assert_eq!(renamed.value.title, "renamed by hand");
    assert_eq!(renamed.value.title_source, TitleSource::User);
    // Directly: the service refuses once a person chose the title.
    assert!(fx.svc.sessions.suggest_title(&r).await.unwrap().is_none());
}

#[tokio::test]
async fn approvals_are_listed_across_visible_sessions() {
    let fx = fixture().await;
    let a = fx.h.seed_session("a").await;
    let b = fx.h.seed_session("b").await;
    let foreign = {
        // A session of another user in the same store.
        let now = craft_domain::clock::Clock::now(fx.h.clock.as_ref());
        let s = Session::new_root(
            fx.h.project.id,
            fx.h.workspace.id,
            craft_domain::ids::UserId::new(),
            NewSession::default(),
            now,
        )
        .unwrap();
        SessionRepo::create(&fx.h.store, s.clone(), vec![])
            .await
            .unwrap();
        s
    };
    let five = chrono::Duration::minutes(5);
    let ra = services_ops_support::seed_approval(
        &fx.h,
        &a.id,
        TurnId::new(),
        ApprovalRule::AnyApprover,
        five,
    )
    .await;
    fx.h.clock.advance(chrono::Duration::seconds(1));
    let rb = services_ops_support::seed_approval(
        &fx.h,
        &b.id,
        TurnId::new(),
        ApprovalRule::AnyApprover,
        five,
    )
    .await;
    services_ops_support::seed_approval(
        &fx.h,
        &foreign.id,
        TurnId::new(),
        ApprovalRule::AnyApprover,
        five,
    )
    .await;

    let page = fx
        .svc
        .overview
        .list_approvals(&fx.h.owner, &[ApprovalStatus::Pending], None, 10)
        .await
        .unwrap();
    let ids: Vec<_> = page.items.iter().map(|x| x.id).collect();
    assert_eq!(ids, vec![ra.id, rb.id], "oldest first, foreign hidden");
    assert!(page.next.is_none());
    // Pagination.
    let first = fx
        .svc
        .overview
        .list_approvals(&fx.h.owner, &[ApprovalStatus::Pending], None, 1)
        .await
        .unwrap();
    assert_eq!(first.items.len(), 1);
    let second = fx
        .svc
        .overview
        .list_approvals(&fx.h.owner, &[ApprovalStatus::Pending], first.next, 1)
        .await
        .unwrap();
    assert_eq!(second.items[0].id, rb.id);
    // A member with a grant on b only sees b's.
    let member = fx.h.member(&b, AccessLevel::Approver);
    let page = fx
        .svc
        .overview
        .list_approvals(&member, &[], None, 10)
        .await
        .unwrap();
    assert_eq!(
        page.items.iter().map(|x| x.id).collect::<Vec<_>>(),
        vec![rb.id]
    );
}
