//! The agent of a thread that runs workflows. A turn is one run: it gives the script what it asks for, shows what came
//! of it in the conversation, and keeps each answer in the thread's file before the script sees it.

use super::Workflows;
use super::answers::{self, Awaiting};
use super::command::{self, shown, shown_in_a_line};
use super::elsewhere;
use super::played::Played;
use super::record::{Answered, Begun, Earlier, HandedIn, RecordedRun, RunEnd, RunLine, digest};
use super::script::{AgentCall, Answer, Call, Called, Ending};
use super::shape::Shape;
use crate::agent::{
    Agent, FromUser, ItemInput, OpenItem, Turn, TurnFailed, TurnFuture, TurnStart, first_line, unsaved,
};
use crate::attachments::with_paths;
use crate::child::watched::{Stopping, failure, watched};
use crate::daemon::Daemon;
use crate::delegation::{self, Author, DelegationRequest, ModelRequest, Taken, TaskAgent, remote};
use crate::store::RecordFailure;
use crate::thread::{SentMessage, Thread};
use crate::viewer;
use lithium_protocol::{
    AcceptedAnswers, Action, Answer as Allowed, Choice, CommandEnd, ItemId, ItemKind, Question, Reply, RuntimeMode,
    SendId, Task, TaskEnd, TaskStatus, ThreadEvent, ThreadId, Todo, TodoState, WorkflowCommand,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::future::poll_fn;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Poll;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, watch};

/// In bytes, of what a command printed last. The thread keeps more of it for the user.
const OUTPUT_GIVEN: usize = 64 << 10;

/// How often an agent that ended its turn with no answer taken is asked for it again.
const REMINDERS: u32 = 2;

const WAITING_NAMED: usize = 3;

pub(super) const NAMED: &str = "a workflow's command";

const CHANGED: &str = "The daemon restarted during this run, and the workflow's script then asked for something else than \
                       it had before, so the run cannot go on. Nothing it had finished was done again.";

pub(super) struct Runner {
    workflows: Arc<Workflows>,
}

impl Runner {
    pub(super) fn new(workflows: Arc<Workflows>) -> Self {
        Self { workflows }
    }
}

impl Agent for Runner {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        let task = match start {
            TurnStart::Message(task) => task,
            TurnStart::Woke => "",
        };
        Box::pin(async move {
            let Some(daemon) = self.workflows.daemon().await else { return std::future::pending().await };
            let recorded = match turn.take_cut_run() {
                Some(recorded) => recorded,
                None => {
                    let begun = chosen(&daemon, turn, task)?;
                    on_file(turn.record_run(RunLine::Begun(begun.clone()))).await?;
                    turn.handing_over()?;
                    turn.taken_up();
                    RecordedRun::new(begun)
                }
            };
            play(daemon, turn, recorded).await
        })
    }
}

/// The workflow the message chose, as it is now, of the thread's own project.
fn chosen(daemon: &Arc<Daemon>, turn: &Turn, task: &str) -> Result<Begun, TurnFailed> {
    let thread = daemon.thread(turn.thread()).ok_or_else(|| TurnFailed("This thread is gone.".to_owned()))?;
    let Some(chosen) = turn.selection().model else {
        return Err(TurnFailed("No workflow is chosen. Choose one where you choose a model.".to_owned()));
    };
    let workflow = daemon.workflows().chosen(thread.project(), Some(&chosen)).ok_or_else(|| {
        TurnFailed("This project no longer has the workflow this message was for. Choose another.".to_owned())
    })?;
    let task = with_paths(task, turn.attachments());
    let values = turn.given_values();
    Ok(Begun { workflow: workflow.name, task, values, steps: workflow.steps, script: workflow.script })
}

/// Waits for ever where the daemon is stopping: what was not kept is asked for again once it is back.
async fn on_file(recorded: Result<(), RecordFailure>) -> Result<(), TurnFailed> {
    match recorded {
        Ok(()) => Ok(()),
        Err(RecordFailure::Closed) => std::future::pending().await,
        Err(RecordFailure::Failed(why)) => Err(unsaved(&why)),
    }
}

/// A step that the run ended in without reaching the next is done only where the script ran to its end, and failed where
/// the run did. One the script or the user stopped in has neither been done nor failed.
async fn play(
    daemon: Arc<Daemon>,
    turn: &mut Turn,
    RecordedRun { begun, answers, handed_in, earlier, .. }: RecordedRun,
) -> Result<(), TurnFailed> {
    let from_user = turn.hears_user();
    let (to_asking, asking) = mpsc::unbounded_channel();
    let (stop, stopping) = Stopping::new();
    let turn = &*turn;
    let workflow = begun.workflow.clone();
    let hands = Hands {
        daemon,
        turn,
        workflow,
        allowed: Mutex::default(),
        handed_in: Mutex::new(handed_in),
        earlier,
        user: tokio::sync::Mutex::new(asking),
        stopping,
    };
    let played = Played::new(&begun);
    let mut run = Run { hands: &hands, user: User { from_user, to_asking }, played, waiting: Vec::new() };
    let ended = run.follow(&begun, answers, &stop).await;
    let state = match &ended {
        Ok(Some(Ending::Finished { .. })) => TodoState::Done,
        Ok(Some(Ending::Stopped(_)) | None) => TodoState::Pending,
        Ok(Some(Ending::Failed { .. })) | Err(_) => TodoState::Failed,
    };
    let mut steps = run.played.steps;
    for todo in steps.iter_mut().filter(|todo| todo.state == TodoState::InProgress) {
        todo.state = state;
    }
    turn.todos(steps);
    let ended = match ended? {
        None => return Ok(()),
        Some(Ending::Finished { result, values }) => RunEnd { result, values, stopped: None },
        Some(Ending::Stopped(reason)) => RunEnd { stopped: Some(reason), ..RunEnd::default() },
        Some(Ending::Failed { why, .. }) => return Err(TurnFailed(why)),
    };
    on_file(turn.record_run(RunLine::Ended(ended.clone()))).await?;
    if let Some(told) = ended.told() {
        turn.say(ItemKind::AssistantText, &told);
    }
    Ok(())
}

