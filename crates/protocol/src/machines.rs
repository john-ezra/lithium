//! The machines protocol has a version of its own, [`MACHINES_VERSION`], so that pairing leaves the thread protocol's
//! version as it is. A local client chooses it with its first line, a [`ConnectionHello`]. A connection that came over
//! a link speaks only the thread protocol, so that no link is made from the far end of another.
//!
//! Membership runs both ways: every member reaches and allows every other, on the word of the member that added it.
//! Each daemon names the members itself, and every request and record on this machine names a member that way; between
//! daemons only keys cross. Whether a member is switched off, and this machine's agent link to it, are kept by this
//! daemon alone and copied to no other machine. A new member's agent link starts off, so that no agent here works on a
//! machine the user has not let it, and is in force only where [`LinkRule`] leaves it to the switch. A machine's
//! [`MachineKind`] is its own to write, and every member is told it with the group.
//!
//! A pairing code is 16 random bytes in Crockford's base32, `0123456789ABCDEFGHJKMNPQRSTVWXYZ`, most significant bit
//! first, five bits to a character, so its 26th character ends with two zero bits. It is read without regard to case,
//! ignoring hyphens and spaces, with `O` read as `0` and `I` and `L` as `1`. The pairing handshake's pre-shared key is
//! the BLAKE2s-256 hash of the ASCII bytes of [`CODE_LABEL`] followed by the code's 16 bytes.
//!
//! Between daemons, over TCP, the caller's first byte holds the format's version in its high four bits and the
//! connection's kind in its low four. The Noise prologue is the ASCII bytes of [`PROLOGUE`] followed by that byte, so
//! that a handshake made for another version or kind fails. Every later message is a frame: a two-byte big-endian
//! length, then one Noise message, of at most [`HANDSHAKE_FRAME`] bytes during the handshake. Every handshake payload
//! is empty. A target closes having sent nothing a connection of a kind it does not know, one it refuses, and one whose
//! handshake has not ended five seconds after it was accepted. The kinds:
//! - [`PAIRING`]: `Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s`, keyed by the code. The target then sends [`GRANTED`] or
//!   [`REFUSED`] and closes.
//! - [`TAILNET_PAIRING`]: `Noise_XX_25519_ChaChaPoly_BLAKE2s`, which proves nothing itself: the target goes on only
//!   where its own Tailscale says the connection's source is a device of its own user. The caller then sends
//!   [`JOIN_AT`] and a port, or [`JOIN`], and the target answers [`GRANTED`] or [`REFUSED`] and closes.
//! - [`LINK`]: `Noise_IK_25519_ChaChaPoly_BLAKE2s`, so that the target learns which member calls before it answers.
//!   Each transport message then carries up to [`LINK_PAYLOAD`] bytes of the linked connection, or none to keep it
//!   alive.
//! - [`GROUP`]: made as a link is, then one JSON request and one JSON answer to a transport message. A request of a
//!   `type` the target does not know is answered `{"type":"unknown"}`, so that an earlier daemon refuses a later
//!   request with nothing changed.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::net::{IpAddr, SocketAddr};

/// Raised by any change a peer of the previous version would misread.
pub const MACHINES_VERSION: u32 = 9;

/// Sent first by a client to speak the machines protocol, and answered with the daemon's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachinesHello {
    pub machines: u32,
}

impl MachinesHello {
    pub fn current() -> Self {
        Self { machines: MACHINES_VERSION }
    }

