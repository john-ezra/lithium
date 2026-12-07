use super::{Connection, Replying};
use lithium_protocol::{DaemonLine, Ended, Failure, RequestId, Streamed, Streamer, Subscription};
use serde::Serialize;
use std::convert::Infallible;
use tokio::sync::{mpsc, oneshot};

/// What a stream's items come from, until it says how the stream ends.
pub(super) trait Source<I, O>: Send + 'static {
    fn next(&mut self) -> impl Future<Output = Streamed<I, O>> + Send;
}

/// Of work carried out on its own, which says each item and then the end.
impl<I: Send + 'static, O: Send + 'static> Source<I, O> for mpsc::UnboundedReceiver<Streamed<I, O>> {
    async fn next(&mut self) -> Streamed<I, O> {
        let cut_short = || Streamed::End(Ended::Failed(Failure::failed("the daemon failed part way through")));
        self.recv().await.unwrap_or_else(cut_short)
    }
}

impl<W> Connection<'_, W> {
    /// Replied to at once, and on success followed by the stream that `source` feeds, which ends as it says or as the
    /// client leaves it. Its lines go through the outbox, so they come after the reply.
    pub(super) fn open_stream<S: Subscription>(
        &mut self,
        request: RequestId,
        asked: &S,
        source: Result<impl Source<S::Item, S::Outcome>, Failure>,
    ) -> Replying
    where
        S::Item: Send + 'static,
        S::Outcome: Send + 'static,
    {
        let reply = asked.replier(request);
        let source = match source {
            Ok(source) => source,
            Err(failure) => return Replying::Now(reply.reply(Err(failure))),
        };
        let (leaving, left) = oneshot::channel();
        self.streams.insert(request, leaving);
        self.streaming.spawn(forward(asked.streamer(request), source, left, self.outbox.clone()));
        Replying::Now(reply.reply(Ok(())))
    }

    /// The stream ends as left, after what it has already handed on.
    pub(super) fn leave_stream(&mut self, stream: RequestId) {
        self.streams.remove(&stream);
        self.terminals.retain(|_, (_, following)| *following != stream);
    }
}

/// Hands on each item `source` says, numbered, then its end. Dropping the sender of `left` ends it as left.
async fn forward<I: Serialize, O: Serialize>(
    mut streamer: Streamer<I, O>,
    mut source: impl Source<I, O>,
    mut left: oneshot::Receiver<Infallible>,
    outbox: mpsc::Sender<DaemonLine>,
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
                if outbox.send(streamer.item(&item)).await.is_err() {
                    return stream;
                }
            }
            Streamed::End(end) => break end,
        }
    };
    let _ = outbox.send(streamer.end(end)).await;
    stream
}
