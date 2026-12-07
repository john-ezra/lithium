//! The streams each machine's current connection carries, by the request that opened each: the one table of them,
//! beside the table of calls. A stream's lines come in order, numbered without a gap, as the link sees to; each is
//! folded as it comes, and its end, or the connection's, takes it from the table.

use super::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use crate::response::Response;
use lithium_protocol::{End, Ended, Replied, RequestId, StreamLine, Streamed, Subscription, request};

/// Folds a line of the stream into the copy, and says what to tell of it under the stream's ticket.
type StreamReader = Box<dyn FnMut(&mut Daemons, Ticket, &StreamLine) -> Read>;

/// What a line of a stream came to.
enum Read {
    Folded(Option<Response>),
    /// Nothing more is read of it: it said its end, or what it said was not of its type.
    Ended(Option<Response>),
}

/// A stream opened, until its end.
pub(super) struct Following {
    /// The number of the last item folded.
    folded: u64,
    /// Whether what it says is told under its ticket, and its ticket among those unanswered if the connection ends
    /// first.
    pub(super) told: bool,
    /// Asked to end, as nothing reads it.
    left: bool,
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
        mut read: impl FnMut(&mut Daemons, Ticket, Streamed<S::Item, S::Outcome>) -> Option<Response> + 'static,
    ) -> Result<Ticket, NotSent> {
        let reader: StreamReader = Box::new(move |daemons, ticket, line| match line.read() {
            Ok(Streamed::Item(item)) => Read::Folded(read(daemons, ticket, Streamed::Item(item))),
            Ok(Streamed::End(end)) => Read::Ended(read(daemons, ticket, Streamed::End(end))),
            Err(failure) => Read::Ended(read(daemons, ticket, Streamed::End(Ended::Failed(failure)))),
        });
        let stream = self.sent(machine, asked.into()).ok_or(NotSent::Down)?;
        self.offers.change(machine, |_| ());
        let following = Following { folded: 0, told: true, left: false, read: reader };
        self.streams.borrow_mut().entry(machine).or_default().insert(stream, following);
        Ok(Ticket::of(machine, stream))
    }

    /// Of the reply to a request that opened a stream, which says only whether it did.
    pub(super) fn stream_replied(&mut self, machine: Machine, replied: Replied) -> Option<Response> {
        let refused = replied.read::<()>().err()?;
        self.streamed(machine, replied.request, &StreamLine::End(End::Failed(refused)))
    }

    /// Folded, and told where the stream is read.
    pub(super) fn streamed(&mut self, machine: Machine, stream: RequestId, line: &StreamLine) -> Option<Response> {
        let mut following = self.streams.get_mut().get_mut(&machine)?.remove(&stream)?;
        if let StreamLine::Item { number, .. } = line {
            debug_assert_eq!(*number, following.folded + 1, "the link let a gap in the stream's numbers through");
            following.folded = *number;
        }
        let told = following.told;
        let response = match (following.read)(self, Ticket::of(machine, stream), line) {
            Read::Folded(response) => {
                self.streams.get_mut().entry(machine).or_default().insert(stream, following);
                response
            }
            Read::Ended(response) => {
                if let StreamLine::Item { .. } = line {
                    let _ = self.send(machine, request::LeaveStream { stream });
                }
                response
            }
        };
        response.filter(|_| told)
    }

    /// Of a stream nothing reads any more, that it ends; until its end comes, what it says is folded and not told.
    /// Whether the ticket was a stream's.
    pub(super) fn leave_stream(&mut self, ticket: Ticket) -> bool {
        let Some(machine) = ticket.link() else { return false };
        let stream = RequestId(ticket.request);
        let Some(following) = self.streams.get_mut().get_mut(&machine).and_then(|streams| streams.get_mut(&stream))
        else {
            return false;
        };
        following.told = false;
        if !std::mem::replace(&mut following.left, true) {
            let _ = self.send(machine, request::LeaveStream { stream });
        }
        true
    }
}
