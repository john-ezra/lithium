//! Where the app reaches its daemons, and nowhere else: the one [`Client`] the client library offers native apps,
//! started here, and its observer's notices, each carried here to the app's thread. Views read the library's
//! [`Snapshot`] and send through its client, both from [`Daemons::global`], and hear each notice as
//! [`crate::feature::Heard::Notice`]. The app never touches a socket, a wire message or the library's insides.

use crate::reopen;
use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use gpui::{App, AppContext, AsyncApp, Entity, EventEmitter, Global};
use lithium_client::client::{Client, Notice, Observer, Part, Snapshot, StartFailed};
use lithium_client::down;
use lithium_client::link::{Disconnected, Outage};
use lithium_client::local::local_socket_path;
use lithium_client::machine::Machine;
use lithium_client::palette::Tone;
use lithium_client::reopen::Typed;
use std::sync::Arc;
use std::time::Duration;

/// How long the app waits after this machine's daemon could not be used before it tries again, as it does until one it
/// can use is there, unless trying again cannot help.
const AGAIN: Duration = Duration::from_secs(2);

/// How the link to this machine's daemon stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// Nothing is known of the daemon yet.
    Starting,
    Linked,
    /// The link is down, or the daemon could not be reached yet, for the reason given in words for the user.
    Down(String),
}

pub struct Daemons {
    client: Option<Arc<Client>>,
    /// Why the client could not start, the last time it tried.
    failed: Option<Disconnected>,
    snapshot: Arc<Snapshot>,
    /// Moves whenever the threads list, machines roster, groups, or offers change.
    list_revision: u64,
}

/// What the daemons told the app, emitted by [`Daemons::entity`] once [`Daemons::snapshot`] holds it.
pub enum Told {
    Notice(Notice),
    /// How the link stands moved: the client started or could not, which no notice tells, or the link dropped or came
    /// back, told after that notice.
    Link,
}

/// GPUI hands out a global only by reference, so the entity that emits is kept in one.
struct Held(Entity<Daemons>);

impl Global for Held {}

impl EventEmitter<Told> for Daemons {}

impl Daemons {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Held>().0.read(cx)
    }

    pub fn entity(cx: &App) -> Entity<Self> {
        cx.global::<Held>().0.clone()
    }

    /// Through which a view sends, once the client has started.
    pub fn client(&self) -> Option<&Client> {
        self.client.as_deref()
    }

    /// What the library held when it last told the app something. Empty until the client starts.
    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// Moves whenever the threads list, machines roster, groups, or offers change.
    pub fn list_revision(&self) -> u64 {
        self.list_revision
    }

    /// Whether that machine's daemon can be reached now.
    pub fn reaches(&self, machine: Machine) -> bool {
        let up = self.snapshot.machines().into_iter().find(|state| state.machine == machine);
        self.link() == Link::Linked && up.is_some_and(|state| state.down.is_none())
    }

    pub fn link(&self) -> Link {
        match self.down(Machine::HERE) {
            Some(Disconnected { reason, .. }) => Link::Down(reason),
            None if self.client.is_none() => Link::Starting,
            None => Link::Linked,
        }
    }

    /// Why the machine's daemon cannot be reached, and whether trying again can bring it: this machine's from before
    /// the client started, as it could not.
    pub fn down(&self, machine: Machine) -> Option<Disconnected> {
        match &self.client {
            None => self.failed.clone().filter(|_| machine == Machine::HERE),
            Some(_) => self.snapshot.machines().into_iter().find(|state| state.machine == machine)?.down,
        }
    }

    /// What a view of what the machine's daemon has says of it while the link is down, as a bar says it.
    pub fn down_word(&self, machine: Machine, cx: &App) -> Option<(&'static str, Tone)> {
        let outage = self.down(machine)?.outage;
        let updating = self.snapshot.machines().iter().any(|state| state.machine == machine && state.updating);
        Some(down::word(machine, outage, updating, reopen::reopens(cx)))
    }

    /// Each permitted workspace link that is down, in the order of the machines.
    pub fn down_words(&self, cx: &App) -> Vec<(Machine, &'static str, Tone)> {
        let machines = match self.client {
            None => vec![Machine::HERE],
            Some(_) => {
                let roster = self.snapshot.roster();
                roster.all().into_iter().filter(|machine| roster.permits_link(*machine)).collect()
            }
        };
        let mut words: Vec<_> =
            machines.into_iter().filter_map(|machine| Some((machine, self.down_word(machine, cx)?))).collect();
        words.sort_unstable_by_key(|(machine, _)| *machine);
        words.into_iter().map(|(machine, (word, tone))| (machine, word, tone)).collect()
    }

    /// This machine's daemon is given up on, for the reason given, as one that runs a newer Lithium that could not
    /// take the app's place: the link is refused, which no try brings back.
    pub fn give_up(reason: String, cx: &mut App) {
        Self::entity(cx).update(cx, |daemons, cx| match &daemons.client {
            Some(client) => client.give_up(Machine::HERE, reason),
            None => {
                daemons.failed = Some(Disconnected { reason, outage: Outage::Refused });
                cx.emit(Told::Link);
            }
        });
    }
}

