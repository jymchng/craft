//! Domain to wire mapping for `session.*`.
//!
//! Mapping decisions worth knowing:
//!
//! * the domain `cancelled` session status has no wire counterpart yet and
//!   degrades to `unknown` (protocol rule for unknown enum values);
//! * `configuration.agent_profile` is a name in the domain (`coder`) and a
//!   prefixed id on the wire (`agt_coder`); names with characters outside
//!   `[A-Za-z0-9_-]` cannot be represented and are omitted on output;
//! * `description` is a plain string in the domain: empty is `null` on the
//!   wire, `null` in an update clears it;
//! * `session.metadata` is read-only for now (no service operation sets it).

use craft_application::ports::{
    ArchivedFilter, ParentFilter, Revision, SessionFilter, SessionQuery, SessionSortKey, Versioned,
};
use craft_application::services::{CreateSession, ForkRequest, ServiceError, SessionPatch};
use craft_domain::entities::{
    Attachment, Budgets, ContextSettings, ExecutionMode, ReasoningEffort, Runtime, Session,
    SessionConfig, ToolPermissions,
};
use craft_domain::events::payloads::ForkPoint;
use craft_domain::names::{AgentId as DomainAgentId, ModelId, ProviderId};
use craft_protocol::dto::{self as dto, JsonObject, SessionSummary};
use craft_protocol::ids::{
    AgentId, AttachmentId, ClientId, ConnectionId, ProjectId, SessionId, TurnId, UserId,
    WorkspaceId,
};
use craft_protocol::methods::{
    ArchivedFilter as WireArchived, ForkPoint as WireForkPoint, SessionCreateParams,
    SessionForkParams, SessionListParams, SessionSortField, SessionUpdateParams,
};
use craft_protocol::pagination::SortDirection as WireSort;

use super::common::{
    HandlerResult, dom, enum_to_domain, enum_to_wire, page_request, reshape, wire,
};
use crate::error_map::validation_error;

fn invalid(field: &str, e: &craft_domain::errors::ValidationError) -> crate::mapping::HandlerError {
    validation_error(field, &e.message).into()
}

// ---- configuration ------------------------------------------------------------

/// Domain configuration to the DTO.
///
/// # Errors
///
/// An internal error when a stored value does not fit the wire shape.
pub fn config_to_wire(c: &SessionConfig) -> HandlerResult<dto::SessionConfig> {
    let agent_profile = c
        .agent_profile
        .as_ref()
        .and_then(|a| AgentId::new(format!("agt_{a}")).ok());
    Ok(dto::SessionConfig {
        provider: c.provider.as_ref().map(ToString::to_string),
        model: c.model.as_ref().map(ToString::to_string),
        reasoning_effort: c
            .reasoning_effort
            .map(|r| enum_to_wire::<_, String>(&r))
            .transpose()?,
        agent_profile,
        profile: c.config_profile.clone(),
        temperature: c.temperature,
        execution_backend: c.executor.as_ref().map(ToString::to_string),
        max_tokens: c.budgets.max_tokens,
        max_cost_micros: c.budgets.max_cost_micro_usd,
        max_duration_secs: c.budgets.max_duration_secs,
        tool_permissions: json_object(reshape::<_, serde_json::Value>(&c.tool_permissions)?),
        context: json_object(reshape::<_, serde_json::Value>(&c.context)?),
    })
}

fn json_object(v: serde_json::Value) -> JsonObject {
    match v {
        serde_json::Value::Object(m) => m,
        _ => JsonObject::new(),
    }
}

