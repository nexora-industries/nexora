//! Wire contract for the internal NEXORA agent runtime protocol v1.
//!
//! The manager is the HTTP server and the agent container is the client. The
//! container never exposes a business API, never writes the database and
//! never receives a provider API key. Everything durable goes through the
//! types in this crate.

pub mod events;
pub mod message;
pub mod model;
pub mod requests;
pub mod schema;
pub mod spec;

pub use events::*;
pub use message::*;
pub use model::*;
pub use requests::*;
pub use spec::*;

/// Wire protocol version. Breaking changes require a new path prefix/version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Interior URL prefix without a leading slash surprise.
pub const INTERNAL_PATH_PREFIX: &str = "/internal/agent-runtime/v1/runs";

/// Accepts only the exact protocol version this crate describes.
pub fn check_protocol_version(version: u32) -> bool {
    version == PROTOCOL_VERSION
}
