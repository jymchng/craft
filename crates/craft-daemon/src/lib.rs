//! `craft-daemon`: the composition root of the craft daemon.
//!
//! Every other crate is a library with ports and adapters; this crate is the
//! one place where concrete implementations are named and wired together
//! (ADR 0007), and the one place that owns the *process*: the instance lock,
//! the pid file, signals and the ordered shutdown (PRD 01 §7.7, CLAUDE.md §8.2).
//!
//! It contains no session logic. A client talks to the daemon only through the
//! public protocol served by `craft-server`; the runtime never learns which
//! client started a turn.
//!
//! ```no_run
//! # async fn demo() -> Result<(), craft_daemon::DaemonError> {
//! use craft_config::{CraftConfig, CraftPaths};
//! use craft_daemon::{Daemon, Listen};
//!
//! let paths = CraftPaths::rooted("/tmp/craft-demo");
//! let daemon = Daemon::builder(CraftConfig::default(), paths)
//!     .listen(Listen::Disabled)
//!     .build()
//!     .await?;
//! let handle = daemon.start().await?;
//! println!("serving on {}", handle.socket_path().display());
//! let report = handle.shutdown(handle.default_deadline()).await;
//! assert!(report.clean);
//! # Ok(())
//! # }
//! ```
//!
//! See `docs/architecture/daemon.md`.

pub mod adapters;
pub mod agent_definitions;
pub mod background;
pub mod cli;
pub mod compose;
pub mod daemon;
pub mod error;
pub mod lifecycle;
pub mod worker_process;
pub mod workers;

pub use compose::RunnerDecorator;
pub use compose::server::Listen;
pub use daemon::{Daemon, DaemonBuilder, DaemonHandle, ShutdownReport};
pub use error::{DaemonError, ExitCode};
