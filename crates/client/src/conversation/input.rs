use crate::data::{Attachment, Input};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;
use std::fmt;

/// A line of what a call was given: what is muted, as a field's name, and the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Given {
    pub muted: String,
    pub rest: String,
}

impl Given {
    fn muted(text: impl Into<String>) -> Self {
        Self { muted: text.into(), rest: String::new() }
    }

    fn plain(text: impl Into<String>) -> Self {
        Self { muted: String::new(), rest: text.into() }
    }
}

/// `text` gives the whole of a content the input refers to, or else what shows in its place, which shows muted.
pub fn lines(input: &Input, folder: &str, text: impl Fn(&Attachment) -> Result<String, String>) -> Vec<Given> {
    match input {
        Input::Command { command } => match text(command) {
            Ok(command) => command.trim().lines().map(Given::plain).collect(),
            Err(instead) => instead.lines().map(Given::muted).collect(),
        },
        Input::Edit { paths } => paths.iter().map(|path| Given::muted(as_shown(path.trim(), folder))).collect(),
        Input::Tool { input } => match text(input) {
            Ok(input) => match serde_json::from_str::<Fields>(&input) {
                Ok(Fields(fields)) => fields.into_iter().flat_map(|(name, value)| field(name, value)).collect(),
                Err(_) => match serde_json::from_str::<Value>(&input) {
                    Ok(value) => other(value),
                    Err(_) => input.lines().map(Given::plain).collect(),
                },
            },
            Err(instead) => instead.lines().map(Given::muted).collect(),
        },
    }
}

fn field(name: String, value: Value) -> Vec<Given> {
    let value = match value {
        Value::String(text) if !text.is_empty() => text,
        value => value.to_string(),
    };
    let mut lines = value.lines();
    let first = Given { muted: name, rest: format!(" {}", lines.next().unwrap_or_default()) };
    std::iter::once(first).chain(lines.map(Given::plain)).collect()
}

fn other(value: Value) -> Vec<Given> {
    match value {
        Value::Null => Vec::new(),
        Value::String(text) => text.trim().lines().map(Given::plain).collect(),
        value => serde_json::to_string_pretty(&value).unwrap_or_default().lines().map(Given::plain).collect(),
    }
}

/// In the order written, which a [`Value`] would put in the order of their names.
struct Fields(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Read;

        impl<'de> Visitor<'de> for Read {
            type Value = Fields;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Fields, A::Error> {
                let mut read = Vec::new();
                while let Some(field) = fields.next_entry()? {
                    read.push(field);
                }
                Ok(Fields(read))
            }
        }

        deserializer.deserialize_map(Read)
    }
}

fn as_shown(path: &str, folder: &str) -> String {
    let folder = folder.trim_end_matches('/');
    let Some(label) = folder.rsplit('/').next().filter(|label| !label.is_empty()) else { return path.to_owned() };
    if path == folder {
        return label.to_owned();
    }
    if let Some(within) = path.strip_prefix(folder).and_then(|rest| rest.strip_prefix('/')) {
        return format!("{label}/{within}");
    }
    if path.starts_with('/') || path.starts_with(&format!("{label}/")) {
        return path.to_owned();
    }
    let mut relative = path;
    while let Some(rest) = relative.strip_prefix("./") {
        relative = rest;
    }
    format!("{label}/{relative}")
}
