use crate::daemon::Daemon;
use crate::thread::{ListChange, Thread};
use nullcode_protocol::{ClientMessage, DaemonMessage, DecodeError, Hello, ThreadEvent, ThreadId, decode, encode};
use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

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
    let mut listing = false;
    let mut number = 1;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                number += 1;
                let opened = match decode(&line).map_err(|error| unreadable(number, error))? {
                    ClientMessage::Start { agent, folder } => daemon.start(agent.as_deref(), &folder).await,
                    ClientMessage::Open { thread: id } => {
                        daemon.thread(id).ok_or_else(|| format!("this daemon has no thread {}", id.0))
                    }
                    ClientMessage::List => {
                        let answer = if listing {
                            DaemonMessage::Refused { reason: "this connection already follows the list".to_owned() }
                        } else {
                            listing = true;
                            let (threads, changes) = daemon.list();
                            followed.spawn(follow_list(daemon.clone(), changes, outbox.clone()));
                            DaemonMessage::List { agents: daemon.agents(), threads }
                        };
                        writer.write_all(&encode(&answer)).await?;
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
                        let answer = match daemon.delete(thread).await {
                            Ok(()) => DaemonMessage::Deleted { thread },
                            Err(reason) => DaemonMessage::Refused { reason },
                        };
                        writer.write_all(&encode(&answer)).await?;
                        continue;
                    }
                    ClientMessage::Reply { thread: id, item, question, reply } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.reply(item, question, reply);
                        }
                        continue;
                    }
                };
                let answer = match opened {
                    Ok(thread) if following.contains(&thread.id()) => DaemonMessage::Refused {
                        reason: format!("this connection already follows thread {}", thread.id().0),
                    },
                    Ok(thread) => match thread.subscribe() {
                        Some((snapshot, events)) => {
                            following.insert(thread.id());
                            followed.spawn(follow(thread, events, outbox.clone()));
                            DaemonMessage::Opened { thread: snapshot }
                        }
                        None => DaemonMessage::Refused { reason: format!("this daemon has no thread {}", thread.id().0) },
                    },
                    Err(reason) => DaemonMessage::Refused { reason },
                };
                writer.write_all(&encode(&answer)).await?;
            }
            Some(message) = queue.recv() => writer.write_all(&encode(&message)).await?,
            Some(done) = followed.join_next(), if !followed.is_empty() => {
                if let Ok(Some(gone)) = done {
                    following.remove(&gone);
                }
            }
        }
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

/// Hands each change to the daemon's list to the connection's `outbox`, and the whole list instead of the changes the
/// connection fell too far behind to receive.
async fn follow_list(
    daemon: Arc<Daemon>,
    mut changes: broadcast::Receiver<ListChange>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    loop {
        let message = match changes.recv().await {
            Ok(ListChange::Listed(thread)) => DaemonMessage::Listed { thread },
            Ok(ListChange::Unlisted(thread)) => DaemonMessage::Unlisted { thread },
            Err(RecvError::Lagged(_)) => {
                let threads;
                (threads, changes) = daemon.list();
                DaemonMessage::List { agents: daemon.agents(), threads }
            }
            Err(RecvError::Closed) => return None,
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
        let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), Agents::new()).unwrap());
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
