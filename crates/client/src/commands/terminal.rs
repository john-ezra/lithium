//! A thread's terminals.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::ThreadAt;
use crate::response::Response;
use crate::response::terminal::TerminalResponse;
use lithium_protocol::{Bytes, Ended, Streamed, TerminalEvent, TerminalId, TerminalNumber, TerminalSize, request};

/// One of a thread's terminals, by its number in the thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TerminalAt {
    pub thread: ThreadAt,
    pub number: TerminalNumber,
}

impl TerminalAt {
    pub fn new(thread: ThreadAt, number: TerminalNumber) -> Self {
        Self { thread, number }
    }
}

impl Daemons {
    /// Follows the terminal while it runs, or starts one at `size`. Answered with its screen and then each change, and at
    /// last with its end or its failure, all under the ticket, which tells them from an earlier following's. Ends this
    /// client's earlier following of the same terminal. It goes on in the daemon once nothing reads the ticket, which
    /// sends this client nothing more of it.
    pub fn open_terminal(&self, at: TerminalAt, size: TerminalSize) -> Result<Ticket, NotSent> {
        let TerminalAt { thread, number } = at;
        self.subscribe(thread.machine, request::OpenTerminal { thread: thread.id, number, size }, followed)
    }

    /// As [`Self::open_terminal`], but starts none: answered that the terminal ended if `terminal` no longer runs,
    /// whatever runs in its place. `size` takes effect only while no other client follows.
    pub fn follow_terminal(&self, at: TerminalAt, terminal: TerminalId, size: TerminalSize) -> Result<Ticket, NotSent> {
        let TerminalAt { thread, number } = at;
        self.subscribe(thread.machine, request::FollowTerminal { thread: thread.id, number, terminal, size }, followed)
    }

    /// Every process in its shell is asked to end, then killed, and its history goes with it. Each follower is sent
    /// the last screen and told it ended. Does nothing where no terminal of that number runs.
    pub fn close_terminal(&self, at: TerminalAt) -> Result<(), NotSent> {
        let TerminalAt { thread, number } = at;
        self.tell(thread.machine, request::CloseTerminal { thread: thread.id, number })
    }

    /// The user's typing, which makes this client the one whose size the terminal takes.
    pub fn type_into_terminal(&self, at: TerminalAt, bytes: Vec<u8>) -> Result<(), NotSent> {
        self.input(at, bytes, false)
    }

    /// This client's copy of the terminal answering what a program asked of it, such as where the cursor is. It reaches
    /// the programs only from the client whose size the terminal takes, and does not make this client that one.
    pub fn answer_terminal(&self, at: TerminalAt, bytes: Vec<u8>) -> Result<(), NotSent> {
        self.input(at, bytes, true)
    }

    /// Applied when the terminal takes this client's size, at once or later.
    pub fn resize_terminal(&self, at: TerminalAt, size: TerminalSize) -> Result<(), NotSent> {
        let TerminalAt { thread, number } = at;
        self.tell(thread.machine, request::ResizeTerminal { thread: thread.id, number, size })
    }

    fn input(&self, at: TerminalAt, bytes: Vec<u8>, reply: bool) -> Result<(), NotSent> {
        let TerminalAt { thread, number } = at;
        self.tell(thread.machine, request::TerminalInput { thread: thread.id, number, bytes: Bytes(bytes), reply })
    }
}

fn followed(_: &mut Daemons, _: Ticket, read: Streamed<TerminalEvent, ()>) -> Option<Response> {
    let read = match read {
        Streamed::Item(event) => TerminalResponse::Event(event),
        Streamed::End(Ended::Completed(())) => TerminalResponse::Ended,
        Streamed::End(Ended::Failed(failure)) => TerminalResponse::Failed(failure.message),
        Streamed::End(Ended::Left | Ended::Deleted) => return None,
    };
    Some(Response::Terminal(read))
}
