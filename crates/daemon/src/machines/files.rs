//! Each file is one line of JSON naming its format and version; a file of another format or version is not read, and is
//! left as it is. Keys are X25519's, in lowercase hexadecimal. `group.json` keeps the roster in the order this daemon
//! came to know each machine.

use super::noise::{PrivateKey, hex, parse_hex};
use super::phones::Kept;
use super::roster::Roster;
use lithium_protocol::machines::{MachineAccess, ReachableBy, WorkSwitches};
use lithium_protocol::{decode, encode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;

pub(super) const KEY: &str = "key";
pub(super) const GROUP: &str = "group.json";
pub(super) const REACHABLE: &str = "reachable.json";
const PHONES: &str = "phones.json";

const VERSION: u32 = 1;
/// A daemon of a Lithium from before access reads none of these, so one put back over a group's file holds no group.
const GROUP_VERSION: u32 = 4;
/// A roster that names no machine, as that of a machine in no group, reads the same in every version since 2, and is
/// written as that one so that a daemon of an earlier Lithium still reads it.
const ALONE_VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
struct Identity {
    format: String,
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    format: String,
    version: u32,
    private: String,
}

#[derive(Serialize, Deserialize)]
struct GroupFile {
    format: String,
    version: u32,
    #[serde(flatten)]
    roster: Roster,
}

/// `None` if it is not there; an error if it is of another format or version.
pub(super) fn read<T: DeserializeOwned>(directory: &Path, name: &str, format: &str) -> io::Result<Option<T>> {
    let Some((version, text)) = read_text(directory, name, format)? else { return Ok(None) };
    if version != VERSION {
        return Err(unreadable(
            name,
            format!("is not in version {VERSION} of the {format} format, which this lithiumd reads"),
        ));
    }
    decode(&text).map(Some).map_err(|error| unreadable(name, format!("is {error}")))
}

/// With the version it names. `None` if it is not there; an error if it is of another format.
fn read_text(directory: &Path, name: &str, format: &str) -> io::Result<Option<(u32, String)>> {
    let bytes = match std::fs::read(directory.join(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        bytes => bytes?,
    };
    let text = String::from_utf8(bytes).map_err(|_| unreadable(name, "is not UTF-8 text".to_owned()))?;
    let identity: Identity = decode(&text).map_err(|error| unreadable(name, format!("is {error}")))?;
    if identity.format != format {
        return Err(unreadable(name, format!("is not in the {format} format, which this lithiumd reads")));
    }
    Ok(Some((identity.version, text)))
}

fn unreadable(name: &str, why: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("machines/{name} {why}"))
}

pub(super) fn read_key(directory: &Path) -> io::Result<Option<PrivateKey>> {
    let Some(file) = read::<KeyFile>(directory, KEY, "lithium-key")? else { return Ok(None) };
    let unreadable = || io::Error::new(io::ErrorKind::InvalidData, "machines/key holds no key of the right form");
    parse_hex(&file.private).map(|bytes| Some(PrivateKey(bytes))).ok_or_else(unreadable)
}

pub(super) fn write_key(directory: &Path, key: &PrivateKey) -> io::Result<()> {
    let file = KeyFile { format: "lithium-key".to_owned(), version: VERSION, private: hex(&key.0) };
    crate::store::replace(&directory.join(KEY), &encode(&file))
}

pub(super) fn read_group(directory: &Path) -> io::Result<Roster> {
    let Some((version, text)) = read_text(directory, GROUP, "lithium-group")? else {
        return Ok(Roster::default());
    };
    let text = match version {
        GROUP_VERSION => text,
        VERSION..GROUP_VERSION => group_before_access(&text).map_err(|why| unreadable(GROUP, format!("is {why}")))?,
        _ => return Err(unreadable(GROUP, format!("has unsupported group version {version}"))),
    };
    let file = decode::<GroupFile>(&text).map_err(|error| unreadable(GROUP, format!("is {error}")))?;
    // Standalone machines also save a roster, for example when a model is starred.
    if file.roster.hub().is_none() && file.roster.members().next().is_some() {
        return Err(unreadable(
            GROUP,
            "has members but no hub. Upgrade the group with Lithium Dev build 569 first.".into(),
        ));
    }
    Ok(file.roster)
}

pub(super) fn write_group(directory: &Path, roster: &Roster) -> io::Result<()> {
    let file = GroupFile {
        format: "lithium-group".to_owned(),
        version: if roster.names_no_machine() { ALONE_VERSION } else { GROUP_VERSION },
        roster: roster.clone(),
    };
    crate::store::replace(&directory.join(GROUP), &encode(&file))
}

/// Apart from the group's file, since a phone belongs to this machine alone.
#[derive(Serialize, Deserialize)]
struct PhonesFile {
    format: String,
    version: u32,
    #[serde(flatten)]
    kept: Kept,
}

pub(super) fn read_phones(directory: &Path) -> io::Result<Kept> {
    Ok(read::<PhonesFile>(directory, PHONES, "lithium-phones")?.map(|file| file.kept).unwrap_or_default())
}

pub(super) fn write_phones(directory: &Path, kept: &Kept) -> io::Result<()> {
    let file = PhonesFile { format: "lithium-phones".to_owned(), version: VERSION, kept: kept.clone() };
    crate::store::replace(&directory.join(PHONES), &encode(&file))
}

/// What a machine was before access took the place of its kind. Every file from then is read through this, so that
/// what each kind did is said in one place.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum KindBefore {
    Controller,
    Worker,
    Both,
}

