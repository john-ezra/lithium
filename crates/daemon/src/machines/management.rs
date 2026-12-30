//! Only the hub can pass a management request between members. The origin and destination
//! are keys, never names chosen on a different machine. Project files and account credentials
//! have no representation here, and neither has a machine's kind, which the hub alone decides.

use super::exchange::{Answer, ExchangeFailure};
use super::kind::DENIED;
use super::phones::PhoneAction;
use super::{Machines, NOT_A_MEMBER, PublicKey, Roster};
use lithium_protocol::configuration::{Configuration, Configure, PersonalSkills};
use lithium_protocol::machines::{ANSWERED_WITHIN, MachinesAnswer, PHONES_HELD, ReleaseAction, ReleaseStatus};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

#[derive(Serialize, Deserialize)]
pub(super) enum Management {
    Introduce,
    Release(ReleaseAction),
    Startup(Option<bool>),
    PersonalSkills,
    Configure(Configure),
    Phones(PhoneAction),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Managed {
    Ready {
        id: [u8; 16],
    },
    Release(ReleaseStatus),
    Startup {
        enabled: bool,
        uses_linger: bool,
        managed: bool,
    },
    PersonalSkills(PersonalSkills),
    Configuration(Box<Configuration>),
    /// As the machine would have answered an app of its own that asked about its phones.
    Phones(Box<MachinesAnswer>),
    /// A restart may have cut the reply. The caller must check the result without repeating the instruction.
    Unreachable,
}

impl Managed {
    pub(super) fn for_client(self) -> MachinesAnswer {
        match self {
            Managed::Release(status) => MachinesAnswer::Release { status },
            Managed::Startup { enabled, uses_linger, managed } => {
                MachinesAnswer::Startup { enabled, uses_linger, managed }
            }
            Managed::PersonalSkills(inventory) => MachinesAnswer::PersonalSkills { inventory },
            Managed::Configuration(status) => MachinesAnswer::Configuration { status },
            Managed::Phones(answer) => *answer,
            Managed::Ready { .. } | Managed::Unreachable => MachinesAnswer::Unreachable {
                reason: "No reply through the hub. Refresh to check this machine before trying again.".into(),
            },
        }
    }
}

impl Management {
    pub(super) fn within(&self) -> Duration {
        match self {
            Self::Release(action) => release_timeout(action),
            Self::PersonalSkills | Self::Configure(_) => Duration::from_secs(180),
            Self::Phones(PhoneAction::Follow(_)) => PHONES_HELD + ANSWERED_WITHIN,
            _ => ANSWERED_WITHIN,
        }
    }
}

pub(super) fn release_timeout(action: &ReleaseAction) -> Duration {
    match action {
        ReleaseAction::Install { .. } => Duration::from_secs(600),
        ReleaseAction::Check => Duration::from_secs(90),
        _ => ANSWERED_WITHIN,
    }
}

const CHANGED: &str = "The group changed. Refresh and try again.";
const DISABLED: &str = "A machine on the route is switched off or no longer in this group.";

/// Every hop authenticates its neighbor. Only the hub may vouch for another origin.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Route {
    group: [u8; 16],
    pub(super) hub: PublicKey,
    origin: PublicKey,
    target: PublicKey,
}

impl Route {
    pub(super) fn relayed(self) -> bool {
        self.origin != self.hub && self.target != self.hub
    }

    /// Each machine's own switches apply even when it has no connection to the other endpoint.
    pub(super) fn check(self, roster: &Roster, own: PublicKey) -> Result<(), &'static str> {
        if roster.hub() != Some(self.hub) || roster.group_id() != Some(self.group) || roster.moving.is_some() {
            return Err(CHANGED);
        }
        if self.origin == self.target
            || [self.origin, self.target, self.hub].into_iter().any(|key| key != own && !roster.enabled(key))
        {
            return Err(DISABLED);
        }
        // A hop the receiving gate never sees, as when the target called the hub back, still holds the origin to
        // the role the hub gave it.
        if !roster.full(self.origin) {
            return Err(DENIED);
        }
        Ok(())
    }
}

