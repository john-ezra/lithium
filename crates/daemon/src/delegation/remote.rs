//! An agent works on another machine only where the two machines' access lets it, and [`reach`] is the one way an
//! agent's call comes to a machine. A task delegated there before either changed is this daemon's own work, so
//! following and stopping it reach the machine all the same.
//!
//! The daemon reaches a thread there as any client of that machine does, with the requests a client sends, so
//! that machine keeps the thread and decides what it takes.

use super::{DelegationRequest, Questions, Refusal, TaskAgent, inline, kept, result, send_id_of, title};
use crate::connection::{Lines, Writer};
use crate::daemon::Daemon;
use crate::machines::{Machines, NoLink};
use crate::store::Store;
use crate::thread::{TaskStart, Thread};
use lithium_protocol::machines::{NoAgentWork, TAKE_WORK};
use lithium_protocol::runs::ListedThread;
use lithium_protocol::{
    ARCHIVE_SUBAGENTS, Call, ClientLine, ClientMessage, Commits, DaemonLine, DefaultModel, Defaults, Delivered, Ended,
    Failure, FailureKind, Hello, Incoming, ItemId, Joined, MemberId, ModelList, OrganizeAction, Project, ProjectFolder,
    ProjectId, ProjectRepository, ProxyConnection, Reads, RememberedChoice, Reply, RequestId, Selection, SendId,
    Source, StreamNumbers, Streamed, Subscription, Task, TaskOutcome, TaskStatus, Thread as Snapshot, ThreadEvent,
    ThreadId, ThreadUpdate, WORKFLOW_AGENT, Workspace, WorkspaceUpdate, decode, request,
};
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;

pub(crate) const FIRST_RETRY: Duration = Duration::from_secs(2);
pub(crate) const LONGEST_RETRY: Duration = Duration::from_secs(5 * 60);

/// Per task, from dialing the machine to its answer.
const TOLD_WITHIN: Duration = Duration::from_secs(5);

const MODELS_WITHIN: Duration = Duration::from_secs(10);

/// A thread on the far daemon, kept as its stream tells it.
pub(crate) struct FarThread {
    stream: RequestId,
    /// Of the stream's last item, which is the far daemon's count of the thread's changes.
    number: u64,
    thread: Snapshot,
}

impl FarThread {
    /// Folds the line in where it is of this thread's stream, and says how the stream ended where it did. An item not
    /// of its type ends it as failed.
    fn take(&mut self, line: &DaemonLine) -> Option<Ended<()>> {
        let DaemonLine::Stream { stream, line } = line else { return None };
        if *stream != self.stream {
            return None;
        }
        match line.read::<ThreadUpdate, ()>() {
            Ok(Streamed::Item(update)) => {
                if let Err(failure) = self.thread.take(update) {
                    return Some(Ended::Failed(failure));
                }
            }
            Ok(Streamed::End(end)) => return Some(end),
            Err(failure) => return Some(Ended::Failed(failure)),
        }
        self.number = line.number().unwrap_or(self.number);
        None
    }
}

pub(crate) struct RemoteDaemon {
    hello: Hello,
    member: MemberId,
    lines: Lines<ReadHalf<DuplexStream>>,
    parts: Incoming,
    writer: Writer<WriteHalf<DuplexStream>>,
    asked: u64,
    numbers: StreamNumbers,
}

/// `lasting` where trying again cannot help: the machine left the group, or its daemon speaks another protocol.
pub(crate) struct ReachFailure {
    /// Names the machine and says nothing of where it is, since an agent reads it.
    pub reason: String,
    pub lasting: bool,
}

impl ReachFailure {
    pub(crate) fn refusal(self) -> Refusal {
        Refusal::new(if self.lasting { "capability_denied" } else { "orchestration_error" }, self.reason)
    }
}

pub(crate) async fn reach(machines: &Arc<Machines>, machine: &str) -> Result<RemoteDaemon, ReachFailure> {
    let reason = match machines.agents_may_work(machine) {
        Ok(Ok(())) => return connect(machines, machine).await,
        Ok(Err(NoAgentWork::FromLimited)) => FROM_LIMITED.to_owned(),
        Ok(Err(NoAgentWork::TakesNone)) => takes_none(machine),
        Err(reason) => return Err(ReachFailure { reason, lasting: false }),
    };
    Err(ReachFailure { reason, lasting: true })
}

pub(crate) const FROM_LIMITED: &str = "This machine has limited access to its group: it takes work from the other \
                                       machines and sends none, so no agent here is offered another machine, \
                                       delegates a task to one, or reads a thread on one.";

fn takes_none(machine: &str) -> String {
    format!(
        "{machine} takes no work from agents on other machines: its switch \"{TAKE_WORK}\" is off, so no agent may be \
         delegated to it or read a thread on it. environment_links lists the machines agents here may work on."
    )
}

/// Whatever the two machines' access says; an agent's call goes through [`reach`].
async fn connect(machines: &Arc<Machines>, machine: &str) -> Result<RemoteDaemon, ReachFailure> {
    let unlinked = |none: NoLink| ReachFailure { reason: none.for_agent(), lasting: none.lasting() };
    let channel = machines.link(machine).await.map_err(unlinked)?;
    let member = channel.member_id();
    let (reader, writer) = tokio::io::split(channel.stream);
    let mut lines = Lines::new(reader);
    let mut writer = Writer::new(writer);
    let dropped = || ReachFailure { reason: format!("the link to {machine} dropped"), lasting: false };
    let hello = lines.next_line().await.map_err(|_| dropped())?.ok_or_else(dropped)?;
    let Some(hello) = decode::<Hello>(&hello).ok().filter(Hello::is_compatible) else {
        return Err(ReachFailure { reason: format!("the daemon of {machine} speaks another protocol"), lasting: true });
    };
    writer.send(&Hello::over_network()).await.map_err(|_| dropped())?;
    Ok(RemoteDaemon {
        member,
        lines,
        writer,
        parts: Incoming::default(),
        hello,
        asked: 0,
        numbers: StreamNumbers::default(),
    })
}