impl KindBefore {
    fn access(self) -> MachineAccess {
        match self {
            Self::Worker => MachineAccess::Limited,
            Self::Controller => MachineAccess::Full(WorkSwitches::NEITHER),
            Self::Both => MachineAccess::Full(WorkSwitches::BOTH),
        }
    }
}

/// A group's file of versions 1 to 3 as version 4 has it: each member's kind becomes its access. Those versions gave a
/// member no kind until one was written, which meant a machine set to Both, or a controller where the machine had
/// said that it listens nowhere, as one set to be reached by nobody did before kinds. Version 4 gives every member its
/// access outright, and nothing is read of one that lacks it.
fn group_before_access(text: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Kind {
        #[serde(default = "both")]
        is: KindBefore,
        #[serde(default)]
        stamp: u64,
    }
    #[derive(Deserialize)]
    struct Listens {
        #[serde(default)]
        at: Vec<serde_json::Value>,
        #[serde(default)]
        stamp: u64,
    }
    fn both() -> KindBefore {
        KindBefore::Both
    }
    let unreadable = |error: serde_json::Error| error.to_string();
    let mut file: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text).map_err(unreadable)?;
    let members = file.get_mut("members").and_then(serde_json::Value::as_array_mut);
    for member in members.into_iter().flatten().filter_map(serde_json::Value::as_object_mut) {
        let kind = match member.remove("kind") {
            Some(kind) => serde_json::from_value::<Kind>(kind).map_err(unreadable)?,
            None => Kind { is: KindBefore::Both, stamp: 0 },
        };
        let listens = match member.get("listens") {
            Some(listens) => serde_json::from_value::<Listens>(listens.clone()).map_err(unreadable)?,
            None => Listens { at: Vec::new(), stamp: 0 },
        };
        let listens_nowhere = listens.stamp > 0 && listens.at.is_empty();
        let kind = if kind.stamp == 0 && listens_nowhere { KindBefore::Controller } else { kind.is };
        member.insert("access".to_owned(), serde_json::to_value(kind.access()).map_err(unreadable)?);
    }
    serde_json::to_string(&file).map_err(unreadable)
}

/// What a machine keeps of itself: its access, and how a machine proves itself when it pairs with this one, which is
/// `None` until it is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Own {
    pub access: MachineAccess,
    pub by: Option<ReachableBy>,
    // Absence preserves the Tailscale default of services configured before the LAN choice existed.
    pub lan: Option<bool>,
    // An explicit opt-out in the old format overrides even a configured address until setup.
    pub closed: bool,
}

