//! Delegation to another machine, as T3 Code's remote delegation: the task's child is an ordinary thread of the daemon
//! of another member of this machine's group, started there through a link as the interface starts one, on that machine's own
//! agents, in its project of the parent's repository, given the task's text and what it runs on and nothing else. The
//! parent keeps the task as it keeps any, naming the machine and the thread there, and this daemon follows that thread
//! over a link until it settles, then ends the task with what it came to, so that the parent is woken as for a child of
//! its own. A link that drops, or a daemon of either machine that restarts, is followed again, backing off from two
//! seconds to five minutes; a machine removed from the group, here or by any member, or a thread deleted there, fails the
//! task. A machine being switched off has each task delegated there told to stop first, as [`tell_to_stop`] says.
//!
//! An agent works on another machine only where this machine's agent link to it is on, and [`reach`], the one way an
//! agent's call comes to a machine, refuses it otherwise. A task delegated there before the link went off is not the
//! agent's call but this daemon's own work, so following it and stopping it reach the machine all the same, as T3
//! Code follows a task to its end once its linked environments are switched off.

use super::{Asked, Refusal, inline, kept, result, title};
use crate::connection::{Lines, Writer};
use crate::daemon::Daemon;
use crate::machines::{Machines, NoLink, carry};
use crate::store::Store;
use crate::thread::{Begun, Thread};
use lithium_protocol::{
    ClientMessage, DaemonMessage, Hello, ModelList, Options, Organize, Project, ProjectId, ProjectRepository,
    Selection, SendId, Task, TaskStatus, Thread as Snapshot, ThreadEvent, ThreadId, decode,
};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;

/// How long a follow waits before it tries again a machine that did not answer, at first and at most.
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LONGEST_RETRY: Duration = Duration::from_secs(5 * 60);

/// How many bytes of a connection may wait between this daemon and the link that carries it.
const BETWEEN: usize = 64 * 1024;

/// How long switching a machine off gives that machine to take the stop of one task delegated there, from dialing it
/// to its answer.
const TOLD_WITHIN: Duration = Duration::from_secs(5);

/// How long a call waits for the models of an agent on another machine.
const MODELS_WITHIN: Duration = Duration::from_secs(10);

/// A connection to the daemon of another machine, over a link, as a client of that daemon.
pub(crate) struct Far {
    lines: Lines<ReadHalf<DuplexStream>>,
    writer: Writer<WriteHalf<DuplexStream>>,
}

/// Why another machine's daemon gave no connection: for a while, as a machine asleep, or `lasting`, as one that
/// removed from the group, or whose daemon speaks another protocol.
pub(crate) struct Unreached {
    /// In words an agent may read, which name the machine and say nothing of where it is.
    pub reason: String,
    pub lasting: bool,
}

impl Unreached {
    /// The refusal of a call that needed the machine.
    pub(crate) fn refusal(self) -> Refusal {
        Refusal::new(if self.lasting { "capability_denied" } else { "orchestration_error" }, self.reason)
    }
}

/// A connection, for an agent of this machine, to the daemon of the member this one knows as `machine`, once each
/// has said hello; refused where this machine's agent link to it is off.
pub(crate) async fn reach(machines: &Arc<Machines>, machine: &str) -> Result<Far, Unreached> {
    match machines.agent_link(machine) {
        Ok(Some(false)) => return Err(Unreached { reason: not_linked(machine), lasting: true }),
        Ok(_) => {}
        Err(reason) => return Err(Unreached { reason, lasting: false }),
    }
    connect(machines, machine).await
}

/// What an agent is told of `machine`, whose agent link is off, in T3 Code's words for an environment not linked.
fn not_linked(machine: &str) -> String {
    format!(
        "This machine is not linked to {machine} for its agents, so no agent here works there: the user turns it \
         on under Agent links on the machines page. environment_links lists the machines agents here may work on."
    )
}

