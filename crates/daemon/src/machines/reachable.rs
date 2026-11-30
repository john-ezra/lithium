//! How other machines can reach this one, as the protocol crate's `machines` documentation says: the user's setting,
//! kept in `machines` in the state directory once it is set, as [`files`] says, and before that taken from where the
//! daemon was started to listen, and the listeners it has the daemon run. A listener exists only while the setting
//! lets some machine in: one task runs them all, starting them as the setting turns on and ending them as it turns
//! off, each with every connection it accepted, at whatever stage, and then every link other machines hold to this
//! one, with no restart and no thread touched. Only an accepted connection keeps a pairing or makes a link, so once
//! they are all ended, which the change waits for before it is told, none is kept or made until a listener runs again.
//!
//! Where the daemon listens is also where the group dials this machine, which its own entry in the roster says once it
//! has one: the particular addresses it listens at, as each comes to be listened at, and none once nobody can reach it.
//! While it listens only at every address of the machine, which says nothing of where it is, or at none yet, the entry
//! is left as it stands, as the address a member dialed it at in pairing; and before the setting is put in force, as
//! the daemon starts, nothing is taken from it.

use super::roster::Roster;
use super::{Bound, Listen, Machines, files, lock};
use crate::tailscale;
use lithium_protocol::machines::{MachinesAnswer, ReachableBy, SHARED_PORT};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

/// Why a setting that lets machines in cannot be put in force.
const NOWHERE: &str = "this machine has nowhere to listen for other machines: LITHIUM_LISTEN names no place, and \
                       Tailscale is not installed here. Install Tailscale, or start the daemon with LITHIUM_LISTEN \
                       naming an IP address and a port where other machines reach it";

/// Why a change cannot be made: the daemon runs no listeners, as before it serves.
const NOT_SERVING: &str = "the daemon does not serve other machines";

/// A change a client asked for, and where to say what came of it.
type Asked = (ReachableBy, oneshot::Sender<Result<MachinesAnswer, String>>);

/// The setting in force, and where a change of it is asked for.
pub(super) struct Setting {
    /// The setting in force, told at each change to it and to where the daemon listens.
    by: watch::Sender<ReachableBy>,
    asks: mpsc::UnboundedSender<Asked>,
    /// What the task that runs the listeners takes the changes from, until it does.
    asked: Mutex<Option<mpsc::UnboundedReceiver<Asked>>>,
    /// Whether the setting has been put in force, before which `by` says nothing of how this machine is reached.
    in_force: AtomicBool,
}

impl Default for Setting {
    fn default() -> Self {
        let (asks, asked) = mpsc::unbounded_channel();
        let by = watch::channel(ReachableBy::Nobody).0;
        Self { by, asks, asked: Mutex::new(Some(asked)), in_force: AtomicBool::new(false) }
    }
}

/// The listeners, owned by the task that runs them, so that none outlives it.
struct Listeners {
    /// The places `LITHIUM_LISTEN` named.
    named: Vec<Listen>,
    serve: mpsc::UnboundedSender<DuplexStream>,
    running: JoinSet<()>,
    /// What stops each listener as it is dropped.
    stops: Vec<oneshot::Sender<()>>,
}

impl Listeners {
    /// Where to listen: the places named, or, with none, this machine's Tailscale address at the shared port, where
    /// Tailscale is installed. Finding it asks Tailscale nothing.
    fn places(&self) -> Result<Vec<Listen>, String> {
        if !self.named.is_empty() {
            Ok(self.named.clone())
        } else if tailscale::installed() {
            Ok(vec![Listen::Tailscale { port: SHARED_PORT }])
        } else {
            Err(NOWHERE.to_owned())
        }
    }
}

/// The setting kept in the state directory of this user's Lithium home, as a daemon started here would find it, or
/// why it cannot be read.
pub(crate) fn stored_reachability() -> Result<Option<ReachableBy>, String> {
    let home = lithium_protocol::Home::of_this_user().map_err(|error| error.to_string())?;
    files::read_reachable(&home.userdata().join("machines")).map_err(|error| error.to_string())
}

