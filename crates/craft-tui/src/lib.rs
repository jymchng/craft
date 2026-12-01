//! Terminal UI client (PRD 01 §17). A pure presentation layer over the public
//! protocol via `craft-client`.
//!
//! Entry point: [`run`]. The CLI (`craft` with no arguments) calls it with an
//! already-connected client.
#![warn(missing_docs)]

use craft_client::Client;

/// Options for [`run`].
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct TuiOptions {
    /// Session to open immediately (otherwise the dashboard is shown).
    pub open_session: Option<String>,
}

/// TUI failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TuiError {
    /// Terminal I/O failed.
    #[error("terminal error: {0}")]
    Terminal(String),
    /// Protocol/client failure.
    #[error("client error: {0}")]
    Client(#[from] craft_client::ClientError),
}

/// Run the TUI until the user quits. Restores the terminal on every exit path.
/// Exiting (or crashing) never affects daemon-side sessions.
///
/// # Errors
/// Returns [`TuiError`] on terminal or unrecoverable client failure.
pub async fn run(_client: Client, _options: TuiOptions) -> Result<(), TuiError> {
    Err(TuiError::Terminal("TUI not implemented yet".into()))
}
