//! The group of machines, asked of this machine's daemon on a connection of its own. Each command is always sent and
//! answered with a [`MachinesResponse`](crate::response::machines::MachinesResponse) or a refusal: where the
//! daemon cannot be reached, the answer says so. [`Daemons`] tells the answer under the command's ticket; a [`Link`]
//! made with [`Link::connect_for_machines`] returns it, for a program that asks once and ends. Tailscale pairing
//! can also report a request number before its final answer.

use crate::daemons::{Daemons, Ticket};
use crate::link::{Link, answered_otherwise};
use crate::machine;
use crate::pairing::PairingLink;
use crate::response::Response;
use crate::response::machines::{self, MachinesResponse};
use lithium_protocol::machines::{MachineKind, MachinesRequest, Phones, ReachableBy};
use std::io;

impl Daemons {
    pub fn project_environment(
        &self,
        machine: Option<String>,
        project: crate::data::ProjectId,
        action: crate::data::EnvironmentAction,
    ) -> Ticket {
        self.ask_group(MachinesRequest::Environment { machine, project, action: Box::new(action) })
    }

    pub fn preferences(&self, machine: Option<String>, action: crate::data::PreferenceAction) -> Ticket {
        self.ask_group(MachinesRequest::Preferences { machine, action })
    }

    pub fn hub(&self, action: crate::data::HubAction) -> Ticket {
        self.ask_group(MachinesRequest::Hub { action })
    }
    pub fn personal_skills(&self, machine: Option<String>) -> Ticket {
        self.ask_group(MachinesRequest::PersonalSkills { machine })
    }

    pub fn configure_agents(&self, machine: Option<String>, action: crate::data::Configure) -> Ticket {
        self.ask_group(MachinesRequest::Configure { machine, action })
    }

    pub fn startup(&self, machine: Option<String>, enabled: Option<bool>) -> Ticket {
        self.ask_group(MachinesRequest::Startup { machine, enabled })
    }

    pub fn manage_release(&mut self, machine: Option<String>, action: crate::data::ReleaseAction) -> Ticket {
        let installs = matches!(action, crate::data::ReleaseAction::Install { .. });
        let at = self.machines().of_paired(machine.as_deref());
        let ticket = self.ask_group(MachinesRequest::Release { machine, action });
        if let Some(at) = at.filter(|_| installs) {
            self.installing(at, ticket);
        }
        ticket
    }

    pub fn discover(&self) -> Ticket {
        self.ask_group(MachinesRequest::Discover)
    }

    pub fn inspect_pairing(&self, name: String, link: PairingLink) -> Ticket {
        let PairingLink { address, alternates, code } = link;
        self.ask_group(MachinesRequest::InspectPairing { name, address, alternates, code })
    }

    pub fn confirm_pairing(&self, plan: Box<crate::data::PairingPlan>) -> Ticket {
        self.ask_group(MachinesRequest::ConfirmPairing { plan })
    }

    /// A code good once and for five minutes, for the machine to be known by `name`. Refused where a member has that
    /// name.
    pub fn make_pairing_code(&self, name: String, kind: MachineKind) -> Ticket {
        self.ask_group(MachinesRequest::Allow { name, kind })
    }

    pub fn approve_pairing(&self, id: u32, kind: MachineKind) -> Ticket {
        self.ask_group(MachinesRequest::Approve { id, kind })
    }

