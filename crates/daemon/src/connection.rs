use crate::daemon::{Daemon, Opened, no_such_thread};
use crate::terminal::{Feed, Following};
use crate::thread::{ListChange, Thread};
use nullcode_protocol::{
    ClientMessage, DaemonMessage, DecodeError, Hello, TerminalEvent, ThreadEvent, ThreadId, decode, encode,
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle, JoinSet};

/// How many messages of the threads and the list a client follows may wait for its socket. Beyond that a thread's
/// events back up in its own feed, and the list's changes in the list's, so a client that cannot keep up falls behind
/// there and is sent a fresh snapshot, or the whole list.
const MESSAGES_IN_FLIGHT: usize = 16;

/// How long the daemon may be unable to write any of a line to a client before it lets the client go, and with it all
/// it holds for the client, which a client that follows a terminal brings to a few megabytes: the messages in its
/// outbox, the tasks that feed it, and what they hold, as a terminal's output the client has yet to be handed and its
/// last screen. The client's socket takes more of what is written only once the client has read most of what waits in
/// it: on Linux, some 180 KB of the 210 KB or so that a full one holds by default, as measured. So this bounds how long
/// a client may go without reading that much, not how long it may go without reading at all, and one that reads on but
/// takes only a little at a time may be let go. A client that takes all that waits each time it reads, as the interface
/// does, is let go only once it has stopped, as one suspended or stuck has; one let go that comes back is sent
/// everything it follows as it stands. What the client's socket has taken is the system's to hold, not the daemon's: a
/// stopped client owed no more than its socket holds, as an ended terminal's last screen may be, is never waited on, so
/// it stays connected, and that waits in its socket, for as long as it stays.
const STALLED_AFTER: Duration = Duration::from_secs(30);

/// Why a client was let go, having made no room for what was written to it for [`STALLED_AFTER`].
const STALLED: &str = "the client made no room for what was written to it for too long";

/// Serves one client over `stream`, whatever carries it, until the client leaves, abruptly or not, or stops making
/// room for what is written to it. A client whose hello names another protocol gets the daemon's hello and nothing
/// more.
pub async fn serve(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    match exchange(stream, daemon, STALLED_AFTER).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => Ok(()),
        result => result,
    }
}

