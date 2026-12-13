//! A listener exists only while this machine's kind lets a machine in and it has been given a way to be reached.
//! Ending the listening ends every listener, every connection one accepted, and every link other machines hold to this
//! one before the change is told, so none is kept or made until a listener runs again. Where members found this
//! machine is theirs to write, and nothing here takes it away.
//!
//! `reachable.json` decides this machine's kind before the first listener opens. This machine publishes its kind and
//! listening addresses to the group. Only a service without a saved kind consults its previous listening addresses
//! to distinguish an existing listener from a machine that never chose to listen.

use super::files::Own;
use super::roster::Roster;
use super::{Bound, ListenAddress, Machines, files, lock};
use crate::tailscale;
use lithium_protocol::machines::{MachineKind, MachinesAnswer, ReachableBy, SHARED_PORT};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

const NOWHERE: &str = "this machine has nowhere to listen for other machines: LITHIUM_LISTEN names no place, and \
                       Tailscale is not installed here. Install Tailscale, or start the daemon with LITHIUM_LISTEN \
                       naming an IP address and a port where other machines reach it";

const NOT_SERVING: &str = "the daemon does not serve other machines";

/// What is in force of [`Own`]. `by` is `None` where it was never set and the daemon was started with no place to
/// listen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Standing {
    pub needs_kind: bool,
    pub kind: MachineKind,
    pub by: Option<ReachableBy>,
}

impl Standing {
    fn listens(self) -> bool {
        self.kind != MachineKind::Controller && self.by.is_some()
    }
}

#[derive(Clone, Copy)]
enum Change {
    Kind(MachineKind),
    By(ReachableBy),
}

type ReachableRequest = (Change, oneshot::Sender<Result<(), String>>);

pub(super) struct ReachableSetting {
    /// Told at each change to it, and to where the daemon listens.
    standing: watch::Sender<Standing>,
    asks: mpsc::UnboundedSender<ReachableRequest>,
    asked: Mutex<Option<mpsc::UnboundedReceiver<ReachableRequest>>>,
    /// Before this is set, `standing` says nothing of this machine.
    in_force: AtomicBool,
}

impl Default for ReachableSetting {
    fn default() -> Self {
        let (asks, asked) = mpsc::unbounded_channel();
        let standing = watch::channel(Standing::default()).0;
        Self { standing, asks, asked: Mutex::new(Some(asked)), in_force: AtomicBool::new(false) }
    }
}

/// Owned by the task that runs them, so that none outlives it.
struct Listeners {
    named: Vec<ListenAddress>,
    kept: Own,
    serve: mpsc::UnboundedSender<DuplexStream>,
    running: JoinSet<()>,
    /// Dropping one stops its listener.
    stops: Vec<oneshot::Sender<()>>,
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
        let by = kept.by.or((!needs_kind && !self.named.is_empty()).then_some(ReachableBy::Tailscale));
        Standing { needs_kind, kind: kept.kind, by }
    }
}

impl Own {
    // Only an explicit choice can enable a listener on an older installation that had none.
    fn choosing(mut self, kind: MachineKind) -> Self {
        self.kind = kind;
        if kind != MachineKind::Controller && self.by.is_none() && tailscale::installed() {
            self.by = Some(ReachableBy::Tailscale);
        }
        self
    }
}

