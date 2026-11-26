use crate::daemon::Daemon;
use crate::thread::Thread;
use nullcode_protocol::{ClientMessage, DaemonMessage, Hello, ThreadEvent, decode, encode};
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// How many messages of the threads a client follows may wait for its socket. Beyond that a thread's events back
/// up in its own feed, so a client that cannot keep up falls behind there and is sent a fresh snapshot.
const MESSAGES_IN_FLIGHT: usize = 16;

/// Serves one client over `stream`, whatever carries it, until the client leaves, abruptly or not. A client whose
/// hello names another protocol gets the daemon's hello and nothing more.
pub async fn serve(stream: impl AsyncRead + AsyncWrite, daemon: &Daemon) -> io::Result<()> {
    match exchange(stream, daemon).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => Ok(()),
        result => result,
    }
}

async fn exchange(stream: impl AsyncRead + AsyncWrite, daemon: &Daemon) -> io::Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();

    writer.write_all(&encode(&Hello::current())).await?;
    let Some(line) = lines.next_line().await? else {
        return Ok(());
    };
    if !decode::<Hello>(&line)?.is_compatible() {
        return Ok(());
    }

    let (outbox, mut queue) = mpsc::channel(MESSAGES_IN_FLIGHT);
    // Dropped with the connection, which stops following its threads.
    let mut followed = JoinSet::new();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                let opened = match decode(&line)? {
                    ClientMessage::Start { agent, folder } => daemon.start(agent.as_deref(), &folder).await,
                    ClientMessage::Open { thread: id } => {
                        daemon.thread(id).ok_or_else(|| format!("this daemon has no thread {}", id.0))
                    }
                    ClientMessage::Send { thread: id, text } => {
                        let unknown = || io::Error::new(io::ErrorKind::InvalidData, format!("no thread {}", id.0));
                        daemon.thread(id).ok_or_else(unknown)?.send(text);
                        continue;
                    }
                };
                let answer = match opened {
                    Ok(thread) => {
                        let (snapshot, events) = thread.subscribe();
                        followed.spawn(follow(thread, events, outbox.clone()));
                        DaemonMessage::Opened { thread: snapshot }
                    }
                    Err(reason) => DaemonMessage::Refused { reason },
                };
                writer.write_all(&encode(&answer)).await?;
            }
            Some(message) = queue.recv() => writer.write_all(&encode(&message)).await?,
        }
    }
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
