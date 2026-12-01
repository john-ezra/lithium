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
//! # The group
//!
//! The machines running Lithium that the user has brought together are one group, and every member reaches every
//! other and allows every other to reach it: membership runs both ways, so nothing between two members has a direction
//! but the agent link below. A machine comes into the group by pairing with any member, by code or over Tailscale,
//! after which the two exchange what each knows of the group, so that each side's whole group learns of the other's and
//! two groups joined are one. Every member then comes to reach and allow it with no pairing of its own, on the word of
//! the member that added it. [`MachinesRequest::Forget`] removes a member from the group for every member, each of
//! which ends every link to and from it as it hears; the machine removed, once told, keeps a group of itself alone.
//! How the members settle on one group, the link format below says.
//!
//! Each daemon knows a member by its key, and names it itself: a name it gave a member it keeps for as long as that
//! machine is a member, with no rename, and every request, and every record kept on this machine, names the member by
//! it. A daemon that learns of a member from another takes the name that member's entry gives it, which is the name
//! the daemon that wrote the entry knows it by, or, where it names another member so already, that name followed by a
//! space and the lowest number from 2 up that names none. A name the user typed is refused where another member has
//! it here.
//!
//! What else this daemon holds of a member is its own and copied to no other machine: whether it is switched off, its
//! agent link, which it says only to a member that asks, as below, and when it last connected. A member is switched on until [`MachinesRequest::Switch`] switches it off:
//! it stays a member, under its name, and this daemon links nothing to it, for an interface or for an agent, and dials
//! it for nothing, until it is switched on again, when it links as before with nothing paired anew. Switching it off
//! first tells that machine to stop each task this daemon's agents delegated there that has yet to end, which is a
//! request that machine carries out, and then ends every link this daemon holds to it.
//!
//! Reaching a member lets this machine's interface show and run its threads. Whether this machine's agents may work
//! there too is apart, the member's agent link, one way, from this machine to that one, kept by this machine alone. A
//! machine that comes to be a member starts with it off, so that no agent here works on a machine the user has not let
//! it. Off, the daemon offers the member to no agent of its own, and refuses each that names it, but follows a task
//! delegated there before to its end. A member switched off has no link made to it for anything, whatever its agent
//! link says.
//!
//! Every member's agent links can be seen and set from any member, as T3 Code's settings ask each environment for its
//! own links, each on its own: [`MachinesRequest::AgentLinks`] has this daemon ask one member for those it keeps, at
//! that moment, so that a client asks each member apart and one slow to answer holds up no other, and
//! [`MachinesRequest::SetAgentLink`] turns one on or off, on this machine or by asking the member that keeps it. Nothing
//! is copied: each machine's agent links are kept by it alone and only ever read from it, so what is shown of a member
//! is what that member said when it was last asked, or, where it could not be asked, that it is not known.
//!
//! Of each member the daemon says whether a link stands now between the two, either way, and when one last came to
//! stand where none stood, which it keeps with the member, on this machine alone; and where the group dials it, if
//! anywhere: a member the group knows no address of, as one that listens nowhere, cannot be dialed, though it can
//! still dial the others. And it lists the codes it made that no machine has used, each by a number
//! [`MachinesRequest::Revoke`] takes, so that a code not yet used can be taken back.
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
//! bits, and the kind of connection, in its low four: [`PAIRING`], [`TAILNET_PAIRING`], [`LINK`], or [`GROUP`]. The
//! Noise prologue is the ASCII bytes of [`PROLOGUE`] followed by that byte, so that a handshake made for another version
//! or kind fails. After the byte every message is a frame: a two-byte big-endian length, then that many bytes, one
//! Noise message, of at most [`HANDSHAKE_FRAME`] bytes while the handshake lasts. A daemon closes a connection of a
//! kind it does not know having sent nothing.
//!
//! A pairing is `Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s`, with the pre-shared key the code gives and every handshake
//! payload empty. A target that cannot read the caller's first message with a code it holds, as for a wrong, used,
//! or expired code, closes the connection having sent nothing, and so does one whose handshake has not ended five
//! seconds after it accepted the connection. A caller that finds the target's key is its own closes the connection
//! before its last message. Once the handshake ends, the target sends one transport message, [`GRANTED`] once it
//! keeps the caller as a member, or [`REFUSED`], and closes the connection. The caller then keeps the target as a
//! member, found at the address it dialed.
//!
//! A pairing over Tailscale is `Noise_XX_25519_ChaChaPoly_BLAKE2s`, every handshake payload empty, and proves nothing
//! of itself: Tailscale on each machine is the proof. The caller dials an address its own Tailscale gives a device
//! signed in as the same Tailscale user as the caller's machine, neither tagged nor shared in. The target, having read
//! the first byte and nothing more, goes on only for a connection that came in at one of the addresses its own
//! Tailscale gives it, and asks its Tailscale who is at the far end of that TCP connection, by its source address and
//! port, and goes on only for such a device of its own user that holds that source address; for any other, or where
//! its Tailscale cannot say, it closes the connection having sent nothing, and so does one whose handshake has not
//! ended five seconds after it accepted the connection. A caller that finds the target's key is its own closes the
//! connection before its last message. Once the handshake ends, the caller sends one transport message: [`JOIN_AT`]
//! followed by a two-byte big-endian port, where its daemon listens at that port at its IPv4 address on the tailnet,
//! the one the connection comes from, or at every address, and [`JOIN`] alone where it listens at neither; a caller of
//! an earlier Lithium may send [`ONLY_BACK`] in place of [`JOIN_AT`]. The target keeps the caller as a member, under
//! the name its own Tailscale gives the caller's device, or by the name it has already, found, for [`JOIN_AT`] and
//! [`ONLY_BACK`], at the address the connection comes from and the port that follows; and answers with one transport
//! message, [`GRANTED`] once it keeps it, or [`REFUSED`] where it could not, and closes the connection. The caller then
//! keeps the target as a member, found at the address it dialed.
//!
//! A link is `Noise_IK_25519_ChaChaPoly_BLAKE2s`, every handshake payload empty: the caller knows the target's key
//! from the group, and sends its own in the first message, so that the target learns which of its members is calling,
//! if any, before it answers. A target that cannot read the first message, or finds the caller's key not among its
//! members, closes the connection having sent nothing, and so does one whose handshake has not ended five seconds
//! after it accepted the connection. Once the handshake ends, each side's transport messages carry, in order, the bytes
//! of the connection the link carries, at most [`LINK_PAYLOAD`] in one: the caller's are what its client wrote,
//! beginning with the line after its [`MachinesRequest::Link`], and the target's what its daemon wrote, beginning with
//! its `Hello`. A side that has sent nothing for [`QUIET_FOR`] sends a transport message carrying no bytes, and one that
//! has heard nothing for [`SILENT_FOR`] takes the link as lost and closes it. A side whose connection ends closes the
//! link once it has sent what came before the end, and a side whose link closes ends its connection once it has
//! passed on what came before.
//!
//! # Between members
//!
//! A connection between members, under [`GROUP`], is made as a link is, `Noise_IK_25519_ChaChaPoly_BLAKE2s` with every
//! handshake payload empty, and goes on, as a link does, only for a caller that is a member of the target's group, or,
//! here alone, one the target holds as removed. Once the handshake ends, the caller sends requests, each one transport
//! message holding one JSON object, and the target answers each, in order, with one transport message holding one
//! JSON object, until the caller closes the connection, which it does after its last answer. A side that waits
//! [`ANSWERED_WITHIN`] for the other's next message closes the connection. A request whose `type` the target does not
//! know it answers with `{"type":"unknown"}`, so that a request added later is refused by an earlier daemon with
//! nothing changed.
//!
//! Each daemon keeps a roster of the group: an entry for each machine it has known as a member, itself among them, by
//! key, which every member holds alike once they have exchanged. An entry is
//! `{"key":"<64 hex digits>","name":"Mac mini","joining":1764540000,"found":{"at":["192.0.2.7:7300"],"stamp":1764540000},"listens":{"at":["100.64.0.3:7300"],"stamp":1764540100}}`,
//! with `"removed":true` once the machine is removed. It is three parts, each written by its own writers, so that none
//! takes away what another wrote:
//!
//! - Its membership: the name the daemon that last paired with it knows it by, the stamp of that pairing, its joining,
//!   and whether it was removed since. Every pairing, by code or over Tailscale, on either side, writes a new joining,
//!   and a removal marks the joining it removes, keeping its stamp.
//! - Where members found it, `found`: the address a member that paired with it dialed it at, or, over Tailscale, the
//!   one its connection came from with the port it gave, written by that pairing; a pairing that learns no address of
//!   it, as the target of one by code, leaves this part as it stands. Pairing again with a member is how its address is
//!   corrected.
//! - Where it listens, `listens`: written by the machine alone, the addresses its daemon listens at for other
//!   machines, an unspecified one such as `0.0.0.0:7300` where it listens at every address, none while nobody can
//!   reach it, and left as it stands while it is set to be reached and listens nowhere yet. A machine writes it once
//!   it has an entry, even where it says what the entry holds already, so that "none" is told from "not yet said".
//!
//! A part is written with a stamp: the time, in seconds since the Unix epoch, or one above the stamp held for that
//! part where that is greater. A daemon takes each part of an entry another sends where it is the greater: a
//! membership by its joining, then a removal, then the name, by its bytes; each part of addresses by its stamp, then by
//! the addresses, compared in order as lists, an empty list the least. So every member settles on the same entry
//! whatever order it heard of its parts in, a removal stands over its joining whatever the machine has since written
//! of where it listens, and only a pairing anew makes a machine removed a member again. A removed machine's entry is
//! kept, so that a member that had not heard brings nothing back. The group dials a machine where members found it,
//! then at the particular addresses it listens at, whatever else it says of itself: one that says it listens nowhere
//! is dialed all the same, and refused, so that a pairing that has just reached it always leaves it dialable.
//!
//! The first request is `{"type":"roster","members":[<entry>,...]}`, the caller's roster whole, or, sent to a machine
//! the caller holds as removed, as the daemon that removed it tells it once, that machine's own entry alone. The target
//! takes each part of each entry as above, answers `{"type":"roster","members":[<entry>,...]}` with its roster as it
//! then stands, and the caller takes each part of each of those. A target that holds the caller as removed takes
//! nothing from it, and answers with the caller's own entry alone. So a machine removed is told of its removal and of
//! no other machine, from which it learns that it was removed. A daemon that learns it was removed, either way, ends
//! every link to and from the others and keeps a group of itself alone, with no entry, so that only a pairing makes it
//! a member again.
//!
//! Two more ask a member for its agent links and set one, each answered
//! `{"type":"agent_links","links":[{"to":"<64 hex digits>","on":true},...]}`, the target's agent link to each of its
//! members, by key, as it keeps them then. `{"type":"agent_links"}` asks for them, and
//! `{"type":"set_agent_link","to":"<64 hex digits>","on":false}` first turns the target's agent link to the member of
//! that key on or off, as a request of its own clients does, telling its clients and keeping it, and changes nothing
//! where it holds no member of that key, which the answer then lacks. Keys cross, never names, as each daemon names the
//! members itself. A target answers either only to a member of its group, and closes the connection to a machine it
//! holds as removed. A caller that has yet to give the target its roster as it now stands sends the roster request
//! first, on the same connection, so that the target holds every member the caller does before it answers.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::net::{IpAddr, SocketAddr};