/// A connection to the daemon of the member this one knows as `machine`, once each has said hello, whatever its
/// agent link says.
async fn connect(machines: &Arc<Machines>, machine: &str) -> Result<Far, Unreached> {
    let unlinked = |none: NoLink| Unreached { reason: none.for_agent(), lasting: none.lasting() };
    let channel = machines.link(machine).await.map_err(unlinked)?;
    let (here, far) = tokio::io::duplex(BETWEEN);
    let (reader, writer) = tokio::io::split(here);
    // Ends once the connection is dropped, or the link fails, which ends the connection.
    tokio::spawn(async move { carry(channel, reader, writer).await });
    let (reader, writer) = tokio::io::split(far);
    let mut far = Far { lines: Lines::new(reader), writer: Writer::new(writer) };
    let dropped = || Unreached { reason: format!("the link to {machine} dropped"), lasting: false };
    let hello = far.lines.next_line().await.map_err(|_| dropped())?.ok_or_else(dropped)?;
    if !decode::<Hello>(&hello).is_ok_and(|hello| hello.is_compatible()) {
        return Err(Unreached { reason: format!("the daemon of {machine} speaks another protocol"), lasting: true });
    }
    far.writer.send(&Hello::current()).await.map_err(|_| dropped())?;
    Ok(far)
}

impl Far {
    pub(crate) async fn send(&mut self, message: &ClientMessage) -> io::Result<()> {
        self.writer.send(message).await
    }

    /// The far daemon's next message, or `None` once the connection has ended.
    async fn next(&mut self) -> io::Result<Option<DaemonMessage>> {
        let Some(line) = self.lines.next_line().await? else { return Ok(None) };
        let unreadable = |error| io::Error::new(io::ErrorKind::InvalidData, format!("the far daemon sent {error}"));
        decode(&line).map(Some).map_err(unreadable)
    }

    /// The first of the far daemon's next messages that `answers` takes, applying each event of `following` to it.
    async fn answer<T>(
        &mut self,
        mut following: Option<&mut Snapshot>,
        mut answers: impl FnMut(DaemonMessage) -> Option<T>,
    ) -> io::Result<T> {
        loop {
            let Some(message) = self.next().await? else {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the link dropped"));
            };
            if let (Some(thread), DaemonMessage::Event { thread: id, event }) = (following.as_deref_mut(), &message)
                && *id == thread.id
            {
                thread.apply(event);
            }
            if let Some(answer) = answers(message) {
                return Ok(answer);
            }
        }
    }

    /// The thread `thread`, as the far daemon has it, which the connection then follows; `Ok(None)` where it has none.
    pub(crate) async fn open(&mut self, thread: ThreadId) -> io::Result<Option<Snapshot>> {
        self.send(&ClientMessage::Open { thread }).await?;
        self.answer(None, |message| match message {
            DaemonMessage::Opened { thread: opened } if opened.id == thread => Some(Some(opened)),
            DaemonMessage::Refused { .. } => Some(None),
            _ => None,
        })
        .await
    }

    /// The far daemon's agents, those that take a choice of what they run on, and its projects.
    pub(crate) async fn list(&mut self) -> io::Result<(Vec<String>, Vec<String>, Vec<Project>)> {
        self.send(&ClientMessage::List).await?;
        self.answer(None, |message| match message {
            DaemonMessage::List { agents, choosing, projects, .. } => Some((agents, choosing, projects)),
            _ => None,
        })
        .await
    }

    /// The models of `agent` there, once its provider has said, or `None` if it has not within [`MODELS_WITHIN`].
    pub(crate) async fn models(&mut self, agent: &str) -> io::Result<Option<ModelList>> {
        self.send(&ClientMessage::Models { agent: agent.to_owned() }).await?;
        let answered = self.answer(None, |message| match message {
            DaemonMessage::Models { agent: of, models } if of == agent => Some(models),
            _ => None,
        });
        match tokio::time::timeout(MODELS_WITHIN, answered).await {
            Ok(models) => models.map(Some),
            Err(_) => Ok(None),
        }
    }
}

