//! A client's connection to the daemon. Each request a threads client sends carries an id that its reply carries back,
//! so replies come as each is ready; `dispatch` says, for each kind of request, how it is carried out and replied to.
//! A request that opens a stream is replied to like any other, and its stream's lines follow under the same id.

mod dispatch;
mod follows;
mod streams;
mod threads;

use crate::daemon::Daemon;
use crate::delegation::remote;
use crate::machines::{MachinesReply, carry};
use crate::terminal::TerminalFollower;
use crate::thread::Thread;
use lithium_protocol::machines::{ConnectionHello, MachinesAnswer, MachinesHello};
use lithium_protocol::{
    ClientLine, ClientMessage, DaemonLine, DaemonMessage, DecodeError, Failure, Hello, Replied, Replier, RequestId,
    TerminalNumber, ThreadId, decode, encode,
};
use serde::Serialize;
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use threads::{Answer, Follower, Start, ThreadRequest};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{self, AbortHandle, JoinError, JoinSet};

/// Beyond this a slow client falls behind in the thread's or the list's own feed, and is later sent a fresh snapshot or
/// the whole list.
const MESSAGES_IN_FLIGHT: usize = 16;

pub async fn serve(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    served(stream, daemon, false).await
}

pub async fn serve_linked(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    served(stream, daemon, true).await
}

async fn served(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>, linked: bool) -> io::Result<()> {
    match exchange(stream, daemon, linked).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => Ok(()),
        result => result,
    }
}

async fn exchange(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>, linked: bool) -> io::Result<()> {
    let (reader, writer) = tokio::io::split(stream);
    let mut lines = Lines::new(reader);
    let mut writer = Writer { half: writer };

    writer.send(&Hello::current()).await?;
    let Some(line) = lines.next_line().await? else {
        return Ok(());
    };
    match decode::<ConnectionHello>(&line).map_err(|error| unreadable(1, error))? {
        ConnectionHello::Threads(hello) if hello.is_compatible() => {}
        ConnectionHello::Threads(_) => return Ok(()),
        // A link is made only for a client of this machine's own.
        ConnectionHello::Machines(_) if linked => return Ok(()),
        ConnectionHello::Machines(hello) => return machines(lines, writer, hello, daemon).await,
        ConnectionHello::Tools(hello) => return crate::tools::serve(hello, lines, writer, daemon).await,
    }

    let mut connection = Connection::new(daemon, linked, writer);
    loop {
        tokio::select! {
            line = lines.next_line(), if connection.leaving.is_none() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                let ClientLine { id, message } = decode(&line).map_err(|error| unreadable(lines.number, error))?;
                connection.take(id, message).await?;
            }
            Some((reply, start, opened)) = connection.started.recv() => connection.opened(reply, start, opened).await?,
            Some((reply, start)) = connection.returned.recv() => connection.start(reply, start),
            Some(message) = connection.queue.recv() => connection.pass_on(message).await?,
            Some(ended) = connection.followed.join_next_with_id(), if !connection.followed.is_empty() => {
                connection.stopped_following(ended).await?;
            }
            Some(_) = connection.reading.join_next(), if !connection.reading.is_empty() => {}
            Some(ended) = connection.streaming.join_next(), if !connection.streaming.is_empty() => {
                if let Ok(stream) = ended {
                    connection.leave_stream(stream);
                }
            }
        }
    }
}

/// A threads client's connection: what it follows, what it asked that is still under way, and what holds its next
/// lines. Dropped with the client, it stops following and stops reading, and cuts short nothing that runs on its own.
struct Connection<'d, W> {
    daemon: &'d Arc<Daemon>,
    linked: bool,
    writer: Writer<W>,
    /// What the connection's tasks have to write, in the order they have it.
    outbox: mpsc::Sender<DaemonLine>,
    queue: mpsc::Receiver<DaemonLine>,
    /// The follower of a thread the client left, until it has ended and what it had sent is written, so that none of it
    /// comes after the answer to opening the thread again, since a thread's events name no request. Meanwhile the
    /// client's next lines wait.
    leaving: Option<task::Id>,
    /// Each start carried out on its own comes back to be answered here, where the threads followed are.
    starts: mpsc::UnboundedSender<Started>,
    started: mpsc::UnboundedReceiver<Started>,
    /// Brings back each start that went unanswered because its thread was gone.
    back: mpsc::UnboundedSender<(Replier<lithium_protocol::Thread>, Start)>,
    returned: mpsc::UnboundedReceiver<(Replier<lithium_protocol::Thread>, Start)>,
    followed: JoinSet<Option<ThreadId>>,
    following: HashMap<ThreadId, Follower>,
    /// Of each stream open, by the request that opened it: dropping it ends the stream as left.
    streams: HashMap<RequestId, oneshot::Sender<std::convert::Infallible>>,
    /// Each returns the stream it carried once that has ended.
    streaming: JoinSet<RequestId>,
    /// Each terminal followed, by the stream that follows it.
    terminals: HashMap<(ThreadId, TerminalNumber), (TerminalFollower, RequestId)>,
    listing: bool,
    scheduling: bool,
    /// Dropping one ends every `git` still reading for it.
    reading: JoinSet<()>,
    /// Held by the diff last asked for; the next one asked drops it, which replies to the earlier as overtaken.
    diffing: Option<oneshot::Sender<std::convert::Infallible>>,
}