struct Run<'a> {
    hands: &'a Hands<'a>,
    user: User,
    played: Played,
    /// Of the agents that wait for a place, by name.
    waiting: Vec<String>,
}

/// The calls being carried out, in the order they were begun, each with what comes of it.
#[derive(Default)]
struct AtWork<'a>(Vec<Pin<Box<dyn Future<Output = Came> + Send + 'a>>>);

type Came = (Called, Result<Answer, Stopped>);

impl<'a> AtWork<'a> {
    /// That of the first to end. Waits for ever where none is at work.
    async fn next(&mut self) -> Came {
        poll_fn(|context| {
            let ended = self.0.iter_mut().enumerate().find_map(|(at, call)| match call.as_mut().poll(context) {
                Poll::Ready(came) => Some((at, came)),
                Poll::Pending => None,
            });
            let Some((at, came)) = ended else { return Poll::Pending };
            drop(self.0.remove(at));
            Poll::Ready(came)
        })
        .await
    }
}

impl<'a> Run<'a> {
    /// Does what the script asks for until it ends, and stops what is still at work then. `None` once the user has
    /// interrupted.
    async fn follow(
        &mut self,
        begun: &Begun,
        past: Vec<Answered>,
        stop: &watch::Sender<bool>,
    ) -> Result<Option<Ending>, TurnFailed> {
        let mut at_work = AtWork::default();
        let ended = self.until_it_ends(begun, past, &mut at_work).await;
        stop.send_replace(true);
        while !at_work.0.is_empty() {
            let _ = at_work.next().await;
        }
        ended
    }

    /// Only once the script has been given `past`, which is on record, does anything begin. Its steps are not shown
    /// meanwhile, since the thread shows them already.
    async fn until_it_ends(
        &mut self,
        begun: &Begun,
        past: Vec<Answered>,
        at_work: &mut AtWork<'a>,
    ) -> Result<Option<Ending>, TurnFailed> {
        if past.is_empty() {
            self.show_steps();
        }
        let started = tokio::select! {
            started = self.played.start(begun, past) => started,
            () = self.user.interrupts() => return Ok(None),
        };
        if started.is_err() {
            return Ok(Some(Ending::failed(CHANGED.to_owned())));
        }
        let allowed = std::mem::take(&mut self.played.allowed).into_iter();
        let allowed = allowed.map(|(machine, command)| (self.hands.elsewhere(machine.as_deref()), command));
        self.hands.allowed().extend(allowed);
        loop {
            if let Some(ending) = self.played.ended.take() {
                return Ok(Some(ending));
            }
            self.begin_what_may(at_work);
            self.show_steps();
            let (Called { at, call, .. }, came) = tokio::select! {
                came = at_work.next() => came,
                () = self.user.interrupts() => return Ok(None),
            };
            let Ok(answer) = came else { return Ok(None) };
            let line = Answered { at: at.clone(), asked: digest(&call), answer: answer.clone() };
            on_file(self.hands.turn.record_run(RunLine::Answered(line))).await?;
            self.hands.on_record(&at, &call, &answer);
            tokio::select! {
                () = self.played.answer(at, answer) => {}
                () = self.user.interrupts() => return Ok(None),
            }
        }
    }

    /// The agents that have a place are the first the script asked for of those it still waits on. One sent two briefs
    /// takes them in turn, and the second needs no place until then: sent at once, both would be given one reply.
    fn begin_what_may(&mut self, at_work: &mut AtWork<'a>) {
        let (hands, agents_at_once) = (self.hands, self.played.agents_at_once());
        let (mut agents, mut waiting, mut busy) = (0, Vec::new(), HashSet::new());
        for open in &mut self.played.open {
            let agent = match &open.called.call {
                Call::Agent(call) | Call::Workflow(call) => Some(call),
                _ => None,
            };
            // A thread is told from one of the same number on another machine by that machine.
            let sent_to = agent.and_then(|call| Some((call.machine.clone(), call.thread?)));
            let in_turn = sent_to.is_none_or(|thread| busy.insert(thread));
            agents += usize::from(agent.is_some() && in_turn);
            if open.begun {
                continue;
            }
            if let Some(call) = agent.filter(|_| !in_turn || agents > agents_at_once) {
                waiting.push(hands.named(call).unwrap_or_else(|_| delegation::title(None, &call.brief)));
                continue;
            }
            open.begun = true;
            let called = open.called.clone();
            at_work.0.push(Box::pin(async move {
                let came = hands.carry_out(&called).await;
                (called, came)
            }));
        }
        self.waiting = waiting;
    }

