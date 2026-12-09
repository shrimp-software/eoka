use std::path::Path;

use super::{Element, Page};
use crate::action::ActionCall;
use crate::error::{Error, Result};
use crate::{Action, LocatorSpec};

/// An upload of `files` to `target`; a path that is not UTF-8 fails when awaited.
pub(crate) fn upload_call<P: AsRef<Path>>(
    page: &Page,
    target: LocatorSpec,
    files: impl IntoIterator<Item = P>,
) -> ActionCall {
    let mut paths = Vec::new();
    let mut invalid = None;
    for file in files {
        let file = file.as_ref();
        match file.to_str() {
            Some(path) => paths.push(path.to_owned()),
            None => {
                invalid.get_or_insert_with(|| {
                    Error::invalid_argument(format!(
                        "upload path {} is not valid UTF-8",
                        file.display()
                    ))
                });
            }
        }
    }
    let action = Action::Upload {
        target,
        files: paths,
    };
    match invalid {
        Some(error) => ActionCall::invalid(page, action, error),
        None => ActionCall::new(page, action),
    }
}

impl Page {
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

    /// Whether anything matches `target` now. A miss is `Ok(false)`; a
    /// failure to look (a closed connection, an invalid selector) is an error.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// if page.exists("#cookie-banner").await? {
    ///     page.click("#cookie-banner button").await?;
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn exists(&self, target: impl Into<LocatorSpec>) -> Result<bool> {
        Ok(crate::action::first_element(self, target.into())
            .await?
            .is_some())
    }

    /// Click `target` once: a [`LocatorSpec`] or a selector string (see
    /// [`Page::locator`]). Awaiting proves dispatch only; add
    /// [`ActionCall::expect`] to prove the page reacted.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use eoka::Expectation;
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// page.click("text:Sign in")
    ///     .expect(Expectation::url_contains("/login"))
    ///     .await?;
    /// # Ok(()) }
    /// ```
    pub fn click(&self, target: impl Into<LocatorSpec>) -> ActionCall {
        ActionCall::new(self, Action::click(target))
    }

    /// Fill a form field: click, clear, type, and verify the resulting value.
    ///
    /// Range inputs are assigned through their DOM property rather than text
    /// insertion. The requested value must be finite and satisfy the range's
    /// min/max/step constraints; accepted range values dispatch bubbling
    /// `input` and `change` events.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// page.fill("label:Email", "ada@example.com").await?;
    /// # Ok(()) }
    /// ```
    pub fn fill(&self, target: impl Into<LocatorSpec>, value: impl Into<String>) -> ActionCall {
        ActionCall::new(self, Action::fill(target, value))
    }

    /// Set a file input's files and verify their names and sizes. A path
    /// that is not valid UTF-8 fails when awaited, before anything is sent.
    pub fn upload<P: AsRef<Path>>(
        &self,
        target: impl Into<LocatorSpec>,
        files: impl IntoIterator<Item = P>,
    ) -> ActionCall {
        upload_call(self, target.into(), files)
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
