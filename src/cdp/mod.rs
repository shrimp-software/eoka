//! Minimal CDP (Chrome DevTools Protocol) Client
//!
//! A hand-crafted CDP implementation with built-in stealth filtering.
//! Only ~20 CDP commands are implemented - just what's needed for browser automation.
//!
//! ## Stealth Features
//!
//! - Blocks detectable commands like `Runtime.enable` (toggle via `Transport::connect_with_options`)
//! - Warns on risky commands like `Emulation.setUserAgentOverride`
//! - Uses a single WebSocket transport over TCP

pub(crate) mod connection;
pub(crate) mod discover;
mod headers;
mod network_idle;
mod poll;
pub(crate) mod proxy;
pub(crate) mod transport;
pub(crate) mod types;

// Deliberate low-level escape hatch: `Connection`/`Session` (with only their
// generic `send` + accessors public) and `Transport`. The hand-written
// `cdp::types` structs stay crate-private so adding a CDP field is never a
// breaking change.
pub(crate) use connection::ObjectGroup;
pub use connection::{Connection, Session};
pub use discover::{auto_connect, discover_browser_ws, discover_pages, PageTarget};
pub use proxy::{CdpProxy, CdpProxyOptions, RuntimeMode};
pub use transport::{CdpMessage, CommandDispatch, RequestPause, Transport, EVENT_CHANNEL_CAPACITY};
pub(crate) use types::*;