impl Machines {
    /// Puts in force the setting kept, or, where none is, the one the daemon was started with, `named` being the
    /// places `LITHIUM_LISTEN` names: naming any is [`ReachableBy::Tailscale`], and naming none [`ReachableBy::Nobody`].
    /// Returns what runs the listeners, handing `serve` the connection each link carries, and takes each change asked
    /// for, for as long as it runs. Every listener ends with it.
    pub(crate) fn keep_listening(
        self: &Arc<Self>,
        named: Vec<Listen>,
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

    /// How this machine can be reached, and the addresses the daemon listens at now.
    pub(crate) fn reachability(&self) -> (ReachableBy, Vec<SocketAddr>) {
        (*self.reachable.by.borrow(), lock(&self.listening).clone())
    }

    /// What tells of each change to [`Self::reachability`], from now on.
    pub(crate) fn follow_reachability(&self) -> watch::Receiver<ReachableBy> {
        self.reachable.by.subscribe()
    }

    pub(super) fn reachability_answer(&self) -> MachinesAnswer {
        let (by, listening) = self.reachability();
        MachinesAnswer::Reachability { by, listening }
    }

    /// Sets how this machine can be reached to `by`, as the task that runs the listeners carries it out, to its end
    /// whether or not the client that asked stays.
    pub(super) async fn set_reachability(&self, by: ReachableBy) -> Result<MachinesAnswer, String> {
        let (answer, answered) = oneshot::channel();
        self.reachable.asks.send((by, answer)).map_err(|_| NOT_SERVING)?;
        answered.await.map_err(|_| NOT_SERVING)?
    }

    /// Whether to go on with a pairing over Tailscale, which only that setting takes; another is refused in the log,
    /// in fixed words, as every refusal of one is.
    pub(super) fn pairs_over_tailnet(&self) -> bool {
        let takes = *self.reachable.by.borrow() == ReachableBy::Tailscale;
        if !takes {
            eprintln!("lithiumd: refused a pairing over Tailscale: this machine is not set to be reached so");
        }
        takes
    }

    /// Takes the daemon as listening at `at`, from now on, and tells of it.
    pub(super) fn bound(&self, at: SocketAddr) {
        self.listening_at(at);
        self.reachable.by.send_modify(|_| ());
        self.publish();
    }

    /// Has this machine's own entry say where the group dials it, as the module's documentation says, where that
    /// changed.
    fn publish(&self) {
        if let Err(error) = self.rewrite(|_| Ok(())) {
            eprintln!("lithiumd: cannot keep where the group dials this machine: {error}");
        }
    }

    /// Changes `roster`, held for writing, so that this machine's own entry, where it has one and is not removed, says
    /// where the group dials it, as the module's documentation says.
    pub(super) fn take_where_listening(&self, roster: &mut Roster) -> Result<(), String> {
        if !self.reachable.in_force.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(own) = files::read_key(&self.directory).map_err(|error| error.to_string())? else { return Ok(()) };
        let own = own.public();
        let (by, listening) = self.reachability();
        let addresses = match by {
            ReachableBy::Nobody => Vec::new(),
            _ => {
                let mut particular: Vec<SocketAddr> =
                    listening.into_iter().filter(|address| !address.ip().is_unspecified()).collect();
                particular.sort();
                particular.dedup();
                if particular.is_empty() {
                    return Ok(());
                }
                particular
            }
        };
        if roster.of(&own).is_some_and(|kept| !kept.entry.removed && kept.entry.addresses != addresses) {
            roster.write(own, |entry| entry.addresses = addresses);
        }
        Ok(())
    }

    fn listening_at(&self, at: SocketAddr) {
        lock(&self.listening).push(at);
        eprintln!("lithiumd: listening for other machines at {at}");
    }

    /// Puts `by` in force: kept first, so that what is in force is what the next start finds, then the listeners
    /// started, where none runs and it lets machines in, or ended, with every link other machines hold to this one,
    /// where it lets none in, and only then told of. Where it cannot be kept, or there is nowhere to listen, nothing
    /// changes.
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

    /// Starts a listener at each of `places`, each tried once before this returns, telling of none: what puts them in
    /// force tells of the change once.
    async fn open(self: &Arc<Self>, listeners: &mut Listeners, places: Vec<Listen>) {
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

    /// Ends every listener, with every connection it accepted, and then every link another machine holds to this one,
    /// each closed before this returns.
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
