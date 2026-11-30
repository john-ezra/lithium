//! The files of `machines` in the state directory, each one line of JSON:
//!
//! ```text
//! key              {"format":"lithium-key","version":1,"private":"<64 hex digits>"}
//! group.json       {"format":"lithium-group","version":1,"members":[{"key":"<64 hex digits>","name":"Mac mini","joining":1764540000,"found":{"at":["192.0.2.7:7300"],"stamp":1764540000},"listens":{"at":[],"stamp":0},"here":{"name":"Mac mini","agent_link":true,"last_connected":1764540000}}]}
//! reachable.json   {"format":"lithium-reachable","version":1,"by":"code"}
//! ```
//!
//! A key is X25519's, in lowercase hexadecimal: `key` holds this machine's private key, made once, and the roster the
//! other machines' public keys. `group.json` is the roster, as [`super::roster`] says, in the order this daemon came
//! to know each machine: each entry as the protocol crate's `machines` documentation writes it, and, under `"here"`,
//! of each member but this machine, what is this daemon's own: the name it knows the member by, `"off":true` where it
//! is switched off and nothing where it is on, `"agent_link"`, `true` or `false`, and, once a link has stood between
//! the two, `"last_connected"`, in seconds since the Unix epoch, when one last came to stand where none stood. A removed
//! machine's entry has `"removed":true` and no `"here"`, and so has this machine's own none. `reachable.json` holds how
//! other machines can reach this one, `nobody`, `code`, or `tailscale`, once the user has set it, and is not there
//! before. A file of another format or version is not read, and is left as it is.
//!
//! A daemon of a Lithium before the group kept two lists in place of the roster, and the first daemon of this one
//! that finds no `group.json` reads them, as [`read_before`] says, and leaves them as they are, unread from then on:
//!
//! ```text
//! reaches.json     {"format":"lithium-reaches","version":1,"machines":[{"name":"Mac mini","addresses":["192.0.2.7:7300"],"key":"<64 hex digits>","agent_link":true}]}
//! allowed.json     {"format":"lithium-allowed","version":1,"machines":[{"name":"Framework","key":"<64 hex digits>","access":"full_control","last_connected":1764540000}]}
//! ```

use super::noise::{PrivateKey, PublicKey};
use super::roster::{Kept, Local};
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
    members: Vec<Kept>,
}

/// What the file `name`, whose format is `format`, holds, read from `directory`; `None` if it is not there.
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

/// The roster kept, or, where none is yet, what the lists of an earlier Lithium make of it.
pub(super) fn read_group(directory: &Path) -> io::Result<Vec<Kept>> {
    match read::<GroupFile>(directory, GROUP, "lithium-group")? {
        Some(file) => Ok(file.members),
        None => read_before(directory),
    }
}

pub(super) fn write_group(directory: &Path, members: &[Kept]) -> io::Result<()> {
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

/// A machine an earlier Lithium reached.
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

/// A machine an earlier Lithium allowed to reach it.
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

/// The roster the two lists of an earlier Lithium make: each machine in either a member, those reached first, in
/// their order, and then those only allowed, in theirs, each under the name this daemon had for it, the one it reached
/// it by where it had both, found at the addresses it reached it at, or none, its switch and its agent link as they
/// were, one only allowed switched on and with no agent link, as it had none, and when it last connected as allowed
/// kept it, each as [`super::roster::Roster::keep_before`] takes it. A name two machines had, one in each list, is
/// taken by the one reached, and the other is named as a member learned of is. Neither list is changed.
fn read_before(directory: &Path) -> io::Result<Vec<Kept>> {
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
