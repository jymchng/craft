//! Domain to wire mapping.
//!
//! The protocol crate is standalone: it knows nothing about the domain model.
//! This module (one file per namespace) is the only place where domain
//! entities become protocol DTOs and protocol parameters become application
//! requests. No domain struct is ever serialized onto the wire directly.
//!
//! Conventions shared by every mapping file:
//!
//! * identifiers convert through their string form ([`dom`] / [`wire`]); a
//!   protocol id with a wrong prefix is a `-32602 invalid_params`, a stored
//!   id that cannot be represented on the wire is an internal error;
//! * enums whose variant names agree on both sides convert through their
//!   serde names ([`enum_to_wire`] / [`enum_to_domain`]); unknown wire values
//!   degrade to the DTO's `unknown` variant on output and are validation
//!   errors on input;
//! * lists convert page by page ([`page_request`] / [`page_info`]).

pub mod agent;
pub mod checkpoint;
pub mod common;
pub mod controls;
pub mod debug;
pub mod diagnostics;
pub mod event_api;
pub mod event_payload;
pub mod execution;
pub mod invocation;
pub mod item;
pub mod memory;
pub mod permission;
pub mod process;
pub mod project;
pub mod runtime;
pub mod session;
pub mod stream;
pub mod transcript;
pub mod turn;
pub mod workspace;

pub use common::{
    HandlerError, HandlerResult, dom, enum_to_domain, enum_to_wire, page_info, page_request,
    reshape, wire,
};
