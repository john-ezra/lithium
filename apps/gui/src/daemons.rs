//! Where the app reaches its daemons, and nowhere else: the one [`Client`] the client library offers native apps,
//! started here, and its observer's notices, each carried here to the app's thread. Views read the library's
//! [`Snapshot`] and send through its client, both from [`Daemons::global`], and hear each notice as
//! [`crate::feature::Heard::Notice`]. The app never touches a socket, a wire message or the library's insides.

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use gpui::{App, AppContext, AsyncApp, Entity, EventEmitter, Global};
use lithium_client::client::{Client, Notice, Observer, Snapshot};
use lithium_client::link::Disconnected;
use lithium_client::local::local_socket_path;
use lithium_client::machine::Machine;
use std::sync::Arc;
use std::time::Duration;

/// How long the app waits after this machine's daemon could not be reached before it tries again, as it does until
/// the daemon is there.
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
    failed: Option<String>,
    snapshot: Arc<Snapshot>,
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

    pub fn link(&self) -> Link {
        if self.client.is_none() {
            return self.failed.clone().map_or(Link::Starting, Link::Down);
        }
        match self.snapshot.machines().into_iter().next().and_then(|here| here.down) {
            Some(Disconnected { reason, .. }) => Link::Down(reason),
            None => Link::Linked,
        }
    }

    /// Whether the machine's daemon can be reached: the link is up, and the machine is not down.
    pub fn reaches(&self, machine: Machine) -> bool {
        let up = self.snapshot.machines().into_iter().find(|state| state.machine == machine);
        self.link() == Link::Linked && up.is_some_and(|state| state.down.is_none())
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
/// from what it hears.
pub fn start(cx: &mut App) {
    let daemons = cx.new(|_| Daemons { client: None, failed: None, snapshot: Arc::default() });
    cx.set_global(Held(daemons.clone()));
    cx.spawn(async move |cx| {
        let (client, mut notices) = started(&daemons, cx).await;
        while let Some(notice) = notices.next().await {
            daemons.update(cx, |daemons, cx| {
                daemons.snapshot = client.snapshot();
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

/// The client, once this machine's daemon has answered, with the notices it tells.
async fn started(daemons: &Entity<Daemons>, cx: &mut AsyncApp) -> (Arc<Client>, UnboundedReceiver<Notice>) {
    let socket = local_socket_path().to_string_lossy().into_owned();
    loop {
        let (told, notices) = mpsc::unbounded();
        let socket = socket.clone();
        // Away from the app's thread, as it waits for the daemon's first answer.
        let starting = cx.background_spawn(async move { Client::start(socket, None, Box::new(Forward(told))) });
        match starting.await {
            Ok(client) => {
                let client = Arc::new(client);
                daemons.update(cx, |daemons, cx| {
                    daemons.snapshot = client.snapshot();
                    daemons.client = Some(client.clone());
                    daemons.failed = None;
                    cx.emit(Told::Link);
                });
                return (client, notices);
            }
            Err(failed) => {
                daemons.update(cx, |daemons, cx| {
                    if daemons.failed.as_ref() != Some(&failed.reason) {
                        daemons.failed = Some(failed.reason);
                        cx.emit(Told::Link);
                    }
                });
                cx.background_executor().timer(AGAIN).await;
            }
        }
    }
}
