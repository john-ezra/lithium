//! A provider's own program, or Null Code's adapter for one, run as a child of the daemon in a process group of its
//! own: lines of JSON go to it through one pipe and come back through another, and the end of its stderr is kept.
//! Every provider that runs a program runs it through this, naming the program as it should be logged.

pub(crate) mod group;

use group::Groups;
use nullcode_protocol::ThreadId;
use serde_json::Value;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::io;
use std::pin::pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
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

/// How long a program has to answer a request whose answer it owes the daemon at once, such as one that begins a
/// session with it or hands it a message, before the daemon gives up and stops the program. The time counts from
/// when the request is sent, whether it goes in writing the request or in waiting for the answer. Such an answer
/// comes before any of the model's work: Codex gives each within tens of milliseconds in its recordings, and does not
/// wait for the user's MCP servers to give it, reporting one as starting before it answers `thread/start` or
/// `thread/resume` and as ready only after it has answered `turn/start`.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(60);

/// An answer a program owes the daemon at once, to a request [`Adapter::ask`] sent it, due [`ANSWER_WITHIN`] after.
pub(crate) struct Owed {
    due: Instant,
    /// How much will have been written to the program, in bytes from the start, once the request has been written.
    whole: u64,
}

impl Owed {
    /// What `waiting` comes to, or `None` if the answer falls due first.
    async fn by_due<T>(&self, waiting: impl Future<Output = T>) -> Option<T> {
        // A read is ready at once for as long as the adapter writes faster than it is read, so the time is not left
        // to the read to check.
        if Instant::now() >= self.due {
            return None;
        }
        tokio::time::timeout_at(self.due, waiting).await.ok()
    }
}

/// Why a request was not written whole, as [`Adapter::give`] says.
pub(crate) enum Ungiven {
    /// The adapter stopped reading, closed its output, or exited first.
    Ended,
    /// The answer to it fell due first.
    Late,
}

/// What an adapter wrote next, as [`Adapter::awaiting`] reads it.
pub(crate) enum Awaited {
    Line(String),
    /// The output has ended, or can no longer be read.
    Ended,
    /// The answer owed was due, and did not come by then.
    Late,
}

/// What an adapter writes, read a line at a time.
struct Output {
    reader: BufReader<Box<dyn AsyncRead + Send + Unpin>>,
    /// The line being read, as much of it as has been taken from `reader`.
    partial: Vec<u8>,
}

impl Output {
    fn new(output: impl AsyncRead + Send + Unpin + 'static) -> Self {
        Self { reader: BufReader::new(Box::new(output)), partial: Vec::new() }
    }

    /// The next line that is UTF-8, without its line ending, or `None` once the output has ended. A line the output
    /// ends in the middle of was cut short, as by the program stopping as it wrote it, so it is not read, and the
    /// output has ended there. A line that is not UTF-8 is passed over, and the log says only that `named` wrote one.
    /// Dropped before it returns, it has lost nothing.
    async fn next_line(&mut self, named: &str) -> io::Result<Option<String>> {
        loop {
            self.reader.read_until(b'\n', &mut self.partial).await?;
            if self.partial.last() != Some(&b'\n') {
                if !self.partial.is_empty() {
                    eprintln!("nullcoded: the output of {named} ended partway through a line");
                    self.partial.clear();
                }
                return Ok(None);
            }
            let mut line = std::mem::take(&mut self.partial);
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            match String::from_utf8(line) {
                Ok(line) => return Ok(Some(line)),
                Err(_) => eprintln!("nullcoded: {named} wrote a line that is not UTF-8"),
            }
        }
    }
}

/// A running adapter, such as Claude's or Codex's app-server, or a stand-in for one: lines of JSON go in, and lines
/// of JSON come out.
pub struct Adapter {
    /// The adapter as the log and the user are told of it, such as "Claude's adapter".
    named: &'static str,
    input: Input,
    output: Output,
    /// Lines read ahead, as by [`written`](Self::written), oldest first.
    unread: VecDeque<String>,
    process: Option<Process>,
}