/// `far`, a connection to `machine`, following the thread `thread` there, with the thread as the far daemon has it, or
/// why there is none: `Ok(None)` for a thread the far daemon no longer has.
async fn opened(mut far: Far, machine: &str, thread: ThreadId) -> Result<Option<(Far, Snapshot)>, Unreached> {
    let dropped = |_| Unreached { reason: format!("the link to {machine} dropped"), lasting: false };
    Ok(far.open(thread).await.map_err(dropped)?.map(|snapshot| (far, snapshot)))
}

/// The thread `thread` of the machine `machine`, as its daemon has it now, for an agent to read.
pub(crate) async fn read(machines: &Arc<Machines>, machine: &str, thread: ThreadId) -> Result<Snapshot, Refusal> {
    let far = reach(machines, machine).await.map_err(Unreached::refusal)?;
    match opened(far, machine, thread).await {
        Ok(Some((_, snapshot))) => Ok(snapshot),
        Ok(None) => Err(Refusal::new("thread_not_found", format!("{machine} has no thread {}.", thread.0))),
        Err(unreached) => Err(unreached.refusal()),
    }
}

/// Delegates the task `asked` describes from `parent` to the machine `machine`, in its project `project`, or else in
/// its project of the parent's repository, starting its child there, and returns the task as the parent's record holds
/// it; or the task a call of the same key started.
pub(crate) async fn delegate(
    daemon: &Arc<Daemon>,
    parent: Arc<Thread>,
    machine: String,
    project: Option<ProjectId>,
    asked: Asked,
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
    let agent = asked.agent.unwrap_or_else(|| parent_agent.clone());
    let (mode, plan) = (asked.mode.unwrap_or(held.mode), asked.plan.unwrap_or(held.plan));
    super::within(&held, mode, plan)?;

    let mut far = reach(&daemon.machines, &machine).await.map_err(Unreached::refusal)?;
    let dropped = |_: io::Error| Refusal::new("orchestration_error", format!("The link to {machine} dropped."));
    let (agents, choosing, projects) = far.list().await.map_err(dropped)?;
    if !agents.contains(&agent) {
        let message = format!("{machine} has no agent named \"{agent}\"; it has {}.", agents.join(", "));
        return Err(Refusal::new("invalid_request", message));
    }
    let folder = match project {
        Some(id) => projects.iter().find(|project| project.id == id).map(|project| project.folder.clone()),
        None => None,
    };
    let folder = match (project, folder) {
        (_, Some(folder)) => folder,
        (Some(id), None) => {
            let message = format!("{machine} has no project {}. Its projects: {}.", id.0, named(&projects));
            return Err(Refusal::new("invalid_request", message));
        }
        (None, None) => matching(daemon, &parent, &mut far, &machine, &projects).await?,
    };
    // The parent's options go with its model, which they were chosen for.
    let (model, options) = match asked.model {
        Some(id) => (Some(super::model(None, id)), Options::new()),
        None if agent == parent_agent => (held.model, held.options),
        None => (None, Options::new()),
    };
    let selection = choosing.contains(&agent).then_some(Selection { model, mode, plan, options });
    let title = title(asked.title.as_deref(), &asked.task);
    let prompt = match asked.role.as_deref() {
        None | Some("general") => asked.task,
        Some(role) => format!("Act as the {role} sub-agent for this task.\n\n{}", asked.task),
    };

    let unsent = |why: String| Refusal::new("internal_error", format!("Lithium could not start the task: {why}"));
    let (start, message) = (SendId::new().map_err(|error| unsent(error.to_string()))?, SendId::new());
    let message = message.map_err(|error| unsent(error.to_string()))?;
    let first = Some(prompt.clone());
    far.send(&ClientMessage::Start { agent: Some(agent.clone()), folder, worktree: None, first, send_id: start })
        .await
        .map_err(dropped)?;
    let started = far.answer(None, |answer| match answer {
        DaemonMessage::Opened { thread } => Some(Ok(thread)),
        DaemonMessage::Refused { reason } => Some(Err(reason)),
        _ => None,
    });
    let mut child = started.await.map_err(dropped)?.map_err(|reason| {
        Refusal::new("invalid_request", format!("{machine} did not start the task's thread: {reason}"))
    })?;
    // Named as the task is, so that the thread shows there by what it is for.
    far.send(&ClientMessage::Organize { thread: child.id, change: Organize::Rename(title.clone()) })
        .await
        .map_err(dropped)?;
    let renamed = |answer: DaemonMessage| {
        matches!(answer, DaemonMessage::Organized { .. } | DaemonMessage::Refused { .. }).then_some(())
    };
    far.answer(Some(&mut child), renamed).await.map_err(dropped)?;
    let send = ClientMessage::Send {
        thread: child.id,
        text: prompt,
        send_id: message,
        selection: selection.clone(),
        attachments: Vec::new(),
        steer: None,
    };
    far.send(&send).await.map_err(dropped)?;
    let taken = |answer: DaemonMessage| match answer {
        DaemonMessage::Event { event: ThreadEvent::MessageWaiting { send_id: Some(sent), .. }, .. }
            if sent == message =>
        {
            Some(Ok(()))
        }
        DaemonMessage::NotKept { send_id, reason, .. } if send_id == message => Some(Err(reason)),
        _ => None,
    };
    let id = child.id;
    far.answer(Some(&mut child), taken).await.map_err(dropped)?.map_err(|reason| {
        Refusal::new("internal_error", format!("{machine} did not take the task's message: {reason}"))
    })?;

    let begun = parent.start_task(asked.request.as_deref(), &asked.calls, |task, after| Task {
        id: task,
        child: id,
        machine: Some(machine.clone()),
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
        call: None,
    });
    let task = match begun {
        Ok(Begun::New(task)) => task,
        Ok(Begun::Again(task)) => return Ok(task),
        Err(why) => {
            // Nothing here follows a thread no task was recorded for, so it is stopped there.
            let _ = far.send(&ClientMessage::Stop { thread: id }).await;
            return Err(Refusal::new("internal_error", format!("Lithium could not keep the task: {why}")));
        }
    };
    let (machines, store) = (daemon.machines.clone(), daemon.store().clone());
    tokio::spawn(follow(machines, store, parent, task.id, Some((far, child))));
    Ok(task)
}

