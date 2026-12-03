//! Asynchronous execution of client requests and the session subscription.
//!
//! [`ClientRunner`] turns each [`ClientRequest`] into protocol calls on its
//! own task and reports the outcome as a background event carrying the
//! request's correlation id. Properties:
//!
//! * **Owned tasks**: every task lives in the runner's `JoinSet` under one
//!   `CancellationToken`. [`ClientRunner::shutdown`] cancels them, joins them
//!   under a deadline and aborts stragglers. Nothing is detached.
//! * **Cancellation**: [`ClientRunner::cancel`] aborts the task of a request;
//!   dropping the SDK future makes the SDK send `$/cancelRequest`.
//! * **Bounded channel, explicit backpressure**: results and stream events
//!   are sent with `send().await` into the bounded event channel. A slow UI
//!   therefore slows the forwarder, which stops polling the subscription,
//!   which lets the SDK's own slow-consumer policy apply. Nothing is dropped
//!   and nothing grows without bound.
//! * **One subscription**: opening a session replaces the previous
//!   subscription. The task that opens a session delivers the snapshot
//!   first and then forwards the stream, so the dispatcher always sees
//!   "snapshot, then events after it" in order.
//! * **One feed**: the agent hub's `feed.subscribe` runs on its own task
//!   ([`ClientRunner::stop_feed`] ends it; a new `FeedSubscribe` replaces
//!   it). It listens before subscribing, answers the request, then forwards
//!   the batches of its own subscription id; on stop it unsubscribes within
//!   a short deadline.
//!
//! Closing or crashing never touches a session: the runner only reads,
//! subscribes and forwards explicit user commands.

use std::collections::HashMap;
use std::time::Duration;

use craft_client::{Client, ClientError, FeedStreamItem, SubscribeOptions};
use craft_protocol::dto::{DecisionKind, SessionConfig};
use craft_protocol::error::ErrorKind;
use craft_protocol::ids::{IdempotencyKey, SessionId};
use craft_protocol::methods::{
    EventSnapshotParams, FeedFilter, FeedReplayParams, FeedSubscribeParams, FeedUnsubscribeParams,
    ForkPoint, HubPreferencesSetParams, PermissionApproveParams, PermissionListParams,
    PermissionRejectParams, ProcessListParams, RewindBoundary, SessionAttachParams,
    SessionCancelParams, SessionCheckpointsListParams, SessionDetachParams, SessionForkParams,
    SessionIdParams, SessionInterruptParams, SessionListParams, SessionMarkSeenParams,
    SessionResumeParams, SessionRewindParams, SessionSetExecutionModeParams, SessionTreeParams,
    SessionUpdateParams, TranscriptGetParams, TurnInput, TurnStartParams, TurnSteerParams,
    WorkspaceGetParams, WorkspaceListParams,
};
use craft_protocol::pagination::PageRequest;
use craft_protocol::{ErrorCode, dto::ApprovalStatus};
use futures::StreamExt;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use super::request::{
    ClientRequest, ClientResponse, HistoryPage, Opened, RequestId, ResponseData, SessionOp,
};
use super::{controls, intake, permissions};
use crate::events::{
    AppEvent, ConnectionStatus, ErrorClass, FailureKind, FeedEvent, StreamEvent, TuiEvent,
    TuiFailure,
};

/// Rows requested per list call.
const LIST_LIMIT: u32 = 200;
/// Pages of `session.list` followed per refresh (the cache keeps
/// `state::MAX_SESSIONS` rows; more pages would be dropped anyway).
const SESSION_PAGES: usize = 3;
/// Transcript entries fetched for the hub's peek.
const PEEK_ENTRIES: u32 = 8;
/// How long a stopped feed waits for `feed.unsubscribe` to be answered.
const FEED_UNSUBSCRIBE: Duration = Duration::from_millis(500);

/// Executes client requests and owns the session subscription.
#[derive(Debug)]
pub struct ClientRunner {
    client: Client,
    events: mpsc::Sender<TuiEvent>,
    tasks: JoinSet<()>,
    cancel: CancellationToken,
    requests: HashMap<RequestId, AbortHandle>,
    subscription: Option<(SessionId, CancellationToken)>,
    feed: Option<CancellationToken>,
}

