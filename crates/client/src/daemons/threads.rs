//! The threads each machine's current connection follows, each on a stream that opens with the thread as it stands
//! and goes on with its events. A thread's copy folds in only what the stream it was last opened on says, as an
//! earlier one is left once a later one opens.

use super::streams::{Reading, reader};
use super::{
    Daemons, Followed, NotReopened, NotSent, Notice, SideChat, SubmittedMessage, ThreadCopy, ThreadStream, Ticket,
};
use crate::catch_up::same;
use crate::link::Opened;
use crate::machine::{Machine, ThreadAt};
use crate::response::{self, Response};
use lithium_protocol::{
    Ended, Failure, RequestId, SendId, Streamed, Subscription, Thread, ThreadEvent, ThreadId, ThreadUpdate, request,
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
    pub(super) fn ask_starting(
        &mut self,
        machine: Machine,
        asked: impl Subscription<Item = ThreadUpdate, Outcome = ()> + 'static,
    ) {
        self.daemon(machine);
        let _ = self.follow_thread(machine, asked, Opening::Start, false);
    }

    /// Of a side chat beside `parent`, `first` its first message, which goes back to the parent's box if it is not
    /// made. `None` where the daemon could not be asked.
    pub(super) fn ask_side_chat(
        &mut self,
        parent: ThreadAt,
        send_id: SendId,
        first: Option<SubmittedMessage>,
        resuming: bool,
    ) -> Option<Ticket> {
        self.daemon(parent.machine);
        let agent = first.as_ref().and_then(|first| first.agent.clone());
        let selection = first.as_ref().and_then(|first| first.selection.clone());
        let asked = request::SideChat { thread: parent.id, send_id, agent, selection };
        let ticket = self.follow_thread(parent.machine, asked, Opening::SideChat, !resuming).ok();
        if let Some(first) = first {
            let chat = SideChat { parent: parent.id, send_id, first, resuming };
            if let Some(ticket) = ticket {
                self.daemon(parent.machine).side_chats.insert(RequestId(ticket.request), chat);
                self.drafts_revision.bump();
            } else if resuming {
                self.give_side_chat_back(parent.machine, chat, &NotSent::Down.to_string());
            }
        }
        ticket
    }

    /// Asks the new connection for each thread followed, `first` before the rest, and for each something sent holds
    /// open.
    pub(super) fn follow_again(&mut self, machine: Machine, first: Option<ThreadId>) {
        let others = self.held_on(machine).into_iter().filter(|id| Some(*id) != first);
        self.daemon(machine);
        for id in first.into_iter().chain(others.collect::<Vec<_>>()) {
            self.reopen(ThreadAt::new(machine, id));
        }
        for id in self.daemon(machine).submitted.keys().copied().collect::<Vec<_>>() {
            self.follow_sent(ThreadAt::new(machine, id));
        }
    }

    /// Of a thread something was sent to: what its daemon has yet to take is sent again as soon as the thread shows so,
    /// and the thread is followed until it does.
    pub(super) fn follow_sent(&mut self, id: ThreadAt) {
        match self.follows(id) {
            true => self.settle_sent(id),
            false if self.asked_for(id) => {}
            false => self.reopen(id),
        }
    }

    /// By the thread's copy, as its daemon has just sent it.
    fn settle_sent(&mut self, id: ThreadAt) {
        let Some(thread) = self.thread(id) else { return };
        if self.daemon(id.machine).settle(id.id, |send_id| thread.holds(send_id)) {
            self.drafts_revision.bump();
            self.bump_standing();
        }
        self.resend(id);
    }

    /// Asked of the daemon again, as no copy held of it is followed.
    fn reopen(&mut self, id: ThreadAt) {
        let asked = request::Open { thread: id.id };
        if let Ok(ticket) = self.follow_thread(id.machine, asked, Opening::Again(id.id), false) {
            let stream = ThreadStream { request: RequestId(ticket.request), opened: false };
            self.daemon(id.machine).threads.entry(id.id).or_default().stream = Some(stream);
            self.bump_standing();
        }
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
        if !self.up(id.machine) {
            return None;
        }
        self.daemon(id.machine);
        let ticket = self.follow_thread(id.machine, request::Open { thread: id.id }, Opening::Open, told).ok()?;
        let stream = ThreadStream { request: RequestId(ticket.request), opened: false };
        let replaced = self.daemon(id.machine).threads.entry(id.id).or_default().stream.replace(stream);
        self.bump_standing();
        if let Some(replaced) = replaced {
            self.leave_stream(id.machine, replaced.request);
        }
        Some(ticket)
    }

    /// Of a thread the link opened before the app began, whose stream the app reads from here on.
    pub fn follow(&mut self, id: ThreadAt, Opened { thread, stream, number }: Opened) -> ThreadCopy {
        let copy = ThreadCopy::new(thread);
        let followed =
            Followed { copy: Some(copy.clone()), stream: Some(ThreadStream { request: stream, opened: true }) };
        self.daemon(id.machine).threads.insert(id.id, followed);
        self.bump_standing();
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
        let removed = daemon.threads.remove(&id.id);
        if removed.is_some() {
            self.bump_standing();
        }
        let stream = removed.and_then(|followed| followed.stream);
        if let Some(stream) = stream {
            self.leave_stream(id.machine, stream.request);
        }
    }

    /// Of a stream that has yet to send its thread, what was held for it until then: a side chat's parent and first
    /// message.
    fn unopened(&mut self, machine: Machine, stream: RequestId) -> Option<SideChat> {
        let daemon = self.daemon(machine);
        let mut changed = false;
        daemon.threads.retain(|_, followed| {
            let had = followed.stream.is_some();
            followed.stream = followed.stream.filter(|asked| asked.request != stream);
            changed |= had != followed.stream.is_some();
            followed.copy.is_some() || followed.stream.is_some()
        });
        let chat = daemon.side_chats.remove(&stream);
        if changed {
            self.bump_standing();
        }
        if chat.is_some() {
            self.drafts_revision.bump();
        }
        chat
    }

    /// Held and followed, as the stream's first snapshot shows it. A stream it was opened on before is left.
    fn opened(&mut self, machine: Machine, stream: RequestId, opening: Opening, thread: Thread) -> Option<Response> {
        let side_chat = self.unopened(machine, stream);
        let id = ThreadAt::new(machine, thread.id);
        let followed = self.daemon(machine).threads.entry(thread.id).or_default();
        if let Some(earlier) = followed.stream.replace(ThreadStream { request: stream, opened: true }) {
            self.leave_stream(machine, earlier.request);
        }
        self.bump_standing();
        let daemon = self.daemon(machine);
        if let Opening::Again(_) = opening
            && let Some(held) = daemon.copy(thread.id)
        {
            if !same(&held.read(), &thread) {
                daemon.not_reopened.insert(thread.id, NotReopened::Another(Box::new(thread)));
                self.told.push_back(Notice::NotReopened(id));
                return None;
            }
            held.replace_owned(thread);
            self.settle_sent(id);
            self.drafts_take(id);
            self.told.push_back(Notice::Reopened(id));
            return None;
        }
        let thread_id = thread.id;
        match daemon.copy(thread_id) {
            Some(held) => held.replace_owned(thread),
            None => self.hold(id, thread),
        }
        if let Some(chat) = side_chat {
            self.daemon(machine).submitted.entry(thread_id).or_default().push(chat.first);
            self.drafts_revision.bump();
            self.bump_standing();
        }
        self.settle_sent(id);
        if let Opening::Start = opening {
            self.unsent.carry_new(id);
            self.started(id);
            self.told.push_back(Notice::Started(id));
            return None;
        }
        Some(Response::Thread(response::thread::ThreadResponse::Opened(thread_id)))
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
                if let Some(chat) = side_chat {
                    self.give_side_chat_back(machine, chat, &refused.message);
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
        let settled = daemon.settle(thread.id, |send_id| thread.holds(send_id));
        if settled {
            self.drafts_revision.bump();
            self.bump_standing();
        }
        let at = ThreadAt::new(machine, thread.id);
        self.drafts_take(at);
    }

    fn thread_event(&mut self, machine: Machine, stream: RequestId, thread: ThreadId, event: &ThreadEvent) {
        let Some(daemon) = self.each.get_mut(&machine) else { return };
        // Besides the daemon's whole copy, only a waiting message settles what was handed to the daemon, whichever of
        // the thread's streams says so.
        let settled = match event {
            ThreadEvent::MessageWaiting { send_id: Some(taken), .. } => {
                daemon.settle(thread, |send_id| send_id == *taken)
            }
            _ => false,
        };
        let followed = daemon.following(thread) == Some(stream);
        let held = followed.then(|| daemon.copy(thread).cloned()).flatten();
        if settled {
            self.drafts_revision.bump();
            self.bump_standing();
        }
        if let Some(held) = held {
            held.apply(event);
            self.drafts_take(ThreadAt::new(machine, thread));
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
        let has_copy = followed.copy.is_some();
        self.bump_standing();
        if let Ended::Deleted = end {
            self.told.push_back(Notice::Gone(ThreadAt::new(machine, thread)));
        } else if has_copy {
            self.reopen(ThreadAt::new(machine, thread));
        }
    }
}
