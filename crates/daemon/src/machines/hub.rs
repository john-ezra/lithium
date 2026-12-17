//! The existing roster file is the commit point for group administration. Moving the
//! hub first freezes changes here, then retires this writer before notifying the next.
use super::exchange::{Answer, Request};
use super::noise::{PublicKey, random_id};
use super::preferences::Preferences;
use super::projects::Definitions;
use super::roster::{MemberName, Roster, Shared};
use super::upgrade::Inspection;
use super::{Machines, NOT_A_MEMBER, files, lock, named, said};
use lithium_protocol::machines::{HubAction, MachinesAnswer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

pub(super) const UNAVAILABLE: &str =
    "The hub is unavailable. Work can continue. Retry this change when the hub returns.";
pub(super) const MIGRATE: &str = "Upgrade the machines together, then run lithium pair --migrate on the chosen hub.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Authority {
    pub group: [u8; 16],
    pub hub: PublicKey,
    pub revision: u64,
    pub succession: super::succession::Succession,
    pub preferences: Preferences,
    pub projects: Definitions,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Change {
    Project { owner: PublicKey, project: lithium_protocol::ProjectId, change: lithium_protocol::request::ProjectChange },
    Preferences { target: PublicKey, action: lithium_protocol::preferences::PreferenceAction },
    Admit { key: PublicKey, name: String, address: Option<SocketAddr>, device: Option<String> },
    Remove { key: PublicKey },
}

#[derive(Serialize, Deserialize)]
pub(super) enum Operation {
    Change { group: [u8; 16], change: Change },
    Locate { group: [u8; 16] },
    Inspect,
    Migrate { roster: Box<Shared>, reviewed: [u8; 32] },
    Prepare { roster: Box<Shared> },
    Transfer { roster: Box<Shared> },
}

#[derive(Serialize, Deserialize)]
pub(super) enum Outcome {
    Applied(Box<Shared>),
    Inspected(Box<Inspection>),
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
            None if self.members().next().is_some() => MIGRATE.into(),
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

    fn accept_change(&mut self, own: PublicKey, change: Change) -> Result<(), String> {
        if let Change::Preferences { target, .. } = &change
            && *target != own
            && !self.is_member(target)
        {
            return Err(NOT_A_MEMBER.into());
        }
        let members = self.member_keys();
        let authority = self.authority_mut(own)?;
        match change {
            Change::Preferences { target, action } => {
                authority.preferences.publish(target, action, |key| key == own || members.contains(&key))?
            }
            Change::Project { owner, project, change } => authority.projects.edit(owner, project, change)?,
            Change::Admit { key, name, address, device } => {
                named(&name)?;
                if key == own {
                    return Err("The hub is already in this group.".into());
                }
                self.join(key, MemberName::Found(name), address)?;
                if let Some(id) = device {
                    self.identify(key, &id);
                }
            }
            Change::Remove { key } => {
                if key == own {
                    return Err("Move the hub before removing it.".into());
                }
                authority.preferences.forget(key);
                authority.projects.forget(key);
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
        if lock(&self.listening).is_empty() {
            return Err("Enable listening on this machine before making it the hub.".into());
        }
        Ok(())
    }

    pub(super) fn new_group(&self, own: PublicKey, preferences: Preferences) -> Result<Authority, String> {
        let group = random_id().map_err(said)?;
        Ok(Authority {
            group,
            succession: self.succession(&group)?,
            hub: own,
            revision: 1,
            preferences,
            projects: Definitions::default(),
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
                format!("Hub · {}", self.roster()?.hub_name(own))
            }
            HubAction::Create => {
                self.require_listener()?;
                let own = self.key()?.public();
                let preferences = Preferences::migrate(own, BTreeMap::from([(own, self.local_preferences()?)]))?;
                self.change(|roster| {
                    if roster.hub().is_some() {
                        return Err("This machine already belongs to a group.".into());
                    }
                    if roster.members().next().is_some() {
                        return Err(MIGRATE.into());
                    }
                    roster.authority = Some(self.new_group(own, preferences)?);
                    Ok(())
                })?;
                "Created a group with this machine as hub.".into()
            }
            HubAction::Migrate { confirm } => self.migrate(confirm).await?,
            HubAction::MigrateVia { name } => self.migrate_via(&name).await?,
            HubAction::Move { name } => self.move_hub(&name).await?,
            HubAction::Recover => {
                self.require_listener()?;
                let own = self.key()?.public();
                self.change(|roster| {
                    let mut authority = roster.authority.clone().ok_or("No synchronized group to recover.")?;
                    if authority.hub == own {
                        return Err("This machine is already the hub.".into());
                    }
                    authority.group = random_id().map_err(said)?;
                    authority.succession = self.succession(&authority.group)?;
                    authority.hub = own;
                    authority.revision = 1;
                    roster.leave_for_replacement();
                    roster.authority = Some(authority);
                    Ok(())
                })?;
                lock(&self.codes).clear();
                "Recovered the last confirmed settings into a new group. Have each returning machine join with a new code.".into()
            }
            HubAction::Rejoin { name, address, code } => {
                self.pair_code(name, address, &code, true).await?;
                "Joined the replacement group. Local files and threads stayed here.".into()
            }
        };
        Ok(MachinesAnswer::Hub { summary })
    }

    /// On a member the caller can ask for a change but cannot publish it.
    pub(super) async fn administer(&self, change: Change) -> Result<Roster, String> {
        let own = self.key()?.public();
        let roster = self.roster()?;
        let hub = roster.hub().ok_or(MIGRATE)?;
        let group = roster.group_id().ok_or(MIGRATE)?;
        if hub == own {
            return self.commit_change(own, group, change);
        }
        if !roster.enabled(hub) {
            return Err(UNAVAILABLE.into());
        }
        let addresses = roster.of(&hub).ok_or(UNAVAILABLE)?.entry.dialed_at();
        let answer =
            self.ask(&hub, addresses, &Request::Hub { operation: Box::new(Operation::Change { group, change }) }).await;
        let Ok(Answer::Hub { result }) = answer else { return Err(UNAVAILABLE.into()) };
        let Outcome::Applied(shared) = result? else { return Err(UNAVAILABLE.into()) };
        self.take(hub, *shared)
    }

    fn commit_change(&self, caller: PublicKey, group: [u8; 16], change: Change) -> Result<Roster, String> {
        let own = self.key()?.public();
        let taken = self.rewrite(|roster| {
            if roster.group_id() != Some(group) || !(caller == own || roster.enabled(caller)) {
                return Err(NOT_A_MEMBER.into());
            }
            if let Change::Project { owner, change, .. } = &change {
                if *owner != own && !roster.enabled(*owner) {
                    return Err(NOT_A_MEMBER.into());
                }
                if matches!(change, lithium_protocol::request::ProjectChange::Prefer) {
                    let eligible = if *owner == own {
                        self.standing().kind.is_both()
                    } else {
                        roster.of(owner).is_some_and(|kept| kept.entry.kind().is_both())
                    };
                    if !eligible {
                        return Err("Choose a machine set to Both to start new threads.".into());
                    }
                }
            }
            let removed = if let Change::Remove { key } = &change {
                roster.of(key).filter(|_| roster.enabled(*key)).map(|m| (*key, m.entry.dialed_at()))
            } else {
                None
            };
            roster.accept_change(own, change)?;
            Ok(removed)
        })?;
        if let Some((key, at)) = taken.value {
            self.tell_removed(key, at);
        }
        Ok(taken.roster)
    }

    pub(super) async fn hub_operation(&self, caller: PublicKey, operation: Operation) -> Result<Outcome, String> {
        let own = self.key()?.public();
        let roster = self.roster()?;
        if !roster.enabled(caller) {
            return Err(NOT_A_MEMBER.into());
        }
        match operation {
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
            Operation::Inspect => {
                if roster.hub().is_some() && roster.hub() != Some(caller) {
                    return Err("Another hub is already configured.".into());
                }
                Ok(Outcome::Inspected(Box::new(self.inspect(&roster, own).await?)))
            }
            Operation::Migrate { roster: shared, reviewed } => {
                let inspection = self.inspect(&roster, own).await?;
                if inspection.digest() != reviewed {
                    return Err("Configuration changed. Review the migration again.".into());
                }
                self.change(|current| {
                    if !current.enabled(caller)
                        || shared.authority.as_ref().is_none_or(|a| a.hub != caller)
                        || current.authority.is_some()
                        || current.membership(own) != inspection.membership
                    {
                        return Err("This machine belongs to a different group.".into());
                    }
                    current.install(*shared, own)?;
                    if current.membership(own) != inspection.membership {
                        return Err("Membership changed. Review the migration again.".into());
                    }
                    Ok(())
                })?;
                Ok(Outcome::Ready)
            }
            Operation::Prepare { roster: shared } => {
                self.require_listener()?;
                if roster.hub() != Some(caller)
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
                Ok(Outcome::Prepared(self.verifier(&received.group_id().ok_or(MIGRATE)?)?))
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
        let migration = operation.for_migration();
        if migration && let Some(route) = self.migrations.route(key) {
            return route.ask(operation).await;
        }
        let request = Request::Hub { operation: Box::new(operation) };
        match self.ask_direct(&key, addresses, &request).await {
            Ok(Answer::Hub { result }) => result,
            _ if migration => Err(super::migration::UNREACHABLE.into()),
            _ => Err("Machine unavailable. Update and connect it before continuing.".into()),
        }
    }

    async fn move_hub(&self, name: &str) -> Result<String, String> {
        let (next, addresses) = self.settings_target(name)?;
        let own = self.key()?.public();
        let frozen = self
            .rewrite(|roster| {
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
                let Outcome::Prepared(verifier) = self
                    .operation(next, addresses.clone(), Operation::Prepare { roster: Box::new(frozen.shared()) })
                    .await?
                else {
                    return Err("Could not verify the next hub.".to_owned());
                };
                self.sync_catalogue(next).await?;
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
                let authority = roster.authority.as_mut().ok_or(MIGRATE)?;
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