impl ClientRunner {
    /// A runner that reports into `events`.
    #[must_use]
    pub fn new(client: Client, events: mpsc::Sender<TuiEvent>) -> Self {
        Self {
            client,
            events,
            tasks: JoinSet::new(),
            cancel: CancellationToken::new(),
            requests: HashMap::new(),
            subscription: None,
            feed: None,
        }
    }

    /// Starts executing `request`. Must be called inside a Tokio runtime.
    pub fn execute(&mut self, id: RequestId, request: ClientRequest) {
        self.reap();
        let client = self.client.clone();
        let events = self.events.clone();
        let cancel = self.cancel.child_token();
        let stream_token = match &request {
            ClientRequest::OpenSession { session_id, .. } => {
                self.unsubscribe_all();
                let token = self.cancel.child_token();
                self.subscription = Some((session_id.clone(), token.clone()));
                Some(token)
            }
            ClientRequest::FeedSubscribe { .. } => {
                self.stop_feed();
                let token = self.cancel.child_token();
                self.feed = Some(token.clone());
                Some(token)
            }
            _ => None,
        };
        let handle = self.tasks.spawn(async move {
            match (request, stream_token) {
                (
                    ClientRequest::OpenSession {
                        session_id,
                        attach,
                        subscribe,
                    },
                    Some(token),
                ) => {
                    // Cancellation of this task goes through the stream
                    // token, so that the subscription is closed gracefully.
                    open_session(&client, id, session_id, attach, subscribe, &events, token).await;
                }
                (
                    ClientRequest::FeedSubscribe {
                        after,
                        workspace_prefix,
                    },
                    Some(token),
                ) => {
                    feed(&client, id, after, workspace_prefix, &events, token).await;
                }
                (request, _) => {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {}
                        () = run_request(client, id, request, events) => {}
                    }
                }
            }
        });
        self.requests.insert(id, handle);
    }

    /// Aborts the task of a pending request.
    pub fn cancel(&mut self, id: RequestId) {
        if let Some(handle) = self.requests.remove(&id) {
            handle.abort();
        }
    }

    /// Drops the subscription of `session` (if it is the current one).
    pub fn unsubscribe(&mut self, session: &SessionId) {
        if self
            .subscription
            .as_ref()
            .is_some_and(|(id, _)| id == session)
        {
            self.unsubscribe_all();
        }
    }

    fn unsubscribe_all(&mut self) {
        if let Some((_, token)) = self.subscription.take() {
            token.cancel();
        }
    }

    /// Ends the agent hub's feed subscription (it unsubscribes within a
    /// short deadline). Nothing happens without one.
    pub fn stop_feed(&mut self) {
        if let Some(token) = self.feed.take() {
            token.cancel();
        }
    }

    /// Collects finished tasks. Called on every use; cheap.
    pub fn reap(&mut self) {
        while let Some(result) = self.tasks.try_join_next() {
            if let Err(error) = result
                && error.is_panic()
            {
                tracing::error!(%error, "a client task panicked");
            }
        }
        self.requests.retain(|_, handle| !handle.is_finished());
    }

    /// Tasks currently alive.
    #[must_use]
    pub fn live_tasks(&self) -> usize {
        self.tasks.len()
    }

    /// The connection state of the underlying client.
    #[must_use]
    pub fn connection(&self) -> ConnectionStatus {
        Self::status_of(self.client.connection_state())
    }

    /// The TUI's view of an SDK connection state.
    #[must_use]
    pub fn status_of(state: craft_client::ConnectionState) -> ConnectionStatus {
        match state {
            craft_client::ConnectionState::Connected => ConnectionStatus::Connected,
            craft_client::ConnectionState::Reconnecting { attempt, cause } => {
                ConnectionStatus::Reconnecting { attempt, cause }
            }
            craft_client::ConnectionState::Closed { reason } => ConnectionStatus::Closed { reason },
            _ => ConnectionStatus::Connected,
        }
    }

    /// Stops every task: cancels them, waits up to `deadline` and aborts what
    /// is left. Returns the number of aborted tasks. Subscriptions get the
    /// chance to unsubscribe cleanly within the deadline.
    pub async fn shutdown(&mut self, deadline: Duration) -> usize {
        self.unsubscribe_all();
        self.stop_feed();
        self.cancel.cancel();
        let joined = tokio::time::timeout(deadline, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
        let aborted = if joined.is_err() { self.tasks.len() } else { 0 };
        self.tasks.shutdown().await;
        self.requests.clear();
        aborted
    }
}

