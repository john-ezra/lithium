use super::group::{self, Groups};
use nullcode_protocol::ThreadId;
use serde::Serialize;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStderr, Command};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How long an adapter whose output has ended gets to exit, and to finish its stderr, before it is ended, and how long
/// what it wrote is read after it has exited.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// The most of the end of an adapter's stderr the daemon keeps, to say why the adapter failed.
const STDERR_KEPT: usize = 2048;

type Output = Lines<BufReader<Box<dyn AsyncRead + Send + Unpin>>>;

/// A running Claude adapter, or a stand-in for one: lines of JSON go in, and lines of JSON come out.
pub struct Adapter {
    input: Box<dyn AsyncWrite + Send + Unpin>,
    /// What [`send`](Self::send) has yet to write, which a send dropped partway leaves for the next to write first.
    unsent: Vec<u8>,
    output: Output,
    /// Lines [`written`](Self::written) read ahead, oldest first.
    unread: VecDeque<String>,
    process: Option<Process>,
}

/// An adapter's process, the leader of a process group of its own, and the end of what it has written to its
/// stderr. A task holds the process from the start, and ends its group and reaps it once asked, so that nothing
/// the adapter started, such as `claude` or a tool it runs, outlives it, as [`group`](super::group) says. It is
/// asked once the adapter exits, stops, or is dropped.
struct Process {
    leader: libc::pid_t,
    /// Notes each child of the daemon's that exits, so that the adapter's exit is noticed while its output is still
    /// held open, as by a process it started.
    exits: Signal,
    /// Dropped to ask for the adapter's group to be ended.
    end: Option<oneshot::Sender<Infallible>>,
    /// The task that holds the process, which returns how it exited once it has ended and reaped it.
    reaped: JoinHandle<io::Result<ExitStatus>>,
    /// Whether the adapter had exited by itself before its group was asked to end.
    by_itself: bool,
    stderr: Arc<Mutex<Tail>>,
    reading: Reading,
    /// How the adapter ended, once its group has ended and it has been reaped.
    ended: Option<Ended>,
}

struct Ended {
    by_itself: bool,
    status: io::Result<ExitStatus>,
    /// Until when what the adapter wrote before it ended is read, since a process that left its group could hold
    /// its output open for ever.
    reading_until: Instant,
}

/// The task reading an adapter's stderr, which goes with it, since a process that left the group could hold the
/// stderr open for ever.
struct Reading(JoinHandle<()>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Process {
    /// Returns once the adapter has exited, leaving it unreaped.
    async fn exits(&mut self) {
        while !group::exited(self.leader) {
            if self.exits.recv().await.is_none() {
                return std::future::pending().await;
            }
        }
    }

    /// Returns once the adapter has ended, its group with it, and has been reaped: at once if the group is
    /// already being ended, and else once the adapter exits by itself, if `exited_by` passes first, or else then.
    async fn ended(&mut self, exited_by: Option<Instant>) {
        if self.end.is_some() {
            self.by_itself = match exited_by {
                Some(deadline) => tokio::time::timeout_at(deadline, self.exits()).await.is_ok(),
                None => {
                    self.exits().await;
                    true
                }
            };
            self.end = None;
        }
        let status = (&mut self.reaped).await.unwrap_or_else(|error| Err(io::Error::other(error)));
        self.ended = Some(Ended { by_itself: self.by_itself, status, reading_until: Instant::now() + EXIT_GRACE });
    }
}

impl Drop for Adapter {
    /// Asks for the adapter's group to be ended, and keeps its pipes open, with what it writes read and dropped,
    /// until it has been: a process ending may write as it does, and one whose pipe is closed or full could be
    /// stopped by that before it has ended what it runs.
    fn drop(&mut self) {
        let Some(Process { end, reaped, reading, ended: None, .. }) = self.process.take() else {
            return;
        };
        drop(end);
        let input = std::mem::replace(&mut self.input, Box::new(tokio::io::sink()));
        let mut output = std::mem::replace(&mut self.output, lines(tokio::io::empty()));
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _kept = (input, reading);
                tokio::select! {
                    _ = reaped => {}
                    () = discard(&mut output) => {}
                }
            });
        }
    }
}

