pub(crate) mod group;
pub(crate) mod watched;

use group::Groups;
use lithium_protocol::ThreadId;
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
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Both for an adapter to exit once its output has ended, and for what it wrote to be read after it has exited.
const EXIT_GRACE: Duration = Duration::from_secs(2);

const STDERR_KEPT: usize = 2048;

/// Counts from when the request is sent, writing included. Such an answer comes before any of the model's work, and
/// Codex gives it before the user's MCP servers are ready.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(60);

pub(crate) struct OwedAnswer {
    due: Instant,
    /// In bytes from the start of the input, once the request is written.
    whole: u64,
}

impl OwedAnswer {
    /// `None` if the answer falls due first.
    async fn by_due<T>(&self, waiting: impl Future<Output = T>) -> Option<T> {
        // A read is ready at once for as long as the adapter writes faster than it is read, so the time is not left
        // to the read to check.
        if Instant::now() >= self.due {
            return None;
        }
        tokio::time::timeout_at(self.due, waiting).await.ok()
    }
}

pub(crate) enum DeliveryFailure {
    /// The adapter stopped reading, closed its output, or exited first.
    Ended,
    Late,
}

pub(crate) enum LineWait {
    Line(String),
    /// Or can no longer be read.
    Ended,
    Late,
}

struct Output {
    reader: BufReader<Box<dyn AsyncRead + Send + Unpin>>,
    partial: Vec<u8>,
}

impl Output {
    fn new(output: impl AsyncRead + Send + Unpin + 'static) -> Self {
        Self { reader: BufReader::new(Box::new(output)), partial: Vec::new() }
    }

    /// A last line without an ending was cut short, so it is not read. A line that is not UTF-8 is passed over, and the
    /// log names only `named`. Dropped before it returns, it has lost nothing.
    async fn next_line(&mut self, named: &str) -> io::Result<Option<String>> {
        loop {
            self.reader.read_until(b'\n', &mut self.partial).await?;
            if self.partial.last() != Some(&b'\n') {
                if !self.partial.is_empty() {
                    eprintln!("lithiumd: the output of {named} ended partway through a line");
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
                Err(_) => eprintln!("lithiumd: {named} wrote a line that is not UTF-8"),
            }
        }
    }
}

pub struct Adapter {
    named: &'static str,
    input: Input,
    output: Output,
    unread: VecDeque<String>,
    process: Option<Process>,
}

/// Lines sent are written while the adapter is read, so that sending never waits on an adapter that may be writing more
/// than its output holds while it is not reading.
struct Input {
    pipe: Box<dyn AsyncWrite + Send + Unpin>,
    unsent: Vec<u8>,
    offset: usize,
    unflushed: bool,
    /// Once writing fails, as when the adapter has stopped reading, nothing more is written.
    broken: bool,
    /// In bytes from the start.
    written: u64,
}

impl Input {
    fn new(pipe: impl AsyncWrite + Send + Unpin + 'static) -> Self {
        Self { pipe: Box::new(pipe), unsent: Vec::new(), offset: 0, unflushed: false, broken: false, written: 0 }
    }

    fn pending(&self) -> &[u8] {
        &self.unsent[self.offset..]
    }

    fn has_unsent(&self) -> bool {
        self.offset < self.unsent.len()
    }

    fn push(&mut self, message: &Value) {
        if self.offset > 0 && self.offset >= self.unsent.len() / 2 {
            let rem = self.unsent.len() - self.offset;
            self.unsent.copy_within(self.offset.., 0);
            self.unsent.truncate(rem);
            self.offset = 0;
        }
        serde_json::to_writer(&mut self.unsent, message).expect("JSON values always serialize");
        self.unsent.push(b'\n');
    }