async fn run_request(
    client: Client,
    id: RequestId,
    request: ClientRequest,
    events: mpsc::Sender<TuiEvent>,
) {
    let result = perform(&client, request).await.map_err(failure);
    let _ = events
        .send(TuiEvent::Background(ClientResponse { id, result }))
        .await;
}

fn key(key: &str) -> Result<IdempotencyKey, ClientError> {
    IdempotencyKey::new(key).map_err(|e| ClientError::Config(e.to_string()))
}

fn page() -> PageRequest {
    PageRequest {
        cursor: None,
        limit: Some(LIST_LIMIT),
    }
}

async fn perform(client: &Client, request: ClientRequest) -> Result<ResponseData, ClientError> {
    Ok(match request {
        ClientRequest::ListSessions => {
            // Paginated with a cap: at most `SESSION_PAGES` pages.
            let mut items = Vec::new();
            let mut cursor = None;
            for _ in 0..SESSION_PAGES {
                let params = SessionListParams {
                    page: PageRequest {
                        cursor: cursor.take(),
                        limit: Some(LIST_LIMIT),
                    },
                    ..SessionListParams::default()
                };
                let result = client.sessions().list(params).await?;
                items.extend(result.items);
                match result.page.next_cursor {
                    Some(next) if items.len() < crate::state::MAX_SESSIONS => cursor = Some(next),
                    _ => break,
                }
            }
            ResponseData::Sessions(items)
        }
        ClientRequest::ListSessionApprovals { session_id } => {
            let params = PermissionListParams {
                session_id: Some(session_id),
                status: vec![ApprovalStatus::Pending],
                page: page(),
            };
            ResponseData::Approvals(client.permissions().list(params).await?.items)
        }
        ClientRequest::PeekTranscript { session_id } => {
            let mut params = TranscriptGetParams::new(session_id);
            params.latest = true;
            params.page.limit = Some(PEEK_ENTRIES);
            let result = client.transcripts().get(params).await?;
            ResponseData::History(HistoryPage {
                entries: result.entries,
                has_more_before: result.has_more_before,
                cursor: result.prev_cursor,
            })
        }
        ClientRequest::DispatchSession { params, .. } => {
            ResponseData::Session(Box::new(client.sessions().create(*params).await?.session))
        }
        ClientRequest::DispatchTurn {
            session_id,
            key: idempotency,
            text,
        } => {
            let params = TurnStartParams {
                session_id,
                input: TurnInput {
                    text,
                    artifact_ids: Vec::new(),
                },
                configuration: None,
                queue_if_busy: true,
                skills: Vec::new(),
            };
            let result = client
                .turns()
                .start(params)
                .idempotency_key(key(&idempotency)?)
                .await?;
            ResponseData::Turn(Box::new(result.turn))
        }
        ClientRequest::RenameSession {
            session_id,
            title,
            expected_revision,
        } => {
            let params = SessionUpdateParams {
                session_id,
                expected_revision,
                title: Some(title),
                description: None,
                tags: None,
                metadata: craft_protocol::dto::JsonObject::default(),
                configuration: None,
            };
            ResponseData::Session(Box::new(client.sessions().update(params).await?.session))
        }
        ClientRequest::ListApprovals => {
            let params = PermissionListParams {
                session_id: None,
                status: vec![ApprovalStatus::Pending],
                page: page(),
            };
            ResponseData::Approvals(client.permissions().list(params).await?.items)
        }
        ClientRequest::OpenSession { .. } | ClientRequest::FeedSubscribe { .. } => {
            return Err(ClientError::Config(
                "streams are handled separately".to_owned(),
            ));
        }
        ClientRequest::FeedReplay {
            after,
            limit,
            workspace_prefix,
        } => {
            let params = FeedReplayParams {
                after_feed_sequence: after,
                limit: Some(limit),
                filter: feed_filter(workspace_prefix),
            };
            ResponseData::FeedPage(Box::new(client.feed().replay(params).await?))
        }
        ClientRequest::MarkSeen {
            session_id,
            sequence,
        } => {
            let params = SessionMarkSeenParams {
                session_id,
                sequence,
            };
            ResponseData::Seen(Box::new(client.sessions().mark_seen(params).await?))
        }
        ClientRequest::GetHubPreferences => {
            ResponseData::HubPreferences(Box::new(client.hub().preferences_get().await?))
        }
        ClientRequest::SetHubPreferences {
            preferences,
            expected_revision,
            ..
        } => {
            let params = HubPreferencesSetParams {
                preferences,
                expected_revision: Some(expected_revision),
            };
            ResponseData::HubPreferences(Box::new(client.hub().preferences_set(params).await?))
        }
        request @ (ClientRequest::ListModels
        | ClientRequest::SetModel { .. }
        | ClientRequest::Compact { .. }
        | ClientRequest::SessionContext { .. }
        | ClientRequest::SessionUsage { .. }
        | ClientRequest::ListFiles { .. }
        | ClientRequest::WorkspaceStatus { .. }
        | ClientRequest::WorkspaceDiff { .. }) => return controls::perform(client, request).await,
        request @ (ClientRequest::SetPermissionMode { .. }
        | ClientRequest::ListPolicies { .. }
        | ClientRequest::RevokePolicy { .. }
        | ClientRequest::ListSkills { .. }) => return permissions::perform(client, request).await,
        ClientRequest::Subagent(request) => {
            return super::subagents::perform(client, request).await;
        }
        ClientRequest::LoadHistory {
            session_id,
            cursor,
            before_sequence,
        } => {
            let mut params = TranscriptGetParams::new(session_id);
            match (cursor, before_sequence) {
                (Some(cursor), _) => params.page.cursor = Some(cursor),
                (None, Some(sequence)) => params.to_sequence = Some(sequence),
                (None, None) => params.latest = true,
            }
            let result = client.transcripts().get(params).await?;
            ResponseData::History(HistoryPage {
                entries: result.entries,
                has_more_before: result.has_more_before,
                cursor: result.prev_cursor,
            })
        }
        ClientRequest::StartTurn {
            session_id,
            key: idempotency,
            text,
            skills,
        } => {
            let params = TurnStartParams {
                session_id,
                input: TurnInput {
                    text,
                    artifact_ids: Vec::new(),
                },
                configuration: None,
                queue_if_busy: true,
                skills,
            };
            let result = client
                .turns()
                .start(params)
                .idempotency_key(key(&idempotency)?)
                .await?;
            ResponseData::Turn(Box::new(result.turn))
        }
        ClientRequest::Steer {
            turn_id,
            key: idempotency,
            text,
            ..
        } => {
            client
                .turns()
                .steer(TurnSteerParams { turn_id, text })
                .idempotency_key(key(&idempotency)?)
                .await?;
            ResponseData::Done
        }
        ClientRequest::CreateSession(params) => {
            ResponseData::Session(Box::new(client.sessions().create(*params).await?.session))
        }
        ClientRequest::SessionOp { session_id, op } => session_op(client, session_id, op).await?,
        ClientRequest::RefreshSnapshot { session_id } => {
            let params = EventSnapshotParams {
                session_id,
                max_turns: None,
                max_items: None,
            };
            ResponseData::Snapshot(Box::new(client.events().snapshot(params).await?.snapshot))
        }
        ClientRequest::DecideApproval {
            approval_id,
            decision,
            scope,
            comment,
        } => {
            let result = match decision {
                DecisionKind::Approve => {
                    client
                        .permissions()
                        .approve(PermissionApproveParams {
                            approval_id,
                            scope,
                            expires_at: None,
                            comment,
                        })
                        .await?
                }
                _ => {
                    client
                        .permissions()
                        .reject(PermissionRejectParams {
                            approval_id,
                            comment,
                        })
                        .await?
                }
            };
            ResponseData::Decided(Box::new(result))
        }
        ClientRequest::GetWorkspace(workspace_id) => {
            let result = client
                .workspaces()
                .get(WorkspaceGetParams { workspace_id })
                .await?;
            ResponseData::Workspace(Box::new(result.workspace))
        }
        ClientRequest::ListWorkspaces => {
            let params = WorkspaceListParams {
                project_id: None,
                page: page(),
            };
            ResponseData::Workspaces(client.workspaces().list(params).await?.items)
        }
        ClientRequest::ListProcesses { session_id } => {
            let params = ProcessListParams {
                session_id,
                status: Vec::new(),
                page: page(),
            };
            ResponseData::Processes(client.processes().list(params).await?.items)
        }
        ClientRequest::SessionTree { session_id } => {
            let params = SessionTreeParams {
                session_id,
                max_depth: Some(4),
            };
            ResponseData::Tree(Box::new(client.sessions().tree(params).await?.root))
        }
        ClientRequest::ListCheckpoints { session_id } => {
            let params = SessionCheckpointsListParams { session_id };
            ResponseData::Checkpoints(client.sessions().checkpoints_list(params).await?.items)
        }
        ClientRequest::Rewind {
            session_id,
            to_turn_id,
            mode,
            force,
        } => {
            let params = SessionRewindParams {
                session_id,
                to_turn_id,
                mode,
                boundary: RewindBoundary::Before,
                force,
                interrupt: false,
                dry_run: false,
            };
            ResponseData::Rewound(Box::new(client.sessions().rewind(params).await?))
        }
    })
}

