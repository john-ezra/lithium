use serde::Serialize;
use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::task::Poll;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, Command};

/// How long an adapter whose output has ended gets to exit before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// A running Claude adapter, or a stand-in for one: lines of JSON go in, and lines of JSON come out.
pub struct Adapter {
    input: Box<dyn AsyncWrite + Send + Unpin>,
    output: Lines<BufReader<Box<dyn AsyncRead + Send + Unpin>>>,
    /// Lines [`written`](Self::written) read ahead, oldest first.
    unread: VecDeque<String>,
    /// Killed when the adapter is dropped.
    process: Option<Child>,
}

impl Adapter {
    /// Starts `command` as the adapter, with its input and output piped to the daemon. Its stderr is the daemon's,
    /// where the adapter itself writes nothing, so that what Node reports of a fatal error still reaches the
    /// daemon's log.
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut process =
            command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).kill_on_drop(true).spawn()?;
        let (Some(input), Some(output)) = (process.stdin.take(), process.stdout.take()) else {
            unreachable!("both were asked to be piped");
        };
        Ok(Self {
            input: Box::new(input),
            output: BufReader::new(Box::new(output) as Box<_>).lines(),
            unread: VecDeque::new(),
            process: Some(process),
        })
    }

    /// An adapter that reads what is written to `input` and writes to `output`, with no process of its own.
    pub fn from_pipes(
        input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
    ) -> Self {
        Self {
            input: Box::new(input),
            output: BufReader::new(Box::new(output) as Box<_>).lines(),
            unread: VecDeque::new(),
            process: None,
        }
    }

    /// Writes `message` as one line. It fails if the adapter has stopped reading, as one that has exited has.
    pub(crate) async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.input.write_all(&line).await?;
        self.input.flush().await
    }

    /// The next line the adapter wrote, or `None` once its output has ended.
    pub(crate) async fn line(&mut self) -> io::Result<Option<String>> {
        match self.unread.pop_front() {
            Some(line) => Ok(Some(line)),
            None => self.output.next_line().await,
        }
    }

    /// The lines the adapter has written that [`line`](Self::line) has not yet returned, read without waiting for
    /// more, or `None` if its output has ended after them. `line` still returns each.
    pub(crate) async fn written(&mut self) -> Option<impl Iterator<Item = &str>> {
        loop {
            let ready = std::future::poll_fn(|context| {
                Poll::Ready(match Pin::new(&mut self.output).poll_next_line(context) {
                    Poll::Ready(line) => Some(line),
                    Poll::Pending => None,
                })
            });
            match ready.await {
                None => return Some(self.unread.iter().map(String::as_str)),
                Some(Ok(Some(line))) => self.unread.push_back(line),
                Some(Ok(None) | Err(_)) => return None,
            }
        }
    }

    /// Why the adapter's output ended, in words for the user, once it has.
    pub(crate) async fn ended(&mut self) -> String {
        let Some(process) = &mut self.process else {
            return "Claude's adapter stopped before the turn finished.".to_owned();
        };
        match tokio::time::timeout(EXIT_GRACE, process.wait()).await {
            Ok(Ok(status)) => {
                format!("Claude's adapter stopped ({status}) before the turn finished.")
            }
            Ok(Err(error)) => {
                format!("Claude's adapter stopped before the turn finished, and cannot be asked why: {error}")
            }
            Err(_) => "Claude's adapter closed its output before the turn finished.".to_owned(),
        }
    }
}
