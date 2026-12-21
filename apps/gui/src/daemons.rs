//! Where the app reaches its daemons, and nowhere else: the one `Client` the client library offers native apps, started
//! here, and its observer's notices, each turned here into a redraw. Features read what the daemons hold from the
//! [`Daemons`] global and send through it. The app never touches a socket, a wire message or the library's insides.
//!
//! The library's `Client` is being built. Until it is, the app links to no daemon, and says so.

use gpui::{App, Global};

/// How the link to this machine's daemon stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// The app has no way to reach a daemon yet.
    NotLinked,
}

pub struct Daemons {
    link: Link,
}

impl Global for Daemons {}

impl Daemons {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn link(&self) -> Link {
        self.link
    }
}

/// Starts the client and has its notices redraw the window. A notice comes on the library's own thread; it is carried to
/// the app's, where the copy the features read is brought up to date and the windows are drawn again.
pub fn start(cx: &mut App) {
    cx.set_global(Daemons { link: Link::NotLinked });
}
