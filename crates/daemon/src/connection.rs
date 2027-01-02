//! A client's connection to the daemon. Each request a threads client sends carries an id that its reply carries back,
//! so replies come as each is ready; `dispatch` says, for each kind of request, how it is carried out and replied to.
//! A request that opens a stream is replied to like any other, and its stream's lines follow under the same id. What is
//! being written never holds up what is read, and `turns` says how it is shared among the requests answered.

mod arriving;
mod caller;
mod dispatch;
mod follows;
mod listings;
mod login;
mod streams;
mod threads;
mod turns;

use crate::daemon::Daemon;
use crate::delegation::remote;
use crate::machines::{Channel, Machines, MachinesReply, carry};
use crate::terminal::{PrivateInput, TerminalFollower};
use crate::thread::Thread;
pub use caller::Caller;
pub(crate) use listings::RecentListings;
use lithium_protocol::machines::{ConnectionHello, MachinesAnswer, MachinesHello, PAIRING_WAIT};
use lithium_protocol::{
    ClientLine, ClientMessage, DaemonLine, DecodeError, Failure, Held, Hello, Replied, Replies, RequestId, SendId,
    TerminalNumber, ThreadId, decode, encode,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
pub(crate) use streams::Source;
use threads::{Starting, ThreadFeed};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use turns::{Lane, Turns};

pub async fn serve(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>, caller: Caller) -> io::Result<()> {
    match exchange(stream, daemon, caller).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => Ok(()),
        result => result,
    }
}

async fn exchange(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>, caller: Caller) -> io::Result<()> {
    let (reader, writer) = tokio::io::split(stream);
    let mut lines = Lines::new(reader);
    let mut writer = Writer { half: writer };

    writer.send(&Hello::current()).await?;
    let Some(line) = lines.next_line().await? else {
        return Ok(());
    };
    match decode::<ConnectionHello>(&line).map_err(|error| unreadable(1, error))? {
        ConnectionHello::Threads(hello) if hello.is_compatible() => {
            let turns = Turns::new(writer.half, &hello);
            threads(lines, hello, turns, daemon, caller).await
        }
        ConnectionHello::Threads(_) => Ok(()),
        // A link is made only for a client of this machine's own.
        ConnectionHello::Machines(_) if caller.is_linked() => Ok(()),
        ConnectionHello::Machines(hello) => machines(lines, writer, hello, daemon, caller).await,
        // An agent's own.
        ConnectionHello::Tools(_) if caller == Caller::Phone => Ok(()),
        ConnectionHello::Tools(hello) => crate::tools::serve(hello, lines, writer, daemon).await,
    }
}

async fn threads(
    mut lines: Lines<impl AsyncRead + Unpin>,
    hello: Hello,
    turns: Turns<impl AsyncWrite + Unpin>,
    daemon: &Arc<Daemon>,
    caller: Caller,
) -> io::Result<()> {
    let mut connection = Connection::new(daemon, caller, hello, turns);
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                let ClientLine { id, message } = decode(&line).map_err(|error| unreadable(lines.number, error))?;
                connection.take(id, message).await?;
            }
            Some((starting, opened)) = connection.started.recv() => connection.opened(starting, opened),
            written = connection.turns.go_on() => written?,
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
    caller: Caller,
    /// The client's.
    hello: Hello,
    turns: Turns<W>,
    arriving: arriving::Arriving,
    /// Dropping the link discards an unfinished transfer.
    copying: Arc<crate::copies::Receiving>,
    /// Each start carried out on its own comes back here to open its thread's stream.
    starts: mpsc::UnboundedSender<Started>,
    started: mpsc::UnboundedReceiver<Started>,
    /// Of each stream open, by the request that opened it: dropping it ends the stream as left.
    streams: HashMap<RequestId, oneshot::Sender<std::convert::Infallible>>,
    /// Each returns the stream it carried once that has ended.
    streaming: JoinSet<RequestId>,
    /// Each terminal followed, by the stream that follows it.
    terminals: HashMap<(ThreadId, TerminalNumber), (TerminalFollower, RequestId)>,
    browsers: HashMap<ThreadId, (crate::browser::Viewer, RequestId)>,
    /// A login terminal has only this connection for its lifetime.
    logins: HashMap<SendId, (PrivateInput, RequestId)>,
    /// Dropping one ends every `git` still reading for it.
    reading: JoinSet<()>,
    /// Held by the diff last asked for; the next one asked drops it, which replies to the earlier as overtaken.
    diffing: Option<oneshot::Sender<std::convert::Infallible>>,
    /// Held by the search last asked for; the next one asked drops it, which stops the earlier and replies to it as
    /// overtaken.
    searching: Option<oneshot::Sender<std::convert::Infallible>>,
}