impl Machines {
    pub(super) async fn manage_member(
        self: &Arc<Self>,
        name: String,
        action: Management,
    ) -> Result<MachinesAnswer, String> {
        let roster = self.roster()?;
        let (entry, local) = roster.member(&name).ok_or(NOT_A_MEMBER)?;
        if local.off {
            return Err("Switched off here".into());
        }
        self.manage(entry.key, action).await.map(Managed::for_client)
    }

    /// Resolve the hub locally. Even a directly reachable destination needs its hub's authorization.
    pub(super) async fn manage(self: &Arc<Self>, target: PublicKey, action: Management) -> Result<Managed, String> {
        let roster = self.roster()?;
        let origin = self.key()?.public();
        let group = roster.group_id().ok_or(CHANGED)?;
        let hub = roster.hub().ok_or(CHANGED)?;
        let route = Route { group, hub, origin, target };
        self.dispatch_management(origin, route, action).await
    }

    /// The caller's identity must come from its authenticated connection to this hub.
    pub(super) async fn route_management(
        self: &Arc<Self>,
        group: [u8; 16],
        origin: PublicKey,
        target: PublicKey,
        action: Management,
    ) -> Result<Managed, String> {
        let hub = self.key()?.public();
        self.dispatch_management(hub, Route { group, hub, origin, target }, action).await
    }

    pub(super) async fn receive_management(
        self: &Arc<Self>,
        caller: PublicKey,
        route: Route,
        action: Management,
    ) -> Result<Managed, String> {
        let own = self.key()?.public();
        if own == route.hub && caller == route.origin {
            return self.route_management(route.group, caller, route.target, action).await;
        }
        if own != route.target || caller != route.hub {
            return Err(DISABLED.into());
        }
        self.dispatch_management(own, route, action).await
    }

    /// A release exchange predating forwarding remains valid only on a single hub-member connection.
    pub(super) async fn recover_release(
        self: &Arc<Self>,
        caller: PublicKey,
        action: ReleaseAction,
    ) -> Result<ReleaseStatus, String> {
        let roster = self.roster()?;
        let target = self.key()?.public();
        let hub = roster.hub().ok_or(CHANGED)?;
        let group = roster.group_id().ok_or(CHANGED)?;
        let route = Route { group, hub, origin: caller, target };
        if route.relayed() {
            return Err(DISABLED.into());
        }
        route.check(&roster, target)?;
        let result = self.handle_release(action).await;
        route.check(&self.roster()?, target)?;
        result
    }

    async fn dispatch_management(
        self: &Arc<Self>,
        own: PublicKey,
        route: Route,
        action: Management,
    ) -> Result<Managed, String> {
        let roster = self.roster()?;
        route.check(&roster, own)?;
        let result = if own == route.target {
            let mut reply = self.administer_here(route.origin, action).await;
            // A conflict comparison includes excerpts from unpublished local edits.
            // The hub may know the file names but must never see those lines in transit.
            if route.relayed()
                && let Ok(Managed::Configuration(status)) = &mut reply
                && let Some(conflict) = &mut status.conflict
            {
                for file in &mut conflict.files {
                    file.values.clear();
                }
            }
            reply
        } else {
            let peer = if own == route.hub { route.target } else { route.hub };
            let addresses = roster.of(&peer).ok_or(NOT_A_MEMBER)?.entry.dialed_at();
            match self.ask_management(own, peer, addresses, route, action).await {
                Ok(Answer::Managed { result }) => result,
                Ok(Answer::Release { result }) => result.map(Managed::Release),
                Ok(_) => Err("Update the hub and the selected machine to manage it through the hub.".into()),
                Err(ExchangeFailure::NotTaken) => Err("Connection refused".into()),
                Err(_) => Ok(Managed::Unreachable),
            }
        };
        route.check(&self.roster()?, own)?;
        result
    }

    async fn administer_here(self: &Arc<Self>, origin: PublicKey, action: Management) -> Result<Managed, String> {
        match action {
            Management::Introduce => self.prepare_work_link(origin),
            Management::Release(action) => self.handle_release(action).await.map(Managed::Release),
            Management::Startup(enabled) => self.own_startup(enabled).await,
            Management::PersonalSkills => self.configuration.personal_skills().await.map(Managed::PersonalSkills),
            Management::Configure(action) => self.configure(action).await.map(Managed::Configuration),
            Management::Phones(action) => self.phones_asked(action).await.map(Box::new).map(Managed::Phones),
        }
    }
}
