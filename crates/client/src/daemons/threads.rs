//! The threads each machine's current connection follows, each on a stream that opens with the thread as it stands
//! and goes on with its events. A thread's copy folds in only what the stream it was last opened on says, as an
//! earlier one is left once a later one opens.

use super::streams::{Reading, reader};
use super::{Daemons, NotReopened, NotSent, SubmittedMessage, ThreadCopy, Ticket};
use crate::catch_up::same;
use crate::change::{Change, ThreadChange};
use crate::link::Opened;
use crate::machine::{Machine, ThreadAt};
use crate::response::{self, Response};
use lithium_protocol::{
    Ended, Failure, RequestId, Streamed, Subscription, Thread, ThreadEvent, ThreadId, ThreadUpdate, request,
};

/// What opened a thread's stream, which says what its first snapshot, or its refusal, does.
#[derive(Clone, Copy)]
pub(super) enum Opening {
    /// Asked for by the app; asked again before it opens, it is not asked twice.
    Open,
    /// Of a thread followed when the link dropped.
    Again(ThreadId),
    /// Of the new thread held in [`crate::unsent::Unsent`], whose first message is handed once the app says what it
    /// runs on.
    Start,
    Fork,
    /// Its parent, and the message it is sent first, are held under its stream until it opens.
    SideChat,
}

/// Reads a thread's stream: `unopened` until its first snapshot, then of `thread`.
fn thread_reader(
    mut unopened: Option<Opening>,
    mut thread: Option<ThreadId>,
) -> impl FnMut(&mut Daemons, Ticket, Streamed<ThreadUpdate, ()>) -> Option<Response> + 'static {
    move |daemons, ticket, streamed| {
        let (machine, stream) = (ticket.machine, RequestId(ticket.request));
        match streamed {
            Streamed::Item(ThreadUpdate::Snapshot { thread: snapshot }) => {
                thread = Some(snapshot.id);
                match unopened.take() {
                    Some(opening) => daemons.opened(machine, stream, opening, *snapshot),
                    None => {
                        daemons.replaced(machine, stream, &snapshot);
                        None
                    }
                }
            }
            Streamed::Item(ThreadUpdate::Event { event }) => {
                daemons.thread_event(machine, stream, thread?, &event);
                None
            }
            Streamed::End(end) => match unopened.take() {
                Some(opening) => {
                    let refused = match end {
                        Ended::Failed(refused) => refused,
                        _ => Failure::failed("the daemon ended the thread's stream before sending the thread"),
                    };
                    daemons.not_opened(machine, stream, opening, refused)
                }
                None => {
                    daemons.thread_ended(machine, stream, thread?, &end);
                    None
                }
            },
        }
    }
}