/// The version of the machines protocol's messages. Any change a peer of the previous version would misread raises
/// it.
pub const MACHINES_VERSION: u32 = 8;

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
    /// Makes a pairing code, good once and for five minutes, for one machine, which this daemon will make a member of
    /// its group and know as `name`. Answered with [`MachinesAnswer::Code`], or with [`MachinesAnswer::Refused`] where a
    /// member has that name.
    Allow { name: String },
    /// Pairs with the machine at `address` with the code it made, making it a member of this machine's group, known
    /// as `name` and dialed at that address. Answered with [`MachinesAnswer::Done`] once both sides keep it.
    Pair { name: String, address: SocketAddr, code: PairingCode },
    /// This machine's group, and each code it made that is yet to be used. Answered with [`MachinesAnswer::Machines`].
    List,
    /// Removes the member `name` from the group, for every member: this daemon ends every link to and from it, tells
    /// the other members, and tells the machine itself, where it can be dialed and is switched on. Answered with
    /// [`MachinesAnswer::Done`] once this daemon has let go of it.
    Forget { name: String },
    /// Links this connection to the daemon of the member `name`. Answered with [`MachinesAnswer::Done`] once linked,
    /// after which the connection carries, both ways and unchanged, what the far daemon's connection does, which
    /// begins, as every connection does, with that daemon's `Hello`; or with [`MachinesAnswer::Unreachable`] or
    /// [`MachinesAnswer::Refused`].
    Link { name: String },
    /// The devices on the tailnet signed in as the same Tailscale user as this machine, as this machine's Tailscale
    /// lists them, contacting none of them. Answered with [`MachinesAnswer::Tailnet`], or with
    /// [`MachinesAnswer::Refused`] where Tailscale cannot be asked, as where it is not installed, not running, or
    /// signed out.
    Tailnet,
    /// What the machines page asks as it opens and as it is refreshed: the devices, as [`MachinesRequest::Tailnet`]
    /// asks, and, begun at once and answered by nothing, an exchange of rosters with every member that can be dialed
    /// and is switched on, one attempt each, whatever it changes told as every change is.
    Refresh,
    /// Pairs over Tailscale with no code with `device`, one of the devices [`MachinesRequest::Tailnet`] lists, by the
    /// name Tailscale gives it or by one of its addresses, dialing it at `port`, or at [`SHARED_PORT`] if `None`, and
    /// makes it a member of this machine's group, known as `name`, or as Tailscale names it if `None`, as the device's
    /// daemon keeps this machine by the name its own Tailscale gives it. Each keeps a member it keeps already by the name
    /// it has, at the new address. Answered with [`MachinesAnswer::Paired`] once both sides keep it.
    PairTailnet { device: String, name: Option<String>, port: Option<u16> },
    /// How this machine can be reached. Answered with [`MachinesAnswer::Reachability`].
    Reachability,
    /// Sets how this machine can be reached to `by`, from now on and on every later start of the daemon, starting or
    /// stopping its listening at once. Answered with [`MachinesAnswer::Reachability`] once it is in force, or with
    /// [`MachinesAnswer::Refused`], changing nothing, where it cannot be kept or the daemon has nowhere to listen.
    SetReachability { by: ReachableBy },
    /// Switches the member `name` on or off, here alone, from now on and on every later start of the daemon. Off, it
    /// stays a member, the machine is told to stop each task delegated there from this machine that has yet to end,
    /// each of which ends here as cancelled, every link this daemon holds to it ends, and a [`MachinesRequest::Link`]
    /// to it is refused. Answered with [`MachinesAnswer::Switched`], within seconds, whether or not the machine
    /// answers.
    Switch { name: String, on: bool },
    /// The agent links of `machine`, a member by the name this daemon knows it by, or this machine where `None`: this
    /// machine's as it keeps them, or a member's as it answers when asked now, once, where it is switched on here and
    /// can be dialed. Answered with [`MachinesAnswer::AgentLinks`], its row, or with [`MachinesAnswer::Refused`] where
    /// `machine` names no member.
    AgentLinks { machine: Option<String> },
    /// Turns the agent link from `from` to `to` on or off, each a member by the name this daemon knows it by, or this
    /// machine where `None`, kept by `from` from now on and on every later start of its daemon. Off, the agents of
    /// `from` are not offered `to`, and a delegation, a read of a thread there, or a question of what runs there, from
    /// any of them, is refused; a task already delegated there goes on and is followed to its end. A member's is set by
    /// asking it, once. Answered with [`MachinesAnswer::AgentLinks`], the row of `from`, as it then stands: for a
    /// member, what it answered, or why it is not known, as where it did not answer, which may be because it set
    /// nothing or because its answer was lost after it set the link; or with
    /// [`MachinesAnswer::Refused`] where either names no member, the two are one machine, or `from` answered and holds
    /// no member `to`.
    SetAgentLink { from: Option<String>, to: Option<String>, on: bool },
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
    /// This machine's group: each other member, in the order this daemon came to know them, the addresses at which
    /// the group dials this machine, none where it cannot or this machine is a group of itself alone, and each code it
    /// made that is good still and yet to be used, in the order they were made. Where the daemon listens is
    /// [`MachinesAnswer::Reachability`]'s to say.
    Machines {
        members: Vec<Member>,
        dialed_at: Vec<SocketAddr>,
        codes: Vec<UnusedCode>,
    },
    /// The devices a [`MachinesRequest::Tailnet`] or a [`MachinesRequest::Refresh`] asked for, in the order of their
    /// names.
    Tailnet {
        devices: Vec<TailnetDevice>,
    },
    /// The pairing a [`MachinesRequest::PairTailnet`] made: the name this daemon keeps the device by, and the address
    /// it dialed it at.
    Paired {
        name: String,
        address: SocketAddr,
    },
    /// How this machine can be reached, and the addresses the daemon listens at now.
    Reachability {
        by: ReachableBy,
        listening: Vec<SocketAddr>,
    },
    /// The agent links of the machine an [`MachinesRequest::AgentLinks`] or a [`MachinesRequest::SetAgentLink`] named,
    /// its row of the group's.
    AgentLinks(AgentLinksOf),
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

