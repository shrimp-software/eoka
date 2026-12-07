//! The one-line locator grammar: `css:#id`, `text:Save`, `role:button:Save`,
//! `label:Email`, `placeholder:Search` and `id:login`.
//!
//! Every surface that takes a target as a string (eoka-tools' CLI, MCP, SDKs
//! and YAML runner, and serialized expectations) parses it here, so the forms
//! mean the same thing everywhere. A string without a prefix is refused
//! rather than guessed: `#save` could be CSS or the text "#save".

use std::{fmt, str::FromStr};

use serde::{
    de::{self, MapAccess, Visitor},
    Deserialize, Deserializer,
};

use super::{LocatorQuery, LocatorSpec};
use crate::{Error, ErrorCode};

const FORMS: &str = "css:<selector>, text:<text>, role:<role> or role:<role>:<name>, \
                     label:<text>, placeholder:<text> or id:<id>";

impl FromStr for LocatorSpec {
    type Err = Error;

    /// Parse the one-line form. Matching is the same as the constructors:
    /// `text:`, `label:` and `role:<role>:<name>` match a case-insensitive
    /// substring; `id:` matches the exact `id` attribute.
    fn from_str(source: &str) -> Result<Self, Self::Err> {
        let source = source.trim();
        let invalid = || {
            Error::coded(
                ErrorCode::InvalidArgument,
                format!("locator {source:?} needs a prefix: {FORMS}"),
            )
        };
        let (prefix, rest) = source.split_once(':').ok_or_else(invalid)?;
        let query = match prefix.trim() {
            "css" => LocatorQuery::Css {
                selector: rest.into(),
            },
            "text" => LocatorQuery::Text {
                text: rest.into(),
                exact: false,
            },
            "placeholder" => LocatorQuery::Placeholder { text: rest.into() },
            "label" => LocatorQuery::Label {
                text: rest.into(),
                exact: false,
            },
            "role" => {
                let (role, name) = rest.split_once(':').unwrap_or((rest, ""));
                let name = name.trim();
                LocatorQuery::Role {
                    role: role.trim().into(),
                    name: (!name.is_empty()).then(|| name.into()),
                    exact: false,
                }
            }
            "id" => LocatorQuery::Css {
                selector: format!("[id={}]", css_string(rest)),
            },
            _ => return Err(invalid()),
        };
        if matches!(&query, LocatorQuery::Css { selector } if selector.trim().is_empty())
            || matches!(&query, LocatorQuery::Role { role, .. } if role.is_empty())
        {
            return Err(invalid());
        }
        Ok(Self::new(query))
    }
}

/// The one-line form where one exists, so messages name a target the way a
/// caller would write it; exact matches, pinned nodes, frames and indices
/// are spelled out.
impl fmt::Display for LocatorSpec {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.query {
            LocatorQuery::Css { selector } => write!(formatter, "css:{selector}")?,
            LocatorQuery::Text { text, exact } => {
                write!(formatter, "text:{text}")?;
                if *exact {
                    formatter.write_str(" (exact)")?;
                }
            }
            LocatorQuery::Placeholder { text } => write!(formatter, "placeholder:{text}")?,
            LocatorQuery::Label { text, exact } => {
                write!(formatter, "label:{text}")?;
                if *exact {
                    formatter.write_str(" (exact)")?;
                }
            }
            LocatorQuery::Role { role, name, exact } => {
                write!(formatter, "role:{role}")?;
                if let Some(name) = name {
                    write!(formatter, ":{name}")?;
                }
                if *exact {
                    formatter.write_str(" (exact)")?;
                }
            }
            LocatorQuery::Node { id } => write!(formatter, "node {id}")?,
            LocatorQuery::BackendNode { id } => write!(formatter, "backend node {id}")?,
        }
        if let Some(index) = self.index {
            write!(formatter, " [match {index}]")?;
        }
        if let Some(frame) = &self.frame_id {
            write!(formatter, " in frame {frame}")?;
        }
        Ok(())
    }
}

fn css_string(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '"' | '\\' => {
                quoted.push('\\');
                quoted.push(character);
            }
            '\n' => quoted.push_str("\\a "),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// What `LocatorSpec` deserializes from: its object form, or the one-line
/// string form. It always serializes as the object.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema), schemars(untagged))]
pub(super) enum LocatorInput {
    /// One-line form, such as `css:#save`, `text:Save`, `role:button:Save`,
    /// `label:Email`, `placeholder:Search` or `id:login`.
    Shorthand(String),
    /// Object form.
    Object(LocatorObject),
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Deserialize)]
pub(super) struct LocatorObject {
    /// Query used to resolve the target.
    query: LocatorQuery,
    #[serde(default)]
    /// Pinned frame identifier, or the main frame when absent.
    frame_id: Option<String>,
    #[serde(default)]
    /// Explicit zero-based match index; absence requires a unique match.
    index: Option<usize>,
}

