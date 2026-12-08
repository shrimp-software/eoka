use super::{Element, Page};
use crate::action::ActionCall;
use crate::error::{Error, Result};
use crate::{Action, LocatorSpec};

impl Page {
    /// Drag horizontally from the selected element's center.
    /// For explicit cancellation cleanup, retain a [`crate::stealth::Human`] helper.
    pub fn human_drag(&self, target: impl Into<LocatorSpec>, dx: f64) -> ActionCall {
        ActionCall::new(
            self,
            Action::Drag {
                target: target.into(),
                dx,
                dy: 0.0,
            },
        )
    }

    /// Find the first element matching `target` (a [`LocatorSpec`] or a
    /// selector string, see [`Page::locator`]), in document order. Several
    /// matches are not an error.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// let heading = page.find("h1").await?;
    /// println!("{}", heading.text().await?);
    /// # Ok(()) }
    /// ```
    pub async fn find(&self, target: impl Into<LocatorSpec>) -> Result<Element> {
        let spec = target.into();
        crate::action::first_element(self, spec.clone())
            .await?
            .ok_or_else(|| Error::element_not_found(spec.to_string()))
    }

    /// Find all elements matching `target`, in document order.
    pub async fn find_all(&self, target: impl Into<LocatorSpec>) -> Result<Vec<Element>> {
        crate::action::all_elements(self, &target.into()).await
    }

    /// Check if an element exists
    #[must_use = "returns true if element exists"]
    pub async fn exists(&self, target: impl Into<LocatorSpec>) -> bool {
        self.find(target).await.is_ok()
    }

    /// Find the first element whose text contains `text` (case-insensitive).
    ///
    /// Interactive elements (a, button, input) win over static ones; among
    /// static elements the innermost match is returned, never a container
    /// that merely includes the text. Matching is the same as
    /// a `text:` locator, but several matches are not an error.
    pub async fn find_by_text(&self, text: &str) -> Result<Element> {
        crate::action::first_element(self, LocatorSpec::text(text))
            .await?
            .ok_or_else(|| Error::element_not_found(format!("text: {text}")))
    }

    /// Click `target` once: a [`LocatorSpec`] or a selector string (see
    /// [`Page::locator`]). Awaiting proves dispatch only; add
    /// [`ActionCall::expect`] to prove the page reacted.
    pub fn click(&self, target: impl Into<LocatorSpec>) -> ActionCall {
        ActionCall::new(self, Action::click(target))
    }

    /// Focus `target` and type `text` without clearing it. Awaiting proves
    /// dispatch only; see [`ActionCall`].
    pub fn type_into(&self, target: impl Into<LocatorSpec>, text: impl Into<String>) -> ActionCall {
        ActionCall::new(self, Action::type_text(target, text))
    }

    /// Fill a form field: click, clear, type, and verify the resulting value.
    ///
    /// Range inputs are assigned through their DOM property rather than text
    /// insertion. The requested value must be finite and satisfy the range's
    /// min/max/step constraints; accepted range values dispatch bubbling
    /// `input` and `change` events.
    pub fn fill(&self, target: impl Into<LocatorSpec>, value: impl Into<String>) -> ActionCall {
        ActionCall::new(self, Action::fill(target, value))
    }

    /// Set a file input's files and verify their names and sizes.
    pub fn upload<P: Into<String>>(
        &self,
        target: impl Into<LocatorSpec>,
        files: impl IntoIterator<Item = P>,
    ) -> ActionCall {
        ActionCall::new(
            self,
            Action::Upload {
                target: target.into(),
                files: files.into_iter().map(Into::into).collect(),
            },
        )
    }

    /// Select the options with these values and verify the selection. Use
    /// [`Locator::select_by_label`](crate::Locator::select_by_label) to
    /// select by visible text.
    pub fn select<V: Into<String>>(
        &self,
        target: impl Into<LocatorSpec>,
        values: impl IntoIterator<Item = V>,
    ) -> ActionCall {
        ActionCall::new(self, Action::select(target, values))
    }

    /// Hover over `target` (for revealing menus) and verify hover.
    pub fn hover(&self, target: impl Into<LocatorSpec>) -> ActionCall {
        ActionCall::new(self, Action::hover(target))
    }
}
