//! Processes are asked to end before they are killed, so that `claude` can stop the commands it runs in process groups
//! of their own. A group is signalled only while its leader is unreaped, since until then no other group can be given
//! its id. A program's pipes are never waited on to close: a process that left the group, or outlived being killed, may
//! hold them open for ever.

#[cfg_attr(unix, path = "group/unix.rs")]
#[cfg_attr(windows, path = "group/windows.rs")]
mod platform;

pub(crate) use platform::{Exits, RawPid, ending_signal, exited, output_pipe, take_waiting};

use lithium_protocol::ThreadId;
use platform::{Child, Handle, Pipe, adopted, grouped, in_session};
use std::collections::{HashMap, HashSet};
use std::io;
use std::pin::pin;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::Notify;
use tokio::time::Instant;

const ASKED_TO_END: Duration = Duration::from_secs(2);

const KILLED_WITHIN: Duration = Duration::from_secs(2);

/// `stdout` keeps its first bytes, past which the group is ended. `stderr` keeps its last, from the start of a line,
/// since what a program says last is what it failed with.
#[derive(Clone, Copy)]
pub(crate) struct OutputLimits {
    pub(crate) stdout: usize,
    pub(crate) stderr: usize,
}

pub(crate) struct CapturedOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    /// Printed more than was kept, so `stdout` is only the first of it.
    pub(crate) cut: bool,
    pub(crate) stderr: Vec<u8>,
}

#[derive(Clone, Default)]
pub(crate) struct Groups(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    /// Woken as a group's ending is over, and as it ends.
    ended: Notify,
    asked_to_end: Duration,
    killed_within: Duration,
}

impl Default for Shared {
    fn default() -> Self {
        Self { state: Mutex::default(), ended: Notify::new(), asked_to_end: ASKED_TO_END, killed_within: KILLED_WITHIN }
    }
}

#[derive(Default)]
struct State {
    /// Only groups whose leaders are unreaped, which alone may be signalled.
    groups: HashMap<Entry, Group>,
    entered: u64,
    stopping: bool,
    /// Threads with a group whose ending was given up on before it was known to be empty, until ending the thread's
    /// groups reports it.
    outlived: HashSet<ThreadId>,
}

impl State {
    fn insert(&mut self, group: Group) -> Entry {
        let entry = Entry(self.entered);
        self.entered += 1;
        self.groups.insert(entry, group);
        entry
    }
}

/// Given to no other group, as a reaped leader's id may be, so that nothing that waits for, ends, or signals a group
/// can take a later one for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Entry(u64);

struct Group {
    handle: Handle,
    thread: Option<ThreadId>,
    named: &'static str,
    stage: Stage,
    ends: Ends,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ends {
    Group,
    /// A terminal's session, which holds its jobs' groups besides its own.
    Session,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Running,
    Ending,
    /// Not `emptied` when something outlived being killed or could not be told to have ended.
    Over {
        emptied: bool,
    },
}

impl Groups {
    #[cfg(all(test, unix))]
    pub(crate) fn asked_to_end_within(asked_to_end: Duration) -> Self {
        Self(Arc::new(Shared { asked_to_end, ..Shared::default() }))
    }