/// Which other machines can reach this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReachableBy {
    /// None: the daemon listens nowhere, a link another machine held to it ends, and the group's dials of it are
    /// refused.
    Nobody,
    /// A machine that pairs with a code, and the members of its group, which link to it. A pairing over Tailscale with
    /// no code is closed, having been sent nothing.
    Code,
    /// As [`ReachableBy::Code`], and also a device of this machine's own Tailscale user, which pairs with no code.
    Tailscale,
}

/// A member of this machine's group, as this daemon holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// The name this daemon knows it by, which no other member has here.
    pub name: String,
    /// The addresses the group dials it at, none where it cannot be dialed.
    pub addresses: Vec<SocketAddr>,
    /// Whether it says it listens nowhere, as it does while it can be reached by nobody, so that a dial of it is
    /// refused until it lets machines in again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listens_nowhere: bool,
    /// Whether it is switched off here: a member still, and linked to by nothing of this machine's until it is
    /// switched on again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// Whether this machine's agents may work there, its agent link.
    pub agent_link: bool,
    /// Whether a link stands now between it and this machine, either way.
    pub connected: bool,
    /// When a link last came to stand between the two where none stood, in seconds since the Unix epoch, if one has
    /// since it came to be a member here, as the daemon keeps with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

impl Member {
    /// Whether the group knows anywhere to dial it.
    pub fn can_be_dialed(&self) -> bool {
        !self.addresses.is_empty()
    }
}

