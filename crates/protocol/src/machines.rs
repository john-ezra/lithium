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
//! changes, with where the daemon listens, as [`crate::DaemonMessage::Reachability`].
//!
//! A link runs one way: one machine reaches another, which allows it to. Pairing by code links the machine that pairs,
//! the caller, to the other, the target: the caller reaches the target, and not the reverse. Pairing over Tailscale
//! links whichever [`Ways`] the client asks for: the caller to the target, the target back to the caller, or both, each
//! its own link. Each side names the other itself, so no name travels between them.
//!
//! A daemon keeps the machines it reaches and those it allows in two lists, and knows a machine in both, possibly by two
//! names, for one by its key. So it tells its clients of each machine once, as a [`Linked`], with each way it is linked.
//!
//! A machine this one reaches is switched on until [`MachinesRequest::Switch`] switches it off, which the daemon keeps
//! with the pairing: it stays kept, under its name, and the daemon links nothing to it, for an interface or for an
//! agent, until it is switched on again, when it links as before with nothing paired anew. Switching it off first
//! tells that machine to stop each task this daemon's agents delegated there that has yet to end, which is a request
//! that machine carries out, and then ends every link this daemon holds to it, so that this daemon holds no link to it
//! once it is off.
//!
//! Reaching a machine lets this machine's interface show and run its threads. Whether this machine's agents may work
//! there too is apart, the machine's agent link, one way, from this machine to that one, which the daemon keeps with
//! the pairing and [`MachinesRequest::SetAgentLink`] turns on or off. A machine this one comes to reach starts with
//! it off, so that no agent here works on a machine the user has not let it. Off, the daemon offers the machine to no
//! agent of its own, and refuses each that names it, but follows a task delegated there before to its end. A machine
//! switched off has no link made to it for anything, whatever its agent link says.
//!
//! Of a machine it allows, the daemon says whether it holds a link to this one now, and when it last
//! came to, which it keeps with the pairing, on this machine alone. And it lists the codes it made that no machine has
//! used, each by a number [`MachinesRequest::Revoke`] takes, so that a code not yet used can be taken back.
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
//! connection. A caller that finds the target's key is its own closes the connection before its last message, and a
//! caller that is to allow the target allows it before that message, in memory alone and while the pairing lasts, so
//! that the target, which may come to reach the caller as soon as it keeps it, is never refused, and keeps it only once
//! the pairing ends granted. Once the handshake ends, the caller sends one transport message: [`ONE_WAY`], or [`BOTH_WAYS`] or [`ONLY_BACK`] followed by
//! the port, two bytes big-endian and never 0, at which it listens at the address the connection comes from. The target
//! keeps the caller's key among the machines it allows, but for [`ONLY_BACK`], and, for [`BOTH_WAYS`] and
//! [`ONLY_BACK`], among those it reaches, at that address and port, under the name its own Tailscale gives the caller's
//! device, or, in a list that keeps the caller already, by the name it has there, at the new address, and answers with
//! one transport message, [`GRANTED`] once it keeps them, or [`REFUSED`] where another machine has that name in a list
//! that does not keep the caller already, or the lists could not be written, and closes the connection. A target of
//! machines version 2, which knows no [`ONLY_BACK`], closes the connection having answered nothing.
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
pub const MACHINES_VERSION: u32 = 6;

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
    /// Each machine this one is linked with, and each code it made that is yet to be used. Answered with
    /// [`MachinesAnswer::Machines`].
    List,
    /// Forgets the machine `name` in the list `side`, and, `both_ways`, in the other list too, where the daemon finds it
    /// by its key, ending every link a machine forgotten from the machines allowed holds to this one. Answered with
    /// [`MachinesAnswer::Done`].
    Forget { name: String, side: Side, both_ways: bool },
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
    /// name Tailscale gives it or by one of its addresses, dialing it at `port`, or at [`SHARED_PORT`] if `None`, and
    /// links the `ways` asked. This daemon keeps it as `name`, or as Tailscale names it if `None`, to reach if this
    /// machine is to reach it, and to allow if it is to reach this one, as the device's daemon keeps this machine by the
    /// name its own Tailscale gives it; each keeps a machine it keeps already by the name it has, at the new address.
    /// `known`, where given, is the machine this daemon keeps already to which the pairing adds the ways asked: it goes
    /// on only where the device answers with that machine's key, and otherwise keeps nothing, and asks the device
    /// nothing. Answered with [`MachinesAnswer::Paired`] once both sides keep the pairing.
    PairTailnet {
        device: String,
        name: Option<String>,
        port: Option<u16>,
        ways: Ways,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known: Option<Entry>,
    },
    /// How this machine can be reached. Answered with [`MachinesAnswer::Reachability`].
    Reachability,
    /// Sets how this machine can be reached to `by`, from now on and on every later start of the daemon, starting or
    /// stopping its listening at once. Answered with [`MachinesAnswer::Reachability`] once it is in force, or with
    /// [`MachinesAnswer::Refused`], changing nothing, where it cannot be kept or the daemon has nowhere to listen.
    SetReachability { by: ReachableBy },
    /// Switches the machine `name`, which this one reaches, on or off, from now on and on every later start of the
    /// daemon. Off, it stays kept, the machine is told to stop each task delegated there from this machine that has
    /// yet to end, each of which ends here as cancelled, every link this daemon holds to it ends, and a
    /// [`MachinesRequest::Link`] to it is refused. Answered with [`MachinesAnswer::Switched`], within seconds, whether
    /// or not the machine answers.
    Switch { name: String, on: bool },
    /// Turns the agent link to the machine `name`, which this one reaches, on or off, from now on and on every later
    /// start of the daemon. Off, this machine's agents are not offered it, and a delegation, a read of a thread there,
    /// or a question of what runs there, from any of them, is refused; a task already delegated there goes on and is
    /// followed to its end. Answered with [`MachinesAnswer::Done`].
    SetAgentLink { name: String, on: bool },
    /// Revokes the code numbered `code`, which no machine can pair with from then on. Answered with
    /// [`MachinesAnswer::Done`], or with [`MachinesAnswer::Refused`] where the daemon holds no such code, as one used,
    /// revoked, or run out.
    Revoke { code: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachinesAnswer {
    /// The code an [`MachinesRequest::Allow`] made, good for `seconds`, the number the daemon lists it by, and the
    /// addresses the daemon listens at now.
    Code {
        id: u64,
        code: PairingCode,
        seconds: u64,
        listening: Vec<SocketAddr>,
    },
    /// A [`MachinesRequest::Switch`] is in force. Switching off told the machine to stop `told` tasks delegated to it,
    /// whose turns there end as that machine carries the stop out, and could not tell it to stop `not_told` more, as
    /// where it cannot be reached or does not answer in time, which may still run there; each of either ended here as
    /// cancelled. Switching on tells it nothing.
    Switched {
        told: u32,
        not_told: u32,
    },
    /// Each machine this one is linked with, the machines it reaches first, in the order it keeps them, and then
    /// those that only reach it, and each code it made that is good still and yet to be used, in the order they were
    /// made. Where the daemon listens is [`MachinesAnswer::Reachability`]'s to say.
    Machines {
        machines: Vec<Linked>,
        codes: Vec<UnusedCode>,
    },
    /// The devices a [`MachinesRequest::Tailnet`] asked for, in the order of their names, and this machine's own
    /// addresses on the tailnet, as its Tailscale gives them, which [`reached_back_at`] crosses with where the daemon
    /// listens.
    Tailnet {
        devices: Vec<TailnetDevice>,
        own: Vec<IpAddr>,
    },
    /// The pairing a [`MachinesRequest::PairTailnet`] made: the name this daemon keeps the device by, and the address
    /// it dialed it at, at which it reaches it if it does.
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

/// A machine as one of the two lists keeps it: the list, and the name it has there, which no other machine has there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub side: Side,
    pub name: String,
}

/// A machine this one reaches, and where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reached {
    pub name: String,
    pub addresses: Vec<SocketAddr>,
    /// Whether it is switched off: kept, and linked to by nothing of this machine's until it is switched on again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// Whether this machine's agents may work there, its agent link. A daemon that says nothing of it lets every
    /// agent of its own work on every machine it reaches, as one did before agent links were kept.
    #[serde(default = "agents_may")]
    pub agent_link: bool,
}

