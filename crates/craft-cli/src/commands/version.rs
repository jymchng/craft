//! `craft version`: client version, and the server's when a daemon answers.

use craft_protocol::version::VersionRange;

use crate::connect::{self, ConnectionKind};
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::schema::{ClientVersion, ProtocolRange, ServerVersion, VersionOutput};
use crate::output::table::key_values;

pub(crate) fn range(range: VersionRange) -> ProtocolRange {
    ProtocolRange {
        min: range.min().get(),
        max: range.max().get(),
    }
}

/// The client half, available without a daemon.
#[must_use]
pub fn client_version() -> ClientVersion {
    ClientVersion {
        name: "craft".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: range(VersionRange::current()),
    }
}

async fn server_version(ctx: &mut Ctx) -> Result<ServerVersion, CliError> {
    let (client, endpoint) = connect::connect_as(ctx, ConnectionKind::OneShot).await?;
    let result = client.system().version().await;
    let negotiated = client.server_info().protocol_version.get();
    client.close().await;
    let version = result?;
    Ok(ServerVersion {
        version: version.server_version,
        protocol: range(version.protocol),
        negotiated_protocol_version: negotiated,
        endpoint: endpoint.describe(),
    })
}

/// Runs `craft version`. An unreachable daemon is reported, not an error:
/// the command always exits 0.
pub async fn run(ctx: &mut Ctx) -> Result<(), CliError> {
    let (server, server_unreachable) = match server_version(ctx).await {
        Ok(server) => (Some(server), None),
        Err(error) => (None, Some(error.message)),
    };
    let output = VersionOutput {
        client: client_version(),
        server,
        server_unreachable,
    };
    ctx.out.emit("version", &output, |_, out| {
        let mut pairs = vec![(
            "craft".to_owned(),
            format!(
                "{} (protocol {}-{})",
                output.client.version, output.client.protocol.min, output.client.protocol.max
            ),
        )];
        match (&output.server, &output.server_unreachable) {
            (Some(server), _) => {
                pairs.push((
                    "daemon".to_owned(),
                    format!(
                        "{} (protocol {}-{}, using {})",
                        server.version,
                        server.protocol.min,
                        server.protocol.max,
                        server.negotiated_protocol_version
                    ),
                ));
                pairs.push(("endpoint".to_owned(), server.endpoint.clone()));
            }
            (None, reason) => pairs.push((
                "daemon".to_owned(),
                format!(
                    "not reachable ({})",
                    reason.as_deref().unwrap_or("unknown reason")
                ),
            )),
        }
        key_values(&pairs, out.color())
    })
}
