use crate::daemon::Daemon;
use crate::thread::{ListChange, Thread};
use nullcode_protocol::{ClientMessage, DaemonMessage, DecodeError, Hello, ThreadEvent, ThreadId, decode, encode};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

/// How many messages of the threads and the list a client follows may wait for its socket. Beyond that a thread's
/// events back up in its own feed, and the list's changes in the list's, so a client that cannot keep up falls behind
/// there and is sent a fresh snapshot, or the whole list.
const MESSAGES_IN_FLIGHT: usize = 16;

/// Serves one client over `stream`, whatever carries it, until the client leaves, abruptly or not. A client whose
/// hello names another protocol gets the daemon's hello and nothing more.
pub async fn serve(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    match exchange(stream, daemon).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => Ok(()),
        result => result,
    }
}

async fn exchange(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();

    writer.write_all(&encode(&Hello::current())).await?;
    let Some(line) = lines.next_line().await? else {
        return Ok(());
    };
    if !decode::<Hello>(&line).map_err(|error| unreadable(1, error))?.is_compatible() {
        return Ok(());
    }

    let (outbox, mut queue) = mpsc::channel(MESSAGES_IN_FLIGHT);
    // Dropped with the connection, which stops following its threads.
    let mut followed = JoinSet::new();
    // Each thread the connection follows, by what asks its follower to answer a start of it sent again.
    let mut following = HashMap::new();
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
    // A start sent again of a thread the connection follows, whose answer its follower writes in its place among the
    // thread's events, and which holds the client's next lines as a start under way does, until it is written.
    let mut answering: Option<ThreadId> = None;
    loop {
        tokio::select! {
            started = async { starting.as_mut().expect("polled only while a start is under way").await },
                if starting.is_some() =>
            {
                starting = None;
                let opened = started.unwrap_or_else(|_| Err("the daemon failed in starting the thread".to_owned()));
                match opened_answer(Asked::Start, opened, &mut following, &mut followed, &outbox) {
                    Answer::Now(answer) => writer.write_all(&encode(&*answer)).await?,
                    Answer::Handed(thread) => answering = Some(thread),
                }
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
                        writer.write_all(&encode(&DaemonMessage::Refused { reason })).await?;
                    }
                }
            }
            line = lines.next_line(), if starting.is_none() && deleting.is_none() && answering.is_none() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                number += 1;
                let opened = match decode(&line).map_err(|error| unreadable(number, error))? {
                    ClientMessage::Start { agent, folder, worktree, send_id } => {
                        let daemon = daemon.clone();
                        starting = Some(tokio::spawn(async move {
                            daemon.start(send_id, agent.as_deref(), &folder, worktree.as_ref()).await
                        }));
                        continue;
                    }
                    ClientMessage::Open { thread: id } => {
                        daemon.open_thread(id).ok_or_else(|| format!("this daemon has no thread {}", id.0))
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
                        writer.write_all(&encode(&answer)).await?;
                        continue;
                    }
                    // A client may name a thread another has just deleted, which it has yet to be told of.
                    ClientMessage::Send { thread: id, text, send_id } => {
                        let Some(Err(reason)) = daemon.thread(id).map(|thread| thread.send(text, send_id)) else {
                            continue;
                        };
                        writer.write_all(&encode(&DaemonMessage::NotKept { thread: id, send_id, reason })).await?;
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
                };
                if let Answer::Now(answer) = opened_answer(Asked::Open, opened, &mut following, &mut followed, &outbox) {
                    writer.write_all(&encode(&*answer)).await?;
                }
            }
            Some(message) = queue.recv() => {
                writer.write_all(&encode(&message)).await?;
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
        }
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
    following: &HashMap<ThreadId, mpsc::UnboundedSender<()>>,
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

/// What a client asked for that answers with a thread.
#[derive(Clone, Copy)]
enum Asked {
    Start,
    Open,
}

/// The answer to a start or an open.
enum Answer {
    /// To be written now.
    Now(Box<DaemonMessage>),
    /// Handed to the follower of the thread, a start's sent again, to be written in its place among the thread's events.
    Handed(ThreadId),
}

impl Answer {
    fn now(message: DaemonMessage) -> Self {
        Self::Now(Box::new(message))
    }
}

/// The answer to what the client `asked` that came to `opened`: the thread, which the connection then follows, handing
/// its changes to `outbox`, unless the thread has been deleted since, or why not. The connection follows a thread once:
/// an open of one it follows already is refused, and a start sent again of one is answered by the thread's follower,
/// as the client's copy then begins again.
fn opened_answer(
    asked: Asked,
    opened: Result<Arc<Thread>, String>,
    following: &mut HashMap<ThreadId, mpsc::UnboundedSender<()>>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Answer {
    let thread = match opened {
        Ok(thread) => thread,
        Err(reason) => return Answer::now(DaemonMessage::Refused { reason }),
    };
    let id = thread.id();
    let refused = |why: &str| Answer::now(DaemonMessage::Refused { reason: format!("{why} {}", id.0) });
    if let Some(again) = following.get(&id) {
        return match asked {
            Asked::Open => refused("this connection already follows thread"),
            // A follower ends only once its thread is deleted.
            Asked::Start if again.send(()).is_err() => refused("this daemon has no thread"),
            Asked::Start => Answer::Handed(id),
        };
    }
    match thread.subscribe() {
        Some((snapshot, events)) => {
            let (again, asked_again) = mpsc::unbounded_channel();
            following.insert(id, again);
            followed.spawn(follow(thread, events, asked_again, outbox.clone()));
            Answer::now(DaemonMessage::Opened { thread: snapshot })
        }
        None => refused("this daemon has no thread"),
    }
}

/// Whether `message`, just written, answers a start of `thread` sent again, which its follower writes.
fn answers_again(message: &DaemonMessage, thread: ThreadId) -> bool {
    match message {
        DaemonMessage::Opened { thread: whole } => whole.id == thread,
        // No other refusal passes through the outbox.
        DaemonMessage::Refused { .. } => true,
        _ => false,
    }
}

/// The failure of the client's line `number`, counting its hello as the first, which says where and how it failed
/// but not what it held, since the failure goes to the daemon's log.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {number} is {error}"))
}

/// Hands each change to `thread` to the connection's `outbox`, and a fresh snapshot instead of the changes the
/// connection fell too far behind to receive, until the thread is deleted, which it says last, returning the thread
/// then, as the connection no longer follows it. Each time a start of the thread is sent again, as `asked_again`
/// says, it hands on the answer, the thread as it stands then, in place of what it had yet to hand on, which the answer
/// holds, as a fresh snapshot does.
async fn follow(
    thread: Arc<Thread>,
    mut events: broadcast::Receiver<ThreadEvent>,
    mut asked_again: mpsc::UnboundedReceiver<()>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    let id = thread.id();
    loop {
        let message = tokio::select! {
            Some(()) = asked_again.recv() => match thread.subscribe() {
                Some((snapshot, resubscribed)) => {
                    events = resubscribed;
                    DaemonMessage::Opened { thread: snapshot }
                }
                None => DaemonMessage::Refused { reason: format!("this daemon has no thread {}", id.0) },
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

    /// What a connection fails with goes to the daemon's log, which holds no conversation content, so it says what
    /// kind of line could not be read and where, never what the line held.
    #[tokio::test]
    async fn a_client_line_that_cannot_be_read_is_reported_by_where_and_how_never_by_what_it_holds() {
        let directory = TestDirectory::new();
        let git = crate::git::Git::with_settings("/dev/null");
        let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), Agents::new(), git).unwrap());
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
