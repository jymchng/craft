//! Shared conversion helpers and the handler error type.

use std::fmt::Display;
use std::str::FromStr;

use craft_application::ports::{Page, PageCursor, PageRequest as DomainPageRequest};
use craft_application::services::ServiceError;
use craft_protocol::jsonrpc::RpcError;
use craft_protocol::pagination::{PageInfo, PageRequest};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error_map::{internal_error, validation_error};

/// Failure of a request handler. Converted to a protocol error by the
/// dispatcher, which adds the correlation id.
#[derive(Debug)]
pub enum HandlerError {
    /// An application-layer failure (mapped through [`crate::error_map`]).
    Service(ServiceError),
    /// A ready-made protocol error.
    Rpc(RpcError),
}

impl From<ServiceError> for HandlerError {
    fn from(e: ServiceError) -> Self {
        Self::Service(e)
    }
}

impl From<RpcError> for HandlerError {
    fn from(e: RpcError) -> Self {
        Self::Rpc(e)
    }
}

impl From<craft_application::PortError> for HandlerError {
    fn from(e: craft_application::PortError) -> Self {
        Self::Service(e.into())
    }
}

impl From<craft_domain::errors::DomainError> for HandlerError {
    fn from(e: craft_domain::errors::DomainError) -> Self {
        Self::Service(e.into())
    }
}

impl From<craft_domain::errors::ValidationError> for HandlerError {
    fn from(e: craft_domain::errors::ValidationError) -> Self {
        Self::Service(e.into())
    }
}

/// Result of a handler or mapping function.
pub type HandlerResult<T> = Result<T, HandlerError>;

/// Parses a protocol identifier into its domain type. A malformed or
/// wrong-kind id is `-32602 invalid_params` naming `field`.
///
/// # Errors
///
/// [`HandlerError::Rpc`] with a validation error when the string is not a valid
/// identifier of the domain type.
pub fn dom<D: FromStr>(wire_id: impl AsRef<str>, field: &str) -> HandlerResult<D> {
    wire_id.as_ref().parse::<D>().map_err(|_| {
        let mut e = RpcError::invalid_params(format!("`{field}` is not a valid identifier"));
        e = e.with_details(serde_json::json!({ "field": field }));
        HandlerError::Rpc(e)
    })
}

/// Converts a domain identifier (or any displayable value) into a protocol
/// identifier type.
///
/// # Errors
///
/// An internal error when the stored value is not representable on the wire.
pub fn wire<W: TryFrom<String>>(domain: &impl Display) -> HandlerResult<W> {
    W::try_from(domain.to_string()).map_err(|_| {
        HandlerError::Rpc(internal_error(
            "identifier not representable on the wire",
            None,
        ))
    })
}

/// Converts an enum through its serde name. Unknown names map to the target's
/// `unknown` variant when it has one, else to an internal error.
///
/// # Errors
///
/// An internal error when neither side can represent the value.
pub fn enum_to_wire<D: Serialize, W: DeserializeOwned>(domain: &D) -> HandlerResult<W> {
    let value = serde_json::to_value(domain)
        .map_err(|e| HandlerError::Rpc(internal_error(&e.to_string(), None)))?;
    serde_json::from_value(value)
        .map_err(|e| HandlerError::Rpc(internal_error(&e.to_string(), None)))
}

/// Converts a wire enum into a domain enum through its serde name.
///
/// # Errors
///
/// A validation error naming `field` when the domain has no such variant
/// (including the wire `unknown` fallback).
pub fn enum_to_domain<W: Serialize, D: DeserializeOwned>(
    wire_value: &W,
    field: &str,
) -> HandlerResult<D> {
    let value = serde_json::to_value(wire_value)
        .map_err(|e| HandlerError::Rpc(internal_error(&e.to_string(), None)))?;
    serde_json::from_value(value)
        .map_err(|_| HandlerError::Rpc(validation_error(field, "unsupported value")))
}

/// Re-shapes `source` into `T` through JSON. Only for value types whose
/// serde shape is part of the documented wire contract on **both** sides
/// (JSON-valued payloads, metadata maps); entity mappings are written out
/// field by field.
///
/// # Errors
///
/// An internal error when the shapes are incompatible.
pub fn reshape<S: Serialize, T: DeserializeOwned>(source: &S) -> HandlerResult<T> {
    let value: Value = serde_json::to_value(source)
        .map_err(|e| HandlerError::Rpc(internal_error(&e.to_string(), None)))?;
    serde_json::from_value(value)
        .map_err(|e| HandlerError::Rpc(internal_error(&format!("reshape failed: {e}"), None)))
}

/// Protocol page request to the repository page request.
#[must_use]
pub fn page_request(req: &PageRequest) -> DomainPageRequest {
    DomainPageRequest {
        cursor: req.cursor.clone().map(PageCursor::new),
        limit: req.effective_limit(),
    }
}

/// Repository page cursor to the protocol page info.
#[must_use]
pub fn page_info<T>(page: &Page<T>) -> PageInfo {
    PageInfo {
        next_cursor: page.next_cursor.as_ref().map(ToString::to_string),
    }
}
