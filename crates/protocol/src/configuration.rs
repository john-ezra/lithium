use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Configure {
    Status,
    Inspect,
    Distribute(Box<DistributionChange>),
    NativeSkills(Box<NativeSkills>),
    Import(Box<Import>),
    Resolve(Box<Resolve>),
    Delete(ConflictKey),
    Restore { key: ConflictKey, backup: Option<usize> },
    CreateAt(String),
    Use(String),
    Instructions(Option<String>),
    Peers { folder: String, instructions: Option<String>, plan: Option<PeerPlan> },
    Disconnect,
}

/// Only member identities travel with the group. Each machine resolves its own library and native paths.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDistribution {
    pub source: Option<crate::MemberId>,
    pub enabled: std::collections::BTreeSet<crate::MemberId>,
}

/// A source can be replaced on the same machine with the same recipients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publication {
    pub group: [u8; 16],
    pub number: u64,
}

impl Publication {
    /// Only a library that predates publication numbers can accept an unnumbered message.
    pub fn accepts(self, incoming: Option<Self>) -> bool {
        incoming.map_or(self.number == 0, |p| self == p)
    }
}

/// Publish only if the group still has the library and selection the user reviewed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DistributionChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
    pub expected: SkillDistribution,
    pub desired: SkillDistribution,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Configuration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<Box<LibraryReport>>,
    /// Empty on a machine that can report the group's settings but cannot keep a library.
    pub default_folder: String,
    pub source: Option<AgentFolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peers: Option<Box<PeerUpdates>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Box<Conflict>>,
    pub notices: Vec<String>,
    pub native_skills: std::collections::BTreeMap<Harness, SkillPlan>,
    pub skill_preview: Option<Box<SkillPlan>>,
    pub import_preview: Option<Box<ImportPlan>>,
}

impl Configuration {
    pub fn unsupported(&self) -> Option<&str> {
        if !self.default_folder.is_empty() {
            return None;
        }
        self.report.as_ref()?.problem.as_deref()
    }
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

/// A read-only report for the requesting interface. File contents stay on the machine being inspected.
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
    #[serde(default)]
    pub revision: String,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Import {
    Review(ImportChoice),
    Apply(ImportPlan),
}

/// Names refer to a specific personal inventory on this machine. An empty selection copies only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportChoice {
    pub library: Option<ImportLibrary>,
    pub name: String,
    pub revision: String,
    pub source: String,
    pub installations: std::collections::BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportLibrary {
    CreateAt(String),
    Use(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPlan {
    pub choice: ImportChoice,
    pub destination: String,
    pub reuse: bool,
    pub files: Vec<String>,
    pub registrations: Vec<(SkillLocation, ImportChange)>,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportChange {
    Leave,
    Reuse,
    Replace { backup: String, managed: bool },
    Automatic,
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
pub struct InstructionPlan {
    pub included: bool,
    pub source: Option<String>,
    pub destination: String,
    pub change: InstructionChange,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeConflict {
    pub backup: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstructionChange {
    Link,
    Linked,
    Switch(String),
    Remove,
    Existing(String),
    Conflict(NativeConflict),
    Unchanged,
    Blocked(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeSkills {
    Review { harness: Harness, selection: SkillSelection, instructions: Option<bool> },
    Apply(SkillPlan),
    Overwrite(SkillPlan),
    Stop(Harness),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPlan {
    pub problem: Option<String>,
    pub harness: Harness,
    pub selection: SkillSelection,
    pub instructions: InstructionPlan,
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
    Conflict(NativeConflict),
    Remove,
    Blocked(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerPlan {
    pub skills: SkillSelection,
    pub receive_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerUpdates {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_skills: Vec<String>,
    pub status: String,
    pub plan: Option<PeerPlan>,
    /// The machine has limited access to its group, so it only receives.
    pub limited: bool,
    pub issues: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<LibraryItem>,
    pub machines: Vec<LibraryMember>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryItem {
    pub key: ConflictKey,
    pub name: String,
    pub state: LibraryItemState,
    /// Days left for each private copy, newest first.
    pub recovery: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryItemState {
    Present,
    Missing,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryMember {
    pub name: String,
    pub status: String,
    pub plan: Option<PeerPlan>,
    pub available: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolve {
    Review(String),
    Prepare(ConflictKey),
    Preview { key: ConflictKey, choice: ResolutionChoice },
    Accept(Resolution),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictKey {
    pub unit: String,
    pub revision: crate::ContentHash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionChoice {
    Local,
    Version(usize),
    Merged,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    pub key: ConflictKey,
    pub choice: ResolutionChoice,
    pub digest: crate::ContentHash,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub key: ConflictKey,
    pub name: String,
    pub editable: bool,
    pub local: bool,
    pub local_version: Option<usize>,
    pub versions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deletions: Vec<usize>,
    pub workspace: Option<String>,
    pub common: bool,
    pub files: Vec<ConflictFile>,
    pub preview: Option<Resolution>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictFile {
    pub path: String,
    /// The local copy first, then each competing version or the proposed result. Empty when the hub forwards
    /// this comparison, so it receives no excerpts of unpublished edits.
    pub values: Vec<String>,
}

/// What a machine has actually set up, independent of the group's requested switches.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryReport {
    pub member: Option<crate::MemberId>,
    pub distribution: Option<SkillDistribution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
    pub providers: std::collections::BTreeSet<Harness>,
    pub following: bool,
    pub observed: std::collections::BTreeMap<Harness, ObservedHarness>,
    pub problem: Option<String>,
}

impl LibraryReport {
    pub fn review_distribution(&self) -> Option<DistributionChange> {
        let expected = self.distribution.clone()?;
        Some(DistributionChange { publication: self.publication, desired: expected.clone(), expected })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedHarness {
    pub skills: std::collections::BTreeMap<String, SkillAccess>,
    pub instructions: SkillAccess,
    pub problem: Option<String>,
}

/// An independent native installation cannot vouch for the version in a library.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillAccess {
    Linked,
    Existing,
    Native,
    Missing,
    Disabled,
    Conflict,
    Blocked(String),
}
