//! Deterministic provider test doubles (PRD 03).
//!
//! Three distinct layers; do not collapse them:
//!
//! * [`transport`] — `MockedTransport`: implements `craft_provider::HttpTransport`.
//!   Tests provider **adapters** at the transport boundary, no listener.
//! * [`provider`] — `MockedProvider`: implements `craft_provider::Provider`.
//!   Tests the agent runtime and higher layers, skipping HTTP entirely.
//! * [`server`] — `MockedProviderServer`: a real loopback HTTP server emulating
//!   provider APIs, exercising the production `ReqwestTransport`.
//!
//! [`common`] holds the shared building blocks (request matching, recorded
//! requests, response specs, redacted diagnostics). [`fixtures`] holds reusable
//! provider fixtures.
#![warn(missing_docs)]

pub mod common;
pub mod fixtures;
pub mod provider;
pub mod recording;
pub mod server;
pub mod transport;