async fn session_op(
    client: &Client,
    session_id: SessionId,
    op: SessionOp,
) -> Result<ResponseData, ClientError> {
    let sessions = client.sessions();
    let reason = Some("requested from the TUI".to_owned());
    let session = match op {
        SessionOp::Attach => {
            let result = sessions
                .attach(SessionAttachParams {
                    session_id,
                    access_level: None,
                })
                .await?;
            return Ok(ResponseData::Attached(Box::new(result.attachment)));
        }
        SessionOp::Detach => {
            sessions
                .detach(SessionDetachParams {
                    session_id,
                    attachment_id: None,
                })
                .await?;
            return Ok(ResponseData::Done);
        }
        SessionOp::Interrupt => {
            sessions
                .interrupt(SessionInterruptParams { session_id, reason })
                .await?
                .session
        }
        SessionOp::Cancel => {
            sessions
                .cancel(SessionCancelParams {
                    session_id,
                    turn_ids: Vec::new(),
                    reason,
                })
                .await?
                .session
        }
        SessionOp::Resume => {
            sessions
                .resume(SessionResumeParams { session_id })
                .await?
                .session
        }
        SessionOp::Archive => {
            sessions
                .archive(SessionIdParams { session_id })
                .await?
                .session
        }
        SessionOp::Fork { title } => {
            sessions
                .fork(SessionForkParams {
                    session_id,
                    fork_point: ForkPoint::Entire,
                    title,
                    workspace_id: None,
                    new_worktree: false,
                    branch: None,
                    configuration: SessionConfig::default(),
                    instructions: None,
                })
                .await?
                .session
        }
        SessionOp::SetMode(execution_mode) => {
            sessions
                .set_execution_mode(SessionSetExecutionModeParams {
                    session_id,
                    execution_mode,
                    schedule: None,
                })
                .await?
                .session
        }
        SessionOp::Rename { title } => {
            sessions
                .update(SessionUpdateParams {
                    session_id,
                    expected_revision: None,
                    title: Some(title),
                    description: None,
                    tags: None,
                    metadata: craft_protocol::dto::JsonObject::default(),
                    configuration: None,
                })
                .await?
                .session
        }
    };
    Ok(ResponseData::Session(Box::new(session)))
}

