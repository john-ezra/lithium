//! The group of machines, asked of this machine's daemon on a connection of its own. Each command is always sent and
//! answered once: where the daemon cannot be reached, the answer says so.

use crate::daemons::{Daemons, Ticket};
use lithium_protocol::machines::{MachinesRequest, PairingCode, ReachableBy};
use std::net::SocketAddr;

impl Daemons {
    /// A code good once and for five minutes, for the machine to be known by `name`. Refused where a member has that
    /// name.
    pub fn make_pairing_code(&self, name: String) -> Ticket {
        self.ask_group(MachinesRequest::Allow { name })
    }

    /// Answered once both sides keep the machine at `address`, known by `name`.
    pub fn pair_machine(&self, name: String, address: SocketAddr, code: PairingCode) -> Ticket {
        self.ask_group(MachinesRequest::Pair { name, address, code })
    }

    /// The members, where this machine is dialed, and the codes still good and unused.
    pub fn list_machines(&self) -> Ticket {
        self.ask_group(MachinesRequest::List)
    }

    /// Removes the member for every member, telling the machine itself where it can be dialed and is switched on.
    /// Answered once this daemon has let go of it.
    pub fn forget_machine(&self, name: String) -> Ticket {
        self.ask_group(MachinesRequest::Forget { name })
    }

    /// The devices this machine's Tailscale lists, contacting none of them. Refused where Tailscale cannot be asked.
    pub fn list_tailnet(&self) -> Ticket {
        self.ask_group(MachinesRequest::Tailnet)
    }

    /// Answered as [`Daemons::list_tailnet`] is. Also begins, answered by nothing, an exchange of rosters with every
    /// member that can be dialed and is switched on, one attempt each.
    pub fn refresh_machines(&self) -> Ticket {
        self.ask_group(MachinesRequest::Refresh)
    }

    /// `device` is a name or address [`Daemons::list_tailnet`] lists. `port` defaults to the shared port, and `name` to
    /// Tailscale's name for the device. A member already kept keeps its name, at the new address. Answered once both
    /// sides keep it.
    pub fn pair_tailnet_device(&self, device: String, name: Option<String>, port: Option<u16>) -> Ticket {
        self.ask_group(MachinesRequest::PairTailnet { device, name, port })
    }

    /// Who can reach this machine, and where it listens.
    pub fn read_reachability(&self) -> Ticket {
        self.ask_group(MachinesRequest::Reachability)
    }

    /// Kept across restarts, starting or stopping the listening at once. Answered once in force, or refused, changing
    /// nothing.
    pub fn set_reachability(&self, by: ReachableBy) -> Ticket {
        self.ask_group(MachinesRequest::SetReachability { by })
    }

    /// Here alone, and kept across restarts. Off, the machine is told to stop each task this machine delegated there,
    /// each of which ends here as cancelled, and every link to it ends. Answered within seconds, whether or not the
    /// machine answers.
    pub fn switch_machine(&self, name: String, on: bool) -> Ticket {
        self.ask_group(MachinesRequest::Switch { name, on })
    }

    /// `None` is this machine. A member is asked once, now, where it is switched on here and can be dialed. Refused
    /// where `machine` names no member.
    pub fn read_agent_links(&self, machine: Option<String>) -> Ticket {
        self.ask_group(MachinesRequest::AgentLinks { machine })
    }

    /// `None` is this machine. Kept by `from`, which a member is asked once to set. Off, the agents of `from` are not
    /// offered `to` and are refused work there, while a task already delegated there goes on to its end. Answered with
    /// the links of `from` as they then stand, which for a member that did not answer cannot say whether it set the
    /// link; or refused where either names no member, the two are one machine, or `from` holds no member `to`.
    pub fn set_agent_link(&self, from: Option<String>, to: Option<String>, on: bool) -> Ticket {
        self.ask_group(MachinesRequest::SetAgentLink { from, to, on })
    }

    /// Refused where the code is used, revoked, run out, or unknown.
    pub fn revoke_pairing_code(&self, code: u64) -> Ticket {
        self.ask_group(MachinesRequest::Revoke { code })
    }
}
