//! `session.*` handlers.
//!
//! `session.subscribe` / `session.unsubscribe` are served by the subscription
//! bridge ([`crate::connection::subscriptions`]); everything else maps onto
//! `SessionService` and `AttachmentService`.

use craft_protocol::methods::{Request, Response};

use super::Call;
use crate::connection::subscriptions;
use crate::error_map::not_implemented;
use crate::mapping::HandlerResult;

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    match request {
        Request::SessionSubscribe(p) => subscriptions::subscribe(call, p).await,
        Request::SessionUnsubscribe(p) => Ok(subscriptions::unsubscribe(call, &p)),
        other => Err(not_implemented(other.method().as_str(), "handler pending").into()),
    }
}