/// A direct copy starts on the machine holding the files. A machine with limited access also needs a full member
/// to approve any private files it is to receive, even where it clones the project itself.
pub(crate) async fn assign_checkout(
    daemon: &Arc<Daemon>,
    mut asked: request::AddCheckout,
    stop: &crate::child::watched::Stopping,
    tell: &tokio::sync::watch::Sender<crate::adding::Told>,
) -> Result<lithium_protocol::environment::CheckoutAdded, String> {
    let machines = &daemon.machines;
    let (destination, name, limited, mut far) = if let Some(target) = asked.copy_to.take() {
        let (name, limited) = machines.copy_destination(&asked.from.member, &target)?;
        let identity = asked.identity.ok_or("Update Lithium on the source machine before copying the project.")?;
        if daemon.project(asked.from.project).and_then(|project| project.identity) != Some(identity) {
            return Err("The source project changed. Choose it again before copying.".into());
        }
        let mut far = connect(machines, &name).await.map_err(|error| error.reason)?;
        far.check_owner(Some(&target)).map_err(|error| error.reason)?;
        tell.send_replace(Streamed::Item(lithium_protocol::environment::CheckoutStep {
            doing: "Copying current files".into(),
            ..Default::default()
        }));
        asked.folder = tokio::select! {
            copied = crate::copies::add(daemon, &mut far, asked.from.project, &asked.folder, identity) => copied?,
            () = stop.asked() => return Err(crate::git::checkout::STOPPED.to_owned()),
        };
        asked.register = true;
        (target, name, limited, far)
    } else {
        let target = asked.assign_to.take().expect("an assignment names a destination");
        let name = machines.limited_name(&target)?;
        let far = reach(machines, &name).await.map_err(|error| error.reason)?;
        far.check_owner(Some(&target)).map_err(|error| error.reason)?;
        if asked.register && !far.offers(lithium_protocol::PROJECT_IDENTITY) {
            return Err(format!("Update Lithium on {name} before linking an existing folder."));
        }
        (target, name, true, far)
    };
    let mut stopping = Some(request::StopCheckout { folder: asked.folder.clone(), copy_to: None });
    let mut files = asked.files.clone().filter(|_| limited);
    let from = asked.from.clone();
    let lost = || format!("The link to {name} dropped. Check the project's environment before running setup.");
    let stream = far.send(asked).await.map_err(|_| lost())?;
    far.reply::<()>(stream).await.map_err(|_| lost())?.map_err(|failure| failure.message)?;
    loop {
        let line = tokio::select! {
            line = far.next() => line.map_err(|_| lost())?.ok_or_else(lost)?,
            () = stop.asked(), if stopping.is_some() => {
                far.send(stopping.take().unwrap()).await.map_err(|_| lost())?;
                continue;
            }
        };
        let DaemonLine::Stream { stream: of, line } = line else { continue };
        if of != stream {
            continue;
        }
        match line.read::<lithium_protocol::environment::CheckoutStep, _>() {
            Ok(Streamed::Item(step)) => {
                let project = step.awaiting_files;
                tell.send_replace(Streamed::Item(step));
                if let Some(project) = project
                    && let Some(files) = files.take()
                {
                    let to = lithium_protocol::environment::CheckoutId { member: destination.clone(), project };
                    machines.assign_files(&from, &to, files).await?;
                }
            }
            Ok(Streamed::End(Ended::Completed(added))) => return Ok(added),
            Ok(Streamed::End(Ended::Failed(failure))) | Err(failure) => return Err(failure.message),
            Ok(Streamed::End(_)) => return Err(lost()),
        }
    }
}

impl RemoteDaemon {
    // Thread numbers are local. Reusing a machine's name must never retarget a saved task.
    fn check_owner(&self, owner: Option<&MemberId>) -> Result<(), ReachFailure> {
        if owner.is_some_and(|expected| *expected != self.member) {
            return Err(ReachFailure {
                reason: "The original machine for this task is no longer paired under that name.".into(),
                lasting: true,
            });
        }
        Ok(())
    }

    /// Whether its daemon offers a part of the protocol that not every daemon has.
    pub(crate) fn offers(&self, part: &str) -> bool {
        self.hello.offers(part)
    }

    /// The reply to a request that follows no thread.
    pub(crate) async fn ask<C: Call>(&mut self, asked: C) -> io::Result<Result<C::Reply, Failure>> {
        self.call(asked, None).await
    }

    /// The id its reply carries.
    pub(crate) async fn send(&mut self, message: impl Into<ClientMessage>) -> io::Result<RequestId> {
        let message = message.into();
        self.asked += 1;
        let id = RequestId(self.asked);
        self.writer.send(&ClientLine { id, message }).await?;
        Ok(id)
    }

    async fn next(&mut self) -> io::Result<Option<DaemonLine>> {
        let line = loop {
            let Some(line) = self.lines.next_line().await? else { return Ok(None) };
            if let Some(line) = self.parts.take(line) {
                break line;
            }
        };
        let unreadable = |error| io::Error::new(io::ErrorKind::InvalidData, format!("the far daemon sent {error}"));
        let line: DaemonLine = decode(&line).map_err(unreadable)?;
        self.numbers.check(&line).map_err(|skipped| io::Error::new(io::ErrorKind::InvalidData, skipped))?;
        Ok(Some(line))
    }

    /// Its reply, the thread followed kept as it stands meanwhile.
    async fn call<C: Call>(
        &mut self,
        asked: C,
        following: Option<&mut FarThread>,
    ) -> io::Result<Result<C::Reply, Failure>> {
        let request = self.send(asked).await?;
        self.until(following, |line| match line {
            DaemonLine::Reply(replied) if replied.request == request => Some(replied.read()),
            _ => None,
        })
        .await
    }

    /// Its reply, once the thread followed holds what the request changed in it: a reply can come ahead of the changes it
    /// tells of. A thread deleted meanwhile holds no more.
    async fn commit<C: Call<Kind = Commits>>(
        &mut self,
        asked: C,
        following: &mut FarThread,
    ) -> io::Result<Result<C::Reply, Failure>> {
        let request = self.send(asked).await?;
        let replied = |line| match line {
            DaemonLine::Reply(replied) if replied.request == request => Some(replied),
            _ => None,
        };
        let replied = self.until(Some(&mut *following), replied).await?;
        let changed = Source::Thread(following.thread.id);
        let reached = replied.at.points().iter().find(|point| point.source == changed).map_or(0, |point| point.number);
        while following.number < reached {
            let Some(line) = self.next().await? else {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the link dropped"));
            };
            if following.take(&line).is_some() {
                break;
            }
        }
        Ok(replied.read())
    }