    #[cfg(test)]
    fn with_timeouts(asked_to_end: Duration, killed_within: Duration) -> Self {
        Self(Arc::new(Shared { asked_to_end, killed_within, ..Shared::default() }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().expect("the groups are only ever counted")
    }

    /// Only once every earlier adapter of the thread has ended, its leader reaped, ending any that has not. Fails once
    /// the provider is stopping.
    pub(crate) async fn start(
        &self,
        thread: ThreadId,
        named: &'static str,
        command: &mut Command,
    ) -> io::Result<RunningGroup> {
        loop {
            let left: Vec<_> = {
                let mut state = self.lock();
                if state.stopping {
                    return Err(io::Error::other("the daemon is stopping"));
                }
                let left: Vec<_> = state
                    .groups
                    .iter()
                    .filter(|(_, group)| group.thread == Some(thread))
                    .map(|(&entry, _)| entry)
                    .collect();
                if left.is_empty() {
                    return self.spawned(&mut state, grouped(command), Some(thread), named, Ends::Group);
                }
                left
            };
            for entry in left {
                self.end(entry).await;
            }
        }
    }

    pub(crate) fn start_alone(&self, named: &'static str, command: &mut Command) -> io::Result<RunningGroup> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        self.spawned(&mut state, grouped(command), None, named, Ends::Group)
    }

    pub(crate) fn start_session(&self, named: &'static str, command: &mut Command) -> io::Result<RunningGroup> {
        self.start_session_of(None, named, command)
    }

    /// With a thread, [`Self::end_all_of`] ends it with the thread's others.
    pub(crate) fn start_session_of(
        &self,
        thread: Option<ThreadId>,
        named: &'static str,
        command: &mut Command,
    ) -> io::Result<RunningGroup> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        self.spawned(&mut state, in_session(command), thread, named, Ends::Group)
    }

    fn spawned(
        &self,
        state: &mut State,
        command: &mut Command,
        thread: Option<ThreadId>,
        named: &'static str,
        ends: Ends,
    ) -> io::Result<RunningGroup> {
        let (child, handle) = adopted(command.kill_on_drop(true).spawn()?)?;
        let entry = state.insert(Group { handle, thread, named, stage: Stage::Running, ends });
        Ok(RunningGroup { groups: self.clone(), entry, handle, child: Some(child) })
    }

    /// In the table means its leader is unreaped and its id its own.
    fn holds(&self, entry: Entry) -> bool {
        self.lock().groups.contains_key(&entry)
    }

    fn emptied(handle: Handle, ends: Ends) -> bool {
        exited(handle.pid()) && others_in(handle, ends) == Some(false)
    }

    /// A group is asked once: the first to end it starts its ending, which runs in a task of its own however many stop
    /// waiting.
    async fn end(&self, entry: Entry) {
        self.begin_ending(entry);
        self.until(|state| !state.groups.contains_key(&entry)).await;
    }

    fn begin_ending(&self, entry: Entry) {
        let ending = {
            let mut state = self.lock();
            match state.groups.get_mut(&entry) {
                Some(group) if group.stage == Stage::Running => {
                    group.stage = Stage::Ending;
                    let (handle, ends, named) = (group.handle, group.ends, group.named);
                    GroupEndGuard { groups: self.clone(), entry, handle, ends, named }
                }
                _ => return,
            }
        };
        // Spawned with the lock released: a runtime shutting down can drop the task as it is spawned, and the ending,
        // dropped, takes the lock.
        tokio::spawn(ending.run());
    }

    async fn until_over(&self, entry: Entry) {
        self.until(|state| state.groups.get(&entry).is_none_or(|group| matches!(group.stage, Stage::Over { .. })))
            .await;
    }

    async fn until(&self, done: impl Fn(&State) -> bool) {
        loop {
            let changed = self.0.ended.notified();
            if done(&self.lock()) {
                return;
            }
            changed.await;
        }
    }

    /// Returns whether every group the thread has had is known to have been left empty.
    pub(crate) async fn end_all_of(&self, thread: ThreadId) -> bool {
        let entries: Vec<_> = self
            .lock()
            .groups
            .iter()
            .filter(|(_, group)| group.thread == Some(thread))
            .map(|(&entry, _)| entry)
            .collect();
        for entry in entries {
            self.end(entry).await;
        }
        !self.lock().outlived.remove(&thread)
    }

    /// Says whether the group was in the table.
    fn ending_over(&self, entry: Entry, emptied: bool) -> bool {
        let held = {
            let mut state = self.lock();
            let State { groups, outlived, .. } = &mut *state;
            if let Some(group) = groups.get_mut(&entry) {
                group.stage = Stage::Over { emptied };
                if let (false, Some(thread)) = (emptied, group.thread) {
                    outlived.insert(thread);
                }
                true
            } else {
                false
            }
        };
        self.0.ended.notify_waiters();
        held
    }

    /// Without waiting on the runtime, for when no task can be run.
    fn end_now(&self, entry: Entry) {
        let ending = self.lock().groups.get(&entry).and_then(|group| match group.stage {
            Stage::Over { .. } => None,
            Stage::Running | Stage::Ending => Some((group.handle, group.ends)),
        });
        let Some((handle, ends)) = ending else { return };
        let killing = std::time::Instant::now() + self.0.killed_within;
        let emptied = loop {
            if !self.kill(entry) {
                return;
            }
            if Self::emptied(handle, ends) {
                break true;
            }
            if std::time::Instant::now() >= killing {
                break false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        self.ending_over(entry, emptied);
    }

    /// Reaps `child` only if it has exited. Also returns whether the group, or its session, is known to have been left
    /// empty.
    fn reap(&self, entry: Entry, child: &mut Child) -> (io::Result<ExitStatus>, bool) {
        let (status, removed) = {
            let mut state = self.lock();
            // Reaped under the lock that takes the group out, so that no one finds the group ended with its leader
            // still there, or signals it once its id may be another's. A leader that outlived being killed is left to
            // the runtime to reap.
            let status =
                child.try_wait().and_then(|status| status.ok_or_else(|| io::Error::other("it outlived being killed")));
            (status, state.groups.remove(&entry))
        };
        self.0.ended.notify_waiters();
        (status, matches!(removed, Some(Group { stage: Stage::Over { emptied: true }, .. })))
    }

    pub(crate) fn kill_all(&self) {
        let entries: Vec<_> = self.lock().groups.keys().copied().collect();
        for entry in entries {
            self.kill(entry);
        }
    }

    /// Refuse new groups before the existing ones start to end.
    pub(crate) fn begin_stop(&self) {
        self.lock().stopping = true;
    }

    pub(crate) fn stopping(&self) -> bool {
        self.lock().stopping
    }

    pub(crate) async fn stop(&self) {
        self.begin_stop();
        let entries: Vec<_> = self.lock().groups.keys().copied().collect();
        let mut ending = tokio::task::JoinSet::new();
        for entry in entries {
            let groups = self.clone();
            ending.spawn(async move { groups.end(entry).await });
        }
        ending.join_all().await;
    }
}

/// Owns taking its group out of the table: held to its end it is reaped as its group ends, and dropped first it has its
/// group ended at once. A group goes into the table only as this is made, so none is ever there without something to
/// take it out.
pub(crate) struct RunningGroup {
    groups: Groups,
    entry: Entry,
    handle: Handle,
    child: Option<Child>,
}

impl RunningGroup {
    pub(crate) fn pid(&self) -> RawPid {
        self.handle.pid()
    }

    /// Each that was piped, given once.
    pub(crate) fn pipes(&mut self) -> (Option<ChildStdin>, Option<ChildStdout>, Option<ChildStderr>) {
        let child = self.child.as_mut().expect("a program is held until it is reaped");
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    }

    /// Ends the group once `asked` is ready, the program exits, or someone else has ended the group.
    pub(crate) async fn end_when(self, asked: impl Future) -> io::Result<ExitStatus> {
        self.held(asked).await.0
    }

    /// Returns whether every process in its session is known to have ended.
    pub(crate) async fn session_ended_when(self, asked: impl Future) -> bool {
        self.held(asked).await.1
    }

    async fn held(mut self, asked: impl Future) -> (io::Result<ExitStatus>, bool) {
        let leader = self.handle.pid();
        let exits = async {
            // Without the signal, only asking ends the group.
            let Ok(mut exits) = Exits::new() else { return std::future::pending().await };
            exits.of(leader).await;
        };
        tokio::select! {
            _ = asked => {}
            () = exits => {}
            // Given up on, the adapter may still be running and never exit.
            () = self.groups.until_over(self.entry) => {}
        }
        self.groups.begin_ending(self.entry);
        self.groups.until_over(self.entry).await;
        let mut child = self.child.take().expect("a program this started is reaped once");
        self.groups.reap(self.entry, &mut child)
    }

    /// Also ends the group once it has printed more than `kept`. Reads what the group wrote until its ending returns,
    /// never waiting for the pipes to close.
    pub(crate) async fn output_when(mut self, asked: impl Future, kept: OutputLimits) -> io::Result<CapturedOutput> {
        let (_input, Some(mut stdout), Some(mut stderr)) = self.pipes() else {
            unreachable!("both were asked to be piped");
        };
        let full = Notify::new();
        let asked = async {
            tokio::select! {
                _ = asked => {}
                () = full.notified() => {}
            }
        };
        let (mut out, mut err) =
            (Stream::new(Retention::First(kept.stdout)), Stream::new(Retention::Last(kept.stderr)));
        let ending = self.end_when(asked);
        let (status, read) = written_until(ending, (&mut stdout, &mut out), (&mut stderr, &mut err), &full).await;
        read?;
        Ok(CapturedOutput { status: status?, cut: out.cut, stdout: out.kept(), stderr: err.kept() })
    }
}

impl Drop for RunningGroup {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            self.groups.end_now(self.entry);
            // No one is left to be told how it exited.
            let _ = self.groups.reap(self.entry, &mut child);
        }
    }
}

/// Dropped before it has ended, as when the runtime shuts down, it ends the group at once, so that no one waiting for
/// it waits for ever.
struct GroupEndGuard {
    groups: Groups,
    entry: Entry,
    handle: Handle,
    ends: Ends,
    named: &'static str,
}

impl GroupEndGuard {
    /// Stops once the group has left the table, since its leader's id may be another's from then on.
    async fn run(self) {
        let (groups, entry, handle, ends) = (&self.groups, self.entry, self.handle, self.ends);
        // Where nothing could be asked, nothing is waited for.
        let asked = groups.ask(entry, ends);
        let given = Instant::now() + groups.0.asked_to_end;
        while asked && groups.holds(entry) {
            if Groups::emptied(handle, ends) {
                groups.ending_over(entry, true);
                return;
            }
            if Instant::now() >= given {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let killing = Instant::now() + groups.0.killed_within;
        let (emptied, others) = loop {
            if !groups.kill(entry) {
                return;
            }
            // A process forking as the signal comes can leave a child the signal missed.
            let others = others_in(handle, ends);
            if exited(handle.pid()) && others == Some(false) {
                break (true, others);
            }
            if Instant::now() >= killing {
                break (false, others);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        // Still in the table as its ending is over, the group was its leader's own all the while it was looked at.
        if groups.ending_over(entry, emptied) && !emptied {
            let (named, of) = (self.named, if ends == Ends::Session { "session" } else { "group" });
            match others {
                None => eprintln!("lithiumd: could not tell whether the {of} of {named} had ended"),
                Some(_) => eprintln!("lithiumd: a process in the {of} of {named} outlived being killed"),
            }
        }
    }
}

impl Drop for GroupEndGuard {
    fn drop(&mut self) {
        self.groups.end_now(self.entry);
    }
}

#[derive(Clone, Copy)]
enum Retention {
    /// Past which no more is read.
    First(usize),
    /// From the start of a line; all of it is read.
    Last(usize),
}

struct Stream {
    keeping: Retention,
    kept: Vec<u8>,
    cut: bool,
}

impl Stream {
    fn new(keeping: Retention) -> Self {
        Self { keeping, kept: Vec::new(), cut: false }
    }

    /// Says whether to read on.
    fn take(&mut self, read: &[u8]) -> bool {
        match self.keeping {
            Retention::First(most) => {
                let room = most - self.kept.len();
                self.kept.extend_from_slice(&read[..read.len().min(room)]);
                self.cut |= read.len() > room;
                !self.cut
            }
            Retention::Last(most) => {
                self.kept.extend_from_slice(read);
                // Cut back only once it holds twice what it keeps, so that each byte is moved but once or so.
                if self.kept.len() > most.saturating_mul(2) {
                    self.keep_last(most);
                }
                true
            }
        }
    }

    /// From the first line that starts within them, if one does.
    fn keep_last(&mut self, most: usize) {
        let Some(from) = self.kept.len().checked_sub(most) else { return };
        let line = self.kept[from..].iter().position(|&byte| byte == b'\n').map_or(from, |end| from + end + 1);
        self.kept.drain(..line);
    }

    fn kept(mut self) -> Vec<u8> {
        if let Retention::Last(most) = self.keeping {
            self.keep_last(most);
        }
        self.kept
    }
}

/// Once `ending` has returned, only what is in the pipes then is read, without waiting for more. `stdout` is read no
/// further once it holds more than is kept, and `full` is told.
async fn written_until<T>(
    ending: impl Future<Output = T>,
    (stdout, out): (&mut (impl AsyncRead + Pipe + Unpin), &mut Stream),
    (stderr, err): (&mut (impl AsyncRead + Pipe + Unpin), &mut Stream),
    full: &Notify,
) -> (T, io::Result<()>) {
    let mut ending = pin!(ending);
    let mut read = Ok(());
    let ended = {
        let printed = async {
            read_into(stdout, |read| out.take(read)).await?;
            if out.cut {
                full.notify_one();
            }
            Ok(())
        };
        let reading = async { tokio::try_join!(printed, read_into(stderr, |read| err.take(read))) };
        tokio::select! {
            ended = &mut ending => Some(ended),
            all = reading => {
                read = all.map(drop);
                None
            }
        }
    };
    let ended = match ended {
        Some(ended) => ended,
        None => ending.await,
    };
    let read = async {
        read?;
        take_waiting(stdout, |read| out.take(read)).await?;
        take_waiting(stderr, |read| err.take(read)).await
    };
    (ended, read.await)
}

const CHUNK: usize = 64 * 1024;

/// Gives `take` what is read until it says to read no further. Dropped before it returns, it has lost nothing it read.
async fn read_into(pipe: &mut (impl AsyncRead + Unpin), mut take: impl FnMut(&[u8]) -> bool) -> io::Result<()> {
    let mut chunk = vec![0_u8; CHUNK];
    loop {
        let read = pipe.read(&mut chunk).await?;
        if read == 0 || !take(&chunk[..read]) {
            return Ok(());
        }
    }
}

/// Not counting one that has exited and waits to be reaped. `None` if the system cannot tell.
fn others_in(handle: Handle, ends: Ends) -> Option<bool> {
    #[cfg(test)]
    if tests::UNTOLD.lock().unwrap().contains(&handle) {
        return None;
    }
    handle.others(ends)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;
    use std::process::Stdio;

    /// Returns once the command is ready to be asked: asked before, it would end at once.
    async fn ending_slowly(groups: &Groups, done: &std::path::Path, stubborn: bool) -> RunningGroup {
        let ready = done.with_extension("ready");
        let trap = if stubborn { "trap '' TERM" } else { r#"trap 'sleep 0.25; : > "$0"; exit 0' TERM"# };
        let mut command = Command::new(lithium_testing::sh());
        command.arg("-c").arg(format!(r#"{trap}; : > "$1"; while :; do sleep 0.1; done"#)).arg(done).arg(&ready);
        let child = groups.start(ThreadId(1), "a test's command", &mut command).await.unwrap();
        while !ready.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        std::fs::remove_file(&ready).unwrap();
        child
    }

    /// Windows has nothing to ask a group by, so gives it no time.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_is_given_its_time_to_end_even_when_whoever_ended_it_stops_waiting() {
        let directory = TestDirectory::new();
        let (groups, done) = (Groups::default(), directory.beside("given-time"));
        let child = ending_slowly(&groups, &done, false).await;
        let entry = child.entry;
        let held = tokio::spawn(child.end_when(std::future::pending::<()>()));

        let _ = tokio::time::timeout(Duration::from_millis(50), groups.end(entry)).await;
        groups.end(entry).await;

        held.abort();
        assert!(done.exists(), "the group was killed before its time to end was up");
    }

    /// A runtime shutting down cancels a task as it is spawned, once its workers have closed its list of tasks.
    #[test]
    fn a_group_ended_as_the_runtime_shuts_down_is_ended_at_once() {
        let running = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (groups, directory) = (Groups::default(), TestDirectory::new());
        let child = running.block_on(ending_slowly(&groups, &directory.beside("shut-down"), true));
        let entry = child.entry;
        let (hold, holding) = tokio::sync::oneshot::channel::<()>();
        // Held only once the test says, so that whoever ended the group is waiting before its leader is reaped.
        let held = running.spawn(async move {
            let _ = holding.await;
            child.end_when(std::future::pending::<()>()).await
        });
        let shut = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let shutting = shut.handle().clone();
        // Dropped, it returns only once its workers have stopped, and so have closed its list of tasks. Shut down in
        // the background, it could still take in a task spawned and cancel it only later, as a worker got to it.
        drop(shut);

        let (said, heard) = std::sync::mpsc::channel();
        let ending = groups.clone();
        std::thread::spawn(move || {
            let _entered = shutting.enter();
            let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
            let mut end = pin!(ending.end(entry));
            let mut waiting = || end.as_mut().poll(&mut std::task::Context::from_waker(&waker)).is_pending();
            let _ = said.send(waiting());
            while waiting() {
                std::thread::park();
            }
            let _ = said.send(false);
        });
        let waited = heard.recv_timeout(HUNG);
        let _ = hold.send(());
        let ended = heard.recv_timeout(HUNG);

        assert_eq!(waited, Ok(true), "whoever ended the group found it ended before its leader was reaped");
        assert_eq!(ended, Ok(false), "whoever ended the group was left waiting");
        let status = running.block_on(held).unwrap();
        assert!(status.is_ok_and(|status| !status.success()), "the group's leader was not killed and reaped");
    }

    struct Unpark(std::thread::Thread);

    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    /// Leaders of groups the system is made, in tests, unable to tell the emptiness of.
    pub(super) static UNTOLD: Mutex<Vec<Handle>> = Mutex::new(Vec::new());

    #[tokio::test(flavor = "multi_thread")]
    async fn ending_a_threads_groups_says_whether_each_is_known_to_have_ended() {
        let groups = Groups::with_timeouts(Duration::from_millis(200), Duration::from_millis(400));
        let mut known = Vec::new();
        for untold in [false, true] {
            let mut command = Command::new(lithium_testing::tool("sleep"));
            let child = groups.start(ThreadId(1), "a test's command", command.arg("60")).await.unwrap();
            let leader = child.handle;
            if untold {
                UNTOLD.lock().unwrap().push(leader);
            }
            let held = tokio::spawn(child.end_when(std::future::pending::<()>()));
            known.push(groups.end_all_of(ThreadId(1)).await);
            let _ = held.await;
            UNTOLD.lock().unwrap().retain(|&untold| untold != leader);
        }
        known.push(groups.end_all_of(ThreadId(1)).await);
        assert_eq!(known, [true, false, true], "known to have ended, the group told and untold, then nothing left");
    }

    /// No one holds the program as the test looks, so that its leader stays unreaped, and its group's id its own, until
    /// it is dropped.
    #[tokio::test(flavor = "multi_thread")]
    async fn killing_every_group_at_once_leaves_none() {
        let (groups, directory) = (Groups::default(), TestDirectory::new());
        let child = ending_slowly(&groups, &directory.beside("killed"), true).await;
        let leader = child.handle;

        groups.kill_all();
        let killed = tokio::time::timeout(HUNG, async {
            while !Groups::emptied(leader, Ends::Group) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let killed = killed.await.is_ok();
        drop(child);
        assert!(killed, "a group was left");
    }

    /// The ending here is a stand-in that gives up once the program has written, while the program holds both pipes
    /// open.
    #[tokio::test]
    async fn what_a_program_wrote_is_read_until_its_ending_gives_up_and_no_longer() {
        let directory = TestDirectory::new();
        let written = directory.beside("written");
        let mut command = Command::new(lithium_testing::sh());
        command.arg("-c").arg(r#"echo out; echo err >&2; : > "$0"; exec sleep 60"#).arg(&written);
        let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
        let (mut stdout, mut stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let gives_up = async {
            while !written.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err::<ExitStatus, _>(io::Error::other("it outlived being killed"))
        };

        let (mut out, mut err) = (Stream::new(Retention::First(1024)), Stream::new(Retention::Last(1024)));
        let full = Notify::new();
        let reading = written_until(gives_up, (&mut stdout, &mut out), (&mut stderr, &mut err), &full);
        let read = tokio::time::timeout(Duration::from_secs(50), reading).await;

        child.kill().await.unwrap();
        let (ended, read) = read.expect("the pipes were waited on to close");
        assert_eq!(ended.unwrap_err().to_string(), "it outlived being killed");
        read.unwrap();
        assert_eq!((out.kept(), err.kept()), (b"out\n".to_vec(), b"err\n".to_vec()));
    }

    async fn written(script: &str, kept: OutputLimits) -> CapturedOutput {
        let groups = Groups::default();
        let mut command = Command::new(lithium_testing::sh());
        command.arg("-c").arg(script).stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = groups.start_session("a test's command", &mut command).unwrap();
        let ran = child.output_when(std::future::pending::<()>(), kept);
        tokio::time::timeout(Duration::from_secs(50), ran).await.expect("the program was never ended").unwrap()
    }

    #[tokio::test]
    async fn what_a_program_prints_is_kept_to_a_bound_and_told_whole_or_cut() {
        let kept = OutputLimits { stdout: 10, stderr: 1024 };

        let whole = written("printf 0123456789", kept).await;
        let more = written("printf 0123456789a", kept).await;
        let endless = written("yes", kept).await;

        assert_eq!((whole.stdout.as_slice(), whole.cut, whole.status.success()), (&b"0123456789"[..], false, true));
        assert_eq!((more.stdout.as_slice(), more.cut), (&b"0123456789"[..], true));
        assert_eq!((endless.stdout.as_slice(), endless.cut), (&b"y\ny\ny\ny\ny\n"[..], true));
        assert!(!endless.status.success(), "a program that printed without end was not ended");
    }

    #[tokio::test]
    async fn only_the_last_lines_a_program_says_are_kept_of_however_many() {
        let kept = OutputLimits { stdout: 10, stderr: 64 };

        let said = written("seq 1 100000 >&2; echo done", kept).await;

        let all: Vec<u8> = (1..=100_000).flat_map(|number| format!("{number}\n").into_bytes()).collect();
        assert!(said.stderr.len() <= 64 && all.ends_with(&said.stderr), "{:?}", String::from_utf8_lossy(&said.stderr));
        assert_eq!(all[all.len() - said.stderr.len() - 1], b'\n', "the first line kept is not whole");
        assert!(said.stderr.len() > 50, "less was kept than there was room for");
        assert_eq!((said.stdout.as_slice(), said.cut, said.status.success()), (&b"done\n"[..], false, true));
    }

    /// The ending here is a stand-in for one that gave up.
    #[tokio::test]
    async fn a_program_is_let_go_once_its_group_is_ended_by_anyone_though_the_ending_gave_up() {
        let groups = Groups::default();
        let mut command = Command::new(lithium_testing::tool("sleep"));
        let child = groups.start(ThreadId(1), "a test's command", command.arg("60")).await.unwrap();
        let entry = child.entry;
        groups.lock().groups.get_mut(&entry).unwrap().stage = Stage::Ending;
        let mut ending_all = pin!(groups.end_all_of(ThreadId(1)));
        let mut poll = || ending_all.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        let waited = poll().is_pending();

        groups.ending_over(entry, false);
        // Its ending over, the group is not yet ended: no one has taken it to be held.
        let unreaped = poll().is_pending();
        let mut held = tokio::spawn(child.end_when(std::future::pending::<()>()));
        let let_go = tokio::time::timeout(HUNG, &mut held).await;
        let known = tokio::time::timeout(HUNG, ending_all).await;
        let known_again = tokio::time::timeout(HUNG, groups.end_all_of(ThreadId(1))).await;

        // Let go, the program is killed, as the test's own.
        held.abort();
        assert!(waited, "the thread's groups were taken to have ended before the ending gave up");
        assert!(unreaped, "the thread's groups were taken to have ended before the program was let go");
        let status = let_go.expect("the program was held after its group was ended").unwrap();
        assert_eq!(status.unwrap_err().to_string(), "it outlived being killed");
        assert_eq!((known, known_again), (Ok(false), Ok(true)), "the group given up on was not told of once");
    }

    /// Here the last adapter's ending is over with no one yet to reap it, as when the task that holds it has yet to
    /// run.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_threads_next_adapter_starts_only_once_the_last_ones_leader_is_reaped() {
        let groups = Groups::default();
        let (mut last, mut next) =
            (Command::new(lithium_testing::tool("sleep")), Command::new(lithium_testing::tool("sleep")));
        let last = groups.start(ThreadId(1), "a test's command", last.arg("60")).await.unwrap();
        let entry = last.entry;
        let mut starting = pin!(groups.start(ThreadId(1), "a test's command", next.arg("60")));
        let mut poll = || starting.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));

        let began = poll().is_pending();
        tokio::time::timeout(HUNG, groups.until_over(entry)).await.expect("the last one's ending never ended");
        let over = poll();

        assert!(began, "the next adapter started before the last one's group was asked to end");
        assert!(over.is_pending(), "the next adapter started with the last one's leader unreaped");
        let held = tokio::spawn(last.end_when(std::future::pending::<()>()));
        let next = tokio::time::timeout(HUNG, starting).await.expect("the next adapter never started").unwrap();
        // The group leaves the table only as its leader is reaped, under the one lock.
        let last_left = !groups.lock().groups.contains_key(&entry);
        drop(next);
        let reaped = tokio::time::timeout(HUNG, held).await.expect("the last adapter was never reaped").unwrap();
        assert!(last_left, "the next adapter started with the last one's group in the table");
        assert!(reaped.is_ok_and(|status| !status.success()), "the last adapter was not ended and reaped");
    }

    pub(super) const HUNG: Duration = Duration::from_secs(50);
}
