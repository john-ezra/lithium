//! Where the app reaches its daemons, and nowhere else: the one [`Client`] the client library offers native apps,
//! started here, and its observer's notices, each turned here into a redraw. Features read what the daemons hold
//! through [`Daemons::global`], send through its client, and hear each notice in [`crate::feature::Feature::heard`].
//! The snapshot is read here and nowhere else, so that a change to the library's surface is a change to this file. The
//! app never touches a socket, a wire message or the library's insides.

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedSender};
use gpui::{App, AppContext, Entity, EventEmitter, Global};
use lithium_client::client::{Client, Notice, Observer, Snapshot};
use lithium_client::link::Disconnected;
use lithium_client::local::local_socket_path;
use std::sync::Arc;

/// How the link to this machine's daemon stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// The client is starting, and nothing is known of the daemon yet.
    Starting,
    Linked,
    /// The link is down, or the client could not start, for the reason given in words for the user.
    Down(String),
}

pub struct Daemons {
    client: Result<Option<Arc<Client>>, String>,
    snapshot: Arc<Snapshot>,
}

/// GPUI hands out a global only by reference, so the entity that emits the notices is kept in one.
struct Held(Entity<Daemons>);

impl Global for Held {}

impl EventEmitter<Notice> for Daemons {}

impl Daemons {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Held>().0.read(cx)
    }

    /// What emits each notice, once the snapshot holds what it tells.
    pub fn entity(cx: &App) -> Entity<Self> {
        cx.global::<Held>().0.clone()
    }

    /// Through which a feature sends, once it has started.
    #[expect(dead_code, reason = "the first feature to send comes with a later slice")]
    pub fn client(&self) -> Option<&Client> {
        self.client.as_ref().ok().and_then(Option::as_deref)
    }

    /// This machine's name, while its daemon is linked.
    pub fn here(&self) -> Option<String> {
        match self.link() {
            Link::Linked => self.snapshot.machines().into_iter().next().map(|this| this.name),
            _ => None,
        }
    }

    /// How many projects the daemons list.
    pub fn projects(&self) -> usize {
        self.snapshot.list().projects.len()
    }

    pub fn link(&self) -> Link {
        match &self.client {
            Err(reason) => Link::Down(reason.clone()),
            Ok(None) => Link::Starting,
            Ok(Some(_)) => match self.snapshot.machines().into_iter().next().and_then(|this| this.down) {
                Some(Disconnected { reason, .. }) => Link::Down(reason),
                None => Link::Linked,
            },
        }
    }
}

/// Carries each notice from the library's thread to the app's. Sending never waits, so the library is never held up.
struct Told(UnboundedSender<Notice>);

impl Observer for Told {
    fn notice(&self, notice: Notice) {
        _ = self.0.unbounded_send(notice);
    }
}

/// Starts the client, away from the app's thread since it waits for the daemon's first answer, and from then on has
/// each notice bring the snapshot up to date, go to whatever hears it, and draw the window again.
pub fn start(cx: &mut App) {
    let daemons = cx.new(|_| Daemons { client: Ok(None), snapshot: Arc::default() });
    cx.set_global(Held(daemons.clone()));
    let (told, mut notices) = mpsc::unbounded();
    let starting = cx.background_spawn(async move {
        Client::start(local_socket_path(), None, Box::new(Told(told))).map(Arc::new).map_err(|failed| failed.reason)
    });
    cx.spawn(async move |cx| {
        let started = starting.await;
        let client = started.as_ref().ok().cloned();
        daemons.update(cx, |daemons, cx| {
            daemons.client = started.map(Some);
            if let Some(client) = &client {
                daemons.snapshot = client.snapshot();
            }
            cx.notify();
        });
        cx.update(|cx| cx.refresh_windows());
        let Some(client) = client else { return };
        while let Some(notice) = notices.next().await {
            daemons.update(cx, |daemons, cx| {
                daemons.snapshot = client.snapshot();
                cx.emit(notice);
            });
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}
