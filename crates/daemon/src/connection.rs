use crate::daemon::Daemon;
use crate::terminal::Following;
use crate::thread::Thread;
use nullcode_protocol::{
    ClientMessage, DaemonMessage, DecodeError, Hello, TerminalEvent, ThreadEvent, ThreadId, ThreadSummary, decode,
    encode,
};
use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle, JoinSet};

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
    let mut following = HashSet::new();
    // The terminals the connection follows, by their threads, each with the task that hands on its changes.
    let mut terminals: HashMap<ThreadId, (Arc<Following>, AbortHandle)> = HashMap::new();
    let mut listing = false;
    let mut number = 1;
    // A start under way, which runs on its own, so that a client that leaves cuts nothing short. While one is, the
    // client's next lines wait, so that every answer still comes in the order asked, and what it follows still
    // reaches it.
    let mut starting: Option<JoinHandle<Result<Arc<Thread>, String>>> = None;
    loop {
        tokio::select! {
            started = async { starting.as_mut().expect("polled only while a start is under way").await },
                if starting.is_some() =>
            {
                starting = None;
                let opened = started.unwrap_or_else(|_| Err("the daemon failed in starting the thread".to_owned()));
                let answer = opened_answer(opened, &mut following, &mut followed, &outbox);
                writer.write_all(&encode(&answer)).await?;
            }
            line = lines.next_line(), if starting.is_none() => {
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
                        daemon.open_thread(id).ok_or_else(|| format!("this daemon has no thread {}", id.0))
                    }
                    ClientMessage::List => {
                        let answer = if listing {
                            DaemonMessage::Refused { reason: "this connection already follows the list".to_owned() }
                        } else {
                            listing = true;
                            let (threads, changes) = daemon.list();
                            followed.spawn(follow_list(daemon.clone(), changes, outbox.clone()));
                            daemon.read_heads();
                            DaemonMessage::List { agents: daemon.agents(), threads }
                        };
                        writer.write_all(&encode(&answer)).await?;
                        continue;
                    }
                    ClientMessage::Send { thread: id, text } => {
                        daemon.thread(id).ok_or_else(|| unknown(id))?.send(text);
                        continue;
                    }
                    ClientMessage::Interrupt { thread: id, turn } => {
                        daemon.thread(id).ok_or_else(|| unknown(id))?.interrupt(turn);
                        continue;
                    }
                    ClientMessage::Answer { thread: id, item, answer } => {
                        daemon.thread(id).ok_or_else(|| unknown(id))?.answer(item, answer);
                        continue;
                    }
                    ClientMessage::Look { thread: id } => {
                        daemon.look(id).ok_or_else(|| unknown(id))?;
                        continue;
                    }
                    ClientMessage::Reply { thread: id, item, question, reply } => {
                        daemon.thread(id).ok_or_else(|| unknown(id))?.reply(item, question, reply);
                        continue;
                    }
                    ClientMessage::OpenTerminal { thread: id, size } => {
                        let opened = daemon.open_terminal(id, size).ok_or_else(|| unknown(id))?;
                        if let Some((_, task)) = terminals.remove(&id) {
                            task.abort();
                        }
                        match opened {
                            Ok(terminal) => {
                                let terminal = Arc::new(terminal);
                                let task = followed.spawn(follow_terminal(id, terminal.clone(), outbox.clone()));
                                terminals.insert(id, (terminal, task));
                            }
                            Err(reason) => {
                                let event = TerminalEvent::Failed { reason };
                                writer.write_all(&encode(&DaemonMessage::Terminal { thread: id, event })).await?;
                            }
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
                };
                let answer = opened_answer(opened, &mut following, &mut followed, &outbox);
                writer.write_all(&encode(&answer)).await?;
            }
            Some(message) = queue.recv() => writer.write_all(&encode(&message)).await?,
        }
    }
}

/// The answer to a start or an open that came to `opened`: the thread, which the connection then follows, handing
/// its changes to `outbox`, unless it does already; or why not.
fn opened_answer(
    opened: Result<Arc<Thread>, String>,
    following: &mut HashSet<ThreadId>,
    followed: &mut JoinSet<()>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> DaemonMessage {
    match opened {
        Ok(thread) if following.contains(&thread.id()) => {
            DaemonMessage::Refused { reason: format!("this connection already follows thread {}", thread.id().0) }
        }
        Ok(thread) => {
            following.insert(thread.id());
            let (snapshot, events) = thread.subscribe();
            followed.spawn(follow(thread, events, outbox.clone()));
            DaemonMessage::Opened { thread: snapshot }
        }
        Err(reason) => DaemonMessage::Refused { reason },
    }
}

/// The failure of a client that names a thread the daemon does not have, which only a broken client can do, since
/// a client learns of threads from the daemon.
fn unknown(thread: ThreadId) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("no thread {}", thread.0))
}

/// The failure of the client's line `number`, counting its hello as the first, which says where and how it failed
/// but not what it held, since the failure goes to the daemon's log.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {number} is {error}"))
}

/// Hands each change to `thread` to the connection's `outbox`, and a fresh snapshot instead of the changes the
/// connection fell too far behind to receive.
async fn follow(
    thread: Arc<Thread>,
    mut events: broadcast::Receiver<ThreadEvent>,
    outbox: mpsc::Sender<DaemonMessage>,
) {
    loop {
        let message = match events.recv().await {
            Ok(event) => DaemonMessage::Event { thread: thread.id(), event },
            Err(RecvError::Lagged(_)) => {
                let snapshot;
                (snapshot, events) = thread.subscribe();
                DaemonMessage::Snapshot { thread: snapshot }
            }
            Err(RecvError::Closed) => return,
        };
        if outbox.send(message).await.is_err() {
            return;
        }
    }
}

/// Hands the terminal of `thread`, as it stands, and then each change to it, to the connection's `outbox`, and the
/// terminal as it stands again instead of the changes the connection fell too far behind to receive, until it ends.
async fn follow_terminal(thread: ThreadId, terminal: Arc<Following>, outbox: mpsc::Sender<DaemonMessage>) {
    let (mut event, mut events) = terminal.watch();
    loop {
        let ended = event == TerminalEvent::Ended;
        if outbox.send(DaemonMessage::Terminal { thread, event }).await.is_err() || ended {
            return;
        }
        event = match events.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(_)) => {
                let now;
                (now, events) = terminal.watch();
                now
            }
            Err(RecvError::Closed) => return,
        };
    }
}

/// Hands each change to the daemon's list to the connection's `outbox`, and the whole list instead of the changes the
/// connection fell too far behind to receive.
async fn follow_list(
    daemon: Arc<Daemon>,
    mut changes: broadcast::Receiver<ThreadSummary>,
    outbox: mpsc::Sender<DaemonMessage>,
) {
    loop {
        let message = match changes.recv().await {
            Ok(thread) => DaemonMessage::Listed { thread },
            Err(RecvError::Lagged(_)) => {
                let threads;
                (threads, changes) = daemon.list();
                DaemonMessage::List { agents: daemon.agents(), threads }
            }
            Err(RecvError::Closed) => return,
        };
        if outbox.send(message).await.is_err() {
            return;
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
