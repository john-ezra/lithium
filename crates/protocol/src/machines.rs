//! The machines protocol has a version of its own, [`MACHINES_VERSION`], so that pairing leaves the thread protocol's
//! version as it is. A local client chooses it with its first line, a [`ConnectionHello`]. A connection that came over
//! a link speaks only the thread protocol, so that no link is made from the far end of another.
//!
//! The hub admits each member and introduces pairs for direct work on demand.
//! Each daemon names the members itself, and every request and record on this machine names a member that way; between
//! daemons only keys cross. Whether a member is switched off is kept by this daemon alone and copied to no other
//! machine. The hub alone decides each member's [`MachineAccess`] and tells it to every member with the group.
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
//! - [`PAIRING`]: `Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s`, keyed by the code. Each single-use code grants the access
//!   it was made for. The member that made it, which has full access, submits the admission to its hub.
//! - [`TAILNET_PAIRING`]: `Noise_XX_25519_ChaChaPoly_BLAKE2s`, which proves nothing itself: the target goes on only
//!   where its own Tailscale says the connection's source is a device of its own user. The caller then sends
//!   [`JOIN_AT`] and a port, or [`JOIN`]. A member with full access must approve the caller and its access before
//!   admission.
//! - [`LINK`]: `Noise_IK_25519_ChaChaPoly_BLAKE2s`, so that the target learns which member calls before it answers.
//!   The caller proves its introduction in the first encrypted frame. Once accepted, both ends can open
//!   independent work streams until the link breaks, and each stream is served by the access the hub last gave its
//!   opener. Empty frames keep the connection alive.
//! - [`GROUP`]: made as a link is, then one JSON request and one JSON answer to a transport message. The target
//!   checks the caller's access on each request and closes on one that access may not make, an unknown `type` from
//!   a machine with limited access included. A request of a `type` the target does not know, from a member with full
//!   access, is answered `{"type":"unknown"}`, so that an earlier daemon refuses a later request with nothing changed.
//! - [`PHONE_PAIRING`]: made as [`PAIRING`] is, keyed by a code made for a phone, which no other kind takes, as this
//!   one takes no machine's code. The phone then sends its own name, as `{"name":..}`, and the target answers with
//!   the machine's name and addresses, as `{"type":"welcome","name":..,"addresses":[..]}`, once it keeps the phone's
//!   key, or `{"type":"refused","reason":..}`, as where another phone has since taken the name the user gave this one.
//! - [`PHONE`]: made as a link is, by a phone whose key the target holds. The target's first message is one byte:
//!   [`GRANTED`], or [`REFUSED`] to a phone its user has removed, after which it closes. Once granted, the phone alone
//!   opens streams, which are framed and kept alive as a link's are. Each is a client's connection as the local socket
//!   carries one, except that the target refuses whatever a phone may not ask.
//! - [`PHONE_LEAVING`]: made as a link is, by a phone whose user has it forget the target, then an empty message to
//!   confirm it. The target removes the phone whose key made the handshake, which nothing the phone sends can change,
//!   and answers [`GRANTED`], as it does a phone it had already removed. A daemon from before this kind closes the
//!   connection, as any does on a first byte it does not know.
//!
//! A phone is no member of the group. It belongs to the one daemon that paired with it, and the hub is not asked about
//! it or told of it.
//!
//! Every first byte between daemons changes with what a member's entry in the group means, so that a daemon from
//! before is sent nothing and takes nothing: first when the hub began to decide what each machine is, and again when
//! [`MachineAccess`] took the place of the three kinds a machine had. A daemon from before would read an entry it
//! cannot read as none at all, and keep acting on the group it last held.

use crate::configuration::{Configuration, Configure};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Even a machine whose clock has reset to 1970 can accept today's group.
const CLOCK_LEEWAY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// A moving limit leaves room for subsequent edits, unlike a fixed maximum that a peer could pin permanently.
pub fn latest_group_time() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().saturating_add(CLOCK_LEEWAY)
}

