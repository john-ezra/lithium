//! The group's agent links, as the protocol crate's `machines` documentation describes them: each machine keeps its
//! own, beside each member in its roster, and nothing copies them. This daemon reads a member's only by asking it,
//! over a connection between members, as T3 Code's settings ask each environment for its own links over the client's
//! connection to it, and sets one only by asking the member that keeps it, which carries it out as it does its own
//! clients' request. It asks one member for each request a client makes, as the machines page makes one for each
//! member as it opens, on its refresh, as a member comes or goes or comes to be askable, and as it sets one, and at no other time: a member's
//! links are said as that member answered, or as not known, and why.
//!
//! A member is asked only once it has been given this daemon's present roster, on the same connection where it had
//! not been, so that it holds every member this daemon lists and names in what it asks. Keys cross between members,
//! and each daemon names them for its own clients, leaving out a machine it does not hold as a member.

use super::exchange::{Answer, KeptLink, Request, Unasked};
use super::noise::PublicKey;
use super::roster::Roster;
use super::{Machines, NOT_A_MEMBER};
use lithium_protocol::machines::{AgentLink, AgentLinksOf, Held, MachinesAnswer, NotKnown};
use std::net::SocketAddr;

impl Machines {
    /// The agent links of `machine`, a member by its name or this machine where `None`, as
    /// [`lithium_protocol::machines::MachinesRequest::AgentLinks`] answers them.
    pub(super) async fn agent_links(&self, machine: Option<&str>) -> Result<MachinesAnswer, String> {
        let links = match machine {
            None => Ok(kept(&self.roster()?)),
            Some(name) => self.asked(name, &Request::AgentLinks).await?,
        };
        self.row(machine, links)
    }

    /// Turns the agent link from `from` to `to` on or off, each a member by name or this machine where `None`, as
    /// [`lithium_protocol::machines::MachinesRequest::SetAgentLink`] says: here, or by asking the member `from`, once.
    /// Answered with the row of `from` as it then stands.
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
        let links = match from {
            None => {
                self.turn_agent_link(to_key, on)?;
                Ok(kept(&self.roster()?))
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

    /// The row of `machine`, a member by its name or this machine where `None`, holding `links`, its agent links by
    /// key, or why they are not known, as this daemon names them.
    fn row(&self, machine: Option<&str>, links: Result<Vec<KeptLink>, NotKnown>) -> Result<MachinesAnswer, String> {
        let held = match links {
            Ok(links) => Held::Known { links: named(&self.roster()?, &self.key()?.public(), &links) },
            Err(why) => Held::NotKnown { why },
        };
        Ok(MachinesAnswer::AgentLinks(AgentLinksOf { machine: machine.map(str::to_owned), held }))
    }

    /// The agent links of the member this daemon knows as `name`, as it answers `request`, or why they are not known.
    async fn asked(&self, name: &str, request: &Request) -> Result<Result<Vec<KeptLink>, NotKnown>, String> {
        let (key, off, addresses) = {
            let roster = self.roster()?;
            let (entry, local) = roster.member(name).ok_or(NOT_A_MEMBER)?;
            (entry.key, local.off, entry.dialed_at())
        };
        Ok(self.held_by(key, off, addresses, request).await)
    }

    /// Turns this machine's agent link to the member whose key is `key` on or off, and tells of it whether or not that
    /// changed anything, so that whoever asked hears how it stands. A task delegated there before is left to go on.
    fn turn_agent_link(&self, key: PublicKey, on: bool) -> Result<(), String> {
        self.change(|roster| {
            roster.local_mut(&key).ok_or(NOT_A_MEMBER)?.agent_link = on;
            Ok(())
        })
    }

    /// Answers a member's request for this machine's agent links, the member whose key is `caller`, first turning the
    /// one `set` names where it is given and names a member here: the links as they then stand, or `None` for a caller
    /// that is not a member, which is told nothing.
    pub(super) fn answer_agent_links(
        &self,
        caller: PublicKey,
        set: Option<(PublicKey, bool)>,
    ) -> Result<Option<Answer>, String> {
        if !self.roster()?.is_member(&caller) {
            return Ok(None);
        }
        if let Some((to, on)) = set
            && self.roster()?.is_member(&to)
        {
            self.turn_agent_link(to, on)?;
        }
        Ok(Some(Answer::AgentLinks { links: kept(&self.roster()?) }))
    }

    /// The agent links of the member whose key is `key`, switched `off` here or not and dialed at `addresses`, as it
    /// answers `request`, or why they are not known.
    async fn held_by(
        &self,
        key: PublicKey,
        off: bool,
        addresses: Vec<SocketAddr>,
        request: &Request,
    ) -> Result<Vec<KeptLink>, NotKnown> {
        if off {
            return Err(NotKnown::SwitchedOff);
        }
        if addresses.is_empty() {
            return Err(NotKnown::CannotBeDialed);
        }
        match self.ask(&key, addresses, request).await {
            Ok(Answer::AgentLinks { links }) => Ok(links),
            Ok(Answer::Unknown) | Err(Unasked::NotTaken) => Err(NotKnown::Earlier),
            Ok(Answer::Roster { .. }) | Err(Unasked::Unanswered | Unasked::Failed(_)) => Err(NotKnown::NoAnswer),
        }
    }
}

/// This machine's agent link to each member, by key, as a member that asks is told them.
fn kept(roster: &Roster) -> Vec<KeptLink> {
    roster.members().map(|(entry, local)| KeptLink { to: entry.key, on: local.agent_link }).collect()
}

/// `links`, one machine's agent links by key, as this daemon names them, in the order it lists the machines: this
/// one, whose key is `own`, first, then each member, leaving out a link to a machine it does not hold as a member.
fn named(roster: &Roster, own: &PublicKey, links: &[KeptLink]) -> Vec<AgentLink> {
    let on = |key: &PublicKey| links.iter().find(|link| link.to == *key).map(|link| link.on);
    let here = on(own).map(|on| AgentLink { to: None, on });
    let members = roster
        .members()
        .filter_map(|(entry, local)| Some(AgentLink { to: Some(local.name.clone()), on: on(&entry.key)? }));
    here.into_iter().chain(members).collect()
}
