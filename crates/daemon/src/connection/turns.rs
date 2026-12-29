//! What a connection says, in turns. Each stream takes its own, and all the replies share one, so that nothing large
//! holds up the rest by more than its turn. A turn is [`PART`] bytes: the short lines that fit in it, or a part of a
//! long one.

use lithium_protocol::{DaemonLine, Hello, Outgoing, PART, PARTS, Replied, RequestId, encode};
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

/// Where lines wait for their turn: a stream's own, or the replies'.
#[derive(Clone)]
pub(super) struct Lane {
    lines: mpsc::UnboundedSender<Waiting>,
    room: Arc<Semaphore>,
}

struct Waiting {
    line: Outgoing,
    /// What it takes of its lane until it is under way.
    room: Option<OwnedSemaphorePermit>,
}

/// The connection has ended, so no one waits for what was to be said.
pub(super) struct Gone;

impl Lane {
    /// At once, as each request has one reply and no more.
    pub(super) fn reply(&self, replied: Replied) {
        let request = replied.request;
        let line = Outgoing::new(request, encode(&DaemonLine::Reply(replied)));
        // Fails only once the connection has ended, when no one waits for the reply.
        let _ = self.lines.send(Waiting { line, room: None });
    }

    /// A stream's next line, once no more than a turn of its lines waits here. A slow client so leaves the rest in what
    /// the stream follows, which sends it whole once it holds no more.
    pub(super) async fn say(&self, stream: RequestId, line: &DaemonLine) -> Result<(), Gone> {
        let line = encode(line);
        let taken = u32::try_from(line.len().min(PART)).expect("a part is small");
        let room = self.room.clone().acquire_many_owned(taken).await.map_err(|_| Gone)?;
        self.lines.send(Waiting { line: Outgoing::new(stream, line), room: Some(room) }).map_err(|_| Gone)
    }
}

pub(super) struct Turns<W> {
    half: W,
    replies: Lane,
    /// The one whose turn it is first. The replies' never goes.
    speakers: VecDeque<Speaker>,
    /// In this turn.
    said: usize,
    /// The longest piece of a line that goes at once.
    most: usize,
    writing: Vec<u8>,
    written: usize,
}

struct Speaker {
    lines: mpsc::UnboundedReceiver<Waiting>,
    /// In the order they came.
    waiting: VecDeque<Waiting>,
    goes_next: fn(&VecDeque<Waiting>) -> Option<usize>,
}

/// As a stream's lines go.
fn first(waiting: &VecDeque<Waiting>) -> Option<usize> {
    (!waiting.is_empty()).then_some(0)
}

/// As replies go, so that a short one waits for no long one, and several long ones come one by one rather than all at
/// the end.
fn soonest_done(waiting: &VecDeque<Waiting>) -> Option<usize> {
    let turns_left = |(_, waiting): &(usize, &Waiting)| waiting.line.left().div_ceil(PART);
    waiting.iter().enumerate().min_by_key(turns_left).map(|(at, _)| at)
}

impl Speaker {
    fn new(goes_next: fn(&VecDeque<Waiting>) -> Option<usize>) -> (Lane, Self) {
        let (said, lines) = mpsc::unbounded_channel();
        let lane = Lane { lines: said, room: Arc::new(Semaphore::new(PART)) };
        (lane, Self { lines, waiting: VecDeque::new(), goes_next })
    }

    /// Which of the lines waiting goes next, or none once there will be no more.
    fn poll_next(&mut self, context: &mut Context) -> Poll<Option<usize>> {
        let ended = loop {
            match self.lines.poll_recv(context) {
                Poll::Ready(Some(line)) => self.waiting.push_back(line),
                Poll::Ready(None) => break true,
                Poll::Pending => break false,
            }
        };
        match (self.goes_next)(&self.waiting) {
            None if !ended => Poll::Pending,
            next => Poll::Ready(next),
        }
    }
}

impl<W> Turns<W> {
    pub(super) fn new(half: W, client: &Hello) -> Self {
        let in_parts = client.capabilities.iter().any(|name| name == PARTS);
        let (replies, speaker) = Speaker::new(soonest_done);
        Self {
            half,
            replies,
            speakers: VecDeque::from([speaker]),
            said: 0,
            most: if in_parts { PART } else { usize::MAX },
            writing: Vec::new(),
            written: 0,
        }
    }

    /// For any reply that no stream follows.
    pub(super) fn replies(&self) -> &Lane {
        &self.replies
    }

    /// For a stream's reply and then its lines, until the lane is dropped.
    pub(super) fn stream(&mut self) -> Lane {
        let (lane, speaker) = Speaker::new(first);
        self.speakers.push_back(speaker);
        lane
    }

    fn poll_next(&mut self, context: &mut Context) -> Poll<Vec<u8>> {
        // One more than the speakers, as the one whose turn ends here may be the only one with more to say.
        for _ in 0..=self.speakers.len() {
            let speaker = &mut self.speakers[0];
            match speaker.poll_next(context) {
                Poll::Ready(Some(at)) => {
                    let next = &mut speaker.waiting[at];
                    if self.said == 0 || self.said + next.line.left() <= PART {
                        next.room = None;
                        let (piece, last) = next.line.next(self.most);
                        if last {
                            speaker.waiting.remove(at);
                        }
                        self.said += piece.len();
                        return Poll::Ready(piece);
                    }
                    self.speakers.rotate_left(1);
                }
                Poll::Ready(None) => _ = self.speakers.pop_front(),
                Poll::Pending => self.speakers.rotate_left(1),
            }
            self.said = 0;
        }
        Poll::Pending
    }
}

impl<W: AsyncWrite + Unpin> Turns<W> {
    /// Writes some of what there is to say, once there is any. Dropped before it returns, it loses nothing.
    pub(super) async fn go_on(&mut self) -> io::Result<()> {
        if self.written == self.writing.len() {
            self.writing = std::future::poll_fn(|context| self.poll_next(context)).await;
            self.written = 0;
        }
        match self.half.write(&self.writing[self.written..]).await? {
            0 => Err(io::ErrorKind::WriteZero.into()),
            written => {
                self.written += written;
                Ok(())
            }
        }
    }
}
