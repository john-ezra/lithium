//! How a workflow is kept and how two machines' copies of it become one. Machines change workflows while apart, and a
//! script lost is lost for good, so each copy carries which machines' changes it has seen. A copy that has seen every
//! change of another takes its place. Where neither has, both scripts are kept.

use crate::projects::now;
use lithium_protocol::SendId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// In bytes of scripts, after which the rest go in another message.
const SENT_AT_ONCE: usize = 1 << 20;

/// For each machine that changed the workflow, by the name `workflows.json` gives the machine, when it last did.
/// Milliseconds and not a count, so that a machine put back to an older file never numbers a new change as an old one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Version(BTreeMap<String, u64>);

impl Version {
    fn latest(&self) -> u64 {
        self.0.values().copied().max().unwrap_or(0)
    }

    pub(super) fn advance(&mut self, writer: &str) {
        self.0.insert(writer.to_owned(), now().max(self.latest().saturating_add(1)));
    }

    /// Whether every change `other` has seen was seen here.
    pub(super) fn includes(&self, other: &Self) -> bool {
        other.0.iter().all(|(writer, at)| self.0.get(writer) >= Some(at))
    }

    fn join(&mut self, other: &Self) {
        for (writer, at) in &other.0 {
            let held = self.0.entry(writer.clone()).or_default();
            *held = (*held).max(*at);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Record {
    /// Unlike any other machine's, so that one chosen elsewhere, or deleted since, is never taken for another.
    pub(super) id: SendId,
    /// Milliseconds since the Unix epoch.
    pub(super) made: u64,
    /// Those whose projects it belongs to, which is what the group knows a project by. More than one where a project's
    /// remote changed. Empty while the group does not know the project, and the workflow then stays on this machine.
    pub(super) repositories: BTreeSet<String>,
    pub(super) version: Version,
    /// The workflow this was a version of, where two machines changed that one while apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) copy_of: Option<SendId>,
    /// `None` once deleted, which machines that were away have yet to hear.
    pub(super) content: Option<Content>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Content {
    /// As the script declares both, read as it was saved.
    pub(super) name: String,
    pub(super) steps: Vec<String>,
    pub(super) script: String,
}

impl Record {
    /// Takes in a copy changed without sight of this one's changes. A change outlives a deletion, and of two scripts
    /// the later stays. The other is returned as a workflow of its own, the same one on whichever machine this is done.
    pub(super) fn reconcile(&mut self, mut theirs: Self) -> Option<Self> {
        let order = |record: &Self| (record.version.latest(), record.content.as_ref().map(|held| held.script.clone()));
        let behind = match (&self.content, &theirs.content) {
            (None, Some(_)) => true,
            (Some(_), None) => false,
            _ => order(&theirs) > order(self),
        };
        if behind {
            std::mem::swap(self, &mut theirs);
        }
        self.repositories.append(&mut theirs.repositories.clone());
        let copy = theirs.content.as_ref().filter(|other| self.content.as_ref() != Some(*other)).map(|other| Self {
            id: copy_id(self.id, &other.script),
            made: theirs.version.latest(),
            repositories: self.repositories.clone(),
            version: theirs.version.clone(),
            copy_of: Some(self.id),
            content: theirs.content.clone(),
        });
        self.version.join(&theirs.version);
        copy
    }
}

fn copy_id(of: SendId, script: &str) -> SendId {
    let hash = Sha256::digest(format!("{of}:{script}"));
    let digits: String = hash.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    digits.parse().expect("sixteen bytes are 32 hexadecimal digits")
}

/// What one machine tells another: which version it holds of each shared workflow, and those the other lacks.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Packet {
    known: Vec<(SendId, Version)>,
    pub(super) records: Vec<Record>,
}

impl Packet {
    /// `theirs` is what the other machine last said it held, or `None` before it has said so.
    pub(super) fn of<'a>(held: impl Iterator<Item = &'a Record>, theirs: Option<&Self>) -> Self {
        let (mut known, mut records, mut size) = (Vec::new(), Vec::new(), 0);
        for record in held.filter(|record| !record.repositories.is_empty()) {
            known.push((record.id, record.version.clone()));
            if size < SENT_AT_ONCE && theirs.is_some_and(|theirs| !theirs.holds(record)) {
                size += record.content.as_ref().map_or(0, |content| content.script.len());
                records.push(record.clone());
            }
        }
        Self { known, records }
    }

    pub(super) fn holds(&self, record: &Record) -> bool {
        self.known.iter().any(|(id, version)| *id == record.id && version.includes(&record.version))
    }

    pub(crate) fn brings_nothing(&self) -> bool {
        self.records.is_empty()
    }
}