/// A start carried out on its own: its reply, what was asked, and the thread made or why not.
type Started = (Replier<lithium_protocol::Thread>, Start, Result<Arc<Thread>, Failure>);

/// A reply still to come.
type Coming = Pin<Box<dyn Future<Output = Replied> + Send>>;

/// How a request is replied to. Each holds the request's one reply, or what makes it, so that a request cannot go
/// unanswered.
enum Replying {
    /// Before the next line is read.
    Now(Replied),
    /// Once read, unless the connection ends first.
    Read(Coming),
    /// Once done, whether or not the client stays, since one cut off part way would leave things as no one asked.
    Run(Coming),
    /// Carried out on its own, and replied to by the thread's follower or once it comes back.
    Start(Replier<lithium_protocol::Thread>, Start),
    /// The one request answered as it goes, which answers itself.
    Answering,
}

impl Replying {
    fn read<T: Serialize + 'static>(
        reply: Replier<T>,
        reading: impl Future<Output = Result<T, Failure>> + Send + 'static,
    ) -> Self
    where
        Replier<T>: Send,
    {
        Self::Read(Box::pin(async move { reply.reply(reading.await) }))
    }

    fn run<T: Serialize + 'static>(
        reply: Replier<T>,
        running: impl Future<Output = Result<T, Failure>> + Send + 'static,
    ) -> Self
    where
        Replier<T>: Send,
    {
        Self::Run(Box::pin(async move { reply.reply(running.await) }))
    }
}

impl<'d, W> Connection<'d, W> {
    fn new(daemon: &'d Arc<Daemon>, linked: bool, writer: Writer<W>) -> Self {
        let (outbox, queue) = mpsc::channel(MESSAGES_IN_FLIGHT);
        let (starts, started) = mpsc::unbounded_channel();
        let (back, returned) = mpsc::unbounded_channel();
        Self {
            daemon,
            linked,
            writer,
            outbox,
            queue,
            leaving: None,
            starts,
            started,
            back,
            returned,
            followed: JoinSet::new(),
            following: HashMap::new(),
            streams: HashMap::new(),
            streaming: JoinSet::new(),
            terminals: HashMap::new(),
            listing: false,
            scheduling: false,
            reading: JoinSet::new(),
            diffing: None,
        }
    }

    /// A start or a fork, carried out on its own whether or not the client stays, as an action is, and answered once
    /// it comes back.
    fn start(&mut self, reply: Replier<lithium_protocol::Thread>, start: Start) {
        let (daemon, starts) = (self.daemon.clone(), self.starts.clone());
        tokio::spawn(async move {
            let carried = tokio::spawn(start.clone().carried_out(daemon)).await;
            let failed = |_| Err(Failure::failed("the daemon failed in starting the thread"));
            let opened = carried.unwrap_or_else(failed);
            // Fails only once the connection has ended, when no one waits for the reply.
            let _ = starts.send((reply, start, opened));
        });
    }

    /// Followed until the connection drops. A thread's follower returns the thread once it is deleted.
    fn follow(&mut self, following: impl Future<Output = Option<ThreadId>> + Send + 'static) -> AbortHandle {
        self.followed.spawn(following)
    }
}