    /// Of all that comes, the first `takes` takes, the thread followed kept as it stands meanwhile.
    async fn until<T>(
        &mut self,
        mut following: Option<&mut FarThread>,
        mut takes: impl FnMut(DaemonLine) -> Option<T>,
    ) -> io::Result<T> {
        loop {
            let Some(line) = self.next().await? else {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the link dropped"));
            };
            if let Some(thread) = following.as_deref_mut() {
                thread.take(&line);
            }
            if let Some(taken) = takes(line) {
                return Ok(taken);
            }
        }
    }

    /// The thread as the stream the request opens begins, which the connection then follows, or why not.
    async fn subscribe<S: Subscription<Item = ThreadUpdate, Outcome = ()>>(
        &mut self,
        asked: S,
    ) -> io::Result<Result<FarThread, Failure>> {
        let stream = self.send(asked).await?;
        if let Err(refused) = self.reply::<()>(stream).await? {
            return Ok(Err(refused));
        }
        self.until(None, |line| match line {
            DaemonLine::Stream { stream: of, line } if of == stream => Some(match line.read::<ThreadUpdate, ()>() {
                Ok(Streamed::Item(ThreadUpdate::Snapshot { thread })) => {
                    Ok(FarThread { stream, number: line.number().unwrap_or(0), thread: *thread })
                }
                Ok(Streamed::End(Ended::Failed(failure))) | Err(failure) => Err(failure),
                Ok(_) => Err(Failure::not_found("the thread was deleted as it was opened")),
            }),
            _ => None,
        })
        .await
    }

    /// The reply to a request [`Self::send`] sent before.
    pub(crate) async fn reply<T: DeserializeOwned>(&mut self, request: RequestId) -> io::Result<Result<T, Failure>> {
        self.until(None, |line| match line {
            DaemonLine::Reply(replied) if replied.request == request => Some(replied.read()),
            _ => None,
        })
        .await
    }

    pub(crate) async fn open(&mut self, thread: ThreadId) -> io::Result<Option<FarThread>> {
        Ok(self.subscribe(request::Open { thread, held: None }).await?.ok())
    }

    /// As it stands, read from its stream, which is left at once.
    pub(crate) async fn workspace(&mut self) -> io::Result<Workspace> {
        let stream = self.send(request::Workspace::default()).await?;
        let read = self.until(None, |line| match line {
            DaemonLine::Stream { stream: of, line } if of == stream => Some(line.read::<WorkspaceUpdate, ()>()),
            _ => None,
        });
        let first = read.await?;
        self.send(request::LeaveStream { stream }).await?;
        match first {
            Ok(Streamed::Item(WorkspaceUpdate::Snapshot { workspace })) => Ok(*workspace),
            Ok(Streamed::End(Ended::Failed(failure))) | Err(failure) => {
                Err(io::Error::new(io::ErrorKind::InvalidData, failure.message))
            }
            Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "the workspace's stream did not begin with it")),
        }
    }

    pub(crate) async fn models(&mut self, agent: &str) -> io::Result<Option<ModelList>> {
        let answered = self.call(request::Models { agent: agent.to_owned() }, None);
        match tokio::time::timeout(MODELS_WITHIN, answered).await {
            Ok(models) => models.map(Result::ok),
            Err(_) => Ok(None),
        }
    }
}

async fn opened(
    mut far: RemoteDaemon,
    machine: &str,
    thread: ThreadId,
    owner: Option<&MemberId>,
) -> Result<Option<(RemoteDaemon, FarThread)>, ReachFailure> {
    far.check_owner(owner)?;
    let dropped = |_| ReachFailure { reason: format!("the link to {machine} dropped"), lasting: false };
    Ok(far.open(thread).await.map_err(dropped)?.map(|thread| (far, thread)))
}

/// A thread of another machine as an agent's call reaches it: read as its stream tells it, and acted on as a client
/// of that machine acts.
pub(crate) struct Reached {
    machine: String,
    far: RemoteDaemon,
    thread: FarThread,
}

impl Reached {
    /// `owner` is the member a task names the thread by, which the machine of that name must still be.
    pub(crate) async fn open(
        machines: &Arc<Machines>,
        machine: &str,
        thread: ThreadId,
        owner: Option<&MemberId>,
    ) -> Result<Self, Refusal> {
        let far = reach(machines, machine).await.map_err(ReachFailure::refusal)?;
        match opened(far, machine, thread, owner).await {
            Ok(Some((far, thread))) => Ok(Self { machine: machine.to_owned(), far, thread }),
            Ok(None) => Err(Refusal::new("thread_not_found", format!("{machine} has no thread {}.", thread.0))),
            Err(unreached) => Err(unreached.refusal()),
        }
    }

    pub(crate) fn machine(&self) -> &str {
        &self.machine
    }

    /// As of the last request made of it.
    pub(crate) fn thread(&self) -> &Snapshot {
        &self.thread.thread
    }

    pub(crate) fn into_thread(self) -> Snapshot {
        self.thread.thread
    }

    /// Returns once the thread held here shows what the request changed. A link that drops first leaves unknown
    /// whether the machine took it.
    async fn commit<C: Call<Kind = Commits>>(&mut self, asked: C) -> Result<C::Reply, Refusal> {
        let answered = self.far.commit(asked, &mut self.thread).await;
        self.answered(answered)
    }

    /// Of a request that changes nothing the thread's stream carries.
    async fn call<C: Call<Kind = Reads>>(&mut self, asked: C) -> Result<C::Reply, Refusal> {
        let answered = self.far.call(asked, Some(&mut self.thread)).await;
        self.answered(answered)
    }

    fn answered<T>(&self, answered: io::Result<Result<T, Failure>>) -> Result<T, Refusal> {
        let machine = &self.machine;
        let dropped = |_| {
            let message = format!(
                "The link to {machine} dropped before it answered, so whether it took this is not known. Read the \
                 thread there before asking again."
            );
            Refusal::new("orchestration_error", message)
        };
        answered
            .map_err(dropped)?
            .map_err(|refused| Refusal::new("orchestration_error", format!("{machine} refused: {}", refused.message)))
    }

