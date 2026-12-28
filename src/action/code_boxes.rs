//! Typing a one-time code into several boxes of one character each: the page
//! moves the focus to the next box after every character, and the typing
//! follows it there. It follows nowhere else: only from a box that holds just
//! the character typed into it, to the empty box after it in the same row.

use super::{locator::Node, perform};
use crate::{util::LockExt, Error, ErrorCode, Result};
use serde_json::{json, Value};
use std::{sync::Mutex, time::Duration};
use tokio::time::Instant;

/// `input_target.js` is the connected/focused/editable part of
/// `properties.js`, without the layout reads that would force a layout per
/// character.
const TARGET: &str = include_str!("input_target.js");
const FOLLOW: &str = concat!(
    "function(typed,followed){",
    include_str!("box_row.js"),
    "return ",
    include_str!("code_boxes.js"),
    "(this,",
    include_str!("input_target.js"),
    ",typed,followed)}"
);
/// What the `count` boxes from this one on hold together.
const HELD: &str = concat!(
    "function(count){",
    include_str!("box_row.js"),
    "const row=boxRow(this,count-1);if(!row)return null;const at=row.indexOf(this);",
    "return row.slice(at,at+count).map(box=>box.value).join('')}"
);

/// How long a full box may keep the focus before the page counts as one that
/// does not move it.
const FOCUS_MOVE: Duration = Duration::from_millis(300);

/// The input that typing into `node` goes to.
pub(super) struct Boxes<'a> {
    node: &'a Node,
    text: Vec<char>,
    at: Mutex<At>,
}

#[derive(Clone, Default)]
struct At {
    /// The box the focus moved to: `None` while it is still the node.
    followed: Option<String>,
    /// Characters typed, in all and into the current box.
    typed: usize,
    here: usize,
}

impl<'a> Boxes<'a> {
    pub(super) fn new(node: &'a Node, text: &str) -> Self {
        Self {
            node,
            text: text.chars().collect(),
            at: Mutex::default(),
        }
    }

    /// Whether the focus moved on from the node, and typing with it.
    pub(super) fn followed(&self) -> bool {
        self.at.lock_unpoisoned().followed.is_some()
    }

    /// Checked before every character: the input has the focus and takes text.
    pub(super) async fn ready(&self) -> Result<()> {
        let mut at = self.at.lock_unpoisoned().clone();
        let last = at.typed.checked_sub(1).and_then(|i| self.text.get(i));
        match last {
            Some(last) if at.here == 1 => {
                if let Some(next) = self.after(&at, *last).await? {
                    at.followed = Some(next);
                    at.here = 0;
                }
            }
            _ => {
                let object = at.followed.as_ref().unwrap_or(&self.node.object);
                let ready = self.node.call_at(object, TARGET, vec![]).await;
                if ready.map_err(replaced)?["value"] != true {
                    return Err(lost());
                }
            }
        }
        at.typed += 1;
        at.here += 1;
        *self.at.lock_unpoisoned() = at;
        Ok(())
    }

    /// The box the page moved to after `typed` went into the current one, or
    /// `None` if typing goes on where it is.
    async fn after(&self, at: &At, typed: char) -> Result<Option<String>> {
        let object = at.followed.as_ref().unwrap_or(&self.node.object);
        let moved = at.followed.is_some();
        let until = Instant::now() + FOCUS_MOVE;
        loop {
            let args = vec![json!(typed.to_string()), json!(moved)];
            let answer = self.node.call_at(object, FOLLOW, args).await;
            let answer = answer.map_err(replaced)?;
            if let Some(next) = answer["objectId"].as_str() {
                return Ok(Some(next.into()));
            }
            match &answer["value"] {
                Value::Bool(true) => return Ok(None),
                Value::String(_) if Instant::now() < until => perform::pause().await,
                Value::String(_) if !moved => return Ok(None),
                _ => return Err(lost()),
            }
        }
    }
}

/// What the row of `count` boxes that starts with `node` holds, if it is still
/// there.
pub(super) async fn held(node: &Node, count: usize) -> Result<Value> {
    let held = node.call(HELD, vec![json!(count)]).await;
    held.map_err(|error| perform::document_replaced(error, "after dispatch"))
}

fn replaced(error: Error) -> Error {
    perform::document_replaced(error, "during input")
}

fn lost() -> Error {
    Error::coded(
        ErrorCode::ActionabilityChanged,
        "input target detached, lost focus or became readonly",
    )
}