/// A start carried out on its own, and the thread made or why not.
type Started = (Starting, Result<Arc<Thread>, Failure>);

/// A reply still to come.
type Coming = Pin<Box<dyn Future<Output = Replied> + Send>>;

/// Says a stream's lines in its request's lane, until the stream ends.
type Telling = Box<dyn FnOnce(Lane) -> Pin<Box<dyn Future<Output = RequestId> + Send>> + Send>;

/// How a request is replied to. Each holds the request's one reply, or what makes it, so that a request cannot go
/// unanswered.
enum Replying {
    /// At once.
    Now(Replied),
    /// At once, and then with the lines of the stream it opens.
    Stream(Replied, Telling),
    /// Once read, unless the connection ends first.
    Read(Coming),
    /// Once done, whether or not the client stays, since one cut off part way would leave things as no one asked.
    Run(Coming),
    /// Carried out on its own, and replied to once it comes back, when the stream of the thread it made opens.
    Start(Starting),
}

impl Replying {
    fn read<R: Replies + Send + 'static>(reply: R, reading: impl Future<Output = R::Outcome> + Send + 'static) -> Self {
        Self::Read(Box::pin(async move { reply.reply(reading.await) }))
    }

    fn run<R: Replies + Send + 'static>(reply: R, running: impl Future<Output = R::Outcome> + Send + 'static) -> Self {
        Self::Run(Box::pin(async move { reply.reply(running.await) }))
    }
}

impl<'d, W> Connection<'d, W> {
    fn new(daemon: &'d Arc<Daemon>, caller: Caller, hello: Hello, turns: Turns<W>) -> Self {
        let (starts, started) = mpsc::unbounded_channel();
        Self {
            daemon,
            caller,
            hello,
            turns,
            arriving: arriving::Arriving::default(),
            copying: Arc::default(),
            starts,
            started,
            streams: HashMap::new(),
            streaming: JoinSet::new(),
            terminals: HashMap::new(),
            logins: HashMap::new(),
            browsers: HashMap::new(),
            reading: JoinSet::new(),
            diffing: None,
            searching: None,
        }
    }

    /// A start or a fork, carried out on its own whether or not the client stays, as an action is, and replied to once
    /// it comes back.
    fn start(&self, starting: Starting) {
        let (daemon, starts) = (self.daemon.clone(), self.starts.clone());
        tokio::spawn(async move {
            let start = starting.start.clone();
            let carried = tokio::spawn(async move { daemon.start_once(start).await }).await;
            let opened = match carried {
                Ok(outcome) => outcome.map_err(Failure::refused),
                Err(_) => Err(Failure::failed("the daemon failed in starting the thread")),
            };
            // Fails only once the connection has ended, when no one waits for the reply.
            let _ = starts.send((starting, opened));
        });
    }

    async fn take(&mut self, request: RequestId, message: ClientMessage) -> io::Result<()> {
        let replying = match self.caller.may_send(&message) {
            Ok(()) => self.dispatch(request, message).await?,
            Err(refused) => Replying::Now(Replied::refused(request, refused)),
        };
        self.reply(replying);
        Ok(())
    }

    /// The one place a request's reply is said from, or handed to what says it once it is ready.
    fn reply(&mut self, replying: Replying) {
        let replies = self.turns.replies();
        match replying {
            Replying::Now(replied) => replies.reply(replied),
            Replying::Stream(replied, telling) => {
                let lane = self.turns.stream();
                lane.reply(replied);
                self.streaming.spawn(telling(lane));
            }
            Replying::Read(reading) => {
                let replies = replies.clone();
                self.reading.spawn(async move { replies.reply(reading.await) });
            }
            Replying::Run(running) => {
                let replies = replies.clone();
                tokio::spawn(async move { replies.reply(running.await) });
            }
            Replying::Start(starting) => self.start(starting),
        }
    }