/// Serves a client as [`serve`] does, letting it go once it has made no room for what is written to it for
/// `stalled_after`.
async fn exchange(
    stream: impl AsyncRead + AsyncWrite,
    daemon: &Arc<Daemon>,
    stalled_after: Duration,
) -> io::Result<()> {
    let (reader, writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();
    let mut writer = Writer { half: writer, stalled_after };

    writer.send(&Hello::current()).await?;
    let Some(line) = lines.next_line().await? else {
        return Ok(());
    };
    if !decode::<Hello>(&line).map_err(|error| unreadable(1, error))?.is_compatible() {
        return Ok(());
    }

    let (outbox, mut queue) = mpsc::channel(MESSAGES_IN_FLIGHT);
    // Dropped with the connection, which stops following its threads.
    let mut followed = JoinSet::new();
    // The diff the client asked for last, while it is being read. It is answered once it is read, after whatever came
    // between, which is why its answer names its request. A request ends the one before it, and the connection's end
    // ends the last, each ending every `git` still reading it.
    let mut reading = JoinSet::new();
    let mut asked: Option<AbortHandle> = None;
    let mut following = HashSet::new();
    // The terminals the connection follows, by their threads, each with the task that hands on its changes.
    let mut terminals: HashMap<ThreadId, (Following, AbortHandle)> = HashMap::new();
    // Hands answers to the follower of the list, once the connection follows it, to be passed on after every change
    // to the list made before them.
    let mut listing: Option<mpsc::UnboundedSender<DaemonMessage>> = None;
    let mut number = 1;
    // A start under way, which runs on its own, so that a client that leaves cuts nothing short. While one is, the
    // client's next lines wait, so that every answer still comes in the order asked, and what it follows still
    // reaches it.
    let mut starting: Option<JoinHandle<Result<Arc<Thread>, String>>> = None;
    // A deletion, which runs on its own as a start does, and holds the client's next lines as one does, until its
    // answer is written.
    let mut deleting: Option<Deleting> = None;
    loop {
        tokio::select! {
            started = async { starting.as_mut().expect("polled only while a start is under way").await },
                if starting.is_some() =>
            {
                starting = None;
                let opened = started.unwrap_or_else(|_| Err("the daemon failed in starting the thread".to_owned()));
                let answer = opened_answer(opened, &mut following, &mut followed, &outbox);
                writer.send(&answer).await?;
            }
            deleted = async { deleting.as_mut().and_then(Deleting::under_way).expect("polled while one is").await },
                if deleting.as_mut().and_then(Deleting::under_way).is_some() =>
            {
                match deleted.unwrap_or_else(|_| Err("the daemon failed in deleting the thread".to_owned())) {
                    Ok(ended) => {
                        if let Some(asked) = deleting.as_mut() {
                            asked.stage = Stage::Carried { ended };
                        }
                        hand_on(&mut deleting, &following, listing.as_ref(), &mut followed, &outbox);
                    }
                    Err(reason) => {
                        deleting = None;
                        writer.send(&DaemonMessage::Refused { reason }).await?;
                    }
                }
            }
            line = lines.next_line(), if starting.is_none() && deleting.is_none() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                number += 1;
                let opened = match decode(&line).map_err(|error| unreadable(number, error))? {
                    ClientMessage::Start { agent, folder, worktree } => {
                        let daemon = daemon.clone();
                        starting = Some(tokio::spawn(async move {
                            daemon.start(agent.as_deref(), &folder, worktree.as_ref()).await
                        }));
                        continue;
                    }
                    ClientMessage::Open { thread: id } => {
                        daemon.open_thread(id).ok_or_else(|| no_such_thread(id))
                    }
                    ClientMessage::List => {
                        let answer = if listing.is_some() {
                            DaemonMessage::Refused { reason: "this connection already follows the list".to_owned() }
                        } else {
                            let (passing, passed) = mpsc::unbounded_channel();
                            listing = Some(passing);
                            let (threads, changes) = daemon.list();
                            followed.spawn(follow_list(daemon.clone(), changes, passed, outbox.clone()));
                            daemon.read_heads();
                            DaemonMessage::List { agents: daemon.agents(), threads }
                        };
                        writer.send(&answer).await?;
                        continue;
                    }
                    // A client may name a thread another has just deleted, which it has yet to be told of.
                    ClientMessage::Send { thread: id, text } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.send(text);
                        }
                        continue;
                    }
                    ClientMessage::Interrupt { thread: id, turn } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.interrupt(turn);
                        }
                        continue;
                    }
                    ClientMessage::Answer { thread: id, item, answer } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.answer(item, answer);
                        }
                        continue;
                    }
                    ClientMessage::Delete { thread } => {
                        let daemon = daemon.clone();
                        let deletion = tokio::spawn(async move { daemon.delete(thread).await });
                        deleting = Some(Deleting { thread, stage: Stage::UnderWay(deletion) });
                        continue;
                    }
                    ClientMessage::Look { thread: id } => {
                        daemon.look(id);
                        continue;
                    }
                    ClientMessage::Reply { thread: id, item, question, reply } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.reply(item, question, reply);
                        }
                        continue;
                    }
                    ClientMessage::Choices { thread: id } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.choices();
                        }
                        continue;
                    }
                    ClientMessage::Choose { thread: id, part, choice, confirmed } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.choose(part, &choice, confirmed);
                        }
                        continue;
                    }
                    ClientMessage::OpenTerminal { thread: id, size, following } => {
                        if let Some((_, task)) = terminals.remove(&id) {
                            task.abort();
                        }
                        let opened = daemon.open_terminal(id, size);
                        if let Some(answer) = take_terminal(id, following, opened, &mut terminals, &mut followed, &outbox) {
                            writer.send(&answer).await?;
                        }
                        continue;
                    }
                    ClientMessage::FollowTerminal { thread: id, terminal, size, following } => {
                        if let Some((_, task)) = terminals.remove(&id) {
                            task.abort();
                        }
                        let opened = daemon.follow_terminal(id, terminal, size);
                        if let Some(answer) = take_terminal(id, following, opened, &mut terminals, &mut followed, &outbox) {
                            writer.send(&answer).await?;
                        }
                        continue;
                    }
                    ClientMessage::LeaveTerminal { thread: id } => {
                        if let Some((_, task)) = terminals.remove(&id) {
                            task.abort();
                        }
                        continue;
                    }
                    // A client may type into a terminal, or resize it, only while it follows it; what comes after it
                    // left, as it left, goes nowhere.
                    ClientMessage::TerminalInput { thread: id, bytes, reply } => {
                        if let Some((terminal, _)) = terminals.get(&id) {
                            terminal.type_in(&bytes.0, reply);
                        }
                        continue;
                    }
                    ClientMessage::ResizeTerminal { thread: id, size } => {
                        if let Some((terminal, _)) = terminals.get(&id) {
                            terminal.resize(size);
                        }
                        continue;
                    }
                    ClientMessage::Diff { thread: id, request } => {
                        if let Some(earlier) = asked.take() {
                            earlier.abort();
                        }
                        // A client may name a thread another has just deleted.
                        let Some(diff) = daemon.diff(id) else {
                            writer.send(&DaemonMessage::NoDiff { thread: id, request, reason: no_such_thread(id) }).await?;
                            continue;
                        };
                        let outbox = outbox.clone();
                        asked = Some(reading.spawn(async move {
                            let answer = match diff.await {
                                Ok(diff) => DaemonMessage::Diff { thread: id, request, diff },
                                Err(reason) => DaemonMessage::NoDiff { thread: id, request, reason },
                            };
                            let _ = outbox.send(answer).await;
                        }));
                        continue;
                    }
                };
                let answer = opened_answer(opened, &mut following, &mut followed, &outbox);
                writer.send(&answer).await?;
            }
            Some(message) = queue.recv() => {
                writer.send(&message).await?;
                if deleting.as_ref().is_some_and(|deleting| deleting.answered_by(&message)) {
                    deleting = None;
                }
            }
            Some(done) = followed.join_next(), if !followed.is_empty() => {
                if let Ok(Some(gone)) = done {
                    following.remove(&gone);
                    hand_on(&mut deleting, &following, listing.as_ref(), &mut followed, &outbox);
                }
            }
            Some(_) = reading.join_next(), if !reading.is_empty() => {}
        }
    }
}