    /// What waits stands under the steps at work, as the conversation shows only the latest of what goes on at once.
    fn show_steps(&self) {
        let mut todos = self.played.steps.clone();
        if !self.waiting.is_empty() {
            let at_work = todos.iter().rposition(|todo| todo.state == TodoState::InProgress);
            let waits = Todo { text: waits(&self.waiting), state: TodoState::Pending };
            todos.insert(at_work.map_or(0, |at| at + 1), waits);
        }
        self.hands.turn.todos(todos);
    }
}

/// Names the first few.
fn waits(named: &[String]) -> String {
    let (first, rest) = named.split_at(named.len().min(WAITING_NAMED));
    let more = if rest.is_empty() { String::new() } else { format!(" and {} more", rest.len()) };
    let agents = if named.len() == 1 { "agent" } else { "agents" };
    format!("{} {agents} waiting: {}{more}", named.len(), first.join(", "))
}

/// What the user does in the turn.
struct User {
    from_user: mpsc::UnboundedReceiver<FromUser>,
    /// To the call that asks them something.
    to_asking: mpsc::UnboundedSender<FromUser>,
}

impl User {
    /// Returns once they interrupt the turn. Dropping it loses nothing.
    async fn interrupts(&mut self) {
        while let Some(said) = self.from_user.recv().await {
            if said == FromUser::Interrupt {
                return;
            }
            let _ = self.to_asking.send(said);
        }
        std::future::pending().await
    }
}

/// The run ended, by the user's interrupt or the script's own word, before the call did.
struct Stopped;

struct Replied {
    reply: String,
    thread: ThreadId,
    /// As [`Answer::Agent`] says.
    machine: Option<String>,
    answer: Option<Value>,
}

/// What carries out the calls of a run, several at once where its branches make them.
struct Hands<'a> {
    daemon: Arc<Daemon>,
    turn: &'a Turn,
    workflow: String,
    /// The commands the user allowed for the rest of the run, each with the other machine it was allowed on.
    allowed: Mutex<HashSet<(Option<String>, WorkflowCommand)>>,
    /// On record, by the call and the attempt.
    handed_in: Mutex<HashMap<(Vec<u32>, u32), Value>>,
    /// As [`RecordedRun::earlier`] says.
    earlier: Vec<Earlier>,
    /// What the user answers, held by the one call that asks them: another that has something to ask waits for it, and
    /// then need not ask where the answer before settled it.
    user: tokio::sync::Mutex<mpsc::UnboundedReceiver<FromUser>>,
    stopping: Stopping,
}

