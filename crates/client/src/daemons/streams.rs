//! The streams each machine's current connection carries, by the request that opened each: the one table of them,
//! beside the table of calls. A stream's lines come in order, none of them lost, as the link sees to; each is folded as
//! it comes, and its end, or the connection's, takes it from the table.

use super::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use crate::response::Response;
use lithium_protocol::{At, End, Ended, Replied, RequestId, Source, StreamLine, Streamed, Subscription, request};
use serde::de::DeserializeOwned;

/// Folds a line of the stream into the copy, and says what to tell of it under the stream's ticket.
pub(super) type StreamReader = Box<dyn FnMut(&mut Daemons, Ticket, &StreamLine) -> Read>;

/// Reads each line as an `I` until the end, an `O`; a line that is neither is read as the stream's failure.
pub(super) fn reader<I: DeserializeOwned, O: DeserializeOwned>(
    mut read: impl FnMut(&mut Daemons, Ticket, Streamed<I, O>) -> Option<Response> + 'static,
) -> StreamReader {
    Box::new(move |daemons, ticket, line| match line.read() {
        Ok(Streamed::Item(item)) => Read::Folded(read(daemons, ticket, Streamed::Item(item))),
        Ok(Streamed::End(end)) => Read::Ended(read(daemons, ticket, Streamed::End(end))),
        Err(failure) => Read::Ended(read(daemons, ticket, Streamed::End(Ended::Failed(failure)))),
    })
}

/// What a line of a stream came to.
pub(super) enum Read {
    Folded(Option<Response>),
    /// Nothing more is read of it: it said its end, or what it said was not of its type.
    Ended(Option<Response>),
}

/// A stream opened, until its end.
pub(super) struct Following {
    /// The number of the last item that came, folded unless the stream was left: of a stream numbered by what it
    /// follows, where the copy stands in it. `None` until the first, as a stream that opens at a count of 0 has folded
    /// nothing before it.
    folded: Option<u64>,
    /// Whether what it says is told under its ticket, and its ticket among those unanswered if the connection ends
    /// first.
    pub(super) told: bool,
    /// Asked to end, as nothing reads it.
    left: bool,
    /// Folds into a copy the library holds, so that it ends only once the library lets the copy go, however its ticket
    /// is read. Its ticket is answered once, as it opens; what it says after is read from the copy.
    held: bool,
    read: StreamReader,
}

