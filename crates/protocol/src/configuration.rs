use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Configure {
    Status,
    Create,
    CreateAt(String),
    Use(String),
    Instructions(Option<String>),
    NativeInstructions { preview: Box<InstructionPreview>, enabled: bool },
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
    pub native_instructions: Vec<InstructionPreview>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Harness {
    Codex,
    Claude,
    Antigravity,
}

impl Harness {
    pub const ALL: [Self; 3] = [Self::Codex, Self::Claude, Self::Antigravity];

    pub fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionPreview {
    pub harness: Harness,
    pub selected: Option<String>,
    pub state: InstructionState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstructionState {
    Available { location: String },
    Existing { location: String },
    Managed { location: String, document: String, blocked_by: Option<String> },
    Blocked(String),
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

/// A read-only report for the local interface. Neither file contents nor their hashes leave the daemon.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalSkills {
    pub locations: Vec<SkillLocation>,
    pub skills: Vec<PersonalSkill>,
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SkillLocation {
    pub provider: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalSkill {
    pub name: String,
    pub versions: Vec<SkillVersion>,
    pub differences: Vec<SkillDifference>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDifference {
    pub path: String,
    pub reason: String,
}

/// Only complete comparisons can put separate folders in the same version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillVersion {
    pub folders: Vec<SkillFolder>,
    pub problems: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillFolder {
    pub directory: String,
    pub uses: Vec<SkillLocation>,
}
