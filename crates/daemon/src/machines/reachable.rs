//! Listening and pairing are the same whatever a machine's access. Load its access before resuming stored threads,
//! even when the machine has no listener.

use super::files::Own;
use super::roster::Roster;
use super::{Bound, ListenAddress, Machines, files, lock};
use crate::tailscale;
use lithium_protocol::machines::{MachineAccess, MachinesAnswer, PairingGoal, PairingPlan, ReachableBy, SHARED_PORT};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

const NOT_SERVING: &str = "the daemon does not serve other machines";

/// A laptop moves between networks, and its address with it.
const ADDRESSES_CHECKED_EVERY: Duration = Duration::from_secs(60);

/// What is in force of [`Own`]. `by` is `None` where it was never set and the daemon was started with no place to
/// listen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Standing {
    /// A service installed afresh listens nowhere until its user first chooses its access.
    pub needs_access: bool,
    pub access: MachineAccess,
    pub by: Option<ReachableBy>,
    pub lan: Option<bool>,
}

enum Change {
    Access(MachineAccess),
    SetupPairing,
    By(ReachableBy),
    Lan(bool),
    Pair { access: MachineAccess, serve: bool, tailnet: Option<ReachableBy>, lan: bool, ready: Reserved },
}

type ReachableRequest = (Change, oneshot::Sender<Result<(), String>>);
type Reserved = oneshot::Sender<(Vec<SocketAddr>, oneshot::Sender<()>)>;

/// The listener task holds any new sockets without serving them. Dropping this on a refusal, timeout or
/// cancellation releases the reservation without writing the choice or publishing it to other clients.
pub(super) struct PreparedPairing {
    pub(super) listening: Vec<SocketAddr>,
    accept: oneshot::Sender<()>,
    applied: oneshot::Receiver<Result<(), String>>,
}

impl PreparedPairing {
    pub(super) async fn apply(self) -> Result<(), String> {
        self.accept.send(()).map_err(|_| NOT_SERVING)?;
        self.applied.await.map_err(|_| NOT_SERVING)?
    }
}

pub(super) struct ReachableSetting {
    initial: Option<Own>,
    /// Told at each change to it, and to where the daemon listens.
    standing: watch::Sender<Standing>,
    asks: mpsc::UnboundedSender<ReachableRequest>,
    asked: Mutex<Option<mpsc::UnboundedReceiver<ReachableRequest>>>,
    /// Publish addresses only once the daemon has applied its listener configuration.
    in_force: AtomicBool,
    /// Held from before the daemon takes clients until it has tried once to listen at each of its places.
    opening: Arc<tokio::sync::Mutex<()>>,
}

impl ReachableSetting {
    pub(super) fn load(directory: &std::path::Path) -> Self {
        let initial = initial(directory).unwrap_or_else(|error| {
            eprintln!("lithiumd: cannot read machine settings, leaving work and listening disabled: {error}");
            Some(Own::UNREADABLE)
        });
        let access = initial.unwrap_or(Own::FRESH).access;
        let standing = watch::channel(Standing { needs_access: false, access, by: None, lan: None }).0;
        let (asks, asked) = mpsc::unbounded_channel();
        let in_force = AtomicBool::new(false);
        Self { initial, standing, asks, asked: Mutex::new(Some(asked)), in_force, opening: Arc::default() }
    }
}

struct Listeners {
    named: Vec<ListenAddress>,
    kept: Own,
    running: JoinSet<()>,
}

impl Listeners {
    /// Explicit addresses and services set up before the LAN option keep their default Tailscale policy.
    /// Choosing local networking alone never authorizes pairing without a code.
    fn standing(&self, kept: Own, needs_access: bool) -> Standing {
        let lan = configurable(&self.named).then_some(kept.lan.unwrap_or(false));
        let by = kept.by.or_else(|| {
            if kept.closed || needs_access {
                None
            } else if lan == Some(true) {
                Some(ReachableBy::Code)
            } else if lan.is_none() || kept.lan.is_none() && self.named == [ListenAddress::TailscaleAfterAccess] {
                Some(ReachableBy::Tailscale)
            } else {
                None
            }
        });
        Standing { needs_access, access: kept.access, by, lan }
    }