impl Hands<'_> {
    async fn carry_out(&self, Called { at, call, step }: &Called) -> Result<Answer, Stopped> {
        self.begins()?;
        match call {
            Call::Say(text) => {
                self.turn.say(ItemKind::AssistantText, text);
                Ok(Answer::Done)
            }
            Call::Ask { title, choices } => {
                self.unless_stopped(self.ask(step.as_ref().unwrap_or(&self.workflow), title, choices)).await
            }
            Call::Run { command, machine } => self.run(command, self.elsewhere(machine.as_deref()), at).await,
            Call::Read { path, machine } => Ok(self.read(path, self.elsewhere(machine.as_deref())).await),
            Call::Agent(call) => self.agent(call, at).await,
            Call::Workflow(call) => self.agent(call, at).await.map(|answer| self.of_a_workflow(answer)),
        }
    }

    /// Asked before a call, and each attempt at an agent, is begun, so that a run that is over begins nothing.
    fn begins(&self) -> Result<(), Stopped> {
        if self.stopping.is_asked() { Err(Stopped) } else { Ok(()) }
    }

    async fn unless_stopped<T>(&self, done: impl Future<Output = T>) -> Result<T, Stopped> {
        tokio::select! {
            biased;
            () = self.stopping.asked() => Err(Stopped),
            done = done => Ok(done),
        }
    }

    fn allowed(&self) -> MutexGuard<'_, HashSet<(Option<String>, WorkflowCommand)>> {
        self.allowed.lock().expect("a command is only ever added")
    }

    /// The machine a call names, where it is another than this one. A workflow that names this machine runs on it as
    /// one that names none does, so that a script the group shares runs wherever it is started.
    fn elsewhere(&self, machine: Option<&str>) -> Option<String> {
        let machine = machine?;
        (self.daemon.machines.own_name().as_deref() != Some(machine)).then(|| machine.to_owned())
    }

    async fn ask(&self, header: &str, title: &str, choices: &[String]) -> Answer {
        let question = Question {
            header: header.to_owned(),
            text: title.to_owned(),
            choices: choices.iter().map(|label| Choice { label: label.clone(), description: String::new() }).collect(),
            several: false,
        };
        let mut user = self.user.lock().await;
        let asked = self.turn.ask_questions(vec![question]);
        let reply = loop {
            match heard(&mut user).await {
                FromUser::Reply { questions, replies } if questions == asked.id() => break replies.into_iter().next(),
                _ => {}
            }
        };
        match reply {
            Some(Reply::Chose(chosen)) => {
                let label = chosen.first().and_then(|at| choices.get(*at as usize)).cloned();
                Answer::Asked { text: label.clone().unwrap_or_default(), choice: label }
            }
            Some(Reply::Wrote(text)) => match written_choice(&text, choices) {
                Some(label) => Answer::Asked { choice: Some(label.clone()), text: label.clone() },
                None => Answer::Asked { choice: None, text },
            },
            None => Answer::Asked { choice: None, text: String::new() },
        }
    }

    async fn run(&self, command: &WorkflowCommand, machine: Option<String>, at: &[u32]) -> Result<Answer, Stopped> {
        let thread = match self.thread() {
            Ok(thread) => thread,
            Err(why) => return Ok(Answer::Refused(why)),
        };
        let item = self.turn.start_item(ItemKind::ToolCall, &on(command_line(command), machine.as_deref()));
        self.turn.give_input(&item, ItemInput::Command(shown(command).into_owned())).await;
        let allowed = (machine, command.clone());
        match self.unless_stopped(self.may_run(&allowed, &item)).await {
            Ok(true) => {}
            Ok(false) => {
                self.turn.fail(item);
                return Ok(Answer::Refused(format!("The user did not allow the command: {}", shown(command))));
            }
            Err(Stopped) => {
                self.turn.fail(item);
                return Err(Stopped);
            }
        }
        let ran = match &allowed.0 {
            None => Ok(self.run_here(command, &thread.folder()).await),
            Some(machine) => self.run_there(command, thread.project(), machine, at).await,
        };
        let Ran { code, failed, printed } = match ran {
            Ok(Ok(ran)) if !self.stopping.is_asked() => ran,
            Ok(Err(why)) if !self.stopping.is_asked() => {
                self.turn.fail(item);
                return Ok(Answer::Refused(why));
            }
            _ => {
                self.turn.fail(item);
                return Err(Stopped);
            }
        };
        let output = tail(&printed);
        let mut shown = printed;
        if let Some(why) = &failed {
            shown.extend(
                format!("{}[{why}]\n", if shown.is_empty() || shown.ends_with(b"\n") { "" } else { "\n" }).bytes(),
            );
        }
        if !shown.is_empty() {
            let _ = self.turn.attach(&item, "text/plain", shown).await;
        }
        match failed {
            None => self.turn.complete(item),
            Some(_) => self.turn.fail(item),
        }
        Ok(Answer::Ran { code, output, allowed: self.allowed().contains(&allowed) })
    }

    /// Ended as the run stops.
    async fn run_here(&self, command: &WorkflowCommand, folder: &str) -> Result<Ran, String> {
        let starting = command::starting(self.daemon.git(), command, folder);
        let (git, own) = (self.daemon.git().clone(), self.turn.thread());
        let start = |command: &mut tokio::process::Command| git.start_own(Some(own), NAMED, command);
        let (status, printed) = watched(starting, start, self.stopping.asked(), |_| {})
            .await
            .map_err(|error| format!("The command could not be started: {error}"))?;
        Ok(Ran { code: status.code(), failed: failure(status), printed: printed.whole() })
    }

    /// Ended there as the run stops, where the machine can be told.
    async fn run_there(
        &self,
        command: &WorkflowCommand,
        source: lithium_protocol::ProjectId,
        machine: &str,
        at: &[u32],
    ) -> Result<Result<Ran, String>, Stopped> {
        let name = self.command_name(at);
        let ran = self.unless_stopped(elsewhere::run(&self.daemon, source, machine, name, command)).await;
        if ran.is_err() {
            elsewhere::end(&self.daemon, machine.to_owned(), name);
        }
        let ended = |CommandEnd { code, failed, printed }| Ran { code, failed, printed: printed.into_bytes() };
        Ok(ran?.map(ended))
    }

    /// What another machine knows the command of the call at `at` by: the same after a restart, and no other run's,
    /// whichever machine that run is on.
    fn command_name(&self, at: &[u32]) -> SendId {
        send_id(self.turn.thread(), &format!("{}:{}", self.daemon.workflows().writer(), self.key(at, 0)))
    }

    /// Once the record holds what came of a command on another machine, that machine need keep it no longer.
    fn on_record(&self, at: &[u32], call: &Call, answer: &Answer) {
        if let (Call::Run { machine, .. }, Answer::Ran { .. }) = (call, answer)
            && let Some(machine) = self.elsewhere(machine.as_deref())
        {
            elsewhere::end(&self.daemon, machine, self.command_name(at));
        }
    }

    /// Where the run's commands and agents work too.
    fn thread(&self) -> Result<Arc<Thread>, String> {
        self.daemon.thread(self.turn.thread()).ok_or_else(|| "The run's thread is gone.".to_owned())
    }

    /// Unasked in every mode, as an agent reads the files of its folder.
    async fn read(&self, path: &str, machine: Option<String>) -> Answer {
        let line = on(format!("Read {}", first_line(path).unwrap_or_default()), machine.as_deref());
        let item = self.turn.start_item(ItemKind::ToolCall, &line);
        let read = match (self.thread(), &machine) {
            (Ok(thread), None) => {
                viewer::read_within(thread.folder(), path.to_owned(), self.daemon.store().home().userdata()).await
            }
            (Ok(thread), Some(machine)) => elsewhere::read(&self.daemon, thread.project(), machine, path).await,
            (Err(why), _) => Err(why),
        };
        let said = match &read {
            Ok(text) => text.as_deref().unwrap_or("There is no such file."),
            Err(why) => why,
        };
        if !said.is_empty() {
            let _ = self.turn.attach(&item, "text/plain", said.as_bytes().to_vec()).await;
        }
        match read {
            Ok(text) => {
                self.turn.complete(item);
                Answer::Read { text }
            }
            Err(why) => {
                self.turn.fail(item);
                Answer::Refused(format!("\"{path}\" cannot be read: {why}"))
            }
        }
    }

    /// The daemon runs a command as the user, with none of the limits a provider puts on its agent's. So only a run in
    /// full access runs one unasked, which is where an agent would too, and in every other mode the user is asked.
    async fn may_run(&self, asked: &(Option<String>, WorkflowCommand), item: &OpenItem) -> bool {
        let selection = self.turn.selection();
        if selection.mode == RuntimeMode::FullAccess && !selection.plan {
            return true;
        }
        let mut user = self.user.lock().await;
        if self.allowed().contains(asked) {
            return true;
        }
        let (machine, command) = asked;
        let line = on(command_line(command), machine.as_deref());
        let takes = AcceptedAnswers { session: true, words: false };
        let request = self.turn.ask(&line, Some(item), Some(&shown(command)), takes).await;
        loop {
            match heard(&mut user).await {
                FromUser::Answer { request: answered, answer } if answered == request.id() => {
                    if answer == Allowed::AllowForSession {
                        self.allowed().insert(asked.clone());
                    }
                    return matches!(answer, Allowed::Allow | Allowed::AllowForSession);
                }
                _ => {}
            }
        }
    }

    /// As the user knows the agent, or why the one the call names cannot be sent to.
    fn named(&self, call: &AgentCall) -> Result<String, String> {
        match (call.thread, self.elsewhere(call.machine.as_deref())) {
            (Some(child), None) => Ok(self.child(child)?.title()),
            // A thread of another machine is known here by the tasks delegated to it, titled as it was then.
            (Some(child), Some(machine)) => {
                let own = self.daemon.thread(self.turn.thread()).ok_or("The run's thread is gone.")?;
                Ok(own.tasks().last_on(&machine, child).ok_or(NOT_STARTED)?.title)
            }
            (None, _) if call.runs_a_workflow() => Ok(call.title.clone().or(call.model.clone()).unwrap_or_default()),
            (None, _) => Ok(delegation::title(call.title.as_deref(), &call.brief)),
        }
    }

    async fn agent(&self, call: &AgentCall, at: &[u32]) -> Result<Answer, Stopped> {
        let machine = self.elsewhere(call.machine.as_deref());
        let named = match self.named(call) {
            Ok(named) => named,
            Err(why) => return Ok(Answer::Refused(why)),
        };
        let (what, given) = if call.runs_a_workflow() { ("Workflow", "task") } else { ("Agent", "brief") };
        let item = self.turn.start_item(ItemKind::ToolCall, &on(format!("{what} {named}"), machine.as_deref()));
        self.turn.give_input(&item, ItemInput::Tool(json!({given: call.brief}).to_string())).await;
        let replied = match self.agent_reply(call, machine.as_deref(), at).await {
            Ok(replied) => replied,
            Err(Stopped) => {
                self.turn.fail(item);
                return Err(Stopped);
            }
        };
        let (said, answer) = match &replied {
            Ok(Replied { reply, answer, .. }) => (reply, answer.as_ref()),
            Err(why) => (why, None),
        };
        // First, since it is what the script goes by.
        if let Some(answer) = answer {
            let _ = self.turn.attach(&item, "application/json", format!("{answer:#}").into_bytes()).await;
        }
        if !said.is_empty() {
            let _ = self.turn.attach(&item, "text/markdown", said.clone().into_bytes()).await;
        }
        Ok(match replied {
            Ok(Replied { reply, thread, machine, answer }) => {
                self.turn.complete(item);
                Answer::Agent { reply, thread, machine, answer }
            }
            Err(why) => {
                self.turn.fail(item);
                Answer::Refused(why)
            }
        })
    }

    /// The thread was made for this one run, so the run that ended in it last is the one asked for.
    fn of_a_workflow(&self, answer: Answer) -> Answer {
        let Answer::Agent { thread, .. } = answer else { return answer };
        match self.daemon.thread(thread).and_then(|child| child.ended_run()) {
            Some((_, ended)) => Answer::Workflow(ended),
            None => Answer::Refused("The workflow ended, but Lithium has no record of its result.".to_owned()),
        }
    }

    /// What came of the agent, or why nothing did. An agent cut off by the daemon's stopping is given its message again
    /// in the same thread, where it finds what it had done, until one of them ends by itself. One that had handed in its
    /// answer, which it does last, is not. One whose call is made again as the run is resumed has its message again there
    /// too. An agent that ends without an answer it was asked for is asked again, and its reply stays the one it gave to
    /// the brief.
    ///
    /// `machine` is the one the agent works on, where that is another than this: the daemon's stopping cuts nothing
    /// off there, so its task is waited for again and it is given nothing twice.
    async fn agent_reply(
        &self,
        call: &AgentCall,
        machine: Option<&str>,
        at: &[u32],
    ) -> Result<Result<Replied, String>, Stopped> {
        let own = self.turn.thread();
        let mut child = call.thread.or_else(|| self.made_for(call, machine, at));
        let mut message = match &call.answer {
            Some(shape) => format!("{}\n\n{}", call.brief, hand_in(shape)),
            None => call.brief.clone(),
        };
        let (mut reply, mut reminders) = (None, 0);
        for attempt in 0_u32.. {
            self.begins()?;
            let key = self.key(at, attempt);
            // From before the agent has the message, which it may be quick to answer.
            let awaiting = match &call.answer {
                Some(shape) => match self.awaiting(machine, child, &key).await {
                    Ok(awaiting) => Some((shape, awaiting)),
                    Err(why) => return Ok(Err(why)),
                },
                None => None,
            };
            let task = match child {
                None => self.delegate(call, machine, message.clone(), key).await.map(Some),
                Some(child) if call.runs_a_workflow() => self.take_up(call, child, &key).await,
                Some(child) => self.send_on(call, machine, child, &message, &key).await,
            };
            let task = match task {
                Ok(Some(task)) => task,
                // The daemon stopped after the child took the brief and before that was a task of this thread.
                Ok(None) => continue,
                Err(why) => return Ok(Err(why)),
            };
            let place = (at.to_vec(), attempt);
            let ended = ended(&self.daemon, own, task.id);
            let ended = async {
                match awaiting {
                    Some((shape, awaiting)) => self.taking(shape, awaiting, &place, ended).await,
                    None => ended.await,
                }
            };
            let Ok((end, told)) = self.unless_stopped(ended).await else {
                if let Some(own) = self.daemon.thread(own) {
                    delegation::cancel(&self.daemon, &own, &task);
                }
                return Err(Stopped);
            };
            // The user's stop ends the run's agents, whose ends it wants no one told of, just before it interrupts the
            // run. An answer now would have the script go on, and another agent take the place.
            if told && task.delivered.is_none() {
                self.stopping.asked().await;
                return Err(Stopped);
            }
            if let Some(own) = self.daemon.thread(own) {
                own.tasks().deliver(task.id);
            }
            let answer = self.handed_in().get(&place).cloned();
            let said = match end.status {
                TaskStatus::Failed if self.cut_by_the_stop(&task, &end) => {
                    let cut = self.daemon.thread(task.child);
                    if answer.is_none() {
                        child = cut.map(|child| child.id()).or(child);
                        continue;
                    }
                    cut.and_then(|child| delegation::last_reply(&child, task.child_message)).unwrap_or_default()
                }
                TaskStatus::Completed => delegation::result_text(self.daemon.store(), &end.result).await,
                status => {
                    let said = delegation::result_text(self.daemon.store(), &end.result).await;
                    let named = call.model.as_deref().filter(|_| call.runs_a_workflow());
                    let who = named.map_or("agent".to_owned(), |name| format!("workflow \"{name}\""));
                    return Ok(Err(format!("The {who} {}: {said}", delegation::status_name(status))));
                }
            };
            let said = reply.take().unwrap_or(said);
            let Some(shape) = call.answer.as_ref().filter(|_| answer.is_none()) else {
                return Ok(Ok(Replied { reply: said, thread: task.child, machine: task.machine, answer }));
            };
            if reminders == REMINDERS {
                return Ok(Err(format!(
                    "The agent handed in no answer in the shape it was asked for, though it was asked \
                     {REMINDERS} more times. It replied:\n\n{said}"
                )));
            }
            reminders += 1;
            message = format!("{NOT_HANDED_IN}\n\n{}", hand_in(shape));
            (child, reply) = (Some(task.child), Some(said));
        }
        unreachable!("the attempts end only by returning")
    }

    fn handed_in(&self) -> MutexGuard<'_, HashMap<(Vec<u32>, u32), Value>> {
        self.handed_in.lock().expect("an answer is only ever added")
    }

    /// What the agent hands in to the message the attempt named `key` sends it. One on `machine` hands in there, and
    /// that machine is asked for it. The error is why it carries no answer, in words for the script.
    async fn awaiting(&self, machine: Option<&str>, child: Option<ThreadId>, key: &str) -> Result<Awaiting, String> {
        let own = self.turn.thread();
        let Some(machine) = machine else {
            let agent = child.map_or_else(|| answers::Agent::Starting(key.to_owned()), answers::Agent::Started);
            return Ok(self.daemon.workflows().awaited.wait_for(own, agent));
        };
        let run = self.daemon.thread(own).ok_or("The run's thread is gone.")?;
        let message =
            remote::message_of(&run, key).map_err(|why| format!("Lithium could not name the brief: {why}"))?;
        Ok(Awaiting::Elsewhere(Box::new(elsewhere::Answers::to(&self.daemon, machine, message).await?)))
    }

    /// As `ended`, taking what the agent hands in until then. An agent hears that its answer was taken only once the
    /// record has it, so a restart never loses one.
    async fn taking<T>(
        &self,
        shape: &Shape,
        mut awaiting: Awaiting,
        place: &(Vec<u32>, u32),
        ended: impl Future<Output = T>,
    ) -> T {
        let mut ended = pin!(ended);
        loop {
            let handed = tokio::select! {
                biased;
                Some(handed) = awaiting.next() => handed,
                ended = &mut ended => return ended,
            };
            let taken = shape.check(&handed.answer).and_then(|()| {
                let (at, attempt) = place.clone();
                let answer = Value::Object(handed.answer);
                let line = RunLine::HandedIn(HandedIn { at, attempt, answer: answer.clone() });
                self.turn.record_run(line).map_err(|failure| match failure {
                    RecordFailure::Closed => "Lithium is stopping, and did not take the answer.".to_owned(),
                    RecordFailure::Failed(why) => format!("Lithium could not keep the answer: {why}"),
                })?;
                self.handed_in().insert(place.clone(), answer);
                Ok(())
            });
            let _ = handed.told.send(taken);
        }
    }

    /// Whether the daemon recorded that its own stopping ended the task. Any other failure is the script's to hear of, so
    /// only a restart leads to another attempt. It ends no task on another machine, whose thread this daemon does not
    /// keep: the thread here of the same number is no part of it.
    fn cut_by_the_stop(&self, task: &Task, end: &TaskEnd) -> bool {
        if task.machine.is_some() {
            return false;
        }
        let stopped = || Some(self.daemon.thread(task.child)?.stopped_since(task.child_message?));
        end.unmade || stopped().unwrap_or(false)
    }

    /// Names one attempt at a call, the same after a restart.
    fn key(&self, at: &[u32], attempt: u32) -> String {
        key(self.turn.opening(), at, attempt)
    }

    /// The thread the same call was given before the run failed on it, on the machine the call is for. One of
    /// another machine is taken to be there still, which only sending to it tells.
    fn made_for(&self, call: &AgentCall, machine: Option<&str>, at: &[u32]) -> Option<ThreadId> {
        let own = self.daemon.thread(self.turn.thread())?;
        let asked =
            digest(&if call.runs_a_workflow() { Call::Workflow(call.clone()) } else { Call::Agent(call.clone()) });
        let same = self.earlier.iter().rev().filter(|earlier| earlier.at == at && earlier.asked == asked);
        let made = same
            .flat_map(|earlier| earlier.turns.iter().rev())
            .filter_map(|turn| (0..).map_while(|attempt| own.tasks().asked_as(&key(*turn, at, attempt))).last());
        let mut there = made.filter(|task| task.machine.as_deref() == machine).map(|task| task.child);
        there.find(|child| machine.is_some() || self.child(*child).is_ok())
    }

    /// Has a workflow this run started go on in its thread: from where its run failed, and from the top where that run
    /// ended otherwise, since the call is made again for an ending of its own and not for the one before. One that runs
    /// there by now is waited for alone.
    async fn take_up(&self, call: &AgentCall, child: ThreadId, key: &str) -> Result<Option<Task>, String> {
        let own = self.daemon.thread(self.turn.thread()).ok_or("The run's thread is gone.")?;
        if let Some(task) = own.tasks().asked_as(key) {
            return Ok(Some(task));
        }
        let thread = self.child(child)?;
        let (fails, runs) = thread
            .read(|held| (held.allows(Action::ResumeRun), held.running_turn.is_some()))
            .ok_or("The workflow's thread was deleted.")?;
        if !fails && !runs || own.tasks().begun_by(None, child, send_id(own.id(), key)).is_some() {
            return self.send_on(call, None, child, &call.brief, key).await;
        }
        if fails {
            // Boxed, as the run it takes up may take up others.
            let resumed = Box::pin(super::resume(&self.daemon, &thread)).await;
            resumed.map_err(|why| format!("The workflow \"{}\" could not go on. {why}", thread.title()))?;
        }
        delegation::take_up(&self.daemon, &own, &thread, key).map(Some)
    }

    /// Starts the call's agent, on `machine` where it names one: in that machine's project of the run's repository, in
    /// the project's own folder as it stands.
    async fn delegate(
        &self,
        call: &AgentCall,
        machine: Option<&str>,
        message: String,
        request: String,
    ) -> Result<Task, String> {
        let own = self.daemon.thread(self.turn.thread()).ok_or("The run's thread is gone.")?;
        // Whatever was renamed or removed since a restart, what was started before it is what the call stands for.
        if let Some(task) = own.tasks().asked_as(&request) {
            return Ok(task);
        }
        let asked = ModelRequest { model: call.model.clone(), options: call.options.clone() };
        let (agent, model) = match &call.agent {
            Some(agent) if call.runs_a_workflow() => {
                let id = self.daemon.workflows().named(own.project(), call.model.as_deref().unwrap_or_default())?;
                (TaskAgent::Named(agent.clone()), ModelRequest { model: Some(id.to_string()), options: None })
            }
            Some(agent) => (TaskAgent::Named(agent.clone()), asked),
            // Lithium starts the agent, so it runs on what a thread of the project would, where it starts.
            None => (TaskAgent::Projects, asked),
        };
        let asked = DelegationRequest {
            task: message,
            title: call.title.clone(),
            worktree: false,
            role: None,
            agent,
            model,
            mode: None,
            plan: None,
            request: Some(request),
            values: call.values.clone(),
        };
        match machine {
            Some(machine) => elsewhere::agent(&self.daemon, own, machine, asked).await,
            None => delegation::delegate(&self.daemon, own.id(), asked).await.map_err(|refusal| refusal.message),
        }
    }

    /// The task the brief is part of, or `None` where the child holds it and no task has it. A thread of `machine`,
    /// where it names one, always has a task for it.
    async fn send_on(
        &self,
        call: &AgentCall,
        machine: Option<&str>,
        child: ThreadId,
        brief: &str,
        key: &str,
    ) -> Result<Option<Task>, String> {
        let own = self.daemon.thread(self.turn.thread()).ok_or("The run's thread is gone.")?;
        if let Some(machine) = machine {
            let sent = remote::send_once(&self.daemon, &own, (machine, child), brief.to_owned(), key).await;
            return sent.map(Some).map_err(|refusal| refusal.message);
        }
        let child = self.child(child)?;
        let send_id = send_id(own.id(), key);
        let sent = SentMessage {
            text: brief.to_owned(),
            send_id,
            agent: None,
            selection: None,
            steer: None,
            attachments: Vec::new(),
            unattended: true,
            scheduled_task: None,
            values: call.values.clone(),
        };
        let task = match delegation::send(&self.daemon, &child, sent, Author::Thread(own.id()))? {
            Some(Taken { task, .. }) => Some(task.ok_or("Lithium could not keep the agent's task.")?),
            None => {
                let begun = own.tasks().begun_by(None, child.id(), send_id);
                begun.or_else(|| own.tasks().open_of(None, child.id()))
            }
        };
        Ok(task.and_then(|task| own.tasks().get(task)))
    }

    /// A thread of this machine that an agent of this thread's runs started in, which is all a script can name here.
    fn child(&self, id: ThreadId) -> Result<Arc<Thread>, String> {
        let child = self.daemon.thread(id).ok_or("The agent's thread was deleted.")?;
        let ours = child.delegated_from().is_some_and(|from| from.thread == self.turn.thread());
        ours.then_some(child).ok_or_else(|| NOT_STARTED.to_owned())
    }
}