/// The folder of the one project among `projects`, those of `machine`, whose repository is the one `parent` works in.
async fn matching(
    daemon: &Daemon,
    parent: &Thread,
    far: &mut Far,
    machine: &str,
    projects: &[Project],
) -> Result<String, Refusal> {
    let Some(repository) = daemon.git().repository(std::path::Path::new(&parent.folder())).await else {
        let message = format!(
            "Pass target.projectId: this thread's folder has no repository to match on {machine}. Its projects: {}.",
            named(projects)
        );
        return Err(Refusal::new("target_required", message));
    };
    let dropped = |_| Refusal::new("orchestration_error", format!("The link to {machine} dropped."));
    far.send(&ClientMessage::Repositories { request: 0 }).await.map_err(dropped)?;
    let listed = far.answer(None, |answer| match answer {
        DaemonMessage::Repositories { projects, .. } => Some(projects),
        _ => None,
    });
    let listed: Vec<ProjectRepository> = listed.await.map_err(dropped)?;
    let same = |project: &&Project| {
        listed.iter().any(|of| of.project == project.id && of.repository.as_ref() == Some(&repository))
    };
    let matches: Vec<&Project> = projects.iter().filter(same).collect();
    match matches[..] {
        [project] => Ok(project.folder.clone()),
        [] => {
            let message = format!(
                "No project on {machine} has this repository ({repository}). Pass target.projectId; its projects: {}.",
                named(projects)
            );
            Err(Refusal::new("invalid_request", message))
        }
        _ => {
            let several: Vec<Project> = matches.into_iter().cloned().collect();
            let message = format!(
                "Several projects on {machine} have this repository: {}. Pass target.projectId.",
                named(&several)
            );
            Err(Refusal::new("invalid_request", message))
        }
    }
}