/// Wire configuration to the domain configuration.
///
/// # Errors
///
/// A validation error naming the offending member.
pub fn config_from_wire(c: &dto::SessionConfig) -> HandlerResult<SessionConfig> {
    let tool_permissions: ToolPermissions = if c.tool_permissions.is_empty() {
        ToolPermissions::default()
    } else {
        reshape(&c.tool_permissions).map_err(|_| {
            validation_error(
                "configuration.tool_permissions",
                "expected {allow: [..], deny: [..]}",
            )
        })?
    };
    let context: ContextSettings = if c.context.is_empty() {
        ContextSettings::default()
    } else {
        reshape(&c.context).map_err(|_| {
            validation_error(
                "configuration.context",
                "expected {max_context_tokens, compaction}",
            )
        })?
    };
    let reasoning_effort = c
        .reasoning_effort
        .as_deref()
        .map(|r| {
            serde_json::from_value::<ReasoningEffort>(serde_json::Value::String(r.to_owned()))
                .map_err(|_| validation_error("configuration.reasoning_effort", "unknown value"))
        })
        .transpose()?;
    Ok(SessionConfig {
        model: c
            .model
            .as_deref()
            .map(ModelId::new)
            .transpose()
            .map_err(|e| invalid("configuration.model", &e))?,
        provider: c
            .provider
            .as_deref()
            .map(ProviderId::new)
            .transpose()
            .map_err(|e| invalid("configuration.provider", &e))?,
        reasoning_effort,
        agent_profile: c
            .agent_profile
            .as_ref()
            .map(|a| DomainAgentId::new(a.as_str().strip_prefix("agt_").unwrap_or(a.as_str())))
            .transpose()
            .map_err(|e| invalid("configuration.agent_profile", &e))?,
        temperature: c.temperature,
        tool_permissions,
        executor: c
            .execution_backend
            .as_deref()
            .map(|e| dom(e, "configuration.execution_backend"))
            .transpose()?,
        budgets: Budgets {
            max_tokens: c.max_tokens,
            max_cost_micro_usd: c.max_cost_micros,
            max_duration_secs: c.max_duration_secs,
        },
        context,
        // Set by the services only (`profile` on `session.create`,
        // `session.set_profile`); `session.update` keeps the stored label.
        config_profile: None,
        agent_definition: None,
    })
}

/// `Some(config)` unless it is the all-default value (meaning "not supplied").
///
/// # Errors
///
/// See [`config_from_wire`].
pub fn optional_config(c: &dto::SessionConfig) -> HandlerResult<Option<SessionConfig>> {
    if *c == dto::SessionConfig::default() {
        Ok(None)
    } else {
        config_from_wire(c).map(Some)
    }
}

// ---- entities -------------------------------------------------------------------

/// Maps a stored session to its DTO. `attached_clients` is the number of
/// connected attachments.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn session(v: &Versioned<Session>, attached_clients: u32) -> HandlerResult<dto::Session> {
    let s = &v.value;
    Ok(dto::Session {
        schema_version: dto::default_schema_version(),
        id: wire::<SessionId>(&s.id)?,
        project_id: Some(wire::<ProjectId>(&s.project_id)?),
        workspace_id: Some(wire::<WorkspaceId>(&s.workspace_id)?),
        parent_session_id: s.parent_session_id.as_ref().map(wire).transpose()?,
        owner_id: wire::<UserId>(&s.owner_id)?,
        title: s.title.clone(),
        description: (!s.description.is_empty()).then(|| s.description.clone()),
        status: enum_to_wire(&s.status)?,
        execution_mode: enum_to_wire(&s.execution_mode)?,
        permission_mode: Some(enum_to_wire(&s.permission_mode)?),
        configuration: config_to_wire(&s.config)?,
        tags: s.tags.clone(),
        metadata: s
            .metadata
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        current_turn_id: s.current_turn_id.as_ref().map(wire).transpose()?,
        current_runtime_id: s.current_runtime_id.as_ref().map(wire).transpose()?,
        last_event_sequence: s
            .last_event_sequence
            .map_or(0, craft_domain::sequence::Sequence::get),
        attached_clients,
        revision: v.revision.get(),
        created_at: s.created_at,
        updated_at: s.updated_at,
        last_activity_at: Some(s.updated_at),
        completed_at: s.completed_at,
        archived_at: s.archived_at,
        title_source: Some(enum_to_wire(&s.title_source)?),
        attention: None,
        seen_sequence: None,
        activity: None,
        usage: None,
    })
}

/// Fills the per-principal hub fields (attention, seen marker, activity,
/// usage) of a session DTO. Without hub state the fields stay absent.
///
/// # Errors
///
/// An internal error when a value is not representable on the wire.
pub fn apply_overview(
    dto: &mut dto::Session,
    overview: Option<&craft_application::services::SessionOverview>,
) -> HandlerResult<()> {
    let Some(o) = overview else {
        return Ok(());
    };
    dto.attention = Some(enum_to_wire(&o.attention)?);
    dto.seen_sequence = o.seen_sequence.map(craft_domain::sequence::Sequence::get);
    dto.activity = o.activity.as_ref().map(activity).transpose()?;
    dto.usage = o.usage.map(|u| usage(&u));
    Ok(())
}

