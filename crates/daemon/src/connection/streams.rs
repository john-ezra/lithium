use super::turns::Lane;
use super::{Connection, Replying};
use crate::adding::Told;
use lithium_protocol::environment::{CheckoutAdded, CheckoutStep};
use lithium_protocol::{DaemonLine, Ended, Failure, Replier, Replies, RequestId, Sourced, Streamed, Streamer};
use serde::Serialize;
use std::convert::Infallible;
use tokio::sync::{mpsc, oneshot, watch};

/// What a stream's items come from, until it says how the stream ends. A stream numbered by what it follows has each
/// item said with its number, as `(number, item)`.
pub(crate) trait Source<I, O>: Send + 'static {
    fn next(&mut self) -> impl Future<Output = Streamed<I, O>> + Send;
}

/// Of work carried out on its own, which says each item and then the end.
impl<I: Send + 'static, O: Send + 'static> Source<I, O> for mpsc::UnboundedReceiver<Streamed<I, O>> {
    async fn next(&mut self) -> Streamed<I, O> {
        let cut_short = || Streamed::End(Ended::Failed(Failure::failed("the daemon failed part way through")));
        self.recv().await.unwrap_or_else(cut_short)
    }
}

/// Only how it stands: a step its follower was too slow to be told of goes unsaid.
impl Source<CheckoutStep, CheckoutAdded> for watch::Receiver<Told> {
    async fn next(&mut self) -> Told {
        if self.changed().await.is_err() {
            return Streamed::End(Ended::Failed(Failure::failed("the daemon failed part way through")));
        }
        self.borrow_and_update().clone()
    }
}

impl<W> Connection<'_, W> {
    /// The reply, and on success the stream that `source` feeds after it, which ends as it says or as the client leaves
    /// it.
    pub(super) fn open_stream<I: Serialize + Send + 'static, O: Serialize + Send + 'static>(
        &mut self,
        reply: Replier<()>,
        streamer: Streamer<I, O>,
        source: Result<impl Source<I, O>, Failure>,
    ) -> Replying {
        self.open(reply, streamer, source, Streamer::item)
    }

    /// As [`Self::open_stream`], of a stream numbered by what it follows, its wholes compressed where the client takes
    /// them so.
    pub(super) fn open_numbered<I: Serialize + Sourced + Send + 'static, O: Serialize + Send + 'static>(
        &mut self,
        reply: Replier<()>,
        streamer: Streamer<I, O>,
        source: Result<impl Source<(u64, I), O>, Failure>,
    ) -> Replying {
        self.open(reply, streamer.packing_for(&self.hello), source, |streamer, (number, item)| {
            streamer.at(*number, item)
        })
    }

    fn open<S: Send + 'static, I: Serialize + Send + 'static, O: Serialize + Send + 'static>(
        &mut self,
        reply: Replier<()>,
        streamer: Streamer<I, O>,
        source: Result<impl Source<S, O>, Failure>,
        line: fn(&mut Streamer<I, O>, &S) -> DaemonLine,
    ) -> Replying {
        let source = match source {
            Ok(source) => source,
            Err(failure) => return Replying::Now(reply.reply(Err(failure))),
        };
        let (leaving, left) = oneshot::channel();
        self.streams.insert(streamer.stream(), leaving);
        let telling = move |lane| Box::pin(forward(streamer, source, line, left, lane)) as _;
        Replying::Stream(reply.reply(Ok(())), Box::new(telling))
    }

    /// The stream ends as left, after what it has already handed on.
    pub(super) fn leave_stream(&mut self, stream: RequestId) {
        self.streams.remove(&stream);
        self.terminals.retain(|_, (_, following)| *following != stream);
        self.browsers.retain(|_, (_, following)| *following != stream);
        self.logins.retain(|_, (_, opening)| *opening != stream);
    }
}

/// Hands on each item `source` says, as `line` numbers it, then its end. Dropping the sender of `left` ends it as left.
async fn forward<S, I: Serialize, O: Serialize>(
    mut streamer: Streamer<I, O>,
    mut source: impl Source<S, O>,
    line: fn(&mut Streamer<I, O>, &S) -> DaemonLine,
    mut left: oneshot::Receiver<Infallible>,
    lane: Lane,
) -> RequestId {
    let stream = streamer.stream();
    let end = loop {
        let said = tokio::select! {
            biased;
            _ = &mut left => break Ended::Left,
            said = source.next() => said,
        };
        match said {
            Streamed::Item(item) => {
                if lane.say(stream, &line(&mut streamer, &item)).await.is_err() {
                    return stream;
                }
            }
            Streamed::End(end) => break end,
        }
    };
    let _ = lane.say(stream, &streamer.end(end)).await;
    stream
}
