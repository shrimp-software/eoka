//! Typed Chrome identifiers.
//!
//! Chrome names targets, frames, sessions, requests and browser contexts with
//! opaque strings, and DOM nodes with integers. Each kind gets its own type so
//! one cannot be passed where another goes (see [`FrameId`]). Every id
//! serializes as its bare string (or number), so JSON is the same as with
//! plain strings, and converts from `&str`/`String` for ids read elsewhere.

use std::borrow::Borrow;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Declares a string id newtype with its conversions and comparisons.
macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// The id as Chrome spells it.
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// The id as an owned `String`.
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(id: String) -> Self {
                Self(id)
            }
        }

        impl From<&str> for $name {
            fn from(id: &str) -> Self {
                Self(id.to_owned())
            }
        }

        impl From<&String> for $name {
            fn from(id: &String) -> Self {
                Self(id.clone())
            }
        }

        impl From<&$name> for $name {
            fn from(id: &$name) -> Self {
                id.clone()
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl From<&$name> for String {
            fn from(id: &$name) -> Self {
                id.0.clone()
            }
        }

        impl PartialEq<&$name> for $name {
            fn eq(&self, other: &&$name) -> bool {
                self == *other
            }
        }

        impl PartialEq<$name> for String {
            fn eq(&self, other: &$name) -> bool {
                *self == other.0
            }
        }

        impl PartialEq<&$name> for String {
            fn eq(&self, other: &&$name) -> bool {
                *self == other.0
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }

        impl PartialEq<String> for $name {
            fn eq(&self, other: &String) -> bool {
                &self.0 == other
            }
        }

        impl PartialEq<$name> for str {
            fn eq(&self, other: &$name) -> bool {
                self == other.0
            }
        }

        impl PartialEq<$name> for &str {
            fn eq(&self, other: &$name) -> bool {
                *self == other.0
            }
        }

        /// The schema of a plain string, inlined, so schemas read as before.
        #[cfg(feature = "schema")]
        impl schemars::JsonSchema for $name {
            fn inline_schema() -> bool {
                true
            }

            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
                String::json_schema(generator)
            }
        }
    };
}

string_id! {
    /// A CDP target id (`targetId`): a tab, popup, iframe target or worker.
    /// [`Page::target_id`](crate::Page::target_id) and
    /// [`TabInfo::id`](crate::TabInfo::id) return one.
    TargetId
}

string_id! {
    /// A CDP frame id (`frameId`). [`FrameInfo::id`](crate::FrameInfo::id)
    /// returns one; [`LocatorSpec::in_frame`](crate::LocatorSpec::in_frame) and
    /// [`Frame::Id`](crate::Frame::Id) take one. A page's main frame id equals
    /// its target id in Chrome, but the two are different types here:
    /// convert explicitly.
    ///
    /// ```
    /// use eoka::{FrameId, LocatorSpec, TargetId};
    ///
    /// let target = TargetId::from("A1B2");
    /// let spec = LocatorSpec::css("button").in_frame(FrameId::from(target.as_str()));
    /// assert_eq!(spec.frame_id.unwrap(), "A1B2");
    /// ```
    ///
    /// A `TargetId` is not a `FrameId`:
    ///
    /// ```compile_fail
    /// use eoka::{LocatorSpec, TargetId};
    ///
    /// let target = TargetId::from("A1B2");
    /// let _spec = LocatorSpec::css("button").in_frame(target);
    /// ```
    FrameId
}

string_id! {
    /// A CDP session id (`sessionId`), naming one attachment to a target.
    SessionId
}

string_id! {
    /// A CDP network request id (`requestId`), as in
    /// [`CapturedRequest::request_id`](crate::CapturedRequest::request_id).
    RequestId
}

string_id! {
    /// Chrome's download id (`guid`), also the download's staging filename;
    /// see [`DownloadBeginning::guid`](crate::DownloadBeginning::guid).
    DownloadId
}

string_id! {
    /// A CDP browser context id (`browserContextId`); see
    /// [`BrowserContext::id`](crate::BrowserContext::id).
    BrowserContextId
}

/// A Chrome backend DOM node id (`backendNodeId`): stable for a node's
/// lifetime within one document, unlike the per-session frontend `nodeId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BackendNodeId(i64);

impl BackendNodeId {
    /// The id as Chrome numbers it.
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for BackendNodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl From<i64> for BackendNodeId {
    fn from(id: i64) -> Self {
        Self(id)
    }
}

impl From<BackendNodeId> for i64 {
    fn from(id: BackendNodeId) -> Self {
        id.0
    }
}

impl PartialEq<i64> for BackendNodeId {
    fn eq(&self, other: &i64) -> bool {
        self.0 == *other
    }
}

/// The schema of a plain integer, inlined, so schemas read as before.
#[cfg(feature = "schema")]
impl schemars::JsonSchema for BackendNodeId {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "BackendNodeId".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        i64::json_schema(generator)
    }
}

/// A Chrome frontend DOM node id (`nodeId`), valid only in the CDP session
/// that pushed it; prefer [`BackendNodeId`], which stays stable for a node's
/// lifetime within one document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(i32);

impl NodeId {
    /// The id as Chrome numbers it.
    pub const fn get(self) -> i32 {
        self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl From<i32> for NodeId {
    fn from(id: i32) -> Self {
        Self(id)
    }
}

impl From<NodeId> for i32 {
    fn from(id: NodeId) -> Self {
        id.0
    }
}

impl PartialEq<i32> for NodeId {
    fn eq(&self, other: &i32) -> bool {
        self.0 == *other
    }
}

/// The schema of a plain integer, inlined, so schemas read as before.
#[cfg(feature = "schema")]
impl schemars::JsonSchema for NodeId {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "NodeId".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        i32::json_schema(generator)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_serialize_as_their_bare_value() {
        let target = TargetId::from("T1");
        assert_eq!(serde_json::to_string(&target).unwrap(), "\"T1\"");
        let back: TargetId = serde_json::from_str("\"T1\"").unwrap();
        assert_eq!(back, "T1");
        assert_eq!("T1", back);
        assert_eq!(back.to_string(), "T1");
        let node = BackendNodeId::from(42);
        assert_eq!(serde_json::to_string(&node).unwrap(), "42");
        assert_eq!(serde_json::from_str::<BackendNodeId>("42").unwrap(), 42);
    }

    #[test]
    fn ids_look_up_by_str() {
        let mut map = std::collections::HashMap::new();
        map.insert(FrameId::from("F"), 1);
        assert_eq!(map.get("F"), Some(&1));
    }
}
