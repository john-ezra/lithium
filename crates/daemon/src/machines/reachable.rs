//! A listener exists only while the setting lets some machine in. Turning it off ends every listener, every connection
//! one accepted, and every link other machines hold to this one before the change is told, so none is kept or made
//! until a listener runs again. Where members found this machine is theirs to write, and nothing here takes it away.

use super::roster::Roster;
use super::{Bound, ListenAddress, Machines, files, lock};
use crate::tailscale;
use lithium_protocol::machines::{MachinesAnswer, ReachableBy, SHARED_PORT};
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

type ReachableRequest = (ReachableBy, oneshot::Sender<Result<MachinesAnswer, String>>);

pub(super) struct ReachableSetting {
    /// Told at each change to it, and to where the daemon listens.
    by: watch::Sender<ReachableBy>,
    asks: mpsc::UnboundedSender<ReachableRequest>,
    asked: Mutex<Option<mpsc::UnboundedReceiver<ReachableRequest>>>,
    /// Before this is set, `by` says nothing of how this machine is reached.
    in_force: AtomicBool,
}

impl Default for ReachableSetting {
    fn default() -> Self {
        let (asks, asked) = mpsc::unbounded_channel();
        let by = watch::channel(ReachableBy::Nobody).0;
        Self { by, asks, asked: Mutex::new(Some(asked)), in_force: AtomicBool::new(false) }
    }
}

/// Owned by the task that runs them, so that none outlives it.
struct Listeners {
    named: Vec<ListenAddress>,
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
}

pub(crate) fn stored_reachability() -> Result<Option<ReachableBy>, String> {
    let home = lithium_protocol::Home::of_this_user().map_err(|error| error.to_string())?;
    files::read_reachable(&home.userdata().join("machines")).map_err(|error| error.to_string())
}

impl Machines {
    /// With no setting kept, naming places in `LITHIUM_LISTEN` means [`ReachableBy::Tailscale`], and naming none
    /// [`ReachableBy::Nobody`]. Every listener ends with the returned future.
    pub(crate) fn keep_listening(
        self: &Arc<Self>,
        named: Vec<ListenAddress>,
        serve: mpsc::UnboundedSender<DuplexStream>,
    ) -> impl Future<Output = ()> + Send + 'static {
        let by = match files::read_reachable(&self.directory) {
            Ok(Some(by)) => by,
            Ok(None) if named.is_empty() => ReachableBy::Nobody,
            Ok(None) => ReachableBy::Tailscale,
            Err(error) => {
                eprintln!(
                    "lithiumd: listens for no other machine, since it cannot read how this machine is reached: {error}"
                );
                ReachableBy::Nobody
            }
        };
        self.reachable.by.send_replace(by);
        self.reachable.in_force.store(true, Ordering::Relaxed);
        let asked = lock(&self.reachable.asked).take();
        let mut listeners = Listeners { named, serve, running: JoinSet::new(), stops: Vec::new() };
        let machines = self.clone();
        async move {
            let Some(mut asked) = asked else { return };
            if by != ReachableBy::Nobody {
                match listeners.places() {
                    Ok(places) => machines.open(&mut listeners, places).await,
                    Err(why) => eprintln!("lithiumd: {why}"),
                }
                machines.reachable.by.send_modify(|_| ());
            }
            machines.publish();
            while let Some((by, answer)) = asked.recv().await {
                let changed = machines.put_in_force(&mut listeners, by).await;
                let _ = answer.send(changed.map(|()| machines.reachability_answer()));
            }
        }
    }

    pub(crate) fn reachability(&self) -> (ReachableBy, Vec<SocketAddr>) {
        (*self.reachable.by.borrow(), lock(&self.listening).clone())
    }

    pub(crate) fn follow_reachability(&self) -> watch::Receiver<ReachableBy> {
        self.reachable.by.subscribe()
    }

    pub(super) fn reachability_answer(&self) -> MachinesAnswer {
        let (by, listening) = self.reachability();
        MachinesAnswer::Reachability { by, listening }
    }

    /// Carried out to its end whether or not the client that asked stays.
    pub(super) async fn set_reachability(&self, by: ReachableBy) -> Result<MachinesAnswer, String> {
        let (answer, answered) = oneshot::channel();
        self.reachable.asks.send((by, answer)).map_err(|_| NOT_SERVING)?;
        answered.await.map_err(|_| NOT_SERVING)?
    }

    pub(super) fn pairs_over_tailnet(&self) -> bool {
        let takes = *self.reachable.by.borrow() == ReachableBy::Tailscale;
        if !takes {
            eprintln!("lithiumd: refused a pairing over Tailscale: this machine is not set to be reached so");
        }
        takes
    }

    pub(super) fn bound(&self, at: SocketAddr) {
        self.listening_at(at);
        self.reachable.by.send_modify(|_| ());
        self.publish();
    }

    fn publish(&self) {
        if let Err(error) = self.rewrite(|_| Ok(())) {
            eprintln!("lithiumd: cannot keep where this machine listens: {error}");
        }
    }

    /// `roster` must be held for writing.
    pub(super) fn take_where_listening(&self, roster: &mut Roster) -> Result<(), String> {
        if !self.reachable.in_force.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(own) = files::read_key(&self.directory).map_err(|error| error.to_string())? else { return Ok(()) };
        let own = own.public();
        let (by, listening) = self.reachability();
        let addresses = match by {
            ReachableBy::Nobody => Vec::new(),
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
    /// started or ended. Where it cannot be kept, or there is nowhere to listen, nothing changes.
    async fn put_in_force(self: &Arc<Self>, listeners: &mut Listeners, by: ReachableBy) -> Result<(), String> {
        let opening = by != ReachableBy::Nobody && listeners.running.is_empty();
        let places = if opening { Some(listeners.places()?) } else { None };
        files::write_reachable(&self.directory, by)
            .map_err(|error| format!("cannot keep how this machine can be reached: {error}"))?;
        if by == ReachableBy::Nobody {
            self.close(listeners).await;
        }
        if let Some(places) = places {
            self.open(listeners, places).await;
        }
        self.reachable.by.send_replace(by);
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