    /// Answered once both sides keep the machine at `address`, known by `name`.
    pub fn pair_machine(&self, name: String, link: PairingLink) -> Ticket {
        let PairingLink { address, alternates, code } = link;
        self.ask_group(MachinesRequest::Pair { name, kind: None, address, alternates, code })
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

    /// Answered as [`Daemons::list_tailnet`] is. Also wakes failed links and starts a roster exchange with each
    /// member that can be dialed and is switched on, one attempt each.
    pub fn refresh_machines(&self) -> Ticket {
        self.ask_group(MachinesRequest::Refresh)
    }

    /// `device` is a name or address [`Daemons::list_tailnet`] lists. `port` defaults to the shared port, and `name` to
    /// Tailscale's name for the device. A member already kept keeps its name, at the new address. Answered once both
    /// sides keep it.
    pub fn pair_tailnet_device(&self, device: String, name: Option<String>, port: Option<u16>) -> Ticket {
        self.ask_group(MachinesRequest::PairTailnet { device, name, kind: None, port })
    }

    /// This machine's kind, how a machine pairs with it, and where it listens.
    pub fn read_reachability(&self) -> Ticket {
        self.ask_group(MachinesRequest::Reachability)
    }

    /// Kept across restarts, and in force at once where this machine listens. Answered once kept, or refused, changing
    /// nothing.
    pub fn set_lan(&self, enabled: bool) -> Ticket {
        self.ask_group(MachinesRequest::SetLan { enabled })
    }

    pub fn set_reachability(&self, by: ReachableBy) -> Ticket {
        self.ask_group(MachinesRequest::SetReachability { by })
    }

    /// The group hub can approve a role change while the affected member is offline. `None` names this machine.
    pub fn set_kind(&self, machine: Option<String>, kind: MachineKind) -> Ticket {
        self.ask_group(MachinesRequest::SetKind { machine, kind })
    }

    /// Here alone, and kept across restarts. Off, the machine is told to stop each task this machine delegated there,
    /// each of which ends here as cancelled, and every link to it ends. Answered within seconds, whether or not the
    /// machine answers.
    pub fn switch_machine(&self, name: String, on: bool) -> Ticket {
        self.ask_group(MachinesRequest::Switch { name, on })
    }

    /// Refused where the code is used, revoked, run out, or unknown. `machine` is as for [`Daemons::phones`].
    pub fn revoke_pairing_code(&self, machine: Option<String>, code: u64) -> Ticket {
        self.ask_group(MachinesRequest::Revoke { machine, code })
    }

    /// The phones of this machine, or of the member named, which answers a full member alone: at once where `known`
    /// is not what it holds, and else once that changes or after half a minute, so that asking again with each answer
    /// follows them.
    pub fn phones(&self, machine: Option<String>, known: Option<Phones>) -> Ticket {
        self.ask_group(MachinesRequest::Phones { machine, known })
    }

    /// A code for a phone, as [`Daemons::make_pairing_code`] makes one for a machine. Without a `name`, the phone is
    /// kept under its own for itself. Refused where a paired phone has the name. `machine` is as for
    /// [`Daemons::phones`].
    pub fn make_phone_code(&self, machine: Option<String>, name: Option<String>) -> Ticket {
        self.ask_group(MachinesRequest::AllowPhone { machine, name })
    }

    /// Ends the phone's connection at once. Refused where no paired phone has the name. `machine` is as for
    /// [`Daemons::phones`].
    pub fn forget_phone(&self, machine: Option<String>, name: String) -> Ticket {
        self.ask_group(MachinesRequest::ForgetPhone { machine, name })
    }
}

/// As the commands of [`Daemons`] above.
impl Link {
    pub async fn preferences(&mut self, machine: Option<String>, action: crate::data::PreferenceAction) -> Response {
        self.ask_group(MachinesRequest::Preferences { machine, action }).await
    }

    pub async fn hub(&mut self, action: crate::data::HubAction) -> Response {
        self.ask_group(MachinesRequest::Hub { action }).await
    }
    /// Earlier daemons do not report their startup mode.
    pub async fn running_as_service(&mut self) -> io::Result<bool> {
        match self.ask_group(MachinesRequest::Startup { machine: None, enabled: None }).await {
            Response::Machines(MachinesResponse::Startup { managed, .. }) => Ok(managed),
            _ => Err(answered_otherwise()),
        }
    }

    pub async fn make_pairing_code(&mut self, name: String, kind: MachineKind) -> Response {
        self.ask_group(MachinesRequest::Allow { name, kind }).await
    }

