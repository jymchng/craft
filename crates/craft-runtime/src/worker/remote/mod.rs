//! The worker channel: the internal, versioned protocol between the control
//! plane (daemon) and out-of-process workers (`craft-worker`), ADR 0018.
//!
//! Transport-agnostic: everything here runs over any `AsyncRead` /
//! `AsyncWrite` pair. The daemon supplies the unix socket, the peer-credential
//! check and the process supervision; the worker binary supplies the
//! connection loop.
//!
//! * [`frame`] -- length-prefixed JSON frames, bounded, hostile-input safe.
//! * [`wire`] -- messages, typed requests per direction, mirrors of port
//!   types, version negotiation.
//! * [`error`] -- [`WireError`] and its mapping onto `PortError` (a fenced
//!   refusal stays fenced across the wire).
//! * [`peer`] -- [`RpcPeer`], one established bidirectional channel.
//! * [`handshake`] -- `Hello` / `Welcome` / `Refused` with deadlines.
//! * [`server`] -- control-plane side: authentication, identity binding and
//!   the service of every worker call ([`WorkerBinding`], [`accept`]).
//! * [`endpoint`] -- [`RemoteWorkerEndpoint`], the supervisor's view of a
//!   remote worker (`WorkerEndpoint`).
//! * [`client`] -- worker side: [`RemoteGateway`] and the other remote ports.
//! * [`link`] -- [`ControlLink`] and the reconnect-capable [`SwitchableLink`].
//! * [`agent`] -- worker side: [`WorkerAgent`] (commands) and
//!   [`ReportForwarder`] (turn reports).

pub mod agent;
pub mod client;
pub mod endpoint;
pub mod error;
pub mod frame;
pub mod handshake;
pub mod link;
pub mod peer;
pub mod server;
pub mod wire;

pub use agent::{ReportForwarder, WorkerAgent};
pub use client::{
    ProjectFileReader, RemoteApprovalSink, RemoteArtifacts, RemoteConversationSource,
    RemoteDelegationBackend, RemoteDirectory, RemoteEventPublisher, RemoteFileMutationHook,
    RemoteGateway, RemoteMessagingBackend, RemotePolicyStore, RemoteReplayRecords, RemoteSpanStore,
    RemoteToolCommits, RemoteToolExecutions, RemoteUsageSink, RemoteWorkspaces,
};
pub use endpoint::{EndpointConfig, RemoteWorkerEndpoint, WORKER_LOST_MESSAGE};
pub use error::{WireError, WireErrorCode};
pub use handshake::{HandshakeError, worker_handshake};
pub use link::{ControlLink, SwitchableLink};
pub use peer::{Inbound, PeerConfig, RpcPeer};
pub use server::{ControlServices, EndpointRegistry, WorkerBinding, accept};
pub use wire::{Hello, PROTOCOL_VERSION, Secret, VersionRange, Welcome, WorkerSettings};