/// What goes to an adapter. Lines sent are written while the adapter is read, so that sending never waits on the
/// adapter, which may be writing more than its output holds while it is not reading.
struct Input {
    pipe: Box<dyn AsyncWrite + Send + Unpin>,
    /// What has been sent and not yet written, in the order sent.
    unsent: Vec<u8>,
    /// Whether what was written has yet to be flushed.
    unflushed: bool,
    /// Whether writing failed, as it does once the adapter has stopped reading, after which nothing is written.
    broken: bool,
    /// How much has been written, in bytes from the start.
    written: u64,
}

impl Input {
    fn new(pipe: impl AsyncWrite + Send + Unpin + 'static) -> Self {
        Self { pipe: Box::new(pipe), unsent: Vec::new(), unflushed: false, broken: false, written: 0 }
    }

    /// Writes some of what has been sent, or flushes what was written, and returns; or, with nothing to do, never
    /// returns. Dropped before it returns, it has written nothing.
    async fn write_some(&mut self) {
        if self.broken || (self.unsent.is_empty() && !self.unflushed) {
            return std::future::pending().await;
        }
        let written = if self.unsent.is_empty() {
            self.pipe.flush().await.map(|()| self.unflushed = false)
        } else {
            match self.pipe.write(&self.unsent).await {
                Ok(0) => Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => {
                    self.unsent.drain(..written);
                    self.written += written as u64;
                    self.unflushed = true;
                    Ok(())
                }
                Err(error) => Err(error),
            }
        };
        self.broken = written.is_err();
    }
}

/// Returns once `process` has ended, as [`Process::ended`] says, or, if there is none, never.
async fn ending(process: &mut Option<Process>) {
    match process {
        Some(process) => process.ended(None).await,
        None => std::future::pending().await,
    }
}

/// An adapter's process, the leader of a process group of its own, and the end of what it has written to its
/// stderr. A task holds the process from the start, and ends its group and reaps it once asked, so that nothing
/// the adapter started, such as `claude` or a tool it runs, outlives it, as [`group`] says. It is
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
    /// Whether the adapter has exited, as its process says. Its pipes cannot say: a program the daemon starts holds a
    /// copy of every descriptor the daemon has until it runs, so one started while the adapter was being started holds
    /// the adapter's own ends of its pipes, which keeps them open after the adapter has gone.
    fn has_exited(&self) -> bool {
        self.ended.is_some() || group::exited(self.leader)
    }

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
        let input = std::mem::replace(&mut self.input.pipe, Box::new(tokio::io::sink()));
        let mut output = std::mem::replace(&mut self.output, Output::new(tokio::io::empty()));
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
    let _ = tokio::io::copy_buf(&mut output.reader, &mut tokio::io::sink()).await;
    std::future::pending().await
}