/// One machine's agent links, as the daemon that keeps them said when it was asked, or why that is not known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLinksOf {
    /// The machine whose agents they are: a member, by the name this daemon knows it by, or this machine where `None`.
    pub machine: Option<String>,
    #[serde(flatten)]
    pub held: Held,
}

/// What a machine said of its agent links, or why nothing was heard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "held", rename_all = "snake_case")]
pub enum Held {
    /// Its agent link to each machine it holds as a member that this daemon knows too, in the order this daemon lists
    /// them, this machine first.
    Known {
        links: Vec<AgentLink>,
    },
    NotKnown {
        why: NotKnown,
    },
}

/// One agent link: whether the agents of the machine that keeps it may start work on `to`, a member by the name this
/// daemon knows it by, or this machine where `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLink {
    pub to: Option<String>,
    pub on: bool,
}

/// Why a member's agent links are not known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotKnown {
    /// It is switched off here, so this daemon dials it for nothing.
    SwitchedOff,
    /// The group knows nowhere to dial it.
    CannotBeDialed,
    /// It was dialed and did not answer, as a machine that is off, asleep, or set to be reached by nobody does.
    NoAnswer,
    /// It answered that it knows no such request, or closed the connection unanswered, as a daemon of a Lithium
    /// before this one does.
    Earlier,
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

