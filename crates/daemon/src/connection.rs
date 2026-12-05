//! A client's connection to the daemon. A threads client's messages are each of a kind that decides when its answer
//! comes, and `dispatch` says which kind each is.

mod dispatch;
mod follows;
mod threads;

use crate::daemon::Daemon;
use crate::delegation::remote;
use crate::machines::{MachinesReply, carry};
use crate::terminal::TerminalFollower;
use crate::thread::Thread;
use lithium_protocol::machines::{ConnectionHello, MachinesAnswer, MachinesHello};
use lithium_protocol::{DaemonMessage, DecodeError, Hello, TerminalNumber, ThreadId, decode, encode};
use serde::Serialize;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use threads::{Answer, Follower, Start, StartTask, ThreadRequest, answers_again};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::{self, AbortHandle, JoinError, JoinHandle, JoinSet};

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
            line = lines.next_line(), if connection.hold.is_none() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                connection.take(decode(&line).map_err(|error| unreadable(lines.number, error))?).await?;
            }
            carried = Hold::carried_out(&mut connection.hold) => connection.carried_out(carried).await?,
            Some(start) = connection.returned.recv() => connection.start(start),
            Some(message) = connection.queue.recv() => connection.pass_on(message).await?,
            Some(ended) = connection.followed.join_next_with_id(), if !connection.followed.is_empty() => {
                connection.stopped_following(ended).await?;
            }
            Some(_) = connection.reading.join_next(), if !connection.reading.is_empty() => {}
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
    outbox: mpsc::Sender<DaemonMessage>,
    queue: mpsc::Receiver<DaemonMessage>,
    /// While one is set, the client's next lines wait, so that answers come in the order asked.
    hold: Option<Hold>,
    /// Brings back each start that went unanswered because its thread was gone.
    back: mpsc::UnboundedSender<Start>,
    returned: mpsc::UnboundedReceiver<Start>,
    followed: JoinSet<Option<ThreadId>>,
    following: HashMap<ThreadId, Follower>,
    terminals: HashMap<(ThreadId, TerminalNumber), (TerminalFollower, AbortHandle)>,
    listing: bool,
    scheduling: bool,
    /// Dropping one ends every `git` still reading for it.
    reading: JoinSet<()>,
    /// The diff last asked for, which the next one asked cuts short.
    diffing: Option<AbortHandle>,
}

enum Hold {
    /// A start or a fork.
    Starting(StartTask),
    Acting(JoinHandle<DaemonMessage>),
    /// Until the handed answer is written or its start comes back.
    Answering(ThreadId),
    /// The follower of a thread the client left, until it has ended and what it had sent is written, so that none of
    /// it comes after the answer to opening the thread again.
    Leaving(task::Id),
}

/// What a start or an action carried out on its own came to.
enum CarriedOut {
    Started(Result<Arc<Thread>, String>),
    Acted(Box<DaemonMessage>),
}

impl Hold {
    /// Pending while nothing is carried out on its own.
    async fn carried_out(hold: &mut Option<Hold>) -> CarriedOut {
        match hold {
            Some(Hold::Starting(starting)) => {
                let started = (&mut starting.task).await;
                CarriedOut::Started(
                    started.unwrap_or_else(|_| Err("the daemon failed in starting the thread".to_owned())),
                )
            }
            Some(Hold::Acting(acting)) => {
                let failed = || DaemonMessage::Refused { reason: "the daemon failed in carrying it out".to_owned() };
                CarriedOut::Acted(Box::new(acting.await.unwrap_or_else(|_| failed())))
            }
            _ => std::future::pending().await,
        }
    }
}

/// The kinds a client's message is handed to, by when its answer comes. One answered in turn has none: its handler
/// writes the answer before the next line is read.
impl<'d, W> Connection<'d, W> {
    fn new(daemon: &'d Arc<Daemon>, linked: bool, writer: Writer<W>) -> Self {
        let (outbox, queue) = mpsc::channel(MESSAGES_IN_FLIGHT);
        let (back, returned) = mpsc::unbounded_channel();
        Self {
            daemon,
            linked,
            writer,
            outbox,
            queue,
            hold: None,
            back,
            returned,
            followed: JoinSet::new(),
            following: HashMap::new(),
            terminals: HashMap::new(),
            listing: false,
            scheduling: false,
            reading: JoinSet::new(),
            diffing: None,
        }
    }