impl Adapter {
    /// Starts `command` as the adapter of `thread`, named as `named`, such as "Claude's adapter", with its input and
    /// output piped to the daemon, in a process group of its own, which `groups` holds, once any adapter `thread` had
    /// before has ended, or for no thread, beside any number of others. Its stderr may quote the conversation, so it
    /// never reaches the daemon's: the daemon keeps the end of it, to say why the adapter failed, and logs only that
    /// the adapter wrote there. It holds `held` until the adapter's group has ended and the adapter has been reaped,
    /// or the daemon's runtime has ended, whichever comes first, so that what `held` stands for lives exactly as long
    /// as the program.
    pub(crate) async fn spawn(
        command: &mut Command,
        named: &'static str,
        thread: Option<ThreadId>,
        groups: &Groups,
        held: impl Send + 'static,
    ) -> io::Result<Self> {
        // Made first, so that no exit goes unnoticed.
        let exits = signal(SignalKind::child())?;
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut started = match thread {
            Some(thread) => groups.start(thread, named, command).await?,
            None => groups.start_alone(named, command)?,
        };
        let leader = started.pid();
        let (Some(input), Some(output), Some(stderr)) = started.pipes() else {
            unreachable!("all three were asked to be piped");
        };
        let (end, asked) = oneshot::channel();
        let ending = started.end_when(asked);
        let reaped = tokio::spawn(async move {
            let _held = held;
            ending.await
        });
        let tail = Arc::default();
        let reading = Reading(tokio::spawn(keep_the_end(stderr, named, thread, Arc::clone(&tail))));
        Ok(Self {
            named,
            input: Input::new(input),
            output: Output::new(output),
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

    /// An adapter named as `named` that reads what is written to `input` and writes to `output`, with no process of
    /// its own.
    pub fn from_pipes(
        input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
        named: &'static str,
    ) -> Self {
        Self { named, input: Input::new(input), output: Output::new(output), unread: VecDeque::new(), process: None }
    }

    /// Sends `message` as one line, which is written, after the lines sent before it, while the adapter is read, or
    /// as [`write_out`](Self::write_out) waits for it to be. Sending never waits on the adapter.
    pub(crate) fn send(&mut self, message: &Value) {
        self.input.unsent.extend(message.to_string().into_bytes());
        self.input.unsent.push(b'\n');
    }

    /// Returns once everything sent has been written whole, reading meanwhile what the adapter writes, which
    /// [`line`](Self::line) still returns, and passing over a line that is not UTF-8. It fails if the adapter stops
    /// reading, closes its output, or exits first. Whatever is still to be flushed is flushed as the adapter is read.
    pub(crate) async fn write_out(&mut self) -> io::Result<()> {
        self.written_until(|input| input.unsent.is_empty()).await
    }

    /// Returns once the request whose answer is `owed` has been written whole, as [`write_out`](Self::write_out)
    /// writes what was sent, or fails, as [`Ungiven`] says, if the adapter ends first or the answer falls due first.
    pub(crate) async fn give(&mut self, owed: &Owed) -> Result<(), Ungiven> {
        let whole = owed.whole;
        match owed.by_due(self.written_until(|input| input.written >= whole)).await {
            Some(Ok(())) => Ok(()),
            Some(Err(_)) => Err(Ungiven::Ended),
            None => Err(Ungiven::Late),
        }
    }

    /// Returns once `written` says enough of what was sent has been written, as [`write_out`](Self::write_out) says.
    async fn written_until(&mut self, written: impl Fn(&Input) -> bool) -> io::Result<()> {
        loop {
            // Written whole, it may have been taken, whatever becomes of the adapter now.
            if written(&self.input) {
                return Ok(());
            }
            if self.input.broken || self.process.as_ref().is_some_and(Process::has_exited) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            match self.step().await.transpose()? {
                Some(Some(line)) => self.unread.push_back(line),
                Some(None) => return Err(io::ErrorKind::UnexpectedEof.into()),
                None => {}
            }
        }
    }

    /// Reads the next line while writing some of what was sent, or noting that the adapter has ended, and returns the
    /// line, or `None` if what came first was not one. Dropped before it returns, it has lost nothing.
    async fn step(&mut self) -> Option<io::Result<Option<String>>> {
        tokio::select! {
            line = self.output.next_line(self.named) => return Some(line),
            () = self.input.write_some() => {}
            () = ending(&mut self.process) => {}
        }
        None
    }

    /// The next line the adapter wrote, read ahead or not, or `None` once its output has ended, in the middle of a
    /// line or not, or once it has exited and what it wrote before has been read. A line that is not UTF-8 is passed
    /// over, and only the log says so.
    pub(crate) async fn line(&mut self) -> io::Result<Option<String>> {
        loop {
            if let Some(line) = self.unread.pop_front() {
                return Ok(Some(line));
            }
            if let Some(ended) = self.process.as_ref().and_then(|process| process.ended.as_ref()) {
                let reading = self.output.next_line(self.named);
                return tokio::time::timeout_at(ended.reading_until, reading).await.unwrap_or(Ok(None));
            }
            // What it writes is still read while it ends, and what it is sent is written while it is read.
            if let Some(line) = self.step().await {
                return line;
            }
        }
    }

    /// Sends `request`, to which the program owes an answer at once, and returns the answer owed, due within
    /// [`ANSWER_WITHIN`].
    pub(crate) fn ask(&mut self, request: &Value) -> Owed {
        self.send(request);
        let whole = self.input.written + self.input.unsent.len() as u64;
        Owed { due: Instant::now() + ANSWER_WITHIN, whole }
    }

    /// The next line the adapter writes, as [`line`](Self::line) reads it, writing meanwhile what was sent; or, while
    /// it owes the daemon the answer `owed`, [`Awaited::Late`] once that is due. Dropped before it returns, it has lost
    /// nothing.
    pub(crate) async fn awaiting(&mut self, owed: Option<&Owed>) -> Awaited {
        let reading = async {
            match self.line().await {
                Ok(Some(line)) => Awaited::Line(line),
                Ok(None) | Err(_) => Awaited::Ended,
            }
        };
        match owed {
            Some(owed) => owed.by_due(reading).await.unwrap_or(Awaited::Late),
            None => reading.await,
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
    /// more, or `None` if its output has ended after them. `line` still returns each. A line that is not UTF-8 is
    /// passed over.
    pub(crate) async fn written(&mut self) -> Option<impl Iterator<Item = &str>> {
        loop {
            let ready = std::future::poll_fn(|context| {
                Poll::Ready(match pin!(self.output.next_line(self.named)).poll(context) {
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
        let named = self.named;
        let Some(process) = &mut self.process else {
            return reported.unwrap_or_else(|| format!("{named} stopped before the turn finished."));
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
            (true, Ok(status)) => format!("{named} stopped ({status}) before the turn finished."),
            (true, Err(error)) => format!("{named} stopped before the turn finished, and cannot be asked why: {error}"),
            (false, _) => format!("{named} closed its output before the turn finished."),
        });
        let _ =
            tokio::time::timeout_at(deadline.max(Instant::now() + Duration::from_millis(100)), &mut process.reading.0)
                .await;
        match process.stderr.lock().expect("the tail is only ever appended to").text() {
            Some(tail) => format!("{why}{STDERR_FOLLOWS}{tail}"),
            None => why,
        }
    }
}

/// What [`Adapter::stopped`] puts between why an adapter stopped and the end of what it wrote to its stderr.
const STDERR_FOLLOWS: &str = " The end of what it wrote to stderr:\n";

/// Whether `failed`, why a turn failed, holds the end of what an adapter wrote to its stderr, as
/// [`Adapter::stopped`] says it.
pub(crate) fn holds_stderr(failed: &str) -> bool {
    failed.contains(STDERR_FOLLOWS)
}

/// Reads `stderr`, the stderr of the adapter of `thread`, if it is a thread's, named in the log as `named`, to its
/// end, keeping the end of it in `tail`.
async fn keep_the_end(mut stderr: ChildStderr, named: &str, thread: Option<ThreadId>, tail: Arc<Mutex<Tail>>) {
    let mut chunk = vec![0; 4096];
    let mut noted = false;
    let whose = thread.map(|thread| format!(" for thread {}", thread.0)).unwrap_or_default();
    while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
        if !noted {
            eprintln!("nullcoded: {named}{whose} wrote to its stderr, which is left out of the log");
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
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Context;

    /// What a stand-in program writes: `writes[n]`, byte for byte, once it has been sent its `n`th request, a line
    /// with an id and a method, and then nothing more, closing its output once it has written them all if `closing`.
    pub(crate) struct Script {
        pub(crate) writes: Vec<Vec<u8>>,
        pub(crate) closing: bool,
    }

    /// Starts stand-in programs named as `named`, each playing the next of `scripts`, noting in `sent` the lines each
    /// is sent, and counting in `let_go` each that the daemon has let go, by closing its input.
    pub(crate) fn playing(
        named: &'static str,
        scripts: Vec<Script>,
        sent: Arc<Mutex<Vec<Vec<String>>>>,
        let_go: Arc<AtomicUsize>,
    ) -> impl Fn() -> io::Result<Adapter> + Send + Sync + 'static {
        let scripts = Mutex::new(VecDeque::from(scripts));
        move || {
            let Some(Script { writes, closing }) = scripts.lock().unwrap().pop_front() else {
                return Err(io::Error::other("the test has no more programs to start"));
            };
            let (daemon_input, input) = tokio::io::duplex(1 << 16);
            let (output, daemon_output) = tokio::io::duplex(1 << 16);
            let (sent, let_go) = (Arc::clone(&sent), Arc::clone(&let_go));
            tokio::spawn(async move {
                let process = {
                    let mut sent = sent.lock().unwrap();
                    sent.push(Vec::new());
                    sent.len() - 1
                };
                let (mut output, mut writes) = (Some(output), writes.into_iter());
                let mut lines = BufReader::new(input).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let request = line.contains(r#""id":"#) && line.contains(r#""method":"#);
                    sent.lock().unwrap()[process].push(line);
                    if !request {
                        continue;
                    }
                    if let (Some(written), Some(pipe)) = (writes.next(), &mut output) {
                        let _ = pipe.write_all(&written).await;
                        if closing && writes.len() == 0 {
                            output = None;
                        }
                    }
                }
                let_go.fetch_add(1, Ordering::SeqCst);
            });
            Ok(Adapter::from_pipes(daemon_input, daemon_output, named))
        }
    }

    /// A message longer than the pipe [`deaf_after`] reads through holds.
    pub(crate) const LONGER_THAN_THE_PIPE: &str =
        "A message longer than the sixty-four bytes the pipe to the program holds, so it goes out a part at a time.";

    /// Starts stand-in programs named as `named`, each read through a pipe that holds 64 bytes, that answer each
    /// request they read, a line with an id and a method, with the next of `writes`, and once they have none left, read
    /// nothing more, though they hold their pipes open; `let_go` counts each the daemon has let go, by dropping it.
    pub(crate) fn deaf_after(
        named: &'static str,
        writes: Vec<Vec<u8>>,
        let_go: Arc<AtomicUsize>,
    ) -> impl Fn() -> io::Result<Adapter> + Send + Sync + 'static {
        move || {
            let (daemon_input, input) = tokio::io::duplex(64);
            let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
            let writes = writes.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(input).lines();
                for written in writes {
                    loop {
                        let Ok(Some(line)) = lines.next_line().await else {
                            return;
                        };
                        if line.contains(r#""id":"#) && line.contains(r#""method":"#) {
                            break;
                        }
                    }
                    let _ = output.write_all(&written).await;
                }
                let _held = (lines, output);
                std::future::pending::<()>().await;
            });
            Ok(Adapter::from_pipes(LetGo(daemon_input, Arc::clone(&let_go)), daemon_output, named))
        }
    }

    /// An input that counts in its counter that it was dropped.
    struct LetGo<W>(W, Arc<AtomicUsize>);

    impl<W> Drop for LetGo<W> {
        fn drop(&mut self) {
            self.1.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl<W: AsyncWrite + Unpin> AsyncWrite for LetGo<W> {
        fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, written: &[u8]) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.0).poll_write(context, written)
        }

        fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_flush(context)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(context)
        }
    }

    /// Sending never waits on the adapter, and never holds up reading it, though it is not reading what it is sent:
    /// each line goes out while the adapter is read, or as writing out waits, whole and in the order sent, however often
    /// a read is dropped partway, as the thread drops its wait for Claude to start a turn whenever a message is to be
    /// answered first.
    #[tokio::test]
    async fn lines_sent_go_out_whole_and_in_order_as_the_adapter_is_read_and_never_hold_up_reading() {
        let (daemon_input, mut input) = tokio::io::duplex(8);
        let (mut output, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");
        let sent = [json!({"type": "permission_result", "id": 1}), json!({"type": "interrupt"}), json!({"id": 2})];

        adapter.send(&sent[0]);
        adapter.send(&sent[1]);
        let cut = tokio::time::timeout(Duration::from_millis(20), adapter.line()).await;
        output.write_all(b"{\"type\":\"status\"}\n").await.unwrap();
        let read = tokio::time::timeout(Duration::from_secs(5), adapter.line()).await;
        adapter.send(&sent[2]);
        let reading = tokio::spawn(async move {
            let mut read = String::new();
            input.read_to_string(&mut read).await.unwrap();
            read
        });
        adapter.write_out().await.unwrap();
        drop(adapter);

        assert!(cut.is_err(), "a line was read before the adapter wrote one");
        assert_eq!(read.expect("sending held up reading").unwrap().as_deref(), Some(r#"{"type":"status"}"#));
        assert_eq!(reading.await.unwrap(), sent.map(|line| format!("{line}\n")).concat());
    }

    /// Lines are read whole however they arrive and however often a read is dropped partway, without their line
    /// endings; a line that is not UTF-8 is passed over by itself; and a last line with no ending was cut short, and
    /// is the end of the output.
    #[tokio::test]
    async fn lines_are_read_whole_and_one_cut_short_is_the_end_of_the_output() {
        let (daemon_input, _input) = tokio::io::duplex(64);
        let (mut output, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");
        let line = async |adapter: &mut Adapter| {
            tokio::time::timeout(Duration::from_secs(5), adapter.line()).await.expect("a line was written")
        };

        output.write_all(b"one\r\n\xff\ntwo\nthr").await.unwrap();
        let first = line(&mut adapter).await.unwrap();
        let second = line(&mut adapter).await.unwrap();
        let cut = tokio::time::timeout(Duration::from_millis(20), adapter.line()).await;
        output.write_all(b"ee\nlast").await.unwrap();
        drop(output);
        let third = line(&mut adapter).await.unwrap();
        let cut_short = line(&mut adapter).await.unwrap();
        let ended = line(&mut adapter).await.unwrap();

        assert_eq!((first.as_deref(), second.as_deref()), (Some("one"), Some("two")));
        assert!(cut.is_err(), "a line was read before it was whole");
        assert_eq!((third.as_deref(), cut_short, ended), (Some("three"), None, None));
    }

    /// Writing out fails once the adapter has stopped reading, so that a message is known not to have been written whole.
    #[tokio::test]
    async fn writing_out_fails_once_the_adapter_stops_reading() {
        let (daemon_input, input) = tokio::io::duplex(8);
        let (_output, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");

        adapter.send(&json!({"type": "user", "message": "a line longer than the pipe holds"}));
        drop(input);

        assert!(adapter.write_out().await.is_err());
    }

    /// A pipe that takes everything written to it and never finishes flushing it.
    struct Unflushed;

    impl AsyncWrite for Unflushed {
        fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, written: &[u8]) -> Poll<io::Result<usize>> {
            Poll::Ready(Ok(written.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    /// A line is sent once it has been written whole, whatever becomes of it after, as when the adapter takes it and
    /// exits before anything flushes it: a message is never taken for one not sent, and sent again.
    #[tokio::test]
    async fn a_line_written_whole_is_sent_though_nothing_has_flushed_it() {
        let (_output, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(Unflushed, daemon_output, "a test's adapter");

        adapter.send(&json!({"type": "user"}));

        let written = tokio::time::timeout(Duration::from_secs(5), adapter.write_out()).await;
        assert!(written.expect("a line written whole was not taken as sent").is_ok());
    }

    /// An adapter that stops is spoken of by the name its provider gave it, whoever's it is.
    #[tokio::test]
    async fn an_adapter_that_stops_is_spoken_of_by_the_name_it_was_given() {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 3"]);
        let mut adapter =
            Adapter::spawn(&mut command, "Some program", Some(ThreadId(1)), &Groups::default(), ()).await.unwrap();

        let ended = tokio::time::timeout(Duration::from_secs(5), adapter.line()).await;
        let why = adapter.stopped(None).await;

        assert!(ended.expect("the output never ended").unwrap().is_none());
        assert_eq!(why, "Some program stopped (exit status: 3) before the turn finished.");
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
