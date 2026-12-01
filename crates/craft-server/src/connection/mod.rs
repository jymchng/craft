//! Connection management: per-connection context and supervisor, bounded
//! outbound queues, rate limiting, presence registry and the subscription
//! bridge.

pub mod ctx;
pub mod io;
pub mod outbound;
pub mod pending;
pub mod ratelimit;
pub mod registry;
pub mod subscriptions;
pub mod supervisor;

pub use ctx::{ClientCallError, ConnectionCtx, HelloState, PeerInfo, SubEntry};
pub use io::{FrameReader, FrameWriter, ReadEvent};
pub use outbound::{CloseReason, Outbound, OutboundRx, SendError, channel as outbound_channel};
pub use registry::{ClientEntry, ClientRegistry, ConnectionTable};
pub use supervisor::{json_depth_exceeds, serve_connection};
