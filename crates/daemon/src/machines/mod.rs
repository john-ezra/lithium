//! Codes and Tailscale approvals live only in memory. The roster changes only through [`Machines::rewrite`].

pub use pair_command::command as pair;

mod access;
mod approval;
mod broker;
mod catalogue;
#[cfg(unix)]
mod configuration;
mod departure;
mod exchange;
mod files;
mod hub;
mod library;
mod link;
mod management;
mod pair_command;
mod pairing;
mod phones;
mod preferences;
mod presence;
mod projects;
mod reachable;
mod release;
mod review;
mod roster;
mod stop;
mod succession;
mod tailnet;
#[cfg(test)]
mod tests;
mod trust;

#[cfg(unix)]
pub(crate) use configuration::UninstallLibrary;
pub(crate) use departure::{Departure, Membership};
pub(crate) use files::Own;
pub(crate) use link::{Channel, NoLink, carry};
pub(crate) use reachable::{Standing, install_access, stored_reachability};

use crate::tailscale;
use crate::thread::{ListChange, ListSender};
use exchange::{Exchanges, GroupConnection};
use lithium_protocol::machines::{
    GROUP, GROUP_BEFORE, HANDSHAKE_FRAME, LINK, MachineAccess, MachinesAnswer, MachinesRequest, Member, NoAgentWork,
    PAIRING, PHONE, PHONE_LEAVING, PHONE_PAIRING, PairingCode, SHARED_PORT, TAILNET_PAIRING, UnusedCode, WorkSwitches,
    agents_may_work, name_fault,
};
use lithium_protocol::{Favorites, MachinesListed};
use lithium_remote::{dial, noise, streams};
use management::{Managed, Management};
use noise::{PrivateKey, PublicKey, pre_shared_key, read_frame, read_handshake, remote, write_handshake};
use phones::PhoneAction;
use roster::{MemberName, Roster, TAKEN};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;

const NOT_A_MEMBER: &str = "this machine's group has no machine by that name";

const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);

const HANDSHAKE_WITHIN: Duration = Duration::from_secs(5);

const PAIRED_WITHIN: Duration = Duration::from_secs(10);

const HANDSHAKING_MOST: usize = 256;

const HANDSHAKING_MOST_FROM_ONE: usize = 16;

/// Tailscale may not have brought the address up yet.
const LISTEN_AGAIN_AFTER: Duration = Duration::from_secs(5);

pub(crate) struct Machines {
    child_owners: Mutex<Option<roster::ChildOwners>>,
    catalogue: catalogue::Catalogue,
    configuration: Arc<dyn library::LocalLibrary>,
    pub(crate) linear: Arc<crate::linear::Linear>,
    directory: PathBuf,
    // Keep the launch link before an upgrade moves it away from the running binary.
    launcher: Result<PathBuf, String>,
    updates: release::Updates,
    environments: projects::environment::Environments,
    project_view: std::sync::OnceLock<std::sync::Weak<crate::projects::Projects>>,
    workflows: std::sync::OnceLock<Arc<crate::workflows::Workflows>>,
    list: ListSender,
    lifetime: Duration,
    /// Each is good until its time by the wall clock, which goes on while the machine sleeps.
    codes: Mutex<Vec<Code>>,
    pending: Mutex<Vec<approval::Pending>>,
    coded: AtomicU64,
    /// Held while the key is made, and while the roster is read and written again.
    writing: Mutex<()>,
    listening: Mutex<Vec<SocketAddr>>,
    /// Where each member was last reached. Never kept across restarts.
    last_good: Mutex<HashMap<PublicKey, SocketAddr>>,
    work: broker::Work,
    /// From before the tasks delegated to each are told to stop until it is off.
    going_off: Mutex<Vec<String>>,
    seen: Mutex<presence::Links>,
    /// Told when the roster, codes or live links change.
    changed: watch::Sender<()>,
    reachable: reachable::ReachableSetting,
    exchanges: Exchanges,
    noticed: Mutex<trust::Noticed>,
    lifecycle: tokio::sync::Mutex<()>,
    phones: phones::Phones,
    dialed: link::Failures,
    answered: link::Failures,
    pairing_checks: tailnet::PairingChecks,
}

enum Incoming {
    Group(GroupConnection),
    Tailnet(pairing::Contact, u8),
}

/// The client can withdraw the numbered request until the daemon receives a decision.
pub(crate) type PairingProgress = oneshot::Sender<(u32, oneshot::Sender<()>)>;

pub(crate) enum MachinesReply {
    Said(MachinesAnswer),
    Linked(Channel),
}

struct Rewritten<T> {
    value: T,
    roster: Roster,
    present: u64,
    changed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeUse {
    Pair(Option<MachineAccess>),
    Replace,
    Inspect,
}

/// While this lives, [`Machines::going_off`] reports the member.
struct GoingOff<'a> {
    machines: &'a Machines,
    name: &'a str,
}

impl<'a> GoingOff<'a> {
    fn begin(machines: &'a Machines, name: &'a str) -> Self {
        lock(&machines.going_off).push(name.to_owned());
        Self { machines, name }
    }
}

