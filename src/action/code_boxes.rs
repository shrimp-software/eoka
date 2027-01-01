//! Typing a one-time code into several boxes of one character each: the page
//! moves the focus to the next box after every character, and the typing
//! follows it there. It follows nowhere else: only from a box that holds just
//! the character typed into it, to the empty box after it in the same row.

use super::{dispatch::Dispatch, locator::Node, perform};
use crate::{
    page::{ActionInput, Typist},
    util::LockExt,
    Error, ErrorCode, Page, Result,
};
use serde_json::{json, Value};
use std::{sync::Mutex, time::Duration};
use tokio::time::Instant;

/// See `code_boxes.js`, and `stray_key.js` for the `key` of the next character.
const FOLLOW: &str = concat!(
    "function(typed,followed,key,nth){",
    include_str!("focus.js"),
    include_str!("stray_key.js"),
    include_str!("box_row.js"),
    "const next=",
    include_str!("code_boxes.js"),
    "(this,",
    include_str!("input_target.js"),
    ",typed,followed);",
    "watchKey(this,next===true?key:null,false,nth);return next}"
);
/// `TAKES_TEXT`, and how many trusted key releases the document's window has
/// seen, which no page can tell was asked. With `key`, the key of the next
/// character, it also watches over that, see `stray_key.js`, which `underWay`
/// is for too: the keys of the character before may still be on their way.
const TAKES_TEXT: &str = concat!(
    "function(key,underWay,nth){",
    include_str!("focus.js"),
    include_str!("stray_key.js"),
    "const takes=(",
    include_str!("input_target.js"),
    ").call(this);watchKey(this,takes===false?null:key,underWay,nth);",
    "return JSON.stringify([takes,performance.eventCounts?.get('keyup')??null])}"
);
/// Ends the watch over a key that was not sent: that of character `typed` or
/// one after it. Left alone, it would take the next press of that key, even one
/// that is meant for another element.
const UNWATCH: &str =
    "function(typed){if(globalThis.eokaKey?.nth>=typed)globalThis.eokaKey.stop()}";
/// What the `count` boxes from this one on hold together.
const HELD: &str = concat!(
    "function(count){",
    include_str!("box_row.js"),
    "const row=boxRow(this,count-1);if(!row)return null;const at=row.indexOf(this);",
    "return row.slice(at,at+count).map(box=>box.value).join('')}"
);

/// Focuses the last box after this one that holds something, with its content
/// selected. Answers where it is in the row and what `focus.js` says of it, or
/// null if there is none or this is no row that takes `count` characters.
const LAST_FULL: &str = concat!(
    "function(count){",
    include_str!("focus.js"),
    include_str!("box_row.js"),
    "const row=boxRow(this,count-1)??[],here=row.indexOf(this);",
    // Of a crossword, only what the text covers.
    "const boxes=row.length>16?row.slice(0,here+count):row;",
    "const at=boxes.findLastIndex(box=>box.value!=='');",
    "if(at<=here)return null;",
    "row[at].focus({preventScroll:true});row[at].select();",
    "return [at,focused(row[at])]}"
);

/// How long a full box may keep the focus before the page counts as one that
/// does not move it.
const FOCUS_MOVE: Duration = Duration::from_millis(300);

/// The input that typing into `node` goes to.
pub(super) struct Boxes<'a> {
    pub(super) page: &'a Page,
    pub(super) node: &'a Node,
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
    /// The text goes in without keys.
    keyless: bool,
    /// Key releases the last look saw.
    keyups: Option<u64>,
    /// What a look since the last character found, for the next one.
    ahead: Option<Value>,
}

impl<'a> Boxes<'a> {
    pub(super) fn new(page: &'a Page, node: &'a Node, text: &str) -> Self {
        Self {
            page,
            node,
            text: text.chars().collect(),
            at: Mutex::default(),
        }
    }

    /// The text goes in at once: there is no key to watch over, and a watch
    /// would take the next press that is meant for another element.
    pub(super) fn without_keys(&self) {
        self.at.lock_unpoisoned().keyless = true;
    }

    /// Whether the focus moved on from the node, and typing with it.
    pub(super) fn followed(&self) -> bool {
        self.at.lock_unpoisoned().followed.is_some()
    }

    /// Whether no character was typed: the first check has not passed.
    pub(super) fn untouched(&self) -> bool {
        self.at.lock_unpoisoned().typed == 0
    }

    async fn check(&self) -> Result<()> {
        let mut at = self.at.lock_unpoisoned().clone();
        if at.ahead.is_none() {
            // Older than the last character's keys.
            at.keyups = None;
        }
        let last = at.typed.checked_sub(1).and_then(|i| self.text.get(i));
        let row = at.here == 1;
        if let Some(last) = last.filter(|_| row) {
            if let Some(next) = self.after(&at, *last).await? {
                at.followed = Some(next);
                at.here = 0;
            }
        }
        // `after` saw the focus inside the document; in a frame, the pages
        // around it have a say too.
        if last.is_none() || !row || self.node.frame_id.is_some() {
            self.takes_text(&mut at).await?;
        }
        at.typed += 1;
        at.here += 1;
        *self.at.lock_unpoisoned() = at;
        Ok(())
    }