    /// What names the machines of a thread's tasks as the group does, for a caller on another machine.
    fn linked(&self) -> Option<Arc<Machines>> {
        self.caller.is_linked().then(|| self.daemon.machines.clone())
    }

    fn thread_feed(&self, thread: Arc<Thread>, held: Option<Held>) -> Result<ThreadFeed, Failure> {
        ThreadFeed::of(thread, self.linked(), held, self.hello.offers(lithium_protocol::RESUME_RUNS))
    }

    /// A thread deleted between its start and its stream's opening is started afresh, as a start sent again is.
    fn opened(&mut self, starting: Starting, opened: Result<Arc<Thread>, Failure>) {
        let source = match opened.map(|thread| self.thread_feed(thread, None)) {
            Ok(Err(_)) => return self.start(starting),
            source => source.flatten(),
        };
        let Starting { reply, streamer, .. } = starting;
        let replying = self.open_numbered(reply, streamer, source);
        self.reply(replying);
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
    caller: Caller,
) -> io::Result<()> {
    writer.send(&MachinesHello::current()).await?;
    if !hello.is_compatible() && !hello.can_recover() {
        return Ok(());
    }
    while let Some(line) = lines.next_line().await? {
        let request = decode(&line).map_err(|error| unreadable(lines.number, error))?;
        if !hello.accepts(&request) {
            return Ok(());
        }
        if let Err(reason) = caller.may_ask(&request) {
            writer.send(&MachinesAnswer::Refused { reason }).await?;
            continue;
        }
        let telling = async |machine: &str| remote::tell_to_stop(daemon, machine).await;
        let reply = if request.waits_for_approval() {
            if !hello.supports(PAIRING_WAIT) {
                writer
                    .send(&MachinesAnswer::Refused {
                        reason: "Update this Lithium app to wait for Tailscale pairing approval.".into(),
                    })
                    .await?;
                continue;
            }
            let (progress, pending) = oneshot::channel();
            let answer = daemon.machines.answer(request, Some(progress), telling);
            // Closing the app withdraws a pending request. Once approved, finish installing
            // membership and listener settings even if the client goes away.
            let report = async {
                if let Ok((id, mut cancel)) = pending.await {
                    writer.send(&MachinesAnswer::PairingPending { id }).await?;
                    tokio::select! {
                        _ = cancel.closed() => (),
                        closed = lines.reader.fill_buf() => { closed?; }
                    }
                }
                io::Result::Ok(())
            };
            let (sent, reply) = tokio::join!(report, answer);
            sent?;
            reply
        } else {
            daemon.machines.answer(request, None, telling).await
        };
        match reply {
            MachinesReply::Said(answer) => writer.send(&answer).await?,
            MachinesReply::Linked(channel) => {
                writer.send(&MachinesAnswer::Done).await?;
                if caller == Caller::Phone {
                    return carry_phone(channel, lines, writer).await;
                }
                return carry(channel, lines.reader, writer.half).await;
            }
        }
    }
    Ok(())
}

/// Beyond this a slow phone's next request waits to be read.
const REFUSALS_WAITING: usize = 16;

/// As [`carry`], for a phone. The other machine takes what comes over the link as this machine's own, so what a phone
/// may not ask of it is refused here, and never reaches it.
async fn carry_phone(
    channel: Channel,
    mut lines: Lines<impl AsyncRead + Unpin>,
    mut writer: Writer<impl AsyncWrite + Unpin>,
) -> io::Result<()> {
    let (from, mut to) = tokio::io::split(channel.stream);
    let (refuse, mut refused) = mpsc::channel(REFUSALS_WAITING);
    let sending = async {
        let Some(hello) = lines.next_line().await? else { return to.shutdown().await };
        // A request of another protocol could not be told apart.
        match decode::<ConnectionHello>(&hello).map_err(|error| unreadable(lines.number, error))? {
            ConnectionHello::Threads(hello) if hello.is_compatible() => {}
            _ => return to.shutdown().await,
        }
        to.write_all(format!("{hello}\n").as_bytes()).await?;
        while let Some(line) = lines.next_line().await? {
            let RequestLine { id } = decode(&line).map_err(|error| unreadable(lines.number, error))?;
            // One this daemon does not know is refused as well, since it cannot tell what it asks.
            let may = decode::<ClientLine>(&line)
                .map_err(|_| Failure::refused("Update Lithium on the machine this phone is paired with to do this."))
                .and_then(|line| Caller::Phone.may_send(&line.message));
            match may {
                Ok(()) => to.write_all(format!("{line}\n").as_bytes()).await?,
                // Fails only once the phone has gone.
                Err(failure) => drop(refuse.send(Replied::refused(id, failure)).await),
            }
        }
        to.shutdown().await
    };
    let receiving = async {
        let mut lines = Lines::new(from);
        loop {
            tokio::select! {
                line = lines.next_line() => match line? {
                    Some(line) => writer.half.write_all(format!("{line}\n").as_bytes()).await?,
                    None => return writer.half.shutdown().await,
                },
                Some(replied) = refused.recv() => writer.send(&DaemonLine::Reply(replied)).await?,
            }
        }
    };
    tokio::try_join!(sending, receiving).map(|_| ())
}

/// All that must be read of a request to answer it.
#[derive(Deserialize)]
struct RequestLine {
    id: RequestId,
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
    use super::*;
    use crate::agents::Agents;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::test_agent::TestAgent;
    use lithium_protocol::{SendId, Streamed, ThreadUpdate, request};
    use std::time::Duration;