    /// Returns once the thread's stream has said more, which the thread held here then shows.
    pub(crate) async fn changed(&mut self) -> Result<(), Refusal> {
        let (machine, id) = (&self.machine, self.thread.thread.id.0);
        let dropped = || Refusal::new("orchestration_error", format!("The link to {machine} dropped. Ask again."));
        let line = self.far.next().await.map_err(|_| dropped())?.ok_or_else(dropped)?;
        match self.thread.take(&line) {
            None => Ok(()),
            Some(Ended::Deleted) => Err(Refusal::new("thread_not_found", format!("{machine} has no thread {id}."))),
            Some(_) => Err(dropped()),
        }
    }

    /// As [`request::Reply`] says.
    pub(crate) async fn reply(&mut self, item: ItemId, first: u32, replies: Vec<Reply>) -> Result<(), Refusal> {
        self.commit(request::Reply { thread: self.thread.thread.id, item, first, replies }).await
    }

    /// As [`request::EditWaiting`] says.
    pub(crate) async fn edit_waiting(&mut self, item: ItemId, text: String) -> Result<(), Refusal> {
        self.commit(request::EditWaiting { thread: self.thread.thread.id, item, text }).await
    }

    /// As [`request::RemoveWaiting`] says.
    pub(crate) async fn remove_waiting(&mut self, item: ItemId) -> Result<(), Refusal> {
        self.commit(request::RemoveWaiting { thread: self.thread.thread.id, item }).await
    }

    /// As [`request::MoveWaiting`] says.
    pub(crate) async fn move_waiting(&mut self, item: ItemId, before: Option<ItemId>) -> Result<(), Refusal> {
        self.commit(request::MoveWaiting { thread: self.thread.thread.id, item, before }).await
    }

    /// As [`request::SendNow`] says.
    pub(crate) async fn send_now(&mut self, item: ItemId, turn: ItemId) -> Result<(), Refusal> {
        self.call(request::SendNow { thread: self.thread.thread.id, item, turn }).await
    }

    /// As [`request::AgentInterrupt`] says.
    pub(crate) async fn interrupt(&mut self, turn: ItemId) -> Result<(), Refusal> {
        self.commit(request::AgentInterrupt { thread: self.thread.thread.id, turn }).await
    }

    /// As [`request::Stop`] says.
    pub(crate) async fn stop(&mut self) -> Result<(), Refusal> {
        self.commit(request::Stop { thread: self.thread.thread.id }).await
    }

    /// Sends the thread a message of `parent`'s agent, steering the turn `steer` opened where it still runs, or ending
    /// the turn it runs as [`request::AgentSend::restart`] says. `None` where the thread was deleted meanwhile. With
    /// the message comes the task of `parent`'s it is part of: a message to a thread `parent` delegated to, once that
    /// task has ended, starts a new task as one to a child on this machine does, followed to its end as the first was.
    /// Only this machine can make it one, since the thread's parent is here.
    pub(crate) async fn send(
        self,
        daemon: &Daemon,
        parent: &Arc<Thread>,
        text: String,
        steer: Option<ItemId>,
        restart: bool,
    ) -> Result<Option<(Delivered, Option<u32>)>, Refusal> {
        let message = SendId::new().map_err(unsent)?;
        self.send_as(daemon, parent, text, message, steer, restart).await
    }

    /// As [`Self::send`], of the message named `message`, which the thread has yet to hold.
    async fn send_as(
        mut self,
        daemon: &Daemon,
        parent: &Arc<Thread>,
        text: String,
        message: SendId,
        steer: Option<ItemId>,
        restart: bool,
    ) -> Result<Option<(Delivered, Option<u32>)>, Refusal> {
        let send = request::Send {
            thread: self.thread.thread.id,
            text,
            send_id: message,
            agent: None,
            selection: None,
            attachments: Vec::new(),
            steer,
        };
        let open = self.task_of(parent).filter(|task| task.ended.is_none()).map(|task| task.id);
        let Some(delivered) = self.commit(request::AgentSend { send, restart }).await? else { return Ok(None) };
        // One that found the thread at work is part of the work the task open then stood for, which may have ended, and
        // the task with it, before the machine answered.
        let joined = |task: &Task| delivered.joined != Joined::Started && open == Some(task.id);
        let task = match self.task_of(parent) {
            None => None,
            Some(task) if task.ended.is_none() || joined(&task) => Some(task.id),
            Some(ended) => self.follow_up(daemon, parent, ended, message),
        };
        Ok(Some((delivered, task)))
    }

    /// The newest task `parent` delegated to the thread.
    fn task_of(&self, parent: &Thread) -> Option<Task> {
        parent.tasks().last_on(&self.machine, self.thread.thread.id)
    }

    /// A new task of `parent`'s for the thread, which `ended` was delegated to. It begins with `message`, and is titled
    /// as the thread is by now, as one for a child on this machine is.
    fn follow_up(&self, daemon: &Daemon, parent: &Arc<Thread>, ended: Task, message: SendId) -> Option<u32> {
        let title = self.thread.thread.title().into_owned();
        let again = |id, after| Task {
            id,
            child_message: Some(message),
            title,
            after,
            request: None,
            ended: None,
            delivered: None,
            progress: None,
            started: None,
            ..ended
        };
        let task = match parent.tasks().start(None, again) {
            Ok(TaskStart::New(task) | TaskStart::Again(task)) => task,
            Err(_) => {
                eprintln!("lithiumd: a follow-up task of thread {} could not be kept", parent.id().0);
                return None;
            }
        };
        let (machines, store) = (daemon.machines.clone(), daemon.store().clone());
        tokio::spawn(follow(machines, store, parent.clone(), task.id));
        Some(task.id)
    }
}

fn unsent(why: io::Error) -> Refusal {
    Refusal::new("internal_error", format!("Lithium could not send the message: {why}"))
}

/// Names a start or a message that a call of `parent`'s sends another machine, which takes each once however often it
/// comes. A call named `request` names what it sends the same each time it is made, so that one made again, after a
/// daemon that stopped part way, finds there what it had sent. The name is made from the id `parent` was started by,
/// which no other thread of any machine has: thread numbers are each machine's own, and two machines' calls would
/// otherwise name theirs alike. It is random where the call has no name, or the thread is from before threads kept
/// that id.
fn sent_as(parent: &Thread, request: Option<&str>, part: &str) -> io::Result<SendId> {
    match (parent.started_by(), request) {
        (Some(thread), Some(request)) => Ok(send_id_of(&format!("{thread}:{part}:{request}"))),
        _ => SendId::new(),
    }
}