/// Reads `output` to its end, dropping what it reads, and then waits for ever.
async fn discard(output: &mut Output) {
    let _ = tokio::io::copy_buf(output.get_mut(), &mut tokio::io::sink()).await;
    std::future::pending().await
}

fn lines(output: impl AsyncRead + Send + Unpin + 'static) -> Output {
    BufReader::new(Box::new(output) as Box<_>).lines()
}

impl Adapter {
    /// Starts `command` as the adapter of `thread`, with its input and output piped to the daemon, in a process
    /// group of its own, which `groups` holds, once any adapter `thread` had before has ended. Its stderr may quote
    /// the conversation, so it never reaches the daemon's: the daemon keeps the end of it, to say why the adapter
    /// failed, and logs only that the adapter wrote there.
    pub(crate) async fn spawn(command: &mut Command, thread: ThreadId, groups: &Groups) -> io::Result<Self> {
        // Made first, so that no exit goes unnoticed.
        let exits = signal(SignalKind::child())?;
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = groups.start(thread, command).await?;
        let leader = child.id().expect("a process just started is unreaped") as libc::pid_t;
        let (Some(input), Some(output), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            unreachable!("all three were asked to be piped");
        };
        let (end, asked) = oneshot::channel();
        let reaped = tokio::spawn(groups.clone().end_when(child, asked));
        let tail = Arc::default();
        let reading = Reading(tokio::spawn(keep_the_end(stderr, thread, Arc::clone(&tail))));
        Ok(Self {
            input: Box::new(input),
            unsent: Vec::new(),
            output: lines(output),
            unread: VecDeque::new(),
            process: Some(Process {
                leader,
                exits,
                end: Some(end),
                reaped,
                by_itself: false,
                stderr: tail,
                reading,
                ended: None,
            }),
        })
    }

    /// An adapter that reads what is written to `input` and writes to `output`, with no process of its own.
    pub fn from_pipes(
        input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
    ) -> Self {
        Self {
            input: Box::new(input),
            unsent: Vec::new(),
            output: lines(output),
            unread: VecDeque::new(),
            process: None,
        }
    }