    /// The key of the next character, for a page so far away that the focus may
    /// move while that key is under way.
    fn next_key(&self, at: &At) -> Value {
        if at.keyless || self.node.session.transport().distance().is_none() {
            return Value::Null;
        }
        match self.text.get(at.typed) {
            Some('\n') => json!("Enter"),
            // It may go in without a key.
            None | Some('\t') => Value::Null,
            Some(ch) => json!(ch.to_string()),
        }
    }

    /// What `focus.js` answers for the current box, and the key releases seen.
    /// `under_way` says that the last character's keys may not have come yet.
    async fn look(&self, at: &At, under_way: bool) -> Result<(Value, Option<u64>)> {
        let object = at.followed.as_ref().unwrap_or(&self.node.object);
        let answer = self
            .node
            .call_at(
                object,
                TAKES_TEXT,
                vec![self.next_key(at), json!(under_way), json!(at.typed)],
            )
            .await?;
        Ok(serde_json::from_str(
            answer["value"].as_str().unwrap_or_default(),
        )?)
    }

    async fn takes_text(&self, at: &mut At) -> Result<()> {
        let ready = async {
            let focused = if let Some(focused) = at.ahead.take() {
                focused
            } else {
                let (focused, keyups) = self.look(at, false).await?;
                at.keyups = keyups;
                focused
            };
            match at.followed {
                Some(_) => self.node.has_focus(self.page, &focused).await,
                None => perform::kept_focus(self.page, self.node, focused).await,
            }
        };
        if ready.await.map_err(replaced)? {
            return Ok(());
        }
        Err(lost())
    }

    /// The box the page moved to after `typed` went into the current one, or
    /// `None` if typing goes on where it is.
    async fn after(&self, at: &At, typed: char) -> Result<Option<String>> {
        let object = at.followed.as_ref().unwrap_or(&self.node.object);
        let moved = at.followed.is_some();
        let until = Instant::now() + FOCUS_MOVE;
        loop {
            let args = vec![
                json!(typed.to_string()),
                json!(moved),
                self.next_key(at),
                json!(at.typed),
            ];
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

/// Typing that failed or was given up sends no more keys to watch over.
impl Drop for Boxes<'_> {
    fn drop(&mut self) {
        let At { typed, keyless, .. } = *self.at.lock_unpoisoned();
        let session = &self.node.session;
        if keyless || typed >= self.text.len() || session.transport().distance().is_none() {
            return;
        }
        let call = json!({
            "objectId": self.node.object,
            "functionDeclaration": UNWATCH,
            "arguments": [{"value": typed}],
            "silent": true,
        });
        let session = session.clone();
        crate::util::spawn_started(async move {
            let ended: Result<Value> = session.send("Runtime.callFunctionOn", &call).await;
            if let Err(error) = ended {
                tracing::debug!("could not end the watch over a key: {error}");
            }
        });
    }
}

impl Typist for &Boxes<'_> {
    /// The input has the focus and takes text.
    async fn ready(&self) -> Result<()> {
        self.check().await
    }

    async fn look_ahead(&self, keyups: u32) {
        let at = self.at.lock_unpoisoned().clone();
        // After its first character, a box may hand the focus on.
        let Some(before) = at.keyups.filter(|_| at.here > 1) else {
            return;
        };
        // An error, too, is left to the look that comes without it.
        let Ok((focused, Some(seen))) = self.look(&at, true).await else {
            return;
        };
        // The keys and the look go to the page by different ways.
        if seen >= before + u64::from(keyups) {
            let mut at = self.at.lock_unpoisoned();
            at.keyups = Some(seen);
            at.ahead = Some(focused);
        }
    }
}

/// Empties the boxes after `node`, the last one first, if `text` goes into a row
/// of them: typing does not follow the focus into a full box. They are emptied
/// before the first character, since a page may take full boxes for a code.
pub(super) async fn empty(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    text: &str,
) -> Result<()> {
    let args = vec![json!(text.chars().count())];
    let mut last = None;
    loop {
        let full = perform::mutation(node, dispatch, LAST_FULL, args.clone(), true).await?;
        let at = full[0].as_u64();
        // One that stays full stops the typing.
        if at.is_none() || at == last || !node.has_focus(page, &full[1]).await? {
            return Ok(());
        }
        input.key(dispatch, "Delete").await?;
        last = at;
    }
}

/// What the row of `count` boxes that starts with `node` holds, if it is still
/// there.
pub(super) async fn held(node: &Node, count: usize) -> Result<Value> {
    node.call(HELD, vec![json!(count)]).await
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
