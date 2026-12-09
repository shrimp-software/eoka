use std::path::Path;

use super::Page;
use crate::action::ActionCall;
use crate::error::Error;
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