/// The name of the message that `parent`'s call named `request` sends another machine, by [`delegate`] to a thread it
/// starts there and by [`send_once`] to one it started before.
pub(crate) fn message_of(parent: &Thread, request: &str) -> io::Result<SendId> {
    sent_as(parent, Some(request), "message")
}

/// Waits before `machine` is tried again: until its link is back, or for `wait`, which is longer each time up to the
/// longest.
pub(crate) async fn before_retry(machines: &Machines, machine: &str, wait: &mut Duration) {
    if tokio::time::timeout(*wait, machines.reconnected(machine)).await.is_ok() {
        *wait = FIRST_RETRY;
    } else {
        *wait = (*wait * 2).min(LONGEST_RETRY);
    }
}

/// Sends the thread of `machine` that `parent` delegated to a later message of `parent`'s, for the call named
/// `request`, and returns the task the message is part of, as [`Reached::send`] says. The call made again is answered
/// with that task and sends nothing: a daemon here that stops leaves the thread there at work, so what the message
/// began is waited for, where a thread of this machine would be given it again.
pub(crate) async fn send_once(
    daemon: &Daemon,
    parent: &Arc<Thread>,
    (machine, thread): (&str, ThreadId),
    text: String,
    request: &str,
) -> Result<Task, Refusal> {
    let gone = || Refusal::new("thread_not_found", format!("{machine} has no thread {}.", thread.0));
    let last = parent.tasks().last_on(machine, thread).ok_or_else(gone)?;
    let message = message_of(parent, request).map_err(unsent)?;
    let begun = parent.tasks().begun_by(Some(machine), thread, message);
    if let Some(task) = begun.and_then(|task| parent.tasks().get(task)) {
        return Ok(task);
    }
    let reached = Reached::open(&daemon.machines, machine, thread, last.member.as_ref()).await?;
    let task = match reached.thread().holds(message) {
        // The daemon stopped after the thread took the message and before that was a task of `parent`.
        true => reached.follow_up(daemon, parent, last, message),
        false => reached.send_as(daemon, parent, text, message, None, false).await?.ok_or_else(gone)?.1,
    };
    let not_kept = || Refusal::new("internal_error", "Lithium could not keep the task.");
    task.and_then(|task| parent.tasks().get(task)).ok_or_else(not_kept)
}

pub(crate) async fn read(
    machines: &Arc<Machines>,
    machine: &str,
    thread: ThreadId,
    owner: Option<&MemberId>,
) -> Result<Snapshot, Refusal> {
    Reached::open(machines, machine, thread, owner).await.map(Reached::into_thread)
}

/// The threads of `machine` as [`request::ListThreads`] gives them, and `None` where it has no such project.
pub(crate) async fn listed(
    machines: &Arc<Machines>,
    machine: &str,
    project: Option<ProjectId>,
) -> Result<Option<Vec<ListedThread>>, Refusal> {
    let mut far = reach(machines, machine).await.map_err(ReachFailure::refusal)?;
    let dropped = |_| Refusal::new("orchestration_error", format!("The link to {machine} dropped. Ask again."));
    match far.call(request::ListThreads { project }, None).await.map_err(dropped)? {
        Ok(listed) => Ok(Some(listed)),
        Err(Failure { kind: FailureKind::NotFound, .. }) => Ok(None),
        Err(refused) => Err(Refusal::new("orchestration_error", format!("{machine} refused: {}", refused.message))),
    }
}

pub(crate) enum Checkout {
    List,
    Clone(String),
    Register(String),
    Copy(String),
}

pub(crate) async fn project_checkout(
    daemon: &Daemon,
    parent: &Thread,
    machine: &str,
    checkout: Checkout,
) -> Result<Vec<ProjectFolder>, Refusal> {
    let mut far = reach(&daemon.machines, machine).await.map_err(ReachFailure::refusal)?;
    let project =
        daemon.project(parent.project()).ok_or_else(|| Refusal::new("target_required", "Choose a project."))?;
    let (folder, register) = match checkout {
        Checkout::List => (None, false),
        Checkout::Clone(folder) => (Some(folder), false),
        Checkout::Register(folder) => {
            if !far.offers(lithium_protocol::PROJECT_IDENTITY) {
                return Err(Refusal::new(
                    "target_required",
                    "Update Lithium on the destination before linking a folder.",
                ));
            }
            (Some(folder), true)
        }
        Checkout::Copy(folder) => {
            let identity = project
                .identity
                .ok_or_else(|| Refusal::new("target_required", "Reopen this project before copying it."))?;
            let copied = crate::copies::add(daemon, &mut far, project.id, &folder, identity)
                .await
                .map_err(|why| Refusal::new("invalid_request", why))?;
            (Some(copied), true)
        }
    };
    let remote = if register || (folder.is_none() && far.offers(lithium_protocol::PROJECT_IDENTITY)) {
        String::new()
    } else {
        let Some(remote) = daemon.git().checkout_remote(std::path::Path::new(&project.folder)).await else {
            return Err(Refusal::new(
                "target_required",
                "Cloning requires a Git remote. Use copy: true to send current files or register: true to link \
                 an existing folder.",
            ));
        };
        remote.url
    };
    let asked = request::ProjectCheckout { remote, folder, register, identity: project.identity };
    far.call(asked, None)
        .await
        .map_err(|_| {
            Refusal::new(
                "orchestration_error",
                format!("The link to {machine} dropped. Check the project there again."),
            )
        })?
        .map_err(|why| Refusal::new("invalid_request", why.message))
}