/// A device on the tailnet signed in as the same Tailscale user as this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailnetDevice {
    /// What Tailscale calls it: the first label of its name on the tailnet, or else the name its system gives itself.
    pub name: String,
    /// Its IPv4 addresses on the tailnet, as Tailscale gives them.
    pub addresses: Vec<IpAddr>,
    /// Whether Tailscale says it is online.
    pub online: bool,
    /// The name of the member the group dials at one of those addresses, if there is one.
    pub member: Option<String>,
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

/// The first byte of a connection between two members of a group: format version 1, kind 4.
pub const GROUP: u8 = 0x14;

/// What a caller pairing over Tailscale sends once the handshake ends where it listens nowhere it could be dialed back
/// at: that the two are to be one group.
pub const JOIN: u8 = 0;

/// What a caller pairing over Tailscale sends in place of [`JOIN`] where it listens at the address the connection
/// comes from, or at every address, followed by that port: that the two are to be one group, and where the caller was
/// found. A daemon of an earlier Lithium takes it as a pairing both ways, reaching the caller there.
pub const JOIN_AT: u8 = 1;

/// What a caller pairing over Tailscale of an earlier Lithium may send in place of [`JOIN_AT`], to be reached alone,
/// which a target takes as [`JOIN_AT`].
pub const ONLY_BACK: u8 = 2;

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

/// How long a side of a connection between members waits for the other's next message.
pub const ANSWERED_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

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
