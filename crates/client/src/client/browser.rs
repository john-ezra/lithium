//! The commands of [`crate::commands::browser`].

use super::{Client, Ticket};
use crate::machine::ThreadAt;
use lithium_protocol::{BrowserAction, BrowserSize};

impl Client {
    pub fn open_browser(&self, at: ThreadAt, size: BrowserSize) -> Ticket {
        self.ask(move |daemons| daemons.open_browser(at, size))
    }

    pub fn browser_input(&self, at: ThreadAt, session: u64, action: BrowserAction) -> Ticket {
        self.ask(move |daemons| daemons.browser_input(at, session, action))
    }
}
