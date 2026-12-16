use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Configure {
    Status,
    Create,
    CreateAt(String),
    Use(String),
    Instructions(Option<String>),
    Provider { provider: String, enabled: bool },
    Skill { provider: String, name: String, enabled: bool },
    Share { machine: String, enabled: bool },
    MachineSkill { machine: String, name: String, enabled: bool },
    Disconnect,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Configuration {
    pub default_folder: String,
    pub source: Option<AgentFolder>,
    #[serde(default)]
    pub providers: Providers,
    #[serde(default)]
    pub destinations: Vec<Destination>,
    #[serde(default)]
    pub received_from: Option<String>,
    pub notices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFolder {
    #[serde(default)]
    pub unavailable: bool,
    pub path: String,
    pub instructions: Option<String>,
    pub documents: Vec<String>,
    pub skills: Vec<String>,
}

/// An enabled provider takes new skills by default. Each set holds the exclusions.
pub type Providers = std::collections::BTreeMap<String, std::collections::BTreeSet<String>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Destination {
    pub machine: String,
    pub enabled: bool,
    pub excluded: std::collections::BTreeSet<String>,
    pub status: String,
}
