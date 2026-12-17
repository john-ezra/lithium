//! Each file is one line of JSON naming its format and version; a file of another format or version is not read, and is
//! left as it is. Keys are X25519's, in lowercase hexadecimal. `group.json` keeps the roster in the order this daemon
//! came to know each machine.

use super::noise::{PrivateKey, PublicKey};
use super::roster::{Local, Roster};
use lithium_protocol::machines::{MachineKind, ReachableBy};
use lithium_protocol::{decode, encode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io;
use std::net::SocketAddr;
use std::path::Path;

pub(super) const KEY: &str = "key";
pub(super) const GROUP: &str = "group.json";
pub(super) const REACHABLE: &str = "reachable.json";
pub(super) const REACHES: &str = "reaches.json";
pub(super) const ALLOWED: &str = "allowed.json";

const VERSION: u32 = 1;
// An earlier daemon would silently drop removal evidence on its next write.
const GROUP_VERSION: u32 = 3;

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

/// Where none is kept yet, what the lists of an earlier Lithium make of it.
pub(super) fn read_group(directory: &Path) -> io::Result<Roster> {
    let Some((version, text)) = read_text(directory, GROUP, "lithium-group")? else {
        return read_before(directory);
    };
    if !matches!(version, VERSION | 2 | GROUP_VERSION) {
        return Err(unreadable(GROUP, format!("has unsupported group version {version}")));
    }
    decode::<GroupFile>(&text).map(|file| file.roster).map_err(|error| unreadable(GROUP, format!("is {error}")))
}

pub(super) fn write_group(directory: &Path, roster: &Roster) -> io::Result<()> {
    let file = GroupFile {
        format: "lithium-group".to_owned(),
        version: if roster.authority.is_some() { GROUP_VERSION } else { 2 },
        roster: roster.clone(),
    };
    crate::store::replace(&directory.join(GROUP), &encode(&file))
}

/// What a machine keeps of itself: its kind, and how a machine proves itself when it pairs with this one, which is
/// `None` until it is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Own {
    pub kind: MachineKind,
    pub by: Option<ReachableBy>,
    // An explicit opt-out in the old format overrides even a configured address until setup.
    pub closed: bool,
}

/// A daemon of a Lithium from before kinds reads version 1 alone, so one put back over this file listens nowhere.
const REACHABLE_VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
struct ReachableFile {
    format: String,
    version: u32,
    kind: MachineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<ReachableBy>,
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
            Ok(Some(Own { kind: file.kind, by: file.by, closed: false }))
        }
        VERSION => Ok(Some(match decode::<ReachableBefore>(&text).map_err(read)?.by {
            ReachedBefore::Nobody => Own { kind: MachineKind::Controller, by: None, closed: true },
            ReachedBefore::Code => Own { by: Some(ReachableBy::Code), ..Own::default() },
            ReachedBefore::Tailscale => Own { by: Some(ReachableBy::Tailscale), ..Own::default() },
        })),
        _ => Err(unreadable(
            REACHABLE,
            format!("is not in version {REACHABLE_VERSION} of the lithium-reachable format, which this lithiumd reads"),
        )),
    }
}

pub(super) fn write_reachable(directory: &Path, own: Own) -> io::Result<()> {
    let format = "lithium-reachable".to_owned();
    let file = ReachableFile { format, version: REACHABLE_VERSION, kind: own.kind, by: own.by };
    crate::store::replace(&directory.join(REACHABLE), &encode(&file))
}

/// Read only from `reaches.json`, which a Lithium from before the group kept.
#[derive(Deserialize)]
struct Reached {
    name: String,
    addresses: Vec<SocketAddr>,
    key: PublicKey,
    #[serde(default)]
    off: bool,
}

/// Read only from `allowed.json`, which a Lithium from before the group kept.
#[derive(Deserialize)]
struct Allowed {
    name: String,
    key: PublicKey,
    #[serde(default)]
    last_connected: Option<u64>,
}

#[derive(Deserialize)]
struct ListFile<T> {
    machines: Vec<T>,
}

/// A name two machines had, one in each list, is taken by the one reached. Neither list is changed.
fn read_before(directory: &Path) -> io::Result<Roster> {
    let reached =
        read::<ListFile<Reached>>(directory, REACHES, "lithium-reaches")?.map_or_else(Vec::new, |file| file.machines);
    let mut allowed =
        read::<ListFile<Allowed>>(directory, ALLOWED, "lithium-allowed")?.map_or_else(Vec::new, |file| file.machines);
    let mut roster = super::roster::Roster::default();
    for reached in reached {
        let also = allowed.iter().position(|allowed| allowed.key == reached.key).map(|at| allowed.remove(at));
        let last_connected = also.and_then(|allowed| allowed.last_connected);
        let local = Local { name: reached.name, off: reached.off, last_connected };
        roster.keep_before(reached.key, reached.addresses, local);
    }
    for allowed in allowed {
        let local = Local { name: allowed.name, off: false, last_connected: allowed.last_connected };
        roster.keep_before(allowed.key, Vec::new(), local);
    }
    Ok(roster)
}

pub(super) fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, at) in bytes.iter_mut().zip((0..64).step_by(2)) {
        *byte = u8::from_str_radix(&text[at..at + 2], 16).ok()?;
    }
    Some(bytes)
}

impl Serialize for PublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex(&self.0))
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse_hex(&text).map(Self).ok_or_else(|| serde::de::Error::custom("not a key"))
    }
}
