use crate::action::ActionCall;

use super::Page;
use crate::error::{Error, Result};

/// What Chrome's answer to `Page.navigate` promises.
pub(crate) enum NavigationStart {
    /// A document will commit. An HTTP error status still loads a page, so
    /// `net::ERR_HTTP_RESPONSE_CODE_FAILURE` counts.
    Commit,
    /// No commit will follow: the navigation became a download, or another
    /// navigation replaced it (`net::ERR_ABORTED`).
    NoCommit { download: bool },
}

pub(crate) fn classify_navigation(
    is_download: bool,
    error_text: Option<&str>,
) -> Result<NavigationStart> {
    match error_text {
        _ if is_download => Ok(NavigationStart::NoCommit { download: true }),
        Some("net::ERR_ABORTED") => Ok(NavigationStart::NoCommit { download: false }),
        None | Some("net::ERR_HTTP_RESPONSE_CODE_FAILURE") => Ok(NavigationStart::Commit),
        Some(error) => Err(Error::navigation(error)),
    }
}

impl Page {
    /// Navigate and verify a navigation commit and an interactive document.
    /// The full operation, including the target queue, obeys the configured deadline.
    /// Use an explicit expectation when application readiness requires more than document readiness.
    /// Add [`ActionCall::referrer`] or [`ActionCall::headers`] to send a
    /// `Referer` or extra headers with this navigation only.
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// page.goto("https://example.com/account")
    ///     .referrer("https://example.com/")
    ///     .headers([("X-Trace", "1")])
    ///     .await?;
    /// # Ok(()) }
    /// ```
    pub fn goto(&self, url: impl Into<String>) -> ActionCall {
        ActionCall::new(self, crate::Action::navigate(url))
    }

    /// Reload the page
    pub fn reload(&self) -> ActionCall {
        ActionCall::new(self, crate::Action::reload())
    }

    /// Go back in history
    pub fn back(&self) -> ActionCall {
        ActionCall::new(self, crate::Action::back())
    }

    /// Go forward in history
    pub fn forward(&self) -> ActionCall {
        ActionCall::new(self, crate::Action::forward())
    }

    /// Get current URL
    pub async fn url(&self) -> Result<String> {
        let frame_tree = self.session.get_frame_tree().await?;
        Ok(frame_tree.frame.full_url())
    }

    /// Disable CSP enforcement for the current page.
    /// Must be called before navigation to take effect.
    pub async fn set_bypass_csp(&self, enabled: bool) -> Result<()> {
        self.session.set_bypass_csp(enabled).await
    }

    /// Enable or disable JavaScript execution for the current page.
    /// Must be called before navigation to take effect.
    pub async fn set_javascript_enabled(&self, enabled: bool) -> Result<()> {
        self.session.set_script_execution_disabled(!enabled).await
    }

    /// Override the User-Agent string for this page.
    pub async fn set_user_agent(&self, user_agent: &str) -> Result<()> {
        self.session.set_user_agent(user_agent).await
    }

    /// Ignore TLS certificate errors for this session.
    pub async fn ignore_cert_errors(&self, ignore: bool) -> Result<()> {
        self.session.set_ignore_cert_errors(ignore).await
    }

    /// Answer the pending JavaScript dialog (alert, confirm, prompt or
    /// beforeunload).
    pub async fn handle_dialog(&self, response: DialogResponse) -> Result<()> {
        match response {
            DialogResponse::Accept => self.session.handle_dialog(true, None).await,
            DialogResponse::Prompt(text) => self.session.handle_dialog(true, Some(&text)).await,
            DialogResponse::Dismiss => self.session.handle_dialog(false, None).await,
        }
    }
}

/// How [`Page::handle_dialog`] answers a JavaScript dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogResponse {
    /// Press OK.
    Accept,
    /// Enter this text in a `prompt()` and press OK.
    Prompt(String),
    /// Press Cancel, or close an alert.
    Dismiss,
}
