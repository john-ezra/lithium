use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Configure {
    Status,
    NativeSkills(Box<NativeSkills>),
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
    pub legacy_providers: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub destinations: Vec<Destination>,
    #[serde(default)]
    pub received_from: Option<String>,
    pub notices: Vec<String>,
    #[serde(default)]
    pub native_skills: std::collections::BTreeMap<Harness, SkillPlan>,
    #[serde(default)]
    pub skill_preview: Option<Box<SkillPlan>>,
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSelection {
    #[default]
    All,
    Selected(std::collections::BTreeSet<String>),
}

impl SkillSelection {
    pub fn includes(&self, name: &str) -> bool {
        match self {
            Self::All => true,
            Self::Selected(names) => names.contains(name),
        }
    }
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
#[serde(rename_all = "snake_case")]
pub enum NativeSkills {
    Review { harness: Harness, selection: SkillSelection },
    Apply(SkillPlan),
    Stop(Harness),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPlan {
    pub problem: Option<String>,
    pub harness: Harness,
    pub selection: SkillSelection,
    pub library: String,
    pub destination: String,
    pub changes: std::collections::BTreeMap<String, SkillChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillChange {
    Link,
    Linked,
    Existing(String),
    Remove,
    Blocked(String),
}