fn agents_may() -> bool {
    true
}

/// A machine allowed to reach this one, and how its links to this one stand.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowed {
    pub name: String,
    /// Whether it holds a link to this one now.
    pub connected: bool,
    /// When it last came to hold a link to this one where it held none, in seconds since the Unix epoch, if it ever
    /// has since it was paired, as the daemon keeps with the pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

/// A code the daemon made for one machine to pair with this one, which none has used yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnusedCode {
    /// The number [`MachinesRequest::Revoke`] takes, which no other code of this daemon has while it runs.
    pub id: u64,
    /// The name this machine will know the machine that uses it by.
    pub name: String,
    /// When it runs out, in seconds since the Unix epoch.
    pub expires: u64,
}

/// A machine this one is linked with, which the daemon knows for one by its key, and each way it is linked: never
/// neither.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Linked {
    /// The name this machine reaches it by, and where, if this machine reaches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaches: Option<Reached>,
    /// The name this machine allows it to reach this one under, and how its links stand, if it may.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed: Option<Allowed>,
}

impl Linked {
    /// The name it is shown by: the one it is reached by, or else the one it is allowed under.
    pub fn name(&self) -> &str {
        self.reaches.as_ref().map(|reached| reached.name.as_str()).or(self.allowed_as()).unwrap_or_default()
    }

    /// The name it is allowed to reach this machine under, if it may.
    pub fn allowed_as(&self) -> Option<&str> {
        self.allowed.as_ref().map(|allowed| allowed.name.as_str())
    }

    /// Whether this machine reaches it and it is switched off.
    pub fn is_off(&self) -> bool {
        self.reaches.as_ref().is_some_and(|reached| reached.off)
    }
}

/// Which ways a pairing over Tailscale links two machines: the caller is the machine that pairs, the target the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ways {
    /// The caller reaches the target.
    There,
    /// The target reaches the caller.
    Back,
    /// Both.
    Both,
}

impl Ways {
    /// Whether the caller comes to reach the target.
    pub fn there(self) -> bool {
        matches!(self, Self::There | Self::Both)
    }

    /// Whether the target comes to reach the caller.
    pub fn back(self) -> bool {
        matches!(self, Self::Back | Self::Both)
    }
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

/// What a caller pairing over Tailscale sends, before its port, for a pairing that links only the target to it.
pub const ONLY_BACK: u8 = 2;

/// The port at which every install listens at its Tailscale address unless told another, and which pairing over
/// Tailscale dials unless given another.
pub const SHARED_PORT: u16 = 7300;

/// The port at which a daemon listening at `listening` listens at its IPv4 address among `own`, its addresses on the
/// tailnet, or at every address: where another machine, which a pairing over Tailscale dials over IPv4, reaches it back
/// at the address it was dialed from. `None` where it listens at neither, so that it cannot be linked back to.
pub fn reached_back_at(own: &[IpAddr], listening: &[SocketAddr]) -> Option<u16> {
    let reached = |ip: IpAddr| ip.is_unspecified() || ip.is_ipv4() && own.contains(&ip);
    listening.iter().find(|bound| reached(bound.ip())).map(SocketAddr::port)
}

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