/// Attaches (optionally), fetches the snapshot, answers the request, then
/// forwards the event stream until the subscription token is cancelled.
async fn open_session(
    client: &Client,
    id: RequestId,
    session_id: SessionId,
    attach: bool,
    subscribe: bool,
    events: &mpsc::Sender<TuiEvent>,
    token: CancellationToken,
) {
    let opening = async {
        let attachment = if attach {
            let params = SessionAttachParams {
                session_id: session_id.clone(),
                access_level: None,
            };
            match client.sessions().attach(params).await {
                Ok(result) => Some(result.attachment),
                // Attaching is optional: a server without it still lets us view.
                Err(error) if failure_of(&error).is_unsupported() => None,
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let snapshot = client
            .events()
            .snapshot(EventSnapshotParams {
                session_id: session_id.clone(),
                max_turns: None,
                max_items: None,
            })
            .await?
            .snapshot;
        let subscription = if subscribe {
            let options = SubscribeOptions::default().after_sequence(snapshot.last_event_sequence);
            match client.subscribe_session(session_id.clone(), options).await {
                Ok(subscription) => Some(subscription),
                Err(error) if failure_of(&error).is_unsupported() => None,
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        Ok((snapshot, attachment, subscription))
    };
    let opened = tokio::select! {
        biased;
        () = token.cancelled() => return,
        opened = opening => opened,
    };
    let (result, subscription) = match opened {
        Ok((snapshot, attachment, subscription)) => (
            Ok(ResponseData::Opened(Box::new(Opened {
                snapshot,
                attachment,
                live: subscription.is_some(),
            }))),
            subscription,
        ),
        Err(error) => (Err(failure(error)), None),
    };
    if events
        .send(TuiEvent::Background(ClientResponse { id, result }))
        .await
        .is_err()
    {
        return;
    }
    let Some(mut subscription) = subscription else {
        return;
    };
    let forward = |event: StreamEvent| {
        events.send(TuiEvent::Application(AppEvent::Session {
            session_id: session_id.clone(),
            event,
        }))
    };
    loop {
        let item = tokio::select! {
            biased;
            () = token.cancelled() => break,
            item = subscription.next() => item,
        };
        let event = match item {
            Some(Ok(event)) => match intake::stream_event(event) {
                Some(event) => event,
                // A stream item this version does not know: nothing to project.
                None => continue,
            },
            Some(Err(error)) => {
                let _ = forward(StreamEvent::Ended(Some(error.to_string()))).await;
                break;
            }
            None => {
                let _ = forward(StreamEvent::Ended(None)).await;
                break;
            }
        };
        if forward(event).await.is_err() {
            break;
        }
    }
    // Flushes the final acknowledgement and unsubscribes (bounded by the SDK).
    subscription.close().await;
}

fn feed_filter(workspace_prefix: Option<String>) -> FeedFilter {
    FeedFilter {
        workspace_path_prefix: workspace_prefix,
        ..FeedFilter::default()
    }
}

/// Subscribes to the daemon-wide feed, answers the request, then forwards
/// the batches of this subscription until `token` is cancelled, the server
/// ends it (`resync_required`) or this listener lags. Listens before
/// subscribing so no replay batch is missed.
async fn feed(
    client: &Client,
    id: RequestId,
    after: Option<u64>,
    workspace_prefix: Option<String>,
    events: &mpsc::Sender<TuiEvent>,
    token: CancellationToken,
) {
    let mut stream = client.feed_notifications();
    let params = FeedSubscribeParams {
        after_feed_sequence: after,
        filter: feed_filter(workspace_prefix),
    };
    let subscribed = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = client.feed().subscribe(params) => result,
    };
    let (result, subscription) = match subscribed {
        Ok(result) => (
            Ok(ResponseData::FeedSubscribed {
                subscription_id: result.subscription_id.clone(),
                after: result.after_feed_sequence,
                replayed_through: result.replayed_through,
            }),
            Some(result.subscription_id),
        ),
        Err(error) => (Err(failure(error)), None),
    };
    if events
        .send(TuiEvent::Background(ClientResponse { id, result }))
        .await
        .is_err()
    {
        return;
    }
    let Some(subscription) = subscription else {
        return;
    };
    let forward = |event: FeedEvent| events.send(TuiEvent::Application(AppEvent::Feed(event)));
    let mut ended_by_server = false;
    loop {
        let item = tokio::select! {
            biased;
            () = token.cancelled() => break,
            item = stream.next() => item,
        };
        let event = match item {
            Some(FeedStreamItem::Batch(batch)) if batch.subscription_id == subscription => {
                FeedEvent::Batch {
                    generation: id,
                    batch: Box::new(batch),
                }
            }
            Some(FeedStreamItem::ResyncRequired {
                subscription_id,
                after_feed_sequence,
            }) if subscription_id.as_ref().is_none_or(|s| s == &subscription) => {
                ended_by_server = true;
                let _ = forward(FeedEvent::Resync {
                    generation: id,
                    after: after_feed_sequence,
                })
                .await;
                break;
            }
            Some(FeedStreamItem::Lagged { .. }) => {
                let _ = forward(FeedEvent::Lagged { generation: id }).await;
                break;
            }
            // Another subscription's batch, or something newer than this
            // version knows.
            Some(_) => continue,
            None => {
                let _ = forward(FeedEvent::Ended { generation: id }).await;
                break;
            }
        };
        if forward(event).await.is_err() {
            break;
        }
    }
    if !ended_by_server {
        let params = FeedUnsubscribeParams {
            subscription_id: subscription,
        };
        let _ = tokio::time::timeout(FEED_UNSUBSCRIBE, client.feed().unsubscribe(params)).await;
    }
}

fn failure(error: ClientError) -> TuiFailure {
    failure_of(&error)
}

/// Maps an SDK error onto the TUI's typed failure. Matching is on the
/// structured kind, never on message text.
fn failure_of(error: &ClientError) -> TuiFailure {
    let message = error.to_string();
    let (class, kind) = match error {
        ClientError::Rpc(rpc) => {
            if rpc.code == ErrorCode::MethodNotFound {
                (ErrorClass::Application, FailureKind::Unsupported)
            } else {
                match rpc.kind() {
                    ErrorKind::UnsupportedCapability => {
                        (ErrorClass::Application, FailureKind::Unsupported)
                    }
                    ErrorKind::NotFound => (ErrorClass::Application, FailureKind::NotFound),
                    ErrorKind::SessionConflict | ErrorKind::IdempotencyConflict => {
                        (ErrorClass::Application, FailureKind::Conflict)
                    }
                    ErrorKind::Authentication | ErrorKind::Authorization => {
                        (ErrorClass::Authorization, FailureKind::Other)
                    }
                    ErrorKind::Validation => (ErrorClass::InvalidInput, FailureKind::Other),
                    ErrorKind::Cancelled => (ErrorClass::Recoverable, FailureKind::Cancelled),
                    ErrorKind::RateLimited | ErrorKind::Unavailable => {
                        (ErrorClass::Recoverable, FailureKind::Other)
                    }
                    _ if error.is_retryable() => (ErrorClass::Recoverable, FailureKind::Other),
                    _ => (ErrorClass::Application, FailureKind::Other),
                }
            }
        }
        ClientError::Transport(_) | ClientError::Timeout { .. } => {
            (ErrorClass::Connection, FailureKind::Other)
        }
        ClientError::Cancelled => (ErrorClass::Recoverable, FailureKind::Cancelled),
        ClientError::Closed => (ErrorClass::NonRecoverable, FailureKind::Other),
        ClientError::CapabilityMismatch { .. } | ClientError::Unsupported(_) => {
            (ErrorClass::Application, FailureKind::Unsupported)
        }
        ClientError::Subscription(craft_client::SubscriptionError::Unsupported) => {
            (ErrorClass::Application, FailureKind::Unsupported)
        }
        _ => (ErrorClass::Application, FailureKind::Other),
    };
    let failure = TuiFailure::new(class, kind, message);
    match error {
        ClientError::Rpc(rpc) => failure.with_rpc(
            rpc.code.as_i64(),
            rpc.error_data().and_then(|data| data.details),
        ),
        _ => failure,
    }
}
