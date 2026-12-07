//! Shared access to the provider log fields. Only normalized events cross this boundary.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use serde_json::Value;

pub(super) fn object(value: &Value) -> Option<&Value> {
    value.is_object().then_some(value)
}

pub(super) trait Fields {
    fn text(&self, key: &str) -> String;
    fn optional_text(&self, key: &str) -> Option<String>;
    fn strings(&self, key: &str) -> Option<Vec<String>>;
    fn command(&self, key: &str) -> Option<String>;
    fn object(&self, key: &str) -> Option<&Value>;
    fn array(&self, key: &str) -> Option<&[Value]>;
    fn integer(&self, key: &str) -> Option<i64>;
    fn token(&self, key: &str) -> Option<i64>;
    fn boolean(&self, key: &str) -> Option<bool>;
    fn fields(&self) -> impl Iterator<Item = (&str, &Value)>;
}

impl Fields for Value {
    fn text(&self, key: &str) -> String {
        self.optional_text(key).unwrap_or_default()
    }
    fn optional_text(&self, key: &str) -> Option<String> {
        self[key].as_str().map(str::to_owned)
    }
    fn strings(&self, key: &str) -> Option<Vec<String>> {
        self.array(key)?
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect()
    }
    fn command(&self, key: &str) -> Option<String> {
        self.optional_text(key)
            .or_else(|| self.strings(key).map(|parts| parts.join(" ")))
    }
    fn object(&self, key: &str) -> Option<&Value> {
        object(&self[key])
    }
    fn array(&self, key: &str) -> Option<&[Value]> {
        self[key].as_array().map(Vec::as_slice)
    }
    fn integer(&self, key: &str) -> Option<i64> {
        self[key].as_i64()
    }
    fn token(&self, key: &str) -> Option<i64> {
        self.integer(key).filter(|value| *value >= 0)
    }
    fn boolean(&self, key: &str) -> Option<bool> {
        self[key].as_bool()
    }
    fn fields(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.as_str(), value))
    }
}
