//! The machines protocol: what `lithium pair` says to its own daemon, apart from the thread protocol and with a
//! version of its own, [`MACHINES_VERSION`], so that pairing leaves the thread protocol's version as it is.
//!
//! A local connection begins as every one does, with the daemon's [`Hello`](crate::Hello). The client's first line
//! then says which protocol the connection speaks ([`Opening`]): its own `Hello`, for the thread protocol, or a
//! [`MachinesHello`], for this one, which the daemon answers with its own. The client then sends [`MachinesRequest`]s,
//! and the daemon answers each, in order, with a [`MachinesAnswer`], until a [`MachinesRequest::Link`] it answers with
//! [`MachinesAnswer::Done`] makes the connection one with another machine's daemon. A connection that came over a link
//! speaks only the thread protocol, so no link is made from the far end of another.
//!
//! How other machines can reach this one is the user's setting, [`ReachableBy`], which [`MachinesRequest::Reachability`]
//! reads and [`MachinesRequest::SetReachability`] sets, and which every local client following the list hears of as it
//! changes, as [`crate::DaemonMessage::Reachability`].
//!
//! Pairing by code is one-way: the machine that pairs, the caller, reaches the other, the target, and not the reverse.
//! Pairing over Tailscale goes both ways unless the client asks for one: the caller reaches and allows the target, and
//! the target reaches and allows the caller. Each side names the other itself, so no name travels between them.
//!
//! # The pairing code
//!
//! 16 random bytes, written as 26 characters of Crockford's base32 alphabet, `0123456789ABCDEFGHJKMNPQRSTVWXYZ`, the
//! bytes taken in order and each from its most significant bit, five bits to a character, so that the last character
//! holds the last three bits followed by two that must be zero. It is read without regard to case, with hyphens and
//! spaces ignored, and with `O` read as `0` and `I` and `L` as `1`; anything else is refused. It is shown in groups of
//! five, the last of six, joined by hyphens. The pre-shared key of the pairing handshake is the BLAKE2s-256 hash of the
//! ASCII bytes of [`CODE_LABEL`] followed by the code's 16 bytes.
//!
//! # The link format
//!
//! What one daemon sends another over TCP. The caller's first byte gives the format's version, in its high four
//! bits, and the kind of connection, in its low four: [`PAIRING`], [`TAILNET_PAIRING`], or [`LINK`]. The Noise prologue is the ASCII bytes
//! of [`PROLOGUE`] followed by that byte, so that a handshake made for another version or kind fails. After the byte
//! every message is a frame: a two-byte big-endian length, then that many bytes, one Noise message, of at most
//! [`HANDSHAKE_FRAME`] bytes while the handshake lasts.
//!
//! A pairing is `Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s`, with the pre-shared key the code gives and every handshake
//! payload empty. A target that cannot read the caller's first message with a code it holds, as for a wrong, used,
//! or expired code, closes the connection having sent nothing, and so does one whose handshake has not ended five
//! seconds after it accepted the connection. A caller that finds the target's key is its own closes the connection
//! before its last message. Once the handshake ends, the target sends one transport message, [`GRANTED`] once it
//! keeps the caller's key, or [`REFUSED`], and closes the connection.
//!
//! A pairing over Tailscale is `Noise_XX_25519_ChaChaPoly_BLAKE2s`, every handshake payload empty, and proves nothing
//! of itself: Tailscale on each machine is the proof. The caller dials an address its own Tailscale gives a device
//! signed in as the same Tailscale user as the caller's machine, neither tagged nor shared in. The target, having read
//! the first byte and nothing more, goes on only for a connection that came in at one of the addresses its own
//! Tailscale gives it, and asks its Tailscale who is at the far end of that TCP connection, by its source address and
//! port, and goes on only for such a device of its own user that holds that source address; for any other, or where
//! its Tailscale cannot say, it closes the connection having sent nothing, and so does one whose handshake has not ended five seconds after it accepted the
//! connection. A caller that finds the target's key is its own closes the connection before its last message. Once the
//! handshake ends, the caller sends one transport message: [`ONE_WAY`], or [`BOTH_WAYS`] followed by the port, two
//! bytes big-endian and never 0, at which it listens at the address the connection comes from. The target keeps the
//! caller's key among the machines it allows, and, both ways, among those it reaches, at that address and port, under
//! the name its own Tailscale gives the caller's device, or, in a list that keeps the caller already, by the name it
//! has there, at the new address, and answers with one transport message, [`GRANTED`] once it keeps them, or
//! [`REFUSED`] where another machine has that name in a list that does not keep the caller already, or the lists could
//! not be written, and closes the connection.
//!
//! A link is `Noise_IK_25519_ChaChaPoly_BLAKE2s`, every handshake payload empty: the caller knows the target's key
//! from pairing, and sends its own in the first message, so that the target learns which of the machines it allows is
//! calling, if any, before it answers. A target that cannot read the first message, or finds the caller's key not
//! among those it allows, closes the connection having sent nothing, and so does one whose handshake has not ended
//! five seconds after it accepted the connection. Once the handshake ends, each side's transport messages carry, in
//! order, the bytes of the connection the link carries, at most [`LINK_PAYLOAD`] in one: the caller's are what its
//! client wrote, beginning with the line after its [`MachinesRequest::Link`], and the target's what its daemon wrote,
//! beginning with its `Hello`. A side that has sent nothing for [`QUIET_FOR`] sends a transport message carrying no
//! bytes, and one that has heard nothing for [`SILENT_FOR`] takes the link as lost and closes it. A side whose
//! connection ends closes the link once it has sent what came before the end, and a side whose link closes ends its
//! connection once it has passed on what came before.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::net::{IpAddr, SocketAddr};

