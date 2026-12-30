//! Minimal CDP (Chrome `DevTools` Protocol) Client
//!
//! A hand-crafted CDP implementation with built-in stealth filtering.
//! eoka's own schemas are crate-private. Reach any other command through a
//! typed [`Command`] with [`Session::execute`] / [`Transport::execute`]
//! (or [`Browser::execute`](crate::Browser::execute)), or the stringly
//! [`Session::send`].
//!
//! ## Stealth Features
//!
//! - Blocks detectable commands like `Runtime.enable` (see [`CommandFilter`] for [`Transport::connect`])

mod command;
pub(crate) mod connection;
pub(crate) mod discover;
mod headers;
mod network_idle;
mod network_use;
mod poll;
pub(crate) mod profile;
#[cfg(feature = "cdp-proxy")]
pub(crate) mod proxy;
#[cfg(test)]
pub(crate) mod test_peer;
pub(crate) mod transport;
pub(crate) mod types;
mod window_turns;

// Deliberate low-level escape hatch: `Connection`/`Session` (with only their
// generic `send` + accessors public) and `Transport`. The hand-written
// `cdp::types` structs stay crate-private so adding a CDP field is never a
// breaking change.
pub use command::Command;
pub(crate) use connection::ObjectGroup;
pub use connection::{Connection, Session};
pub use discover::{auto_connect, discover_browser_ws, discover_pages, PageTarget};
pub(crate) use network_use::NetworkHold;
#[cfg(feature = "cdp-proxy")]
pub use proxy::{CdpProxy, CdpProxyOptions, ProxyMode, RuntimeMode};
pub use transport::{
    CdpEvent, CommandDispatch, CommandFilter, RequestPause, Transport, EVENT_CHANNEL_CAPACITY,
};
pub(crate) use types::*;
pub(crate) use window_turns::WindowTurn;