impl<W: AsyncWrite + Unpin> Connection<'_, W> {
    /// The one place a request's reply is sent from, or handed to what sends it once it is ready.
    async fn take(&mut self, request: RequestId, message: ClientMessage) -> io::Result<()> {
        match self.dispatch(request, message).await? {
            Replying::Now(replied) => self.writer.send(&DaemonLine::Reply(replied)).await?,
            Replying::Read(reading) => {
                let outbox = self.outbox.clone();
                self.reading.spawn(async move {
                    let _ = outbox.send(DaemonLine::Reply(reading.await)).await;
                });
            }
            Replying::Run(running) => {
                let outbox = self.outbox.clone();
                tokio::spawn(async move {
                    let _ = outbox.send(DaemonLine::Reply(running.await)).await;
                });
            }
            Replying::Start(reply, start) => self.start(reply, start),
            Replying::Answering => {}
        }
        Ok(())
    }

    /// One of the answers to the request answered as it goes.
    async fn answer(&mut self, id: RequestId, answer: DaemonMessage) -> io::Result<()> {
        self.writer.send(&DaemonLine::answer(id, answer)).await
    }

    async fn opened(
        &mut self,
        reply: Replier<lithium_protocol::Thread>,
        start: Start,
        opened: Result<Arc<Thread>, Failure>,
    ) -> io::Result<()> {
        match self.opened_answer(reply, ThreadRequest::Start(start), opened) {
            Answer::Now(replied) => self.writer.send(&DaemonLine::Reply(replied)).await,
            Answer::Handed => Ok(()),
        }
    }

    async fn pass_on(&mut self, line: DaemonLine) -> io::Result<()> {
        self.writer.send(&line).await
    }

    async fn stopped_following(&mut self, done: Result<(task::Id, Option<ThreadId>), JoinError>) -> io::Result<()> {
        let (ended, gone) = match done {
            Ok((ended, gone)) => (ended, gone),
            Err(stopped) => (stopped.id(), None),
        };
        if let Some(gone) = gone {
            self.following.remove(&gone);
        }
        if self.leaving == Some(ended) {
            self.leaving = None;
            while let Ok(line) = self.queue.try_recv() {
                self.writer.send(&line).await?;
            }
        }
        Ok(())
    }
}

pub(crate) struct Writer<W> {
    half: W,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    pub(crate) fn new(half: W) -> Self {
        Self { half }
    }

    pub(crate) async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        self.half.write_all(&encode(message)).await
    }
}

async fn machines(
    mut lines: Lines<impl AsyncRead + Unpin>,
    mut writer: Writer<impl AsyncWrite + Unpin>,
    hello: MachinesHello,
    daemon: &Daemon,
) -> io::Result<()> {
    writer.send(&MachinesHello::current()).await?;
    if !hello.is_compatible() {
        return Ok(());
    }
    while let Some(line) = lines.next_line().await? {
        let request = decode(&line).map_err(|error| unreadable(lines.number, error))?;
        let telling = async |machine: &str| remote::tell_to_stop(daemon, machine).await;
        match daemon.machines.answer(request, telling).await {
            MachinesReply::Said(answer) => writer.send(&answer).await?,
            MachinesReply::Linked(channel) => {
                writer.send(&MachinesAnswer::Done).await?;
                return carry(channel, lines.reader, writer.half).await;
            }
        }
    }
    Ok(())
}

/// Each line is a request only once its newline has come.
pub(crate) struct Lines<R> {
    reader: BufReader<R>,
    partial: Vec<u8>,
    /// Counting the client's hello as the first.
    number: u64,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self { reader: BufReader::new(reader), partial: Vec::new(), number: 0 }
    }

    /// A line the input ends part way through is never read, so a client knows a line it did not write whole asked
    /// nothing. Dropped before it returns, it loses nothing.
    pub(crate) async fn next_line(&mut self) -> io::Result<Option<String>> {
        self.reader.read_until(b'\n', &mut self.partial).await?;
        if self.partial.last() != Some(&b'\n') {
            if self.partial.is_empty() {
                return Ok(None);
            }
            let cut = format!("the client went away part way through its line {}", self.number + 1);
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, cut));
        }
        self.number += 1;
        let mut line = std::mem::take(&mut self.partial);
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let unreadable =
            || io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {} is not UTF-8", self.number));
        String::from_utf8(line).map(Some).map_err(|_| unreadable())
    }
}

/// Says where and how, never what the line held, since it goes to the daemon's log.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {number} is {error}"))
}

#[cfg(test)]
mod tests {
    use super::threads::{StartKind, UnansweredStart, follow};
    use super::*;
    use crate::agent::tests::{TestThread, started};
    use crate::agents::Agents;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::test_agent::TestAgent;
    use lithium_protocol::{Call, SendId, request};
    use std::time::Duration;