/// Carries each notice from the library's thread to the app's. Sending never waits, so the library is never held up.
struct Forward(UnboundedSender<Notice>);

impl Observer for Forward {
    fn notice(&self, notice: Notice) {
        _ = self.0.unbounded_send(notice);
    }
}

/// Starts the client, trying again quietly until this machine's daemon answers, and from then on has each notice
/// bring the snapshot up to date and go to whatever hears it. Nothing is drawn again here: each view redraws itself
/// from what it hears. With `on`, a linked machine's name, it opens on that machine. What the app an update replaced
/// had typed, the client holds from its first snapshot.
pub fn start(on: Option<String>, cx: &mut App) {
    let daemons = cx.new(|_| Daemons { client: None, failed: None, snapshot: Arc::default(), list_revision: 0 });
    cx.set_global(Held(daemons.clone()));
    let typed = reopen::take_typed(cx);
    cx.spawn(async move |cx| {
        let Some((client, mut notices)) = started(&daemons, on, typed, cx).await else { return };
        while let Some(notice) = notices.next().await {
            daemons.update(cx, |daemons, cx| {
                let prev_list = daemons.snapshot.list();
                let prev_roster = daemons.snapshot.roster();
                daemons.snapshot = client.snapshot();
                if !Arc::ptr_eq(&prev_list, &daemons.snapshot.list())
                    || !Arc::ptr_eq(&prev_roster, &daemons.snapshot.roster())
                    || matches!(
                        notice,
                        Notice::Changed(Part::List | Part::Machines | Part::Group | Part::Offers)
                            | Notice::Dropped { .. }
                            | Notice::Reconnected(_)
                    )
                {
                    daemons.list_revision = daemons.list_revision.wrapping_add(1);
                }
                let moved = matches!(notice, Notice::Dropped { .. } | Notice::Reconnected(_));
                cx.emit(Told::Notice(notice));
                if moved {
                    cx.emit(Told::Link);
                }
            });
        }
    })
    .detach();
}

/// The client, once this machine's daemon has answered, with the notices it tells; or nothing, where trying again
/// cannot bring it, as where the daemon's Lithium is newer than the app's. A daemon whose Lithium is older is tried
/// again, as restarting it on its update brings the two level, and the app sends it nothing but its first hello until
/// then.
async fn started(
    daemons: &Entity<Daemons>,
    on: Option<String>,
    typed: Typed,
    cx: &mut AsyncApp,
) -> Option<(Arc<Client>, UnboundedReceiver<Notice>)> {
    let socket = local_socket_path().to_string_lossy().into_owned();
    loop {
        let (told, notices) = mpsc::unbounded();
        let (socket, on, typed) = (socket.clone(), on.clone(), typed.clone());
        // Away from the app's thread, as it waits for the daemon's first answer.
        let starting = cx.background_spawn(async move { Client::start(socket, on, Box::new(Forward(told)), typed) });
        match starting.await {
            Ok(client) => {
                let client = Arc::new(client);
                daemons.update(cx, |daemons, cx| {
                    daemons.snapshot = client.snapshot();
                    daemons.list_revision = daemons.list_revision.wrapping_add(1);
                    daemons.client = Some(client.clone());
                    daemons.failed = None;
                    cx.emit(Told::Link);
                });
                return Some((client, notices));
            }
            Err(StartFailed { reason, outage }) => {
                let failed = Disconnected { reason, outage };
                daemons.update(cx, |daemons, cx| {
                    if daemons.failed.as_ref() != Some(&failed) {
                        daemons.failed = Some(failed);
                        cx.emit(Told::Link);
                    }
                });
                if matches!(outage, Outage::Newer | Outage::Refused) {
                    return None;
                }
                cx.background_executor().timer(AGAIN).await;
            }
        }
    }
}