/// Wire activity line.
///
/// # Errors
///
/// An internal error when the kind is not representable.
pub fn activity(
    a: &craft_application::ports::SessionActivity,
) -> HandlerResult<dto::SessionActivity> {
    Ok(dto::SessionActivity {
        kind: enum_to_wire(&a.kind)?,
        text: a.text.clone(),
        at: a.at,
    })
}

/// Wire usage aggregate.
#[must_use]
pub fn usage(u: &craft_application::ports::SessionUsage) -> dto::SessionUsageSummary {
    dto::SessionUsageSummary {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_input_tokens: u.cached_input_tokens,
        reasoning_tokens: u.reasoning_tokens,
        cost_micros: u.cost_micros,
        turns: u.turns,
    }
}

/// Compact session form used in trees and delegations.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn summary(s: &Session) -> HandlerResult<SessionSummary> {
    Ok(SessionSummary {
        id: wire::<SessionId>(&s.id)?,
        parent_session_id: s.parent_session_id.as_ref().map(wire).transpose()?,
        title: s.title.clone(),
        status: enum_to_wire(&s.status)?,
        execution_mode: enum_to_wire(&s.execution_mode)?,
        current_turn_id: s.current_turn_id.as_ref().map(wire::<TurnId>).transpose()?,
        last_event_sequence: s
            .last_event_sequence
            .map_or(0, craft_domain::sequence::Sequence::get),
        updated_at: s.updated_at,
        attention: None,
        activity: None,
        usage: None,
        child_count: None,
        active_children: None,
    })
}

/// Maps an attachment to its DTO.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn attachment(a: &Attachment) -> HandlerResult<dto::Attachment> {
    Ok(dto::Attachment {
        schema_version: dto::default_schema_version(),
        id: wire::<AttachmentId>(&a.id)?,
        session_id: wire::<SessionId>(&a.session_id)?,
        client_id: wire::<ClientId>(&a.client_id)?,
        user_id: Some(wire::<UserId>(&a.user_id)?),
        connection_id: Some(wire::<ConnectionId>(&a.connection_id)?),
        access_level: enum_to_wire(&a.access_level)?,
        last_acknowledged_sequence: a
            .last_acknowledged_sequence
            .map_or(0, craft_domain::sequence::Sequence::get),
        connected_at: a.connected_at,
        last_seen_at: a.last_seen_at,
    })
}

/// Maps a runtime to its DTO (wire `RuntimeStatus` / `RecoveryState` names
/// differ from the domain's for a few states). The same mapping as
/// `runtime.get` ([`super::runtime::runtime`]), including the `ckp_` to
/// `chk_` re-prefixing of the checkpoint id: a running runtime has one, and
/// mapping it with the plain id conversion made `event.snapshot` of a
/// running session fail with an internal error.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn runtime(r: &Runtime) -> HandlerResult<dto::Runtime> {
    super::runtime::runtime(r)
}

// ---- requests ---------------------------------------------------------------------------

/// `session.create` parameters to the service request.
///
/// # Errors
///
/// `unsupported` for features the service cannot honour yet (`parent_session_id`
/// (use `agent.spawn`), `metadata`, `initial_instructions`); validation errors
/// for malformed ids or configuration.
pub fn create(p: &SessionCreateParams) -> HandlerResult<CreateSession> {
    if p.parent_session_id.is_some() {
        return Err(
            ServiceError::unsupported("child sessions are created with agent.spawn").into(),
        );
    }
    if !p.metadata.is_empty() {
        return Err(
            ServiceError::unsupported("session metadata cannot be set at creation yet").into(),
        );
    }
    if p.initial_instructions.is_some() {
        return Err(ServiceError::unsupported(
            "initial_instructions are not supported yet; start a turn",
        )
        .into());
    }
    Ok(CreateSession {
        project_id: p
            .project_id
            .as_ref()
            .map(|i| dom(i.as_str(), "project_id"))
            .transpose()?,
        workspace_id: p
            .workspace_id
            .as_ref()
            .map(|i| dom(i.as_str(), "workspace_id"))
            .transpose()?,
        title: p.title.clone(),
        description: p.description.clone().unwrap_or_default(),
        execution_mode: p
            .execution_mode
            .map(|m| enum_to_domain::<_, ExecutionMode>(&m, "execution_mode"))
            .transpose()?
            .unwrap_or_default(),
        config: config_from_wire(&p.configuration)?,
        tags: p.tags.clone(),
        profile: create_profile(p)?,
        permission_mode: None,
    })
}

