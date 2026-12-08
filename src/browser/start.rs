//! [`Launch`] and [`Connect`]: the builders `Browser::launch`,
//! `Browser::launch_with` and `Browser::connect` return, run when awaited.

use std::future::{Future, IntoFuture};
use std::pin::Pin;

use super::Browser;
use crate::{BrowserConfig, Endpoint, Result};

type BrowserFuture = Pin<Box<dyn Future<Output = Result<Browser>> + Send>>;

/// A browser launch, run when awaited. Built by [`Browser::launch`] and
/// [`Browser::launch_with`].
#[must_use = "a launch does nothing until awaited"]
#[derive(Debug, Clone)]
pub struct Launch {
    pub(super) config: BrowserConfig,
}

impl Launch {
    /// Launch with `config` instead of the one built so far.
    pub fn config(mut self, config: BrowserConfig) -> Self {
        self.config = config;
        self
    }
}

impl IntoFuture for Launch {
    type Output = Result<Browser>;
    type IntoFuture = BrowserFuture;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(Browser::launch_configured(self.config))
    }
}

/// A connection to a running Chrome, made when awaited. Built by
/// [`Browser::connect`].
#[must_use = "a connection does nothing until awaited"]
#[derive(Debug, Clone)]
pub struct Connect {
    pub(super) endpoint: Endpoint,
    pub(super) config: BrowserConfig,
}

impl Connect {
    /// Connect with `config` instead of [`BrowserConfig::plain`]. Its
    /// [`crate::LaunchOptions`] are ignored.
    pub fn config(mut self, config: BrowserConfig) -> Self {
        self.config = config;
        self
    }
}

impl IntoFuture for Connect {
    type Output = Result<Browser>;
    type IntoFuture = BrowserFuture;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(Browser::connect_configured(self.endpoint, self.config))
    }
}