/// What writes to the client.
struct Writer<W> {
    half: W,
    /// How long the client may make no room for any of a line before it is let go.
    stalled_after: Duration,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    /// Writes `message` to the client as a line, failing once the client's socket has taken none of what is left of
    /// it for the writer's `stalled_after`. The socket takes more only as the client makes room in it, as
    /// [`STALLED_AFTER`] says, so however long a line is, a client that makes room in time has as long again for the
    /// rest.
    async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        let line = encode(message);
        let mut rest = &line[..];
        while !rest.is_empty() {
            let taken = tokio::time::timeout(self.stalled_after, self.half.write(rest)).await;
            match taken.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, STALLED))?? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                count => rest = &rest[count..],
            }
        }
        Ok(())
    }
}

/// A deletion the client asked for, until its answer is written.
struct Deleting {
    thread: ThreadId,
    stage: Stage,
}

enum Stage {
    UnderWay(JoinHandle<Result<bool, String>>),
    /// Carried out, with whether everything of the thread is known to have ended, and waiting for the thread's end to
    /// be in the outbox, if the connection follows the thread.
    Carried {
        ended: bool,
    },
    /// Its answer handed on, and yet to be written.
    HandedOn,
}

impl Deleting {
    fn under_way(&mut self) -> Option<&mut JoinHandle<Result<bool, String>>> {
        match &mut self.stage {
            Stage::UnderWay(deletion) => Some(deletion),
            _ => None,
        }
    }

    /// Whether `message`, just written, is the answer to this deletion.
    fn answered_by(&self, message: &DaemonMessage) -> bool {
        matches!(
            (&self.stage, message),
            (Stage::HandedOn, DaemonMessage::Deleted { thread, .. }) if *thread == self.thread
        )
    }
}

