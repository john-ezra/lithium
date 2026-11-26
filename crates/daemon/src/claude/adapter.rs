use super::group::{self, Groups};
use nullcode_protocol::ThreadId;
use serde::Serialize;
use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStderr, Command};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How long an adapter whose output has ended gets to exit, and to finish its stderr, before it is ended, and how long
/// what it wrote is read after it has exited.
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

/// An adapter's process, the leader of a process group of its own, and the end of what it has written to its
/// stderr. The group is ended when the adapter exits, stops, or is dropped, so that nothing the adapter started,
/// such as `claude` or a tool it runs, outlives it, as [`group`](super::group) says.
struct Process {
    /// `None` once handed to its ending.
    child: Option<Child>,
    /// The adapter's own id, which is the group's.
    leader: libc::pid_t,
    groups: Groups,
    /// Notes each child of the daemon's that exits, so that the adapter's exit is noticed while its output is still
    /// held open, as by a process it started.
    exits: Signal,
    stderr: Arc<Mutex<Tail>>,
    reading: JoinHandle<()>,
    /// How the adapter ended, once its group has been ended and it has been reaped.
    ended: Option<Ended>,
}

struct Ended {
    /// Whether the adapter had exited by itself before its group was ended.
    by_itself: bool,
    status: io::Result<ExitStatus>,
    /// Until when what the adapter wrote before it ended is read, since a process that left its group could hold
    /// its output open for ever.
    reading_until: Instant,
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

    /// Ends the adapter's group, and reaps the adapter.
    async fn end(&mut self, by_itself: bool) {
        let child = self.child.as_mut().expect("an adapter is ended once");
        let status = self.groups.end_and_reap(child).await;
        self.child = None;
        self.ended = Some(Ended { by_itself, status, reading_until: Instant::now() + EXIT_GRACE });
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            self.groups.end_later(child);
        }
        // A process that left the group could hold the adapter's stderr open.
        self.reading.abort();
    }
}

impl Adapter {
    /// Starts `command` as the adapter of `thread`, with its input and output piped to the daemon, in a process
    /// group of its own, which `groups` holds. Its stderr may quote the conversation, so it never reaches the
    /// daemon's: the daemon keeps the end of it, to say why the adapter failed, and logs only that the adapter wrote
    /// there.
    pub(crate) fn spawn(command: &mut Command, thread: ThreadId, groups: &Groups) -> io::Result<Self> {
        // Made first, so that no exit goes unnoticed.
        let exits = signal(SignalKind::child())?;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()?;
        let leader = child.id().expect("a process just started is unreaped") as libc::pid_t;
        groups.started(leader);
        let (Some(input), Some(output), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            unreachable!("all three were asked to be piped");
        };
        let tail = Arc::default();
        let reading = tokio::spawn(keep_the_end(stderr, thread, Arc::clone(&tail)));
        let groups = groups.clone();
        Ok(Self {
            input: Box::new(input),
            output: BufReader::new(Box::new(output) as Box<_>).lines(),
            unread: VecDeque::new(),
            process: Some(Process { child: Some(child), leader, groups, exits, stderr: tail, reading, ended: None }),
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
            tokio::select! {
                line = self.output.next_line() => return line,
                () = process.exits() => process.end(true).await,
            }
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
    /// then the end of what it wrote to its stderr, if it wrote anything. An adapter that has not exited within a
    /// moment of being asked is ended.
    pub(crate) async fn stopped(&mut self, reported: Option<String>) -> String {
        let Some(process) = &mut self.process else {
            return reported.unwrap_or_else(|| "Claude's adapter stopped before the turn finished.".to_owned());
        };
        let deadline = Instant::now() + EXIT_GRACE;
        if process.ended.is_none() {
            let by_itself = tokio::time::timeout_at(deadline, process.exits()).await.is_ok();
            process.end(by_itself).await;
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
            tokio::time::timeout_at(deadline.max(Instant::now() + Duration::from_millis(100)), &mut process.reading)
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