    /// Writes `message` as one line. It fails if the adapter has stopped reading, as one that has exited has. A
    /// send dropped partway loses nothing: the rest of its line goes ahead of the next one sent.
    pub(crate) async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        self.unsent.extend(serde_json::to_vec(message)?);
        self.unsent.push(b'\n');
        while !self.unsent.is_empty() {
            match self.input.write(&self.unsent).await? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                written => drop(self.unsent.drain(..written)),
            }
        }
        self.input.flush().await
    }

    /// The next line the adapter wrote, or `None` once its output has ended, or once it has exited and what it wrote
    /// before has been read.
    pub(crate) async fn line(&mut self) -> io::Result<Option<String>> {
        loop {
            if let Some(line) = self.unread.pop_front() {
                return Ok(Some(line));
            }
            let Some(process) = &mut self.process else {
                return self.output.next_line().await;
            };
            if let Some(ended) = &process.ended {
                return tokio::time::timeout_at(ended.reading_until, self.output.next_line()).await.unwrap_or(Ok(None));
            }
            // What it writes is still read while it ends.
            tokio::select! {
                line = self.output.next_line() => return line,
                () = process.ended(None) => {}
            }
        }
    }

    /// The next line the adapter wrote, which [`line`](Self::line) still returns, or `None` as `line` would return it.
    pub(crate) async fn peek(&mut self) -> io::Result<Option<&str>> {
        if self.unread.is_empty() {
            let Some(line) = self.line().await? else {
                return Ok(None);
            };
            self.unread.push_back(line);
        }
        Ok(self.unread.front().map(String::as_str))
    }

    /// Passes over the line [`peek`](Self::peek) returned.
    pub(crate) fn skip(&mut self) {
        self.unread.pop_front();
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
    /// then the end of what it wrote to its stderr, if it wrote anything. An adapter that has not exited within a
    /// moment of being asked is ended.
    pub(crate) async fn stopped(&mut self, reported: Option<String>) -> String {
        let Some(process) = &mut self.process else {
            return reported.unwrap_or_else(|| "Claude's adapter stopped before the turn finished.".to_owned());
        };
        let deadline = Instant::now() + EXIT_GRACE;
        if process.ended.is_none() {
            tokio::select! {
                () = process.ended(Some(deadline)) => {}
                () = discard(&mut self.output) => {}
            }
        }
        let ended = process.ended.as_ref().expect("the adapter was just ended");
        let why = reported.unwrap_or_else(|| match (ended.by_itself, &ended.status) {
            (true, Ok(status)) => format!("Claude's adapter stopped ({status}) before the turn finished."),
            (true, Err(error)) => {
                format!("Claude's adapter stopped before the turn finished, and cannot be asked why: {error}")
            }
            (false, _) => "Claude's adapter closed its output before the turn finished.".to_owned(),
        });
        let _ =
            tokio::time::timeout_at(deadline.max(Instant::now() + Duration::from_millis(100)), &mut process.reading.0)
                .await;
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

    /// What was kept, as text, or `None` if that is blank. If what came before was dropped, it is from the first
    /// whole line, or, when none follows, from the first whole character of the one long line.
    fn text(&self) -> Option<String> {
        // The bytes of a character that was cut, all of them continuation bytes.
        let cut =
            if self.cut { self.bytes.iter().take_while(|&&byte| byte & 0b1100_0000 == 0b1000_0000).count() } else { 0 };
        let text = String::from_utf8_lossy(&self.bytes[cut..]);
        let text = match text.split_once('\n') {
            Some((_, rest)) if self.cut && !rest.trim().is_empty() => rest,
            _ => &text,
        };
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A send dropped partway, as the thread drops its wait for Claude to start a turn whenever a message is to be
    /// answered first, loses nothing: the rest of its line goes ahead of the next one sent.
    #[tokio::test]
    async fn a_send_dropped_partway_loses_nothing_and_its_line_goes_first() {
        let (daemon_input, mut input) = tokio::io::duplex(8);
        let (_output, daemon_output) = tokio::io::duplex(8);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output);
        let (first, next) = (json!({"type": "permission_result", "id": 1}), json!({"type": "interrupt"}));

        let cut = tokio::time::timeout(Duration::from_millis(20), adapter.send(&first)).await;
        let reading = tokio::spawn(async move {
            let mut read = String::new();
            input.read_to_string(&mut read).await.unwrap();
            read
        });
        adapter.send(&next).await.unwrap();
        drop(adapter);

        assert!(cut.is_err(), "the first send was not cut short");
        assert_eq!(reading.await.unwrap(), format!("{first}\n{next}\n"));
    }

    fn kept(written: &[u8]) -> Option<String> {
        let mut tail = Tail::default();
        written.chunks(100).for_each(|chunk| tail.push(chunk));
        tail.text()
    }

    /// The end of what was written, from its first whole line when there is one after what was cut, and else the
    /// end of the one long line, from its first whole character.
    #[test]
    fn the_end_of_stderr_is_kept_from_its_first_whole_line_or_else_the_end_of_its_one_long_line() {
        let lines = (0..400).map(|line| format!("line {line}\n")).collect::<String>();
        let text = kept(lines.as_bytes()).unwrap();
        assert!(text.starts_with("line ") && text.ends_with("line 399") && !text.contains("line 0\n"), "{text}");

        let long = format!("{}{}\n", "é".repeat(STDERR_KEPT), "the end");
        let text = kept(long.as_bytes()).expect("nothing was kept of a long line");
        assert!(text.ends_with("éthe end") && !text.starts_with('\u{FFFD}'), "{text}");

        assert_eq!(kept(b"  \n\n"), None);
    }
}