/// Hands on the answer to a deletion carried out once the thread's end is in the outbox, if the connection follows
/// the thread, so that nothing of the thread is written after the answer: to the follower of the list, if the
/// connection follows it, which passes it on after the thread's leaving the list, or else to the outbox.
fn hand_on(
    deleting: &mut Option<Deleting>,
    following: &HashSet<ThreadId>,
    listing: Option<&mpsc::UnboundedSender<DaemonMessage>>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) {
    let Some(Deleting { thread, stage }) = deleting else { return };
    let (Stage::Carried { ended }, false) = (&*stage, following.contains(thread)) else { return };
    let answer = DaemonMessage::Deleted { thread: *thread, ended: *ended };
    *stage = Stage::HandedOn;
    // The follower of the list ends only with the daemon's list, after which no change to it can come.
    let unpassed = match listing {
        Some(passing) => passing.send(answer).err().map(|unpassed| unpassed.0),
        None => Some(answer),
    };
    if let Some(answer) = unpassed {
        let outbox = outbox.clone();
        followed.spawn(async move {
            let _ = outbox.send(answer).await;
            None
        });
    }
}

/// The answer to a start or an open that came to `opened`: the thread, which the connection then follows, handing
/// its changes to `outbox`, unless it does already or the thread has been deleted since; or why not.
fn opened_answer(
    opened: Result<Arc<Thread>, String>,
    following: &mut HashSet<ThreadId>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> DaemonMessage {
    match opened {
        Ok(thread) if following.contains(&thread.id()) => {
            DaemonMessage::Refused { reason: format!("this connection already follows thread {}", thread.id().0) }
        }
        Ok(thread) => match thread.subscribe() {
            Some((snapshot, events)) => {
                following.insert(thread.id());
                followed.spawn(follow(thread, events, outbox.clone()));
                DaemonMessage::Opened { thread: snapshot }
            }
            None => DaemonMessage::Refused { reason: no_such_thread(thread.id()) },
        },
        Err(reason) => DaemonMessage::Refused { reason },
    }
}

/// The failure of the client's line `number`, counting its hello as the first, which says where and how it failed
/// but not what it held, since the failure goes to the daemon's log.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {number} is {error}"))
}

/// Hands each change to `thread` to the connection's `outbox`, and a fresh snapshot instead of the changes the
/// connection fell too far behind to receive, until the thread is deleted, which it says last, returning the thread
/// then, as the connection no longer follows it.
async fn follow(
    thread: Arc<Thread>,
    mut events: broadcast::Receiver<ThreadEvent>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    let id = thread.id();
    loop {
        let message = match events.recv().await {
            Ok(event) => DaemonMessage::Event { thread: id, event },
            Err(RecvError::Lagged(_)) => match thread.subscribe() {
                Some((snapshot, resubscribed)) => {
                    events = resubscribed;
                    DaemonMessage::Snapshot { thread: snapshot }
                }
                None => DaemonMessage::Gone { thread: id },
            },
            // A thread's events end only once it is deleted.
            Err(RecvError::Closed) => DaemonMessage::Gone { thread: id },
        };
        let gone = matches!(message, DaemonMessage::Gone { .. });
        if outbox.send(message).await.is_err() {
            return None;
        }
        if gone {
            return Some(id);
        }
    }
}

