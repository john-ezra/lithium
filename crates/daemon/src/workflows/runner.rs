//! The agent of a thread that runs workflows. A turn is one run: it gives the script what it asks for, shows what came
//! of it in the conversation, and keeps each answer in the thread's file before the script sees it.

use super::Workflows;
use super::record::{Answered, Begun, RecordedRun, RunLine, digest};
use super::script::{AgentCall, Answer, Call, Ending, Playing, Said};
use crate::agent::{
    Agent, FromUser, ItemInput, OpenItem, Turn, TurnFailed, TurnFuture, TurnStart, first_line, unsaved,
};
use crate::attachments::with_paths;
use crate::child::watched::{failure, watched};
use crate::daemon::Daemon;
use crate::delegation::{self, Author, DelegationRequest, ModelRequest, Taken, held_speed, option_ids};
use crate::setup::shell_command;
use crate::store::RecordFailure;
use crate::thread::{SentMessage, Thread};
use crate::viewer;
use lithium_protocol::{
    AcceptedAnswers, Answer as Allowed, Choice, ItemKind, Question, Reply, RuntimeMode, SendId, Task, TaskEnd,
    TaskStatus, ThreadEvent, ThreadId, Todo, TodoState, WORKFLOW_AGENT,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::oneshot;

/// In bytes, of what a command printed last. The thread keeps more of it for the user.
const OUTPUT_GIVEN: usize = 64 << 10;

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
            Run::new(daemon, turn, recorded).play().await
        })
    }
}

/// The workflow the message chose, as it is now, of the thread's own project.
fn chosen(daemon: &Arc<Daemon>, turn: &Turn, task: &str) -> Result<Begun, TurnFailed> {
    let thread = daemon.thread(turn.thread()).ok_or_else(|| TurnFailed("This thread is gone.".to_owned()))?;
    let chosen = turn.selection().model.and_then(|model| model.parse().ok());
    let Some(id) = chosen else {
        return Err(TurnFailed("No workflow is chosen. Choose one where you choose a model.".to_owned()));
    };
    let workflow = daemon.workflows().get(thread.project(), id).ok_or_else(|| {
        TurnFailed("This project no longer has the workflow this message was for. Choose another.".to_owned())
    })?;
    let task = with_paths(task, turn.attachments());
    Ok(Begun { workflow: workflow.name, task, steps: workflow.steps, script: workflow.script })
}

/// Waits for ever where the daemon is stopping: what was not kept is asked for again once it is back.
async fn on_file(recorded: Result<(), RecordFailure>) -> Result<(), TurnFailed> {
    match recorded {
        Ok(()) => Ok(()),
        Err(RecordFailure::Closed) => std::future::pending().await,
        Err(RecordFailure::Failed(why)) => Err(unsaved(&why)),
    }
}

/// The user interrupted the turn, which then ends however the future does.
struct Interrupted;

struct Run<'a> {
    daemon: Arc<Daemon>,
    turn: &'a mut Turn,
    begun: Begun,
    /// The answers on record that the script has yet to ask for again.
    past: VecDeque<Answered>,
    steps: Vec<Todo>,
    /// The commands the user allowed for the rest of the run.
    allowed: HashSet<String>,
}

impl<'a> Run<'a> {
    fn new(daemon: Arc<Daemon>, turn: &'a mut Turn, RecordedRun { begun, answers }: RecordedRun) -> Self {
        let steps = begun.steps.iter().map(|step| Todo { text: step.clone(), state: TodoState::Pending }).collect();
        Self { daemon, turn, begun, past: answers, steps, allowed: HashSet::new() }
    }

    /// A step that the run ended in without reaching the next is done only where the script ran to its end, and is not
    /// left as one at work however else the run ended.
    async fn play(mut self) -> Result<(), TurnFailed> {
        let ended = self.follow().await;
        let state = if matches!(ended, Ok(Some(Ending::Finished))) { TodoState::Done } else { TodoState::Pending };
        for todo in self.steps.iter_mut().filter(|todo| todo.state == TodoState::InProgress) {
            todo.state = state;
        }
        self.turn.todos(self.steps);
        match ended? {
            None | Some(Ending::Finished) => Ok(()),
            Some(Ending::Stopped(reason)) => {
                self.turn.say(ItemKind::AssistantText, &format!("The workflow stopped: {reason}"));
                Ok(())
            }
            Some(Ending::Failed(why)) => Err(TurnFailed(why)),
        }
    }