impl Own {
    /// A machine that has kept nothing of itself yet: it works locally, and listens nowhere until its user says so.
    pub(crate) const FRESH: Self = Self { access: MachineAccess::STANDALONE, by: None, lan: None, closed: false };

    /// What a machine is held to where its own file cannot be read: it starts no agent turn and listens nowhere. In a
    /// group, what the hub last gave it takes this place as soon as the group's file is read.
    pub(super) const UNREADABLE: Self =
        Self { access: MachineAccess::Full(WorkSwitches::NEITHER), by: None, lan: None, closed: true };
}

/// A daemon of a Lithium from before access reads version 2 alone, and one from before kinds version 1 alone, so one
/// put back over this file starts no agent turn and listens nowhere.
const REACHABLE_VERSION: u32 = 3;

#[derive(Serialize, Deserialize)]
struct ReachableFile {
    format: String,
    version: u32,
    access: MachineAccess,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<ReachableBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lan: Option<bool>,
}

/// As version 2 kept it, with the machine's kind.
#[derive(Deserialize)]
struct ReachableWithKind {
    kind: KindBefore,
    #[serde(default)]
    by: Option<ReachableBy>,
    #[serde(default)]
    lan: Option<bool>,
}

/// Machines that opted out before kinds existed keep that choice on upgrade.
#[derive(Deserialize)]
struct ReachableBefore {
    by: ReachedBefore,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReachedBefore {
    Nobody,
    Code,
    Tailscale,
}

pub(super) fn read_reachable(directory: &Path) -> io::Result<Option<Own>> {
    let Some((version, text)) = read_text(directory, REACHABLE, "lithium-reachable")? else { return Ok(None) };
    let read = |error| unreadable(REACHABLE, format!("is {error}"));
    match version {
        REACHABLE_VERSION => {
            let file: ReachableFile = decode(&text).map_err(read)?;
            Ok(Some(Own { access: file.access, by: file.by, lan: file.lan, closed: false }))
        }
        2 => {
            let file: ReachableWithKind = decode(&text).map_err(read)?;
            Ok(Some(Own { access: file.kind.access(), by: file.by, lan: file.lan, closed: false }))
        }
        // Before kinds every machine did what one set to Both did later, but one set to be reached by nobody.
        VERSION => Ok(Some(match decode::<ReachableBefore>(&text).map_err(read)?.by {
            ReachedBefore::Nobody => {
                Own { closed: true, ..Own { access: KindBefore::Controller.access(), ..Own::FRESH } }
            }
            ReachedBefore::Code => Own { by: Some(ReachableBy::Code), ..Own::FRESH },
            ReachedBefore::Tailscale => Own { by: Some(ReachableBy::Tailscale), ..Own::FRESH },
        })),
        _ => Err(unreadable(
            REACHABLE,
            format!("is not in version {REACHABLE_VERSION} of the lithium-reachable format, which this lithiumd reads"),
        )),
    }
}

pub(super) fn write_reachable(directory: &Path, own: Own) -> io::Result<()> {
    let format = "lithium-reachable".to_owned();
    let file = ReachableFile { format, version: REACHABLE_VERSION, access: own.access, by: own.by, lan: own.lan };
    crate::store::replace(&directory.join(REACHABLE), &encode(&file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;

    const BOTH_ON: MachineAccess = MachineAccess::Full(WorkSwitches::BOTH);
    const BOTH_OFF: MachineAccess = MachineAccess::Full(WorkSwitches::NEITHER);

    /// A group's file as a daemon from before access wrote it, on a hub set to Both, named `ohub`, whose group also
    /// held a Controller, `octl`, and a Worker, `owrk`.
    const GROUP_BEFORE_ACCESS: &str = include_str!("../../tests/fixtures/machines/group-before-access.json");

    /// What a machine that keeps `text` in the file of that name reads from it.
    fn kept<T>(name: &str, text: &str, read: fn(&Path) -> io::Result<T>) -> io::Result<T> {
        let directory = TestDirectory::new();
        let machines = directory.beside("machines");
        std::fs::create_dir_all(&machines).unwrap();
        std::fs::write(machines.join(name), text).unwrap();
        read(&machines)
    }

    fn members(group: &str) -> io::Result<Vec<(String, MachineAccess)>> {
        let roster = serde_json::to_value(kept(GROUP, group, read_group)?).unwrap();
        let member = |kept: &serde_json::Value| {
            (kept["name"].as_str().unwrap().to_owned(), serde_json::from_value(kept["access"].clone()).unwrap())
        };
        Ok(roster["members"].as_array().unwrap().iter().map(member).collect())
    }

    /// An upgrade asks the user nothing, so what each machine is trusted with afterwards is whatever this reads. Read
    /// wrong, a machine that only took work would open the whole group, or the machines the user works at would stop
    /// running threads.
    #[test]
    fn a_group_kept_before_access_gives_each_member_the_access_its_kind_was() {
        let named = |access: [MachineAccess; 3]| {
            Vec::from_iter(["ohub", "octl", "owrk"].into_iter().map(str::to_owned).zip(access))
        };
        assert_eq!(members(GROUP_BEFORE_ACCESS).unwrap(), named([BOTH_ON, BOTH_OFF, MachineAccess::Limited]));

        // Before kinds a member did what one set to Both did later, but one that had said it listens nowhere.
        let mut earlier: serde_json::Value = serde_json::from_str(GROUP_BEFORE_ACCESS).unwrap();
        for member in earlier["members"].as_array_mut().unwrap() {
            member.as_object_mut().unwrap().remove("kind");
        }
        earlier["members"][1]["listens"]["at"] = serde_json::json!([]);
        for version in [1, 2] {
            earlier["version"] = version.into();
            assert_eq!(members(&earlier.to_string()).unwrap(), named([BOTH_ON, BOTH_OFF, BOTH_ON]), "{version}");
        }

        // Nothing the file does not say outright is taken for full access.
        let unknown = GROUP_BEFORE_ACCESS.replace(r#""is":"worker""#, r#""is":"owner""#);
        assert!(members(&unknown).is_err());
        earlier["version"] = GROUP_VERSION.into();
        assert!(members(&earlier.to_string()).is_err());
    }

    #[test]
    fn what_a_machine_kept_of_itself_before_access_reads_as_the_access_its_kind_was() {
        let own = |text: &str| kept(REACHABLE, text, read_reachable).map(Option::unwrap);
        let with_kind =
            |kind: &str| format!(r#"{{"format":"lithium-reachable","version":2,"kind":"{kind}","by":"code"}}"#);
        let before_kinds = |by: &str| format!(r#"{{"format":"lithium-reachable","version":1,"by":"{by}"}}"#);
        let by_code = Own { by: Some(ReachableBy::Code), ..Own::FRESH };

        assert_eq!(own(&with_kind("worker")).unwrap(), Own { access: MachineAccess::Limited, ..by_code });
        assert_eq!(own(&with_kind("controller")).unwrap(), Own { access: BOTH_OFF, ..by_code });
        assert_eq!(own(&with_kind("both")).unwrap(), Own { access: BOTH_ON, ..by_code });
        assert_eq!(own(&before_kinds("code")).unwrap(), Own { access: BOTH_ON, ..by_code });
        assert_eq!(own(&before_kinds("nobody")).unwrap(), Own { access: BOTH_OFF, closed: true, ..Own::FRESH });

        // Nothing the file does not say outright is taken for full access.
        assert!(own(&with_kind("owner")).is_err());
        assert!(own(r#"{"format":"lithium-reachable","version":3,"by":"code"}"#).is_err());
        assert!(own(r#"{"format":"lithium-reachable","version":4,"access":"limited"}"#).is_err());
    }
}
