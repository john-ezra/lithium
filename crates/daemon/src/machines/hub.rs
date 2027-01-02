//! The existing roster file is the commit point for group administration. Moving the
//! hub first freezes changes here, then retires this writer before notifying the next.
use super::exchange::{Answer, Request, ask_direct};
use super::noise::{PublicKey, random_id};
use super::preferences::Preferences;
use super::projects::Definitions;
use super::roster::{MemberName, Roster, Shared};
use super::{Machines, NOT_A_MEMBER, files, lock, named, said};
use lithium_protocol::configuration::{DistributionChange, Publication, SkillDistribution};
use lithium_protocol::machines::{GroupPreview, HubAction, MachineAccess, MachinesAnswer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

pub(super) const UNAVAILABLE: &str =
    "The hub is unavailable. Work can continue. Retry this change when the hub returns.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Authority {
    pub group: [u8; 16],
    pub hub: PublicKey,
    pub revision: u64,
    // The revision that chose this source. Existing groups keep their original history at zero.
    #[serde(default)]
    pub publication: u64,
    pub succession: super::succession::Succession,
    pub preferences: Preferences,
    pub projects: Definitions,
    #[serde(default, skip_serializing_if = "unselected")]
    pub distribution: SkillDistribution,
}

impl Authority {
    pub(super) fn publication(&self) -> Publication {
        Publication { group: self.group, number: self.publication }
    }
}

fn unselected(distribution: &SkillDistribution) -> bool {
    distribution.source.is_none() && distribution.enabled.is_empty()
}