impl Drop for GoingOff<'_> {
    fn drop(&mut self) {
        let mut going_off = lock(&self.machines.going_off);
        if let Some(at) = going_off.iter().position(|going| going == self.name) {
            going_off.remove(at);
        }
    }
}

struct Code {
    id: u64,
    psk: [u8; 32],
    admits: Admits,
    expires: SystemTime,
}

/// A code is taken only by the kind of pairing it was made for.
enum Admits {
    Machine {
        name: String,
        invitation: approval::Invitation,
    },
    /// Without a name, the phone is kept under its own for itself, numbered where another has it.
    Phone {
        name: Option<String>,
    },
}

impl Code {
    fn invitation(&self) -> Option<(&str, approval::Invitation)> {
        match &self.admits {
            Admits::Machine { name, invitation } => Some((name, *invitation)),
            Admits::Phone { .. } => None,
        }
    }
}

impl Machines {
    pub(crate) fn new(store: &crate::store::Store, list: ListSender, endpoint: &str) -> Self {
        let machines = Self {
            child_owners: Mutex::default(),
            catalogue: catalogue::Catalogue::open(store.machines()),
            #[cfg(unix)]
            configuration: Arc::new(configuration::Configuration::new(store.home())),
            #[cfg(not(unix))]
            configuration: Arc::new(library::absent::NoLocalLibrary::default()),
            linear: Arc::new(crate::linear::Linear::new(store.linear().to_owned(), endpoint.to_owned())),
            directory: store.machines().to_owned(),
            launcher: crate::service::launcher(),
            updates: release::Updates::new(),
            environments: projects::environment::Environments::default(),
            project_view: std::sync::OnceLock::new(),
            workflows: std::sync::OnceLock::new(),
            list,
            lifetime: CODE_LIFETIME,
            codes: Mutex::default(),
            pending: Mutex::default(),
            coded: AtomicU64::default(),
            writing: Mutex::default(),
            listening: Mutex::default(),
            last_good: Mutex::default(),
            work: broker::Work::default(),
            going_off: Mutex::default(),
            seen: Mutex::default(),
            changed: watch::channel(()).0,
            reachable: reachable::ReachableSetting::load(store.machines()),
            exchanges: Exchanges::default(),
            noticed: Mutex::default(),
            lifecycle: tokio::sync::Mutex::new(()),
            phones: phones::Phones::load(store.machines()),
            dialed: link::Failures::default(),
            answered: link::Failures::default(),
            pairing_checks: tailnet::PairingChecks::default(),
        };
        if let Err(error) = machines.rewrite(|roster| {
            roster.repair_stamps();
            Ok(())
        }) {
            eprintln!("lithiumd: cannot check the group timestamps: {error}");
        }
        machines.start_distribution();
        machines
    }

    pub(crate) fn with_git(mut self, git: crate::git::Git) -> Self {
        self.environments.git = git;
        self
    }

    pub(crate) fn with_threads(mut self, threads: &Arc<crate::daemon::ThreadTable>) -> Self {
        self.updates.threads = Arc::downgrade(threads);
        self
    }