    /// With nothing to do, never returns. Dropped before it returns, it has written nothing.
    async fn write_some(&mut self) {
        if self.broken || (!self.has_unsent() && !self.unflushed) {
            return std::future::pending().await;
        }
        let written = if !self.has_unsent() {
            self.pipe.flush().await.map(|()| self.unflushed = false)
        } else {
            match self.pipe.write(&self.unsent[self.offset..]).await {
                Ok(0) => Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => {
                    self.offset += written;
                    self.written += written as u64;
                    if self.offset == self.unsent.len() {
                        self.unsent.clear();
                        self.offset = 0;
                        if self.unsent.capacity() > 256 * 1024 {
                            self.unsent.shrink_to(64 * 1024);
                        }
                    }
                    self.unflushed = true;
                    Ok(())
                }
                Err(error) => Err(error),
            }
        };
        self.broken = written.is_err();
    }
}

/// Never, if there is none.
async fn ending(process: &mut Option<Process>) {
    match process {
        Some(process) => process.ended(None).await,
        None => std::future::pending().await,
    }
}

/// A task holds the process from the start and ends its group once asked, so that nothing the adapter started, such as
/// `claude` or a tool it runs, outlives it.
struct Process {
    leader: group::RawPid,
    /// So that the adapter's exit is noticed while its output is still held open, as by a process it started.
    exits: group::Exits,
    /// Dropped to ask for the adapter's group to be ended.
    end: Option<oneshot::Sender<Infallible>>,
    reaped: JoinHandle<io::Result<ExitStatus>>,
    by_itself: bool,
    stderr: Arc<Mutex<Tail>>,
    reading: StderrReader,
    ended: Option<Ended>,
}

struct Ended {
    by_itself: bool,
    status: io::Result<ExitStatus>,
    /// A process that left its group could hold the output open for ever.
    reading_until: Instant,
}

/// Aborted with the adapter, since a process that left the group could hold stderr open for ever.
struct StderrReader(JoinHandle<()>);

impl Drop for StderrReader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Process {
    /// Its pipes cannot say: a program the daemon starts holds a copy of every descriptor until it runs, so one started
    /// beside the adapter can keep the adapter's pipes open after it has gone.
    fn has_exited(&self) -> bool {
        self.ended.is_some() || group::exited(self.leader)
    }

    /// Leaving it unreaped.
    async fn exits(&mut self) {
        self.exits.of(self.leader).await;
    }

