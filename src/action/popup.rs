//! Picking an option far down an open native drop-down: type part of a label,
//! as a person does, instead of pressing one arrow key per option. Each arrow
//! costs Chrome more the longer the list, up to 30ms at 5,000 options.
//!
//! What typing lands on is foretold, not known (a stall of a second makes
//! Chrome forget the letters before it), so the option the closed control
//! previews is read back, and Enter goes out only once it is the right one.
//! The page sees none of the keys that go to an open popup.

use super::{dispatch::Dispatch, locator::Node};
use crate::{page::ActionInput, Result};
use serde_json::{json, Value};

/// The [`Way`] to the option with the given key; see `popup_route.js`.
const WAY: &str = concat!(
    "function(key){",
    include_str!("option_key.js"),
    "return (",
    include_str!("popup_route.js"),
    ").call(this,key)}"
);

/// Whether the target's popup is open.
pub(super) async fn is_open(node: &Node) -> Result<bool> {
    let open = "function(){return this.matches(':open')}";
    Ok(node.call(open, vec![]).await? == true)
}

/// How an open drop-down gets from its current option to another.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Way {
    /// Arrow presses, one per option (negative: up).
    pub(super) steps: i64,
    /// Arrow presses from the first option.
    from_home: i64,
    /// Arrow presses from the last option.
    from_end: i64,
    /// The option's label.
    label: String,
    /// The keys to press instead if the option is far.
    pub(super) route: Option<Keys>,
}

#[derive(serde::Deserialize)]
pub(super) struct Keys {
    anchor: Option<String>,
    typed: String,
    /// The label typing lands on.
    landing: Option<String>,
    arrows: i64,
    /// The label of the option to start from.
    current: String,
}

impl Way {
    /// The way to the option with this key; see `popup_route.js`.
    pub(super) async fn find(node: &Node, key: &str) -> Result<Option<Self>> {
        let way = node.call(WAY, vec![json!(key)]).await?;
        Ok(serde_json::from_value(way)?)
    }
}

/// A long way planned before the drop-down opens.
pub(super) struct Route<'a> {
    node: &'a Node,
    value: &'a str,
    label: String,
    keys: Keys,
    /// The shadow root Chrome gives the `<select>`, which holds the label of
    /// the option its popup is on.
    shadow: i64,
}

impl<'a> Route<'a> {
    /// The route of `way`, which leads to `value`: `None` if it is short, or
    /// if the option the popup is on cannot be read back.
    pub(super) async fn new(node: &'a Node, value: &'a str, way: Way) -> Option<Self> {
        let keys = way.route?;
        let select = json!({"objectId":node.object,"depth":0,"pierce":true});
        let described: Value = node.session.send("DOM.describeNode", &select).await.ok()?;
        let shadow = described["node"]["shadowRoots"][0]["backendNodeId"].as_i64()?;
        let route = Self {
            node,
            value,
            label: way.label,
            keys,
            shadow,
        };
        let readable = route.shows(&route.keys.current).await.ok()?;
        readable.then_some(route)
    }

    /// Whether the control shows `label`.
    async fn shows(&self, label: &str) -> Result<bool> {
        let shadow: Value = self
            .node
            .session
            .send("DOM.getOuterHTML", &json!({"backendNodeId":self.shadow}))
            .await?;
        Ok(shadow["outerHTML"]
            .as_str()
            .and_then(shown_label)
            .as_deref()
            == Some(label))
    }

    /// Press keys in the open popup and tell whether it is then on `label`.
    async fn press(
        &self,
        input: &mut ActionInput,
        dispatch: &Dispatch,
        (anchor, typed, arrows): (Option<&str>, &str, i64),
        label: &str,
    ) -> Result<bool> {
        input.popup_keys(dispatch, anchor, typed, arrows).await?;
        self.shows(label).await
    }

    /// Bring the open popup to the option, so that Enter picks it. False if
    /// the page keeps changing the options, or closed the popup.
    pub(super) async fn follow(
        &self,
        input: &mut ActionInput,
        dispatch: &Dispatch,
    ) -> Result<bool> {
        let keys = &self.keys;
        let anchor = keys.anchor.as_deref();
        let there = match &keys.landing {
            None => {
                let direct = (anchor, "", keys.arrows);
                self.press(input, dispatch, direct, &self.label).await?
            }
            Some(landing) => {
                let typed = (anchor, keys.typed.as_str(), 0);
                let rest = (None, "", keys.arrows);
                self.press(input, dispatch, typed, landing).await?
                    && (keys.arrows == 0 || self.press(input, dispatch, rest, &self.label).await?)
            }
        };
        if there || self.walk(input, dispatch, self.value).await? {
            return Ok(true);
        }
        // Closing a popup picks the option it is on, even with Escape, so
        // leave it on the one picked before if that can still be found. Left
        // open, it would undo the caller's assignment later.
        let before = self.node.properties().await?["value"].clone();
        if let Some(before) = before.as_str() {
            self.walk(input, dispatch, before).await?;
        }
        if is_open(self.node).await? {
            input.key(dispatch, "Escape").await?;
        }
        Ok(false)
    }

    /// Walk the open popup to the option valued `value` from the first or last
    /// option, where the way is certain whatever it is on now.
    async fn walk(
        &self,
        input: &mut ActionInput,
        dispatch: &Dispatch,
        value: &str,
    ) -> Result<bool> {
        let Some(way) = Way::find(self.node, value).await? else {
            return Ok(false);
        };
        // Keys sent to a closed drop-down would change its value.
        if !is_open(self.node).await? {
            return Ok(false);
        }
        let keys = if way.from_home <= -way.from_end {
            (Some("Home"), "", way.from_home)
        } else {
            (Some("End"), "", way.from_end)
        };
        self.press(input, dispatch, keys, &way.label).await
    }
}

/// The label in the markup of a `<select>`'s own shadow root, with each run of
/// whitespace as one space.
fn shown_label(html: &str) -> Option<String> {
    let (tag, rest) = html.split_once('>')?;
    if !tag.contains("-internal-select-inner-element") {
        return None;
    }
    let label = rest
        .split_once('<')?
        .0
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    Some(label.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::shown_label;

    #[test]
    fn the_shown_label_is_read_from_chromes_markup() {
        let html = |label: &str| {
            format!("<div aria-hidden=\"true\" pseudo=\"-internal-select-inner-element\">{label}</div><slot></slot>")
        };
        assert_eq!(
            shown_label(&html("&nbsp;&nbsp;A &amp;lt;  B&nbsp;&lt;b&gt; ")).as_deref(),
            Some("A &lt; B <b>")
        );
        assert_eq!(shown_label(&html("")).as_deref(), Some(""));
        assert_eq!(shown_label("<slot></slot>Label<i>"), None);
        assert_eq!(shown_label(""), None);
    }
}
