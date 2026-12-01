//! Request-level idempotency for `keyed` methods.
//!
//! The first request with a given `(principal, method, key)` executes; a
//! duplicate returns the recorded result with `meta.idempotent_replay = true`;
//! the same key with different params fails with `-32006`. The claim is atomic
//! in the [`IdempotencyStore`](craft_application::ports::IdempotencyStore), so
//! of N concurrent duplicates exactly one executes while the others wait for
//! its outcome. A request that fails releases its key (the client may retry);
//! only successful outcomes are recorded.

use std::time::{Duration, Instant};

use craft_application::ports::{IdempotencyScope, IdempotencyState};
use craft_domain::idempotency::IdempotencyKey;
use craft_protocol::jsonrpc::RpcError;
use craft_protocol::methods::Method;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::auth::AuthContext;
use crate::error_map::{ErrorContext, service_error_to_rpc, unavailable_error, validation_error};
use crate::state::ServerShared;

const MAX_WAIT: Duration = Duration::from_secs(10);

/// A claimed key: complete or abandon it.
#[derive(Debug)]
pub(crate) struct Claim {
    scope: IdempotencyScope,
    key: IdempotencyKey,
}

pub(crate) enum IdemOutcome {
    /// Execute the handler; `Claim` is the key to complete afterwards.
    Proceed(Claim),
    /// The recorded result of the first execution.
    Replay(Value),
}

impl Claim {
    pub(crate) async fn complete(&self, shared: &ServerShared, result: &Value) {
        if let Err(e) = shared
            .services
            .ctx
            .ports
            .idempotency
            .complete(&self.scope, &self.key, result.clone(), shared.now())
            .await
        {
            tracing::warn!(component = "server", error = %e, "recording idempotent result failed");
        }
    }

    pub(crate) async fn abandon(&self, shared: &ServerShared) {
        if let Err(e) = shared
            .services
            .ctx
            .ports
            .idempotency
            .abandon(&self.scope, &self.key)
            .await
        {
            tracing::warn!(component = "server", error = %e, "releasing idempotency key failed");
        }
    }
}

/// Canonical JSON text: object keys sorted, so equal params fingerprint equally
/// regardless of member order.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                if let Some(v) = map.get(k) {
                    canonical(v, out);
                }
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

pub(crate) fn fingerprint(params: &Value) -> String {
    let mut text = String::new();
    canonical(params, &mut text);
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) async fn begin(
    shared: &ServerShared,
    auth: &AuthContext,
    method: Method,
    key: &str,
    params: &Value,
) -> Result<IdemOutcome, RpcError> {
    let key =
        IdempotencyKey::new(key).map_err(|e| validation_error("idempotency_key", &e.message))?;
    let scope = IdempotencyScope::new(auth.user_id.to_string(), format!("rpc:{method}"));
    let fingerprint = fingerprint(params);
    let started = Instant::now();
    let ctx = &shared.services.ctx;
    let mut spins = 0u32;
    loop {
        let state = ctx
            .ports
            .idempotency
            .begin(
                &scope,
                &key,
                &fingerprint,
                shared.now(),
                ctx.limits.idempotency_ttl,
            )
            .await
            .map_err(|e| service_error_to_rpc(&e.into(), ErrorContext::default()))?;
        match state {
            IdempotencyState::Started => return Ok(IdemOutcome::Proceed(Claim { scope, key })),
            IdempotencyState::Replay(value) => return Ok(IdemOutcome::Replay(value)),
            IdempotencyState::FingerprintMismatch => {
                return Err(service_error_to_rpc(
                    &craft_application::services::ServiceError::idempotency_conflict(key.as_str()),
                    ErrorContext::default(),
                ));
            }
            IdempotencyState::InFlight => {
                if started.elapsed() > MAX_WAIT {
                    return Err(unavailable_error("idempotent_request_in_flight", 250));
                }
                spins += 1;
                if spins < 32 {
                    tokio::task::yield_now().await;
                } else {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn fingerprint_ignores_member_order() {
        let a = json!({"a": 1, "b": {"x": [1, 2], "y": null}});
        let b = json!({"b": {"y": null, "x": [1, 2]}, "a": 1});
        assert_eq!(fingerprint(&a), fingerprint(&b));
        assert_ne!(fingerprint(&a), fingerprint(&json!({"a": 2})));
        assert_ne!(
            fingerprint(&json!({"a": [1, 2]})),
            fingerprint(&json!({"a": [2, 1]}))
        );
    }
}
