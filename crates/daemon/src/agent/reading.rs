//! What a provider writes, read a part at a time, so that a part of a shape Lithium does not expect costs only itself.

use serde::Deserialize;
use serde::de::{DeserializeOwned, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::fmt;

/// Not read by way of a JSON value, which would put the fields of a tool's input in alphabetical order. Taken unparsed
/// through `RawValue` so an item of an unexpected shape never buffers a `serde::Content` tree.
pub enum Maybe<T> {
    Expected(T),
    Unexpected(#[allow(dead_code, reason = "read only to tell it from what is expected")] IgnoredAny),
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Maybe<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        Ok(match serde_json::from_str(raw.get()) {
            Ok(value) => Self::Expected(value),
            Err(_) => Self::Unexpected(IgnoredAny),
        })
    }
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
#[serde(transparent, bound(deserialize = "T: DeserializeOwned"))]
pub struct Each<T>(pub Vec<Maybe<T>>);

impl<T> Each<T> {
    pub fn readable(self) -> impl Iterator<Item = T> {
        self.0.into_iter().filter_map(Maybe::expected)
    }
}

/// A value of another shape reads as missing.
pub fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(deserializer: D) -> Result<Option<T>, D::Error> {
    Ok(Option::<Box<RawValue>>::deserialize(deserializer)?.and_then(|raw| serde_json::from_str(raw.get()).ok()))
}

/// Parses an optional borrowed raw JSON slice leniently, treating absent, `null`, or any unexpected shape as `None`.
pub fn raw_lenient<'de, T: Deserialize<'de>>(raw: Option<&'de RawValue>) -> Option<T> {
    let raw = raw?;
    if raw.get() == "null" {
        return None;
    }
    serde_json::from_str(raw.get()).ok()
}

/// Generates the non-map `Visitor` methods for visitors that read a JSON object in `visit_map` and map every other
/// JSON value to a constant fallback without failing the enclosing container.
macro_rules! ignore_non_map {
    ($fallback:expr) => {
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok($fallback)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok($fallback)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok($fallback)
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok($fallback)
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok($fallback)
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok($fallback)
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
            Ok($fallback)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok($fallback)
        }
    };
}
pub(crate) use ignore_non_map;

/// A JSON string field read in one pass without buffering `serde::Content` or re-scanning via `RawValue`, preserving
/// whether the field was absent, `null`, a string, or another JSON type so callers can read it leniently or strictly.
#[derive(Default)]
pub enum OptStr<'a> {
    #[default]
    Absent,
    Null,
    Str(Cow<'a, str>),
    Invalid,
}

impl<'a> OptStr<'a> {
    pub fn lenient(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_ref()),
            Self::Absent | Self::Null | Self::Invalid => None,
        }
    }

    pub fn into_lenient(self) -> Option<String> {
        match self {
            Self::Str(s) => Some(s.into_owned()),
            Self::Absent | Self::Null | Self::Invalid => None,
        }
    }

    pub fn strict(&self) -> Result<Option<&str>, ()> {
        match self {
            Self::Absent | Self::Null => Ok(None),
            Self::Str(s) => Ok(Some(s.as_ref())),
            Self::Invalid => Err(()),
        }
    }

    pub fn required(&self) -> Result<&str, ()> {
        match self {
            Self::Str(s) => Ok(s.as_ref()),
            Self::Absent | Self::Null | Self::Invalid => Err(()),
        }
    }

    pub fn into_required(self) -> Result<String, ()> {
        match self {
            Self::Str(s) => Ok(s.into_owned()),
            Self::Absent | Self::Null | Self::Invalid => Err(()),
        }
    }

    pub fn into_cow_required(self) -> Result<Cow<'a, str>, ()> {
        match self {
            Self::Str(s) => Ok(s),
            Self::Absent | Self::Null | Self::Invalid => Err(()),
        }
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for OptStr<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrVisitor;

        impl<'de> Visitor<'de> for StrVisitor {
            type Value = OptStr<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(OptStr::Str(Cow::Borrowed(v)))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptStr::Str(Cow::Owned(v.to_owned())))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptStr::Str(Cow::Owned(v)))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptStr::Null)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptStr::Null)
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptStr::Invalid)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptStr::Invalid)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptStr::Invalid)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptStr::Invalid)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptStr::Invalid)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptStr::Invalid)
            }
        }

        deserializer.deserialize_any(StrVisitor)
    }
}