const NOT_STARTED: &str = "That thread is not one this workflow started.";

/// How a command ended, on whichever machine it ran, with the end of what it printed.
struct Ran {
    /// None where a signal ended it.
    code: Option<i32>,
    failed: Option<String>,
    printed: Vec<u8>,
}

fn command_line(command: &WorkflowCommand) -> String {
    format!("Run {}", shown_in_a_line(command))
}

/// What a call does, with the other machine it does it on.
fn on(line: String, machine: Option<&str>) -> String {
    match machine {
        Some(machine) => format!("{line} on {machine}"),
        None => line,
    }
}

/// Names one attempt at a call of the run in the turn that `turn` opened.
fn key(turn: ItemId, at: &[u32], attempt: u32) -> String {
    let at: Vec<String> = at.iter().map(u32::to_string).collect();
    format!("workflow:{}:{}:{attempt}", turn.0, at.join("."))
}

const NOT_HANDED_IN: &str = "You ended your turn and handed in no answer that was accepted, so the workflow that gave \
                             you this task cannot go on. Do not do the work again: answer from what you found.";

/// What an agent is told of how to answer.
fn hand_in(shape: &Shape) -> String {
    format!(
        "Hand in your answer with Lithium's tool `submit_answer`, as the last thing you do, even if you could not finish \
         the work. The workflow goes by that and not by your reply. Give `answer` every field of this shape and no \
         other:\n\n```json\n{}\n```",
        shape.told()
    )
}

