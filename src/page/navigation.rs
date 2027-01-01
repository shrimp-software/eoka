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

    /// Enable or disable JavaScript execution for the current page and its iframes.
    /// Must be called before navigation to take effect.
    pub async fn set_javascript_enabled(&self, enabled: bool) -> Result<()> {
        self.session.set_script_execution_disabled(!enabled).await
    }

    /// Override the User-Agent string for this page, its iframes and its workers.
    pub async fn set_user_agent(&self, user_agent: &str) -> Result<()> {
        if user_agent.chars().any(char::is_control) {
            return Err(crate::Error::invalid_argument(
                "the user agent contains a control character such as a line break",
            ));
        }
        self.session.set_user_agent(user_agent).await
    }

    /// The JavaScript dialog (alert, confirm, prompt or beforeunload) open on
    /// this page now, if any. While one is open the page runs no script:
    /// actions fail at once with
    /// [`ErrorCode::DialogOpen`](crate::ErrorCode::DialogOpen), and reads wait
    /// until [`handle_dialog`](Self::handle_dialog) answers it.
    ///
    /// ```no_run
    /// # async fn demo(page: &eoka::Page) -> eoka::Result<()> {
    /// use eoka::DialogResponse;
    ///
    /// page.locator("#delete").click().await?;
    /// if let Some(dialog) = page.dialog() {
    ///     println!("{:?}: {}", dialog.kind, dialog.message);
    ///     page.handle_dialog(DialogResponse::Accept).await?;
    /// }
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn dialog(&self) -> Option<JavaScriptDialog> {
        self.session
            .transport()
            .dialog(self.session.session_id().as_str())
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

/// A JavaScript dialog open on a page, from [`Page::dialog`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct JavaScriptDialog {
    /// Which function opened it.
    pub kind: DialogKind,
    /// The text it shows (empty for `beforeunload`).
    pub message: String,
    /// The URL of the frame that opened it.
    pub url: String,
    /// The default text of a `prompt()`; `None` for other kinds.
    pub default_prompt: Option<String>,
}

impl JavaScriptDialog {
    /// The error for this dialog while it is open; `opened` says whether the
    /// failed action's own input opened it.
    pub(crate) fn blocks(&self, opened: bool) -> crate::Error {
        let kind = match self.kind {
            DialogKind::Confirm => "confirm()",
            DialogKind::Prompt => "prompt()",
            DialogKind::BeforeUnload => "beforeunload",
            DialogKind::Alert => "alert()",
        };
        let when = if opened {
            "The action opened"
        } else {
            "The page has"
        };
        crate::Error::coded(
            crate::ErrorCode::DialogOpen,
            format!(
                "{when} a JavaScript {kind} dialog, which blocks the page until it is answered: \
                 answer it with Page::handle_dialog"
            ),
        )
    }

    /// Read `Page.javascriptDialogOpening` parameters.
    pub(crate) fn from_event(params: &serde_json::Value) -> Self {
        let text = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
        let kind = match params["type"].as_str() {
            Some("confirm") => DialogKind::Confirm,
            Some("prompt") => DialogKind::Prompt,
            Some("beforeunload") => DialogKind::BeforeUnload,
            _ => DialogKind::Alert,
        };
        Self {
            default_prompt: (kind == DialogKind::Prompt).then(|| text("defaultPrompt")),
            kind,
            message: text("message"),
            url: text("url"),
        }
    }
}

/// Which kind of JavaScript dialog is open.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DialogKind {
    /// `alert()`: only OK.
    Alert,
    /// `confirm()`: OK or Cancel.
    Confirm,
    /// `prompt()`: text, then OK or Cancel.
    Prompt,
    /// The page's `beforeunload` handler asks to leave or stay.
    #[serde(rename = "beforeunload")]
    BeforeUnload,
}

impl Page {
    /// Drop the about:blank entry a new tab opened on, so a page that opened
    /// with a URL has `history.length` 1, as a tab opened on a link or a
    /// typed address does. Best effort: a failure leaves the entry.
    ///
    /// Chrome can only drop every entry but the current one, so a page that has
    /// added entries of its own while it loaded keeps them, and the blank one.
    /// So does any page of a distant Chrome: one that added an entry while the
    /// answer travels would lose its way back.
    pub(crate) async fn forget_blank_entry(&self) {
        if self.session().transport().distance().is_some() {
            return;
        }
        let nothing = serde_json::json!({});
        let forgotten = async {
            let history: serde_json::Value = self
                .session()
                .send("Page.getNavigationHistory", &nothing)
                .await?;
            if history["entries"].as_array().map(Vec::len) == Some(2) {
                self.session()
                    .send::<_, serde_json::Value>("Page.resetNavigationHistory", &nothing)
                    .await?;
            }
            Ok::<_, crate::Error>(())
        };
        if let Err(error) = forgotten.await {
            tracing::debug!("could not reset the new tab's history: {error}");
        }
    }
}
