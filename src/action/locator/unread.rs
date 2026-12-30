//! What a search could not look at.

use std::sync::Mutex;

use crate::page::{FrameSession, SilentFrames};
use crate::util::LockExt;
use crate::Page;

/// The iframe a search passed over because it hangs, although an earlier search
/// of this page found something in it. A miss then does not tell that the page
/// lacks the element. Of an iframe that never had a match, such as most
/// advertisements, nothing is said: the page can be used without it.
#[derive(Default)]
pub(crate) struct Unread(Mutex<Option<String>>);

impl Unread {
    /// A search of `page` skips `frame`, which hangs.
    pub(super) fn passed_over(&self, page: &Page, frame: &FrameSession) {
        if SilentFrames::is_used(page.session(), frame.session().target_id().as_str()) {
            *self.0.lock_unpoisoned() = Some(frame.info.id.as_str().to_owned());
        }
    }

    /// What to say of it.
    pub(crate) fn frame(&self) -> Option<String> {
        let id = self.0.lock_unpoisoned().clone()?;
        Some(format!(
            "the iframe {id}, where something was found before, does not answer"
        ))
    }
}