    pub fn is_compatible(&self) -> bool {
        self.machines == MACHINES_VERSION
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum ConnectionHello {
    Threads(crate::Hello),
    Machines(MachinesHello),
    Tools(crate::tools::ToolsHello),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachinesRequest {
    /// Good once and for five minutes. Answered with [`MachinesAnswer::Code`], or with [`MachinesAnswer::Refused`]
    /// where a member has that name.
    Allow { name: String },
    /// Answered with [`MachinesAnswer::Done`] once both sides keep it.
    Pair { name: String, address: SocketAddr, code: PairingCode },
    /// Answered with [`MachinesAnswer::Machines`].
    List,
    /// Removes the member for every member, telling the machine itself where it can be dialed and is switched on.
    /// Answered with [`MachinesAnswer::Done`] once this daemon has let go of it.
    Forget { name: String },
    /// Answered with [`MachinesAnswer::Done`] once linked, after which the connection carries the far daemon's
    /// connection unchanged, beginning with its `Hello`; or with [`MachinesAnswer::Unreachable`] or
    /// [`MachinesAnswer::Refused`].
    Link { name: String },
    /// As this machine's Tailscale lists them, contacting none of them. Answered with [`MachinesAnswer::Tailnet`], or
    /// with [`MachinesAnswer::Refused`] where Tailscale cannot be asked.
    Tailnet,
    /// Answered as [`MachinesRequest::Tailnet`] is. Also begins, answered by nothing, an exchange of rosters with every
    /// member that can be dialed and is switched on, one attempt each.
    Refresh,
    /// `device` is a name or address [`MachinesRequest::Tailnet`] lists. `port` defaults to [`SHARED_PORT`], and `name`
    /// to Tailscale's name for the device. A member already kept keeps its name, at the new address. Answered with
    /// [`MachinesAnswer::Paired`] once both sides keep it.
    PairTailnet { device: String, name: Option<String>, port: Option<u16> },
    /// Answered with [`MachinesAnswer::Reachability`].
    Reachability,
    /// Kept across restarts, and in force at once where this machine listens. Answered with
    /// [`MachinesAnswer::Reachability`] once kept, or with [`MachinesAnswer::Refused`], changing nothing.
    SetReachability { by: ReachableBy },
    /// `None` is this machine. Kept by `machine` across restarts, which a member is asked once to set, and which starts
    /// or stops its listening at once. Answered with [`MachinesAnswer::Kind`] as it then stands; with
    /// [`MachinesAnswer::Refused`] where `machine` names no member, or one that is not asked: switched off here, an
    /// earlier Lithium, or one nothing can dial, as a controller, whose kind is set on itself alone; or with
    /// [`MachinesAnswer::Unreachable`] where it did not answer.
    SetKind { machine: Option<String>, kind: MachineKind },
    /// Here alone, and kept across restarts. Off, the machine is told to stop each task this machine delegated there,
    /// each of which ends here as cancelled, and every link to it ends. Answered with [`MachinesAnswer::Switched`]
    /// within seconds, whether or not the machine answers.
    Switch { name: String, on: bool },
    /// `None` is this machine. A member is asked once, now, where it is switched on here and can be dialed. Answered
    /// with [`MachinesAnswer::AgentLinks`], or with [`MachinesAnswer::Refused`] where `machine` names no member.
    AgentLinks { machine: Option<String> },
    /// `None` is this machine. Kept by `from`, which a member is asked once to set. Off, the agents of `from` are not
    /// offered `to` and are refused work there, while a task already delegated there goes on to its end. Answered with
    /// the row of `from` as it then stands, which for a member that did not answer cannot say whether it set the link;
    /// or with [`MachinesAnswer::Refused`] where either names no member, the two are one machine, `from` holds no
    /// member `to`, or the two machines' kinds decide the link, as [`LinkRule`] has it.
    SetAgentLink { from: Option<String>, to: Option<String>, on: bool },
    /// Answered with [`MachinesAnswer::Done`], or with [`MachinesAnswer::Refused`] where the code is used, revoked, run
    /// out, or unknown.
    Revoke { code: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachinesAnswer {
    /// `id` is the number [`MachinesRequest::Revoke`] takes; `listening` is where the daemon listens now.
    Code {
        id: u64,
        code: PairingCode,
        seconds: u64,
        listening: Vec<SocketAddr>,
    },
    /// `not_told` counts tasks the machine could not be told to stop, which may still run there. Both ended here as
    /// cancelled. Switching on tells the machine nothing.
    Switched {
        told: u32,
        not_told: u32,
    },
    /// `members` leaves out this machine, in the order this daemon came to know them. `dialed_at` is empty where the
    /// group cannot dial this machine. `codes` are those still good and unused, oldest first.
    Machines {
        members: Vec<Member>,
        dialed_at: Vec<SocketAddr>,
        codes: Vec<UnusedCode>,
    },
    /// In the order of their names.
    Tailnet {
        devices: Vec<TailnetDevice>,
    },
    Paired {
        name: String,
        address: SocketAddr,
    },
    /// Of this machine. `by` is `None` where it was never set and the daemon was started with no place to listen: it
    /// then listens nowhere, though it is no controller. For a controller it is what holds once it is one no longer.
    Reachability {
        kind: MachineKind,
        by: Option<ReachableBy>,
        listening: Vec<SocketAddr>,
    },
    /// `None` is this machine.
    Kind {
        machine: Option<String>,
        kind: MachineKind,
    },
    AgentLinks(MachineAgentLinks),
    Done,
    /// In words for the user.
    Refused {
        reason: String,
    },
    /// The other machine did not answer, which may change. `reason` is in words for the user.
    Unreachable {
        reason: String,
    },
}

/// What a machine of the group is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineKind {
    /// Sat at, and sends work. Its daemon listens nowhere, a link another machine held to it ends, and a new thread
    /// starts on it only where the user picks it.
    Controller,
    /// Takes work, and sends none. Its daemon listens as that of [`Self::Both`] does, a new thread starts on it only
    /// where the user picks it, and it is not offered where a client lists the machines a thread could run on.
    Worker,
    /// What a machine is until it is set otherwise.
    #[default]
    Both,
}

impl MachineKind {
    pub fn is_both(&self) -> bool {
        *self == Self::Both
    }

    /// What this machine's kind and that of `to` make of the agent link from this one to it.
    pub fn link_to(self, to: Self) -> LinkRule {
        match (self, to) {
            (Self::Worker, _) => LinkRule::FromWorker,
            (_, Self::Controller) => LinkRule::IntoController,
            (_, Self::Worker) => LinkRule::IntoWorker,
            (_, Self::Both) => LinkRule::Switch,
        }
    }
}

/// Whether the agents of one machine may work on another: offered it, and let delegate a task there and read a thread
/// there. Where the two machines' kinds decide it, the switch the first machine keeps for the link stays as it was
/// last set, is not in force, and cannot be turned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkRule {
    /// Never: a worker's agents work on no other machine.
    FromWorker,
    /// Never: a controller takes no work.
    IntoController,
    /// Always: a worker takes the work of every other member's agents.
    IntoWorker,
    /// As the machine whose agents ask keeps it, off for a new member.
    Switch,
}

impl LinkRule {
    /// `None` where the link is a switch.
    pub fn decided(self) -> Option<bool> {
        match self {
            Self::FromWorker | Self::IntoController => Some(false),
            Self::IntoWorker => Some(true),
            Self::Switch => None,
        }
    }
}

/// How a machine proves itself when it pairs with this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReachableBy {
    /// A pairing over Tailscale with no code is closed unanswered.
    Code,
    /// Also a device of this machine's own Tailscale user, with no code.
    Tailscale,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// No other member has it here.
    pub name: String,
    /// Empty where it cannot be dialed, as a controller cannot.
    pub addresses: Vec<SocketAddr>,
    /// As the group last heard it from the machine.
    #[serde(default, skip_serializing_if = "MachineKind::is_both")]
    pub kind: MachineKind,
    /// Here alone: a member still, linked to by nothing of this machine's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// Whether this machine's agents may work there, as [`LinkRule`] has it.
    pub agent_link: bool,
    /// Whether a link stands now, either way.
    pub connected: bool,
    /// Seconds since the Unix epoch. Kept on this machine alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

impl Member {
    pub fn can_be_dialed(&self) -> bool {
        !self.addresses.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineAgentLinks {
    /// `None` is this machine.
    pub machine: Option<String>,
    #[serde(flatten)]
    pub held: AgentLinksState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "held", rename_all = "snake_case")]
pub enum AgentLinksState {
    /// Its link to each of its members that this daemon knows too, this machine first.
    Known {
        links: Vec<AgentLink>,
    },
    NotKnown {
        why: UnknownLinksReason,
    },
}

/// `to` is a member by this daemon's name for it, or this machine where `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLink {
    pub to: Option<String>,
    pub on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownLinksReason {
    SwitchedOff,
    CannotBeDialed,
    NoAnswer,
    /// It knows no such request, or closed unanswered, as a daemon of an earlier Lithium does.
    Earlier,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnusedCode {
    /// Unique among this daemon's codes while it runs.
    pub id: u64,
    pub name: String,
    /// Seconds since the Unix epoch.
    pub expires: u64,
}

/// Signed in as the same Tailscale user as this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailnetDevice {
    /// The first label of its tailnet name, or else its system's name for itself.
    pub name: String,
    /// IPv4 only.
    pub addresses: Vec<IpAddr>,
    pub online: bool,
    /// The member the group dials at one of `addresses`.
    pub member: Option<String>,
}

/// No control characters, since it is drawn in a terminal.
pub fn name_fault(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("a machine's name cannot be empty")
    } else if name.chars().count() > 64 {
        Some("a machine's name is at most 64 characters")
    } else if name.chars().any(char::is_control) {
        Some("a machine's name cannot hold control characters")
    } else if name.starts_with(char::is_whitespace) || name.ends_with(char::is_whitespace) {
        Some("a machine's name cannot begin or end with a space")
    } else {
        None
    }
}

pub const CODE_LABEL: &str = "lithium pairing code v1";

pub const PROLOGUE: &str = "lithium link";

pub const PAIRING: u8 = 0x11;

pub const LINK: u8 = 0x12;

pub const TAILNET_PAIRING: u8 = 0x13;

pub const GROUP: u8 = 0x14;

/// Sent by a caller pairing over Tailscale that listens nowhere it could be dialed back at.
pub const JOIN: u8 = 0;

/// Followed by a two-byte big-endian port, where the caller listens at the address the connection comes from or at
/// every address. A daemon of an earlier Lithium takes it as a pairing both ways.
pub const JOIN_AT: u8 = 1;

/// Sent by an earlier Lithium in place of [`JOIN_AT`], and taken as it.
pub const ONLY_BACK: u8 = 2;

/// The default port at a machine's Tailscale address, for listening and for pairing over Tailscale.
pub const SHARED_PORT: u16 = 7300;

/// With its 16-byte tag, fills the largest frame.
pub const LINK_PAYLOAD: usize = 65_535 - 16;

/// After this long sending nothing, a side of a link sends a message carrying no bytes.
pub const QUIET_FOR: std::time::Duration = std::time::Duration::from_secs(20);

/// After this long hearing nothing, a side of a link takes it as lost.
pub const SILENT_FOR: std::time::Duration = std::time::Duration::from_secs(75);

pub const ANSWERED_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

pub const HANDSHAKE_FRAME: usize = 256;

pub const GRANTED: u8 = 0;

pub const REFUSED: u8 = 1;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const CODE_LENGTH: usize = 26;

/// Nothing but [`PairingCode::written`] and its serialization shows it, its `Debug` included.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode([u8; 16]);

impl PairingCode {
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8; 16] {
        &self.0
    }

    pub fn written(&self) -> String {
        let mut written = String::new();
        for (at, character) in self.plain().chars().enumerate() {
            if at > 0 && at % 5 == 0 && at < 25 {
                written.push('-');
            }
            written.push(character);
        }
        written
    }

    fn plain(&self) -> String {
        let mut bits = self.0.iter().flat_map(|byte| (0..8).rev().map(move |at| (byte >> at) & 1)).chain([0, 0]);
        (0..CODE_LENGTH)
            .map(|_| {
                char::from(ALPHABET[usize::from((0..5).fold(0, |value, _| value << 1 | bits.next().unwrap_or(0)))])
            })
            .collect()
    }

    pub fn read(typed: &str) -> Result<Self, &'static str> {
        let mut values = Vec::with_capacity(CODE_LENGTH);
        for character in typed.chars().filter(|character| !matches!(character, '-' | ' ')) {
            values.push(value(character).ok_or("a pairing code holds only letters and digits, and no U")?);
        }
        if values.len() != CODE_LENGTH {
            return Err("a pairing code is 26 letters and digits");
        }
        let mut bits = values.iter().flat_map(|value| (0..5).rev().map(move |at| (value >> at) & 1));
        let mut bytes = [0; 16];
        for byte in &mut bytes {
            *byte = (0..8).fold(0, |byte, _| byte << 1 | bits.next().unwrap_or(0));
        }
        if bits.any(|bit| bit != 0) {
            return Err("a pairing code's last character is not one a code ends with");
        }
        Ok(Self(bytes))
    }
}

fn value(character: char) -> Option<u8> {
    let character = match character.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        other => other,
    };
    ALPHABET.iter().position(|letter| char::from(*letter) == character).map(|at| at as u8)
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PairingCode(..)")
    }
}

