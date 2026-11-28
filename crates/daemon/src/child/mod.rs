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
use std::sync::{Arc, Mutex, OnceLock};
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

/// How long a program has to read whole what it is sent, and to give an answer it owes the daemon at once, such as to
/// a request that begins a session with it or hands it a message, before the daemon gives up and stops the program.
/// Each is due that long after the request was sent, however the time went, in writing the request or in waiting for
/// the answer; a program reads what it is sent as it comes, whatever else it is doing. Such an answer comes
/// before any of the model's work: Codex gives each within tens of milliseconds in its recordings, and does not wait
/// for the user's MCP servers to give it, reporting one as starting before it answers `thread/start` or
/// `thread/resume` and as ready only after it has answered `turn/start`.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(60);

/// A request [`Adapter::hand`] sent a program, which the program owes it to read whole within [`ANSWER_WITHIN`].
pub(crate) struct Handed {
    /// When the request is due to have been read whole, and any answer owed to it to have come.
    due: Instant,
    /// How much of the output had arrived, in bytes from its start, when the request's last byte was written to the
    /// program, set by the writer then. No program can answer a request it has not been given whole, so a line that
    /// began before then is not the answer, and while this is unset, no line read so far is.
    given: Arc<OnceLock<u64>>,
}

impl Handed {
    /// Whether the request has been written whole.
    fn is_given(&self) -> bool {
        self.given.get().is_some()
    }

    /// What `waiting` comes to, or `None` if the request falls due first.
    async fn by_due<T>(&self, waiting: impl Future<Output = T>) -> Option<T> {
        // A read is ready at once for as long as the adapter writes faster than it is read, so the time is not left
        // to the read to check.
        if Instant::now() >= self.due {
            return None;
        }
        tokio::time::timeout_at(self.due, waiting).await.ok()
    }
}

/// An answer a program owes the daemon at once, to a request [`Adapter::ask`] sent it, due when the request is.
pub(crate) struct Owed(Handed);

impl Owed {
    /// The request the answer is owed to.
    pub(crate) fn handed(&self) -> &Handed {
        &self.0
    }
}

/// Why a request was not written whole, as [`Adapter::give`] says.
pub(crate) enum Ungiven {
    /// The adapter stopped reading, closed its output, or exited first.
    Ended,
    /// The request fell due first, the program not having read all of it.
    Late,
}

/// What an adapter wrote next, as [`Adapter::awaiting`] reads it.
pub(crate) enum Awaited {
    /// A line, and whether it may hold an answer owed: not when none is, nor when the program had begun the line
    /// before it had been given the request whole.
    Line { line: String, may_answer: bool },
    /// A line that is not UTF-8, which may have held the answer owed.
    Unreadable,
    /// The output has ended, or can no longer be read.
    Ended,
    /// The answer owed was due, and did not come by then.
    Late,
    /// The answer owed was due, and by then the program had not read all of the request, so it did not reach it.
    Untaken,
}

/// What an adapter writes, read a line at a time.
struct Output {
    reader: BufReader<Box<dyn AsyncRead + Send + Unpin>>,
    /// The line being read, as much of it as has been taken from `reader`.
    partial: Vec<u8>,
    /// Where in the output the line being read begins, in bytes from its start.
    at: u64,
}

/// A line as it was cut from an adapter's output: where in the output it began, in bytes from its start, and its
/// text without its line ending, or `None` if it is not UTF-8.
struct Cut {
    at: u64,
    text: Option<String>,
}

impl Output {
    fn new(output: impl AsyncRead + Send + Unpin + 'static) -> Self {
        Self { reader: BufReader::new(Box::new(output)), partial: Vec::new(), at: 0 }
    }

    /// How much of the output has arrived, in bytes from its start, whether or not it has been read as lines.
    fn arrived(&self) -> u64 {
        self.at + (self.partial.len() + self.reader.buffer().len()) as u64
    }

