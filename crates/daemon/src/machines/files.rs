//! The four files of `machines` in the state directory, each one line of JSON:
//!
//! ```text
//! key              {"format":"lithium-key","version":1,"private":"<64 hex digits>"}
//! reaches.json     {"format":"lithium-reaches","version":1,"machines":[{"name":"Mac mini","addresses":["192.0.2.7:7300"],"key":"<64 hex digits>"}]}
//! allowed.json     {"format":"lithium-allowed","version":1,"machines":[{"name":"Framework","key":"<64 hex digits>","access":"full_control"}]}
//! reachable.json   {"format":"lithium-reachable","version":1,"by":"code"}
//! ```
//!
//! A key is X25519's, in lowercase hexadecimal: `key` holds this machine's private key, made once, and each list the
//! other machines' public keys. A machine this one reaches that is switched off has `"off":true` after its key, and one
//! switched on has no such member, as a file written before a machine could be switched off has none. Each machine this
//! one reaches has `"agent_link":true` or `"agent_link":false` last, whether this machine's agents may work there, and
//! one without it, as in a file written before the agent link was kept, is read as on, so that agents keep what they
//! could do there; a machine that comes to be reached is kept with it off. A machine this
//! one allows has `"last_connected":<seconds since the Unix epoch>` after its access once it has held a link to this
//! one, the time it last came to hold one where it held none, and no such member before, as a file written before
//! the time was kept has none; it goes with the machine's entry, and so with the pairing. Only full control is
//! granted yet; the level is kept so that the format need not change once others are. `reachable.json`
//! holds how other machines can reach this one, `nobody`, `code`, or `tailscale`, once the user has set it, and is not
//! there before. A file of another format or version is not read, and is left as it is.

use super::noise::{PrivateKey, PublicKey};
use lithium_protocol::machines::ReachableBy;
use lithium_protocol::{decode, encode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io;
use std::net::SocketAddr;
use std::path::Path;

pub(super) const KEY: &str = "key";
pub(super) const REACHES: &str = "reaches.json";
pub(super) const ALLOWED: &str = "allowed.json";
pub(super) const REACHABLE: &str = "reachable.json";

const VERSION: u32 = 1;

/// A machine this one reaches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Reach {
    pub name: String,
    pub addresses: Vec<SocketAddr>,
    pub key: PublicKey,
    /// Whether it is switched off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// Whether this machine's agents may work there.
    #[serde(default = "kept_before")]
    pub agent_link: bool,
}

impl Reach {
    /// A machine this one comes to reach, as `name`, at `address`, switched on, and with no agent link.
    pub fn new(name: String, address: SocketAddr, key: PublicKey) -> Self {
        Self { name, addresses: vec![address], key, off: false, agent_link: false }
    }
}

/// The agent link of a machine kept before it was: on.
fn kept_before() -> bool {
    true
}

/// A machine allowed to reach this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Allowed {
    pub name: String,
    pub key: PublicKey,
    pub access: Access,
    /// When it last came to hold a link to this machine where it held none, in seconds since the Unix epoch, if it
    /// ever has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Access {
    FullControl,
}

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
struct ListFile<T> {
    format: String,
    version: u32,
    machines: Vec<T>,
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

pub(super) fn read_reaches(directory: &Path) -> io::Result<Vec<Reach>> {
    Ok(read::<ListFile<Reach>>(directory, REACHES, "lithium-reaches")?.map_or_else(Vec::new, |file| file.machines))
}

pub(super) fn write_reaches(directory: &Path, machines: Vec<Reach>) -> io::Result<()> {
    let file = ListFile { format: "lithium-reaches".to_owned(), version: VERSION, machines };
    crate::store::replace(&directory.join(REACHES), &encode(&file))
}

pub(super) fn read_allowed(directory: &Path) -> io::Result<Vec<Allowed>> {
    Ok(read::<ListFile<Allowed>>(directory, ALLOWED, "lithium-allowed")?.map_or_else(Vec::new, |file| file.machines))
}

pub(super) fn write_allowed(directory: &Path, machines: Vec<Allowed>) -> io::Result<()> {
    let file = ListFile { format: "lithium-allowed".to_owned(), version: VERSION, machines };
    crate::store::replace(&directory.join(ALLOWED), &encode(&file))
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
