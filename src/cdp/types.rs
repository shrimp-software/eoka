//! Hand-written CDP schemas, organized by domain.

use serde::Serialize;

mod browser;
pub(crate) use browser::*;
mod page;
pub(crate) use page::*;
mod input;
pub(crate) use input::*;
mod network;
pub(crate) use network::*;
mod dom;
pub(crate) use dom::*;
mod runtime;
pub(crate) use runtime::*;
mod emulation;
pub(crate) use emulation::*;
#[cfg(feature = "recording")]
mod recording;
#[cfg(feature = "recording")]
pub(crate) use recording::*;

/// Empty params for CDP commands that take no arguments
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct Empty {}

#[cfg(test)]
mod tests;