    /// The next line, or `None` once the output has ended. A line the output ends in the middle of was cut short, as
    /// by the program stopping as it wrote it, so it is not read, and the output has ended there. For a line that is
    /// not UTF-8, the log says only that `named` wrote one. Dropped before it returns, it has lost nothing.
    async fn next_line(&mut self, named: &str) -> io::Result<Option<Cut>> {
        self.reader.read_until(b'\n', &mut self.partial).await?;
        if self.partial.last() != Some(&b'\n') {
            if !self.partial.is_empty() {
                eprintln!("nullcoded: the output of {named} ended partway through a line");
                self.partial.clear();
            }
            return Ok(None);
        }
        let at = self.at;
        self.at += self.partial.len() as u64;
        let mut line = std::mem::take(&mut self.partial);
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let text = String::from_utf8(line).ok();
        if text.is_none() {
            eprintln!("nullcoded: {named} wrote a line that is not UTF-8");
        }
        Ok(Some(Cut { at, text }))
    }

    /// How many lines have begun to arrive that [`next_line`](Self::next_line) has yet to return.
    fn begun(&self) -> usize {
        let held = self.reader.buffer();
        let whole = held.iter().filter(|&&byte| byte == b'\n').count();
        let unfinished = match held.last() {
            Some(&last) => last != b'\n',
            None => !self.partial.is_empty(),
        };
        whole + usize::from(unfinished)
    }
}

/// A running adapter, such as Claude's or Codex's app-server, or a stand-in for one: lines of JSON go in, and lines
/// of JSON come out.
pub struct Adapter {
    /// The adapter as the log and the user are told of it, such as "Claude's adapter".
    named: &'static str,
    input: Input,
    output: Output,
    /// Lines read ahead, as by [`written`](Self::written), oldest first, each with where in the output it began.
    unread: VecDeque<(u64, String)>,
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
    /// The marks of requests not yet written whole, each with how much will have been written once it is, in order.
    marks: VecDeque<(u64, Arc<OnceLock<u64>>)>,
}

impl Input {
    fn new(pipe: impl AsyncWrite + Send + Unpin + 'static) -> Self {
        Self {
            pipe: Box::new(pipe),
            unsent: Vec::new(),
            unflushed: false,
            broken: false,
            written: 0,
            marks: VecDeque::new(),
        }
    }

    /// A mark for what has been sent, which [`given`](Self::given) sets once all of it has been written.
    fn mark(&mut self) -> Arc<OnceLock<u64>> {
        let mark = Arc::default();
        self.marks.push_back((self.written + self.unsent.len() as u64, Arc::clone(&mark)));
        mark
    }