    /// Does what the script asks for until it ends. `None` once the user has interrupted.
    async fn follow(&mut self) -> Result<Option<Ending>, TurnFailed> {
        self.show_steps();
        let mut playing = Playing::start(&self.begun.script, &self.begun.task);
        let mut made = 0;
        loop {
            let said = tokio::select! {
                said = playing.next() => said,
                () = interrupted(self.turn) => return Ok(None),
            };
            let (call, answering) = match said {
                Said::Called(call, answering) => (call, answering),
                Said::Ended(_) if !self.past.is_empty() => return Err(TurnFailed(CHANGED.to_owned())),
                Said::Ended(ending) => return Ok(Some(ending)),
            };
            made += 1;
            let at = vec![made];
            let Some(answer) = self.answer(&call, at).await? else { return Ok(None) };
            // Heard by a script that has ended by itself, whose ending comes next.
            let _ = answering.send(answer);
        }
    }

    /// `None` once the user has interrupted.
    async fn answer(&mut self, call: &Call, at: Vec<u32>) -> Result<Option<Answer>, TurnFailed> {
        if let Call::Step(step) = call {
            self.enter(step);
            return Ok(Some(Answer::Done));
        }
        let asked = digest(call);
        if let Some(past) = self.past.pop_front() {
            if past.at != at || past.asked != asked {
                return Err(TurnFailed(CHANGED.to_owned()));
            }
            if let (Call::Run { command }, Answer::Ran { allowed: true, .. }) = (call, &past.answer) {
                self.allowed.insert(command.clone());
            }
            self.show_steps();
            return Ok(Some(past.answer));
        }
        let carried_out = match call {
            Call::Say(text) => {
                self.turn.say(ItemKind::AssistantText, text);
                Ok(Answer::Done)
            }
            Call::Ask { title, choices } => self.ask(title, choices).await,
            Call::Run { command } => self.run(command).await,
            Call::Read { path } => Ok(self.read(path).await),
            Call::Agent(call) => self.agent(call, &at).await,
            Call::Step(_) => Ok(Answer::Done),
        };
        let Ok(answer) = carried_out else { return Ok(None) };
        on_file(self.turn.record_run(RunLine::Answered(Answered { at, asked, answer: answer.clone() }))).await?;
        Ok(Some(answer))
    }

    fn enter(&mut self, step: &str) {
        for todo in &mut self.steps {
            if todo.text == step {
                todo.state = TodoState::InProgress;
            } else if todo.state == TodoState::InProgress {
                todo.state = TodoState::Done;
            }
        }
        self.show_steps();
    }

    /// Not while the script goes over what is on record, whose steps the thread shows already.
    fn show_steps(&mut self) {
        if self.past.is_empty() {
            self.turn.todos(self.steps.clone());
        }
    }

    async fn ask(&mut self, title: &str, choices: &[String]) -> Result<Answer, Interrupted> {
        let step = self.steps.iter().find(|todo| todo.state == TodoState::InProgress);
        let question = Question {
            header: step.map_or(&self.begun.workflow, |step| &step.text).clone(),
            text: title.to_owned(),
            choices: choices.iter().map(|label| Choice { label: label.clone(), description: String::new() }).collect(),
            several: false,
        };
        let asked = self.turn.ask_questions(vec![question]);
        let reply = loop {
            match self.turn.from_user().await {
                FromUser::Interrupt => return Err(Interrupted),
                FromUser::Reply { questions, replies } if questions == asked.id() => break replies.into_iter().next(),
                _ => {}
            }
        };
        Ok(match reply {
            Some(Reply::Chose(chosen)) => {
                let label = chosen.first().and_then(|at| choices.get(*at as usize)).cloned();
                Answer::Asked { text: label.clone().unwrap_or_default(), choice: label }
            }
            Some(Reply::Wrote(text)) => {
                let written = text.trim();
                Answer::Asked { choice: choices.iter().find(|choice| *choice == written).cloned(), text }
            }
            None => Answer::Asked { choice: None, text: String::new() },
        })
    }

