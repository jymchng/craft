//! `craft diagnostics [area]`, `craft diagnostics session` and
//! `craft diagnostics export`: the daemon's own diagnostics, over the protocol.

use std::io::Write;
use std::path::Path;

use base64::Engine;
use craft_client::Client;
use craft_protocol::dto::ContentEncoding;
use craft_protocol::ids::ArtifactId;
use craft_protocol::methods::DiagnosticsExportParams;
use serde_json::{Value, json};

use super::params;
use crate::cli::{DiagnosticsArgs, DiagnosticsCommand, DiagnosticsExportArgs};
use crate::connect;
use crate::context::Ctx;
use crate::error::{CliError, ExitCode};
use crate::output::Output;
use crate::output::schema::ExportOutput;
use crate::output::table::{Col, col, details, lookup, short_col, table_of, text_of};

const FINDING_COLS: [Col; 5] = [
    col("SEVERITY", "severity"),
    col("AREA", "area"),
    col("CODE", "code"),
    col("RESOURCE", "resource_id"),
    short_col("SUMMARY", "summary", 80),
];

/// Bytes requested per `artifact.read` call when downloading a bundle.
const DOWNLOAD_CHUNK: u64 = 256 * 1024;

/// Renders a `DiagnosticReport` (shared with `craft doctor`).
#[must_use]
pub fn report_text(value: &Value, out: &Output) -> String {
    let report = &value["report"];
    let mut text = format!(
        "health: {}  (areas: {})\n",
        text_of(&report["health"]),
        text_of(&report["areas"])
    );
    let table = table_of(&report["findings"], &FINDING_COLS, out.now());
    if table.is_empty() {
        text.push_str("no findings\n");
        return text;
    }
    text.push_str(&table.render(out.color()));
    for finding in report["findings"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        if let Some(fix) = lookup(finding, "remediation").map(text_of) {
            text.push_str(&format!("  {}: {fix}\n", text_of(&finding["code"])));
        }
    }
    text
}

/// Runs a `craft diagnostics` command.
pub async fn run(ctx: &mut Ctx, args: DiagnosticsArgs) -> Result<(), CliError> {
    let area = match args.command {
        None => None,
        Some(DiagnosticsCommand::Sessions) => Some("sessions"),
        Some(DiagnosticsCommand::Workers) => Some("workers"),
        Some(DiagnosticsCommand::Database) => Some("database"),
        Some(DiagnosticsCommand::Events) => Some("events"),
        Some(DiagnosticsCommand::Processes) => Some("processes"),
        Some(DiagnosticsCommand::Providers) => Some("providers"),
        Some(DiagnosticsCommand::Mcp) => Some("mcp"),
        Some(DiagnosticsCommand::Session { session_id }) => {
            let request = params(json!({"session_id": session_id}))?;
            let client = connect::connect(ctx).await?;
            let result = client.diagnostics().session(request).await;
            client.close().await;
            return ctx.out.emit(
                "diagnostics.session",
                &unsupported_hint(result)?,
                report_text,
            );
        }
        Some(DiagnosticsCommand::Export(export_args)) => return export(ctx, &export_args).await,
    };
    let areas: Vec<&str> = area.into_iter().collect();
    let request = params(json!({"areas": areas}))?;
    let client = connect::connect(ctx).await?;
    let result = client.diagnostics().run(request).await;
    client.close().await;
    let report = unsupported_hint(result)?;
    let failing = report.report.health == craft_protocol::dto::Health::Failing;
    ctx.out.emit("diagnostics.run", &report, report_text)?;
    if failing {
        Err(CliError::generic("the daemon reports failing health")
            .with_hint("see the findings above"))
    } else {
        Ok(())
    }
}

fn unsupported_hint<T>(result: Result<T, craft_client::ClientError>) -> Result<T, CliError> {
    result.map_err(|e| {
        let mut error = CliError::from(e);
        if error.code == ExitCode::Unsupported {
            error.message = format!(
                "this daemon does not support diagnostics: {}",
                error.message
            );
            error.hint =
                Some("local checks are still available with: craft doctor --local".to_owned());
        }
        error
    })
}

fn export_params(args: &DiagnosticsExportArgs) -> Result<DiagnosticsExportParams, CliError> {
    let request: DiagnosticsExportParams = params(json!({
        "session_id": args.session_id,
        "execution_id": args.execution,
        "format": args.format.map(|f| f.wire()),
        "include_raw": args.include_raw,
        "capture_level": args.include_raw.then_some("diagnostic"),
        "reason": args.reason,
    }))?;
    request.validate().map_err(|e| CliError::usage(e.message))?;
    Ok(request)
}

