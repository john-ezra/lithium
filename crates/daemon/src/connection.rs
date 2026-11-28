use crate::daemon::{Daemon, Opened, no_such_thread};
use crate::terminal::{Feed, Following};
use crate::thread::{ListChange, Thread};
use nullcode_protocol::tools::Opening;
use nullcode_protocol::{
    ClientMessage, DaemonMessage, DecodeError, Hello, NewWorktree, SendId, TerminalEvent, ThreadEvent, ThreadId,
    decode, encode,
};
use serde::Serialize;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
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
/// room for what is written to it: as `daemon`'s threads, or as its tools if its first line opens the tools protocol. A
/// client whose hello names another version gets the daemon's hello and nothing more.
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
    let mut lines = Lines::new(reader);
    let mut writer = Writer { half: writer, stalled_after };

    writer.send(&Hello::current()).await?;
    let Some(line) = lines.next_line().await? else {
        return Ok(());
    };
    let hello = match Opening::read(&line).map_err(|error| unreadable(1, error))? {
        Opening::Threads(hello) => hello,
        Opening::Tools(hello) => return crate::tools::serve(hello, lines, writer, daemon).await,
    };
    if !hello.is_compatible() {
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
    // Each thread the connection follows, by what hands its follower a start of it sent again.
    let mut following = HashMap::new();
    // Brings back each start that found its thread and went unanswered, as the thread was gone by then.
    let (back, mut returned) = mpsc::unbounded_channel();
    // The terminals the connection follows, by their threads, each with the task that hands on its changes.
    let mut terminals: HashMap<ThreadId, (Following, AbortHandle)> = HashMap::new();
    // Hands answers to the follower of the list, once the connection follows it, to be passed on after every change
    // to the list made before them.
    let mut listing: Option<mpsc::UnboundedSender<DaemonMessage>> = None;
    // A start under way, which runs on its own, so that a client that leaves cuts nothing short. While one is, the
    // client's next lines wait, so that every answer still comes in the order asked, and what it follows still
    // reaches it.
    let mut starting: Option<Starting> = None;
    // A deletion, which runs on its own as a start does, and holds the client's next lines as one does, until its
    // answer is written.
    let mut deleting: Option<Deleting> = None;
    // A start whose answer is to come later, from the follower of its thread among the thread's events, or from the
    // start carried out afresh, which holds the client's next lines as a start under way does, until its answer is
    // written or it comes back unanswered.
    let mut answering: Option<ThreadId> = None;
    loop {
        tokio::select! {
            started = async { (&mut starting.as_mut().expect("polled only while a start is under way").task).await },
                if starting.is_some() =>
            {
                let Some(Starting { start, .. }) = starting.take() else { unreachable!("polled while one is") };
                let opened = started.unwrap_or_else(|_| Err("the daemon failed in starting the thread".to_owned()));
                match opened_answer(Asked::Start(start, &back), opened, &mut following, &mut followed, &outbox) {
                    Answer::Now(answer) => writer.send(&*answer).await?,
                    Answer::Handed(thread) => answering = Some(thread),
                }
            }
            Some(start) = returned.recv() => {
                answering = None;
                starting = Some(Starting::carried_out(daemon, start));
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
            line = lines.next_line(), if starting.is_none() && deleting.is_none() && answering.is_none() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                let opened = match decode(&line).map_err(|error| unreadable(lines.number, error))? {
                    ClientMessage::Start { agent, folder, worktree, send_id } => {
                        starting = Some(Starting::carried_out(daemon, Start { agent, folder, worktree, send_id }));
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
                    ClientMessage::Send { thread: id, text, send_id } => {
                        let Some(Err(reason)) = daemon.thread(id).map(|thread| thread.send(text, send_id)) else {
                            continue;
                        };
                        writer.send(&DaemonMessage::NotKept { thread: id, send_id, reason }).await?;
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
                if let Answer::Now(answer) = opened_answer(Asked::Open, opened, &mut following, &mut followed, &outbox) {
                    writer.send(&*answer).await?;
                }
            }
            Some(message) = queue.recv() => {
                writer.send(&message).await?;
                if deleting.as_ref().is_some_and(|deleting| deleting.answered_by(&message)) {
                    deleting = None;
                }
                if answering.is_some_and(|thread| answers_again(&message, thread)) {
                    answering = None;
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
pub(crate) struct Writer<W> {
    half: W,
    /// How long the client may make no room for any of a line before it is let go.
    stalled_after: Duration,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    /// Writes `message` to the client as a line, failing once the client's socket has taken none of what is left of
    /// it for the writer's `stalled_after`. The socket takes more only as the client makes room in it, as
    /// [`STALLED_AFTER`] says, so however long a line is, a client that makes room in time has as long again for the
    /// rest.
    pub(crate) async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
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
    following: &HashMap<ThreadId, mpsc::UnboundedSender<Unanswered>>,
    listing: Option<&mpsc::UnboundedSender<DaemonMessage>>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) {
    let Some(Deleting { thread, stage }) = deleting else { return };
    let (Stage::Carried { ended }, false) = (&*stage, following.contains_key(thread)) else { return };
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

/// A start as the client asked for it.
struct Start {
    agent: Option<String>,
    folder: String,
    worktree: Option<NewWorktree>,
    send_id: SendId,
}

/// A start under way, and what it was asked to do, to hand on with its answer.
struct Starting {
    start: Start,
    task: JoinHandle<Result<Arc<Thread>, String>>,
}

impl Starting {
    /// `start` carried out by `daemon`, on its own.
    fn carried_out(daemon: &Arc<Daemon>, start: Start) -> Self {
        let daemon = daemon.clone();
        let Start { agent, folder, worktree, send_id } = &start;
        let (agent, folder, worktree, send_id) = (agent.clone(), folder.clone(), worktree.clone(), *send_id);
        let task =
            tokio::spawn(async move { daemon.start(send_id, agent.as_deref(), &folder, worktree.as_ref()).await });
        Self { start, task }
    }
}

/// A start that found its thread, until it is answered with the thread as it stands then: by the connection, or, on
/// a connection that follows the thread already, by the thread's follower, among the thread's events. One dropped
/// unanswered, however that comes, the thread gone before it could be answered, its follower ended before reading
/// it, or never reached, is a start not yet made: it goes back to the connection, which carries it out afresh, as it
/// would a start sent once the thread was deleted.
struct Unanswered {
    start: Option<Start>,
    back: mpsc::UnboundedSender<Start>,
}

impl Unanswered {
    /// Takes it that the start has been answered.
    fn answered(mut self) {
        self.start = None;
    }
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        if let Some(start) = self.start.take() {
            // Fails only once the connection has ended, when no one waits for the answer.
            let _ = self.back.send(start);
        }
    }
}

/// What a client asked for that answers with a thread: a start, with where one that goes unanswered goes back to, or
/// an open.
enum Asked<'a> {
    Start(Start, &'a mpsc::UnboundedSender<Start>),
    Open,
}

/// The answer to a start or an open.
enum Answer {
    /// To be written now.
    Now(Box<DaemonMessage>),
    /// A start's, to come later: from the follower of the thread, which writes it in its place among the thread's
    /// events, or, the start having gone unanswered, from the start carried out afresh.
    Handed(ThreadId),
}

impl Answer {
    fn now(message: DaemonMessage) -> Self {
        Self::Now(Box::new(message))
    }
}

/// The answer to what the client `asked` that came to `opened`: the thread, which the connection then follows, handing
/// its changes to `outbox`, or why not. An open of a thread deleted since is refused; a start of one goes unanswered,
/// to be carried out afresh. The connection follows a thread once: an open of one it follows already is refused, and a
/// start sent again of one is handed to the thread's follower to answer, as the client's copy then begins again. A
/// follower that no longer reads has ended, and its thread is followed no more.
fn opened_answer(
    asked: Asked,
    opened: Result<Arc<Thread>, String>,
    following: &mut HashMap<ThreadId, mpsc::UnboundedSender<Unanswered>>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Answer {
    let thread = match opened {
        Ok(thread) => thread,
        Err(reason) => return Answer::now(DaemonMessage::Refused { reason }),
    };
    let id = thread.id();
    match asked {
        Asked::Open if following.contains_key(&id) => {
            Answer::now(DaemonMessage::Refused { reason: format!("this connection already follows thread {}", id.0) })
        }
        Asked::Open => match follow_thread(thread, following, followed, outbox) {
            Some(snapshot) => Answer::now(DaemonMessage::Opened { thread: snapshot }),
            None => Answer::now(DaemonMessage::Refused { reason: no_such_thread(id) }),
        },
        Asked::Start(start, back) => {
            let unanswered = Unanswered { start: Some(start), back: back.clone() };
            if let Some(again) = following.get(&id) {
                if again.send(unanswered).is_err() {
                    following.remove(&id);
                }
            } else if let Some(snapshot) = follow_thread(thread, following, followed, outbox) {
                unanswered.answered();
                return Answer::now(DaemonMessage::Opened { thread: snapshot });
            }
            Answer::Handed(id)
        }
    }
}

/// Follows `thread`, handing its changes to `outbox`, and returns it as it stands, unless it has been deleted.
fn follow_thread(
    thread: Arc<Thread>,
    following: &mut HashMap<ThreadId, mpsc::UnboundedSender<Unanswered>>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Option<nullcode_protocol::Thread> {
    let (snapshot, events) = thread.subscribe()?;
    let (again, asked_again) = mpsc::unbounded_channel();
    following.insert(thread.id(), again);
    followed.spawn(follow(thread, events, asked_again, outbox.clone()));
    Some(snapshot)
}

/// Whether `message`, just written, answers a start of `thread` sent again, which its follower writes.
fn answers_again(message: &DaemonMessage, thread: ThreadId) -> bool {
    matches!(message, DaemonMessage::Opened { thread: whole } if whole.id == thread)
}

/// What a client writes, read a line at a time, each line a request only once its newline has come.
pub(crate) struct Lines<R> {
    reader: BufReader<R>,
    /// The line being read, as much of it as has been taken from `reader`.
    partial: Vec<u8>,
    /// How many lines have been read, counting the client's hello as the first.
    number: u64,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self { reader: BufReader::new(reader), partial: Vec::new(), number: 0 }
    }

    /// The next line, without its line ending, or `None` once the client's input has ended. A line the input ends
    /// part way through was cut short, as by the client going away as it wrote it, and is never read, so that a
    /// client can know that a line it did not write whole asked nothing. Dropped before it returns, it has lost
    /// nothing.
    async fn next_line(&mut self) -> io::Result<Option<String>> {
        self.next_line_within(usize::MAX).await
    }

    /// The next line, as [`Self::next_line`] reads it, or an error once more than `most` bytes of it have come
    /// without its newline, of which no more is read.
    pub(crate) async fn next_line_within(&mut self, most: usize) -> io::Result<Option<String>> {
        let room = u64::try_from(most).unwrap_or(u64::MAX).saturating_add(1);
        let left = room.saturating_sub(self.partial.len() as u64);
        (&mut self.reader).take(left).read_until(b'\n', &mut self.partial).await?;
        if self.partial.last() != Some(&b'\n') {
            if self.partial.len() > most {
                let long = format!("the client's line {} is longer than the daemon reads", self.number + 1);
                return Err(io::Error::new(io::ErrorKind::InvalidData, long));
            }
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

/// The failure of the client's line `number`, counting its hello as the first, which says where and how it failed
/// but not what it held, since the failure goes to the daemon's log.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {number} is {error}"))
}

/// Hands each change to `thread` to the connection's `outbox`, and a fresh snapshot instead of the changes the
/// connection fell too far behind to receive, until the thread is deleted, which it says last, returning the thread
/// then, as the connection no longer follows it. Each start of the thread sent again that `asked_again` hands it, it
/// answers with the thread as it stands then, in place of what it had yet to hand on, which the answer holds, as a
/// fresh snapshot does; one it cannot, the thread being gone, or has yet to read when it ends, it drops unanswered.
async fn follow(
    thread: Arc<Thread>,
    mut events: broadcast::Receiver<ThreadEvent>,
    mut asked_again: mpsc::UnboundedReceiver<Unanswered>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    let id = thread.id();
    loop {
        let message = tokio::select! {
            Some(unanswered) = asked_again.recv() => match thread.subscribe() {
                Some((snapshot, resubscribed)) => {
                    events = resubscribed;
                    unanswered.answered();
                    DaemonMessage::Opened { thread: snapshot }
                }
                None => continue,
            },
            event = events.recv() => match event {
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
            },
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
    use crate::agent::tests::{Started, started};
    use crate::daemon::Agents;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::test_agent::TestAgent;
    use nullcode_protocol::TerminalSize;

    /// Longer than anything a test waits on takes, however loaded the machine, and short of hanging the run.
    const HUNG: Duration = Duration::from_secs(30);

    /// A start sent again that its thread's follower is handed while it waits to say the thread is gone, and so
    /// never reads, comes back to the connection unanswered once the follower ends, to be carried out afresh.
    #[tokio::test(flavor = "current_thread")]
    async fn a_start_sent_again_that_the_follower_ends_without_reading_is_answered() {
        let Started { _directory, store, thread, .. } = started(Box::new(TestAgent::default()));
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
        let start = Start { agent: None, folder: "/".to_owned(), worktree: None, send_id };
        again.send(Unanswered { start: Some(start), back }).unwrap();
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

    /// A start that found its thread, which is deleted before the start is answered, is a start not yet made, and is
    /// carried out afresh, whether the connection follows the thread already, its follower holding the start, or
    /// follows nothing: the client is answered with a new thread of that start, then with what it asks after it.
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
            let start = ClientMessage::Start { agent: None, folder: folder.clone(), worktree: None, send_id };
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
                false => daemon.start(send_id, None, &folder, None).await.unwrap().id(),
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

    /// The next message the daemon writes to `lines`, while `serving` serves the connection, or why it is none.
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

    /// Polls `future` once, as far as it goes without waiting.
    async fn step(mut future: std::pin::Pin<&mut impl Future>) {
        std::future::poll_fn(|context| {
            let _ = future.as_mut().poll(context);
            std::task::Poll::Ready(())
        })
        .await;
    }

    /// Deletes the thread `id` of `daemon`'s, whose store is `store`, at once: on a runtime of its own, so that
    /// nothing on the test's runs meanwhile.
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

    /// A request is a line ended with its newline. A client that goes away part way through writing one, its newline
    /// included, has asked nothing by it, so a client that cannot tell how much of a line it wrote can tell whether it
    /// was a request.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_line_the_client_never_ends_is_never_a_request() {
        for ended in [true, false] {
            let directory = TestDirectory::new();
            let git = crate::git::Git::with_settings("/dev/null");
            let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
            let terminals = crate::Terminals::with_shell(["/bin/false"]);
            let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), agents, git, terminals).unwrap());
            let folder = directory.0.to_str().unwrap().to_owned();
            let start = ClientMessage::Start { agent: None, folder, worktree: None, send_id: SendId::new().unwrap() };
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
        let send_id = SendId::new().unwrap();
        let thread = daemon.start(send_id, None, directory.0.to_str().unwrap(), None).await.unwrap().id();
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

    /// A client let go for taking nothing has lost its link as any client whose link dropped has: what it wrote that
    /// the daemon had yet to read asked nothing, and what the daemon read it took, so a message it sends again by its
    /// own name on its next connection is in the thread once, however much of what it wrote the daemon read.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_from_a_client_let_go_for_taking_nothing_is_in_the_thread_once_when_sent_again() {
        let directory = TestDirectory::new();
        let stop = directory.0.join("stop");
        let script = format!("read line; while [ ! -e '{}' ]; do echo written; done; exit 0", stop.display());
        let (daemon, thread) = terminal_running(&directory, &script).await;
        let (client, served) = tokio::net::UnixStream::pair().unwrap();
        let serving = tokio::spawn({
            let daemon = daemon.clone();
            async move { exchange(served, &daemon, Duration::from_millis(300)).await }
        });
        let (reader, mut writer) = client.into_split();
        let mut lines = BufReader::new(reader).lines();
        let send_id = SendId::new().unwrap();
        let send = encode(&ClientMessage::Send { thread, text: "Kept once".to_owned(), send_id });

        lines.next_line().await.unwrap().unwrap();
        writer.write_all(&opening(thread, TerminalSize { cols: 80, rows: 24 })).await.unwrap();
        while !matches!(of_terminal(&lines.next_line().await.unwrap().unwrap()), Some(TerminalEvent::Screen { .. })) {}
        writer.write_all(&[enter(thread), send.clone()].concat()).await.unwrap();
        let ended = tokio::time::timeout(HUNG, serving).await;
        std::fs::write(&stop, "").unwrap();
        drop((lines, writer));
        let (client, served) = tokio::io::duplex(1 << 16);
        let (mut reader, mut writer) = tokio::io::split(client);
        writer.write_all(&[encode(&Hello::current()), send].concat()).await.unwrap();
        writer.shutdown().await.unwrap();
        let mut read = Vec::new();
        let (again, copied) = tokio::join!(serve(served, &daemon), tokio::io::copy(&mut reader, &mut read));
        copied.unwrap();
        again.unwrap();

        let error = ended.expect("the client was never let go").unwrap().expect_err("the connection ended well");
        assert_eq!((error.kind(), error.to_string()), (io::ErrorKind::TimedOut, STALLED.to_owned()));
        let (held, _) = daemon.thread(thread).unwrap().subscribe().unwrap();
        let waiting = held.waiting.iter().filter(|message| message.send_id == Some(send_id)).count();
        let items = held.items.iter().filter(|item| item.send_id == Some(send_id)).count();
        assert_eq!(waiting + items, 1, "{held:?}");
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