/// Follows the terminal of `thread` as the client's following numbered `following`, as `opened` says: hands its
/// changes to `outbox` from a task of `followed`, kept among the connection's `terminals`; or returns the answer that
/// says why not, to be written at once.
fn take_terminal(
    thread: ThreadId,
    following: u64,
    opened: Option<Opened>,
    terminals: &mut HashMap<ThreadId, (Following, AbortHandle)>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Option<DaemonMessage> {
    let event = match opened {
        Some(Opened::Terminal(terminal, feed)) => {
            let task = followed.spawn(follow_terminal(thread, following, feed, outbox.clone()));
            terminals.insert(thread, (terminal, task));
            return None;
        }
        Some(Opened::Ended(session)) => TerminalEvent::Ended { session },
        Some(Opened::Failed(reason)) => TerminalEvent::Failed { reason },
        // A client may name a thread another has just deleted.
        None => TerminalEvent::Failed { reason: no_such_thread(thread) },
    };
    Some(DaemonMessage::Terminal { thread, following, event })
}

/// Hands what `feed` hands on of the terminal of `thread` to the connection's `outbox`, as of the client's following
/// numbered `following`, until it has said the terminal ended, which a terminal does as its thread is deleted too.
async fn follow_terminal(
    thread: ThreadId,
    following: u64,
    mut feed: Feed,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    while let Some(event) = feed.next().await {
        if outbox.send(DaemonMessage::Terminal { thread, following, event }).await.is_err() {
            break;
        }
    }
    None
}

/// Hands each change to the daemon's list to the connection's `outbox`, and the whole list instead of the changes the
/// connection fell too far behind to receive, and each answer `passed` to it, after every change made before it was.
async fn follow_list(
    daemon: Arc<Daemon>,
    mut changes: broadcast::Receiver<ListChange>,
    mut passed: mpsc::UnboundedReceiver<DaemonMessage>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    loop {
        let message = tokio::select! {
            // A change made before an answer was passed is ready to be received by then, and so goes first.
            biased;
            change = changes.recv() => match change {
                Ok(ListChange::Listed(thread)) => DaemonMessage::Listed { thread },
                Ok(ListChange::Unlisted(thread)) => DaemonMessage::Unlisted { thread },
                Err(RecvError::Lagged(_)) => {
                    let threads;
                    (threads, changes) = daemon.list();
                    DaemonMessage::List { agents: daemon.agents(), threads }
                }
                Err(RecvError::Closed) => return None,
            },
            Some(answer) = passed.recv() => answer,
        };
        if outbox.send(message).await.is_err() {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::Agents;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use nullcode_protocol::TerminalSize;

    /// Longer than anything a test waits on takes, however loaded the machine, and short of hanging the run.
    const HUNG: Duration = Duration::from_secs(30);

    /// What a connection fails with goes to the daemon's log, which holds no conversation content, so it says what
    /// kind of line could not be read and where, never what the line held.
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

    /// A daemon whose threads' terminals run `script` in `sh`, with a thread whose terminal runs it.
    async fn terminal_running(directory: &TestDirectory, script: &str) -> (Arc<Daemon>, ThreadId) {
        let agents = Agents::new().register("test", |_, _| -> Box<dyn crate::agent::Agent> {
            Box::new(crate::test_agent::TestAgent::default())
        });
        let git = crate::git::Git::with_settings("/dev/null");
        let terminals = crate::Terminals::with_shell(["/bin/sh", "-c", script]);
        let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), agents, git, terminals).unwrap());
        let thread = daemon.start(None, directory.0.to_str().unwrap(), None).await.unwrap().id();
        (daemon, thread)
    }

    /// The client's hello, and its asking to open the terminal of `thread` at `size`.
    fn opening(thread: ThreadId, size: TerminalSize) -> Vec<u8> {
        let open = ClientMessage::OpenTerminal { thread, size, following: 1 };
        [encode(&Hello::current()), encode(&open)].concat()
    }

    /// Enter, typed into the terminal of `thread`.
    fn enter(thread: ThreadId) -> Vec<u8> {
        encode(&ClientMessage::TerminalInput {
            thread,
            bytes: nullcode_protocol::Bytes::from(&b"\r"[..]),
            reply: false,
        })
    }

    /// What the daemon sent of the terminal, by the line.
    fn of_terminal(line: &str) -> Option<TerminalEvent> {
        match decode(line).unwrap() {
            DaemonMessage::Terminal { event, .. } => Some(event),
            _ => None,
        }
    }

    /// A client that stops taking what is written to it, while its terminal's programs write on, is let go once it has
    /// taken nothing for the time given, with a reason that says only that; and once the terminal has ended, nothing
    /// holds anything of it for the client: no following, no feed, and so no last screen, and the outbox and the
    /// messages in it went with the connection.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_takes_nothing_written_to_it_is_let_go_with_everything_held_for_it() {
        let directory = TestDirectory::new();
        let stop = directory.0.join("stop");
        let script = format!("read line; while [ ! -e '{}' ]; do echo written; done; exit 0", stop.display());
        let (daemon, thread) = terminal_running(&directory, &script).await;
        // The socket takes all that is written before the client stops, and the shell writes nothing until then, so
        // the time given can run out only once the client has stopped, however slow it was before.
        let (client, served) = tokio::net::UnixStream::pair().unwrap();
        let serving = tokio::spawn({
            let daemon = daemon.clone();
            async move { exchange(served, &daemon, Duration::from_millis(300)).await }
        });
        let (reader, mut writer) = client.into_split();
        let mut lines = BufReader::new(reader).lines();

        lines.next_line().await.unwrap().unwrap();
        writer.write_all(&opening(thread, TerminalSize { cols: 80, rows: 24 })).await.unwrap();
        while !matches!(of_terminal(&lines.next_line().await.unwrap().unwrap()), Some(TerminalEvent::Screen { .. })) {}
        writer.write_all(&enter(thread)).await.unwrap();
        let ended = tokio::time::timeout(HUNG, serving).await;

        let error = ended.expect("the client was never let go").unwrap().expect_err("the connection ended well");
        assert_eq!((error.kind(), error.to_string()), (io::ErrorKind::TimedOut, STALLED.to_owned()));
        std::fs::write(&stop, "").unwrap();
        let mut held = None;
        let _ = tokio::time::timeout(HUNG, async {
            while held != Some((true, 0)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
                held = daemon.terminal_held(thread);
            }
        })
        .await;
        assert_eq!(held, Some((true, 0)), "whether the terminal ended, and what holds it");
        drop(lines);
    }

    /// A writer to one end of a Unix socket pair, which lets a client go once its socket has taken none of a line for
    /// `stalled_after`; the client's end; a line far longer than the socket holds; and how much the socket holds.
    fn socket(
        stalled_after: Duration,
    ) -> (Writer<tokio::net::unix::OwnedWriteHalf>, tokio::net::UnixStream, String, usize) {
        use std::os::fd::AsRawFd;
        let (served, client) = tokio::net::UnixStream::pair().unwrap();
        let (mut held, mut room) = (0, std::mem::size_of::<libc::c_int>() as libc::socklen_t);
        // SAFETY: getsockopt writes at most `room` bytes into `held`, which lives across the call.
        let read = unsafe {
            libc::getsockopt(served.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF, (&raw mut held).cast(), &mut room)
        };
        assert_eq!(read, 0, "{}", io::Error::last_os_error());
        let held = usize::try_from(held).unwrap();
        (Writer { half: served.into_split().1, stalled_after }, client, "x".repeat(16 * held), held)
    }

    /// A client that takes whatever waits for it each time it reads, with a pause between that is shorter than the
    /// time given, is never let go, though a line takes it far longer than that to take; it is sent all of it. The
    /// clock moves only when nothing is left to do but wait, and then only to the next pause's end, so each pause is
    /// exactly as long as it says however loaded the machine, and the writer, woken by the room each read makes,
    /// writes again within a pause of it.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_takes_all_that_waits_whenever_it_reads_is_never_let_go() {
        let (mut writer, client, line, held) = socket(Duration::from_secs(1));
        let length = line.len();
        let sending = tokio::spawn(async move { writer.send(&line).await });
        let (mut taken, mut chunk, started) = (0, vec![0; 1 << 16], tokio::time::Instant::now());

        // Until the writer is done with the line, and gone. Each time it takes all that waits, up to what the socket
        // holds, so that the line takes it sixteen times at least.
        'reading: loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let mut room = held;
            while room > 0 {
                let chunk = &mut chunk[..room.min(1 << 16)];
                match client.try_read(chunk) {
                    Ok(0) => break 'reading,
                    Ok(count) => (taken, room) = (taken + count, room - count),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) => panic!("{error}"),
                }
            }
        }

        sending.await.unwrap().expect("the client was let go");
        // The line as a JSON string, and its end.
        assert_eq!(taken, length + 3);
        assert!(started.elapsed() > Duration::from_secs(1), "the line took {:?} to take", started.elapsed());
    }

    /// A client that goes on reading but takes too little at a time is let go all the same, as the socket takes more
    /// of a line only once the client has read most of what waits in it.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_reads_on_but_too_little_to_make_room_is_let_go() {
        let (mut writer, client, line, _) = socket(Duration::from_secs(1));
        let sending = tokio::spawn(async move { writer.send(&line).await });
        let mut chunk = [0; 1024];

        while !sending.is_finished() {
            tokio::time::sleep(Duration::from_millis(20)).await;
            match client.try_read(&mut chunk) {
                Ok(count) => assert_ne!(count, 0, "the client was let go before it was told why"),
                Err(error) => assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}"),
            }
        }

        let error = sending.await.unwrap().expect_err("the client was kept");
        assert_eq!((error.kind(), error.to_string()), (io::ErrorKind::TimedOut, STALLED.to_owned()));
    }
}