    fn for_pairing(
        &self,
        current: Standing,
        access: MachineAccess,
        serve: bool,
        tailnet: Option<ReachableBy>,
        lan: bool,
    ) -> Result<Own, String> {
        if self.kept.closed && !configurable(&self.named) {
            return Err("Incoming connections are off. Enable them in Settings > This machine > Connection & startup before hosting work or becoming the hub.".into());
        }
        let mut kept = Own { access, closed: false, ..self.kept };
        if lan {
            if tailnet.is_some() || !configurable(&self.named) {
                return Err("Local network listening cannot be enabled for this pairing.".into());
            }
            if current.lan != Some(true) {
                kept.lan = Some(true);
                kept.by = current.by;
            }
        } else if serve && tailnet.is_none() && current.lan == Some(false) {
            return Err("Enable local network listening on this machine before pairing.".into());
        } else if current.by.is_none() {
            // A service without a saved LAN choice would otherwise default to Tailscale on restart.
            kept.lan = Some(false);
            if serve {
                kept.by = tailnet;
            }
        }
        Ok(kept)
    }
}

impl Own {
    // First-time group setup can turn on listening. Later changes of access only change work.
    fn choosing(mut self, access: MachineAccess, setup: bool) -> Self {
        self.access = access;
        if setup {
            self.closed = false;
            if self.by.is_none() && tailscale::installed() {
                self.by = Some(ReachableBy::Tailscale);
            }
        }
        self
    }
}

// The service supplies TailscaleAfterAccess in the absence of an explicit LITHIUM_LISTEN.
fn configurable(named: &[ListenAddress]) -> bool {
    matches!(named, [] | [ListenAddress::TailscaleAfterAccess | ListenAddress::TailscalePreview])
}

pub(super) fn places(named: &[ListenAddress], lan: bool) -> Vec<ListenAddress> {
    let named = if named == [ListenAddress::TailscalePreview] { &[] } else { named };
    if lan && configurable(named) {
        vec![ListenAddress::Lan { port: SHARED_PORT }]
    } else if named.is_empty() && tailscale::installed() {
        vec![ListenAddress::Tailscale { port: SHARED_PORT }]
    } else {
        named.to_vec()
    }
}

/// For a service installed with the access its machine starts with. `asked` is given the work switches the machine
/// has, for those the command line did not name.
pub(crate) fn install_access(asked: lithium_protocol::machines::AccessAsked) -> Result<(), String> {
    let home = lithium_protocol::Home::of_this_user().map_err(|error| error.to_string())?;
    let directory = home.userdata().join("machines");
    let saved = files::read_reachable(&directory).map_err(|error| error.to_string())?;
    let kept = saved.unwrap_or(Own::FRESH);
    let own = kept.choosing(asked.settle(kept.access.work()), saved.is_none_or(|own| own.closed));
    lithium_protocol::private_folder()
        .recursive(true)
        .create(&directory)
        .and_then(|()| files::write_reachable(&directory, own))
        .map_err(|error| format!("cannot keep this machine's access: {error}"))
}

fn initial(directory: &std::path::Path) -> std::io::Result<Option<Own>> {
    if let Some(own) = files::read_reachable(directory)? {
        return Ok(Some(own));
    }
    // Before a machine kept anything of itself, a service could already be listening. Membership alone does not mean
    // it was.
    let Some(key) = files::read_key(directory)? else { return Ok(None) };
    let roster = files::read_group(directory)?;
    let listened = roster.of(&key.public()).is_some_and(|kept| !kept.entry.listens.at.is_empty());
    Ok(listened.then_some(Own::FRESH))
}

pub(crate) fn stored_reachability() -> Result<Option<Own>, String> {
    let home = lithium_protocol::Home::of_this_user().map_err(|error| error.to_string())?;
    initial(&home.userdata().join("machines")).map_err(|error| error.to_string())
}