/// Owned counterpart to [`OptStr`] for `DeserializeOwned` structs.
#[derive(Default)]
pub enum OptStrOwned {
    #[default]
    Absent,
    Null,
    Str(String),
    Invalid,
}

impl OptStrOwned {
    pub fn into_lenient(self) -> Option<String> {
        match self {
            Self::Str(s) => Some(s),
            Self::Absent | Self::Null | Self::Invalid => None,
        }
    }

    pub fn into_required(self) -> Result<String, ()> {
        match self {
            Self::Str(s) => Ok(s),
            Self::Absent | Self::Null | Self::Invalid => Err(()),
        }
    }
}

impl<'de> Deserialize<'de> for OptStrOwned {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OwnedStrVisitor;

        impl<'de> Visitor<'de> for OwnedStrVisitor {
            type Value = OptStrOwned;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptStrOwned::Str(v.to_owned()))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptStrOwned::Str(v))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptStrOwned::Null)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptStrOwned::Null)
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptStrOwned::Invalid)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptStrOwned::Invalid)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptStrOwned::Invalid)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptStrOwned::Invalid)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptStrOwned::Invalid)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptStrOwned::Invalid)
            }
        }

        deserializer.deserialize_any(OwnedStrVisitor)
    }
}

/// A JSON boolean field read in one pass, preserving absent / `null` / bool / invalid.
#[derive(Clone, Copy, Default)]
pub enum OptBool {
    #[default]
    Absent,
    Null,
    Bool(bool),
    Invalid,
}

impl OptBool {
    pub fn lenient(self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(b),
            Self::Absent | Self::Null | Self::Invalid => None,
        }
    }

    pub fn strict(self) -> Result<Option<bool>, ()> {
        match self {
            Self::Absent | Self::Null => Ok(None),
            Self::Bool(b) => Ok(Some(b)),
            Self::Invalid => Err(()),
        }
    }

    pub fn strict_or_false(self) -> Result<bool, ()> {
        match self {
            Self::Absent => Ok(false),
            Self::Bool(b) => Ok(b),
            Self::Null | Self::Invalid => Err(()),
        }
    }
}

impl<'de> Deserialize<'de> for OptBool {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoolVisitor;

        impl<'de> Visitor<'de> for BoolVisitor {
            type Value = OptBool;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(OptBool::Bool(v))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptBool::Null)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptBool::Null)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptBool::Invalid)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptBool::Invalid)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptBool::Invalid)
            }

            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(OptBool::Invalid)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptBool::Invalid)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptBool::Invalid)
            }
        }

        deserializer.deserialize_any(BoolVisitor)
    }
}

/// A JSON unsigned integer field read in one pass, preserving absent / `null` / u64 / invalid.
#[derive(Clone, Copy, Default)]
pub enum OptU64 {
    #[default]
    Absent,
    Null,
    Value(u64),
    Invalid,
}

impl OptU64 {
    pub fn lenient(self) -> Option<u64> {
        match self {
            Self::Value(v) => Some(v),
            Self::Absent | Self::Null | Self::Invalid => None,
        }
    }

    pub fn lenient_u16(self) -> Option<u16> {
        self.lenient().and_then(|v| u16::try_from(v).ok())
    }

    pub fn required_usize(self) -> Result<usize, ()> {
        match self {
            Self::Value(v) => usize::try_from(v).map_err(|_| ()),
            Self::Absent | Self::Null | Self::Invalid => Err(()),
        }
    }
}

impl<'de> Deserialize<'de> for OptU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct U64Visitor;

        impl<'de> Visitor<'de> for U64Visitor {
            type Value = OptU64;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(OptU64::Value(v))
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(u64::try_from(v).map_or(OptU64::Invalid, OptU64::Value))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptU64::Null)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptU64::Null)
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptU64::Invalid)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptU64::Invalid)
            }

            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(OptU64::Invalid)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptU64::Invalid)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptU64::Invalid)
            }
        }

        deserializer.deserialize_any(U64Visitor)
    }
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
