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

/// An adapter's process, the leader of a process group of its own, and the end of what it has written to its
/// stderr. The group is ended when the adapter stops or is dropped, so that nothing the adapter started, such as
/// `claude` or a tool it runs, outlives it, unless it has left the group.
struct Process {
    child: Child,
    /// The adapter's own id, which is the group's.
    group: libc::pid_t,
    stderr: Arc<Mutex<Tail>>,
    reading: JoinHandle<()>,
}

impl Process {
    /// Kills every process left in the adapter's group.
    fn end_group(&self) {
        // SAFETY: kill takes two integers and touches no memory. It is called before the adapter is reaped, while
        // the group's id is surely the adapter's, or just after, when the id stays taken while any process of the
        // group is left, and the system hands out ids in turn, so one freed a moment before is not yet reused.
        unsafe { libc::kill(-self.group, libc::SIGKILL) };
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Once reaped, the adapter's group was ended as it was.
        if self.child.id().is_some() {
            self.end_group();
        }
        // A process that left the group could hold the adapter's stderr open.
        self.reading.abort();
    }
}

impl Adapter {
    /// Starts `command` as the adapter of `thread`, with its input and output piped to the daemon. Its stderr may
    /// quote the conversation, so it never reaches the daemon's: the daemon keeps the end of it, to say why the
    /// adapter failed, and logs only that the adapter wrote there.
    pub(crate) fn spawn(command: &mut Command, thread: ThreadId) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()?;
        let group = child.id().expect("a process just started is unreaped") as libc::pid_t;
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
            process: Some(Process { child, group, stderr: tail, reading }),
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
        if exited.is_ok() {
            process.end_group();
        }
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
