//! The per-connection supervisor.
//!
//! One supervisor runs for every persistent connection (WebSocket, unix
//! socket, named pipe). It owns, through the [`ConnectionCtx`]:
//!
//! * a **writer task** draining the bounded outbound queue to the transport;
//! * one task per in-flight request and per subscription (a `JoinSet`);
//! * the keepalive: after `ping_interval` of silence the server sends
//!   `client.ping`; after `idle_timeout` it closes the connection.
//!
//! Inbound frames are checked before they reach the dispatcher: size (by the
//! transport reader), JSON nesting depth, text vs binary, JSON-RPC shape,
//! batch arrays. Violations get a structured error and, for the ones that
//! make the stream untrustworthy (oversize, binary), the connection is closed.
//!
//! Teardown is always the same and bounded: close the transport, cancel and
//! await every owned task, remove the connection from the tables. Closing a
//! connection never touches sessions, runtimes or attachments.

use std::sync::Arc;
use std::time::Duration;

use craft_protocol::events::{CancelRequestParams, METHOD_CANCEL_REQUEST};
use craft_protocol::jsonrpc::{Message, Notification, Request, RequestId, Response, RpcError};
use craft_protocol::methods::Method;

use super::ctx::ConnectionCtx;
use super::io::{FrameReader, FrameWriter, ReadEvent};
use super::outbound::{CloseReason, OutboundRx};
use crate::dispatch::Dispatcher;
use crate::state::ServerShared;

/// Bound on how long teardown waits for owned tasks to stop cooperatively.
const TASK_GRACE: Duration = Duration::from_secs(2);
/// Bound on flushing queued frames when a connection closes.
const FLUSH_BUDGET: Duration = Duration::from_millis(500);