    #[tokio::test(flavor = "current_thread")]
    async fn a_start_whose_thread_is_deleted_once_found_is_carried_out_afresh() {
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
            selection: None,
            folder: folder.clone(),
            worktree: None,
            first: None,
            send_id,
        });
        let (client, served) = tokio::io::duplex(1 << 20);
        let (reader, mut writer) = tokio::io::split(client);
        let mut lines = BufReader::new(reader).lines();
        // Polled only here, so that nothing of the connection runs but where the test says.
        let mut serving = std::pin::pin!(serve(served, &daemon, Caller::Local));
        writer.write_all(&encode(&Hello::current())).await.unwrap();
        assert!(next(serving.as_mut(), &mut lines).await.is_err(), "the daemon's hello is not a message");
        // As another client starts it.
        let found = daemon.start(send_id, None, &folder, None, None).await.unwrap().id();

        writer.write_all(&encode(&ClientLine { id: RequestId(1), message: start })).await.unwrap();
        step(serving.as_mut()).await;
        // The start, carried out on its own, finds the thread.
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        delete_now(&daemon, &store, found);
        let (mut replied, mut first) = (None, None);
        while first.is_none() {
            match next(serving.as_mut(), &mut lines).await.unwrap() {
                DaemonLine::Reply(reply) if reply.request == RequestId(1) => replied = Some(reply.read::<()>()),
                DaemonLine::Stream { stream: RequestId(1), line } => first = Some(line.read::<ThreadUpdate, ()>()),
                _ => {}
            }
        }

        assert_eq!(replied, Some(Ok(())));
        let fresh = match first {
            Some(Ok(Streamed::Item(ThreadUpdate::Snapshot { thread }))) => (thread.id != found, thread.started_by),
            other => panic!("the start's stream began with {other:?}"),
        };
        assert_eq!(fresh, (true, Some(send_id)));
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
                selection: None,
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
                // A start runs on its own, so the client waits for its reply before it goes.
                let replied = |line: &str| matches!(decode(line), Ok(DaemonLine::Reply(_)));
                let mut answers = 0;
                if ended {
                    let line = lines.next_line().await.unwrap().expect("the start was not replied to");
                    answers += usize::from(replied(&line));
                }
                writer.shutdown().await.unwrap();
                while let Some(line) = lines.next_line().await.unwrap() {
                    answers += usize::from(replied(&line));
                }
                answers
            };
            let (served, answers) = tokio::join!(serve(served, &daemon, Caller::Local), client);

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
            let (failed, _) =
                tokio::join!(serve(served, &daemon, Caller::Local), tokio::io::copy(&mut reader, &mut discarded));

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