#[derive(Serialize, Deserialize)]
pub(super) struct Candidate {
    pub key: PublicKey,
    pub access: MachineAccess,
    pub name: String,
    pub address: Option<SocketAddr>,
    pub device: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Published {
    pub value: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Change {
    Distribute(Box<DistributionChange>),
    ProviderDefault {
        provider: String,
        key: lithium_protocol::ProviderSetting,
        expected: Option<Published>,
        value: Option<String>,
    },
    Environment(Box<super::projects::environment::Change>),
    Project {
        owner: PublicKey,
        project: lithium_protocol::ProjectId,
        change: lithium_protocol::request::ProjectChange,
    },
    Preferences {
        target: PublicKey,
        action: lithium_protocol::preferences::PreferenceAction,
    },
    Admit(Candidate),
    // A hub predating review must refuse the request instead of ignoring a condition on Admit.
    Approve {
        candidate: Candidate,
        expected: GroupPreview,
    },
    /// A member's access and its work switches, whole.
    Access {
        key: PublicKey,
        access: MachineAccess,
    },
    Remove {
        key: PublicKey,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) enum Operation {
    ApprovePairing { group: [u8; 16], id: u32, access: MachineAccess },
    Change { group: [u8; 16], change: Change },
    Locate { group: [u8; 16] },
    Prepare { roster: Box<Shared> },
    // Earlier hubs would accept the move but discard the unknown distribution field.
    PrepareWithSkills { roster: Box<Shared> },
    PrepareWithProviderDefaults { roster: Box<Shared> },
    StoreLibrary { packet: Box<super::library::Packet> },
    Transfer { roster: Box<Shared> },
}

#[derive(Serialize, Deserialize)]
pub(super) enum Outcome {
    Applied(Box<Shared>),
    Prepared([u8; 32]),
    Ready,
}

impl Roster {
    pub(super) fn enabled(&self, peer: PublicKey) -> bool {
        self.of(&peer).and_then(|m| m.here.as_ref()).is_some_and(|local| !local.off)
    }

    pub(super) fn hub_name(&self, own: Option<PublicKey>) -> String {
        if let Some(local) = self.moving.and_then(|next| self.of(&next)?.here.as_ref()) {
            return format!("Move pending. Resume with lithium pair --move-hub {:?}", local.name);
        }
        match self.hub() {
            Some(key) if Some(key) == own => "This machine".into(),
            Some(key) => {
                self.of(&key).and_then(|m| m.here.as_ref()).map_or_else(|| "Unavailable".into(), |l| l.name.clone())
            }
            None => "Local only".into(),
        }
    }

    fn require_transfer_members(&self) -> Result<(), String> {
        if self.members().any(|(_, member)| member.off) {
            return Err(
                "Turn on all members at both hubs before moving the group so their cached listings can transfer."
                    .into(),
            );
        }
        Ok(())
    }

    fn check_distribution(
        &self,
        own: PublicKey,
        access: MachineAccess,
        desired: &SkillDistribution,
    ) -> Result<(), String> {
        if unselected(desired) {
            return Ok(());
        }
        let source = desired
            .source
            .as_ref()
            .filter(|id| desired.enabled.contains(id))
            .ok_or("Include the machine that holds the source library.")?;
        let members: BTreeMap<_, _> = self
            .members()
            .map(|(entry, _)| (entry.key.member_id(), entry.access))
            .chain([(own.member_id(), access)])
            .collect();
        if !desired.enabled.iter().all(|id| members.contains_key(id)) {
            return Err("Group membership changed. Refresh and review the machines again.".into());
        }
        if !members[source].has_full_access() {
            return Err(
                "A machine with limited access can only receive skills. Choose a machine with full access to the group."
                    .into(),
            );
        }
        Ok(())
    }

    pub(super) fn accept_change(&mut self, own: PublicKey, caller: PublicKey, change: Change) -> Result<(), String> {
        if let Change::Approve { expected, .. } = &change
            && self.group_preview().as_ref() != Some(expected)
        {
            return Err(super::review::CHANGED.into());
        }
        if let Change::Preferences { target, .. } = &change
            && *target != own
            && !self.is_member(target)
        {
            return Err(NOT_A_MEMBER.into());
        }
        let members = self.member_keys();
        let authority = self.authority_mut(own)?;
        match change {
            Change::Distribute(change) => {
                if authority.distribution != change.expected || !authority.publication().accepts(change.publication) {
                    return Err("Skill distribution changed. Refresh and review the machines again.".into());
                }
                authority.distribution = change.desired;
            }
            Change::ProviderDefault { provider, key, expected, value } => {
                if !matches!(provider.as_str(), "claude" | "codex")
                    || value.as_ref().is_some_and(|v| !key.accepts(&provider, v))
                {
                    return Err("Choose a supported provider preference.".into());
                }
                let defaults = authority.preferences.providers.entry(provider).or_default();
                if defaults.get(&key) != expected.as_ref().map(|e| &e.value) {
                    return Err("The group default changed. Review it and try again.".into());
                }
                defaults.insert(key, value);
            }
            Change::Environment(change) => authority.projects.change_environment(caller, *change)?,
            Change::Preferences { target, action } => {
                authority.preferences.publish(target, action, |key| key == own || members.contains(&key))?
            }
            Change::Project { owner, project, change } => authority.projects.edit(owner, project, change)?,
            Change::Admit(candidate) | Change::Approve { candidate, .. } => {
                let Candidate { key, access, name, address, device } = candidate;
                named(&name)?;
                if key == own {
                    return Err("The hub is already in this group.".into());
                }
                let existing = self.is_member(&key);
                self.join(key, MemberName::Found(name), address)?;
                if !existing {
                    self.grant(key, access);
                }
                if let Some(id) = device {
                    self.identify(key, &id);
                }
            }
            Change::Access { key, access } => {
                if key != own && !members.contains(&key) {
                    return Err(NOT_A_MEMBER.into());
                }
                if !access.has_full_access() {
                    if key == own {
                        return Err("Move the hub to another machine before giving this one limited access.".into());
                    }
                    if authority.distribution.source.as_ref() == Some(&key.member_id()) {
                        authority.distribution = SkillDistribution::default();
                    }
                }
                self.grant(key, access);
            }
            Change::Remove { key } => {
                if key == own {
                    return Err("Move the hub before removing it.".into());
                }
                authority.preferences.forget(key);
                authority.projects.forget(key);
                let id = key.member_id();
                if authority.distribution.source.as_ref() == Some(&id) {
                    authority.distribution = SkillDistribution::default();
                } else {
                    authority.distribution.enabled.remove(&id);
                }
                if !self.is_member(&key) {
                    return Err(NOT_A_MEMBER.into());
                }
                self.remove(key)?;
            }
        }
        Ok(())
    }
}

impl Machines {
    pub(super) fn with_hub(&self, peer: PublicKey) -> bool {
        self.roster().is_ok_and(|roster| self.hub_contact(&roster, peer))
    }

    pub(super) fn hub_contact(&self, roster: &Roster, peer: PublicKey) -> bool {
        let Some(hub) = roster.hub() else { return false };
        roster.enabled(peer)
            && (peer == hub || files::read_key(&self.directory).ok().flatten().is_some_and(|own| own.public() == hub))
    }

    pub(super) fn require_listener(&self) -> Result<(), String> {
        if self.discovery_only() || lock(&self.listening).is_empty() {
            return Err("Enable listening on this machine before making it the hub.".into());
        }
        Ok(())
    }

    pub(super) fn new_group(&self, own: PublicKey) -> Result<Authority, String> {
        let group = random_id().map_err(said)?;
        Ok(Authority {
            group,
            succession: self.succession(&group)?,
            hub: own,
            revision: 1,
            publication: 1,
            preferences: self.initial_preferences()?,
            projects: Definitions::default(),
            distribution: SkillDistribution::default(),
        })
    }

    pub(super) async fn hub(self: &Arc<Self>, action: HubAction) -> Result<MachinesAnswer, String> {
        let _changing = if matches!(action, HubAction::Status) {
            None
        } else {
            Some(self.lifecycle.try_lock().map_err(|_| "A group change is already in progress.")?)
        };
        let summary = match action {
            HubAction::Status => {
                let own = files::read_key(&self.directory).map_err(said)?.map(|k| k.public());
                let roster = self.roster()?;
                let mut lines = vec![format!("Hub · {}", roster.hub_name(own))];
                lines.extend(self.group_trust(&roster, own).notices());
                lines.join("\n")
            }
            HubAction::Create => {
                self.require_listener()?;
                if !self.standing().access.has_full_access() {
                    return Err(
                        "A machine with limited access cannot be the hub. Give this machine full access first.".into(),
                    );
                }
                let own = self.key()?.public();
                self.change(|roster| {
                    if roster.hub().is_some() {
                        return Err("This machine already belongs to a group.".into());
                    }
                    roster.authority = Some(self.new_group(own)?);
                    roster.identify_self(own, "");
                    roster.grant(own, self.standing().access);
                    Ok(())
                })?;
                "Created a group with this machine as hub.".into()
            }
            HubAction::Move { name } => self.move_hub(&name).await?,
            HubAction::Recover => {
                self.require_listener()?;
                let own = self.key()?.public();
                self.change(|roster| {
                    if !roster.full(own) {
                        return Err(super::access::DENIED.into());
                    }
                    let mut authority = roster.authority.clone().ok_or("No synchronized group to recover.")?;
                    if authority.hub == own {
                        return Err("This machine is already the hub.".into());
                    }
                    authority.group = random_id().map_err(said)?;
                    authority.succession = self.succession(&authority.group)?;
                    authority.hub = own;
                    authority.revision = 1;
                    authority.publication = 1;
                    // Joining the replacement group cannot grant access to the previous group's library.
                    authority.distribution = SkillDistribution::default();
                    roster.leave_for_replacement();
                    roster.authority = Some(authority);
                    roster.identify_self(own, "");
                    roster.grant(own, self.standing().access);
                    Ok(())
                })?;
                lock(&self.codes).clear();
                "Recovered the last confirmed settings into a new group. Have each returning machine join with a new code.".into()
            }
            HubAction::Rejoin { name, address, alternates, code } => {
                self.pair_code(name, address, alternates, &code, super::CodeUse::Replace).await?;
                "Joined the replacement group. Local files and threads stayed here.".into()
            }
        };
        Ok(MachinesAnswer::Hub { summary })
    }

    pub(super) async fn distribute(&self, change: Box<DistributionChange>) -> Result<(), String> {
        self.administer(Change::Distribute(change)).await.map(|_| ())
    }

    /// On a member the caller can ask for a change but cannot publish it.
    pub(super) async fn administer(&self, change: Change) -> Result<Roster, String> {
        let own = self.key()?.public();
        let roster = self.roster()?;
        let &Authority { hub, group, .. } = roster.authority.as_ref().ok_or("Form or join a group first.")?;
        if hub == own {
            return self.commit_change(own, group, change);
        }
        self.check_local_library(own, &change)?;
        if !roster.enabled(hub) {
            return Err(UNAVAILABLE.into());
        }
        let addresses = roster.of(&hub).ok_or(UNAVAILABLE)?.entry.dialed_at();
        let unavailable = if matches!(change, Change::Approve { .. }) {
            "The hub did not approve the invitation. Check that it is online and running an up-to-date version of Lithium."
        } else {
            UNAVAILABLE
        };
        let answer =
            self.ask(&hub, addresses, &Request::Hub { operation: Box::new(Operation::Change { group, change }) }).await;
        let Ok(Answer::Hub { result }) = answer else { return Err(unavailable.into()) };
        let Outcome::Applied(shared) = result? else { return Err(unavailable.into()) };
        self.take(hub, *shared)
    }

    fn check_local_library(&self, own: PublicKey, change: &Change) -> Result<(), String> {
        if let Change::Distribute(change) = change
            && change.desired.enabled.contains(&own.member_id())
        {
            self.configuration.allow_setup()?;
        }
        Ok(())
    }

    fn commit_change(&self, caller: PublicKey, group: [u8; 16], change: Change) -> Result<Roster, String> {
        let own = self.key()?.public();
        let taken = self.rewrite(|roster| {
            if roster.group_id() != Some(group) || !(caller == own || roster.enabled(caller)) {
                return Err(NOT_A_MEMBER.into());
            }
            // A machine with limited access changes nothing in the group but its own membership, which it may end.
            let leaving = matches!(change, Change::Remove { key } if key == caller);
            if !roster.full(caller) && !leaving {
                return Err(super::access::DENIED.into());
            }
            if let Change::Distribute(change) = &change {
                roster.check_distribution(own, self.standing().access, &change.desired)?;
            }
            self.check_local_library(own, &change)?;
            if let Change::Project { owner, change, .. } = &change {
                if *owner != own && !roster.enabled(*owner) {
                    return Err(NOT_A_MEMBER.into());
                }
                if matches!(change, lithium_protocol::request::ProjectChange::Prefer) {
                    let eligible = if *owner == own {
                        self.standing().access.runs_threads()
                    } else {
                        roster.access_of(*owner).is_some_and(MachineAccess::runs_threads)
                    };
                    if !eligible {
                        return Err("Choose a machine that runs threads to start new threads.".into());
                    }
                }
            }
            let removed = if let Change::Remove { key } = &change {
                roster.of(key).filter(|_| roster.enabled(*key)).map(|m| (*key, m.entry.dialed_at()))
            } else {
                None
            };
            roster.accept_change(own, caller, change)?;
            Ok(removed)
        })?;
        if let Some((key, at)) = taken.value {
            self.tell_removed(key, at);
        }
        Ok(taken.roster)
    }

    pub(super) fn hub_operation(&self, caller: PublicKey, operation: Operation) -> Result<Outcome, String> {
        let own = self.key()?.public();
        let roster = self.roster()?;
        if !roster.enabled(caller) {
            return Err(NOT_A_MEMBER.into());
        }
        match operation {
            Operation::ApprovePairing { group, id, access } => {
                roster.check_pairing(own, group, caller)?;
                self.decide(Some(group), id, access)?;
                Ok(Outcome::Ready)
            }
            Operation::Change { group, change } => {
                let applied = self.commit_change(caller, group, change)?;
                Ok(Outcome::Applied(Box::new(applied.told_to(&caller))))
            }
            Operation::Locate { group } => {
                if roster.group_id() != Some(group) || roster.hub() != Some(own) {
                    return Err("This machine is not the hub of that group.".into());
                }
                Ok(Outcome::Applied(Box::new(roster.told_to(&caller))))
            }
            Operation::Prepare { roster: shared }
            | Operation::PrepareWithSkills { roster: shared }
            | Operation::PrepareWithProviderDefaults { roster: shared } => {
                self.require_listener()?;
                if !roster.full(own)
                    || roster.hub() != Some(caller)
                    || shared.authority.as_ref().is_none_or(|a| a.hub != caller || Some(a.group) != roster.group_id())
                {
                    return Err("The current hub changed.".into());
                }
                let authority = shared.authority.clone();
                let received = self.take(caller, *shared)?;
                if received.authority != authority {
                    return Err("Refresh the group and retry the transfer.".into());
                }
                received.require_transfer_members()?;
                Ok(Outcome::Prepared(self.verifier(&received.group_id().ok_or("Missing group information.")?)?))
            }
            Operation::StoreLibrary { packet } => {
                self.store_library(caller, *packet)?;
                Ok(Outcome::Ready)
            }
            Operation::Transfer { roster: shared } => {
                if shared.authority.as_ref().is_none_or(|a| a.hub != own || Some(a.group) != roster.group_id()) {
                    return Err("This transfer belongs to a different group.".into());
                }
                if roster.hub() != Some(caller) && roster.hub() != Some(own) {
                    return Err("Only the previous hub can complete this move.".into());
                }
                let taken = self.take(caller, *shared)?;
                if taken.hub() != Some(own) {
                    return Err("Only the previous hub can complete this move.".into());
                }
                Ok(Outcome::Ready)
            }
        }
    }

    pub(super) async fn operation(
        &self,
        key: PublicKey,
        addresses: Vec<SocketAddr>,
        operation: Operation,
    ) -> Result<Outcome, String> {
        let request = Request::Hub { operation: Box::new(operation) };
        match ask_direct(&self.key()?, &key, addresses, &request).await {
            Ok(Answer::Hub { result }) => result,
            _ => Err("Machine unavailable. Update and connect it before continuing.".into()),
        }
    }

    async fn move_hub(&self, name: &str) -> Result<String, String> {
        let (next, addresses) = self.settings_target(name)?;
        let own = self.key()?.public();
        let frozen = self
            .rewrite(|roster| {
                if !roster.full(next) || !roster.full(own) {
                    return Err("Only a machine with full access to the group can become the hub.".into());
                }
                if let Some(target) = roster.moving {
                    if target != next {
                        return Err("Resume the move to the chosen machine first.".into());
                    }
                } else {
                    roster.authority_mut(own)?;
                    roster.require_transfer_members()?;
                    roster.moving = Some(next);
                }
                Ok(())
            })?
            .roster;
        if frozen.hub() == Some(own) {
            let prepare = async {
                let roster = Box::new(frozen.shared());
                let request = if roster.authority.as_ref().is_some_and(|a| !a.preferences.providers.is_empty()) {
                    Operation::PrepareWithProviderDefaults { roster }
                } else if roster.authority.as_ref().is_some_and(|a| !unselected(&a.distribution)) {
                    Operation::PrepareWithSkills { roster }
                } else {
                    Operation::Prepare { roster }
                };
                let Outcome::Prepared(verifier) = self.operation(next, addresses.clone(), request).await? else {
                    return Err("Could not verify the next hub.".to_owned());
                };
                self.sync_catalogue(next).await?;
                self.transfer_library(next, &addresses).await?;
                Ok(verifier)
            };
            let verifier = match prepare.await {
                Ok(verifier) => verifier,
                Err(error) => {
                    // Until retirement, the recipient has only ever seen us as the writer.
                    self.change(|roster| {
                        if roster.hub() == Some(own) && roster.moving == Some(next) {
                            roster.moving = None;
                        }
                        Ok(())
                    })?;
                    return Err(error);
                }
            };
            self.change(|roster| {
                if roster.moving != Some(next) || roster.hub() != Some(own) || !roster.enabled(next) {
                    return Err("The transfer changed. Resume it.".into());
                }
                let authority = roster.authority.as_mut().ok_or("The group changed during transfer.")?;
                self.retire(authority, next, verifier)
            })?;
        }
        let retired = self.roster()?;
        self.operation(next, addresses, Operation::Transfer { roster: Box::new(retired.shared()) })
            .await
            .map_err(|error| format!("{error} This hub has retired. Resume with lithium pair --move-hub {name:?}."))?;
        self.change(|roster| {
            roster.moving = None;
            Ok(())
        })?;
        self.notify_successor();
        Ok(format!("Moved the hub to {name}."))
    }
}
