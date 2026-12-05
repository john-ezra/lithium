//! Each file is one line of JSON naming its format and version; a file of another format or version is not read, and is
//! left as it is. Keys are X25519's, in lowercase hexadecimal. `group.json` keeps the roster in the order this daemon
//! came to know each machine.

use super::noise::{PrivateKey, PublicKey};
use super::roster::{Local, StoredMember};
use lithium_protocol::machines::ReachableBy;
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
    members: Vec<StoredMember>,
}

/// `None` if it is not there; an error if it is of another format or version.
fn read<T: DeserializeOwned>(directory: &Path, name: &str, format: &str) -> io::Result<Option<T>> {
    let bytes = match std::fs::read(directory.join(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        bytes => bytes?,
    };
    let unreadable = |why: String| io::Error::new(io::ErrorKind::InvalidData, format!("machines/{name} {why}"));
    let text = std::str::from_utf8(&bytes).map_err(|_| unreadable("is not UTF-8 text".to_owned()))?;
    let identity: Identity = decode(text).map_err(|error| unreadable(format!("is {error}")))?;
    if identity.format != format || identity.version != VERSION {
        return Err(unreadable(format!(
            "is not in version {VERSION} of the {format} format, which this lithiumd reads"
        )));
    }
    decode(text).map(Some).map_err(|error| unreadable(format!("is {error}")))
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
pub(super) fn read_group(directory: &Path) -> io::Result<Vec<StoredMember>> {
    match read::<GroupFile>(directory, GROUP, "lithium-group")? {
        Some(file) => Ok(file.members),
        None => read_before(directory),
    }
}

pub(super) fn write_group(directory: &Path, members: &[StoredMember]) -> io::Result<()> {
    let file = GroupFile { format: "lithium-group".to_owned(), version: VERSION, members: members.to_vec() };
    crate::store::replace(&directory.join(GROUP), &encode(&file))
}

#[derive(Serialize, Deserialize)]
struct ReachableFile {
    format: String,
    version: u32,
    by: ReachableBy,
}

pub(super) fn read_reachable(directory: &Path) -> io::Result<Option<ReachableBy>> {
    Ok(read::<ReachableFile>(directory, REACHABLE, "lithium-reachable")?.map(|file| file.by))
}

pub(super) fn write_reachable(directory: &Path, by: ReachableBy) -> io::Result<()> {
    let file = ReachableFile { format: "lithium-reachable".to_owned(), version: VERSION, by };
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
    /// Absent where it was kept before agent links were, which reads as on, so that agents keep what they could do.
    #[serde(default = "kept_before")]
    agent_link: bool,
}

fn kept_before() -> bool {
    true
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
fn read_before(directory: &Path) -> io::Result<Vec<StoredMember>> {
    let reached =
        read::<ListFile<Reached>>(directory, REACHES, "lithium-reaches")?.map_or_else(Vec::new, |file| file.machines);
    let mut allowed =
        read::<ListFile<Allowed>>(directory, ALLOWED, "lithium-allowed")?.map_or_else(Vec::new, |file| file.machines);
    let mut roster = super::roster::Roster::default();
    for reached in reached {
        let also = allowed.iter().position(|allowed| allowed.key == reached.key).map(|at| allowed.remove(at));
        let last_connected = also.and_then(|allowed| allowed.last_connected);
        let local = Local { name: reached.name, off: reached.off, agent_link: reached.agent_link, last_connected };
        roster.keep_before(reached.key, reached.addresses, local);
    }
    for allowed in allowed {
        let local = Local { name: allowed.name, off: false, agent_link: false, last_connected: allowed.last_connected };
        roster.keep_before(allowed.key, Vec::new(), local);
    }
    Ok(roster.into_kept())
}

fn hex(bytes: &[u8; 32]) -> String {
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