    /// A start or a fork, held and answered as an action is.
    fn start(&mut self, start: Start) {
        self.hold = Some(Hold::Starting(StartTask::carried_out(self.daemon, start)));
    }

    /// Runs on its own, so that a client that leaves cuts nothing short. While it runs, the client's next lines wait,
    /// so that answers come in the order asked.
    fn act(&mut self, acting: impl Future<Output = DaemonMessage> + Send + 'static) {
        self.hold = Some(Hold::Acting(tokio::spawn(acting)));
    }

    /// Answered as it finishes, out of turn, so its answer names what it answers. Ends with the connection.
    fn read<A>(&mut self, reading: impl Future<Output = A> + Send + 'static) -> AbortHandle
    where
        A: Into<Option<DaemonMessage>>,
    {
        let outbox = self.outbox.clone();
        self.reading.spawn(async move {
            if let Some(answer) = reading.await.into() {
                let _ = outbox.send(answer).await;
            }
        })
    }

    /// Answered as what is read is, but runs to its end whether or not the client stays, since one cut off part way
    /// would leave things as no one asked.
    fn detach<A>(&self, running: impl Future<Output = A> + Send + 'static)
    where
        A: Into<Option<DaemonMessage>>,
    {
        let outbox = self.outbox.clone();
        tokio::spawn(async move {
            if let Some(answer) = running.await.into() {
                let _ = outbox.send(answer).await;
            }
        });
    }

    /// Followed until the connection drops. A thread's follower returns the thread once it is deleted.
    fn follow(&mut self, following: impl Future<Output = Option<ThreadId>> + Send + 'static) -> AbortHandle {
        self.followed.spawn(following)
    }
}

impl<W: AsyncWrite + Unpin> Connection<'_, W> {
    async fn carried_out(&mut self, carried: CarriedOut) -> io::Result<()> {
        match carried {
            CarriedOut::Started(opened) => {
                let Some(Hold::Starting(StartTask { start, .. })) = self.hold.take() else {
                    unreachable!("carried out only while a start is under way")
                };
                match self.opened_answer(ThreadRequest::Start(start), opened) {
                    Answer::Now(answer) => self.writer.send(&*answer).await?,
                    Answer::Handed(thread) => self.hold = Some(Hold::Answering(thread)),
                }
            }
            CarriedOut::Acted(answer) => {
                self.hold = None;
                self.writer.send(&*answer).await?;
            }
        }
        Ok(())
    }

    async fn pass_on(&mut self, message: DaemonMessage) -> io::Result<()> {
        self.writer.send(&message).await?;
        if let Some(Hold::Answering(thread)) = self.hold
            && answers_again(&message, thread)
        {
            self.hold = None;
        }
        Ok(())
    }

    async fn stopped_following(&mut self, done: Result<(task::Id, Option<ThreadId>), JoinError>) -> io::Result<()> {
        let (ended, gone) = match done {
            Ok((ended, gone)) => (ended, gone),
            Err(stopped) => (stopped.id(), None),
        };
        if let Some(gone) = gone {
            self.following.remove(&gone);
        }
        if let Some(Hold::Leaving(leaving)) = self.hold
            && leaving == ended
        {
            self.hold = None;
            while let Ok(message) = self.queue.try_recv() {
                self.writer.send(&message).await?;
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
    use lithium_protocol::{ClientMessage, SendId};
    use std::time::Duration;

    #[tokio::test(flavor = "current_thread")]
    async fn a_start_sent_again_that_the_follower_ends_without_reading_is_answered() {
        let TestThread { _directory, store, thread, .. } = started(Box::new(TestAgent::default()));
        let thread = Arc::new(thread);
        let (_, events) = thread.subscribe().unwrap();
        thread.delete(store).await.unwrap();
        // Full, so that the follower holds the thread's end until the test takes what is ahead of it.
        let (outbox, mut queue) = mpsc::channel(1);
        outbox.send(DaemonMessage::Unlisted { thread: thread.id() }).await.unwrap();
        let (again, asked_again) = mpsc::unbounded_channel();
        let (back, mut returned) = mpsc::unbounded_channel();
        let following = tokio::spawn(follow(thread.clone(), events, asked_again, outbox));
        // The follower takes the thread's end, the one thing ready, and waits for room to hand it on.
        tokio::task::yield_now().await;
        let send_id = SendId::new().unwrap();
        let making = StartKind::Thread { agent: None, folder: "/".to_owned(), worktree: None, first: None };
        let start = Start { send_id, making };
        again.send(UnansweredStart { start: Some(start), back }).unwrap();
        queue.recv().await.unwrap();
        following.await.unwrap();
        let mut handed = Vec::new();
        while let Ok(message) = queue.try_recv() {
            handed.push(message);
        }

        assert_eq!(handed, [DaemonMessage::Gone { thread: thread.id() }]);
        let came_back = returned.try_recv().map(|start| start.send_id);
        assert_eq!(came_back, Ok(send_id), "the start sent again was neither answered nor given back");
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
            let start =
                ClientMessage::Start { agent: None, folder: folder.clone(), worktree: None, first: None, send_id };
            let (client, served) = tokio::io::duplex(1 << 20);
            let (reader, mut writer) = tokio::io::split(client);
            let mut lines = BufReader::new(reader).lines();
            // Polled only here, so that nothing of the connection runs but where the test says.
            let mut serving = std::pin::pin!(serve(served, &daemon));
            writer.write_all(&encode(&Hello::current())).await.unwrap();
            assert!(next(serving.as_mut(), &mut lines).await.is_err(), "the daemon's hello is not a message");
            let found = match follows {
                true => {
                    writer.write_all(&encode(&start)).await.unwrap();
                    let Ok(DaemonMessage::Opened { thread }) = next(serving.as_mut(), &mut lines).await else {
                        panic!("not started")
                    };
                    thread.id
                }
                // As another client starts it.
                false => daemon.start(send_id, None, &folder, None, None).await.unwrap().id(),
            };

            writer.write_all(&encode(&start)).await.unwrap();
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
            writer.write_all(&encode(&ClientMessage::List)).await.unwrap();
            let mut answers = Vec::new();
            while !matches!(answers.last(), Some(DaemonMessage::List { .. })) {
                answers.push(next(serving.as_mut(), &mut lines).await.unwrap());
            }

            let at = format!("follows: {follows}: {answers:?}");
            let fresh = answers.iter().find_map(|answer| match answer {
                DaemonMessage::Opened { thread } => Some((thread.id != found, thread.started_by == Some(send_id))),
                _ => None,
            });
            assert_eq!(fresh, Some((true, true)), "{at}");
            assert!(!answers.iter().any(|answer| matches!(answer, DaemonMessage::Refused { .. })), "{at}");
            let gone =
                answers.iter().any(|answer| matches!(answer, DaemonMessage::Gone { thread } if *thread == found));
            assert_eq!(gone, follows, "{at}");
        }
    }

    async fn next(
        serving: std::pin::Pin<&mut impl Future<Output = io::Result<()>>>,
        lines: &mut tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>,
    ) -> Result<DaemonMessage, DecodeError> {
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
            let start = ClientMessage::Start {
                agent: None,
                folder,
                worktree: None,
                first: None,
                send_id: SendId::new().unwrap(),
            };
            let mut written = [encode(&Hello::current()), encode(&start)].concat();
            if !ended {
                assert_eq!(written.pop(), Some(b'\n'));
            }
            let (client, served) = tokio::io::duplex(1 << 16);
            let (mut reader, mut writer) = tokio::io::split(client);
            writer.write_all(&written).await.unwrap();
            writer.shutdown().await.unwrap();
            let mut read = Vec::new();
            let (served, copied) = tokio::join!(serve(served, &daemon), tokio::io::copy(&mut reader, &mut read));
            copied.unwrap();

            let answers = String::from_utf8(read).unwrap().lines().count() - 1;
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