/// Recovery must give every copy the same order regardless of restart time. A lost stamp counts as a legacy
/// change, except that a removal must beat an old copy and still leave room to pair or star again at the epoch.
pub const RECOVERED_REMOVAL: Duration = Duration::from_secs(CLOCK_LEEWAY.as_secs() - 1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Stable,
    Dev,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseAction {
    Status,
    Choose(Channel),
    Check,
    Install {
        target: String,
        offer: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changes: Vec<PackageVersion>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageVersion {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateOffer {
    /// The daemon version after installation. Older peers always restart to reach it.
    pub target: String,
    pub offer: u64,
    pub turns: usize,
    pub terminals: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub browsers: usize,
    pub threads: Vec<String>,
    /// Only changed packages. Empty on peers that still update the combined archive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<PackageVersion>,
    /// A change of thread protocol can leave conversations on these machines unavailable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected: Vec<String>,
}

impl UpdateOffer {
    pub fn install(&self) -> ReleaseAction {
        ReleaseAction::Install { target: self.target.clone(), offer: self.offer, changes: self.changes.clone() }
    }

    pub fn restarts(&self) -> bool {
        self.changes.is_empty() || self.changes.iter().any(|p| p.name == "lithiumd")
    }
}

/// What ending a daemon would end, as it stood when asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopOffer {
    pub offer: u64,
    /// The daemon's own program with every link resolved, which tells whoever asks which installation it runs from.
    pub program: String,
    pub turns: usize,
    pub terminals: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub browsers: usize,
    pub threads: Vec<String>,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseStatus {
    pub running: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed: Vec<PackageVersion>,
    pub channel: Channel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateOffer>,
}

/// Raised by any change a peer of the previous version would misread.
pub const MACHINES_VERSION: u32 = 18;

/// Only the update exchange and a stop keep the same meaning across incompatible versions.
const RELEASE: &str = "release_v1";
pub const PAIRING_LINKS: &str = "pairing_links";
pub const REVIEW_PAIRING: &str = "review_pairing";
pub const PAIRING_WAIT: &str = "pairing_wait";
const STOP: &str = "stop_v1";
/// Takes [`MachinesRequest::AllowPhone`], [`MachinesRequest::Phones`] and [`MachinesRequest::ForgetPhone`].
pub const PHONES: &str = "phones";
/// Takes those and [`MachinesRequest::Revoke`] with a machine named. A daemon without it would read each as asked of
/// itself.
pub const MEMBER_PHONES: &str = "member_phones";
const MACHINE_CAPABILITIES: &[&str] =
    &[RELEASE, PAIRING_LINKS, REVIEW_PAIRING, PAIRING_WAIT, STOP, PHONES, MEMBER_PHONES];

/// Sent first by a client to speak the machines protocol, and answered with the daemon's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachinesHello {
    pub machines: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

impl MachinesHello {
    pub fn current() -> Self {
        Self { machines: MACHINES_VERSION, capabilities: MACHINE_CAPABILITIES.iter().map(|s| (*s).into()).collect() }
    }

    pub fn supports(&self, name: &str) -> bool {
        self.capabilities.iter().any(|s| s == name)
    }

    pub fn can_recover(&self) -> bool {
        self.supports(RELEASE)
    }

    /// Whether the daemon can be asked what its ending would end, and to end.
    pub fn can_stop(&self) -> bool {
        self.supports(STOP)
    }

    pub fn accepts(&self, request: &MachinesRequest) -> bool {
        self.is_compatible()
            || match request {
                MachinesRequest::Release {
                    action: ReleaseAction::Status | ReleaseAction::Check | ReleaseAction::Install { .. },
                    ..
                } => self.can_recover(),
                MachinesRequest::Stop { .. } => self.can_stop(),
                _ => false,
            }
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

/// What the local daemon has noticed about the group that its owner should act on. Names are the aliases on this
/// machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTrust {
    /// Members whose daemon seems to be of an earlier Lithium than this one exchanges the group with. They are sent
    /// nothing until updated.
    pub incompatible: Vec<String>,
    /// On the hub alone: a member with full access held a newer group than it did, as after the hub is restored from a
    /// backup.
    pub behind: bool,
    pub replace_linear_key: bool,
}

impl GroupTrust {
    /// The same warnings appear in Settings and on a headless hub.
    pub fn notices(&self) -> Vec<String> {
        let mut notices = Vec::new();
        if self.behind {
            notices.push(
                "This hub held an older copy of the group than its members, as after restoring a backup. Check each machine's access and work switches."
                    .into(),
            );
        }
        if !self.incompatible.is_empty() {
            let names = self.incompatible.join(", ");
            notices.push(format!(
                "The version of Lithium on {names} is too old to share this group, so nothing is sent there. Update and reconnect these machines or remove them at the hub."
            ));
        }
        if self.replace_linear_key {
            notices.push("A machine that left the group or lost full access to it may have a copy of the Linear key. Revoke it in Linear and connect a new key in Lithium.".into());
        }
        notices
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum HubAction {
    Status,
    Create,
    Move {
        name: String,
    },
    Recover,
    Rejoin {
        name: String,
        address: SocketAddr,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        alternates: Vec<SocketAddr>,
        code: PairingCode,
    },
}

impl HubAction {
    pub fn join_replacement(name: &str, link: &str) -> Result<Self, String> {
        let PairingLink { address, alternates, code } = read_pairing_link(link)?;
        Ok(Self::Rejoin { name: name.into(), address, alternates, code })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachinesRequest {
    Environment {
        machine: Option<String>,
        project: crate::ProjectId,
        action: Box<crate::environment::EnvironmentAction>,
    },
    Preferences {
        machine: Option<String>,
        action: crate::preferences::PreferenceAction,
    },
    Hub {
        action: HubAction,
    },
    /// The named machine inventories its own personal skills. None names this machine.
    PersonalSkills {
        machine: Option<String>,
    },
    /// The selected daemon resolves all paths and applies the change on its own machine.
    Configure {
        machine: Option<String>,
        action: Configure,
    },
    /// Read with None or set the named machine's startup at login. No running daemon is stopped.
    Startup {
        machine: Option<String>,
        enabled: Option<bool>,
    },
    /// A machine manages its own release. None names this machine.
    Release {
        machine: Option<String>,
        action: ReleaseAction,
    },
    /// Without an offer, asks what ending this daemon would end, answered with [`MachinesAnswer::Stop`]. With the
    /// offer that answer gave, asks it to end, as whatever started it would have it end: answered with
    /// [`MachinesAnswer::Done`], or with nothing where its ending came first, or with [`MachinesAnswer::Refused`],
    /// changing nothing, where work has started that the offer did not count.
    Stop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offer: Option<u64>,
    },
    /// Good once and for five minutes. Answered with [`MachinesAnswer::Code`], or with [`MachinesAnswer::Refused`]
    /// where a member has that name.
    Allow {
        name: String,
        access: MachineAccess,
    },
    /// Approve one live Tailscale request from this machine or another member with full access. `access` is what the
    /// request asked for, limited or full, with the work switches the approver leaves it.
    Approve {
        id: u32,
        access: MachineAccess,
    },
    /// Contact only this user's online Tailscale devices. Listing devices alone never sends a discovery request.
    Discover,
    /// Inspecting an invitation neither spends it nor changes either side's membership.
    InspectPairing {
        name: String,
        address: SocketAddr,
        alternates: Vec<SocketAddr>,
        code: PairingCode,
    },
    ConfirmPairing {
        plan: Box<PairingPlan>,
    },
    /// Answered with [`MachinesAnswer::Done`] once both sides keep it.
    /// Each address is dialed in turn until one pairs.
    Pair {
        name: String,
        /// If set, join only with this access, limited or full. Never changes an existing membership.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        access: Option<MachineAccess>,
        address: SocketAddr,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        alternates: Vec<SocketAddr>,
        code: PairingCode,
    },
    /// Answered with [`MachinesAnswer::Machines`].
    List,
    /// Removes the member for every member, telling the machine itself where it can be dialed and is switched on.
    /// Answered with [`MachinesAnswer::Done`] once this daemon has let go of it.
    Forget {
        name: String,
    },
    /// Answered with [`MachinesAnswer::Done`] once linked, after which the connection carries the far daemon's
    /// connection unchanged, beginning with its `Hello`; or with [`MachinesAnswer::Unreachable`] or
    /// [`MachinesAnswer::Refused`].
    Link {
        name: String,
    },
    /// As this machine's Tailscale lists them, contacting none of them. Answered with [`MachinesAnswer::Tailnet`], or
    /// with [`MachinesAnswer::Refused`] where Tailscale cannot be asked.
    Tailnet,
    /// Starts a repository refresh and requests an exchange with the hub. Answered as [`MachinesRequest::Tailnet`] is.
    Refresh,
    /// `device` is a name or address [`MachinesRequest::Tailnet`] lists. `port` defaults to [`SHARED_PORT`], and `name`
    /// to Tailscale's name for the device. A member already kept keeps its name, at the new address. Answered with
    /// [`MachinesAnswer::Paired`] once both sides keep it.
    PairTailnet {
        device: String,
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        access: Option<MachineAccess>,
        port: Option<u16>,
    },
    /// Answered with [`MachinesAnswer::Reachability`].
    Reachability,
    /// Kept across restarts, and in force at once where this machine listens. Answered with
    /// [`MachinesAnswer::Reachability`] once kept, or with [`MachinesAnswer::Refused`], changing nothing.
    SetReachability {
        by: ReachableBy,
    },
    /// Opt this machine in or out of local network listening. Explicit listener addresses take precedence.
    SetLan {
        enabled: bool,
    },
    /// Ask the hub to give a member this access and these work switches, or set them here on a machine in no group.
    /// None names this machine. Answered with [`MachinesAnswer::Access`].
    SetAccess {
        machine: Option<String>,
        access: MachineAccess,
    },
    /// Here alone, and kept across restarts. Off, the machine is told to stop each task this machine delegated there,
    /// each of which ends here as cancelled, and every link to it ends. Answered with [`MachinesAnswer::Switched`]
    /// within seconds, whether or not the machine answers.
    Switch {
        name: String,
        on: bool,
    },
    /// Answered with [`MachinesAnswer::Done`], or with [`MachinesAnswer::Refused`] where the code is used, revoked, run
    /// out, or unknown. `machine` is as for [`MachinesRequest::Phones`].
    Revoke {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        code: u64,
    },
    /// A code for a phone, good once and for five minutes, in place of any unused one for a phone of that name.
    /// With no name, in place of any other unused one with none, and the phone is kept under its own for itself, numbered where another phone has it. Answered
    /// with [`MachinesAnswer::Code`], or with [`MachinesAnswer::Refused`] where a paired phone has the name.
    /// `machine` is as for [`MachinesRequest::Phones`].
    AllowPhone {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// The phones of this machine, or of the member named, which only a member with full access may ask of another.
    /// Answered with [`MachinesAnswer::Phones`]: at once where `known` is not what the machine holds, and else once that
    /// changes or [`PHONES_HELD`] has passed, so that asking again with each answer follows them. `known` is compared
    /// whole as the asker sends it back, so a field added to what is told must be one an earlier asker returns, or its
    /// ask is never held.
    Phones {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known: Option<Phones>,
    },
    /// Ends the phone's connection at once. Answered with [`MachinesAnswer::Done`]. `machine` is as for
    /// [`MachinesRequest::Phones`].
    ForgetPhone {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        name: String,
    },
}

impl MachinesRequest {
    /// Whether only a daemon that offers [`PHONES`] knows it.
    pub fn concerns_phones(&self) -> bool {
        matches!(self, Self::AllowPhone { .. } | Self::Phones { .. } | Self::ForgetPhone { .. })
    }

    /// Whether it asks about a member's phones, which only a daemon that offers [`MEMBER_PHONES`] asks of it.
    pub fn concerns_member_phones(&self) -> bool {
        matches!(
            self,
            Self::AllowPhone { machine: Some(_), .. }
                | Self::Phones { machine: Some(_), .. }
                | Self::ForgetPhone { machine: Some(_), .. }
                | Self::Revoke { machine: Some(_), .. }
        )
    }

    pub fn waits_for_approval(&self) -> bool {
        matches!(self, Self::PairTailnet { .. }) || matches!(self, Self::ConfirmPairing { plan } if plan.code.is_none())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachinesAnswer {
    /// With PAIRING_WAIT, a Tailscale join can report its number before the final answer on this connection.
    PairingPending {
        id: u32,
    },
    Discovered {
        previews: Vec<PairingPreview>,
    },
    Preview {
        preview: Box<PairingPreview>,
    },
    Environment {
        status: Box<crate::environment::ProjectEnvironment>,
    },
    Preferences {
        status: Box<crate::preferences::PreferenceStatus>,
    },
    Hub {
        summary: String,
    },
    PersonalSkills {
        inventory: crate::configuration::PersonalSkills,
    },
    Configuration {
        status: Box<Configuration>,
    },
    Startup {
        enabled: bool,
        uses_linger: bool,
        /// Whether a service restart would replace the current daemon. Independent of the next login.
        managed: bool,
    },
    Release {
        status: ReleaseStatus,
    },
    Stop {
        offer: StopOffer,
    },
    /// `id` is the number [`MachinesRequest::Revoke`] takes; `listening` is where the daemon listens now.
    Code {
        id: u64,
        code: PairingCode,
        seconds: u64,
        listening: Vec<SocketAddr>,
    },
    /// `not_told` counts tasks the machine could not be told to stop, which may still run there. Both ended here as
    /// cancelled. Switching on starts a group exchange.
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
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pairing_requests: Vec<PairingRequest>,
        #[serde(default)]
        trust: GroupTrust,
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
    /// then listens nowhere.
    Reachability {
        /// Whether a service installed afresh still waits for its first choice of access before it listens.
        #[serde(default)]
        needs_access: bool,
        access: MachineAccess,
        by: Option<ReachableBy>,
        /// None for daemons with fixed addresses or without local network setup.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lan: Option<bool>,
        listening: Vec<SocketAddr>,
    },
    /// `None` is this machine.
    Access {
        machine: Option<String>,
        access: MachineAccess,
    },
    /// Those paired with the machine, in the order they were, and its codes for a phone still good and unused, oldest
    /// first.
    Phones {
        phones: Vec<PairedPhone>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        codes: Vec<PhoneCode>,
    },
    Done,
    /// In words for the user.
    Refused {
        reason: String,
    },
    /// A retry may succeed, including while a member learns of a first pairing. `reason` is in words for the user.
    Unreachable {
        reason: String,
    },
}

/// What the hub grants a member of the group. It is always one of these, whole: nothing read of a machine is taken to
/// mean full access where it does not say so, so no value stands in for one that is missing or cannot be read.
///
/// A thread's permissions also offer a choice named Full access, which says what an agent may do without asking. A
/// sentence that stands alone says "full access to the group" of this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineAccess {
    /// Does the work agents delegate to it and sees nothing else of the group. It opens no other machine's
    /// conversations, files or terminals, and its own agents are offered no other machine.
    Limited,
    /// Opens the other members' conversations, files and terminals, sends its agents' work to other machines and
    /// manages the group.
    Full(WorkSwitches),
}

/// What runs on a machine with full access. Each is set on its own, and the hub holds both with the machine's access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkSwitches {
    /// Run threads on this machine: it hosts projects and starts the user's threads in its checkouts.
    pub run_threads: bool,
    /// Take work from agents on other machines: their agents delegate tasks to it and read its threads.
    pub take_work: bool,
}

impl WorkSwitches {
    /// As a machine starts, before anyone chose.
    pub const BOTH: Self = Self { run_threads: true, take_work: true };
    /// The machine starts no agent turn.
    pub const NEITHER: Self = Self { run_threads: false, take_work: false };

    /// Said beside a machine's access, as in "Full access · runs threads".
    pub fn said(self) -> &'static str {
        match (self.run_threads, self.take_work) {
            (true, true) => "runs threads, takes work from agents",
            (true, false) => "runs threads",
            (false, true) => "takes work from agents",
            (false, false) => "runs no work",
        }
    }
}

pub const RUN_THREADS: &str = "Run threads on this machine";
pub const TAKE_WORK: &str = "Take work from agents on other machines";

impl MachineAccess {
    /// A machine in no group, as it is until its user chooses otherwise.
    pub const STANDALONE: Self = Self::Full(WorkSwitches::BOTH);

    pub fn has_full_access(self) -> bool {
        matches!(self, Self::Full(_))
    }

    /// What runs on the machine itself. One with limited access runs no thread of the user's and always takes the
    /// work agents delegate, so giving it full access with these changes nothing that runs there.
    pub fn work(self) -> WorkSwitches {
        match self {
            Self::Limited => WorkSwitches { run_threads: false, take_work: true },
            Self::Full(switches) => switches,
        }
    }

    /// Whether it hosts projects and starts the user's threads.
    pub fn runs_threads(self) -> bool {
        self.work().run_threads
    }

    /// Whether the agents of other machines may be offered it, delegate a task to it and read its threads.
    pub fn takes_agents_work(self) -> bool {
        self.work().take_work
    }

    /// Whether it starts any agent turn at all.
    pub fn runs_agents(self) -> bool {
        self.runs_threads() || self.takes_agents_work()
    }

    /// Limited or full alone, which is what an invitation, a request and an approval have to agree on. The work
    /// switches of a machine with full access are its own to ask for and the approver's to change.
    pub fn same_access(self, other: Self) -> bool {
        self.has_full_access() == other.has_full_access()
    }

    /// As every surface names it at the start of a line.
    pub fn title(self) -> &'static str {
        if self.has_full_access() { "Full access" } else { "Limited access" }
    }

    /// As it is named inside a sentence.
    pub fn name(self) -> &'static str {
        if self.has_full_access() { "full access" } else { "limited access" }
    }

    /// With the work switches of a machine with full access, as in "Full access · runs threads".
    pub fn described(self) -> String {
        match self {
            Self::Limited => self.title().to_owned(),
            Self::Full(switches) => format!("{} · {}", self.title(), switches.said()),
        }
    }
}

/// Whether agents on a machine with `own` access may work on one with `there`: are offered it, delegate a task to it
/// and read a thread on it. Nothing else decides it, and nothing is set for a pair of machines.
pub fn agents_may_work(own: MachineAccess, there: MachineAccess) -> Result<(), NoAgentWork> {
    if !own.has_full_access() {
        Err(NoAgentWork::FromLimited)
    } else if !there.takes_agents_work() {
        Err(NoAgentWork::TakesNone)
    } else {
        Ok(())
    }
}

/// What stood in the way of an agent's work on another machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoAgentWork {
    /// The agent's own machine has limited access, so it sends no work, whatever machine is named.
    FromLimited,
    /// The other machine takes no work from agents on other machines.
    TakesNone,
}

/// The access a command line asks for: `limited` or `full`, then `--run-threads on|off` and `--take-work on|off` in
/// either order, each at most once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessAsked {
    full: bool,
    run_threads: Option<bool>,
    take_work: Option<bool>,
}

pub const ACCESS_WORDS: &str = "access is limited or full, and full takes --run-threads on|off and --take-work on|off";

impl AccessAsked {
    /// Takes the work switches and what each is set to out of a command line, wherever they stand, and leaves the
    /// rest in order. [`Self::read`] refuses what it takes where no access is named to go with it.
    pub fn switches<'a>(args: &[&'a str]) -> (Vec<&'a str>, Vec<&'a str>) {
        let (mut rest, mut switches) = (Vec::new(), Vec::new());
        let mut args = args.iter().copied();
        while let Some(arg) = args.next() {
            if matches!(arg, "--run-threads" | "--take-work") {
                switches.push(arg);
                switches.extend(args.next());
            } else {
                rest.push(arg);
            }
        }
        (rest, switches)
    }

    pub fn read(access: &str, switches: &[&str]) -> Result<Self, String> {
        let full = match access {
            "limited" => false,
            "full" => true,
            "worker" | "controller" | "both" => return Err(removed_word(access).to_owned()),
            _ => return Err(ACCESS_WORDS.to_owned()),
        };
        let mut asked = Self { full, run_threads: None, take_work: None };
        for pair in switches.chunks(2) {
            let (switch, on) = match pair {
                ["--run-threads", on] => (&mut asked.run_threads, on),
                ["--take-work", on] => (&mut asked.take_work, on),
                _ => return Err(ACCESS_WORDS.to_owned()),
            };
            let on = match *on {
                "on" => true,
                "off" => false,
                _ => return Err(ACCESS_WORDS.to_owned()),
            };
            if switch.replace(on).is_some() || !full {
                return Err(ACCESS_WORDS.to_owned());
            }
        }
        Ok(asked)
    }

    /// Whether it leaves a work switch of full access for [`Self::settle`] to fill in.
    pub fn leaves_a_switch(&self) -> bool {
        self.full && (self.run_threads.is_none() || self.take_work.is_none())
    }

    /// With `unnamed` for each work switch the command line did not name.
    pub fn settle(self, unnamed: WorkSwitches) -> MachineAccess {
        match self.full {
            false => MachineAccess::Limited,
            true => MachineAccess::Full(WorkSwitches {
                run_threads: self.run_threads.unwrap_or(unnamed.run_threads),
                take_work: self.take_work.unwrap_or(unnamed.take_work),
            }),
        }
    }
}

/// The one line that refuses a word from before access took the place of a machine's kind, naming what to write now.
pub fn removed_word(word: &str) -> &'static str {
    match word {
        "worker" => "worker is now limited",
        "controller" => "controller is now full --run-threads off --take-work off",
        "both" => "both is now full",
        _ => "--kind is now --access limited|full, with --run-threads on|off and --take-work on|off for full",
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
    /// Empty when no address is known.
    pub addresses: Vec<SocketAddr>,
    /// As the hub last gave it.
    pub access: MachineAccess,
    /// Here alone: a member still, linked to by nothing of this machine's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// Whether a direct link to this machine stands now, in either direction.
    pub connected: bool,
    /// The hub’s local name when it sees this member. An empty list means unseen by the hub.
    /// An absent list means there is no current report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_links: Option<Vec<String>>,
    /// Seconds since the Unix epoch. Kept on this machine alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Online,
    Offline,
    Unknown,
}

impl Member {
    /// A local connection remains visible even when the hub cannot see this member.
    pub fn availability(&self) -> Availability {
        match self.other_links.as_deref() {
            _ if self.connected => Availability::Online,
            Some([]) => Availability::Offline,
            Some(_) => Availability::Online,
            None => Availability::Unknown,
        }
    }

    pub fn can_be_dialed(&self) -> bool {
        !self.addresses.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnusedCode {
    /// Unique among this daemon's codes while it runs.
    pub id: u64,
    pub name: String,
    /// What the code grants the machine that pairs with it.
    pub access: MachineAccess,
    /// Seconds since the Unix epoch.
    pub expires: u64,
}

/// A phone that works through this machine's daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPhone {
    /// As the user named it here, or its own name for itself where the user gave none, numbered as
    /// in "iPhone 2" where another had it. No other paired phone has it.
    pub name: String,
    /// The phone's own name for itself, as it said when it paired.
    pub device: String,
    /// Seconds since the Unix epoch.
    pub paired: u64,
}

/// A code a phone can still pair with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneCode {
    /// The number [`MachinesRequest::Revoke`] takes.
    pub id: u64,
    /// What the phone will be kept under, or `None` for its own name for itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Seconds since the Unix epoch.
    pub expires: u64,
}

/// What a machine tells an app of its own, and a member with full access that asks, about the phones that work through
/// its daemon.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phones {
    /// In the order they were paired.
    pub paired: Vec<PairedPhone>,
    /// Still good and unused, oldest first.
    pub codes: Vec<PhoneCode>,
}

/// A request from a device on this user's Tailscale account. A group shares it only with members that have full access.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingRequest {
    pub id: u32,
    pub name: String,
    /// When present, the caller wants this machine to join its group with this access.
    pub joining_as: Option<MachineAccess>,
    /// What the caller asks for, with the work switches it has. A direct CLI join without `--access` leaves the choice
    /// to the approver.
    pub requested: Option<MachineAccess>,
    pub approved: Option<MachineAccess>,
    pub expires: u64,
}

