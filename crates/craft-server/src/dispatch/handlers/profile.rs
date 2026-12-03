//! Configuration profiles (ADR 0031): `profile.list` and
//! `session.set_profile`. `profile` on `session.create` is mapped in
//! [`crate::mapping::session::create`].
//!
//! Both read the application's configuration-profile catalog (attached by
//! the daemon). Without one, `profile.list` answers `unsupported_capability`.

use craft_application::ports::{
    ConfigProfileKeyScope, ConfigProfileListing, ConfigProfileSummary,
};
use craft_application::ports::Revision;
use craft_application::services::{ProfileScope, ProfileSelection};
use craft_domain::ids::SessionId;
use craft_protocol::dto::{
    ConfigProfileInfo, ConfigProfileKeyInfo, ConfigProfileKeyScope as WireScope,
    ConfigProfileSourceInfo,
};
use craft_protocol::methods::{
    ProfileListParams, ProfileListResult, Request, Response, SessionSetProfileResult,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::{HandlerResult, dom};

/// Most problems listed per profile.
const MAX_PROBLEMS: usize = 50;

/// Whether `request` is served by this module.
pub(crate) const fn handles(request: &Request) -> bool {
    matches!(
        request,
        Request::ProfileList(_) | Request::SessionSetProfile(_)
    )
}

const fn scope(s: ConfigProfileKeyScope) -> WireScope {
    match s {
        ConfigProfileKeyScope::Session => WireScope::Session,
        ConfigProfileKeyScope::Client => WireScope::Client,
        ConfigProfileKeyScope::Daemon => WireScope::Daemon,
    }
}

fn info(p: &ConfigProfileSummary) -> ConfigProfileInfo {
    ConfigProfileInfo {
        name: p.name.clone(),
        description: p.description.clone(),
        sources: p
            .sources
            .iter()
            .map(|s| ConfigProfileSourceInfo {
                layer: s.layer.clone(),
                source: s.source.clone(),
            })
            .collect(),
        keys: p
            .keys
            .iter()
            .map(|k| ConfigProfileKeyInfo {
                key: k.key.clone(),
                scope: scope(k.scope),
            })
            .collect(),
        ignored_keys: p.ignored_keys.clone(),
        problems: p.problems.iter().take(MAX_PROBLEMS).cloned().collect(),
    }
}

/// Map a listing to the wire result.
pub(crate) fn list_result(listing: &ConfigProfileListing) -> ProfileListResult {
    ProfileListResult {
        items: listing.items.iter().map(info).collect(),
        default_profile: listing.default_profile.clone(),
    }
}

fn list_scope(p: &ProfileListParams) -> HandlerResult<ProfileScope> {
    Ok(ProfileScope {
        session_id: p
            .session_id
            .as_ref()
            .map(|s| dom(s.as_str(), "session_id"))
            .transpose()?,
        workspace_id: p
            .workspace_id
            .as_ref()
            .map(|w| dom(w.as_str(), "workspace_id"))
            .transpose()?,
    })
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let principal = &call.principal;
    Ok(match request {
        Request::ProfileList(p) => {
            let listing = call.svc.profiles.list(principal, list_scope(&p)?).await?;
            Response::ProfileList(list_result(&listing))
        }
        Request::SessionSetProfile(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let change = call
                .svc
                .controls
                .set_profile(
                    principal,
                    &id,
                    ProfileSelection {
                        profile: p.profile.flatten(),
                        expected_revision: p.expected_revision.map(Revision::from_raw),
                    },
                )
                .await?;
            let attached = call
                .svc
                .ctx
                .ports
                .attachments
                .list_by_session(&id, true)
                .await?;
            Response::SessionSetProfile(SessionSetProfileResult {
                session: crate::mapping::session::session(
                    &change.session,
                    u32::try_from(attached.len()).unwrap_or(u32::MAX),
                )?,
                model: change.model.as_ref().map(crate::mapping::controls::model),
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "profile namespace").into());
        }
    })
}