    /// If the group is not yet being ended, first waits for the adapter to exit by itself, up to `exited_by`.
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
    /// Keeps the pipes open, what the adapter writes read and dropped, until its group has ended: a process ending may
    /// write as it does, and a closed or full pipe could stop it before it has ended what it runs.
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

async fn discard(output: &mut Output) {
    let _ = tokio::io::copy_buf(&mut output.reader, &mut tokio::io::sink()).await;
    std::future::pending().await
}

impl Adapter {
    /// Its stderr may quote the conversation, so it never reaches the daemon's: only its end is kept, to say why the
    /// adapter failed. `held` lives exactly as long as the program: until its group has ended and it is reaped, or the
    /// runtime has ended.
    pub(crate) async fn spawn(
        command: &mut Command,
        named: &'static str,
        thread: Option<ThreadId>,
        groups: &Groups,
        held: impl Send + 'static,
    ) -> io::Result<Self> {
        // Made first, so that no exit goes unnoticed.
        let exits = group::Exits::new()?;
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
        let reading = StderrReader(tokio::spawn(keep_the_end(stderr, named, thread, Arc::clone(&tail))));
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

    pub fn from_pipes(
        input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
        named: &'static str,
    ) -> Self {
        Self { named, input: Input::new(input), output: Output::new(output), unread: VecDeque::new(), process: None }
    }

    pub(crate) fn send(&mut self, message: &Value) {
        self.input.push(message);
    }

    /// Fails if the adapter stops reading, closes its output, or exits first. Lines read meanwhile are still returned
    /// by [`line`](Self::line).
    pub(crate) async fn write_out(&mut self) -> io::Result<()> {
        self.written_until(|input| !input.has_unsent()).await
    }

    pub(crate) async fn give(&mut self, owed: &OwedAnswer) -> Result<(), DeliveryFailure> {
        let whole = owed.whole;
        match owed.by_due(self.written_until(|input| input.written >= whole)).await {
            Some(Ok(())) => Ok(()),
            Some(Err(_)) => Err(DeliveryFailure::Ended),
            None => Err(DeliveryFailure::Late),
        }
    }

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

    /// `None` if what came first was not a line. Dropped before it returns, it has lost nothing.
    async fn step(&mut self) -> Option<io::Result<Option<String>>> {
        tokio::select! {
            line = self.output.next_line(self.named) => return Some(line),
            () = self.input.write_some() => {}
            () = ending(&mut self.process) => {}
        }
        None
    }

    /// `None` once the output has ended, or the adapter has exited and what it wrote before has been read.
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

    pub(crate) fn ask(&mut self, request: &Value) -> OwedAnswer {
        self.send(request);
        let whole = self.input.written + self.input.pending().len() as u64;
        OwedAnswer { due: Instant::now() + ANSWER_WITHIN, whole }
    }

    /// [`LineWait::Late`] only while `owed` is given. Dropped before it returns, it has lost nothing.
    pub(crate) async fn awaiting(&mut self, owed: Option<&OwedAnswer>) -> LineWait {
        let reading = async {
            match self.line().await {
                Ok(Some(line)) => LineWait::Line(line),
                Ok(None) | Err(_) => LineWait::Ended,
            }
        };
        match owed {
            Some(owed) => owed.by_due(reading).await.unwrap_or(LineWait::Late),
            None => reading.await,
        }
    }

    /// Still returned by [`line`](Self::line).
    pub(crate) async fn peek(&mut self) -> io::Result<Option<&str>> {
        if self.unread.is_empty() {
            let Some(line) = self.line().await? else {
                return Ok(None);
            };
            self.unread.push_back(line);
        }
        Ok(self.unread.front().map(String::as_str))
    }

    pub(crate) fn skip(&mut self) {
        self.unread.pop_front();
    }

    /// Without waiting for more; `None` if the output has ended after them. [`line`](Self::line) still returns each.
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

    /// In words for the user. An adapter that has not exited within a moment of being asked is ended.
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

const STDERR_FOLLOWS: &str = " The end of what it wrote to stderr:\n";

pub(crate) fn holds_stderr(failed: &str) -> bool {
    failed.contains(STDERR_FOLLOWS)
}

async fn keep_the_end(mut stderr: ChildStderr, named: &str, thread: Option<ThreadId>, tail: Arc<Mutex<Tail>>) {
    let mut chunk = vec![0; 4096];
    let mut noted = false;
    let whose = thread.map(|thread| format!(" for thread {}", thread.0)).unwrap_or_default();
    while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
        if !noted {
            eprintln!("lithiumd: {named}{whose} wrote to its stderr, which is left out of the log");
            noted = true;
        }
        tail.lock().expect("the tail is only ever appended to").push(&chunk[..read]);
    }
}

#[derive(Default)]
struct Tail {
    bytes: Vec<u8>,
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

    /// If anything before was dropped, from the first whole line, or, with none, the first whole character.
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

    /// `writes[n]` is written once the `n`th request, a line with an id and a method, has been sent.
    pub(crate) struct Script {
        pub(crate) writes: Vec<Vec<u8>>,
        pub(crate) closing: bool,
    }

    /// `let_go` counts each the daemon has let go, by closing its input.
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

    pub(crate) const LONGER_THAN_THE_PIPE: &str =
        "A message longer than the sixty-four bytes the pipe to the program holds, so it goes out a part at a time.";

    /// Each is read through a 64-byte pipe, and once out of `writes`, reads nothing more but holds its pipes open.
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

    /// A read is dropped partway as the thread drops its wait for Claude to start a turn whenever a message is to be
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