impl PairingRequest {
    /// What approving it grants where the approver chose nothing: what it asked for, and limited access where it asked
    /// for nothing. An invitation into the caller's group offers nothing to choose, since the caller keeps its own.
    pub fn asked(&self) -> MachineAccess {
        self.requested.unwrap_or(MachineAccess::Limited)
    }

    /// What approving it did, where the approval named `access` for the caller. An invitation into the caller's group
    /// leaves the caller's access its own, and what was accepted is the access offered here.
    pub fn approved_as(&self, access: MachineAccess) -> String {
        match self.joining_as {
            Some(offered) => format!("Approved joining with {}.", offered.described().to_lowercase()),
            None => format!("Approved with {}.", access.described().to_lowercase()),
        }
    }
}

/// Membership and identity are rechecked at confirmation. Names and addresses alone can be reused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingPreview {
    pub peer: [u8; 32],
    pub name: String,
    pub access: MachineAccess,
    /// A code grants this access to the machine that redeems it.
    pub invited_as: Option<MachineAccess>,
    pub group: Option<GroupPreview>,
    pub local_group: Option<[u8; 16]>,
    pub address: SocketAddr,
    pub can_pair: bool,
    /// The route actually used, independent of whether it required a pairing code.
    pub over_tailscale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupPreview {
    pub id: [u8; 16],
    pub hub: String,
    pub members: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingGoal {
    FormHere,
    FormThere,
    Join,
    Add,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingPlan {
    pub preview: PairingPreview,
    pub code: Option<PairingCode>,
    pub goal: PairingGoal,
    /// This machine's own: what it asks for where it joins, and what it has where it invites.
    pub access: MachineAccess,
    /// When this machine invites the other one, this is the access it grants.
    pub invitee: MachineAccess,
    /// Explicit consent to enable local network listening on this machine.
    pub lan: bool,
}

impl PairingPlan {
    pub fn inviting(&self) -> bool {
        matches!(self.goal, PairingGoal::FormHere | PairingGoal::Add)
    }

    pub fn peer_access(&self) -> MachineAccess {
        if self.inviting() { self.invitee } else { self.preview.access }
    }

    /// Adding a member keeps this machine as it is. A machine that runs no work needs no new listener unless it is the
    /// hub: it opens every connection itself.
    pub fn needs_listener(&self) -> bool {
        self.goal != PairingGoal::Add && (self.goal == PairingGoal::FormHere || self.access.runs_agents())
    }
}

/// Signed in as the same Tailscale user as this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailnetDevice {
    /// The first label of its tailnet name, or else its system's name for itself.
    pub name: String,
    /// IPv4 only.
    pub addresses: Vec<IpAddr>,
    pub online: bool,
    /// The paired machine recognized on this device, even without a listener.
    pub member: Option<String>,
}

/// In characters.
pub const LONGEST_NAME: usize = 64;

/// Of a machine or a phone. No control characters, since it is drawn in a terminal.
pub fn name_fault(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("a name cannot be empty")
    } else if name.chars().count() > LONGEST_NAME {
        Some("a name is at most 64 characters")
    } else if name.chars().any(char::is_control) {
        Some("a name cannot hold control characters")
    } else if name.starts_with(char::is_whitespace) || name.ends_with(char::is_whitespace) {
        Some("a name cannot begin or end with a space")
    } else {
        None
    }
}

