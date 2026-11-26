use nullcode_protocol::ThreadId;
use serde::Serialize;
use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStderr, Command};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How long an adapter whose output has ended gets to exit, and to finish its stderr, before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// The most of the end of an adapter's stderr the daemon keeps, to say why the adapter failed.
const STDERR_KEPT: usize = 2048;

/// A running Claude adapter, or a stand-in for one: lines of JSON go in, and lines of JSON come out.
pub struct Adapter {
    input: Box<dyn AsyncWrite + Send + Unpin>,
    output: Lines<BufReader<Box<dyn AsyncRead + Send + Unpin>>>,
    /// Lines [`written`](Self::written) read ahead, oldest first.
    unread: VecDeque<String>,
    process: Option<Process>,
}

/// An adapter's process, killed when the adapter is dropped, and the end of what it has written to its stderr.
struct Process {
    child: Child,
    stderr: Arc<Mutex<Tail>>,
    reading: JoinHandle<()>,
}

impl Drop for Process {
    fn drop(&mut self) {
        // A process the adapter started could hold its stderr open after the adapter is killed.
        self.reading.abort();
    }
}

impl Adapter {
    /// Starts `command` as the adapter of `thread`, with its input and output piped to the daemon. Its stderr may
    /// quote the conversation, so it never reaches the daemon's: the daemon keeps the end of it, to say why the
    /// adapter failed, and logs only that the adapter wrote there.
    pub(crate) fn spawn(command: &mut Command, thread: ThreadId) -> io::Result<Self> {
        let mut child =
            command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn()?;
        let (Some(input), Some(output), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            unreachable!("all three were asked to be piped");
        };
        let tail = Arc::default();
        let reading = tokio::spawn(keep_the_end(stderr, thread, Arc::clone(&tail)));
        Ok(Self {
            input: Box::new(input),
            output: BufReader::new(Box::new(output) as Box<_>).lines(),
            unread: VecDeque::new(),
            process: Some(Process { child, stderr: tail, reading }),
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

    /// Why the adapter stopped, in words for the user: `reported`, the reason it gave, or else what its exit says,
    /// then the end of what it wrote to its stderr, if it wrote anything.
    pub(crate) async fn stopped(&mut self, reported: Option<String>) -> String {
        let Some(process) = &mut self.process else {
            return reported.unwrap_or_else(|| "Claude's adapter stopped before the turn finished.".to_owned());
        };
        let deadline = Instant::now() + EXIT_GRACE;
        let exited = tokio::time::timeout_at(deadline, process.child.wait()).await;
        let why = reported.unwrap_or_else(|| match exited {
            Ok(Ok(status)) => format!("Claude's adapter stopped ({status}) before the turn finished."),
            Ok(Err(error)) => {
                format!("Claude's adapter stopped before the turn finished, and cannot be asked why: {error}")
            }
            Err(_) => "Claude's adapter closed its output before the turn finished.".to_owned(),
        });
        let _ = tokio::time::timeout_at(deadline, &mut process.reading).await;
        match process.stderr.lock().expect("the tail is only ever appended to").text() {
            Some(tail) => format!("{why} The end of what it wrote to stderr:\n{tail}"),
            None => why,
        }
    }
}

/// Reads `stderr`, the stderr of the adapter of `thread`, to its end, keeping the end of it in `tail`.
async fn keep_the_end(mut stderr: ChildStderr, thread: ThreadId, tail: Arc<Mutex<Tail>>) {
    let mut chunk = vec![0; 4096];
    let mut noted = false;
    while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
        if !noted {
            eprintln!(
                "nullcoded: Claude's adapter for thread {} wrote to its stderr, which is left out of the log",
                thread.0
            );
            noted = true;
        }
        tail.lock().expect("the tail is only ever appended to").push(&chunk[..read]);
    }
}

/// The end of what an adapter wrote to its stderr, at most [`STDERR_KEPT`] bytes of it.
#[derive(Default)]
struct Tail {
    bytes: Vec<u8>,
    /// Whether what came before was dropped.
    cut: bool,
}

impl Tail {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > STDERR_KEPT {
            self.bytes.drain(..self.bytes.len() - STDERR_KEPT);
            self.cut = true;
        }
    }

    /// What was kept, as text, from its first whole line if what came before was dropped, or `None` if that is
    /// blank.
    fn text(&self) -> Option<String> {
        let text = String::from_utf8_lossy(&self.bytes);
        let text = if self.cut { text.split_once('\n').map_or(&*text, |(_, rest)| rest) } else { &text };
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}
