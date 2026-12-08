//! [`TextMatch`]: how locator and expectation text is compared.

use serde::{Deserialize, Deserializer, Serializer};

/// How text is compared with an element's text, accessible name or label,
/// or with the page URL.
///
/// On the wire (JSON) locators keep their `exact` flag and expectations their
/// `contains` flag, so serialized actions read the same as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextMatch {
    /// The value appears inside the text. Locators compare case-insensitively;
    /// expectations compare with case.
    Contains,
    /// The whole trimmed text equals the value, with case.
    Exact,
}

/// The `exact: bool` wire form of locator queries (missing: [`TextMatch::Contains`]).
pub(super) mod exact_flag {
    use super::{Deserialize, Deserializer, Serializer, TextMatch};

    pub(in crate::action::types) fn default() -> TextMatch {
        TextMatch::Contains
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's `with` passes the field by reference"
    )]
    pub(in crate::action::types) fn serialize<S: Serializer>(
        matching: &TextMatch,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(*matching == TextMatch::Exact)
    }

    pub(in crate::action::types) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<TextMatch, D::Error> {
        Ok(if bool::deserialize(deserializer)? {
            TextMatch::Exact
        } else {
            TextMatch::Contains
        })
    }
}

/// The `contains: bool` wire form of expectations (missing: [`TextMatch::Exact`]).
pub(super) mod contains_flag {
    use super::{Deserialize, Deserializer, Serializer, TextMatch};

    pub(in crate::action::types) fn default() -> TextMatch {
        TextMatch::Exact
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's `with` passes the field by reference"
    )]
    pub(in crate::action::types) fn serialize<S: Serializer>(
        matching: &TextMatch,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(*matching == TextMatch::Contains)
    }

    pub(in crate::action::types) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<TextMatch, D::Error> {
        Ok(if bool::deserialize(deserializer)? {
            TextMatch::Contains
        } else {
            TextMatch::Exact
        })
    }
}
