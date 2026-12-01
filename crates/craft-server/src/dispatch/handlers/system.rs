//! `system.*`: health, identity, version, capabilities and shutdown.

use std::time::Duration;

use craft_protocol::dto::Health;
use craft_protocol::methods::{
    Request, Response, ShutdownMode, SystemHealthResult, SystemInfoResult, SystemShutdownResult,
    SystemVersionResult,
};
use craft_protocol::version::{PROTOCOL_VERSION, VersionRange};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::HandlerResult;

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let shared = call.shared;
    Ok(match request {
        Request::SystemHealth(_) => Response::SystemHealth(SystemHealthResult {
            status: if shared.lifecycle.is_draining() {
                Health::Degraded
            } else {
                Health::Ok
            },
            uptime_secs: shared.lifecycle.uptime().as_secs(),
        }),
        Request::SystemInfo(_) => Response::SystemInfo(SystemInfoResult {
            server_name: shared.info.name.clone(),
            server_version: shared.info.version.to_owned(),
            instance_id: shared.info.instance_id.clone(),
            started_at: shared.info.started_at,
            platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            protocol: VersionRange::current(),
        }),
        Request::SystemVersion(_) => Response::SystemVersion(SystemVersionResult {
            server_version: shared.info.version.to_owned(),
            protocol: VersionRange::current(),
            current_protocol_version: PROTOCOL_VERSION,
        }),
        Request::SystemCapabilities(_) => {
            Response::SystemCapabilities(shared.server_capabilities())
        }
        Request::SystemShutdown(p) => {
            let default = shared.config.shutdown_deadline;
            let grace = match p.mode {
                Some(ShutdownMode::Immediate) => Duration::ZERO,
                _ => p
                    .grace_period_ms
                    .map_or(default, Duration::from_millis)
                    .min(default),
            };
            shared.lifecycle.request_shutdown(grace);
            Response::SystemShutdown(SystemShutdownResult {
                accepted: true,
                grace_period_ms: u64::try_from(grace.as_millis()).unwrap_or(u64::MAX),
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a system method").into());
        }
    })
}