/// A call made again with the same `request` is answered with the task it started.
pub(crate) async fn delegate(
    daemon: &Arc<Daemon>,
    parent: Arc<Thread>,
    machine: String,
    project: Option<ProjectId>,
    asked: DelegationRequest,
) -> Result<Task, Refusal> {
    if asked.worktree {
        let message = "A task on another machine runs in that machine's project folder; isolation \"worktree\" is not \
                       supported there. Omit isolation.";
        return Err(Refusal::new("invalid_request", message));
    }
    let again = |thread: &Snapshot| {
        let request = asked.request.as_ref()?;
        thread.tasks.iter().find(|task| task.request.as_ref() == Some(request)).cloned()
    };
    if let Some(task) = parent.read(again).flatten() {
        return Ok(task);
    }
    let (parent_agent, _) = parent.runs_on();
    let held = parent.selection().unwrap_or_default();
    let chosen = match asked.agent {
        TaskAgent::Named(agent) => Some(agent),
        TaskAgent::Parents => Some(parent_agent.clone()),
        TaskAgent::Projects => None,
    };
    let (mode, plan) = (asked.mode.unwrap_or(held.mode), asked.plan.unwrap_or(held.plan));
    super::within(&held, mode, plan)?;

    let mut far = reach(&daemon.machines, &machine).await.map_err(ReachFailure::refusal)?;
    let dropped = |_: io::Error| Refusal::new("orchestration_error", format!("The link to {machine} dropped."));
    let there = far.workspace().await.map_err(dropped)?;
    if chosen.as_deref() == Some(WORKFLOW_AGENT) {
        let message = "A workflow runs on the machine of the thread that delegates to it. Omit target.environmentId, or \
                       delegate to an agent there and have it run the workflow.";
        return Err(Refusal::new("invalid_request", message));
    }
    if let Some(agent) = chosen.as_ref().filter(|agent| !there.agents.contains(agent)) {
        let message = format!(
            "{machine} has no agent named {agent:?}. It has {}. Use orchestrator_capabilities for that machine and set target.agent to its agent ID. Separate accounts have machine-specific IDs.",
            there.agents.join(", ")
        );
        return Err(Refusal::new("invalid_request", message));
    }
    let project = match project {
        Some(id) => there.projects.iter().find(|project| project.id == id).cloned().ok_or_else(|| {
            let message = format!("{machine} has no project {}. Its projects: {}.", id.0, named(&there.projects));
            Refusal::new("invalid_request", message)
        })?,
        None => matching(daemon, &parent, &mut far, &machine, &there.projects).await?,
    };
    let (agent, asked_model) = match chosen {
        Some(agent) => (agent, asked.model),
        None => {
            let (agent, started) = starts_on(&there, &project.defaults).ok_or_else(|| {
                let message = format!("{machine} offers no agent. Enable a provider in that machine's settings.");
                Refusal::new("invalid_request", message)
            })?;
            let speed = super::held_speed(daemon, &there.accounts, &agent);
            let model = asked.model.or_started(started, speed.as_ref());
            (agent, model)
        }
    };
    let list = match asked_model.needs_list() {
        true => far.models(&agent).await.map_err(dropped)?,
        false => daemon.agents().held_models(&agent),
    };
    let same_agent = (agent == parent_agent).then_some(&held);
    let speed = super::held_speed(daemon, &there.accounts, &agent);
    let (model, options) = asked_model.settle(same_agent, list.as_ref(), speed)?;
    let selection = there.choosing.contains(&agent).then_some(Selection { model, mode, plan, options });
    let title = title(asked.title.as_deref(), &asked.task);
    let prompt = match asked.role.as_deref() {
        None | Some("general") => asked.task,
        Some(role) => format!("Act as the {role} sub-agent for this task.\n\n{}", asked.task),
    };

    // A call made again after the daemon stopped between the thread's start there and the task's keeping here finds
    // that thread, and the message in it, and starts no second one.
    let unstarted = |why: io::Error| Refusal::new("internal_error", format!("Lithium could not start the task: {why}"));
    let request = asked.request.as_deref();
    let start = sent_as(&parent, request, "start").map_err(unstarted)?;
    let message = sent_as(&parent, request, "message").map_err(unstarted)?;
    let first = Some(prompt.clone());
    let starting = request::Start {
        agent: Some(agent.clone()),
        selection: selection.clone(),
        folder: project.folder,
        worktree: None,
        first,
        send_id: start,
    };
    let for_workflow = parent_agent == WORKFLOW_AGENT;
    let started = far.subscribe(request::StartTask { start: starting, for_workflow }).await.map_err(dropped)?;
    let child = started.map_err(|failure| {
        let reason = failure.message;
        Refusal::new("invalid_request", format!("{machine} did not start the task's thread: {reason}"))
    })?;
    let id = child.thread.id;
    // Its conversation stays there. What it comes to is asked for as it is followed.
    far.send(request::LeaveStream { stream: child.stream }).await.map_err(dropped)?;
    // Named as the task is, so that the thread shows there by what it is for.
    let renaming = request::Organize { thread: id, change: OrganizeAction::Rename(title.clone()) };
    let _ = far.call(renaming, None).await.map_err(dropped)?;
    let send = request::Send {
        agent: Some(agent.clone()),
        thread: id,
        text: prompt,
        send_id: message,
        selection: selection.clone(),
        attachments: Vec::new(),
        steer: None,
    };
    // Answered once the thread holds the message, so that it is not yet settled when it is followed.
    let prompt = request::AgentSend { send, restart: false };
    far.call(prompt, None).await.map_err(dropped)?.map_err(|refused| {
        let reason = refused.message;
        Refusal::new("internal_error", format!("{machine} did not take the task's message: {reason}"))
    })?;

    let begun = parent.tasks().start(asked.request.as_deref(), |task, after| Task {
        id: task,
        child: id,
        child_message: Some(message),
        machine: Some(machine.clone()),
        member: Some(far.member.clone()),
        title,
        agent,
        selection,
        request: asked.request.clone(),
        after,
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
    });
    let task = match begun {
        Ok(TaskStart::New(task)) => task,
        Ok(TaskStart::Again(task)) => return Ok(task),
        Err(why) => {
            // Nothing here follows a thread no task was recorded for, so it is stopped there.
            let _ = far.send(request::Stop { thread: id }).await;
            return Err(Refusal::new("internal_error", format!("Lithium could not keep the task: {why}")));
        }
    };
    let (machines, store) = (daemon.machines.clone(), daemon.store().clone());
    tokio::spawn(follow(machines, store, parent, task.id));
    Ok(task)
}