/// Projects as a refusal names them, by title and id.
fn named(projects: &[Project]) -> String {
    let named: Vec<String> = projects.iter().map(|project| format!("{} ({})", project.title, project.id.0)).collect();
    if named.is_empty() { "none".to_owned() } else { named.join(", ") }
}

/// What came of following a task's thread there over one connection.
enum Followed {
    /// With the connection it was followed over, which may be asked more of the thread's daemon.
    Settled(Box<(Far, Snapshot)>),
    Gone,
    EndedHere,
    Dropped,
}

/// Follows the thread there of the task `task` of `parent`, over `live` first where it is given, and again over a new
/// link each time one drops, until it settles there, and then ends the task with what it came to; or until the task
/// ends here first, as a cancel ends it.
pub(crate) async fn follow(
    machines: Arc<Machines>,
    store: Store,
    parent: Arc<Thread>,
    task: u32,
    mut live: Option<(Far, Snapshot)>,
) {
    let mut wait = FIRST_RETRY;
    let (machine, (status, text)) = loop {
        let Some(held) = parent.task(task).filter(|task| task.ended.is_none()) else { return };
        let (Some(machine), agent) = (held.machine, held.agent) else { return };
        let requested = held.selection.and_then(|selection| selection.model).map(|model| model.id);
        let following = match live.take() {
            Some(live) => Ok(Some(live)),
            None => match connect(&machines, &machine).await {
                Ok(far) => opened(far, &machine, held.child).await,
                Err(unreached) => Err(unreached),
            },
        };
        match following {
            Ok(Some((far, snapshot))) => {
                wait = FIRST_RETRY;
                match watch(far, snapshot, &parent, task).await {
                    Followed::Settled(settled) => {
                        let (mut far, snapshot) = *settled;
                        let models = async { far.models(&agent).await.ok().flatten() };
                        let came_to = result(&snapshot, requested.as_deref(), models).await;
                        break (machine, came_to);
                    }
                    Followed::Gone => break (machine.clone(), gone(&machine, held.child)),
                    Followed::EndedHere => return,
                    Followed::Dropped => {}
                }
            }
            Ok(None) => break (machine.clone(), gone(&machine, held.child)),
            Err(Unreached { reason, lasting: true }) => break (machine, (TaskStatus::Failed, reason)),
            Err(Unreached { lasting: false, .. }) => {}
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(LONGEST_RETRY);
    };
    // A thread told to stop as its machine is switched off settles here too, and its task ends as that says,
    // whichever of the two ends it.
    let (status, text) = match machines.going_off(&machine) {
        true => switched_off(&machine, true),
        false => (status, text),
    };
    let result = kept(&store, parent.id(), text).await;
    parent.end_task(task, status, result);
}

fn gone(machine: &str, thread: ThreadId) -> (TaskStatus, String) {
    (TaskStatus::Failed, format!("The thread {} on {machine} was deleted before its task ended.", thread.0))
}

/// Follows `thread` over `far` until it settles, is deleted there, the link drops, or the task `task` of `parent`
/// ends here; stopping it there first if the task was cancelled here while no link carried the stop.
async fn watch(mut far: Far, mut thread: Snapshot, parent: &Thread, task: u32) -> Followed {
    let Some(mut events) = parent.events() else { return Followed::EndedHere };
    if parent.disposed(task) && far.send(&ClientMessage::Stop { thread: thread.id }).await.is_err() {
        return Followed::Dropped;
    }
    loop {
        if thread.settled() {
            return Followed::Settled(Box::new((far, thread)));
        }
        tokio::select! {
            message = far.next() => match message {
                Ok(Some(DaemonMessage::Event { thread: id, event })) if id == thread.id => thread.apply(&event),
                Ok(Some(DaemonMessage::Snapshot { thread: whole })) if whole.id == thread.id => thread = whole,
                Ok(Some(DaemonMessage::Gone { thread: id })) if id == thread.id => return Followed::Gone,
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return Followed::Dropped,
            },
            event = events.recv() => match event {
                Ok(ThreadEvent::TaskEnded { task: ended, .. }) if ended == task => return Followed::EndedHere,
                Ok(_) | Err(RecvError::Lagged(_)) => {
                    if parent.task(task).is_none_or(|held| held.ended.is_some()) {
                        return Followed::EndedHere;
                    }
                }
                Err(RecvError::Closed) => return Followed::EndedHere,
            },
        }
    }
}

/// Cancels `task` of `parent`, a task on another machine, as T3 Code cancels one: its end wakes nothing, its thread
/// there is stopped as the user's stop does, and it ends here as cancelled at once, saying so where the stop could not
/// reach its machine, as the thread may still run there. A task that has ended keeps what it came to.
pub(crate) fn cancel(machines: Arc<Machines>, parent: Arc<Thread>, task: &Task, reason: Option<String>) {
    parent.dispose(task.id);
    let (Some(machine), None) = (task.machine.clone(), &task.ended) else { return };
    let (id, child) = (task.id, task.child);
    tokio::spawn(async move {
        let cancelled = reason.map_or_else(|| "Cancelled.".to_owned(), |reason| format!("Cancelled: {reason}"));
        let text = match stop(&machines, &machine, child).await {
            Ok(()) => cancelled,
            Err(why) => format!("{cancelled} It could not be stopped on {machine} and may still run there: {why}"),
        };
        parent.end_task(id, TaskStatus::Cancelled, inline(text));
    });
}

/// Stops the thread `thread` of `machine` as the user's stop does, once its daemon has taken the stop.
async fn stop(machines: &Arc<Machines>, machine: &str, thread: ThreadId) -> Result<(), String> {
    let mut far = connect(machines, machine).await.map_err(|unreached| unreached.reason)?;
    far.send(&ClientMessage::Stop { thread }).await.map_err(|error| error.to_string())?;
    // Answered after the stop, which the far daemon carries out as it reads it.
    far.open(thread).await.map(|_| ()).map_err(|error| error.to_string())
}

/// Tells `machine`, as it is switched off, to stop each task a thread of this daemon delegated there that has yet to
/// end, all at once and each within [`TOLD_WITHIN`], and ends each here as [`switched_off`] says, which wakes its
/// parent, as it did not ask for it. Says how many that machine took the stop of, and how many it did not.
pub(crate) async fn tell_to_stop(daemon: &Daemon, machine: &str) -> (u32, u32) {
    let mut telling = JoinSet::new();
    for parent in daemon.threads() {
        for task in parent.unended_tasks().into_iter().filter(|task| task.machine.as_deref() == Some(machine)) {
            let (machines, machine, parent) = (daemon.machines.clone(), machine.to_owned(), parent.clone());
            telling.spawn(async move {
                let stopping = stop(&machines, &machine, task.child);
                let told = tokio::time::timeout(TOLD_WITHIN, stopping).await.is_ok_and(|took| took.is_ok());
                let (status, text) = switched_off(&machine, told);
                parent.end_task(task.id, status, inline(text));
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

/// How a task delegated to `machine` ends as that machine is switched off, `told` saying whether its thread there
/// was told to stop. It names the machine as the agent does, and nothing of where it is.
fn switched_off(machine: &str, told: bool) -> (TaskStatus, String) {
    let cancelled = format!("Cancelled: {machine} was switched off on this machine.");
    let text = match told {
        true => cancelled,
        false => format!("{cancelled} It could not be reached to be told to stop, so the task may still run there."),
    };
    (TaskStatus::Cancelled, text)
}