    /// Sets to `arrived` the mark of each request that has now been written whole.
    fn given(&mut self, arrived: u64) {
        while self.marks.front().is_some_and(|&(whole, _)| whole <= self.written) {
            let (_, mark) = self.marks.pop_front().expect("there is a first mark");
            let _ = mark.set(arrived);
        }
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
    /// before has ended. Its stderr may quote the conversation, so it never reaches the daemon's: the daemon keeps
    /// the end of it, to say why the adapter failed, and logs only that the adapter wrote there.
    pub(crate) async fn spawn(
        command: &mut Command,
        named: &'static str,
        thread: ThreadId,
        groups: &Groups,
    ) -> io::Result<Self> {
        Self::spawn_holding(command, named, thread, groups, ()).await
    }

    /// Starts `command` as [`Self::spawn`] does, holding `held` until the adapter's group has ended and the adapter
    /// has been reaped, or the daemon's runtime has ended, whichever comes first, so that what `held` stands for
    /// lives exactly as long as the program.
    pub(crate) async fn spawn_holding(
        command: &mut Command,
        named: &'static str,
        thread: ThreadId,
        groups: &Groups,
        held: impl Send + 'static,
    ) -> io::Result<Self> {
        // Made first, so that no exit goes unnoticed.
        let exits = signal(SignalKind::child())?;
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = groups.start(thread, named, command).await?;
        let leader = child.id().expect("a process just started is unreaped") as libc::pid_t;
        let (Some(input), Some(output), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            unreachable!("all three were asked to be piped");
        };
        let (end, asked) = oneshot::channel();
        let ending = groups.clone().end_when(child, asked);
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

    /// Returns once `handed` has been written whole, as [`write_out`](Self::write_out) writes what was sent, or fails,
    /// as [`Ungiven`] says, if the adapter ends first or the request falls due first.
    pub(crate) async fn give(&mut self, handed: &Handed) -> Result<(), Ungiven> {
        if handed.is_given() {
            return Ok(());
        }
        match handed.by_due(self.written_until(|_| handed.is_given())).await {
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
                Some(Some(Cut { at, text: Some(line) })) => self.unread.push_back((at, line)),
                Some(Some(Cut { text: None, .. })) | None => {}
                Some(None) => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
    }

    /// Reads the next line while writing some of what was sent, or noting that the adapter has ended, and returns the
    /// line, or `None` if what came first was not one. Bytes of what was sent are written only here, so a request is
    /// known to have been given whole the moment its last byte is written, and its mark is set then, to how much of
    /// the output had arrived by that moment. Dropped before it returns, it has lost nothing.
    async fn step(&mut self) -> Option<io::Result<Option<Cut>>> {
        tokio::select! {
            line = self.output.next_line(self.named) => return Some(line),
            () = self.input.write_some() => self.input.given(self.output.arrived()),
            () = ending(&mut self.process) => {}
        }
        None
    }

    /// The next line the adapter wrote, or `None` once its output has ended, in the middle of a line or not, or once it
    /// has exited and what it wrote before has been read. A line that is not UTF-8 is passed over, and only the log
    /// says so.
    pub(crate) async fn line(&mut self) -> io::Result<Option<String>> {
        Ok(self.readable().await?.map(|(_, line)| line))
    }

    /// The next line the adapter wrote, as [`line`](Self::line) returns it, or else a line that is not UTF-8, which
    /// `line` passes over, as an error of the kind [`io::ErrorKind::InvalidData`]: for a reader that counts the lines
    /// it reads, or to which such a line says more than that it was passed over.
    pub(crate) async fn line_or_skipped(&mut self) -> io::Result<Option<String>> {
        match self.cut().await? {
            Some(Cut { text: Some(line), .. }) => Ok(Some(line)),
            Some(Cut { text: None, .. }) => Err(io::Error::new(io::ErrorKind::InvalidData, "a line that is not UTF-8")),
            None => Ok(None),
        }
    }

    /// The next line the adapter wrote that is UTF-8, with where in the output it began, as [`line`](Self::line) says.
    async fn readable(&mut self) -> io::Result<Option<(u64, String)>> {
        loop {
            match self.cut().await? {
                Some(Cut { at, text: Some(line) }) => return Ok(Some((at, line))),
                Some(Cut { text: None, .. }) => {}
                None => return Ok(None),
            }
        }
    }

    /// The next line the adapter wrote, read ahead or not, as [`line_or_skipped`](Self::line_or_skipped) says, with
    /// where in the output it began.
    async fn cut(&mut self) -> io::Result<Option<Cut>> {
        loop {
            if let Some((at, line)) = self.unread.pop_front() {
                return Ok(Some(Cut { at, text: Some(line) }));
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

    /// Sends `request`, to which the program owes an answer at once, and returns the answer owed: due within
    /// [`ANSWER_WITHIN`], and in none of the lines the program had begun to write by the time the request's last byte
    /// was written to it, as far as the daemon had received them then, whichever way such a line is read. What was
    /// still in the pipe, unreceived, at that moment cannot be told from what was written after it.
    pub(crate) async fn ask(&mut self, request: &Value) -> Owed {
        // Whatever has arrived is taken in first, so that it is known to have come before the request.
        let _ = self.written().await;
        Owed(self.hand(request))
    }

    /// Sends `request`, which the program owes it to read whole within [`ANSWER_WITHIN`], as [`give`](Self::give)
    /// waits for, and returns it as handed.
    pub(crate) fn hand(&mut self, request: &Value) -> Handed {
        self.send(request);
        Handed { due: Instant::now() + ANSWER_WITHIN, given: self.input.mark() }
    }

    /// The next line the adapter writes, writing meanwhile what was sent. While it owes the daemon an answer, `owed`,
    /// a line that is not UTF-8 may have held the answer, and so is [`Awaited::Unreadable`], unless the adapter had
    /// begun it before it was given the request whole, and nothing by the time the answer is due is [`Awaited::Late`],
    /// or [`Awaited::Untaken`] if the request was not given whole by then; otherwise such a line is passed over, as
    /// [`line`](Self::line) passes it. Dropped before it returns, it has lost nothing.
    pub(crate) async fn awaiting(&mut self, owed: Option<&mut Owed>) -> Awaited {
        let Some(owed) = owed else {
            return match self.line().await {
                Ok(Some(line)) => Awaited::Line { line, may_answer: false },
                Ok(None) | Err(_) => Awaited::Ended,
            };
        };
        let handed = owed.handed();
        loop {
            let Some(cut) = handed.by_due(self.cut()).await else {
                return if handed.is_given() { Awaited::Late } else { Awaited::Untaken };
            };
            match cut {
                Ok(Some(Cut { at, text })) => {
                    let may_answer = handed.given.get().is_some_and(|&given| at >= given);
                    match text {
                        Some(line) => return Awaited::Line { line, may_answer },
                        None if may_answer => return Awaited::Unreadable,
                        None => {}
                    }
                }
                Ok(None) | Err(_) => return Awaited::Ended,
            }
        }
    }

    /// The next line the adapter wrote, which [`line`](Self::line) still returns, or `None` as `line` would return it.
    pub(crate) async fn peek(&mut self) -> io::Result<Option<&str>> {
        if self.unread.is_empty() {
            let Some(line) = self.readable().await? else {
                return Ok(None);
            };
            self.unread.push_back(line);
        }
        Ok(self.unread.front().map(|(_, line)| line.as_str()))
    }

    /// Passes over the line [`peek`](Self::peek) returned.
    pub(crate) fn skip(&mut self) {
        self.unread.pop_front();
    }

    /// How many lines the adapter has begun to write that [`line_or_skipped`](Self::line_or_skipped) has yet to
    /// return: those read ahead, each whole one the daemon has received, and the one it has received only part of, if
    /// any.
    pub(crate) fn begun(&self) -> usize {
        self.unread.len() + self.output.begun()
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
                None => return Some(self.unread.iter().map(|(_, line)| line.as_str())),
                Some(Ok(Some(Cut { at, text: Some(line) }))) => self.unread.push_back((at, line)),
                Some(Ok(Some(Cut { text: None, .. }))) => {}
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
            Some(tail) => format!("{why} The end of what it wrote to stderr:\n{tail}"),
            None => why,
        }
    }
}

/// Reads `stderr`, the stderr of the adapter of `thread`, named in the log as `named`, to its end, keeping the end
/// of it in `tail`.
async fn keep_the_end(mut stderr: ChildStderr, named: &str, thread: ThreadId, tail: Arc<Mutex<Tail>>) {
    let mut chunk = vec![0; 4096];
    let mut noted = false;
    while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
        if !noted {
            eprintln!("nullcoded: {named} for thread {} wrote to its stderr, which is left out of the log", thread.0);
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

    /// A line the output ends in the middle of was cut short, as by the program stopping as it wrote it, and is no
    /// line: the output has ended, whatever the part written holds.
    #[tokio::test]
    async fn a_line_the_output_ends_in_the_middle_of_is_the_end_of_the_output() {
        for cut in [b"{\"id\":0,\"res".as_slice(), b"\xff", b"{\"id\":0,\"result\":{}}"] {
            let (daemon_input, _input) = tokio::io::duplex(64);
            let (mut output, daemon_output) = tokio::io::duplex(64);
            let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");

            output.write_all(&[b"whole\n".as_slice(), cut].concat()).await.unwrap();
            drop(output);
            let whole = adapter.line_or_skipped().await.unwrap();
            let after = adapter.line_or_skipped().await.unwrap();

            assert_eq!((whole.as_deref(), after), (Some("whole"), None), "{cut:?}");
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
    /// endings; a line that is not UTF-8 is passed over by itself; the adapter counts the lines it has begun to
    /// receive and not returned, the one it has only part of among them; and a last line with no ending was cut short,
    /// and is the end of the output.
    #[tokio::test]
    async fn lines_are_read_whole_and_the_adapter_counts_those_it_has_begun_to_receive() {
        let (daemon_input, _input) = tokio::io::duplex(64);
        let (mut output, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");
        let line = async |adapter: &mut Adapter| {
            tokio::time::timeout(Duration::from_secs(5), adapter.line()).await.expect("a line was written")
        };

        output.write_all(b"one\r\n\xff\ntwo\nthr").await.unwrap();
        let first = line(&mut adapter).await.unwrap();
        let begun = adapter.begun();
        let not_utf8 = adapter.line_or_skipped().await.unwrap_err().kind();
        let second = line(&mut adapter).await.unwrap();
        let cut = tokio::time::timeout(Duration::from_millis(20), adapter.line()).await;
        let begun_after = adapter.begun();
        output.write_all(b"ee\nlast").await.unwrap();
        drop(output);
        let third = line(&mut adapter).await.unwrap();
        let cut_short = line(&mut adapter).await.unwrap();
        let ended = line(&mut adapter).await.unwrap();

        assert_eq!((first.as_deref(), begun, not_utf8), (Some("one"), 3, io::ErrorKind::InvalidData));
        assert_eq!(second.as_deref(), Some("two"));
        assert!(cut.is_err(), "a line was read before it was whole");
        assert_eq!(begun_after, 1);
        assert_eq!((third.as_deref(), cut_short, ended), (Some("three"), None, None));
    }

    /// A line that is not UTF-8 is passed over by itself however the adapter is read: in reading the next line, in
    /// reading what it has written, and in peeking at the next line.
    #[tokio::test]
    async fn a_line_that_is_not_utf8_is_passed_over_by_every_way_of_reading() {
        let (daemon_input, _input) = tokio::io::duplex(64);
        let (mut output, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");
        let in_time = Duration::from_secs(5);

        output.write_all(b"\xff\none\n").await.unwrap();
        let first = tokio::time::timeout(in_time, adapter.line()).await.expect("no line was read").unwrap();
        output.write_all(b"\xfe\ntwo\n").await.unwrap();
        let written: Option<Vec<_>> = adapter.written().await.map(|lines| lines.map(str::to_owned).collect());
        let second = adapter.line().await.unwrap();
        output.write_all(b"\xfd\nthree\n").await.unwrap();
        let peeked = tokio::time::timeout(in_time, adapter.peek()).await.expect("no line was read").unwrap();
        let peeked = peeked.map(str::to_owned);
        adapter.skip();
        output.write_all(b"four\nunfinished \xc3").await.unwrap();
        drop(output);
        let fourth = adapter.line().await.unwrap();
        let ended = adapter.line().await.unwrap();

        assert_eq!(first.as_deref(), Some("one"));
        assert_eq!((written, second.as_deref()), (Some(vec!["two".to_owned()]), Some("two")));
        assert_eq!(peeked.as_deref(), Some("three"));
        assert_eq!((fourth.as_deref(), ended), (Some("four"), None));
    }

    /// Opened once the output of [`Opening`] has been read to its end.
    #[derive(Default)]
    struct Gate {
        open: std::sync::atomic::AtomicBool,
        waiting: Mutex<Option<std::task::Waker>>,
    }

    /// An input that takes nothing until its gate is open, and then everything.
    struct Gated(Arc<Gate>);

    impl AsyncWrite for Gated {
        fn poll_write(self: Pin<&mut Self>, context: &mut Context<'_>, written: &[u8]) -> Poll<io::Result<usize>> {
            *self.0.waiting.lock().unwrap() = Some(context.waker().clone());
            if self.0.open.load(std::sync::atomic::Ordering::SeqCst) {
                Poll::Ready(Ok(written.len()))
            } else {
                Poll::Pending
            }
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// An output that holds `held`, and that opens its gate when asked for more once all of it has been read, and so
    /// only once every line in it has been taken, and then holds nothing more.
    struct Opening {
        held: Option<Vec<u8>>,
        gate: Arc<Gate>,
    }

    impl AsyncRead for Opening {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            read: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if let Some(held) = self.held.take() {
                read.put_slice(&held);
                return Poll::Ready(Ok(()));
            }
            self.gate.open.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(waiting) = self.gate.waiting.lock().unwrap().take() {
                waiting.wake();
            }
            Poll::Pending
        }
    }

    /// Writing out passes over a line that is not UTF-8 that it reads while it waits, and goes on to write whole what
    /// was sent, the line after it still to be read: the input takes nothing until both have been read.
    #[tokio::test]
    async fn writing_out_passes_over_a_line_that_is_not_utf8_and_goes_on() {
        let gate = Arc::new(Gate::default());
        let output = Opening { held: Some(b"\xfd\nthree\n".to_vec()), gate: Arc::clone(&gate) };
        let mut adapter = Adapter::from_pipes(Gated(gate), output, "a test's adapter");
        let in_time = Duration::from_secs(5);

        adapter.send(&json!({"type": "user"}));
        let written_out = tokio::time::timeout(in_time, adapter.write_out()).await.expect("writing out never ended");
        let next = adapter.line().await.unwrap();

        assert!(written_out.is_ok(), "{written_out:?}");
        assert_eq!(next.as_deref(), Some("three"));
    }

    /// While an answer is owed, a line that is not UTF-8 may have been it, unless the adapter had begun it before it was
    /// given the request whole, and nothing by the time it is due is no answer, though a line is ready after then;
    /// while none is owed, such a line is passed over, and the adapter is read for as long as it writes nothing.
    #[tokio::test(start_paused = true)]
    async fn a_line_that_is_not_utf8_or_none_at_all_is_no_answer_only_while_one_is_owed() {
        let (daemon_input, _input) = tokio::io::duplex(1 << 16);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");
        let request = json!({"id": 0, "method": "ask"});

        output.write_all(b"earlier\n\xfd\nbegun \xc3").await.unwrap();
        let mut owed = adapter.ask(&request).await;
        adapter.write_out().await.unwrap();
        output.write_all(b" and ended\n\xff\none\n").await.unwrap();
        let earlier = adapter.awaiting(Some(&mut owed)).await;
        let unreadable = adapter.awaiting(Some(&mut owed)).await;
        let answered = adapter.awaiting(Some(&mut owed)).await;
        let mut owed = adapter.ask(&request).await;
        let asked = Instant::now();
        let late = adapter.awaiting(Some(&mut owed)).await;
        let waited = asked.elapsed();
        output.write_all(b"ready\n\xfe\ntwo\n").await.unwrap();
        let still_late = adapter.awaiting(Some(&mut owed)).await;
        let ready = adapter.awaiting(None).await;
        let passed_over = adapter.awaiting(None).await;
        let unawaited = tokio::time::timeout(ANSWER_WITHIN * 10, adapter.awaiting(None)).await;
        drop(output);
        let mut owed = adapter.ask(&request).await;
        let ended = adapter.awaiting(Some(&mut owed)).await;

        assert!(matches!(earlier, Awaited::Line { line, may_answer: false } if line == "earlier"));
        assert!(matches!(unreadable, Awaited::Unreadable));
        assert!(matches!(answered, Awaited::Line { line, may_answer: true } if line == "one"));
        assert!(matches!(late, Awaited::Late) && waited == ANSWER_WITHIN, "{waited:?}");
        assert!(matches!(still_late, Awaited::Late), "a line ready after the answer was due was taken for it");
        assert!(matches!(ready, Awaited::Line { line, may_answer: false } if line == "ready"));
        assert!(matches!(passed_over, Awaited::Line { line, may_answer: false } if line == "two"));
        assert!(unawaited.is_err(), "reading ended though no answer was owed");
        assert!(matches!(ended, Awaited::Ended));
    }

    /// That a line was begun before the adapter was asked goes with the line, whichever way it is taken: a line that
    /// is not UTF-8, begun before the ask and finished while writing out a request longer than the pipe holds, is
    /// passed over there, and the line that then comes in place of the answer may be it.
    #[tokio::test(start_paused = true)]
    async fn a_line_begun_before_the_ask_and_passed_over_in_writing_out_leaves_the_answer_owed() {
        let (daemon_input, mut input) = tokio::io::duplex(64);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");
        let request = json!({"id": 0, "method": "ask", "params": "x".repeat(128 << 10)});

        output.write_all(b"bad \xc3").await.unwrap();
        let mut owed = adapter.ask(&request).await;
        let program = tokio::spawn(async move {
            output.write_all(b"\n").await.unwrap();
            let mut taken = Vec::new();
            while !taken.ends_with(b"\n") {
                let mut chunk = [0; 4096];
                let read = input.read(&mut chunk).await.unwrap();
                taken.extend_from_slice(&chunk[..read]);
            }
            output.write_all(b"\xff\n").await.unwrap();
            (input, output)
        });
        let written_out = adapter.write_out().await;
        let _pipes = program.await.unwrap();
        let answer = adapter.awaiting(Some(&mut owed)).await;

        assert!(written_out.is_ok(), "{written_out:?}");
        assert!(matches!(answer, Awaited::Unreadable), "the line in place of the answer was passed over");
    }

    /// No program can answer a request it has not been given whole, so a line it begins before the request's last byte
    /// has been written to it is not the answer either, though it began after the ask: here one that is not UTF-8,
    /// written by a program that has read only the start of a request longer than the pipe holds.
    #[tokio::test(start_paused = true)]
    async fn a_line_begun_before_the_request_was_written_whole_is_not_the_answer() {
        let (daemon_input, mut input) = tokio::io::duplex(64);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");
        let request = json!({"id": 0, "method": "ask", "params": "x".repeat(128 << 10)});

        let mut owed = adapter.ask(&request).await;
        // Never awaited: a daemon that takes the first line for the answer stops writing, and the program waits on.
        let _program = tokio::spawn(async move {
            let mut taken = vec![0; 64];
            let read = input.read(&mut taken).await.unwrap();
            taken.truncate(read);
            output.write_all(b"\xff\n").await.unwrap();
            while !taken.ends_with(b"\n") {
                let mut chunk = [0; 4096];
                let read = input.read(&mut chunk).await.unwrap();
                taken.extend_from_slice(&chunk[..read]);
            }
            output.write_all(b"{\"id\":0,\"result\":{}}\n").await.unwrap();
            std::future::pending::<()>().await;
        });
        let answer = adapter.awaiting(Some(&mut owed)).await;

        assert!(
            matches!(&answer, Awaited::Line { line, may_answer: true } if line == r#"{"id":0,"result":{}}"#),
            "a line begun before the request was whole was taken for the answer"
        );
    }

    /// A line begun before the ask that another reader takes before the answer is awaited, as in reading the next
    /// line, is used up by that reader, and the line after it may be the answer.
    #[tokio::test(start_paused = true)]
    async fn a_line_begun_before_the_ask_and_taken_by_another_reader_leaves_the_answer_owed() {
        let (daemon_input, _input) = tokio::io::duplex(1 << 16);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");

        output.write_all(b"earl").await.unwrap();
        let mut owed = adapter.ask(&json!({"id": 0, "method": "ask"})).await;
        adapter.write_out().await.unwrap();
        output.write_all(b"ier\nnot json\n").await.unwrap();
        let earlier = adapter.line().await.unwrap();
        let answer = adapter.awaiting(Some(&mut owed)).await;

        assert_eq!(earlier.as_deref(), Some("earlier"));
        assert!(matches!(answer, Awaited::Line { line, may_answer: true } if line == "not json"));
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
        let mut adapter = Adapter::spawn(&mut command, "Some program", ThreadId(1), &Groups::default()).await.unwrap();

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