    pub(crate) fn follow(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub(crate) fn members(&self) -> Result<Vec<Member>, String> {
        Ok(self.list()?.members)
    }

    pub(crate) fn going_off(&self, name: &str) -> bool {
        lock(&self.going_off).iter().any(|going| going == name)
    }

    /// Before a member is switched off, `telling` tells it to stop the tasks delegated to it, within a time it bounds.
    pub(crate) async fn answer(
        self: &Arc<Self>,
        request: MachinesRequest,
        progress: Option<PairingProgress>,
        telling: impl AsyncFnOnce(&str) -> (u32, u32),
    ) -> MachinesReply {
        // Joining installs the approved access. Only a fresh service still needs its initial listener settings.
        let setup = matches!(request, MachinesRequest::Pair { .. } | MachinesRequest::PairTailnet { .. })
            && self.standing().needs_access;
        let answer = match request {
            MachinesRequest::Environment { machine: None, project, action } => self
                .environment(project, *action)
                .await
                .map(|status| MachinesAnswer::Environment { status: Box::new(status) }),
            MachinesRequest::Environment { machine: Some(name), project, action } => {
                self.remote_environment(&name, project, action).await
            }
            MachinesRequest::Preferences { machine, action } => self.preferences(machine, action).await,
            MachinesRequest::Hub { action } => self.hub(action).await,
            MachinesRequest::PersonalSkills { machine: None } => {
                self.configuration.personal_skills().await.map(|inventory| MachinesAnswer::PersonalSkills { inventory })
            }
            MachinesRequest::PersonalSkills { machine: Some(name) } => {
                self.manage_member(name, Management::PersonalSkills).await
            }
            MachinesRequest::Configure { machine: None, action } => {
                self.configure(action).await.map(|status| MachinesAnswer::Configuration { status })
            }
            MachinesRequest::Configure { machine: Some(name), action } => {
                self.manage_member(name, Management::Configure(action)).await
            }
            MachinesRequest::Startup { machine: None, enabled } => {
                self.own_startup(enabled).await.map(Managed::for_client)
            }
            MachinesRequest::Startup { machine: Some(name), enabled } => {
                self.manage_member(name, Management::Startup(enabled)).await
            }
            MachinesRequest::Release { machine: None, action } => {
                self.handle_release(action).await.map(|status| MachinesAnswer::Release { status })
            }
            MachinesRequest::Release { machine: Some(name), action } => {
                self.manage_member(name, Management::Release(action)).await
            }
            MachinesRequest::Stop { offer } => self.stop(offer).await,
            MachinesRequest::Allow { name, access } => self.allow(name, access).await,
            MachinesRequest::Approve { id, access } => self.approve(id, access).await,
            MachinesRequest::Discover => self.discover().await,
            MachinesRequest::InspectPairing { name, address, alternates, code } => {
                self.pair_code(name, address, alternates, &code, CodeUse::Inspect).await
            }
            MachinesRequest::ConfirmPairing { plan } => self.confirm_pairing(&plan, progress).await,
            MachinesRequest::Pair { name, access, address, alternates, code } => {
                self.pair_code(name, address, alternates, &code, CodeUse::Pair(access)).await
            }
            MachinesRequest::List => {
                self.list().map(|MachinesListed { members, dialed_at, codes, pairing_requests, trust, .. }| {
                    MachinesAnswer::Machines { members, dialed_at, codes, pairing_requests, trust }
                })
            }
            MachinesRequest::Forget { name } => self.forget(&name).await,
            MachinesRequest::Link { name } => {
                return self
                    .link(&name)
                    .await
                    .map_or_else(|none| MachinesReply::Said(none.for_user()), MachinesReply::Linked);
            }
            MachinesRequest::Tailnet => self.tailnet().await,
            MachinesRequest::Refresh => {
                self.refresh_repositories(None);
                self.exchange_with_hub(true);
                self.tailnet().await
            }
            MachinesRequest::PairTailnet { device, name, access, port } => {
                self.pair_tailnet(&device, name, port.unwrap_or(SHARED_PORT), access, progress).await
            }
            MachinesRequest::Reachability => Ok(self.reachability_answer()),
            MachinesRequest::SetReachability { by } => self.set_reachability(by).await,
            MachinesRequest::SetLan { enabled } => self.set_lan(enabled).await,
            MachinesRequest::SetAccess { machine, access } => match self.set_access(machine.as_deref(), access).await {
                Ok(answer) => return MachinesReply::Said(answer),
                Err(why) => Err(why),
            },
            MachinesRequest::Switch { name, on: true } => {
                self.switch(&name, true).map(|()| MachinesAnswer::Switched { told: 0, not_told: 0 })
            }
            MachinesRequest::Switch { name, on: false } => {
                match self.roster().map(|roster| roster.member(&name).is_some()) {
                    Ok(true) => {
                        let _going = GoingOff::begin(self, &name);
                        let (told, not_told) = telling(&name).await;
                        self.switch(&name, false).map(|()| MachinesAnswer::Switched { told, not_told })
                    }
                    Ok(false) => Err(NOT_A_MEMBER.to_owned()),
                    Err(why) => Err(why),
                }
            }
            MachinesRequest::Revoke { machine: None, code } => self.revoke(code),
            MachinesRequest::Revoke { machine, code } => self.phones(machine, PhoneAction::Revoke(code)).await,
            MachinesRequest::AllowPhone { machine, name } => self.phones(machine, PhoneAction::Allow(name)).await,
            MachinesRequest::Phones { machine, known } => self.phones(machine, PhoneAction::Follow(known)).await,
            MachinesRequest::ForgetPhone { machine, name } => self.phones(machine, PhoneAction::Forget(name)).await,
        };
        if setup
            && answer.is_ok()
            && let Err(why) = self.setup_pairing().await
        {
            return MachinesReply::Said(MachinesAnswer::Refused {
                reason: format!("Joined the group, but could not set up listening. {why}"),
            });
        }
        MachinesReply::Said(answer.unwrap_or_else(|reason| MachinesAnswer::Refused { reason }))
    }

    /// Asked of this machine, or of the member named, which answers a member with full access alone.
    async fn phones(self: &Arc<Self>, machine: Option<String>, action: PhoneAction) -> Result<MachinesAnswer, String> {
        match machine {
            None => self.phones_asked(action).await,
            Some(name) => self.manage_member(name, Management::Phones(action)).await,
        }
    }

    async fn own_startup(&self, enabled: Option<bool>) -> Result<Managed, String> {
        let launcher = self.launcher.clone();
        let result = tokio::task::spawn_blocking(move || crate::service::startup(launcher, enabled))
            .await
            .unwrap_or_else(|_| Err("Could not check startup at login".into()));
        Ok(Managed::Startup { enabled: result?, uses_linger: false, managed: crate::service::running_as_service() })
    }

    async fn allow(&self, name: String, access: MachineAccess) -> Result<MachinesAnswer, String> {
        named(&name)?;
        if self.roster()?.member(&name).is_some() {
            return Err(TAKEN.to_owned());
        }
        let invitation = approval::Invitation { group: self.inviting_group(access)?, access };
        self.make_code(Admits::Machine { name, invitation }).await
    }

    async fn make_code(&self, admits: Admits) -> Result<MachinesAnswer, String> {
        if self.standing().needs_access {
            self.setup_pairing().await?;
        }
        self.tried_to_listen().await;
        let code = noise::new_code().map_err(said)?;
        let expires = SystemTime::now() + self.lifetime;
        let id = self.coded.fetch_add(1, Ordering::Relaxed) + 1;
        lock(&self.codes).push(Code { id, psk: pre_shared_key(&code), admits, expires });
        self.changed.send_replace(());
        let listening = self.published();
        Ok(MachinesAnswer::Code { id, code, seconds: self.lifetime.as_secs(), listening })
    }

    fn unused(&self, group: Option<[u8; 16]>) -> Vec<UnusedCode> {
        let mut codes = lock(&self.codes);
        let now = SystemTime::now();
        codes.retain(|code| code.expires > now);
        let unused = |code: &Code| {
            let (name, invitation) = code.invitation().filter(|(_, invitation)| invitation.group == group)?;
            let expires = since_epoch(code.expires);
            Some(UnusedCode { id: code.id, name: name.to_owned(), access: invitation.access, expires })
        };
        codes.iter().filter_map(unused).collect()
    }

    /// A pairing that opened with the code and has yet to end is refused too.
    fn revoke(&self, id: u64) -> Result<MachinesAnswer, String> {
        let revoked = {
            let mut codes = lock(&self.codes);
            codes.iter().position(|code| code.id == id).map(|at| codes.remove(at))
        };
        if revoked.is_none() {
            return Err("this machine holds no such code: it was used or revoked, or it ran out".to_owned());
        }
        self.changed.send_replace(());
        Ok(MachinesAnswer::Done)
    }

    fn switch(&self, name: &str, on: bool) -> Result<(), String> {
        let key = self.change(|roster| {
            let (key, local) = roster.member_mut(name).ok_or(NOT_A_MEMBER)?;
            local.off = !on;
            Ok(key)
        })?;
        if on {
            // The hub can hold edits we skipped while this member was switched off.
            self.exchange_with_hub(true);
        } else {
            self.cut_links(key);
        }
        Ok(())
    }

    /// The name the group knows this machine by. None where it is in no group, which makes it no identity to find out.
    pub(crate) fn own_name(&self) -> Option<String> {
        let own = files::read_key(&self.directory).ok()??.public();
        let roster = self.roster().ok()?;
        roster.of(&own).filter(|m| !m.entry.removed && !m.entry.name.is_empty()).map(|m| m.entry.name.clone())
    }

    /// Whether this machine's agents may work on the machine of that name. One that is no member is passed as a
    /// machine that takes agents' work, so that reaching it refuses it for what it is, no member, unless this machine's
    /// own access already stands in the way.
    pub(crate) fn agents_may_work(&self, name: &str) -> Result<Result<(), NoAgentWork>, String> {
        let there = self.roster()?.member(name).map_or(MachineAccess::Limited, |(entry, _)| entry.access);
        Ok(agents_may_work(self.reachability().0.access, there))
    }

    async fn pair_code(
        &self,
        name: String,
        address: SocketAddr,
        alternates: Vec<SocketAddr>,
        code: &PairingCode,
        purpose: CodeUse,
    ) -> Result<MachinesAnswer, String> {
        named(&name)?;
        let addresses = std::iter::once(address).chain(alternates);
        if addresses.clone().any(|address| address.port() == 0) {
            return Err("a pairing needs an address, and each a port other than 0".to_owned());
        }
        if matches!(purpose, CodeUse::Pair(_)) && self.roster()?.member(&name).is_some() {
            return Err(TAKEN.to_owned());
        }
        let (first, own) = if purpose == CodeUse::Inspect {
            // Keep the self-pairing check without saving a new identity just to inspect an invitation.
            let own = match files::read_key(&self.directory).map_err(said)? {
                Some(key) => key,
                None => PrivateKey::generate().map_err(said)?,
            };
            (review::CODE, own)
        } else {
            (PAIRING, self.key()?)
        };
        let (psk, mut failed) = (pre_shared_key(code), Vec::new());
        for address in addresses {
            let call = async {
                let mut contact = Self::reach_code(address, &own, &psk, name.clone(), first).await?;
                if purpose == CodeUse::Inspect {
                    let mut preview = contact.preview(true).await?;
                    preview.local_group = self.roster()?.group_id();
                    return Ok(MachinesAnswer::Preview { preview: Box::new(preview) });
                }
                let access = if let CodeUse::Pair(access) = purpose { access } else { None };
                self.introduce(
                    &mut contact.stream,
                    &mut contact.transport,
                    contact.peer,
                    pairing::Consent::calling(access),
                    purpose == CodeUse::Replace,
                )
                .await?;
                Ok(MachinesAnswer::Done)
            };
            match tokio::time::timeout(PAIRED_WITHIN, call).await {
                Ok(Ok(answer)) => return Ok(answer),
                Ok(Err(why)) => failed.push(why),
                Err(_) => failed.push(format!("the daemon at {address} did not finish pairing within ten seconds")),
            }
        }
        Err(failed.join("\n"))
    }

    pub(crate) fn list(&self) -> Result<MachinesListed, String> {
        let seen = lock(&self.seen);
        let roster = self.roster()?;
        let members = seen.members(&roster);
        let own = files::read_key(&self.directory).map_err(said)?.map(|key| key.public());
        let pairing_requests = match roster.hub() {
            Some(_) if own.is_none_or(|key| !roster.full(key)) => Vec::new(),
            Some(hub) if Some(hub) != own => seen.hub_requests(hub),
            _ => self.requests(roster.group_id()),
        };
        drop(seen);
        let here = own.and_then(|own| roster.of(&own)).filter(|kept| !kept.entry.removed);
        let dialed_at = here.map_or_else(Vec::new, |kept| kept.entry.dialed_at());
        let local_name = here.map(|kept| kept.entry.name.clone()).filter(|name| !name.is_empty());
        let preferences = own.and_then(|key| roster.preference_profile(key, key)).map(Box::new);
        Ok(MachinesListed {
            installed: lock(&self.updates.installed).clone(),
            member_names: roster.member_names(own),
            hub: roster.hub_name(own),
            is_hub: own.is_some() && roster.hub() == own,
            trust: self.group_trust(&roster, own),
            can_create_group: roster.hub().is_none(),
            presets: roster
                .authority
                .as_ref()
                .map(|a| a.preferences.presets.keys().cloned().collect())
                .unwrap_or_default(),
            local_name,
            members,
            dialed_at,
            codes: self.unused(roster.group_id()),
            pairing_requests,
            preferences,
            phones: None,
        })
    }

    async fn forget(&self, name: &str) -> Result<MachinesAnswer, String> {
        let roster = self.roster()?;
        let key = roster.member(name).ok_or(NOT_A_MEMBER)?.0.key;
        self.administer(hub::Change::Remove { key }).await?;
        Ok(MachinesAnswer::Done)
    }

    fn key(&self) -> Result<PrivateKey, String> {
        let _writing = lock(&self.writing);
        if let Some(key) = files::read_key(&self.directory).map_err(said)? {
            return Ok(key);
        }
        let key = PrivateKey::generate().map_err(said)?;
        files::write_key(&self.directory, &key).map_err(said)?;
        Ok(key)
    }

    pub(crate) fn favorites(&self) -> Favorites {
        self.roster().map(|roster| roster.favorites).unwrap_or_default()
    }

    pub(crate) fn merge_favorites(&self, favorites: Favorites) -> Result<((), u64), String> {
        self.rewrite(|roster| {
            roster.favorites.merge(&favorites);
            Ok(())
        })?;
        Ok(((), self.list.count()))
    }

    fn roster(&self) -> Result<Roster, String> {
        files::read_group(&self.directory).map_err(said)
    }

    /// The one way the roster changes. Where `change` refuses, or the roster cannot be kept, nothing changes.
    fn rewrite<T>(&self, change: impl FnOnce(&mut Roster) -> Result<T, String>) -> Result<Rewritten<T>, String> {
        let (rewritten, gone, revised) = {
            let _writing = lock(&self.writing);
            let before = self.roster()?;
            let mut roster = before.clone();
            let value = change(&mut roster)?;
            self.say_own(&mut roster)?;
            let own = files::read_key(&self.directory).map_err(said)?.map(|key| key.public());
            // Before the hub decided what each machine is, one could give itself what is now limited access. The
            // machine that decides has full access.
            if let Some(own) = own.filter(|own| roster.hub() == Some(*own) && roster.limited(*own)) {
                roster.grant(own, MachineAccess::Full(WorkSwitches::BOTH));
            }
            let lost = |key| before.full(key) && !roster.full(key);
            // A machine that held the group's Linear key keeps its copy when it loses full access.
            if own.is_some_and(|key| roster.full(key)) && before.member_keys().into_iter().any(lost) {
                roster.replace_key = self.linear.key_generation();
            }
            if let Some(own) = own {
                roster.restrict_data(own);
            }
            if let Some(hub) = roster.hub()
                && before.hub() == Some(hub)
                && !roster.holds_exactly(&before.shared())
                && own == Some(hub)
            {
                let authority = roster.authority.as_mut().expect("the hub has an authority");
                authority.revision = authority.revision.checked_add(1).ok_or("Group revision exhausted.")?;
                if before.distribution().and_then(|d| d.source.as_ref()) != authority.distribution.source.as_ref() {
                    authority.publication = authority.revision;
                }
            }
            let changed = roster != before;
            if changed {
                roster.check_stamps()?;
                files::write_group(&self.directory, &roster).map_err(said)?;
                let new_library = before.publication() != roster.publication();
                if new_library {
                    self.configuration.peer_status().clear();
                }
                if new_library || before.distribution() != roster.distribution() {
                    self.configuration.follow_distribution(&roster, self);
                    self.list.send(ListChange::ConfigurationChanged);
                }
                if before.authority.as_ref().map(|a| &a.projects) != roster.authority.as_ref().map(|a| &a.projects) {
                    self.apply_projects(&roster);
                }
            }
            if let Some(own) = own {
                // Either end opens streams on a work connection. One whose access shrank loses the connection
                // with every stream on it, and whatever it may still do opens another.
                let lost = |key| before.full(key) && !roster.full(key);
                for key in before.member_keys() {
                    if lost(own) || lost(key) {
                        self.cut_links(key);
                    }
                }
                self.apply_access(&roster, own);
                self.apply_data_permissions(&roster, own);
            }
            // This also runs at startup. A stream never reopens the roster for a thread update.
            *lock(&self.child_owners) = roster.child_owners();
            if roster.favorites != before.favorites {
                self.list.send(ListChange::Favorites(roster.favorites.clone()));
            }
            let revised =
                roster.local_preferences != before.local_preferences || !roster.holds_exactly(&before.shared());
            let present = if revised { self.exchanges.revise() } else { self.exchanges.present() };
            let members = roster.member_keys();
            let replaced = before.group_id().is_some() && before.group_id() != roster.group_id();
            let gone: Vec<PublicKey> =
                before.member_keys().into_iter().filter(|key| replaced || !members.contains(key)).collect();
            (Rewritten { value, roster, present, changed }, gone, revised)
        };
        for key in gone {
            lock(&self.last_good).remove(&key);
            self.catalogue.forget(&self.directory, key);
            if let Err(e) = self.configuration.forget_peer(key) {
                eprintln!("lithiumd: could not forget library choices: {e}");
            }
            self.cut_links(key);
        }
        if rewritten.changed {
            self.changed.send_replace(());
        }
        if revised {
            self.exchange_with_hub(false);
        }
        Ok(rewritten)
    }

    /// Tells the clients even when nothing changed, so that whoever asked hears how it stands.
    fn change<T>(&self, change: impl FnOnce(&mut Roster) -> Result<T, String>) -> Result<T, String> {
        let rewritten = self.rewrite(change)?;
        if !rewritten.changed {
            self.changed.send_replace(());
        }
        Ok(rewritten.value)
    }

    /// Every connection accepted and not yet handed on is ended before this returns.
    async fn listen(self: Arc<Self>, place: ListenAddress, first: Bound) {
        let (mut accepted, handshaking) = (JoinSet::new(), Handshaking::default());
        let listener = match first {
            Ok((listener, _)) => listener,
            Err(why) => {
                eprintln!("lithiumd: {why}");
                loop {
                    tokio::time::sleep(LISTEN_AGAIN_AFTER).await;
                    if let Ok((listener, bound)) = place.bind().await {
                        self.bound(bound);
                        break listener;
                    }
                }
            }
        };
        loop {
            tokio::select! {
                incoming = listener.accept() => match incoming {
                    Ok((_, from)) if matches!(place, ListenAddress::Lan { .. }) && !nearby(from.ip()) => {}
                    Ok((stream, from)) => {
                        dial::send_at_once(&stream);
                        let (machines, handshaking) = (self.clone(), handshaking.clone());
                        accepted.spawn(async move {
                            let Some(held) = handshaking.hold(from.ip()) else { return };
                            let heard = tokio::time::timeout(HANDSHAKE_WITHIN, machines.hear(stream)).await;
                            drop(held);
                            let from = from.ip().to_string();
                            let failed = match heard {
                                Ok(Ok(Some(Incoming::Group(grouped)))) => return machines.serve_group(grouped).await,
                                Ok(Ok(Some(Incoming::Tailnet(contact, protocol)))) => {
                                    // Authentication is over. Only the human decision may take minutes.
                                    if let Err(error) = machines.accept_tailnet(contact, protocol).await {
                                        machines.answered.failed(&from, format!("pairing with {from} failed: {error}"));
                                    }
                                    return;
                                }
                                Ok(Ok(None)) => return,
                                Ok(Err(error)) => format!("a connection from {from} failed: {error}"),
                                Err(_) => format!(
                                    "a connection from {from} did not finish its handshake within {} seconds",
                                    HANDSHAKE_WITHIN.as_secs()
                                ),
                            };
                            machines.answered.failed(&from, failed);
                        });
                    }
                    Err(error) => {
                        eprintln!("lithiumd: accepting another machine's connection failed: {error}");
                        // Such failures, like running out of file descriptors, last a while; do not spin on them.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
                Some(_) = accepted.join_next() => {}
            }
        }
    }

    async fn hear(self: &Arc<Self>, mut stream: TcpStream) -> io::Result<Option<Incoming>> {
        let mut first = [0];
        // A machine that reached another of this one's addresses sooner closes this connection unused.
        if stream.read(&mut first).await? == 0 {
            return Ok(None);
        }
        let [first] = first;
        if self.discovery_only() && first != tailnet::REVIEW {
            return Ok(None);
        }
        match first {
            PAIRING | review::CODE => self.paired(first, stream).await?,
            tailnet::REVIEW | TAILNET_PAIRING if first == tailnet::REVIEW || self.pairs_over_tailnet() => {
                return Ok(self.incoming(first, stream).await?.map(|contact| Incoming::Tailnet(contact, first)));
            }
            LINK => self.accept_work(stream).await?,
            GROUP => return Ok(self.grouped(stream).await?.map(Incoming::Group)),
            earlier if GROUP_BEFORE.contains(&earlier) => self.hear_outdated(earlier, stream).await?,
            PHONE_PAIRING => self.pair_phone(stream).await?,
            PHONE => self.accept_phone(stream).await?,
            PHONE_LEAVING => self.leave_phone(stream).await?,
            _ => {}
        }
        Ok(None)
    }

    /// A caller that proves no code is sent nothing.
    async fn proved_code(
        &self,
        protocol: u8,
        stream: &mut TcpStream,
    ) -> io::Result<Option<([u8; 32], PublicKey, snow::TransportState)>> {
        let first = read_frame(stream, HANDSHAKE_FRAME).await?;
        let Some((psk, mut handshake)) = self.opened(protocol, &first)? else { return Ok(None) };
        write_handshake(stream, &mut handshake).await?;
        let third = read_frame(stream, HANDSHAKE_FRAME).await?;
        read_handshake(&mut handshake, &third)?;
        let caller = remote(&handshake)?;
        Ok(Some((psk, caller, handshake.into_transport_mode().map_err(noise::failed)?)))
    }

    async fn paired(&self, protocol: u8, mut stream: TcpStream) -> io::Result<()> {
        let Some((psk, caller, mut transport)) = self.proved_code(protocol, &mut stream).await? else { return Ok(()) };
        let Some((name, invitation)) = lock(&self.codes)
            .iter()
            .find(|code| code.psk == psk && code.expires > SystemTime::now())
            .and_then(Code::invitation)
            .map(|(name, invitation)| (name.to_owned(), invitation))
        else {
            return Ok(());
        };
        let peer = pairing::Partner { key: caller, naming: MemberName::Found(name), at: None, device: None };
        if protocol == review::CODE {
            return self.accept_reviewed(pairing::Contact { stream, transport, peer }, Some((psk, invitation))).await;
        }
        if self.consume_code(&psk).is_none() {
            return Ok(());
        }
        let consent = pairing::Consent::Accepting(Some(invitation));
        self.introduce(&mut stream, &mut transport, peer, consent, false).await.map_err(io::Error::other)?;
        stream.shutdown().await
    }

    fn opened(&self, protocol: u8, first: &[u8]) -> io::Result<Option<([u8; 32], snow::HandshakeState)>> {
        let mut codes = lock(&self.codes);
        let now = SystemTime::now();
        codes.retain(|code| code.expires > now);
        if codes.is_empty() {
            return Ok(None);
        }
        let own = self.key().map_err(io::Error::other)?;
        for code in codes.iter().filter(|code| code.invitation().is_none() == (protocol == PHONE_PAIRING)) {
            let mut handshake = noise::handshake(protocol, &own, &code.psk, false)?;
            if read_handshake(&mut handshake, first).is_ok() {
                return Ok(Some((code.psk, handshake)));
            }
        }
        Ok(None)
    }

    fn consume_code(&self, psk: &[u8; 32]) -> Option<Code> {
        let mut codes = lock(&self.codes);
        let at = codes.iter().position(|code| &code.psk == psk)?;
        let code = codes.remove(at);
        self.changed.send_replace(());
        (code.expires > SystemTime::now()).then_some(code)
    }

    async fn reach_code(
        address: SocketAddr,
        own: &PrivateKey,
        psk: &[u8; 32],
        name: String,
        first: u8,
    ) -> Result<pairing::Contact, String> {
        let failed = |error: io::Error| format!("pairing with the daemon at {address} failed: {error}");
        let mut stream = pairing::connect(address).await?;
        let mut handshake = noise::handshake(first, own, psk, true).map_err(failed)?;
        let second = noise::first_reply(&mut stream, first, &mut handshake)
            .await
            .map_err(failed)?
            .ok_or_else(|| pairing::no_reply(address, "Use a fresh code. Each code works once for five minutes."))?;
        read_handshake(&mut handshake, &second).map_err(failed)?;
        let target = remote(&handshake).map_err(failed)?;
        if target == own.public() {
            return Err(format!("the daemon at {address} is this machine's own"));
        }
        write_handshake(&mut stream, &mut handshake).await.map_err(failed)?;
        let transport = handshake.into_transport_mode().map_err(|error| failed(noise::failed(error)))?;
        let peer = pairing::Partner { key: target, naming: MemberName::Typed(name), at: Some(address), device: None };
        Ok(pairing::Contact { stream, transport, peer })
    }
}

fn named(name: &str) -> Result<(), String> {
    name_fault(name).map_or(Ok(()), |fault| Err(fault.to_owned()))
}

fn said(error: io::Error) -> String {
    error.to_string()
}

/// In seconds, as the protocol gives a time.
fn since_epoch(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Connections yet to finish their handshake, by where they come from.
#[derive(Clone, Default)]
struct Handshaking(Arc<Mutex<HashMap<IpAddr, usize>>>);

struct Held(Handshaking, IpAddr);

impl Handshaking {
    /// `None` once too many have yet to finish theirs, from `from` or in all.
    fn hold(&self, from: IpAddr) -> Option<Held> {
        let mut counts = lock(&self.0);
        let held = counts.get(&from).copied().unwrap_or(0);
        if held == HANDSHAKING_MOST_FROM_ONE || counts.values().sum::<usize>() == HANDSHAKING_MOST {
            return None;
        }
        counts.insert(from, held + 1);
        Some(Held(self.clone(), from))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut counts = lock(&self.0.0);
        let held = counts.get_mut(&self.1).expect("a held connection is counted");
        *held -= 1;
        if *held == 0 {
            counts.remove(&self.1);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListenAddress {
    At(SocketAddr),
    Tailscale {
        port: u16,
    },
    /// Once the machine's access is first chosen, which is what a service installed afresh waits for.
    TailscaleAfterAccess,
    /// When no listening addresses were specified, offer a preview on Tailscale without enabling pairing.
    TailscalePreview,
    /// Every address of this machine, answering only nearby machines.
    Lan {
        port: u16,
    },
}

/// The word installed services hold, from when a machine's access was its kind.
pub(crate) const AFTER_ACCESS: &str = "tailscale-after-kind";
pub(crate) const TAILSCALE: &str = "tailscale";
const LAN: &str = "lan";

impl From<SocketAddr> for ListenAddress {
    fn from(address: SocketAddr) -> Self {
        Self::At(address)
    }
}

type Bound = Result<(TcpListener, SocketAddr), String>;

impl ListenAddress {
    async fn bind(self) -> Bound {
        let cannot = |why: &dyn std::fmt::Display| match self {
            Self::At(address) => {
                format!("cannot listen for other machines at {address} yet, and will try again: {why}")
            }
            Self::Tailscale { .. } | Self::TailscaleAfterAccess | Self::TailscalePreview => format!(
                "cannot listen for other machines at this machine's Tailscale address yet, and will try again: {why}"
            ),
            Self::Lan { port } => {
                format!(
                    "cannot listen for other machines at port {port} of this machine yet, and will try again: {why}"
                )
            }
        };
        let address = match self {
            Self::At(address) => address,
            Self::Lan { port } => SocketAddr::from(([0, 0, 0, 0], port)),
            Self::Tailscale { .. } | Self::TailscaleAfterAccess | Self::TailscalePreview => {
                let port = match self {
                    Self::Tailscale { port } => port,
                    _ => SHARED_PORT,
                };
                let status = tailscale::status().await.map_err(|why| cannot(&why))?;
                let address = status.addresses.into_iter().find(IpAddr::is_ipv4);
                SocketAddr::new(address.ok_or_else(|| cannot(&tailscale::Unavailable::NoAddress))?, port)
            }
        };
        let listener = TcpListener::bind(address).await.map_err(|error| cannot(&error))?;
        let bound = listener.local_addr().unwrap_or(address);
        Ok((listener, bound))
    }
}

pub fn listen_addresses() -> Result<Vec<ListenAddress>, String> {
    let Some(listen) = std::env::var_os("LITHIUM_LISTEN") else {
        return Ok(vec![ListenAddress::TailscalePreview]);
    };
    if listen == AFTER_ACCESS {
        return Ok(vec![ListenAddress::TailscaleAfterAccess]);
    }
    let listen = listen.into_string().map_err(|_| "LITHIUM_LISTEN is not UTF-8")?;
    listen.split([' ', ',']).filter(|place| !place.is_empty()).map(listen_place).collect()
}

fn listen_place(place: &str) -> Result<ListenAddress, String> {
    let port = |name: &str| match place.strip_prefix(name) {
        Some("") => Some(SHARED_PORT),
        Some(port) => port.strip_prefix(':').and_then(|port| port.parse().ok()),
        None => None,
    };
    if let Some(port) = port(TAILSCALE) {
        return Ok(ListenAddress::Tailscale { port });
    }
    if let Some(port) = port(LAN) {
        return Ok(ListenAddress::Lan { port });
    }
    place.parse().map(ListenAddress::At).map_err(|_| {
        format!(
            "LITHIUM_LISTEN holds {place:?}, which is not an IP address and a port, as 192.0.2.7:7300 or \
             [2001:db8::7]:7300, nor {TAILSCALE} or {TAILSCALE}:<port>, for this machine's Tailscale address, nor \
             {LAN} or {LAN}:<port>, for every address of this machine"
        )
    })
}

/// This machine, its local networks, and Tailscale's range.
fn nearby(source: IpAddr) -> bool {
    match source {
        IpAddr::V4(ip) => {
            let [first, second, ..] = ip.octets();
            ip.is_private() || ip.is_loopback() || ip.is_link_local() || (first == 100 && second & 0xc0 == 64)
        }
        IpAddr::V6(_) => false,
    }
}
