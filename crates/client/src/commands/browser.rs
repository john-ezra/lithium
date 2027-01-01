//! One browser on the thread's machine, with one independent stream per viewer.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ThreadAt;
use crate::response::Response;
use crate::response::browser::BrowserResponse;
use lithium_protocol::{BrowserAction, BrowserEvent, BrowserSize, Ended, Streamed, request};

impl Daemons {
    /// Join the current browser or start one. Stop reading the ticket to leave it running, or send
    /// [`BrowserAction::Close`] to end the session for everyone.
    pub fn open_browser(&self, at: ThreadAt, size: BrowserSize) -> Result<Ticket, NotSent> {
        self.subscribe(at.machine, request::OpenBrowser { thread: at.id, size }, followed)
    }

    /// Only the session named by the stream's state can take this input, including frame acknowledgements.
    pub fn browser_input(&self, at: ThreadAt, session: u64, action: BrowserAction) -> Result<(), NotSent> {
        self.tell(at.machine, request::BrowserInput { thread: at.id, session, action })
    }
}

fn followed(_: &mut Daemons, _: Ticket, read: Streamed<BrowserEvent, ()>) -> Option<Response> {
    let read = match read {
        Streamed::Item(event) => BrowserResponse::Event(event),
        Streamed::End(Ended::Completed(())) => BrowserResponse::Ended,
        Streamed::End(Ended::Failed(failure)) => BrowserResponse::Failed(failure.message),
        Streamed::End(Ended::Left | Ended::Deleted) => return None,
    };
    Some(Response::Browser(read))
}
