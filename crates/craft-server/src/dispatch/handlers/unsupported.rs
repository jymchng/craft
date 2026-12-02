//! `unsupported` handlers.

use craft_protocol::methods::{Request, Response};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::HandlerResult;

pub(crate) async fn handle(_call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    Err(not_implemented(request.method().as_str(), "handler pending").into())
}
