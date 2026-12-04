//! Reads a model's id where files hold it either alone or, as thread files written up to protocol 75 do, inside an
//! object beside a name and a description.

use serde::{Deserialize, Deserializer};

#[derive(Deserialize)]
#[serde(untagged)]
enum Kept {
    Id(String),
    Named { id: String },
}

impl Kept {
    fn id(self) -> String {
        match self {
            Self::Id(id) | Self::Named { id } => id,
        }
    }
}

pub fn required<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Kept::deserialize(deserializer).map(Kept::id)
}

pub fn optional<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<Kept>::deserialize(deserializer)?.map(Kept::id))
}