impl Machines {
    /// Every listener ends with this future.
    pub(crate) fn keep_listening(
        self: &Arc<Self>,
        named: Vec<ListenAddress>,
        serve: mpsc::UnboundedSender<super::Channel>,
    ) -> impl Future<Output = ()> + Send + 'static {
        self.work.listening(serve);
        let kept = self.reachable.initial;
        // Older services and explicit addresses already opted into listening.
        let needs_access = match kept {
            Some(own) => own.closed,
            None => configurable(&named),
        };
        let mut kept = kept.unwrap_or(Own::FRESH);
        kept.access = self.standing().access;
        let mut listeners = Listeners { named, kept, running: JoinSet::new() };
        let standing = listeners.standing(kept, needs_access);
        self.reachable.standing.send_replace(standing);
        self.reachable.in_force.store(true, Ordering::Relaxed);
        let opening = self.reachable.opening.clone().try_lock_owned();
        let asked = lock(&self.reachable.asked).take();
        let machines = self.clone();
        async move {
            let Some(mut asked) = asked else { return };
            machines.resume(&mut listeners).await;
            drop(opening);
            let mut moved = tokio::time::interval(ADDRESSES_CHECKED_EVERY);
            loop {
                tokio::select! {
                    asked = asked.recv() => {
                        let Some((change, answer)) = asked else { return };
                        let _ = answer.send(machines.put_in_force(&mut listeners, change).await);
                    }
                    _ = moved.tick() => {
                        if lock(&machines.listening).iter().any(|bound| bound.ip().is_unspecified()) {
                            machines.publish();
                            machines.reachable.standing.send_modify(|_| ());
                        }
                    }
                }
            }
        }
    }

    /// In a group, a machine is what the hub last gave it, whatever it kept of itself.
    pub(super) fn apply_access(&self, roster: &Roster, own: super::PublicKey) {
        if let Some(access) = roster.access_of(own) {
            self.reachable.standing.send_if_modified(|current| {
                if current.access == access && !current.needs_access {
                    return false;
                }
                current.access = access;
                current.needs_access = false;
                true
            });
        }
    }

    pub(crate) fn standing(&self) -> Standing {
        *self.reachable.standing.borrow()
    }

    /// This machine's access as its group's hub last gave it, where it is in one.
    fn granted(&self) -> Option<MachineAccess> {
        let own = files::read_key(&self.directory).ok()??.public();
        self.roster().ok()?.access_of(own)
    }

    pub(crate) fn reachability(&self) -> (Standing, Vec<SocketAddr>) {
        (*self.reachable.standing.borrow(), self.published())
    }

    /// Where other machines dial this one. A listener at every address is dialed at this machine's Tailscale address,
    /// then at the one its default route leaves from.
    pub(super) fn published(&self) -> Vec<SocketAddr> {
        let mut published = Vec::new();
        for bound in lock(&self.listening).iter() {
            let found: Vec<IpAddr> = if bound.ip().is_unspecified() {
                [[100, 100, 100, 100], [192, 0, 2, 1]].map(IpAddr::from).into_iter().filter_map(leaves_from).collect()
            } else {
                vec![bound.ip()]
            };
            for ip in found {
                let address = SocketAddr::new(ip, bound.port());
                if !published.contains(&address) {
                    published.push(address);
                }
            }
        }
        published
    }

    /// A client can ask before the daemon has found where it listens, which Tailscale may take seconds to say. Until
    /// then [`Self::published`] holds too few addresses, or none.
    pub(super) async fn tried_to_listen(&self) {
        drop(self.reachable.opening.lock().await);
    }

    pub(crate) fn follow_reachability(&self) -> watch::Receiver<Standing> {
        self.reachable.standing.subscribe()
    }

    pub(super) fn reachability_answer(&self) -> MachinesAnswer {
        let (Standing { needs_access, access, by, lan }, listening) = self.reachability();
        MachinesAnswer::Reachability { needs_access, access, by, lan, listening }
    }

    pub(super) async fn set_reachability(&self, by: ReachableBy) -> Result<MachinesAnswer, String> {
        self.change_own(Change::By(by)).await?;
        Ok(self.reachability_answer())
    }

    pub(super) async fn set_lan(&self, enabled: bool) -> Result<MachinesAnswer, String> {
        self.change_own(Change::Lan(enabled)).await?;
        Ok(self.reachability_answer())
    }

    pub(super) async fn set_own_access(&self, access: MachineAccess) -> Result<(), String> {
        self.change_own(Change::Access(access)).await
    }

    pub(super) async fn setup_pairing(&self) -> Result<(), String> {
        self.change_own(Change::SetupPairing).await
    }

    fn request_change(&self, change: Change) -> Result<oneshot::Receiver<Result<(), String>>, String> {
        let (answer, answered) = oneshot::channel();
        self.reachable.asks.send((change, answer)).map_err(|_| NOT_SERVING)?;
        Ok(answered)
    }

    /// Direct settings changes finish whether or not whoever asked stays.
    async fn change_own(&self, change: Change) -> Result<(), String> {
        self.request_change(change)?.await.map_err(|_| NOT_SERVING)?
    }

    pub(super) async fn prepare_pairing(&self, plan: &PairingPlan) -> Result<Option<PreparedPairing>, String> {
        let serve = plan.needs_listener();
        if !serve {
            if plan.lan {
                return Err("Local network access cannot be enabled for this pairing.".into());
            }
            // Rewriting a machine whose access stays as it is would erase a legacy opt-out that overrides configured
            // addresses.
            if plan.goal == PairingGoal::Add || self.standing().access == plan.access {
                return Ok(None);
            }
        }
        let tailnet = plan.preview.over_tailscale.then_some(if plan.code.is_some() {
            ReachableBy::Code
        } else {
            ReachableBy::Tailscale
        });
        let (ready, reserved) = oneshot::channel();
        let pairing = Change::Pair { access: plan.access, serve, tailnet, lan: plan.lan, ready };
        let applied = self.request_change(pairing)?;
        let Ok((listening, accept)) = reserved.await else {
            applied.await.map_err(|_| NOT_SERVING)??;
            return Err(NOT_SERVING.into());
        };
        if serve && listening.is_empty() {
            return Err("This machine could not start listening. Check the network and try again.".into());
        }
        Ok(Some(PreparedPairing { listening, accept, applied }))
    }

    pub(super) fn discovery_only(&self) -> bool {
        self.reachable.in_force.load(Ordering::Relaxed) && self.standing().by.is_none()
    }

    pub(super) fn pairs_over_tailnet(&self) -> bool {
        let takes = self.reachable.standing.borrow().by == Some(ReachableBy::Tailscale);
        if !takes {
            eprintln!("lithiumd: refused a pairing over Tailscale: this machine is not set to be reached so");
        }
        takes
    }

    pub(super) fn bound(&self, at: SocketAddr) {
        self.listening_at(at);
        self.reachable.standing.send_modify(|_| ());
        self.publish();
    }

    fn publish(&self) {
        if let Err(error) = self.rewrite(|_| Ok(())) {
            eprintln!("lithiumd: cannot keep what this machine tells the group of itself: {error}");
        }
    }

    /// `roster` must be held for writing. A machine with no entry, as one in no group, says nothing.
    pub(super) fn say_own(&self, roster: &mut Roster) -> Result<(), String> {
        let Some(own) = files::read_key(&self.directory).map_err(|error| error.to_string())? else { return Ok(()) };
        let own = own.public();
        roster.confirm_preferences(own);
        if !self.reachable.in_force.load(Ordering::Relaxed) {
            return Ok(());
        }
        let (standing, listening) = self.reachability();
        // A hub that has admitted nobody yet may hold no entry of its own, and nobody else can give it its access.
        if roster.hub() == Some(own) && roster.of(&own).is_none() {
            roster.identify_self(own, "");
            roster.grant(own, standing.access);
        }
        roster.listens_at(own, listening);
        Ok(())
    }

    fn listening_at(&self, at: SocketAddr) {
        lock(&self.listening).push(at);
        eprintln!("lithiumd: listening for other machines at {at}");
    }

    async fn put_in_force(self: &Arc<Self>, listeners: &mut Listeners, change: Change) -> Result<(), String> {
        listeners.kept.access = self.standing().access;
        let requires_listener = matches!(change, Change::By(_) | Change::Pair { serve: true, .. });
        let mut reserve = None;
        let kept = match change {
            Change::Access(access) => listeners.kept.choosing(access, self.standing().needs_access),
            Change::SetupPairing => listeners.kept.choosing(listeners.kept.access, true),
            Change::By(by) => Own { by: Some(by), closed: false, ..listeners.kept },
            Change::Pair { access, serve, tailnet, lan, ready } => {
                reserve = Some(ready);
                listeners.for_pairing(self.standing(), access, serve, tailnet, lan)?
            }
            Change::Lan(lan) => {
                if !configurable(&listeners.named) {
                    return Err("LITHIUM_LISTEN sets the listening addresses for this machine.".into());
                }
                if listeners.kept.lan.unwrap_or(false) == lan {
                    self.reachable.standing.send_modify(|_| ());
                    return Ok(());
                }
                let by = if lan { self.standing().by } else { listeners.kept.by };
                Own { lan: Some(lan), by, closed: false, ..listeners.kept }
            }
        };
        let standing = listeners.standing(kept, false);
        let rebind = listeners.kept.lan.unwrap_or(false) != kept.lan.unwrap_or(false)
            || self.standing().by.is_some() != standing.by.is_some();
        let mut places = (standing.by.is_some() && (rebind || listeners.running.is_empty()))
            .then(|| places(&listeners.named, kept.lan.unwrap_or(false)));
        if requires_listener && places.as_ref().is_some_and(Vec::is_empty) {
            return Err("No address to listen on. Enable the local network or start Tailscale first.".into());
        }
        let mut reserved = Vec::new();
        let decision = if let Some(ready) = reserve {
            let listening = if let Some(places) = places.take() {
                // The preview socket and the LAN listener can share a port, so they cannot both be bound.
                listeners.running.shutdown().await;
                for place in places {
                    reserved.push((place, place.bind().await));
                }
                reserved.iter().filter_map(|(_, first)| first.as_ref().ok().map(|(_, at)| *at)).collect()
            } else {
                lock(&self.listening).clone()
            };
            let (accept, accepted) = oneshot::channel();
            let _ = ready.send((listening, accept));
            accepted.await.map_err(|_| "Pairing cancelled.".to_owned())
        } else {
            Ok(())
        };
        // Whoever approved a pairing may have changed the work switches this machine asked for, and the group it has
        // joined by now says which it has.
        let access = self.granted().unwrap_or(kept.access);
        let (kept, standing) = (Own { access, ..kept }, Standing { access, ..standing });
        if let Err(why) = decision.and_then(|()| {
            files::write_reachable(&self.directory, kept)
                .map_err(|error| format!("cannot keep this machine's access and how it can be reached: {error}"))
        }) {
            if !reserved.is_empty() {
                drop(reserved);
                self.resume(listeners).await;
            }
            return Err(why);
        }
        listeners.kept = kept;
        if rebind {
            listeners.running.shutdown().await;
            lock(&self.listening).clear();
        }
        if let Some(places) = places {
            self.open(listeners, places).await;
        }
        for (place, first) in reserved {
            self.start_listener(listeners, place, first);
        }
        self.reachable.standing.send_replace(standing);
        if standing.by.is_none() && listeners.running.is_empty() {
            self.offer_preview(listeners);
        }
        self.publish();
        Ok(())
    }

    async fn resume(self: &Arc<Self>, listeners: &mut Listeners) {
        if self.standing().by.is_some() {
            lock(&self.listening).clear();
            let places = places(&listeners.named, listeners.kept.lan.unwrap_or(false));
            self.open(listeners, places).await;
            self.reachable.standing.send_modify(|_| ());
        } else {
            self.offer_preview(listeners);
        }
        self.publish();
    }

    /// Only the Tailscale review exchange is admitted here. This address is never advertised to the group
    /// or counted as a listener when choosing a hub. An explicit opt-out continues to win.
    fn offer_preview(self: &Arc<Self>, listeners: &mut Listeners) {
        if listeners.kept.closed || listeners.named.is_empty() || !configurable(&listeners.named) {
            return;
        }
        let machines = self.clone();
        listeners.running.spawn(async move {
            let place = ListenAddress::Tailscale { port: SHARED_PORT };
            loop {
                if let Ok(bound) = place.bind().await {
                    machines.listen(place, Ok(bound)).await;
                    return;
                }
                tokio::time::sleep(ADDRESSES_CHECKED_EVERY).await;
            }
        });
    }

    /// Tells of nothing: [`Self::put_in_force`] tells of the change once.
    async fn open(self: &Arc<Self>, listeners: &mut Listeners, places: Vec<ListenAddress>) {
        for place in places {
            self.start_listener(listeners, place, place.bind().await);
        }
    }

    fn start_listener(self: &Arc<Self>, listeners: &mut Listeners, place: ListenAddress, first: Bound) {
        if let Ok((_, bound)) = &first {
            self.listening_at(*bound);
        }
        listeners.running.spawn(self.clone().listen(place, first));
    }
}

/// Connecting a UDP socket sends nothing, and gives it the local address the route to `to` leaves from.
pub(super) fn leaves_from(to: IpAddr) -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect((to, 9)).ok()?;
    socket.local_addr().ok().map(|local| local.ip())
}
