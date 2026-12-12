//! What a provider writes, read a part at a time, so that a part of a shape Lithium does not expect costs only itself.

use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use std::fmt;

/// Not read by way of a JSON value, which would put the fields of a tool's input in alphabetical order.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum Maybe<T> {
    Expected(T),
    Unexpected(#[allow(dead_code, reason = "read only to tell it from what is expected")] IgnoredAny),
}

impl<T> Maybe<T> {
    pub fn expected(self) -> Option<T> {
        match self {
            Self::Expected(value) => Some(value),
            Self::Unexpected(_) => None,
        }
    }
}

/// A list read item by item.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct Each<T>(pub Vec<Maybe<T>>);

impl<T> Default for Each<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Each<T> {
    pub fn readable(self) -> impl Iterator<Item = T> {
        self.0.into_iter().filter_map(Maybe::expected)
    }
}

/// A value of another shape reads as missing.
pub fn lenient<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    Ok(Option::<Maybe<T>>::deserialize(deserializer)?.and_then(Maybe::expected))
}

/// A tool's input, its fields in the order the model wrote them.
pub struct Fields(pub Vec<(String, serde_json::Value)>);

impl Fields {
    /// Each on a line of its own, a text as it is written and any other value as JSON.
    pub fn lines(&self) -> String {
        let fields = self.0.iter().map(|(name, value)| match value {
            serde_json::Value::String(text) => format!("{name}: {text}"),
            value => format!("{name}: {value}"),
        });
        fields.collect::<Vec<_>>().join("\n")
    }

    pub fn json(&self) -> String {
        let fields: Vec<String> =
            self.0.iter().map(|(name, value)| format!("{}:{value}", serde_json::Value::from(name.as_str()))).collect();
        format!("{{{}}}", fields.join(","))
    }
}

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InOrder;

        impl<'de> Visitor<'de> for InOrder {
            type Value = Fields;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a tool's input")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Fields, A::Error> {
                let mut read = Vec::new();
                while let Some(field) = fields.next_entry()? {
                    read.push(field);
                }
                Ok(Fields(read))
            }
        }

        deserializer.deserialize_map(InOrder)
    }
}
