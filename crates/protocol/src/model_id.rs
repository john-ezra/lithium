//! Reads a model's id where files hold it either alone or, as thread files written up to protocol 75 do, inside an
//! object beside a name and a description.

use serde::{Deserialize, Deserializer};

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredModelId {
    Id(String),
    Named { id: String },
}

impl StoredModelId {
    fn id(self) -> String {
        match self {
            Self::Id(id) | Self::Named { id } => id,
        }
    }
}

pub fn required<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    StoredModelId::deserialize(deserializer).map(StoredModelId::id)
}

pub fn optional<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<StoredModelId>::deserialize(deserializer)?.map(StoredModelId::id))
}
