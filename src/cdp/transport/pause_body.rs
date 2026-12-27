//! Dropping upload bodies from Fetch pauses nobody reads.
//!
//! Proxy credentials keep Fetch on for a page's whole life, and Chrome then
//! sends every request to eoka with its body, twice: as text and as base64.
//! No CDP option leaves the body out, and turning Fetch off is not safe: a
//! proxy that asks for its login once more suspends the request forever.
//! eoka continues such a pause unmodified, so it needs only the ids around
//! the body.

/// Frames up to this size are parsed whole, as every other message is.
pub(super) const LARGE_FRAME: usize = 1024 * 1024;

/// Copies one `Fetch.requestPaused` or `Fetch.authRequired` frame, given in
/// chunks, with `null` for the request's body. Chrome never sends a `null`
/// body, so [`is_dropped`] tells such a pause from one without a body.
#[derive(Default)]
pub(super) struct BodyFilter {
    kept: Vec<u8>,
    /// Open objects and arrays around the next kept byte.
    depth: usize,
    /// Inside a string, kept or skipped.
    string: bool,
    /// The byte before was a backslash inside a string.
    escaped: bool,
    /// Where the last kept string starts.
    last_string: usize,
    /// Skipping a body, with this many of its own brackets open.
    skipping: Option<usize>,
}

/// How deep the members of `params.request` are.
const REQUEST_MEMBERS: usize = 3;

impl BodyFilter {
    pub(super) fn feed(&mut self, mut bytes: &[u8]) {
        while let Some((&byte, rest)) = bytes.split_first() {
            if self.string && !self.escaped {
                let plain = bytes.iter().position(|byte| matches!(byte, b'"' | b'\\'));
                let (text, after) = bytes.split_at(plain.unwrap_or(bytes.len()));
                if !text.is_empty() {
                    if self.skipping.is_none() {
                        self.kept.extend_from_slice(text);
                    }
                    bytes = after;
                    continue;
                }
            }
            if self.string {
                self.string_byte(byte);
            } else {
                self.structure_byte(byte);
            }
            bytes = rest;
        }
    }

    /// How much of the frame has been kept.
    #[cfg(unix)]
    pub(super) fn len(&self) -> usize {
        self.kept.len()
    }

    pub(super) fn finish(self) -> Vec<u8> {
        self.kept
    }

    fn string_byte(&mut self, byte: u8) {
        if self.escaped {
            self.escaped = false;
        } else if byte == b'\\' {
            self.escaped = true;
        } else {
            self.string = false;
        }
        match self.skipping {
            None => self.kept.push(byte),
            Some(0) if !self.string => self.skipping = None,
            Some(_) => {}
        }
    }

    fn structure_byte(&mut self, byte: u8) {
        if let Some(open) = self.skipping {
            match byte {
                b'"' => self.string = true,
                b'[' | b'{' => self.skipping = Some(open + 1),
                // The end of a body that was a bare word.
                b',' | b'}' if open == 0 => {
                    self.skipping = None;
                    self.structure_byte(byte);
                }
                b']' | b'}' => self.skipping = Some(open - 1).filter(|open| *open > 0),
                _ => {}
            }
            return;
        }
        match byte {
            b'"' => {
                self.string = true;
                self.last_string = self.kept.len();
            }
            b'{' | b'[' => self.depth += 1,
            b'}' | b']' => self.depth = self.depth.saturating_sub(1),
            b':' if self.depth == REQUEST_MEMBERS
                && matches!(
                    self.kept.get(self.last_string..),
                    Some(br#""postData""# | br#""postDataEntries""#)
                ) =>
            {
                self.kept.extend_from_slice(b":null");
                self.skipping = Some(0);
                return;
            }
            _ => {}
        }
        self.kept.push(byte);
    }
}

/// Whether a [`BodyFilter`] dropped this pause's body.
pub(super) fn is_dropped(params: &serde_json::Value) -> bool {
    params.get("request").is_some_and(|request| {
        ["postData", "postDataEntries"]
            .iter()
            .any(|body| request.get(body).is_some_and(serde_json::Value::is_null))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn filtered(text: &str, chunk: usize) -> String {
        let mut filter = BodyFilter::default();
        for part in text.as_bytes().chunks(chunk) {
            filter.feed(part);
        }
        String::from_utf8(filter.finish()).unwrap()
    }

    /// Whatever the body holds and wherever the chunks end, only the body goes.
    #[test]
    fn only_the_body_is_dropped_at_any_chunk_boundary() {
        let bodies = [
            r#""plain""#,
            r#""""#,
            r#""quotes \" \\\" and \\""#,
            r#""\"},\"requestId\":\"decoy\",\"sessionId\":\"decoy\"""#,
            r#""ill-formed \uD800 \u00 λ 🦀 ]}{[""#,
            "null",
        ];
        let entries = [
            "[]",
            r#"[{"bytes":"YWFh"},{"bytes":"]}\"\\"}]"#,
            r#"[{"bytes":[{"a":"b"}]},{}]"#,
        ];
        for body in bodies {
            for entries in entries {
                let frame = |body: &str, entries: &str| {
                    format!(
                        r#"{{"method":"Fetch.requestPaused","params":{{"requestId":"id","request":{{"url":"http://a/?\"postData\":","headers":{{"postData":"header","X":"\\"}},"postData":{body},"hasPostData":true,"postDataEntries":{entries},"z":[1,2]}},"frameId":"f"}},"sessionId":"s"}}"#
                    )
                };
                let text = frame(body, entries);
                for chunk in 1..=text.len() {
                    let kept = filtered(&text, chunk);
                    assert_eq!(kept, frame("null", "null"), "{chunk}: {text}");
                }
            }
        }
    }

    #[test]
    fn a_dropped_body_differs_from_a_missing_one() {
        let pause = |request: Value| is_dropped(&json!({"requestId":"id","request":request}));
        assert!(pause(json!({"postData":null})));
        assert!(pause(json!({"postDataEntries":null})));
        assert!(!pause(json!({"hasPostData":true})));
        assert!(!pause(json!({"postData":""})));
        assert!(!is_dropped(&json!({"requestId":"id"})));
    }
}