    #[tokio::test]
    async fn writing_out_fails_once_the_adapter_stops_reading() {
        let (daemon_input, input) = tokio::io::duplex(8);
        let (_output, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");

        adapter.send(&json!({"type": "user", "message": "a line longer than the pipe holds"}));
        drop(input);

        assert!(adapter.write_out().await.is_err());
    }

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

    /// A message is never taken for one not sent, and sent again.
    #[tokio::test]
    async fn a_line_written_whole_is_sent_though_nothing_has_flushed_it() {
        let (_output, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(Unflushed, daemon_output, "a test's adapter");

        adapter.send(&json!({"type": "user"}));

        let written = tokio::time::timeout(Duration::from_secs(5), adapter.write_out()).await;
        assert!(written.expect("a line written whole was not taken as sent").is_ok());
    }

    #[tokio::test]
    async fn an_adapter_that_stops_is_spoken_of_by_the_name_it_was_given() {
        let mut command = Command::new(lithium_testing::sh());
        command.args(["-c", "exit 3"]);
        let mut adapter =
            Adapter::spawn(&mut command, "Some program", Some(ThreadId(1)), &Groups::default(), ()).await.unwrap();

        let ended = tokio::time::timeout(Duration::from_secs(5), adapter.line()).await;
        let why = adapter.stopped(None).await;

        assert!(ended.expect("the output never ended").unwrap().is_none());
        assert_eq!(why, format!("Some program stopped ({}) before the turn finished.", lithium_testing::exit(3)));
    }

    fn kept(written: &[u8]) -> Option<String> {
        let mut tail = Tail::default();
        written.chunks(100).for_each(|chunk| tail.push(chunk));
        tail.text()
    }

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

    #[tokio::test]
    async fn queued_writes_compact_and_keep_owed_byte_counts_exact_across_partial_writes() {
        let (daemon_input, mut input) = tokio::io::duplex(32);
        let (_out_tx, daemon_output) = tokio::io::duplex(64);
        let mut adapter = Adapter::from_pipes(daemon_input, daemon_output, "a test's adapter");
        let first = json!({"n": 1, "body": "a".repeat(200)});
        let second = json!({"n": 2, "body": "b".repeat(80)});
        let third = json!({"n": 3, "body": "c".repeat(60)});
        let (first_line, second_line, third_line) = (format!("{first}\n"), format!("{second}\n"), format!("{third}\n"));
        let expected = format!("{first_line}{second_line}{third_line}");

        adapter.send(&first);
        // Drain a single chunk so `0 < offset < unsent.len() / 2` (no compaction yet) and check `ask` uses `pending`.
        let reading = tokio::spawn(async move {
            let mut got = Vec::new();
            let mut buf = [0_u8; 32];
            while got.len() < 32 {
                let n = input.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            (input, got)
        });
        while adapter.input.offset == 0 {
            adapter.input.write_some().await;
        }
        let (mut input, mut got) = reading.await.unwrap();
        let owed_uncompacted = adapter.ask(&second);
        assert!(adapter.input.offset > 0, "compaction ran before offset reached half the buffer");
        assert_eq!(owed_uncompacted.whole, (first_line.len() + second_line.len()) as u64);

        // Now drain past half the buffer so appending `third` triggers compaction (`offset >= unsent.len() / 2`).
        let target = adapter.input.unsent.len() / 2 + 32;
        let reading = tokio::spawn(async move {
            let mut buf = [0_u8; 32];
            while got.len() < target {
                let n = input.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            (input, got)
        });
        while adapter.input.offset < target {
            adapter.input.write_some().await;
        }
        let (mut input, mut got) = reading.await.unwrap();
        let owed_compacted = adapter.ask(&third);
        assert_eq!(adapter.input.offset, 0, "compaction did not reset the cursor");
        assert_eq!(owed_compacted.whole, expected.len() as u64);

        let rest = tokio::spawn(async move {
            input.read_to_end(&mut got).await.unwrap();
            got
        });
        assert!(adapter.give(&owed_uncompacted).await.is_ok());
        assert!(adapter.give(&owed_compacted).await.is_ok());
        drop(adapter);

        assert_eq!(String::from_utf8(rest.await.unwrap()).unwrap(), expected);
    }
}