/// The configuration profile of `session.create`: the `profile` param, or
/// `configuration.profile` when only that is given (the same request read
/// back from a session). Two different names are a validation error.
fn create_profile(p: &SessionCreateParams) -> HandlerResult<Option<String>> {
    match (&p.profile, &p.configuration.profile) {
        (Some(a), Some(b)) if a != b => Err(validation_error(
            "profile",
            "differs from configuration.profile; name the configuration profile once",
        )
        .into()),
        (Some(name), _) | (None, Some(name)) => Ok(Some(name.clone())),
        (None, None) => Ok(None),
    }
}

/// `session.update` to the service patch. `null` description clears it.
///
/// # Errors
///
/// `unsupported` for a `metadata` patch; validation errors otherwise.
pub fn patch(p: &SessionUpdateParams) -> HandlerResult<SessionPatch> {
    if !p.metadata.is_empty() {
        return Err(ServiceError::unsupported("session metadata cannot be updated yet").into());
    }
    Ok(SessionPatch {
        title: p.title.clone(),
        description: p.description.clone().map(Option::unwrap_or_default),
        config: p.configuration.as_ref().map(config_from_wire).transpose()?,
        tags: p.tags.clone(),
        expected_revision: p.expected_revision.map(Revision::from_raw),
    })
}

/// `session.fork` to the service request.
///
/// # Errors
///
/// `unsupported` for options the service cannot honour yet (`new_worktree`,
/// `branch`, `instructions`).
pub fn fork(p: &SessionForkParams) -> HandlerResult<ForkRequest> {
    if p.new_worktree || p.branch.is_some() || p.instructions.is_some() {
        return Err(ServiceError::unsupported(
            "new_worktree, branch and instructions are not supported by session.fork yet",
        )
        .into());
    }
    let point = match &p.fork_point {
        WireForkPoint::Entire => ForkPoint::EntireConversation,
        WireForkPoint::Turn { turn_id } => {
            ForkPoint::Turn(dom(turn_id.as_str(), "fork_point.turn_id")?)
        }
        WireForkPoint::Item { item_id } => {
            ForkPoint::Item(dom(item_id.as_str(), "fork_point.item_id")?)
        }
        WireForkPoint::Checkpoint { checkpoint_id } => {
            ForkPoint::Checkpoint(dom(checkpoint_id.as_str(), "fork_point.checkpoint_id")?)
        }
    };
    Ok(ForkRequest {
        point,
        title: p.title.clone(),
        workspace_id: p
            .workspace_id
            .as_ref()
            .map(|i| dom(i.as_str(), "workspace_id"))
            .transpose()?,
        config: optional_config(&p.configuration)?,
        execution_mode: None,
    })
}

/// `session.list` parameters to the repository query.
///
/// # Errors
///
/// Validation errors for malformed ids or unknown enum values.
pub fn query(p: &SessionListParams) -> HandlerResult<SessionQuery> {
    let f = &p.filter;
    let statuses = f
        .status
        .iter()
        .map(|s| enum_to_domain(s, "filter.status"))
        .collect::<HandlerResult<Vec<_>>>()?;
    let parent = match (&f.parent_session_id, f.roots_only) {
        (Some(id), _) => ParentFilter::ChildrenOf(dom(id.as_str(), "filter.parent_session_id")?),
        (None, true) => ParentFilter::RootsOnly,
        (None, false) => ParentFilter::Any,
    };
    let archived = match f.archived {
        None | Some(WireArchived::Exclude) => ArchivedFilter::Exclude,
        Some(WireArchived::Include) => ArchivedFilter::Include,
        Some(WireArchived::Only) => ArchivedFilter::Only,
        Some(_) => return Err(validation_error("filter.archived", "unknown value").into()),
    };
    let filter = SessionFilter {
        project_id: f
            .project_id
            .as_ref()
            .map(|i| dom(i.as_str(), "filter.project_id"))
            .transpose()?,
        workspace_id: f
            .workspace_id
            .as_ref()
            .map(|i| dom(i.as_str(), "filter.workspace_id"))
            .transpose()?,
        statuses,
        execution_mode: f
            .execution_mode
            .map(|m| enum_to_domain(&m, "filter.execution_mode"))
            .transpose()?,
        agent_id: f
            .agent_profile
            .as_ref()
            .map(|a| DomainAgentId::new(a.as_str().strip_prefix("agt_").unwrap_or(a.as_str())))
            .transpose()
            .map_err(|e| invalid("filter.agent_profile", &e))?,
        parent,
        owner_id: f
            .owner_id
            .as_ref()
            .map(|i| dom(i.as_str(), "filter.owner_id"))
            .transpose()?,
        created_after: f.created_after,
        created_before: f.created_before,
        last_activity_after: f.last_activity_after,
        last_activity_before: f.last_activity_before,
        tags: f.tags.clone(),
        archived,
        title_contains: None,
    };
    let (sort, direction) = match p.sort {
        None => (
            SessionSortKey::LastActivity,
            craft_application::ports::SortDirection::Descending,
        ),
        Some(s) => (
            match s.field {
                SessionSortField::LastActivity => SessionSortKey::LastActivity,
                SessionSortField::CreatedAt => SessionSortKey::CreatedAt,
                SessionSortField::Name => SessionSortKey::Name,
                SessionSortField::Status => SessionSortKey::Status,
                _ => return Err(validation_error("sort.field", "unknown value").into()),
            },
            match s.direction {
                WireSort::Asc => craft_application::ports::SortDirection::Ascending,
                WireSort::Desc => craft_application::ports::SortDirection::Descending,
            },
        ),
    };
    Ok(SessionQuery {
        filter,
        sort,
        direction,
        page: page_request(&p.page),
    })
}

