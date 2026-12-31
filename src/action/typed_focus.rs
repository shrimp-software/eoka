//! Typing to whatever has the focus.

use std::time::Duration;

use tokio::time::Instant;

use super::{dispatch::Dispatch, perform::pause};
use crate::page::{ActionInput, Tab};
use crate::{Error, InputMode, Page, Result};

/// How long a grid gets to open its editor for the first key. A framework may
/// render it a little later, and the next keys would be lost until then.
const EDITOR_WAIT: Duration = Duration::from_secs(1);

/// What has the focus; see `typed_focus.js`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    /// Something that takes text.
    Text,
    /// A cell whose grid opens an editor on the first key.
    Cell,
    /// A cell that says it is read-only.
    ReadOnly,
    /// After a key to a cell: no field, but the key did something.
    Taken,
    Nothing,
}

/// With `typed`, a key went to the cell that the last call found.
async fn focus(page: &Page, typed: bool) -> Result<Focus> {
    // In the isolated world, so a page never sees eoka read its focus.
    const FOCUS: &str = include_str!("typed_focus.js");
    let focus = super::call_in_top_world(page.session(), FOCUS, &[typed.into()]).await?;
    Ok(match focus.as_str() {
        Some("text") => Focus::Text,
        Some("cell") => Focus::Cell,
        Some("readonly") => Focus::ReadOnly,
        Some("taken") => Focus::Taken,
        _ => Focus::Nothing,
    })
}

/// Type `text` to the focus. Text that nothing takes is lost, so reporting that
/// as success would be false. A focused frame may hold the field, so it is
/// allowed.
pub(super) async fn type_text(
    page: &Page,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    text: &str,
    mode: InputMode,
) -> Result<()> {
    let text = &*crate::util::line_feeds(text);
    let mut rest = text;
    let mut until = Instant::now();
    loop {
        match focus(page, false).await? {
            Focus::Text => {
                return input
                    .text(dispatch, rest, mode, Tab::Key, || async { Ok(()) })
                    .await;
            }
            Focus::Cell if mode == InputMode::Bulk => {
                return Err(keys_only());
            }
            Focus::Cell => {}
            Focus::ReadOnly => {
                return Err(Error::input_state("The focused grid cell is read-only"));
            }
            // The grid may give its next cell the focus a little later.
            Focus::Taken | Focus::Nothing if Instant::now() < until => {
                pause().await;
                continue;
            }
            Focus::Taken | Focus::Nothing => {
                return Err(Error::input_state(
                    "No editable element has focus; focus one, or type into a locator",
                ));
            }
        }
        let (cell, next) = split_cell(rest);
        type_over_cell(page, input, dispatch, cell, mode).await?;
        if next.is_empty() {
            return Ok(());
        }
        rest = next;
        until = Instant::now() + EDITOR_WAIT;
    }
}

/// `text` up to and with its first tab, and what follows.
pub(super) fn split_at_tab(text: &str) -> (&str, &str) {
    let end = text.find('\t').map_or(text.len(), |at| at + 1);
    text.split_at_checked(end).unwrap_or((text, ""))
}

/// Type `text`, which follows a Tab key, to where that and each further one
/// moved the focus. A Tab alone passes over what takes no text.
pub(super) async fn type_on(
    page: &Page,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    text: &str,
    mode: InputMode,
) -> Result<()> {
    let mut rest = text;
    while !rest.is_empty() {
        let (part, next) = split_at_tab(rest);
        if part == "\t" {
            input.key(dispatch, "Tab").await?;
        } else {
            type_text(page, input, dispatch, part, mode).await?;
        }
        rest = next;
    }
    Ok(())
}

/// Why text inserted without keys is refused for a grid's cell.
pub(super) fn keys_only() -> Error {
    Error::input_state("Only a key press opens the editor of a grid cell; type key by key")
}

/// The part of `text` that goes to one cell, up to and with the Enter or Tab
/// that leaves it, and what follows.
fn split_cell(text: &str) -> (&str, &str) {
    let end = text.find(['\n', '\t']).map_or(text.len(), |at| at + 1);
    text.split_at_checked(end).unwrap_or((text, ""))
}

/// Type `text` to a cell that has the focus: its first key, and once that has
/// opened the editor, the rest.
async fn type_over_cell(
    page: &Page,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    text: &str,
    mode: InputMode,
) -> Result<()> {
    let mut rest = text.chars();
    let Some(first) = rest.next() else {
        return Ok(());
    };
    let ready = || async { Ok(()) };
    let mut key = [0; 4];
    let key = first.encode_utf8(&mut key);
    input.text(dispatch, key, mode, Tab::Key, ready).await?;
    if matches!(first, '\n' | '\t') {
        return Ok(());
    }
    let until = Instant::now() + EDITOR_WAIT;
    while !matches!(focus(page, true).await?, Focus::Text | Focus::Taken) {
        if Instant::now() >= until {
            return Err(Error::input_state(
                "The focused grid cell took no text: its first key opened no editor, so the rest was not typed",
            ));
        }
        pause().await;
    }
    input
        .text(dispatch, rest.as_str(), mode, Tab::Key, ready)
        .await
}

#[cfg(test)]
mod tests {
    use super::{split_at_tab, split_cell};

    #[test]
    fn text_is_split_after_each_key_that_leaves_a_cell() {
        assert_eq!(split_cell("12\t34\n5"), ("12\t", "34\n5"));
        assert_eq!(split_cell("34\n5"), ("34\n", "5"));
        assert_eq!(split_cell("5"), ("5", ""));
        assert_eq!(split_cell("\té"), ("\t", "é"));
        assert_eq!(split_cell(""), ("", ""));
    }

    #[test]
    fn text_is_split_after_a_tab() {
        assert_eq!(split_at_tab("é\n1\t2\t3"), ("é\n1\t", "2\t3"));
        assert_eq!(split_at_tab("\t3"), ("\t", "3"));
        assert_eq!(split_at_tab("3"), ("3", ""));
    }
}
