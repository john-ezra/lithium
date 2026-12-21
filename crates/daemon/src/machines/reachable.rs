//! Listening and pairing are shared by all kinds. Load the kind before resuming stored threads,
//! even when the machine has no listener.

use super::files::Own;
use super::roster::Roster;
use super::{Bound, ListenAddress, Machines, files, lock};
use crate::tailscale;
use lithium_protocol::machines::{MachineKind, MachinesAnswer, ReachableBy, SHARED_PORT};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

const NOWHERE: &str = "this machine has nowhere to listen for other machines: LITHIUM_LISTEN names no place, and \
                       Tailscale is not installed here. Install Tailscale, or start the daemon with LITHIUM_LISTEN \
                       naming an IP address and a port where other machines reach it";

const NOT_SERVING: &str = "the daemon does not serve other machines";

/// A laptop moves between networks, and its address with it.
const ADDRESSES_CHECKED_EVERY: Duration = Duration::from_secs(60);

/// What is in force of [`Own`]. `by` is `None` where it was never set and the daemon was started with no place to
/// listen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Standing {
    pub needs_kind: bool,
    pub kind: MachineKind,
    pub by: Option<ReachableBy>,
}

#[derive(Clone, Copy)]
enum Change {
    Kind(MachineKind),
    By(ReachableBy),
}

type ReachableRequest = (Change, oneshot::Sender<Result<(), String>>);

pub(super) struct ReachableSetting {
    initial: Option<Own>,
    /// Told at each change to it, and to where the daemon listens.
    standing: watch::Sender<Standing>,
    asks: mpsc::UnboundedSender<ReachableRequest>,
    asked: Mutex<Option<mpsc::UnboundedReceiver<ReachableRequest>>>,
    /// Publish addresses only once the daemon has applied its listener configuration.
    in_force: AtomicBool,
}

impl ReachableSetting {
    pub(super) fn load(directory: &std::path::Path) -> Self {
        let initial = initial(directory).unwrap_or_else(|error| {
            eprintln!("lithiumd: cannot read machine settings, leaving work and listening disabled: {error}");
            Some(Own { kind: MachineKind::Controller, by: None, closed: true })
        });
        let kind = initial.unwrap_or_default().kind;
        let standing = watch::channel(Standing { kind, ..Standing::default() }).0;
        let (asks, asked) = mpsc::unbounded_channel();
        Self { initial, standing, asks, asked: Mutex::new(Some(asked)), in_force: AtomicBool::new(false) }
    }
}

struct Listeners {
    named: Vec<ListenAddress>,
    kept: Own,
    serve: mpsc::UnboundedSender<DuplexStream>,
    running: JoinSet<()>,
}

impl Listeners {
    fn places(&self) -> Result<Vec<ListenAddress>, String> {
        if !self.named.is_empty() {
            Ok(self.named.clone())
        } else if tailscale::installed() {
            Ok(vec![ListenAddress::Tailscale { port: SHARED_PORT }])
        } else {
            Err(NOWHERE.to_owned())
        }
    }

    /// With no way to be reached kept, naming places in `LITHIUM_LISTEN` means [`ReachableBy::Tailscale`], and naming
    /// none leaves this machine with none.
    fn standing(&self, kept: Own, needs_kind: bool) -> Standing {
        let by = kept.by.or((!kept.closed && !needs_kind && !self.named.is_empty()).then_some(ReachableBy::Tailscale));
        Standing { needs_kind, kind: kept.kind, by }
    }
}

impl Own {
    // First-time group setup can turn on listening. Subsequent role changes only change work.
    fn choosing(mut self, kind: MachineKind, setup: bool) -> Self {
        self.kind = kind;
        if setup {
            self.closed = false;
            if self.by.is_none() && tailscale::installed() {
                self.by = Some(ReachableBy::Tailscale);
            }
        }
        self
    }
}

pub(crate) fn install_kind(kind: MachineKind) -> Result<(), String> {
    let home = lithium_protocol::Home::of_this_user().map_err(|error| error.to_string())?;
    let directory = home.userdata().join("machines");
    let saved = files::read_reachable(&directory).map_err(|error| error.to_string())?;
    let own = saved.unwrap_or_default().choosing(kind, saved.is_none_or(|own| own.closed));
    lithium_protocol::private_folder()
        .recursive(true)
        .create(&directory)
        .and_then(|()| files::write_reachable(&directory, own))
        .map_err(|error| format!("cannot keep this machine's kind: {error}"))
}

