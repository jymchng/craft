//! Tracing initialisation with redaction applied to every emitted record.
//!
//! Redaction happens at the output boundary ([`RedactingMakeWriter`]): each
//! formatted event is buffered, scrubbed by the [`Redactor`], and only then
//! written to stderr or the log file. This covers the message and every field
//! regardless of which crate emitted it. ANSI colouring is therefore always off
//! (escape sequences between a key and its value would defeat key-based rules).
//!
//! The log filter comes from `CRAFT_LOG`, then `RUST_LOG`, then
//! `observability.log_level`.

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;

use craft_config::{LogFormat, ObservabilityConfig};
use tracing::Subscriber;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, Registry};

use crate::redaction::{RedactionError, Redactor};

/// Errors initialising tracing.
#[derive(Debug, thiserror::Error)]
pub enum TracingInitError {
    /// Redaction configuration is invalid.
    #[error(transparent)]
    Redaction(#[from] RedactionError),
    /// The log filter directives are invalid.
    #[error("invalid log filter `{spec}`: {message}")]
    Filter {
        /// The directives.
        spec: String,
        /// Parser message.
        message: String,
    },
    /// A global subscriber is already installed.
    #[error("a global tracing subscriber is already installed")]
    AlreadyInitialized,
    /// File logging was requested but could not be set up.
    #[error("cannot set up log file output: {0}")]
    FileOutput(String),
    /// File logging was requested but the `file-appender` feature is disabled.
    #[error(
        "file logging requested but craft-observability was built without the `file-appender` feature"
    )]
    FileOutputUnavailable,
    /// File logging needs a directory and none was configured or supplied.
    #[error(
        "file logging requested but no log directory is configured (set observability.log_dir)"
    )]
    MissingLogDir,
}

/// Keeps background log writers alive; dropping it flushes buffered file output.
#[derive(Debug)]
pub struct TracingGuard {
    #[cfg(feature = "file-appender")]
    _file: Option<tracing_appender::non_blocking::WorkerGuard>,
    redactor: Arc<Redactor>,
}

impl TracingGuard {
    /// The redactor applied to log output. Register runtime secrets here.
    pub fn redactor(&self) -> &Arc<Redactor> {
        &self.redactor
    }
}

/// Additional inputs to [`init_tracing_with`].
#[derive(Debug, Clone, Default)]
pub struct InitOptions {
    /// Use this redactor instead of building one from the configuration.
    pub redactor: Option<Arc<Redactor>>,
    /// Log directory used when `observability.log_dir` is unset (typically
    /// `CraftPaths::log_dir()`).
    pub default_log_dir: Option<PathBuf>,
    /// Filter directives overriding both the environment and the config.
    pub filter_override: Option<String>,
    /// Suppress stderr output (file only). Useful for a daemonised process.
    pub disable_stderr: bool,
}

/// Installs the global subscriber according to `config`.
///
/// Output goes to stderr, and also to a rotating file when
/// `observability.log_to_file` is set and a log directory is known.
pub fn init_tracing(config: &ObservabilityConfig) -> Result<TracingGuard, TracingInitError> {
    init_tracing_with(config, InitOptions::default())
}

/// Like [`init_tracing`] with explicit [`InitOptions`].
pub fn init_tracing_with(
    config: &ObservabilityConfig,
    options: InitOptions,
) -> Result<TracingGuard, TracingInitError> {
    let redactor = match options.redactor {
        Some(r) => r,
        None => Arc::new(Redactor::from_config(&config.redaction)?),
    };
    let filter_spec = options.filter_override.or_else(env_filter_spec);

    let mut layers: Vec<Box<dyn Layer<Registry> + Send + Sync>> = Vec::new();
    if !options.disable_stderr {
        layers.push(fmt_layer(
            config.log_format,
            RedactingMakeWriter::new(io::stderr, Arc::clone(&redactor)),
        ));
    }

    #[cfg(feature = "file-appender")]
    let file_guard = if config.log_to_file {
        let dir = config
            .log_dir
            .clone()
            .or(options.default_log_dir)
            .ok_or(TracingInitError::MissingLogDir)?;
        let (writer, guard) = file_writer(config, &dir)?;
        layers.push(fmt_layer(
            config.log_format,
            RedactingMakeWriter::new(writer, Arc::clone(&redactor)),
        ));
        Some(guard)
    } else {
        None
    };
    #[cfg(not(feature = "file-appender"))]
    if config.log_to_file {
        return Err(TracingInitError::FileOutputUnavailable);
    }

    let filter = build_filter(&config.log_level, filter_spec.as_deref())?;
    Registry::default()
        .with(layers)
        .with(filter)
        .try_init()
        .map_err(|_| TracingInitError::AlreadyInitialized)?;

    Ok(TracingGuard {
        #[cfg(feature = "file-appender")]
        _file: file_guard,
        redactor,
    })
}

