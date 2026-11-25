use crate::thread::Thread;
use nullcode_protocol::{ClientMessage, DaemonMessage, Hello, decode, encode};
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::error::RecvError;

/// Serves one client over `stream`, whatever carries it, until the client leaves, abruptly or not. A client whose
/// hello names another protocol gets the daemon's hello and nothing more.
pub async fn serve(stream: impl AsyncRead + AsyncWrite, thread: &Thread) -> io::Result<()> {
    match exchange(stream, thread).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => Ok(()),
        result => result,
    }
}

async fn exchange(stream: impl AsyncRead + AsyncWrite, thread: &Thread) -> io::Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();

    writer.write_all(&encode(&Hello::current())).await?;
    let Some(line) = lines.next_line().await? else {
        return Ok(());
    };
    if !decode::<Hello>(&line)?.is_compatible() {
        return Ok(());
    }

    let (snapshot, mut events) = thread.subscribe();
    writer.write_all(&encode(&DaemonMessage::Snapshot { thread: snapshot })).await?;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                match decode(&line)? {
                    ClientMessage::Send { thread: id, text } if id == thread.id() => thread.send(text),
                    ClientMessage::Send { thread: id, .. } => {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("no thread {}", id.0)));
                    }
                }
            }
            event = events.recv() => {
                let message = match event {
                    Ok(event) => DaemonMessage::Event { thread: thread.id(), event },
                    Err(RecvError::Lagged(_)) => {
                        let snapshot;
                        (snapshot, events) = thread.subscribe();
                        DaemonMessage::Snapshot { thread: snapshot }
                    }
                    Err(RecvError::Closed) => return Ok(()),
                };
                writer.write_all(&encode(&message)).await?;
            }
        }
    }
}
