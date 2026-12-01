//! Shared test support for the supervisor and worker integration tests:
//! scripted runners, fault injection and a deterministic world.
#![allow(dead_code, unused_imports, clippy::unwrap_used, clippy::expect_used)]

pub mod faults;
pub mod helpers;
pub mod runner;
pub mod remote;
pub mod world;

pub use faults::{Fault, FaultyGateway, FaultyUow, Method};
pub use runner::{Gate, RunCtx, ScriptedRunner};
pub use world::{Stack, StackOptions, World};
