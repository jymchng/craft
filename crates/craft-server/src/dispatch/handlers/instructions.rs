//! `instructions.*` handlers: `instructions.resolve`.
//!
//! Thin translation only: authorization, activation lookup and resolution
//! live in `craft_application::services::InstructionService`; file access is
//! the daemon's adapter over the workspace's executor. Internal resolver
//! types are mapped to the wire DTOs here and never exposed directly.

use craft_application::ports::{ActivationKind, InstructionActivation, InstructionBundle};
use craft_application::services::InstructionsView;
use craft_domain::ids::SessionId;
use craft_instructions::{EntryKind, InstructionEntry, Scope, Trust};
use craft_protocol::methods::{
    InstructionActivationInfo, InstructionDiagnosticDto, InstructionEntryDto, InstructionEntryKind,
    InstructionScope, InstructionTrust, InstructionsResolveResult, Request, Response,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::{HandlerResult, dom, wire};

const fn scope(s: Scope) -> InstructionScope {
    match s {
        Scope::Managed => InstructionScope::Managed,
        Scope::User => InstructionScope::User,
        Scope::Project => InstructionScope::Project,
        Scope::Local => InstructionScope::Local,
    }
}

const fn kind(k: EntryKind) -> InstructionEntryKind {
    match k {
        EntryKind::File => InstructionEntryKind::File,
        EntryKind::Import => InstructionEntryKind::Import,
        EntryKind::Rule => InstructionEntryKind::Rule,
        EntryKind::Nested => InstructionEntryKind::Nested,
        EntryKind::PathRule => InstructionEntryKind::PathRule,
    }
}

const fn trust(t: Trust) -> InstructionTrust {
    match t {
        Trust::Operator => InstructionTrust::Operator,
        Trust::TrustedRepository => InstructionTrust::TrustedRepository,
        Trust::UntrustedRepository => InstructionTrust::UntrustedRepository,
    }
}

fn code_name<T: serde::Serialize>(code: &T) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The activation record behind an on-demand entry.
fn activation_for<'a>(
    e: &InstructionEntry,
    activations: &'a [InstructionActivation],
) -> Option<&'a InstructionActivation> {
    let wanted = match e.kind {
        EntryKind::Nested => ActivationKind::Nested,
        EntryKind::PathRule => ActivationKind::Rule,
        _ => return None,
    };
    activations.iter().find(|a| {
        a.kind == wanted && (e.relative.as_deref() == Some(a.path.as_str()) || e.path == a.path)
    })
}

fn entry(
    e: &InstructionEntry,
    activations: &[InstructionActivation],
    include_content: bool,
) -> InstructionEntryDto {
    InstructionEntryDto {
        path: e.path.clone(),
        relative_path: e.relative.clone(),
        scope: scope(e.scope),
        kind: kind(e.kind),
        importer: e.importer.clone(),
        depth: e.depth,
        globs: e.globs.clone(),
        trust: trust(e.trust),
        label: e.label(),
        bytes: e.content.len() as u64,
        file_bytes: e.file_bytes,
        sha256: e.sha256.clone(),
        truncated: e.truncated,
        activation: activation_for(e, activations).map(|a| InstructionActivationInfo {
            trigger: a.trigger.clone(),
            tool_name: a.tool_name.clone(),
            activated_at_item: a.activated_at_item,
            activated_at: a.activated_at.to_rfc3339(),
        }),
        content: include_content.then(|| e.content.clone()),
    }
}

/// Map a resolved view to the wire result.
pub(crate) fn result(
    view: &InstructionsView,
    include_content: bool,
) -> HandlerResult<InstructionsResolveResult> {
    let InstructionBundle {
        entries,
        diagnostics,
        total_bytes,
        budget_bytes,
    } = &view.bundle;
    Ok(InstructionsResolveResult {
        session_id: wire::<craft_protocol::ids::SessionId>(&view.session_id)?,
        enabled: view.enabled,
        entries: entries
            .iter()
            .map(|e| entry(e, &view.activations, include_content))
            .collect(),
        diagnostics: diagnostics
            .iter()
            .map(|d| InstructionDiagnosticDto {
                code: code_name(&d.code),
                path: d.path.clone(),
                message: d.message.clone(),
            })
            .collect(),
        total_bytes: *total_bytes as u64,
        budget_bytes: *budget_bytes as u64,
    })
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    match request {
        Request::InstructionsResolve(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let view = call.svc.instructions.resolve(&call.principal, &id).await?;
            Ok(Response::InstructionsResolve(result(
                &view,
                p.include_content,
            )?))
        }
        other => Err(not_implemented(other.method().as_str(), "not an instructions method").into()),
    }
}