pub const CODE_LABEL: &str = "lithium pairing code v1";

pub const PROLOGUE: &str = "lithium link";

pub const PAIRING: u8 = 0x41;

pub const LINK: u8 = 0x62;

pub const TAILNET_PAIRING: u8 = 0x43;

pub const GROUP: u8 = 0x46;

pub const PHONE_PAIRING: u8 = 0x17;

pub const PHONE: u8 = 0x18;

pub const PHONE_LEAVING: u8 = 0x19;

/// What a daemon of an earlier Lithium opens a group exchange with: from before the hub decided what each machine is,
/// and from before access took the place of a machine's kind. Each is read only far enough to name the member that
/// needs updating.
pub const GROUP_BEFORE: [u8; 2] = [0x14, 0x36];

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

/// How long a machine holds [`MachinesRequest::Phones`] where its phones are as the asker knows them.
pub const PHONES_HELD: std::time::Duration = std::time::Duration::from_secs(30);

pub const HANDSHAKE_FRAME: usize = 256;

pub const GRANTED: u8 = 0;

pub const REFUSED: u8 = 1;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const CODE_LENGTH: usize = 26;

const LINK_SCHEME: &str = "lithium://";

/// What a phone's pairing link names where a machine's has its addresses, so that neither is taken for the other.
const PHONE_LINK: &str = "lithium://phone/";