/// Whether `text` nests arrays/objects deeper than `max`.
#[must_use]
pub fn json_depth_exceeds(text: &str, max: usize) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for b in text.bytes() {
        if in_string {
            match (escaped, b) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > max {
                    return true;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// Runs the connection until it ends. Returns after teardown.
pub async fn serve_connection<R, W>(
    shared: Arc<ServerShared>,
    dispatcher: Dispatcher,
    ctx: ConnectionCtx,
    outbound_rx: OutboundRx,
    mut reader: R,
    writer: W,
) where
    R: FrameReader,
    W: FrameWriter + 'static,
{
    let transport = format!("{:?}", ctx.transport()).to_lowercase();
    shared.metrics.connection_opened(&transport);
    let writer_task = tokio::spawn(write_loop(
        ctx.clone(),
        outbound_rx,
        writer,
        shared.config.limits.write_timeout,
    ));
    ctx.touch();
    read_loop(&shared, &dispatcher, &ctx, &mut reader).await;

    // ---- teardown ---------------------------------------------------------
    if ctx.close_reason().is_none() {
        ctx.close(CloseReason::PeerGone);
    }
    shared.registry.remove(ctx.id());
    shared.connections.untrack(ctx.id());
    ctx.shutdown_tasks(TASK_GRACE).await;
    // The writer notices the cancellation, flushes and closes the transport.
    if tokio::time::timeout(FLUSH_BUDGET * 4, writer_task)
        .await
        .is_err()
    {
        tracing::warn!(
            component = "server",
            connection_id = ctx.id(),
            "writer did not stop in time"
        );
    }
    shared.metrics.connection_closed(&transport);
}

async fn write_loop<W: FrameWriter>(
    ctx: ConnectionCtx,
    mut rx: OutboundRx,
    mut writer: W,
    write_timeout: Duration,
) {
    let cancel = ctx.token().clone();
    loop {
        tokio::select! {
            frame = rx.recv() => {
                let Some(frame) = frame else { break };
                match tokio::time::timeout(write_timeout, writer.write(frame.text)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => { ctx.close(CloseReason::PeerGone); break; }
                    Err(_) => { ctx.close(CloseReason::SlowConsumer); break; }
                }
            }
            () = cancel.cancelled() => break,
        }
    }
    // Best-effort flush of what is already queued (final errors, shutdown
    // notices), bounded in time and never for slow consumers.
    let reason = ctx.close_reason().unwrap_or(CloseReason::PeerGone);
    if !matches!(reason, CloseReason::SlowConsumer | CloseReason::PeerGone) {
        let flush = async {
            while let Some(frame) = rx.try_recv() {
                if writer.write(frame.text).await.is_err() {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(FLUSH_BUDGET, flush).await;
    }
    writer.close(&reason).await;
}

async fn read_loop<R: FrameReader>(
    shared: &Arc<ServerShared>,
    dispatcher: &Dispatcher,
    ctx: &ConnectionCtx,
    reader: &mut R,
) {
    let limits = shared.config.limits.clone();
    let cancel = ctx.token().clone();
    let mut tick = tokio::time::interval(limits.ping_interval.max(Duration::from_millis(10)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        ctx.reap_tasks();
        let event = tokio::select! {
            () = cancel.cancelled() => return,
            _ = tick.tick() => {
                keepalive(ctx, &limits);
                continue;
            }
            ev = reader.next() => ev,
        };
        ctx.touch();
        match event {
            ReadEvent::Activity => {}
            ReadEvent::Closed | ReadEvent::Failed(_) => return,
            ReadEvent::InvalidUtf8 => {
                shared.metrics.rejected_frame("invalid_utf8");
                let e = RpcError::parse_error("frame is not valid UTF-8");
                let _ = ctx.send_response(&Response::failure_without_id(e));
            }
            ReadEvent::Binary => {
                shared.metrics.rejected_frame("binary");
                reject_and_close(
                    ctx,
                    RpcError::invalid_request(
                        "binary frames are not supported; send UTF-8 JSON text",
                    ),
                    CloseReason::PolicyViolation("binary frames are not supported".to_owned()),
                );
                return;
            }
            ReadEvent::TooLarge => {
                shared.metrics.rejected_frame("too_large");
                reject_and_close(
                    ctx,
                    RpcError::invalid_request(format!(
                        "frame exceeds the {} byte limit",
                        limits.max_frame_bytes
                    )),
                    CloseReason::PolicyViolation("frame too large".to_owned()),
                );
                return;
            }
            ReadEvent::Text(text) => {
                if json_depth_exceeds(&text, limits.max_json_depth) {
                    shared.metrics.rejected_frame("too_deep");
                    let e = RpcError::invalid_request(format!(
                        "JSON nesting deeper than {} levels",
                        limits.max_json_depth
                    ));
                    let _ = ctx.send_response(&Response::failure_without_id(e));
                    continue;
                }
                handle_text(shared, dispatcher, ctx, &text);
            }
        }
    }
}

fn reject_and_close(ctx: &ConnectionCtx, error: RpcError, reason: CloseReason) {
    let _ = ctx.send_response(&Response::failure_without_id(error));
    ctx.close(reason);
}

fn keepalive(ctx: &ConnectionCtx, limits: &crate::config::Limits) {
    let idle = ctx.idle_for();
    if idle >= limits.idle_timeout {
        ctx.close(CloseReason::IdleTimeout);
        return;
    }
    if idle >= limits.ping_interval
        && let Some((id, _rx)) = ctx.server_calls().begin()
    {
        // The response (if any) resolves a dropped receiver: harmless. A
        // client that stays silent is closed by the idle timeout.
        let ping = craft_protocol::events::ServerRequest::Ping.into_request(id.clone());
        if let Ok(text) = serde_json::to_string(&ping) {
            let _ = ctx.send_raw(text);
        }
        ctx.server_calls().forget(&id);
    }
}

fn handle_text(
    shared: &Arc<ServerShared>,
    dispatcher: &Dispatcher,
    ctx: &ConnectionCtx,
    text: &str,
) {
    let message = match Message::parse(text) {
        Ok(m) => m,
        Err(failure) => {
            shared.metrics.rejected_frame("malformed");
            let _ = ctx.send_response(&failure.into_response());
            return;
        }
    };
    match message {
        Message::Request(request) => spawn_request(dispatcher, ctx, request, true),
        Message::Notification(n) => handle_notification(dispatcher, ctx, n),
        Message::Response(r) => {
            ctx.server_calls().resolve(r);
        }
    }
}

fn spawn_request(dispatcher: &Dispatcher, ctx: &ConnectionCtx, request: Request, reply: bool) {
    let dispatcher = dispatcher.clone();
    let conn = ctx.clone();
    ctx.spawn(async move {
        let response = dispatcher.handle(&conn, request).await;
        let id = response.id.clone();
        if reply {
            let _ = conn.send_response(&response);
        }
        if let Some(id) = id {
            conn.open_gate(&id);
        }
    });
}

fn handle_notification(dispatcher: &Dispatcher, ctx: &ConnectionCtx, n: Notification) {
    if n.method == METHOD_CANCEL_REQUEST {
        if let Some(params) = n
            .params
            .and_then(|p| serde_json::from_value::<CancelRequestParams>(p).ok())
        {
            ctx.cancel_request(&params.id);
        }
        return;
    }
    // A notification naming a protocol method (for example `event.ack`) is
    // executed and its response dropped, as JSON-RPC prescribes.
    if Method::ALL.iter().any(|m| m.as_str() == n.method) {
        let request = Request {
            jsonrpc: craft_protocol::jsonrpc::JsonRpcVersion,
            id: RequestId::String(format!("notif-{}", uuid::Uuid::new_v4().simple())),
            method: n.method,
            params: n.params,
            meta: n.meta,
        };
        spawn_request(dispatcher, ctx, request, false);
    }
}

/// Helper used by the transports to spawn the supervisor on the server's task
/// tracker.
pub fn spawn_supervisor<R, W>(
    shared: &Arc<ServerShared>,
    dispatcher: Dispatcher,
    ctx: ConnectionCtx,
    outbound_rx: OutboundRx,
    reader: R,
    writer: W,
) where
    R: FrameReader + 'static,
    W: FrameWriter + 'static,
{
    let owned = Arc::clone(shared);
    shared.tasks.spawn(async move {
        serve_connection(owned, dispatcher, ctx, outbound_rx, reader, writer).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_counts_only_structure() {
        assert!(!json_depth_exceeds(r#"{"a":[1,2,{"b":"[[[[[["}]}"#, 4));
        assert!(json_depth_exceeds(&"[".repeat(65), 64));
        assert!(!json_depth_exceeds(
            &format!("{}{}", "[".repeat(64), "]".repeat(64)),
            64
        ));
        assert!(!json_depth_exceeds(r#"{"s":"\"[[[[[[[[[["}"#, 2));
    }
}