fn initial(directory: &std::path::Path) -> std::io::Result<Option<Own>> {
    if let Some(own) = files::read_reachable(directory)? {
        return Ok(Some(own));
    }
    // Before kinds, a service could already be listening. Membership alone does not mean it was.
    let Some(key) = files::read_key(directory)? else { return Ok(None) };
    let roster = files::read_group(directory)?;
    let listened = roster.of(&key.public()).is_some_and(|kept| !kept.entry.listens.at.is_empty());
    Ok(listened.then(Own::default))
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
        serve: mpsc::UnboundedSender<DuplexStream>,
    ) -> impl Future<Output = ()> + Send + 'static {
        let kept = self.reachable.initial;
        // Older services and explicit addresses already opted into listening.
        let needs_kind = match kept {
            Some(own) => own.closed,
            None => named.is_empty() || named == [ListenAddress::TailscaleAfterKind],
        };
        let kept = kept.unwrap_or_default();
        let mut listeners = Listeners { named, kept, serve, running: JoinSet::new() };
        let standing = listeners.standing(kept, needs_kind);
        self.reachable.standing.send_replace(standing);
        self.reachable.in_force.store(true, Ordering::Relaxed);
        let asked = lock(&self.reachable.asked).take();
        let machines = self.clone();
        async move {
            let Some(mut asked) = asked else { return };
            if standing.by.is_some() {
                match listeners.places() {
                    Ok(places) => machines.open(&mut listeners, places).await,
                    Err(why) => eprintln!("lithiumd: {why}"),
                }
                machines.reachable.standing.send_modify(|_| ());
            }
            machines.publish();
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
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn standing(&self) -> Standing {
        *self.reachable.standing.borrow()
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
                ["100.100.100.100", "192.0.2.1"].into_iter().filter_map(leaves_from).collect()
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

    pub(crate) fn follow_reachability(&self) -> watch::Receiver<Standing> {
        self.reachable.standing.subscribe()
    }

    pub(super) fn reachability_answer(&self) -> MachinesAnswer {
        let (Standing { needs_kind, kind, by }, listening) = self.reachability();
        MachinesAnswer::Reachability { needs_kind, kind, by, listening }
    }

    pub(super) async fn set_reachability(&self, by: ReachableBy) -> Result<MachinesAnswer, String> {
        self.change_own(Change::By(by)).await?;
        Ok(self.reachability_answer())
    }

    pub(super) async fn set_own_kind(&self, kind: MachineKind) -> Result<(), String> {
        self.change_own(Change::Kind(kind)).await
    }

    /// Carried out to its end whether or not whoever asked stays.
    async fn change_own(&self, change: Change) -> Result<(), String> {
        let (answer, answered) = oneshot::channel();
        self.reachable.asks.send((change, answer)).map_err(|_| NOT_SERVING)?;
        answered.await.map_err(|_| NOT_SERVING)?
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
        roster.is_kind(own, standing.kind);
        if !listening.is_empty() {
            roster.listens_at(own, listening);
        }
        Ok(())
    }

    fn listening_at(&self, at: SocketAddr) {
        lock(&self.listening).push(at);
        eprintln!("lithiumd: listening for other machines at {at}");
    }

    async fn put_in_force(self: &Arc<Self>, listeners: &mut Listeners, change: Change) -> Result<(), String> {
        let kept = match change {
            Change::Kind(kind) => listeners.kept.choosing(kind, self.standing().needs_kind),
            Change::By(by) => Own { by: Some(by), closed: false, ..listeners.kept },
        };
        let standing = listeners.standing(kept, false);
        let places = match change {
            _ if standing.by.is_none() || !listeners.running.is_empty() => None,
            Change::By(_) => Some(listeners.places()?),
            Change::Kind(_) => listeners.places().map_err(|why| eprintln!("lithiumd: {why}")).ok(),
        };
        files::write_reachable(&self.directory, kept)
            .map_err(|error| format!("cannot keep this machine's kind and how it can be reached: {error}"))?;
        listeners.kept = kept;
        if let Some(places) = places {
            self.open(listeners, places).await;
        }
        self.reachable.standing.send_replace(standing);
        self.publish();
        Ok(())
    }

    /// Tells of nothing: [`Self::put_in_force`] tells of the change once.
    async fn open(self: &Arc<Self>, listeners: &mut Listeners, places: Vec<ListenAddress>) {
        for place in places {
            let first: Bound = place.bind().await;
            if let Ok((_, bound)) = &first {
                self.listening_at(*bound);
            }
            listeners.running.spawn(self.clone().listen(place, first, listeners.serve.clone()));
        }
    }
}

/// Connecting a UDP socket sends nothing, and gives it the local address the route to `to` leaves from.
fn leaves_from(to: &str) -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect((to, 9)).ok()?;
    socket.local_addr().ok().map(|local| local.ip())
}