/// What a thread of a project with `defaults` starts on there where nothing names an agent, as [`Daemon::starts_on`]
/// decides it for a project of this machine, from what that machine tells a client of itself: the project's default,
/// or else the agent last used or the first offered, with the model and options last chosen for it, through the proxy
/// connection the machine prefers. `None` where it offers no agent.
fn starts_on(there: &Workspace, defaults: &Defaults) -> Option<(String, Selection)> {
    let offered = |agent: &String| there.agents.contains(agent);
    if let Some(DefaultModel { agent, model, options }) = defaults.model.clone().filter(|own| offered(&own.agent)) {
        return Some((agent, Selection { model: Some(model), options, ..Selection::default() }));
    }
    let agent = there.last_agent.clone().filter(offered).or_else(|| there.agents.first().cloned())?;
    let started = there.remembered.get(&agent).map(RememberedChoice::selection).unwrap_or_default();
    Some((ProxyConnection::preferred_agent(&there.proxies, &there.accounts, agent), started))
}

/// The project of `parent` on that machine.
async fn matching(
    daemon: &Daemon,
    parent: &Thread,
    far: &mut RemoteDaemon,
    machine: &str,
    projects: &[Project],
) -> Result<Project, Refusal> {
    let dropped = |_| Refusal::new("orchestration_error", format!("The link to {machine} dropped."));
    match counterpart(daemon, parent.project(), far, projects).await.map_err(dropped)? {
        Counterpart::One(project) => Ok(project),
        Counterpart::Unknown => {
            let message = format!(
                "Pass target.projectId: this thread's project has no known folder on {machine}. Its projects: {}.",
                named(projects)
            );
            Err(Refusal::new("target_required", message))
        }
        Counterpart::None => {
            let message = format!(
                "This project has no folder on {machine}. Use project_checkout with environmentId and folder to \
                 copy, clone or register it, or pass target.projectId for another project. Its projects: {}.",
                named(projects)
            );
            Err(Refusal::new("invalid_request", message))
        }
        Counterpart::Several(several) => {
            let message = format!(
                "Several folders on {machine} belong to this project: {}. Pass target.projectId.",
                named(&several)
            );
            Err(Refusal::new("invalid_request", message))
        }
    }
}

/// The project's folder on the destination machine.
pub(crate) enum Counterpart {
    One(Project),
    Unknown,
    None,
    Several(Vec<Project>),
}

/// Match the project even from a worktree. An independently added clone may be waiting on
/// its first catalogue exchange. A Git hint never supersedes an established project relationship.
pub(crate) async fn counterpart(
    daemon: &Daemon,
    project: ProjectId,
    far: &mut RemoteDaemon,
    projects: &[Project],
) -> io::Result<Counterpart> {
    let Some(here) = daemon.project(project) else { return Ok(Counterpart::Unknown) };
    let known = daemon.machines.matching_folders(project, &far.member);
    let mut matches: Vec<_> = projects
        .iter()
        .filter(|p| known.contains(&p.id) || (here.identity.is_some() && here.identity == p.identity))
        .collect();
    if matches.is_empty() && projects.iter().any(|p| !here.linked || !p.linked) {
        let Some(repository) = daemon.git().repository(std::path::Path::new(&here.folder)).await else {
            return Ok(Counterpart::Unknown);
        };
        let listed: Vec<ProjectRepository> = far.call(request::Repositories {}, None).await?.unwrap_or_default();
        matches = projects
            .iter()
            .filter(|p| {
                (!here.linked || !p.linked)
                    && listed.iter().any(|of| of.project == p.id && of.repository.as_ref() == Some(&repository))
            })
            .collect();
    }
    Ok(match matches[..] {
        [project] => Counterpart::One(project.clone()),
        [] => Counterpart::None,
        _ => Counterpart::Several(matches.into_iter().cloned().collect()),
    })
}

pub(crate) fn named(projects: &[Project]) -> String {
    let named: Vec<String> = projects.iter().map(|project| format!("{} ({})", project.title, project.id.0)).collect();
    if named.is_empty() { "none".to_owned() } else { named.join(", ") }
}

enum Followed {
    Settled(TaskOutcome),
    Gone,
    EndedHere,
    Dropped,
}

pub(crate) async fn follow(machines: Arc<Machines>, store: Store, parent: Arc<Thread>, task: u32) {
    let mut wait = FIRST_RETRY;
    // Kept across reconnections, so that a question is told once.
    let mut questions = Questions::default();
    let (machine, (status, text)) = loop {
        let Some(held) = parent.tasks().get(task).filter(|task| task.ended.is_none()) else { return };
        let (Some(machine), agent) = (held.machine, held.agent) else { return };
        let requested = held.selection.and_then(|selection| selection.model);
        let reached = match connect(&machines, &machine).await {
            Ok(far) => far.check_owner(held.member.as_ref()).map(|()| far),
            Err(unreached) => Err(unreached),
        };
        match reached {
            Ok(mut far) => {
                wait = FIRST_RETRY;
                let asked = request::FollowTask { thread: held.child, message: held.child_message };
                match watch(&mut far, asked, &parent, task, &mut questions).await {
                    Followed::Settled(outcome) => {
                        let models = async { far.models(&agent).await.ok().flatten() };
                        break (machine, result(outcome, requested.as_deref(), models).await);
                    }
                    Followed::Gone => break (machine.clone(), gone(&machine, held.child)),
                    Followed::EndedHere => return,
                    Followed::Dropped => {}
                }
            }
            Err(ReachFailure { reason, lasting: true }) => break (machine, (TaskStatus::Failed, reason)),
            Err(ReachFailure { lasting: false, .. }) => {}
        }
        parent.tasks().progress(task, "Connection lost, waiting to reconnect".to_owned(), false);
        before_retry(&machines, &machine, &mut wait).await;
    };
    // A thread told to stop as its machine is switched off settles here too, and its task ends as that says,
    // whichever of the two ends it.
    let (status, text) = match machines.going_off(&machine) {
        true => switched_off(&machine, true),
        false => (status, text),
    };
    let result = kept(&store, parent.id(), text).await;
    parent.tasks().end(task, status, result);
}

fn gone(machine: &str, thread: ThreadId) -> (TaskStatus, String) {
    (TaskStatus::Failed, format!("The thread {} on {machine} was deleted before its task ended.", thread.0))
}

