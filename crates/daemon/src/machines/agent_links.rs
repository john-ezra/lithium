//! Each machine keeps its own agent links and nothing copies them: a member's are read or set only by asking that
//! member, and only when a client asks. A member is asked only once it has been given this daemon's present roster on
//! the same connection, so that it holds every member this daemon names in what it asks.

use super::exchange::{Answer, ExchangeFailure, KeptLink, Request};
use super::noise::PublicKey;
use super::roster::{self, Roster};
use super::{Machines, NOT_A_MEMBER};
use lithium_protocol::machines::{
    AgentLink, AgentLinksState, LinkRule, MachineAgentLinks, MachineKind, MachinesAnswer, UnknownLinksReason,
};
use std::net::SocketAddr;

impl Machines {
    /// `machine` is a member by its name, or this machine where `None`.
    pub(super) async fn agent_links(&self, machine: Option<&str>) -> Result<MachinesAnswer, String> {
        let links = match machine {
            None => Ok(self.kept()?),
            Some(name) => self.asked(name, &Request::AgentLinks).await?,
        };
        self.row(machine, links)
    }

    /// `from` and `to` are each a member by name, or this machine where `None`.
    pub(super) async fn set_agent_link(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        on: bool,
    ) -> Result<MachinesAnswer, String> {
        let (own, roster) = (self.key()?.public(), self.roster()?);
        let key_of = |name: Option<&str>| match name {
            None => Ok(own),
            Some(name) => roster.member(name).map(|(entry, _)| entry.key).ok_or_else(|| NOT_A_MEMBER.to_owned()),
        };
        let (from_key, to_key) = (key_of(from)?, key_of(to)?);
        if from_key == to_key {
            return Err("a machine has no agent link to itself".to_owned());
        }
        let kind_of = |name: Option<&str>| match name {
            None => self.reachability().0.kind,
            Some(name) => roster.member(name).map_or(MachineKind::Both, |(entry, _)| entry.kind()),
        };
        if let Some(why) = no_switch((from, kind_of(from)), (to, kind_of(to))) {
            return Err(why);
        }
        let links = match from {
            None => {
                self.turn_agent_link(to_key, on)?;
                Ok(self.kept()?)
            }
            Some(name) => self.asked(name, &Request::SetAgentLink { to: to_key, on }).await?,
        };
        if let Ok(links) = &links
            && !links.iter().any(|link| link.to == to_key)
        {
            let (from, to) = (from.unwrap_or("this machine"), to.unwrap_or("this machine"));
            // Given the present roster first, it holds every member this daemon does, but one the two now hold as
            // removed.
            return Err(format!("{from} does not hold {to} as a member of its group, so it set nothing"));
        }
        self.row(from, links)
    }

    fn row(
        &self,
        machine: Option<&str>,
        links: Result<Vec<KeptLink>, UnknownLinksReason>,
    ) -> Result<MachinesAnswer, String> {
        let held = match links {
            Ok(links) => AgentLinksState::Known { links: named(&self.roster()?, &self.key()?.public(), &links) },
            Err(why) => AgentLinksState::NotKnown { why },
        };
        Ok(MachinesAnswer::AgentLinks(MachineAgentLinks { machine: machine.map(str::to_owned), held }))
    }

    async fn asked(&self, name: &str, request: &Request) -> Result<Result<Vec<KeptLink>, UnknownLinksReason>, String> {
        let (key, off, addresses) = {
            let roster = self.roster()?;
            let (entry, local) = roster.member(name).ok_or(NOT_A_MEMBER)?;
            (entry.key, local.off, entry.dialed_at())
        };
        Ok(self.held_by(key, off, addresses, request).await)
    }

    /// Tells of it even when nothing changed, so that whoever asked hears how it stands. A task delegated there before
    /// is left to go on.
    fn turn_agent_link(&self, key: PublicKey, on: bool) -> Result<(), String> {
        self.change(|roster| {
            roster.local_mut(&key).ok_or(NOT_A_MEMBER)?.agent_link = on;
            Ok(())
        })
    }

    /// `None` for a caller that is not a member, which is told nothing.
    pub(super) fn answer_agent_links(
        &self,
        caller: PublicKey,
        set: Option<(PublicKey, bool)>,
    ) -> Result<Option<Answer>, String> {
        if !self.roster()?.is_member(&caller) {
            return Ok(None);
        }
        if let Some((to, on)) = set
            && let Some(kept) = self.roster()?.of(&to).filter(|kept| kept.here.is_some())
            && self.reachability().0.kind.link_to(kept.entry.kind()) == LinkRule::Switch
        {
            self.turn_agent_link(to, on)?;
        }
        Ok(Some(Answer::AgentLinks { links: self.kept()? }))
    }

    /// This machine's agent link to each member, as is in force.
    fn kept(&self) -> Result<Vec<KeptLink>, String> {
        let (roster, own) = (self.roster()?, self.reachability().0.kind);
        let link = |(entry, local): (&roster::Entry, &roster::Local)| KeptLink {
            to: entry.key,
            on: roster::agent_link(own, entry, local),
        };
        Ok(roster.members().map(link).collect())
    }

    async fn held_by(
        &self,
        key: PublicKey,
        off: bool,
        addresses: Vec<SocketAddr>,
        request: &Request,
    ) -> Result<Vec<KeptLink>, UnknownLinksReason> {
        if off {
            return Err(UnknownLinksReason::SwitchedOff);
        }
        if addresses.is_empty() {
            return Err(UnknownLinksReason::CannotBeDialed);
        }
        match self.ask(&key, addresses, request).await {
            Ok(Answer::AgentLinks { links }) => Ok(links),
            Ok(Answer::Unknown) | Err(ExchangeFailure::NotTaken) => Err(UnknownLinksReason::Earlier),
            Ok(Answer::Roster { .. }) | Err(ExchangeFailure::Unanswered | ExchangeFailure::Failed(_)) => {
                Err(UnknownLinksReason::NoAnswer)
            }
        }
    }
}

/// Why the agent link from one machine to another is no switch, where their kinds decide it. Each is a member by its
/// name, or this machine where `None`.
fn no_switch(from: (Option<&str>, MachineKind), to: (Option<&str>, MachineKind)) -> Option<String> {
    let name = |machine: Option<&str>| machine.unwrap_or("this machine").to_owned();
    match from.1.link_to(to.1) {
        LinkRule::FromWorker => Some(format!(
            "{} is a worker, whose agents work on no other machine: no agent link out of it is turned on or off",
            name(from.0)
        )),
        LinkRule::IntoController => Some(format!(
            "{} is a controller, which takes no work from another machine: no agent link into it is turned on or off",
            name(to.0)
        )),
        LinkRule::IntoWorker => Some(format!(
            "{} is a worker, where the agents of every other machine of its group may work: the agent link into it \
             is always on, and is not turned on or off",
            name(to.0)
        )),
        LinkRule::Switch => None,
    }
}

fn named(roster: &Roster, own: &PublicKey, links: &[KeptLink]) -> Vec<AgentLink> {
    let on = |key: &PublicKey| links.iter().find(|link| link.to == *key).map(|link| link.on);
    let here = on(own).map(|on| AgentLink { to: None, on });
    let members = roster
        .members()
        .filter_map(|(entry, local)| Some(AgentLink { to: Some(local.name.clone()), on: on(&entry.key)? }));
    here.into_iter().chain(members).collect()
}