    #[tokio::test(flavor = "current_thread")]
    async fn a_start_sent_again_that_the_follower_ends_without_reading_is_answered() {
        let TestThread { _directory, store, thread, .. } = started(Box::new(TestAgent::default()));
        let thread = Arc::new(thread);
        let (_, events) = thread.subscribe().unwrap();
        thread.delete(store).await.unwrap();
        // Full, so that the follower holds the thread's end until the test takes what is ahead of it.
        let (outbox, mut queue) = mpsc::channel(1);
        outbox.send(DaemonLine::told(DaemonMessage::Unlisted { thread: thread.id() })).await.unwrap();
        let (again, asked_again) = mpsc::unbounded_channel();
        let (back, mut returned) = mpsc::unbounded_channel();
        let following = tokio::spawn(follow(thread.clone(), events, asked_again, outbox));
        // The follower takes the thread's end, the one thing ready, and waits for room to hand it on.
        tokio::task::yield_now().await;
        let send_id = SendId::new().unwrap();
        let making = StartKind::Thread { agent: None, folder: "/".to_owned(), worktree: None, first: None };
        let start = Start { send_id, making };
        let reply = request::Open { thread: thread.id() }.replier(RequestId(1));
        again.send(UnansweredStart { start: Some((reply, start)), back }).unwrap();
        queue.recv().await.unwrap();
        following.await.unwrap();
        let mut handed = Vec::new();
        while let Ok(line) = queue.try_recv() {
            handed.push(line);
        }

        assert_eq!(handed, [DaemonLine::told(DaemonMessage::Gone { thread: thread.id() })]);
        let came_back = returned.try_recv().map(|(reply, start)| (reply.request(), start.send_id));
        assert_eq!(came_back, Ok((RequestId(1), send_id)), "the start sent again was neither answered nor given back");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_start_whose_thread_is_deleted_once_found_is_carried_out_afresh_on_any_connection() {
        for follows in [false, true] {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let git = crate::git::Git::with_settings("/dev/null");
            let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
            let terminals = crate::Terminals::with_shell(["/bin/false"]);
            let daemon = Arc::new(Daemon::open(store.clone(), agents, git, terminals).unwrap());
            let folder = directory.0.to_str().unwrap().to_owned();
            let send_id = SendId::new().unwrap();
            let start = ClientMessage::Start(request::Start {
                agent: None,
                folder: folder.clone(),
                worktree: None,
                first: None,
                send_id,
            });
            let (client, served) = tokio::io::duplex(1 << 20);
            let (reader, mut writer) = tokio::io::split(client);
            let mut lines = BufReader::new(reader).lines();
            // Polled only here, so that nothing of the connection runs but where the test says.
            let mut serving = std::pin::pin!(serve(served, &daemon));
            let line = |id, message| encode(&ClientLine { id: RequestId(id), message });
            writer.write_all(&encode(&Hello::current())).await.unwrap();
            assert!(next(serving.as_mut(), &mut lines).await.is_err(), "the daemon's hello is not a message");
            let found = match follows {
                true => {
                    writer.write_all(&line(1, start.clone())).await.unwrap();
                    let Ok(DaemonLine::Reply(started)) = next(serving.as_mut(), &mut lines).await else {
                        panic!("not started")
                    };
                    started.read::<lithium_protocol::Thread>().expect("not started").id
                }
                // As another client starts it.
                false => daemon.start(send_id, None, &folder, None, None).await.unwrap().id(),
            };

            writer.write_all(&line(2, start)).await.unwrap();
            step(serving.as_mut()).await;
            // The start, carried out on its own, finds the thread.
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
            if follows {
                // The connection hands the start to the thread's follower, which has yet to run.
                step(serving.as_mut()).await;
            }
            delete_now(&daemon, &store, found);
            let (mut answer, mut gone) = (None, false);
            while answer.is_none() || gone != follows {
                match next(serving.as_mut(), &mut lines).await.unwrap() {
                    DaemonLine::Told(DaemonMessage::Gone { thread }) if thread == found => gone = true,
                    DaemonLine::Reply(replied) if replied.request == RequestId(2) => answer = Some(replied),
                    _ => {}
                }
            }

            let fresh = match answer.map(|replied| replied.read::<lithium_protocol::Thread>()) {
                Some(Ok(thread)) => (thread.id != found, thread.started_by == Some(send_id)),
                other => panic!("follows: {follows}: the start was answered with {other:?}"),
            };
            assert_eq!(fresh, (true, true), "follows: {follows}");
        }
    }

    async fn next(
        serving: std::pin::Pin<&mut impl Future<Output = io::Result<()>>>,
        lines: &mut tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>,
    ) -> Result<DaemonLine, DecodeError> {
        tokio::select! {
            _ = serving => panic!("the connection ended"),
            line = tokio::time::timeout(Duration::from_secs(10), lines.next_line()) => {
                decode(&line.expect("the connection answered nothing").unwrap().expect("the connection ended"))
            }
        }
    }

    async fn step(mut future: std::pin::Pin<&mut impl Future>) {
        std::future::poll_fn(|context| {
            let _ = future.as_mut().poll(context);
            std::task::Poll::Ready(())
        })
        .await;
    }

    /// On a runtime of its own, so that nothing on the test's runs meanwhile.
    fn delete_now(daemon: &Daemon, store: &Store, id: ThreadId) {
        let thread = daemon.thread(id).unwrap();
        std::thread::scope(|scope| {
            let deleting = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                runtime.block_on(thread.delete(store.clone()))
            });
            deleting.join().unwrap().unwrap();
        });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_line_the_client_never_ends_is_never_a_request() {
        for ended in [true, false] {
            let directory = TestDirectory::new();
            let git = crate::git::Git::with_settings("/dev/null");
            let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
            let terminals = crate::Terminals::with_shell(["/bin/false"]);
            let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), agents, git, terminals).unwrap());
            let folder = directory.0.to_str().unwrap().to_owned();
            let start = ClientMessage::Start(request::Start {
                agent: None,
                folder,
                worktree: None,
                first: None,
                send_id: SendId::new().unwrap(),
            });
            let mut written =
                [encode(&Hello::current()), encode(&ClientLine { id: RequestId(1), message: start })].concat();
            if !ended {
                assert_eq!(written.pop(), Some(b'\n'));
            }
            let (client, served) = tokio::io::duplex(1 << 16);
            let (reader, mut writer) = tokio::io::split(client);
            let mut lines = BufReader::new(reader).lines();
            let client = async {
                writer.write_all(&written).await.unwrap();
                lines.next_line().await.unwrap().expect("the daemon's hello");
                // A start runs on its own, so the client waits for its answer before it goes.
                let mut answers = 0;
                if ended {
                    lines.next_line().await.unwrap().expect("the start was not answered");
                    answers += 1;
                }
                writer.shutdown().await.unwrap();
                while lines.next_line().await.unwrap().is_some() {
                    answers += 1;
                }
                answers
            };
            let (served, answers) = tokio::join!(serve(served, &daemon), client);

            assert_eq!((daemon.list().0.len(), answers), (usize::from(ended), usize::from(ended)), "ended: {ended}");
            let cut = served.map_err(|error| error.to_string());
            let said = if ended { Ok(()) } else { Err("the client went away part way through its line 2".to_owned()) };
            assert_eq!(cut, said, "the connection ended otherwise");
        }
    }

    #[tokio::test]
    async fn a_client_line_that_cannot_be_read_is_reported_by_where_and_how_never_by_what_it_holds() {
        let directory = TestDirectory::new();
        let git = crate::git::Git::with_settings("/dev/null");
        let terminals = crate::Terminals::with_shell(["/bin/false"]);
        let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), Agents::new(), git, terminals).unwrap());
        let damaged = [
            r#"{"type":"MARKER-7Q"}"#,
            r#"{"type":"send","thread":"MARKER-7Q","text":"x"}"#,
            r#"{"type":"send","thread":1,"text":"MARKER-7Q"#,
        ];
        let mut wrong = Vec::new();
        for line in damaged {
            let (client, served) = tokio::io::duplex(4096);
            let (mut reader, mut writer) = tokio::io::split(client);
            let hello = format!("{}{}\n", String::from_utf8(encode(&Hello::current())).unwrap(), line);
            writer.write_all(hello.as_bytes()).await.unwrap();
            drop(writer);
            let mut discarded = tokio::io::sink();
            let (failed, _) = tokio::join!(serve(served, &daemon), tokio::io::copy(&mut reader, &mut discarded));

            let error = failed.expect_err("the line was taken");

            for logged in [error.to_string(), format!("{error:?}")] {
                if logged.contains("MARKER") || !logged.contains("line 2") {
                    wrong.push(logged);
                }
            }
        }
        assert!(wrong.is_empty(), "these quote the line or do not say where:\n{}", wrong.join("\n"));
    }
}
