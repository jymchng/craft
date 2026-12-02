//! End-to-end harness for the real `craft` and `craft-daemon` executables.
//!
//! The CLI and the TUI have their own tests against fake servers, and the
//! daemon has its own tests through the SDK. This crate closes the gap: it
//! starts the **real daemon with the real CLI** (`craft daemon start`), runs
//! real `craft` commands and the real TUI (`craft` without arguments, in a
//! pseudo-terminal), kills real client processes and checks what the daemon
//! did. The only fake is the LLM: a scripted provider server
//! ([`provider::ScriptedProvider`]) the daemon reaches through its normal
//! provider configuration.
//!
//! | Module | Role |
//! |---|---|
//! | [`bins`] | builds and locates the executables |
//! | [`home`] | an isolated installation (directories, config, daemon) and `craft` commands |
//! | [`provider`] | the scripted LLM on its own thread |
//! | [`pty`] | a pseudo-terminal with a `vt100` emulator (unix) |
//!
//! The tests are in `tests/`; `docs/development/testing.md` explains how to
//! run them.

pub mod bins;
pub mod home;
pub mod provider;
#[cfg(unix)]
pub mod pty;

pub use home::{CraftHome, Run};