#[cfg(test)]
mod tests {
    use craft_domain::entities::NewSession;
    use craft_domain::ids::{ProjectId as DP, UserId as DU, WorkspaceId as DW};

    use super::*;

    #[test]
    fn config_roundtrip() {
        let mut c = SessionConfig {
            model: Some(ModelId::new("m-1").unwrap()),
            reasoning_effort: Some(ReasoningEffort::High),
            ..SessionConfig::default()
        };
        c.budgets.max_tokens = Some(10);
        c.agent_profile = Some(DomainAgentId::new("coder").unwrap());
        let w = config_to_wire(&c).unwrap();
        assert_eq!(w.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(w.agent_profile.as_ref().unwrap().as_str(), "agt_coder");
        assert_eq!(config_from_wire(&w).unwrap(), c);
    }

    #[test]
    fn the_configuration_profile_is_output_only() {
        let c = SessionConfig {
            config_profile: Some("fast".into()),
            ..SessionConfig::default()
        };
        let w = config_to_wire(&c).unwrap();
        assert_eq!(w.profile.as_deref(), Some("fast"));
        // A configuration from the wire never sets the label: only
        // `session.create`'s profile and `session.set_profile` do.
        assert_eq!(config_from_wire(&w).unwrap().config_profile, None);
    }

    #[test]
    fn session_create_reads_the_profile_from_either_member() {
        let mut p = SessionCreateParams {
            profile: Some("fast".into()),
            ..SessionCreateParams::default()
        };
        assert_eq!(create(&p).unwrap().profile.as_deref(), Some("fast"));
        p.configuration.profile = Some("fast".into());
        assert_eq!(create(&p).unwrap().profile.as_deref(), Some("fast"));
        p.profile = None;
        assert_eq!(create(&p).unwrap().profile.as_deref(), Some("fast"));
        p.profile = Some("work".into());
        assert!(create(&p).is_err());
        assert_eq!(
            create(&SessionCreateParams::default()).unwrap().profile,
            None
        );
    }

    #[test]
    fn a_runtime_with_a_checkpoint_maps_like_runtime_get() {
        let now = chrono::Utc::now();
        let session_id = craft_domain::ids::SessionId::new();
        let mut r = Runtime::new(session_id, None, now);
        r.set_checkpoint(craft_domain::ids::CheckpointId::new());
        let w = runtime(&r).expect("a runtime with a checkpoint maps");
        let checkpoint = w.checkpoint_id.as_ref().expect("the checkpoint is kept");
        assert!(checkpoint.as_str().starts_with("chk_"), "{checkpoint}");
        assert_eq!(w, super::super::runtime::runtime(&r).unwrap());
    }

    #[test]
    fn session_maps_ids_and_cancelled_degrades() {
        let now = chrono::Utc::now();
        let mut s =
            Session::new_root(DP::new(), DW::new(), DU::new(), NewSession::default(), now).unwrap();
        s.status = craft_domain::state::SessionStatus::Cancelled;
        let v = Versioned::new(Revision::from_raw(3), s);
        let w = session(&v, 2).unwrap();
        assert_eq!(w.revision, 3);
        assert_eq!(w.attached_clients, 2);
        assert_eq!(w.status, dto::SessionStatus::Unknown);
        assert!(w.id.as_str().starts_with("ses_"));
    }
}