impl Daemons {
    /// Of a request that opens a stream, the ticket each thing the stream says is told under, as `read` reads it, once
    /// handed to the link. A refusal to open it is read as its end. If the connection ends first, the ticket is among
    /// those [`super::DroppedConnection`] says go unanswered.
    pub(crate) fn subscribe<S: Subscription + 'static>(
        &self,
        machine: Machine,
        asked: S,
        read: impl FnMut(&mut Daemons, Ticket, Streamed<S::Item, S::Outcome>) -> Option<Response> + 'static,
    ) -> Result<Ticket, NotSent> {
        self.subscribing(machine, asked, Reading { told: true, held: false }, read)
    }

    pub(crate) fn subscribing<S: Subscription + 'static>(
        &self,
        machine: Machine,
        asked: S,
        reading: Reading,
        read: impl FnMut(&mut Daemons, Ticket, Streamed<S::Item, S::Outcome>) -> Option<Response> + 'static,
    ) -> Result<Ticket, NotSent> {
        let stream = self.sent(machine, asked.into()).ok_or(NotSent::Down)?;
        self.offers.know(machine);
        self.read_stream(machine, stream, None, reading, reader(read));
        Ok(Ticket::of(machine, stream))
    }

    /// Of a stream already open, whose items through `folded` were read before it came to the table.
    pub(super) fn read_stream(
        &self,
        machine: Machine,
        stream: RequestId,
        folded: Option<u64>,
        Reading { told, held }: Reading,
        read: StreamReader,
    ) {
        let following = Following { folded, told, left: false, held, read };
        self.streams.borrow_mut().entry(machine).or_default().insert(stream, following);
    }

    /// Of the reply to a request that opened a stream, which says only whether it did.
    pub(super) fn stream_replied(&mut self, machine: Machine, replied: Replied) -> Option<Response> {
        let refused = replied.read::<()>().err()?;
        self.streamed(machine, replied.request, &StreamLine::End(End::Failed(refused)))
    }

    /// Folded, and told where the stream is read.
    pub(super) fn streamed(&mut self, machine: Machine, stream: RequestId, line: &StreamLine) -> Option<Response> {
        let mut following = self.streams.get_mut().get_mut(&machine)?.remove(&stream)?;
        debug_assert!(
            line.follows(following.folded.unwrap_or(0)).is_ok(),
            "the link let a stream that skipped through"
        );
        let item = line.number();
        following.folded = item.or(following.folded);
        // What comes of a stream after it was left is read by nothing: a thread opened again since is on a new stream.
        if following.left {
            if item.is_some() {
                self.streams.get_mut().entry(machine).or_default().insert(stream, following);
            }
            return None;
        }
        let told = following.told;
        let response = match (following.read)(self, Ticket::of(machine, stream), line) {
            Read::Folded(response) => {
                following.told &= !(following.held && response.is_some());
                self.streams.get_mut().entry(machine).or_default().insert(stream, following);
                response
            }
            Read::Ended(response) => {
                if item.is_some() {
                    let _ = self.send(machine, request::LeaveStream { stream });
                }
                response
            }
        };
        response.filter(|_| told)
    }

    /// Of a stream whose ticket nothing reads any more: what it says is no longer told, and it ends unless it feeds a
    /// copy the library holds. Whether the ticket was a stream's.
    pub(super) fn stop_reading_stream(&mut self, ticket: Ticket) -> bool {
        let Some(machine) = ticket.link() else { return false };
        let stream = RequestId(ticket.request);
        let Some(following) = self.streams.get_mut().get_mut(&machine).and_then(|streams| streams.get_mut(&stream))
        else {
            return false;
        };
        following.told = false;
        if !following.held {
            self.leave_stream(machine, stream);
        }
        true
    }

    /// Whether the copy holds every change `at` names: each source's stream, followed or being opened, has folded it
    /// in, or none is.
    pub(super) fn reached(&self, machine: Machine, at: &At) -> bool {
        let (daemon, streams) = (self.each.get(&machine), self.streams.borrow());
        let streams = streams.get(&machine);
        at.points().iter().all(|point| {
            let stream = daemon.and_then(|daemon| match point.source {
                Source::Thread(id) => Some(daemon.threads.get(&id)?.stream?.request),
                Source::Workspace => daemon.workspace.get(),
                Source::Schedules => daemon.schedules,
            });
            let following = stream.and_then(|stream| streams?.get(&stream));
            following.is_none_or(|following| following.folded.is_some_and(|folded| folded >= point.number))
        })
    }

    /// That what the stream says is told under its ticket from here, as it is now asked for.
    pub(super) fn tell_stream(&self, machine: Machine, stream: RequestId) {
        if let Some(following) =
            self.streams.borrow_mut().get_mut(&machine).and_then(|streams| streams.get_mut(&stream))
        {
            following.told = true;
        }
    }

    /// That the stream ends; until its end comes, what it says is read by nothing.
    pub(super) fn leave_stream(&mut self, machine: Machine, stream: RequestId) {
        let Some(following) = self.streams.get_mut().get_mut(&machine).and_then(|streams| streams.get_mut(&stream))
        else {
            return;
        };
        following.told = false;
        if !std::mem::replace(&mut following.left, true) {
            let _ = self.send(machine, request::LeaveStream { stream });
        }
    }
}

/// How what a stream says is read.
#[derive(Clone, Copy)]
pub(crate) struct Reading {
    /// Told under its ticket.
    pub(crate) told: bool,
    /// Into a copy the library holds.
    pub(crate) held: bool,
}
