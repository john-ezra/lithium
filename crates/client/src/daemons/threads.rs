//! The threads each machine's current connection follows, each on a stream that opens with the thread as it stands
//! and goes on with its events. A thread's copy folds in only what the stream it was last opened on says, as an
//! earlier one is left once a later one opens.

use super::streams::{Reading, reader};
use super::{Daemons, Followed, NotReopened, NotSent, Notice, SubmittedMessage, ThreadCopy, ThreadStream, Ticket};
use crate::change::ThreadChange;
use crate::link::Opened;
use crate::machine::{Machine, ThreadAt};
use crate::response::{Response, ThreadResponse};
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

    /// Of a new thread, whose making is told as [`Notice::Started`] rather than under a ticket.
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
        self.open_with(id, Opening::Again(id.id), false);
    }

    /// The ticket of the thread's opening, asked now or before, by the app or by the library as it follows what the app
    /// shows. `None` where it could not be asked.
    pub fn open(&mut self, id: ThreadAt) -> Option<Ticket> {
        if let Some(stream) = self.opening(id) {
            self.tell_stream(id.machine, stream);
            return Some(Ticket::of(id.machine, stream));
        }
        self.ask_open(id, true)
    }

    /// The stream of a thread asked for that has yet to send it.
    fn opening(&self, id: ThreadAt) -> Option<RequestId> {
        let followed = self.each.get(&id.machine)?.threads.get(&id.id)?;
        let stream = followed.stream.filter(|stream| !stream.opened && followed.copy.is_none())?;
        Some(stream.request)
    }

    /// Whether the thread is followed, or asked for: held by the current connection, or on its way.
    pub(super) fn asked_for(&self, id: ThreadAt) -> bool {
        self.each
            .get(&id.machine)
            .and_then(|daemon| daemon.threads.get(&id.id))
            .is_some_and(|followed| followed.stream.is_some())
    }

    pub(super) fn ask_open(&mut self, id: ThreadAt, told: bool) -> Option<Ticket> {
        self.up(id.machine).then(|| self.open_with(id, Opening::Open, told)).flatten()
    }

    fn open_with(&mut self, id: ThreadAt, opening: Opening, told: bool) -> Option<Ticket> {
        self.daemon(id.machine);
        let ticket = self.follow_thread(id.machine, request::Open { thread: id.id }, opening, told).ok()?;
        let stream = ThreadStream { request: RequestId(ticket.request), opened: false };
        if let Some(replaced) = self.daemon(id.machine).threads.entry(id.id).or_default().stream.replace(stream) {
            self.leave_stream(id.machine, replaced.request);
        }
        Some(ticket)
    }

    /// Of a thread the link opened before the app began, whose stream the app reads from here on.
    pub fn follow(&mut self, id: ThreadAt, Opened { thread, stream, number }: Opened) -> ThreadCopy {
        let started_by = thread.started_by;
        let copy = ThreadCopy::new(thread);
        let followed =
            Followed { copy: Some(copy.clone()), stream: Some(ThreadStream { request: stream, opened: true }) };
        self.daemon(id.machine).threads.insert(id.id, followed);
        self.unsent.read(id, started_by);
        let read = reader(thread_reader(None, Some(id.id)));
        self.read_stream(id.machine, stream, Some(number), Reading { told: false, held: true }, read);
        copy
    }

    /// Whether the current connection follows the thread.
    pub fn follows(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).is_some_and(|daemon| daemon.following(id.id).is_some())
    }

    /// No longer drawn from: its copy goes, and its stream ends where the current connection follows it.
    pub(super) fn leave(&mut self, id: ThreadAt) {
        let Some(daemon) = self.each.get_mut(&id.machine) else { return };
        let stream = daemon.threads.remove(&id.id).and_then(|followed| followed.stream);
        if let Some(stream) = stream {
            self.leave_stream(id.machine, stream.request);
        }
    }

    /// Of a stream that has yet to send its thread, what was held for it until then: a side chat's parent and first
    /// message.
    fn unopened(&mut self, machine: Machine, stream: RequestId) -> Option<(ThreadId, Option<SubmittedMessage>)> {
        let daemon = self.daemon(machine);
        daemon.threads.retain(|_, followed| {
            followed.stream = followed.stream.filter(|asked| asked.request != stream);
            followed.copy.is_some() || followed.stream.is_some()
        });
        daemon.side_chats.remove(&stream)
    }

    /// Held and followed, as the stream's first snapshot shows it. A stream it was opened on before is left.
    fn opened(&mut self, machine: Machine, stream: RequestId, opening: Opening, thread: Thread) -> Option<Response> {
        let side_chat = self.unopened(machine, stream);
        let id = ThreadAt::new(machine, thread.id);
        let followed = self.daemon(machine).threads.entry(thread.id).or_default();
        if let Some(earlier) = followed.stream.replace(ThreadStream { request: stream, opened: true }) {
            self.leave_stream(machine, earlier.request);
        }
        let daemon = self.daemon(machine);
        if let Opening::Again(_) = opening
            && let Some(held) = daemon.copy(thread.id)
        {
            if !same(&held.read(), &thread) {
                daemon.not_reopened.insert(thread.id, NotReopened::Another(Box::new(thread)));
                self.told.push_back(Notice::NotReopened(id));
                return None;
            }
            held.replace(&thread);
            daemon.settle(thread.id, |send_id| thread.holds(send_id));
            self.resend(id);
            self.drafts_take(id, None);
            self.told.push_back(Notice::Reopened(id));
            return None;
        }
        match daemon.copy(thread.id) {
            Some(held) => held.replace(&thread),
            None => self.hold(id, thread.clone()),
        }
        if let Opening::Start = opening {
            self.unsent.carry_new(id);
            self.started(id);
            self.told.push_back(Notice::Started(id));
            return None;
        }
        if let Some((_, Some(first))) = side_chat {
            self.hand(id, first);
        }
        Some(ThreadResponse::Opened(thread.id).into())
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
                self.told.push_back(Notice::NotReopened(ThreadAt::new(machine, thread)));
            }
            Opening::Start => {
                self.give_start_back();
                self.start_refused = Some(refused.message.clone());
                self.told.push_back(Notice::NotStarted);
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
        if daemon.following(thread.id) != Some(stream) {
            return;
        }
        let Some(held) = daemon.copy(thread.id) else { return };
        held.replace(thread);
        daemon.settle(thread.id, |send_id| thread.holds(send_id));
        let at = ThreadAt::new(machine, thread.id);
        self.drafts_take(at, None);
    }

    fn thread_event(&mut self, machine: Machine, stream: RequestId, thread: ThreadId, event: &ThreadEvent) {
        let Some(daemon) = self.each.get_mut(&machine) else { return };
        // Besides the daemon's whole copy, only a waiting message settles what was handed to the daemon, whichever of
        // the thread's streams says so.
        if let ThreadEvent::MessageWaiting { send_id: Some(taken), .. } = event {
            daemon.settle(thread, |send_id| send_id == *taken);
        }
        if daemon.following(thread) != Some(stream) {
            return;
        }
        if let Some(held) = daemon.copy(thread) {
            held.change(ThreadChange::of(event), |held| held.apply(event));
            let answered = match event {
                ThreadEvent::Answered { item, .. } | ThreadEvent::Replied { item, .. } => Some(*item),
                _ => None,
            };
            self.drafts_take(ThreadAt::new(machine, thread), answered);
        }
    }

    /// The connection no longer follows the thread, which is gone where the daemon deleted it. A thread still held
    /// whose stream ended otherwise is opened again, as one a dropped link took, so the copy goes on following it.
    fn thread_ended(&mut self, machine: Machine, stream: RequestId, thread: ThreadId, end: &Ended<()>) {
        let Some(daemon) = self.each.get_mut(&machine) else { return };
        if daemon.following(thread) != Some(stream) {
            return;
        }
        let Some(followed) = daemon.threads.get_mut(&thread) else { return };
        followed.stream = None;
        if let Ended::Deleted = end {
            self.told.push_back(Notice::Gone(ThreadAt::new(machine, thread)));
        } else if followed.copy.is_some() {
            self.reopen(ThreadAt::new(machine, thread));
        }
    }
}

/// A thread number names a thread only within one daemon's state: a thread is the one held only if it carries the same
/// random start identifier (one kept before starts were named carries none, and is taken as the one held).
fn same(held: &Thread, sent: &Thread) -> bool {
    held.started_by.zip(sent.started_by).is_none_or(|(a, b)| a == b)
}

#[cfg(test)]
mod tests {
    use super::same;
    use lithium_protocol::{ItemId, SendId, Thread, ThreadEvent, ThreadId};

    #[test]
    fn a_thread_named_by_its_start_is_the_one_held_by_that_name_alone() {
        let empty = Thread { started_by: Some(SendId::new().unwrap()), ..Thread::new(ThreadId(1), "test", "/srv/p") };
        let elsewhere = Thread { started_by: Some(SendId::new().unwrap()), ..empty.clone() };
        let mut sent_meanwhile = empty.clone();
        sent_meanwhile.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "From elsewhere".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });

        assert!(same(&empty, &sent_meanwhile), "the thread held, sent its first message meanwhile");
        assert!(same(&sent_meanwhile, &empty), "the thread held, as it came back after losing what it held");
        assert!(!same(&empty, &elsewhere), "another state's thread of the same number, as empty");
    }
}