/// Hand-written rather than `untagged` so a malformed object reports its
/// own field error instead of "did not match any variant".
impl<'de> Deserialize<'de> for LocatorInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Input;
        impl<'de> Visitor<'de> for Input {
            type Value = LocatorInput;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a locator object or a string such as css:#id")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(LocatorInput::Shorthand(value.into()))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                LocatorObject::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(LocatorInput::Object)
            }
        }
        deserializer.deserialize_any(Input)
    }
}

impl TryFrom<LocatorInput> for LocatorSpec {
    type Error = Error;

    fn try_from(input: LocatorInput) -> Result<Self, Self::Error> {
        match input {
            LocatorInput::Shorthand(source) => source.parse(),
            LocatorInput::Object(LocatorObject {
                query,
                frame_id,
                index,
            }) => Ok(Self {
                query,
                frame_id,
                index,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> LocatorQuery {
        source.parse::<LocatorSpec>().unwrap().query
    }

    #[test]
    fn every_prefix_parses_to_its_query() {
        assert_eq!(
            parse("css:#save"),
            LocatorQuery::Css {
                selector: "#save".into()
            }
        );
        assert_eq!(
            parse(" text:Sign in: now "),
            LocatorQuery::Text {
                text: "Sign in: now".into(),
                exact: false
            }
        );
        assert_eq!(
            parse("placeholder:Search"),
            LocatorQuery::Placeholder {
                text: "Search".into()
            }
        );
        assert_eq!(
            parse("label:Email address"),
            LocatorQuery::Label {
                text: "Email address".into(),
                exact: false
            }
        );
        assert_eq!(
            parse("role:button"),
            LocatorQuery::Role {
                role: "button".into(),
                name: None,
                exact: false
            }
        );
        assert_eq!(
            parse("role:link:Sign in: now"),
            LocatorQuery::Role {
                role: "link".into(),
                name: Some("Sign in: now".into()),
                exact: false
            }
        );
        assert_eq!(
            parse("role:textbox:"),
            LocatorQuery::Role {
                role: "textbox".into(),
                name: None,
                exact: false
            }
        );
        assert_eq!(
            parse(r#"id:a"b"#),
            LocatorQuery::Css {
                selector: r#"[id="a\"b"]"#.into()
            }
        );
    }

    #[test]
    fn a_string_without_a_known_prefix_is_refused_with_the_forms() {
        for source in ["#save", "Save", "", "xpath://a", "css:", "role:"] {
            let error = source.parse::<LocatorSpec>().unwrap_err();
            assert_eq!(error.code(), ErrorCode::InvalidArgument, "{source}");
            assert!(error.message().contains("css:<selector>"), "{source}");
        }
    }

    #[test]
    fn display_writes_the_form_that_parses_back() {
        for source in [
            "css:#save",
            "text:Save",
            "placeholder:Search",
            "label:Email",
            "role:button",
            "role:button:Save",
        ] {
            let spec: LocatorSpec = source.parse().unwrap();
            assert_eq!(spec.to_string(), source);
            assert_eq!(spec.to_string().parse::<LocatorSpec>().unwrap(), spec);
        }
        assert_eq!(
            LocatorSpec::css("li").nth(2).in_frame("F1").to_string(),
            "css:li [match 2] in frame F1"
        );
    }

    #[test]
    fn deserializes_from_a_string_or_an_object_and_serializes_as_the_object() {
        let short: LocatorSpec = serde_json::from_str(r#""css:#status""#).unwrap();
        let object: LocatorSpec =
            serde_json::from_str(r##"{"query":{"kind":"css","selector":"#status"}}"##).unwrap();
        assert_eq!(short, object);
        assert_eq!(
            serde_json::to_value(&short).unwrap(),
            serde_json::json!({"query":{"kind":"css","selector":"#status"},"frame_id":null,"index":null})
        );
        let error = serde_json::from_str::<LocatorSpec>(r##""#status""##).unwrap_err();
        assert!(error.to_string().contains("needs a prefix"), "{error}");
        let error =
            serde_json::from_str::<LocatorSpec>(r#"{"query":{"kind":"xpath"}}"#).unwrap_err();
        assert!(
            error.to_string().contains("unknown variant `xpath`"),
            "{error}"
        );
    }

    #[test]
    fn expectations_accept_the_one_line_form() {
        let expectation: super::super::Expectation =
            serde_json::from_str(r#"{"kind":"text","target":"css:#status","value":"Saved"}"#)
                .unwrap();
        assert_eq!(
            expectation,
            super::super::Expectation::Text {
                target: LocatorSpec::css("#status"),
                value: "Saved".into(),
                contains: false,
            }
        );
    }
}