/// Stops the thread there first if the task was cancelled here while no link carried the stop.
async fn watch(
    far: &mut RemoteDaemon,
    asked: request::FollowTask,
    parent: &Thread,
    task: u32,
    questions: &mut Questions,
) -> Followed {
    let Some(mut events) = parent.events() else { return Followed::EndedHere };
    if parent.tasks().disposed(task) && far.send(request::Stop { thread: asked.thread }).await.is_err() {
        return Followed::Dropped;
    }
    let Ok(stream) = far.send(asked).await else { return Followed::Dropped };
    let mut progress = super::Progress { line: parent.tasks().get(task).and_then(|task| task.progress), active: false };
    loop {
        tokio::select! {
            line = far.next() => match line {
                Ok(Some(DaemonLine::Reply(replied))) if replied.request == stream && replied.read::<()>().is_err() => {
                    return Followed::Gone;
                }
                Ok(Some(DaemonLine::Stream { stream: of, line })) if of == stream => match line.read() {
                    Ok(Streamed::Item(outline)) => {
                        progress.show(parent, task, &outline);
                        questions.tell(parent, task, &outline);
                    }
                    Ok(Streamed::End(Ended::Completed(outcome))) => return Followed::Settled(outcome),
                    Ok(Streamed::End(Ended::Deleted)) => return Followed::Gone,
                    Ok(Streamed::End(_)) | Err(_) => return Followed::Dropped,
                },
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return Followed::Dropped,
            },
            event = events.recv() => match event {
                Ok(ThreadEvent::TaskEnded { task: ended, .. }) if ended == task => return Followed::EndedHere,
                Ok(_) | Err(RecvError::Lagged(_)) => {
                    if parent.tasks().get(task).is_none_or(|held| held.ended.is_some()) {
                        return Followed::EndedHere;
                    }
                }
                Err(RecvError::Closed) => return Followed::EndedHere,
            },
        }
    }
}

/// Collect only from parents actually deleted, and reach each owner once even for a whole project.
#[derive(Default)]
pub(crate) struct Archives(BTreeMap<MemberId, HashSet<ThreadId>>);

impl Archives {
    pub(crate) fn include(&mut self, parent: &Thread) {
        for (owner, child) in parent.tasks().completed_remote() {
            self.0.entry(owner).or_default().insert(child);
        }
    }

    pub(crate) async fn send(self, machines: &Arc<Machines>) {
        let mut sending = JoinSet::new();
        for (owner, children) in self.0 {
            let asked = request::ArchiveSubagents { threads: children.into_iter().collect() };
            sending.spawn(archive_children(machines.clone(), owner, asked));
        }
        // A disconnected owner must not hold up deletion. The retry lives only as long as this daemon.
        let drain = async { while sending.join_next().await.is_some() {} };
        let _ = tokio::time::timeout(TOLD_WITHIN, drain).await;
        sending.detach_all();
    }
}

async fn archive_children(machines: Arc<Machines>, owner: MemberId, asked: request::ArchiveSubagents) {
    let mut wait = FIRST_RETRY;
    loop {
        let Ok(group) = machines.list() else { return };
        let Some(Some(machine)) = group.member_names.get(&owner) else { return };
        match connect(&machines, machine).await {
            Ok(mut far) => {
                if far.check_owner(Some(&owner)).is_err()
                    || !far.hello.capabilities.iter().any(|name| name == ARCHIVE_SUBAGENTS)
                {
                    return;
                }
                if let Ok(Ok(reply)) = tokio::time::timeout(TOLD_WITHIN, far.call(asked.clone(), None)).await {
                    if let Err(why) = reply {
                        eprintln!("lithiumd: could not archive subagents on {machine}: {}", why.message);
                    }
                    return;
                }
            }
            Err(failure) if failure.lasting => return,
            Err(_) => {}
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(LONGEST_RETRY);
    }
}

pub(crate) fn cancel(machines: Arc<Machines>, parent: Arc<Thread>, task: &Task, reason: Option<String>) {
    parent.tasks().dispose(task.id);
    let (Some(machine), None) = (task.machine.clone(), &task.ended) else { return };
    let (id, child, owner) = (task.id, task.child, task.member.clone());
    tokio::spawn(async move {
        let cancelled = reason.map_or_else(|| "Cancelled.".to_owned(), |reason| format!("Cancelled: {reason}"));
        let text = match stop(&machines, &machine, child, owner.as_ref()).await {
            Ok(()) => cancelled,
            Err(why) => format!("{cancelled} It could not be stopped on {machine} and may still run there: {why}"),
        };
        parent.tasks().end(id, TaskStatus::Cancelled, inline(text));
    });
}

async fn stop(
    machines: &Arc<Machines>,
    machine: &str,
    thread: ThreadId,
    owner: Option<&MemberId>,
) -> Result<(), String> {
    let mut far = connect(machines, machine).await.map_err(|unreached| unreached.reason)?;
    far.check_owner(owner).map_err(|unreached| unreached.reason)?;
    // Replied to once the far daemon has carried the stop out, whether or not it still has the thread.
    far.call(request::Stop { thread }, None).await.map(|_| ()).map_err(|error| error.to_string())
}

/// Ending each here wakes its parent, which did not ask for it. Returns how many tasks the machine took the stop of,
/// and how many it did not.
pub(crate) async fn tell_to_stop(daemon: &Daemon, machine: &str) -> (u32, u32) {
    let mut telling = JoinSet::new();
    for parent in daemon.threads() {
        for task in parent.tasks().unended().into_iter().filter(|task| task.machine.as_deref() == Some(machine)) {
            let (machines, machine, parent) = (daemon.machines.clone(), machine.to_owned(), parent.clone());
            telling.spawn(async move {
                let stopping = stop(&machines, &machine, task.child, task.member.as_ref());
                let told = tokio::time::timeout(TOLD_WITHIN, stopping).await.is_ok_and(|took| took.is_ok());
                let (status, text) = switched_off(&machine, told);
                parent.tasks().end(task.id, status, inline(text));
                told
            });
        }
    }
    let (mut told, mut not_told) = (0, 0);
    while let Some(took) = telling.join_next().await {
        *if took.unwrap_or(false) { &mut told } else { &mut not_told } += 1;
    }
    (told, not_told)
}

/// Names the machine as the agent does, and nothing of where it is.
fn switched_off(machine: &str, told: bool) -> (TaskStatus, String) {
    let cancelled = format!("Cancelled: {machine} was switched off on this machine.");
    let text = match told {
        true => cancelled,
        false => format!("{cancelled} It could not be reached to be told to stop, so the task may still run there."),
    };
    (TaskStatus::Cancelled, text)
}