    pub async fn pair_machine(&mut self, name: String, link: PairingLink, kind: Option<MachineKind>) -> Response {
        let PairingLink { address, alternates, code } = link;
        self.ask_group(MachinesRequest::Pair { name, kind, address, alternates, code }).await
    }

    pub async fn list_machines(&mut self) -> Response {
        self.ask_group(MachinesRequest::List).await
    }

    /// The members this machine links to, in the order the interface lists them.
    pub async fn linked_machines(&mut self) -> io::Result<Vec<machine::Linked>> {
        match self.list_machines().await {
            Response::Machines(MachinesResponse::Machines { members, .. }) => Ok(machine::linked_to(&members)),
            Response::Machines(MachinesResponse::Unanswered(reason)) => Err(io::Error::other(reason)),
            _ => Err(answered_otherwise()),
        }
    }

    /// This machine's kind, as its daemon keeps it.
    pub async fn own_kind(&mut self) -> io::Result<MachineKind> {
        match self.read_reachability().await {
            Response::Machines(MachinesResponse::Reachability { kind, .. }) => Ok(kind),
            Response::Machines(MachinesResponse::Unanswered(reason)) => Err(io::Error::other(reason)),
            _ => Err(answered_otherwise()),
        }
    }

    pub async fn forget_machine(&mut self, name: String) -> Response {
        self.ask_group(MachinesRequest::Forget { name }).await
    }

    pub async fn list_tailnet(&mut self) -> Response {
        self.ask_group(MachinesRequest::Tailnet).await
    }

    pub async fn refresh_machines(&mut self) -> Response {
        self.ask_group(MachinesRequest::Refresh).await
    }

    /// Read the final answer on the connection that reported a pending Tailscale request.
    pub async fn finish_pairing(&mut self) -> Response {
        machines::read(self.machine_answer().await.map_err(|error| error.to_string()))
    }

    pub async fn pair_tailnet_device(
        &mut self,
        device: String,
        name: Option<String>,
        port: Option<u16>,
        kind: Option<MachineKind>,
    ) -> Response {
        self.ask_group(MachinesRequest::PairTailnet { device, name, kind, port }).await
    }

    pub async fn read_reachability(&mut self) -> Response {
        self.ask_group(MachinesRequest::Reachability).await
    }

    pub async fn set_lan(&mut self, enabled: bool) -> Response {
        self.ask_group(MachinesRequest::SetLan { enabled }).await
    }

    pub async fn set_reachability(&mut self, by: ReachableBy) -> Response {
        self.ask_group(MachinesRequest::SetReachability { by }).await
    }

    pub async fn set_kind(&mut self, machine: Option<String>, kind: MachineKind) -> Response {
        self.ask_group(MachinesRequest::SetKind { machine, kind }).await
    }

    pub async fn switch_machine(&mut self, name: String, on: bool) -> Response {
        self.ask_group(MachinesRequest::Switch { name, on }).await
    }

    pub async fn revoke_pairing_code(&mut self, code: u64) -> Response {
        self.ask_group(MachinesRequest::Revoke { machine: None, code }).await
    }

    /// Makes a code for a phone, as [`Self::make_pairing_code`] makes one for a machine. Without a
    /// `name`, the phone is kept under its own for itself.
    pub async fn make_phone_code(&mut self, name: Option<String>) -> Response {
        self.ask_group(MachinesRequest::AllowPhone { machine: None, name }).await
    }

    pub async fn list_phones(&mut self) -> Response {
        self.ask_group(MachinesRequest::Phones { machine: None, known: None }).await
    }

    pub async fn forget_phone(&mut self, name: String) -> Response {
        self.ask_group(MachinesRequest::ForgetPhone { machine: None, name }).await
    }

    async fn ask_group(&mut self, asked: MachinesRequest) -> Response {
        machines::read(self.ask(&asked).await.map_err(|error| error.to_string()))
    }
}