/// The choice that what the user wrote names. One that differs only in case or closing punctuation counts, because a
/// script that took a written "no" for words of the user's own could go on with what they refused. Where that fits two
/// choices, it says neither.
fn written_choice<'a>(written: &str, choices: &'a [String]) -> Option<&'a String> {
    let plain = |text: &str| {
        text.trim_start().trim_end_matches(|end: char| end.is_whitespace() || ".!?".contains(end)).to_lowercase()
    };
    let exact = choices.iter().find(|choice| choice.trim() == written.trim());
    exact.or_else(|| {
        let meant = plain(written);
        let mut alike = choices.iter().filter(|choice| plain(choice) == meant);
        alike.next().filter(|_| alike.next().is_none())
    })
}

async fn heard(user: &mut mpsc::UnboundedReceiver<FromUser>) -> FromUser {
    match user.recv().await {
        Some(said) => said,
        None => std::future::pending().await,
    }
}

/// Returns once the task has ended, however long that takes, with whether its end counts as told already.
async fn ended(daemon: &Arc<Daemon>, parent: ThreadId, task: u32) -> (TaskEnd, bool) {
    while let Some(thread) = daemon.thread(parent) {
        let Some(mut events) = thread.events() else { break };
        let Some(held) = thread.tasks().get(task) else { break };
        if let Some(end) = held.ended {
            return (end, held.delivered.is_some());
        }
        drop(thread);
        loop {
            match events.recv().await {
                Ok(ThreadEvent::TaskEnded { task: ended, .. }) if ended == task => break,
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => break,
                Err(RecvError::Closed) => return std::future::pending().await,
            }
        }
    }
    // The thread was deleted, and its turn is about to be dropped.
    std::future::pending().await
}

/// Made from what it names, so that the message sent again after a restart is known to be the same one.
fn send_id(thread: ThreadId, key: &str) -> SendId {
    delegation::send_id_of(&format!("{}:{key}", thread.0))
}

/// The end of what a command printed, without the newline it ends with.
fn tail(printed: &[u8]) -> String {
    let printed = String::from_utf8_lossy(printed);
    let printed = printed.trim_end_matches(['\n', '\r']);
    match printed.len().checked_sub(OUTPUT_GIVEN) {
        None | Some(0) => printed.to_owned(),
        Some(over) => {
            let from = (over..printed.len()).find(|at| printed.is_char_boundary(*at)).unwrap_or(printed.len());
            format!("[{from} bytes before this were left out]\n{}", &printed[from..])
        }
    }
}
