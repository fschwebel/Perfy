//! Named-pipe IPC (ipc.md §3-§6): pipe names, security descriptors, framed connections, the pipe server
//! (listening-instance rule, squatter exit) and the authenticating client.
//!
//! - [`name`]: production and console-host pipe names; `Perfy.` names are refused for console hosts.
//! - [`sddl`]: the pipe descriptors, composed from SIDs only.
//! - [`conn`]: length-prefixed frames over a pipe, with caps checked at the prefix and deadlines.
//! - [`server`]: [`server::Listener`], one accept thread and one thread per connection.
//! - [`client`]: [`client::Client`], which authenticates the server (owner SID, optionally its PID)
//!   before writing a byte, then sends `Hello`.
//!
//! The FFI is in `perfy-win` (`pipe`, `sddl`, `token`); this crate has no `unsafe`.
//!
//! Allowed dependencies: `perfy-model`, `perfy-win`, `perfy-wire`.

#![forbid(unsafe_code)]
// DEC-136: no panicking construct in shipped service code (AGENTS.md section 15); tests may use them.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod client;
pub mod conn;
pub mod name;
pub mod sddl;
pub mod server;

/// The build id every Perfy binary of one build sends and expects in `Hello` (ipc.md §2.3): one definition
/// with the broker's, in `perfy-wire` (BC-72, SG3B-F07).
pub use perfy_wire::BUILD_ID;
