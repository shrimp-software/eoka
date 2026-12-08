//! The typed escape hatch: a CDP method name and its response type in one
//! [`Command`], sent with [`Session::execute`] or [`Transport::execute`].

use serde::de::DeserializeOwned;
use serde::Serialize;

use super::{Session, Transport};
use crate::Result;

/// A Chrome `DevTools` Protocol command: its parameters (the value itself,
/// serialized as the `params` object), its method name and the type its
/// result deserializes into.
///
/// eoka's own CDP schemas are crate-private, so adding a field to them never
/// breaks a caller; define the commands you need yourself and send them with
/// [`Session::execute`] (a page's target) or [`Transport::execute`] (the
/// browser target). A command returning `{}` can use [`serde_json::Value`]
/// or an empty struct as its `Response`. Stealth sessions still refuse the
/// detectable commands (`Runtime.enable` and similar), with a `cdp_error`.
///
/// # Examples
///
/// ```no_run
/// use eoka::cdp::Command;
/// use serde::{Deserialize, Serialize};
///
/// /// `Page.getLayoutMetrics`, with only the fields this caller reads.
/// #[derive(Serialize)]
/// struct GetLayoutMetrics {}
///
/// #[derive(Deserialize)]
/// #[serde(rename_all = "camelCase")]
/// struct LayoutMetrics {
///     css_visual_viewport: VisualViewport,
/// }
///
/// #[derive(Deserialize)]
/// #[serde(rename_all = "camelCase")]
/// struct VisualViewport {
///     client_width: f64,
///     client_height: f64,
/// }
///
/// impl Command for GetLayoutMetrics {
///     const METHOD: &'static str = "Page.getLayoutMetrics";
///     type Response = LayoutMetrics;
/// }
///
/// # #[tokio::main] async fn main() -> eoka::Result<()> {
/// let browser = eoka::Browser::launch().await?;
/// let page = browser.new_page("data:text/html,<h1>hi</h1>").await?;
/// let metrics = page.session().execute(&GetLayoutMetrics {}).await?;
/// let viewport = metrics.css_visual_viewport;
/// println!("{} x {}", viewport.client_width, viewport.client_height);
/// # browser.close().await?;
/// # Ok(()) }
/// ```
pub trait Command: Serialize {
    /// The protocol method, such as `"Page.getLayoutMetrics"`.
    const METHOD: &'static str;
    /// What the command's `result` object deserializes into.
    type Response: DeserializeOwned;
}

impl Session {
    /// Send a typed [`Command`] to this session's target and deserialize its
    /// result. The same as [`Session::send`] with the method and response
    /// type taken from the command.
    pub async fn execute<C: Command + Sync>(&self, command: &C) -> Result<C::Response> {
        self.send(C::METHOD, command).await
    }
}

impl Transport {
    /// Send a typed [`Command`] to the browser target (no session), such as
    /// `Browser.getVersion` or `Target.getTargets`. The same as
    /// [`Transport::send`] with the method and response type taken from the
    /// command.
    pub async fn execute<C: Command + Sync>(&self, command: &C) -> Result<C::Response> {
        self.send(C::METHOD, command).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::test_peer;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Serialize)]
    struct GetVersion {}

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Version {
        protocol_version: String,
    }

    impl Command for GetVersion {
        const METHOD: &'static str = "Browser.getVersion";
        type Response = Version;
    }

    #[tokio::test]
    async fn execute_sends_the_method_and_decodes_the_response() {
        let (transport, mut peer) =
            test_peer::connect(None, std::time::Duration::from_secs(2), false).await;
        let sent = tokio::spawn(async move { transport.execute(&GetVersion {}).await });
        let request = test_peer::next_command(&mut peer).await;
        assert_eq!(request["method"], "Browser.getVersion");
        assert_eq!(request["params"], json!({}));
        test_peer::send_json(
            &mut peer,
            json!({"id": request["id"], "result": {"protocolVersion": "1.3"}}),
        )
        .await;
        assert_eq!(sent.await.unwrap().unwrap().protocol_version, "1.3");
    }
}