impl Daemons {
    /// Of a request that opens a thread's stream, the ticket its opening is told under, where `told`.
    fn follow_thread<S: Subscription<Item = ThreadUpdate, Outcome = ()> + 'static>(
        &self,
        machine: Machine,
        asked: S,
        opening: Opening,
        told: bool,
    ) -> Result<Ticket, NotSent> {
        self.subscribing(machine, asked, Reading { told, held: true }, thread_reader(Some(opening), None))
    }

    /// Of a fork, the ticket told it is held and followed, or why not.
    pub(crate) fn ask_fork(&self, machine: Machine, asked: request::Fork) -> Result<Ticket, NotSent> {
        self.follow_thread(machine, asked, Opening::Fork, true)
    }

    /// Of a new thread, whose making is told as a change rather than under a ticket.
    pub(super) fn ask_starting(&mut self, machine: Machine, asked: request::Start) {
        self.daemon(machine);
        let _ = self.follow_thread(machine, asked, Opening::Start, false);
    }

    /// Of a side chat beside `parent`, `first` its first message, which goes back to the parent's box if it is not
    /// made. `None` where the daemon could not be asked.
    pub(super) fn ask_side_chat(
        &mut self,
        parent: ThreadAt,
        asked: request::SideChat,
        first: Option<SubmittedMessage>,
    ) -> Option<Ticket> {
        self.daemon(parent.machine);
        let ticket = self.follow_thread(parent.machine, asked, Opening::SideChat, true).ok()?;
        self.daemon(parent.machine).side_chats.insert(RequestId(ticket.request), (parent.id, first));
        Some(ticket)
    }

    /// Asks the new connection for each thread followed, `first` before the rest.
    pub(super) fn follow_again(&mut self, machine: Machine, first: Option<ThreadId>) {
        let others = self.held_on(machine).into_iter().filter(|id| Some(*id) != first);
        self.daemon(machine);
        for id in first.into_iter().chain(others.collect::<Vec<_>>()) {
            self.reopen(ThreadAt::new(machine, id));
        }
    }

    /// Asked of the daemon again, as the copy held of it is followed no more.
    fn reopen(&mut self, id: ThreadAt) {
        let asked = request::Open { thread: id.id };
        if let Ok(ticket) = self.follow_thread(id.machine, asked, Opening::Again(id.id), false) {
            self.daemon(id.machine).reopening.insert(id.id, RequestId(ticket.request));
        }
    }

    /// The ticket of the thread's opening, asked now or before. `None` where it could not be asked.
    pub fn open(&mut self, id: ThreadAt) -> Option<Ticket> {
        if let Some(stream) = self.each.get(&id.machine).and_then(|daemon| daemon.opening.get(&id.id)) {
            return Some(Ticket::of(id.machine, *stream));
        }
        if !self.up(id.machine) {
            return None;
        }
        self.daemon(id.machine);
        let ticket = self.follow_thread(id.machine, request::Open { thread: id.id }, Opening::Open, true).ok()?;
        self.daemon(id.machine).opening.insert(id.id, RequestId(ticket.request));
        Some(ticket)
    }

    /// Of a thread the link opened before the app began, whose stream the app reads from here on.
    pub fn follow(&mut self, id: ThreadAt, Opened { thread, stream, number }: Opened) -> ThreadCopy {
        let daemon = self.daemon(id.machine);
        daemon.following.insert(id.id, stream);
        let started_by = thread.started_by;
        let copy = ThreadCopy::new(thread);
        daemon.followed.insert(id.id, copy.clone());
        self.unsent.read(id, started_by);
        let read = reader(thread_reader(None, Some(id.id)));
        self.read_stream(id.machine, stream, Some(number), Reading { told: false, held: true }, read);
        copy
    }

    /// Whether the current connection follows the thread.
    pub fn follows(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).is_some_and(|daemon| daemon.following.contains_key(&id.id))
    }

    /// No longer drawn from: its stream ends, where the current connection follows it.
    pub fn leave(&mut self, id: ThreadAt) {
        let Some(daemon) = self.each.get_mut(&id.machine) else { return };
        daemon.followed.remove(&id.id);
        if let Some(stream) = daemon.following.remove(&id.id) {
            self.leave_stream(id.machine, stream);
        }
    }

    /// Of a stream that has yet to send its thread, what was held for it until then: a side chat's parent and first
    /// message.
    fn unopened(&mut self, machine: Machine, stream: RequestId) -> Option<(ThreadId, Option<SubmittedMessage>)> {
        let daemon = self.daemon(machine);
        daemon.opening.retain(|_, opening| *opening != stream);
        daemon.reopening.retain(|_, reopening| *reopening != stream);
        daemon.side_chats.remove(&stream)
    }

    /// Held and followed, as the stream's first snapshot shows it. A stream it was opened on before is left.
    fn opened(&mut self, machine: Machine, stream: RequestId, opening: Opening, thread: Thread) -> Option<Response> {
        let side_chat = self.unopened(machine, stream);
        let id = ThreadAt::new(machine, thread.id);
        if let Some(earlier) = self.daemon(machine).following.insert(thread.id, stream) {
            self.leave_stream(machine, earlier);
        }
        let daemon = self.daemon(machine);
        if let Opening::Again(_) = opening
            && let Some(held) = daemon.followed.get(&thread.id)
        {
            if !same(&held.read(), &thread) {
                daemon.not_reopened.insert(thread.id, NotReopened::Another(Box::new(thread)));
                self.changed.push_back(Change::NotReopened(id));
                return None;
            }
            held.replace(&thread);
            daemon.settle(thread.id, |send_id| thread.holds(send_id));
            self.resend(id);
            self.changed.push_back(Change::Thread { at: id, change: ThreadChange::Reopened });
            return None;
        }
        match daemon.followed.get(&thread.id) {
            Some(held) => held.replace(&thread),
            None => {
                daemon.followed.insert(thread.id, ThreadCopy::new(thread.clone()));
                self.unsent.read(id, thread.started_by);
            }
        }
        if let Opening::Start = opening {
            self.unsent.carry_new(id);
            self.started(id);
            self.changed.push_back(Change::Started(id));
            return None;
        }
        if let Some((_, Some(first))) = side_chat {
            self.hand(id, first);
        }
        self.changed.push_back(Change::Thread { at: id, change: ThreadChange::Held });
        Some(Response::Thread(response::thread::ThreadResponse::Opened(thread.id)))
    }

    /// Refused before it sent its thread.
    fn not_opened(
        &mut self,
        machine: Machine,
        stream: RequestId,
        opening: Opening,
        refused: Failure,
    ) -> Option<Response> {
        let side_chat = self.unopened(machine, stream);
        match opening {
            Opening::Again(thread) => {
                let refused = NotReopened::Refused(refused.message.clone());
                self.daemon(machine).not_reopened.insert(thread, refused);
                self.changed.push_back(Change::NotReopened(ThreadAt::new(machine, thread)));
            }
            Opening::Start => {
                self.give_start_back();
                self.start_refused = Some(refused.message.clone());
                self.changed.push_back(Change::NotStarted);
            }
            Opening::SideChat => {
                if let Some((parent, first)) = side_chat {
                    self.give_back(ThreadAt::new(machine, parent), first.into_iter().collect());
                }
            }
            Opening::Open | Opening::Fork => {}
        }
        Some(Response::Refused(refused.message))
    }

    /// The thread whole again, sent in place of the events the connection fell too far behind to be sent.
    fn replaced(&mut self, machine: Machine, stream: RequestId, thread: &Thread) {
        let Some(daemon) = self.each.get_mut(&machine) else { return };
        if daemon.following.get(&thread.id) != Some(&stream) {
            return;
        }
        let Some(held) = daemon.followed.get(&thread.id) else { return };
        held.replace(thread);
        daemon.settle(thread.id, |send_id| thread.holds(send_id));
        let at = ThreadAt::new(machine, thread.id);
        self.changed.push_back(Change::Thread { at, change: ThreadChange::Whole });
    }

    fn thread_event(&mut self, machine: Machine, stream: RequestId, thread: ThreadId, event: &ThreadEvent) {
        let Some(daemon) = self.each.get_mut(&machine) else { return };
        // Besides the daemon's whole copy, only a waiting message settles what was handed to the daemon, whichever of
        // the thread's streams says so.
        if let ThreadEvent::MessageWaiting { send_id: Some(taken), .. } = event {
            daemon.settle(thread, |send_id| send_id == *taken);
        }
        if daemon.following.get(&thread) != Some(&stream) {
            return;
        }
        if let Some(held) = daemon.followed.get(&thread) {
            held.change(|held| held.apply(event));
            let at = ThreadAt::new(machine, thread);
            self.changed.push_back(Change::Thread { at, change: ThreadChange::of(event) });
        }
    }

    /// The connection no longer follows the thread, which is gone where the daemon deleted it. A thread still held
    /// whose stream ended otherwise is opened again, as one a dropped link took, so the copy goes on following it.
    fn thread_ended(&mut self, machine: Machine, stream: RequestId, thread: ThreadId, end: &Ended<()>) {
        let Some(daemon) = self.each.get_mut(&machine) else { return };
        if daemon.following.get(&thread) != Some(&stream) {
            return;
        }
        daemon.following.remove(&thread);
        if let Ended::Deleted = end {
            self.changed.push_back(Change::Gone(ThreadAt::new(machine, thread)));
        } else if daemon.followed.contains_key(&thread) {
            self.reopen(ThreadAt::new(machine, thread));
        }
    }
}