pub(crate) fn install_kind(kind: MachineKind) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    let home = lithium_protocol::Home::of_this_user().map_err(|error| error.to_string())?;
    let directory = home.userdata().join("machines");
    let own = files::read_reachable(&directory).map_err(|error| error.to_string())?.unwrap_or_default().choosing(kind);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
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
    /// This machine's kind is read here, before the returned future opens any listener. Every listener ends with that
    /// future.
    pub(crate) fn keep_listening(
        self: &Arc<Self>,
        named: Vec<ListenAddress>,
        serve: mpsc::UnboundedSender<DuplexStream>,
    ) -> impl Future<Output = ()> + Send + 'static {
        let kept = match initial(&self.directory) {
            Ok(kept) => kept,
            Err(error) => {
                eprintln!(
                    "lithiumd: listens for no other machine, as a controller, since it cannot read this machine's \
                     kind: {error}"
                );
                Some(Own { kind: MachineKind::Controller, by: None })
            }
        };
        // Older services and explicit addresses already opted into listening.
        let needs_kind = kept.is_none() && (named.is_empty() || named == [ListenAddress::TailscaleAfterKind]);
        let kept = kept.unwrap_or_default();
        let mut listeners = Listeners { named, kept, serve, running: JoinSet::new(), stops: Vec::new() };
        let standing = listeners.standing(kept, needs_kind);
        self.reachable.standing.send_replace(standing);
        self.reachable.in_force.store(true, Ordering::Relaxed);
        let asked = lock(&self.reachable.asked).take();
        let machines = self.clone();
        async move {
            let Some(mut asked) = asked else { return };
            if standing.listens() {
                match listeners.places() {
                    Ok(places) => machines.open(&mut listeners, places).await,
                    Err(why) => eprintln!("lithiumd: {why}"),
                }
                machines.reachable.standing.send_modify(|_| ());
            }
            machines.publish();
            while let Some((change, answer)) = asked.recv().await {
                let _ = answer.send(machines.put_in_force(&mut listeners, change).await);
            }
        }
    }

    pub(crate) fn reachability(&self) -> (Standing, Vec<SocketAddr>) {
        (*self.reachable.standing.borrow(), lock(&self.listening).clone())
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
        if !self.reachable.in_force.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(own) = files::read_key(&self.directory).map_err(|error| error.to_string())? else { return Ok(()) };
        let own = own.public();
        let (standing, listening) = self.reachability();
        roster.is_kind(own, standing.kind);
        let addresses = match standing.kind {
            MachineKind::Controller => Vec::new(),
            _ if listening.is_empty() => return Ok(()),
            _ => {
                let mut addresses = listening;
                addresses.sort();
                addresses.dedup();
                addresses
            }
        };
        roster.listens_at(own, addresses);
        Ok(())
    }

    fn listening_at(&self, at: SocketAddr) {
        lock(&self.listening).push(at);
        eprintln!("lithiumd: listening for other machines at {at}");
    }

    /// Kept first, so that what is in force is what the next start finds, and told of only once the listeners have
    /// started or ended. Where it cannot be kept, nothing changes; nor where a way to be reached is asked for and there
    /// is nowhere to listen, though a machine made no controller with nowhere to listen is one all the same.
    async fn put_in_force(self: &Arc<Self>, listeners: &mut Listeners, change: Change) -> Result<(), String> {
        let kept = match change {
            Change::Kind(kind) => listeners.kept.choosing(kind),
            Change::By(by) => Own { by: Some(by), ..listeners.kept },
        };
        let standing = listeners.standing(kept, false);
        let places = match change {
            _ if !standing.listens() || !listeners.running.is_empty() => None,
            Change::By(_) => Some(listeners.places()?),
            Change::Kind(_) => listeners.places().map_err(|why| eprintln!("lithiumd: {why}")).ok(),
        };
        files::write_reachable(&self.directory, kept)
            .map_err(|error| format!("cannot keep this machine's kind and how it can be reached: {error}"))?;
        listeners.kept = kept;
        if !standing.listens() {
            self.close(listeners).await;
        }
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
            let (stop, stopped) = oneshot::channel();
            listeners.stops.push(stop);
            let stopped = async {
                let _ = stopped.await;
            };
            listeners.running.spawn(self.clone().listen(place, first, listeners.serve.clone(), stopped));
        }
    }

    async fn close(&self, listeners: &mut Listeners) {
        listeners.stops.clear();
        while listeners.running.join_next().await.is_some() {}
        for at in lock(&self.listening).drain(..) {
            eprintln!("lithiumd: stopped listening for other machines at {at}");
        }
        let links: Vec<_> = lock(&self.links).drain(..).collect();
        for (_, link) in links {
            link.abort();
            let _ = link.await;
        }
    }
}
