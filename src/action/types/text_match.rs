//! [`TextMatch`]: how locator and expectation text is compared.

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

/// A module for serde's `with` that writes a two-variant enum as a bool, and
/// whose `default` is the value a missing flag means.
macro_rules! bool_flag {
    (
        $(#[$doc:meta])*
        $name:ident: $type:ident {
            true => $yes:ident, false => $no:ident, missing => $missing:ident $(,)?
        }
    ) => {
        $(#[$doc])*
        pub(super) mod $name {
            use super::$type;
            use serde::{Deserialize, Deserializer, Serializer};

            pub(in crate::action::types) fn default() -> $type {
                $type::$missing
            }

            pub(in crate::action::types) fn serialize<S: Serializer>(
                value: &$type,
                serializer: S,
            ) -> Result<S::Ok, S::Error> {
                serializer.serialize_bool(*value == $type::$yes)
            }

            pub(in crate::action::types) fn deserialize<'de, D: Deserializer<'de>>(
                deserializer: D,
            ) -> Result<$type, D::Error> {
                Ok(if bool::deserialize(deserializer)? {
                    $type::$yes
                } else {
                    $type::$no
                })
            }
        }
    };
}
pub(super) use bool_flag;

bool_flag! {
    /// The `exact: bool` wire form of locator queries (missing: [`TextMatch::Contains`]).
    exact_flag: TextMatch { true => Exact, false => Contains, missing => Contains }
}

bool_flag! {
    /// The `contains: bool` wire form of expectations (missing: [`TextMatch::Exact`]).
    contains_flag: TextMatch { true => Contains, false => Exact, missing => Exact }
}