fn create_bundle_file(path: &Path) -> Result<std::fs::File, CliError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A bundle describes a session in detail; keep it private.
        options.mode(0o600);
    }
    options.open(path).map_err(|e| {
        let error = CliError::io("create", path, &e);
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            error.with_hint("choose another --out path; existing files are never overwritten")
        } else {
            error
        }
    })
}

async fn download(client: &Client, artifact_id: &ArtifactId, path: &Path) -> Result<u64, CliError> {
    let mut file = create_bundle_file(path)?;
    let mut offset = 0u64;
    loop {
        let request = params(json!({
            "artifact_id": artifact_id, "offset": offset, "length": DOWNLOAD_CHUNK,
        }))?;
        let page = client.artifacts().read(request).await?;
        let bytes = match page.content.encoding {
            ContentEncoding::Base64 => base64::engine::general_purpose::STANDARD
                .decode(page.content.data.as_bytes())
                .map_err(|e| CliError::generic(format!("the daemon sent invalid base64: {e}")))?,
            _ => page.content.data.into_bytes(),
        };
        file.write_all(&bytes)
            .map_err(|e| CliError::io("write", path, &e))?;
        offset += bytes.len() as u64;
        if !page.content.has_more || bytes.is_empty() {
            break;
        }
    }
    file.sync_all()
        .map_err(|e| CliError::io("write", path, &e))?;
    Ok(offset)
}

/// `craft diagnostics export`: sanitized by default. Raw payloads need
/// `--include-raw --reason`, and the daemon decides whether the principal may
/// have them.
async fn export(ctx: &mut Ctx, args: &DiagnosticsExportArgs) -> Result<(), CliError> {
    let request = export_params(args)?;
    if let Some(path) = &args.out
        && path.exists()
    {
        return Err(
            CliError::usage(format!("{} already exists", path.display()))
                .with_hint("choose another --out path; existing files are never overwritten"),
        );
    }
    let client = connect::connect(ctx).await?;
    let result = async {
        let exported = unsupported_hint(client.diagnostics().export(request).await)?;
        let (written_to, bytes) = match &args.out {
            Some(path) => {
                let bytes = download(&client, &exported.bundle.artifact.artifact_id, path).await?;
                (Some(path.display().to_string()), Some(bytes))
            }
            None => (None, None),
        };
        Ok::<_, CliError>(ExportOutput {
            bundle: serde_json::to_value(&exported.bundle)
                .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))?,
            written_to,
            bytes,
        })
    }
    .await;
    client.close().await;
    let output = result?;
    ctx.out.emit("diagnostics.export", &output, |value, out| {
        const BUNDLE: [Col; 9] = [
            col("artifact", "bundle.artifact.artifact_id"),
            col("session", "bundle.session_id"),
            col("format", "bundle.format"),
            col("sections", "bundle.sections"),
            col("capture level", "bundle.capture_level"),
            col("sanitized", "bundle.sanitized"),
            col("includes raw", "bundle.includes_raw"),
            col("written to", "written_to"),
            col("bytes", "bytes"),
        ];
        let mut text = details(value, &BUNDLE, out.now(), out.color());
        if value["written_to"].is_null() {
            text.push_str("hint: add --out <file> to download the bundle\n");
        }
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> DiagnosticsExportArgs {
        DiagnosticsExportArgs {
            session_id: "ses_1".into(),
            out: None,
            include_raw: false,
            reason: None,
            execution: None,
            format: None,
        }
    }

    #[test]
    fn export_is_sanitized_by_default() {
        let request = export_params(&args()).unwrap();
        assert!(!request.include_raw);
        assert!(request.capture_level.is_none());
        assert!(!request.requires_raw_grant());
    }

    #[test]
    fn raw_export_needs_a_reason() {
        let mut raw = args();
        raw.include_raw = true;
        assert_eq!(export_params(&raw).unwrap_err().code, ExitCode::Usage);
        raw.reason = Some("incident 42".into());
        let request = export_params(&raw).unwrap();
        assert!(request.include_raw && request.requires_raw_grant());
    }

    #[test]
    fn report_lists_findings_with_remediation() {
        let (out, _, _) = Output::buffered(false, false);
        let value = json!({"report": {"health": "degraded", "areas": ["workers"], "findings": [
            {"severity": "warning", "area": "workers", "code": "stale_worker",
             "summary": "worker wrk_1 missed 3 heartbeats", "remediation": "restart the worker"}
        ]}});
        let text = report_text(&value, &out);
        assert!(text.starts_with("health: degraded  (areas: workers)\n"));
        assert!(text.contains("stale_worker"));
        assert!(text.contains("  stale_worker: restart the worker\n"));
    }
}