/// The version of the machines protocol's messages. Any change a peer of the previous version would misread raises
/// it.
pub const MACHINES_VERSION: u32 = 3;

/// The line a client sends first to speak the machines protocol, and the line the daemon answers it with.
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

/// A client's first line, which says which protocol its connection speaks.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Opening {
    Threads(crate::Hello),
    Machines(MachinesHello),
    Tools(crate::tools::ToolsHello),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachinesRequest {
    /// Makes a pairing code, good once and for five minutes, for one machine, which this daemon will know as `name`
    /// and allow to reach it. Answered with [`MachinesAnswer::Code`].
    Allow { name: String },
    /// Pairs with the machine at `address` with the code it made, and keeps it as `name`, to reach at that address.
    /// Answered with [`MachinesAnswer::Done`] once both sides keep the pairing.
    Pair { name: String, address: SocketAddr, code: PairingCode },
    /// Both lists. Answered with [`MachinesAnswer::Machines`].
    List,
    /// Forgets the machine `name` in the list `side`, ending every link a machine forgotten from the machines allowed
    /// holds to this one. Answered with [`MachinesAnswer::Done`].
    Forget { name: String, side: Side },
    /// Links this connection to the daemon of the machine `name`, which this one reaches. Answered with
    /// [`MachinesAnswer::Done`] once linked, after which the connection carries, both ways and unchanged, what the
    /// far daemon's connection does, which begins, as every connection does, with that daemon's `Hello`; or with
    /// [`MachinesAnswer::Unreachable`] or [`MachinesAnswer::Refused`].
    Link { name: String },
    /// The devices on the tailnet signed in as the same Tailscale user as this machine, as this machine's Tailscale
    /// lists them, contacting none of them. Answered with [`MachinesAnswer::Tailnet`], or with
    /// [`MachinesAnswer::Refused`] where Tailscale cannot be asked, as where it is not installed, not running, or
    /// signed out.
    Tailnet,
    /// Pairs over Tailscale with no code with `device`, one of the devices [`MachinesRequest::Tailnet`] lists, by the
    /// name Tailscale gives it or by one of its addresses, dialing it at `port`, or at [`SHARED_PORT`] if `None`. This
    /// daemon keeps it as `name`, or as Tailscale names it if `None`, to reach, and, `both_ways`, to allow, as the
    /// device's daemon keeps this machine by the name its own Tailscale gives it; each keeps a machine it keeps already
    /// by the name it has, at the new address. Answered with
    /// [`MachinesAnswer::Paired`] once both sides keep the pairing.
    PairTailnet { device: String, name: Option<String>, port: Option<u16>, both_ways: bool },
    /// How this machine can be reached. Answered with [`MachinesAnswer::Reachability`].
    Reachability,
    /// Sets how this machine can be reached to `by`, from now on and on every later start of the daemon, starting or
    /// stopping its listening at once. Answered with [`MachinesAnswer::Reachability`] once it is in force, or with
    /// [`MachinesAnswer::Refused`], changing nothing, where it cannot be kept or the daemon has nowhere to listen.
    SetReachability { by: ReachableBy },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachinesAnswer {
    /// The code an [`MachinesRequest::Allow`] made, good for `seconds`, and the addresses the daemon listens at now.
    Code {
        code: PairingCode,
        seconds: u64,
        listening: Vec<SocketAddr>,
    },
    /// Both lists.
    Machines {
        reaches: Vec<Reached>,
        allowed: Vec<String>,
    },
    /// The devices a [`MachinesRequest::Tailnet`] asked for, in the order of their names.
    Tailnet {
        devices: Vec<TailnetDevice>,
    },
    /// The pairing a [`MachinesRequest::PairTailnet`] made: the name this daemon keeps the device by, and the address
    /// it reaches it at.
    Paired {
        name: String,
        address: SocketAddr,
    },
    /// How this machine can be reached, and the addresses the daemon listens at now.
    Reachability {
        by: ReachableBy,
        listening: Vec<SocketAddr>,
    },
    Done,
    /// A request the daemon will not carry out, or could not, and why, in words for the user.
    Refused {
        reason: String,
    },
    /// A link the daemon could not make because the other machine did not answer, which may change, and why, in words
    /// for the user.
    Unreachable {
        reason: String,
    },
}

/// One of the two lists of machines a daemon keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The machines this one reaches.
    Reaches,
    /// The machines allowed to reach this one.
    Allowed,
}

