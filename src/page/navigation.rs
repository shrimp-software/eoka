use crate::action::ActionCall;
use std::collections::HashMap;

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
    pub fn goto(&self, url: impl Into<String>) -> ActionCall {
        ActionCall::new(self, crate::Action::navigate(url))
    }

    /// Navigate an auxiliary tab to an attachment URL. Native events, not this
    /// acknowledgment, determine whether a download actually started.
    pub async fn navigate_for_download(&self, url: &str, referrer: Option<&str>) -> Result<()> {
        let result = self.session.navigate(url, referrer).await?;
        classify_navigation(
            result.is_download == Some(true),
            result.error_text.as_deref(),
        )
        .map(|_| ())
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
        Ok(frame_tree.frame.url)
    }

    /// Navigate to `url` while sending custom HTTP headers.
    /// Headers are set before navigation and cleared to an empty map afterward,
    /// including on error or cancellation; previous headers are not restored.
    /// Navigation and header changes on the same target are serialized.
    /// Cancelled cleanup continues in the background for up to five seconds.
    /// Later commands wait for it and report any failure until a successful
    /// `clear_extra_headers` explicitly recovers the target.
    pub fn goto_with_headers(
        &self,
        url: impl Into<String>,
        headers: HashMap<String, String>,
    ) -> ActionCall {
        ActionCall::new(
            self,
            crate::Action::Navigate {
                url: url.into(),
                referrer: None,
                headers,
            },
        )
    }

    /// Navigate to `url` with a custom Referer header.
    pub fn goto_with_referrer(
        &self,
        url: impl Into<String>,
        referrer: impl Into<String>,
    ) -> ActionCall {
        ActionCall::new(
            self,
            crate::Action::Navigate {
                url: url.into(),
                referrer: Some(referrer.into()),
                headers: HashMap::new(),
            },
        )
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

    /// Accept a pending JS dialog (alert / confirm / prompt).
    /// For `prompt()` dialogs, provide `prompt_text` to fill the input.
    pub async fn accept_dialog(&self, prompt_text: Option<&str>) -> Result<()> {
        self.session.handle_dialog(true, prompt_text).await
    }

    /// Dismiss a pending JS dialog (cancel / close).
    pub async fn dismiss_dialog(&self) -> Result<()> {
        self.session.handle_dialog(false, None).await
    }
}