/// Builds (without installing) a subscriber writing through `writer`, for
/// embedding and tests. Redaction is applied to everything written.
pub fn build_subscriber<W>(
    config: &ObservabilityConfig,
    redactor: Arc<Redactor>,
    writer: W,
    filter_override: Option<&str>,
) -> Result<impl Subscriber + Send + Sync + 'static, TracingInitError>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let layers: Vec<Box<dyn Layer<Registry> + Send + Sync>> = vec![fmt_layer(
        config.log_format,
        RedactingMakeWriter::new(writer, redactor),
    )];
    let filter = build_filter(&config.log_level, filter_override)?;
    Ok(Registry::default().with(layers).with(filter))
}

fn env_filter_spec() -> Option<String> {
    ["CRAFT_LOG", "RUST_LOG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
}

fn build_filter(
    config_level: &str,
    override_spec: Option<&str>,
) -> Result<EnvFilter, TracingInitError> {
    let spec = override_spec.unwrap_or(config_level);
    EnvFilter::try_new(spec).map_err(|e| TracingInitError::Filter {
        spec: spec.to_owned(),
        message: e.to_string(),
    })
}

fn fmt_layer<W>(format: LogFormat, writer: W) -> Box<dyn Layer<Registry> + Send + Sync>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let base = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .with_target(true);
    match format {
        LogFormat::Json => base.json().boxed(),
        LogFormat::Pretty => base.pretty().boxed(),
        LogFormat::Compact => base.compact().boxed(),
    }
}

#[cfg(feature = "file-appender")]
fn file_writer(
    config: &ObservabilityConfig,
    dir: &std::path::Path,
) -> Result<
    (
        tracing_appender::non_blocking::NonBlocking,
        tracing_appender::non_blocking::WorkerGuard,
    ),
    TracingInitError,
> {
    use craft_config::LogRotation;
    use tracing_appender::rolling::{RollingFileAppender, Rotation};

    let rotation = match config.log_rotation {
        LogRotation::Daily => Rotation::DAILY,
        LogRotation::Hourly => Rotation::HOURLY,
        LogRotation::Never => Rotation::NEVER,
    };
    let appender = RollingFileAppender::builder()
        .rotation(rotation)
        .filename_prefix("craft")
        .filename_suffix("log")
        .build(dir)
        .map_err(|e| TracingInitError::FileOutput(e.to_string()))?;
    // Lossy: if the writer thread falls behind, drop log lines instead of
    // blocking the runtime on disk I/O.
    Ok(
        tracing_appender::non_blocking::NonBlockingBuilder::default()
            .lossy(true)
            .finish(appender),
    )
}

/// A [`MakeWriter`] that scrubs secrets from everything written through it.
#[derive(Debug, Clone)]
pub struct RedactingMakeWriter<M> {
    inner: M,
    redactor: Arc<Redactor>,
}

impl<M> RedactingMakeWriter<M> {
    /// Wraps `inner`.
    pub fn new(inner: M, redactor: Arc<Redactor>) -> Self {
        Self { inner, redactor }
    }
}

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for RedactingMakeWriter<M> {
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::new(self.inner.make_writer(), Arc::clone(&self.redactor))
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
        RedactingWriter::new(self.inner.make_writer_for(meta), Arc::clone(&self.redactor))
    }
}

/// Buffers writes and emits the redacted text on `flush` or drop. One writer is
/// created per event, so a record is always redacted as a unit.
#[derive(Debug)]
pub struct RedactingWriter<W: Write> {
    inner: W,
    redactor: Arc<Redactor>,
    buf: Vec<u8>,
}

impl<W: Write> RedactingWriter<W> {
    /// Wraps `inner`.
    pub fn new(inner: W, redactor: Arc<Redactor>) -> Self {
        Self {
            inner,
            redactor,
            buf: Vec::with_capacity(256),
        }
    }

    fn emit(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&self.buf);
        let redacted = self.redactor.redact_str(&text);
        let result = self.inner.write_all(redacted.as_bytes());
        drop(redacted);
        drop(text);
        self.buf.clear();
        result
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.emit()?;
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        // Errors cannot be reported from drop; losing a log line is preferable
        // to panicking inside the logging path.
        let _ = self.emit();
    }
}