/// Which other machines can reach this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReachableBy {
    /// None: the daemon listens nowhere, and a link another machine held to it ends.
    Nobody,
    /// A machine that pairs with a code, and one this machine allows, which links to it. A pairing over Tailscale with
    /// no code is closed, having been sent nothing.
    Code,
    /// As [`ReachableBy::Code`], and also a device of this machine's own Tailscale user, which pairs with no code.
    Tailscale,
}

/// A machine this one reaches, and where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reached {
    pub name: String,
    pub addresses: Vec<SocketAddr>,
}

/// A device on the tailnet signed in as the same Tailscale user as this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailnetDevice {
    /// What Tailscale calls it: the first label of its name on the tailnet, or else the name its system gives itself.
    pub name: String,
    /// Its IPv4 addresses on the tailnet, as Tailscale gives them.
    pub addresses: Vec<IpAddr>,
    /// Whether Tailscale says it is online.
    pub online: bool,
    /// The name of the machine this one reaches at one of those addresses, if it reaches one.
    pub reached: Option<String>,
}

/// Why `name` cannot name a machine, if it cannot: it must hold at least one character and at most 64, none of them
/// a control character, since it is drawn in a terminal, and neither begin nor end with white space.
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

/// What is hashed with a pairing code's bytes to make the handshake's pre-shared key.
pub const CODE_LABEL: &str = "lithium pairing code v1";

/// What the Noise prologue begins with, before the connection's first byte.
pub const PROLOGUE: &str = "lithium link";

/// The first byte of a pairing: format version 1, kind 1.
pub const PAIRING: u8 = 0x11;

/// The first byte of a link: format version 1, kind 2.
pub const LINK: u8 = 0x12;

/// The first byte of a pairing over Tailscale: format version 1, kind 3.
pub const TAILNET_PAIRING: u8 = 0x13;

/// What a caller pairing over Tailscale sends for a pairing one way.
pub const ONE_WAY: u8 = 0;

/// What a caller pairing over Tailscale sends, before its port, for a pairing both ways.
pub const BOTH_WAYS: u8 = 1;

/// The port at which every install listens at its Tailscale address unless told another, and which pairing over
/// Tailscale dials unless given another.
pub const SHARED_PORT: u16 = 7300;

/// The most bytes of the connection one transport message of a link carries, which with its tag fills the largest
/// frame.
pub const LINK_PAYLOAD: usize = 65_535 - 16;

/// How long a side of a link that has sent nothing waits before it sends a message carrying no bytes.
pub const QUIET_FOR: std::time::Duration = std::time::Duration::from_secs(20);

/// How long a side of a link waits to hear anything before it takes the link as lost.
pub const SILENT_FOR: std::time::Duration = std::time::Duration::from_secs(75);

/// The most bytes a handshake frame may hold, on both ends.
pub const HANDSHAKE_FRAME: usize = 256;

/// The target's answer when it keeps the caller's key.
pub const GRANTED: u8 = 0;

/// The target's answer when it does not.
pub const REFUSED: u8 = 1;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const CODE_LENGTH: usize = 26;

/// A one-time pairing code. Nothing but [`PairingCode::written`] and its serialization shows it, its `Debug` included,
/// so that it is shown only where it is meant to be.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode([u8; 16]);

impl PairingCode {
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// The code as it is shown to the user: in groups of five characters, the last of six, joined by hyphens.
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

    /// The code `typed` writes, read as the module's documentation says, or why it is none.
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

/// The value of `character` in the code's alphabet.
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