    async fn run(&mut self, command: &str) -> Result<Answer, Interrupted> {
        let folder = match self.folder() {
            Ok(folder) => folder,
            Err(why) => return Ok(Answer::Refused(why)),
        };
        let item =
            self.turn.start_item(ItemKind::ToolCall, &format!("Run {}", first_line(command).unwrap_or_default()));
        self.turn.give_input(&item, ItemInput::Command(command.to_owned())).await;
        match self.may_run(command, &item).await? {
            true => {}
            false => {
                self.turn.fail(item);
                return Ok(Answer::Refused(format!("The user did not allow the command: {command}")));
            }
        }
        let shell = shell_command(self.daemon.git(), command, &folder);
        let (git, own) = (self.daemon.git().clone(), self.turn.thread());
        let (stop, stopped) = oneshot::channel::<()>();
        let start = |command: &mut tokio::process::Command| git.start_own(Some(own), NAMED, command);
        // Waits for ever where the sender is dropped, which only the end of the command does.
        let asked = async {
            if stopped.await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let mut running = std::pin::pin!(watched(shell, start, asked, |_| {}));
        let ran = tokio::select! {
            ran = &mut running => ran,
            () = interrupted(self.turn) => {
                let _ = stop.send(());
                let _ = running.await;
                return Err(Interrupted);
            }
        };
        let (status, printed) = match ran {
            Ok(ran) => ran,
            Err(error) => {
                self.turn.fail(item);
                return Ok(Answer::Refused(format!("The command could not be started: {error}")));
            }
        };
        let (printed, failed) = (printed.whole(), failure(status));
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
        Ok(Answer::Ran { code: status.code(), output, allowed: self.allowed.contains(command) })
    }

    /// Where the run's commands and agents work too.
    fn folder(&self) -> Result<String, String> {
        Ok(self.daemon.thread(self.turn.thread()).ok_or("The run's thread is gone.")?.folder())
    }

    /// Unasked in every mode, as an agent reads the files of its folder.
    async fn read(&mut self, path: &str) -> Answer {
        let item = self.turn.start_item(ItemKind::ToolCall, &format!("Read {}", first_line(path).unwrap_or_default()));
        let read = match self.folder() {
            Ok(folder) => viewer::read_within(folder, path.to_owned(), self.daemon.store().home().userdata()).await,
            Err(why) => Err(why),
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
    async fn may_run(&mut self, command: &str, item: &OpenItem) -> Result<bool, Interrupted> {
        let selection = self.turn.selection();
        if (selection.mode == RuntimeMode::FullAccess && !selection.plan) || self.allowed.contains(command) {
            return Ok(true);
        }
        let line = format!("Run {}", first_line(command).unwrap_or_default());
        let takes = AcceptedAnswers { session: true, words: false };
        let request = self.turn.ask(&line, Some(item), Some(command), takes).await;
        loop {
            match self.turn.from_user().await {
                FromUser::Interrupt => return Err(Interrupted),
                FromUser::Answer { request: answered, answer } if answered == request.id() => {
                    if answer == Allowed::AllowForSession {
                        self.allowed.insert(command.to_owned());
                    }
                    return Ok(matches!(answer, Allowed::Allow | Allowed::AllowForSession));
                }
                _ => {}
            }
        }
    }

    async fn agent(&mut self, call: &AgentCall, at: &[u32]) -> Result<Answer, Interrupted> {
        let named = match call.thread.map(|child| self.child(child)) {
            Some(Ok(child)) => child.title(),
            Some(Err(why)) => return Ok(Answer::Refused(why)),
            None => delegation::title(call.title.as_deref(), &call.brief),
        };
        let item = self.turn.start_item(ItemKind::ToolCall, &format!("Agent {named}"));
        self.turn.give_input(&item, ItemInput::Tool(json!({"brief": call.brief}).to_string())).await;
        let answer = match self.agent_reply(call, at).await? {
            Ok((reply, thread)) => Answer::Agent { reply, thread },
            Err(why) => Answer::Refused(why),
        };
        let (said, failed) = match &answer {
            Answer::Agent { reply, .. } => (reply, false),
            Answer::Refused(why) => (why, true),
            _ => return Ok(answer),
        };
        let _ = self.turn.attach(&item, "text/markdown", said.clone().into_bytes()).await;
        match failed {
            true => self.turn.fail(item),
            false => self.turn.complete(item),
        }
        Ok(answer)
    }

    /// What the agent replied, and its thread, or why there is no reply. An agent cut off by the daemon's stopping is
    /// given the brief again in the same thread, where it finds what it had done, until one of them ends by itself.
    async fn agent_reply(
        &mut self,
        call: &AgentCall,
        at: &[u32],
    ) -> Result<Result<(String, ThreadId), String>, Interrupted> {
        let mut child = call.thread;
        for attempt in 0_u32.. {
            let key = self.key(at, attempt);
            let task = match child {
                None => self.delegate(call, key).await.map(Some),
                Some(child) => self.send_on(child, &call.brief, &key),
            };
            let task = match task {
                Ok(Some(task)) => task,
                // The daemon stopped after the child took the brief and before that was a task of this thread.
                Ok(None) => continue,
                Err(why) => return Ok(Err(why)),
            };
            let own = self.turn.thread();
            let end = tokio::select! {
                end = ended(&self.daemon, own, task.id) => end,
                () = interrupted(self.turn) => {
                    if let Some(own) = self.daemon.thread(own) {
                        delegation::cancel(&self.daemon, &own, &task);
                    }
                    return Err(Interrupted);
                }
            };
            if let Some(own) = self.daemon.thread(own) {
                own.tasks().deliver(task.id);
            }
            let said = delegation::result_text(self.daemon.store(), &end.result).await;
            if end.status == TaskStatus::Failed && self.cut_by_the_stop(&task, &end) {
                child = self.daemon.thread(task.child).map(|child| child.id()).or(child);
                continue;
            }
            return Ok(match end.status {
                TaskStatus::Completed => Ok((said, task.child)),
                status => Err(format!("The agent {}: {said}", delegation::status_name(status))),
            });
        }
        unreachable!("the attempts end only by returning")
    }

    /// Whether the daemon recorded that its own stopping ended the task. Any other failure is the script's to hear of, so
    /// only a restart leads to another attempt.
    fn cut_by_the_stop(&self, task: &Task, end: &TaskEnd) -> bool {
        let stopped = || Some(self.daemon.thread(task.child)?.stopped_since(task.child_message?));
        end.unmade || stopped().unwrap_or(false)
    }

    /// Names one attempt at a call, the same after a restart.
    fn key(&self, at: &[u32], attempt: u32) -> String {
        let at: Vec<String> = at.iter().map(u32::to_string).collect();
        format!("workflow:{}:{}:{attempt}", self.turn.opening().0, at.join("."))
    }

    async fn delegate(&self, call: &AgentCall, request: String) -> Result<Task, String> {
        if call.agent.as_deref() == Some(WORKFLOW_AGENT) {
            return Err("A workflow cannot start another workflow yet.".to_owned());
        }
        let own = self.daemon.thread(self.turn.thread()).ok_or("The run's thread is gone.")?;
        let (agent, model) = match &call.agent {
            Some(agent) => (agent.clone(), ModelRequest { model: call.model.clone(), options: call.options.clone() }),
            // Lithium starts the agent here, so it runs on what a thread of the project would.
            None => {
                let project = self.daemon.project(own.project()).ok_or("The run's project is gone.")?;
                let (agent, started) = self.daemon.starts_on(project, None)?;
                let mut options = option_ids(&started.options);
                // The child is held to standard speed without a word, where asking for the speed kept would be refused.
                let accounts = self.daemon.accounts().listed(self.daemon.agents());
                if let Some((speed, _)) = held_speed(&self.daemon, &accounts, &agent) {
                    options.remove(speed.as_str());
                }
                let held = options.into_iter().map(|(id, value)| (id.to_owned(), value.to_owned())).collect();
                let model = match call.model.is_some() {
                    true => ModelRequest { model: call.model.clone(), options: call.options.clone() },
                    false => ModelRequest {
                        model: started.model,
                        options: call.options.clone().or(Some(held)).filter(|options| !options.is_empty()),
                    },
                };
                (agent, model)
            }
        };
        let asked = DelegationRequest {
            task: call.brief.clone(),
            title: call.title.clone(),
            worktree: false,
            role: None,
            agent: Some(agent),
            model,
            mode: None,
            plan: None,
            request: Some(request),
        };
        delegation::delegate(&self.daemon, own.id(), asked).await.map_err(|refusal| refusal.message)
    }

    /// The task the brief is part of, or `None` where the child holds it and no task has it.
    fn send_on(&self, child: ThreadId, brief: &str, key: &str) -> Result<Option<Task>, String> {
        let own = self.daemon.thread(self.turn.thread()).ok_or("The run's thread is gone.")?;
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
        };
        let task = match delegation::send(&self.daemon, &child, sent, Author::Thread(own.id()))? {
            Some(Taken { task, .. }) => Some(task.ok_or("Lithium could not keep the agent's task.")?),
            None => {
                let begun = own.tasks().begun_by(child.id(), send_id);
                begun.or_else(|| own.tasks().open_of(None, child.id()))
            }
        };
        Ok(task.and_then(|task| own.tasks().get(task)))
    }

    /// A thread an agent of this thread's runs started in, which is all a script can name.
    fn child(&self, id: ThreadId) -> Result<Arc<Thread>, String> {
        let child = self.daemon.thread(id).ok_or("The agent's thread was deleted.")?;
        let ours = child.delegated_from().is_some_and(|from| from.thread == self.turn.thread());
        ours.then_some(child).ok_or_else(|| "That thread is not one this workflow started.".to_owned())
    }
}

async fn interrupted(turn: &mut Turn) {
    while turn.from_user().await != FromUser::Interrupt {}
}

/// Returns once the task has ended, however long that takes.
async fn ended(daemon: &Arc<Daemon>, parent: ThreadId, task: u32) -> TaskEnd {
    while let Some(thread) = daemon.thread(parent) {
        let Some(mut events) = thread.events() else { break };
        let Some(held) = thread.tasks().get(task) else { break };
        if let Some(end) = held.ended {
            return end;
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
    let hash = Sha256::digest(format!("{}:{key}", thread.0));
    let digits: String = hash.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    digits.parse().expect("sixteen bytes are 32 hexadecimal digits")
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