pub const ADDRESS_FAULT: &str = "the address is not an IP address and a port, as 192.0.2.7:7300 or [2001:db8::7]:7300";

pub fn is_pairing_link(typed: &str) -> bool {
    typed.trim().starts_with(LINK_SCHEME)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingLink {
    pub address: SocketAddr,
    pub alternates: Vec<SocketAddr>,
    pub code: PairingCode,
}

/// The error never holds what was typed, which holds the code.
pub fn read_pairing_link(typed: &str) -> Result<PairingLink, String> {
    let typed = typed.trim();
    if typed.starts_with(PHONE_LINK) {
        return Err("this link pairs a phone. Open it on the phone instead".to_owned());
    }
    let Some(carried) = typed.strip_prefix(LINK_SCHEME).and_then(|carried| carried.split_once('#')) else {
        return Err("a pairing link is lithium://, addresses between commas, #, and a code".to_owned());
    };
    read_carried(carried)
}

/// As [`PairingCode::phone_link`] writes it. The error never holds what was typed, which holds the code.
pub fn read_phone_link(typed: &str) -> Result<PairingLink, String> {
    let Some((addresses, code)) = typed.trim().strip_prefix(PHONE_LINK).and_then(|carried| carried.split_once('#'))
    else {
        return Err(
            "this is not a link that pairs a phone. Make one with lithium pair --phone on the machine".to_owned()
        );
    };
    // An app can be handed the address of a link with its brackets escaped, whichever way it was written.
    let unescaped = |text: &str| text.replace("%5B", "[").replace("%5D", "]").replace("%5b", "[").replace("%5d", "]");
    read_carried((&unescaped(addresses), code))
}

fn read_carried((addresses, code): (&str, &str)) -> Result<PairingLink, String> {
    let mut addresses =
        addresses.trim_end_matches('/').split(',').map(|address| address.parse().map_err(|_| ADDRESS_FAULT));
    let address = addresses.next().ok_or(ADDRESS_FAULT)??;
    let alternates = addresses.collect::<Result<_, _>>()?;
    Ok(PairingLink { address, alternates, code: PairingCode::read(code)? })
}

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

    pub fn link(&self, addresses: &[SocketAddr]) -> String {
        let addresses: Vec<_> = addresses.iter().map(SocketAddr::to_string).collect();
        format!("{LINK_SCHEME}{}#{}", addresses.join(","), self.written())
    }

    /// Its addresses follow a host of its own, as `lithium://phone/100.64.0.7:7300,192.168.1.7:7300#ABCDE-...`, since a
    /// phone opens an app only by what it can read as a URL, whose host cannot hold several addresses.
    pub fn phone_link(&self, addresses: &[SocketAddr]) -> String {
        let addresses: Vec<_> =
            addresses.iter().map(|address| address.to_string().replace('[', "%5B").replace(']', "%5D")).collect();
        format!("{PHONE_LINK}{}#{}", addresses.join(","), self.written())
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
