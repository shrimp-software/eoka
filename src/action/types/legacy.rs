//! Rewrites an action written for eoka 0.26 or earlier into today's form
//! before it is deserialized, so saved scripts and older clients keep working.

use serde_json::{json, Map, Value};

/// Rewrite an old kind or field in place; anything else is left for the
/// derived deserializer to accept or refuse.
pub(super) fn upgrade(value: &mut Value) {
    let Some(action) = value.as_object_mut() else {
        return;
    };
    let kind = action
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match kind.as_deref() {
        Some("back") => history(action, -1),
        Some("forward") => history(action, 1),
        Some("reload") => history(action, 0),
        Some("select_option") => select(action, "value", "value_or_label"),
        Some("select_text") => select(action, "text", "label"),
        Some("insert_text") => {
            action.insert("kind".into(), json!("type"));
        }
        Some("navigate_with_headers") => {
            action.insert("kind".into(), json!("navigate"));
        }
        Some("click" | "hover") => {
            if let Some(human) = action.remove("human") {
                if human == true {
                    action.insert("pace".into(), json!("human"));
                }
            }
            if let Some(double) = action.remove("double") {
                if double == true {
                    action.insert("count".into(), json!("double"));
                }
            }
        }
        _ => {}
    }
}

fn history(action: &mut Map<String, Value>, delta: i32) {
    action.insert("kind".into(), json!("history"));
    action.insert("delta".into(), json!(delta));
}

fn select(action: &mut Map<String, Value>, field: &str, by: &str) {
    action.insert("kind".into(), json!("select"));
    if let Some(option) = action.remove(field) {
        action.insert("values".into(), json!([option]));
    }
    action.insert("by".into(), json!(by));
}