impl Serialize for PairingCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.plain())
    }
}

impl<'de> Deserialize<'de> for PairingCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Fixed words, never the text, which a decode error would otherwise carry to a log.
        Self::read(&String::deserialize(deserializer)?).map_err(|_| serde::de::Error::custom("not a pairing code"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_written_in_crockfords_alphabet_and_read_back_however_it_is_typed() {
        let mut bytes = [0; 16];
        bytes[0] = 0b1000_0100;
        bytes[15] = 0b0000_0111;
        let code = PairingCode::from_bytes(bytes);

        let written = code.written();

        // 10000 10000 ... and the last three bits, 111, followed by two zero bits: 11100.
        assert!(written.starts_with("GG") && written.ends_with('W') && written.len() == 30, "{written}");
        assert_eq!(PairingCode::read(&written), Ok(code.clone()));
        assert_eq!(PairingCode::read(&written.to_lowercase().replace('-', " ")), Ok(code.clone()));
        assert_eq!(
            PairingCode::read("iIlL1-11111-11111-11111-11111W"),
            PairingCode::read("1111111111111111111111111W")
        );
        assert_eq!(PairingCode::read("o0O00000000000000000000000"), Ok(PairingCode::from_bytes([0; 16])));
        for wrong in ["", "0000000000000000000000000", "0000000000000000000000000U", "00000000000000000000000001"] {
            assert!(PairingCode::read(wrong).is_err(), "{wrong:?} was taken");
        }
        assert_eq!(format!("{code:?}"), "PairingCode(..)");
    }
}
