//! What an opened tool call shows of what it was asked to do, laid out as T3 Code's inspector lays out each kind of
//! call: a command as its command line, an edit as the files it changes, each named from the thread's folder, and
//! any other tool as its input, field by field.

use nullcode_protocol::{Attachment, Input};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;
use std::fmt;

/// One line of what shows, before it is broken into rows: a part of it muted, the rest not.
#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    pub muted: String,
    pub rest: String,
}

impl Line {
    fn muted(text: impl Into<String>) -> Self {
        Self { muted: text.into(), rest: String::new() }
    }

    fn plain(text: impl Into<String>) -> Self {
        Self { muted: String::new(), rest: text.into() }
    }
}

/// The lines `input` shows as, for a thread in `folder`. `text` gives the whole of a content the input refers to, or
/// else what shows in its place, which shows muted, as while it is read from the daemon.
pub fn lines(input: &Input, folder: &str, text: impl Fn(&Attachment) -> Result<String, String>) -> Vec<Line> {
    match input {
        Input::Command { command } => match text(command) {
            Ok(command) => command.trim().lines().map(Line::plain).collect(),
            Err(instead) => instead.lines().map(Line::muted).collect(),
        },
        Input::Edit { paths } => paths.iter().map(|path| Line::muted(as_shown(path.trim(), folder))).collect(),
        Input::Tool { input } => match text(input) {
            Ok(input) => match serde_json::from_str::<Fields>(&input) {
                Ok(Fields(fields)) => fields.into_iter().flat_map(|(name, value)| field(name, value)).collect(),
                Err(_) => match serde_json::from_str::<Value>(&input) {
                    Ok(value) => other(value),
                    Err(_) => input.lines().map(Line::plain).collect(),
                },
            },
            Err(instead) => instead.lines().map(Line::muted).collect(),
        },
    }
}

/// A field of a tool's input as T3 Code lays it out: its name, muted, and then its value, text as itself and anything
/// else as its JSON.
fn field(name: String, value: Value) -> Vec<Line> {
    let value = match value {
        Value::String(text) if !text.is_empty() => text,
        value => value.to_string(),
    };
    let mut lines = value.lines();
    let first = Line { muted: name, rest: format!(" {}", lines.next().unwrap_or_default()) };
    std::iter::once(first).chain(lines.map(Line::plain)).collect()
}

/// A tool's input that is not an object, as T3 Code lays it out: text as itself, and anything else as its JSON, laid
/// out.
fn other(value: Value) -> Vec<Line> {
    match value {
        Value::Null => Vec::new(),
        Value::String(text) => text.trim().lines().map(Line::plain).collect(),
        value => serde_json::to_string_pretty(&value).unwrap_or_default().lines().map(Line::plain).collect(),
    }
}

/// An object's fields, in the order written, which a [`Value`] would put in the order of their names.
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

/// `path` as T3 Code names a file from the thread's `folder`: under the folder's own name, if it is in the folder or
/// relative to it, and else as it is.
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
