//! Runtime domain protocol types.

use serde::{Deserialize, Serialize};

/// Fields are in alphabetical order, the order `json!` maps serialize in.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeEvaluate<'a> {
    pub await_promise: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<i64>,
    pub expression: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_group: Option<&'a str>,
    pub return_by_value: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeEvaluateResult {
    #[serde(default)]
    pub result: RemoteObject,
    #[serde(default)]
    pub exception_details: Option<ExceptionDetails>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteObject {
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    /// `NaN`, `Infinity`, `-Infinity`, `-0` or a `BigInt` such as `10n`,
    /// which JSON has no value for.
    #[serde(default)]
    pub unserializable_value: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExceptionDetails {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub line_number: i32,
    #[serde(default)]
    pub column_number: i32,
    #[serde(default)]
    pub exception: Option<RemoteObject>,
}

impl ExceptionDetails {
    /// Format the browser's exception description without including evaluated source.
    ///
    /// Frames in `<anonymous>` code belong to evaluated source (the caller's
    /// and eoka's own wrappers), whose positions mean nothing to the caller,
    /// so only frames in the page's scripts are kept.
    pub(crate) fn message(&self) -> String {
        let description = self
            .exception
            .as_ref()
            .and_then(|e| e.description.as_deref())
            .unwrap_or(&self.text);
        let description: String = description
            .lines()
            .filter(|line| !(line.trim_start().starts_with("at ") && line.contains("<anonymous>")))
            .collect::<Vec<_>>()
            .join("\n")
            .chars()
            .take(8192)
            .collect();
        format!(
            "JavaScript error: {description} at {}:{}",
            self.line_number.saturating_add(1),
            self.column_number.saturating_add(1)
        )
    }
}
