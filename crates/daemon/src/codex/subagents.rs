//! A subagent outlives the parent's turn that started it, so its notifications are heard whatever turn of the parent's
//! they fall in. Codex goes on with a subagent's turns after the user interrupts the turn they run under, so those are
//! interrupted here.

use super::protocol::{
    About, ActivityKind, AgentState, AgentStatus, CollabTool, ItemNotification, MessagePhase, Notification, RequestId,
    ThreadItem, TurnStatus, UserContent,
};
use super::translate::{Step as Translated, Translator, command_title};
use crate::agent::first_line;
use crate::subagents::{NewSubagent, Subagent, Subagents};
use lithium_protocol::TaskStatus;
use std::collections::{HashMap, HashSet, VecDeque};

const EARLY_TURNS: usize = 64;

pub(super) struct Natives {
    /// None for an app-server that runs no thread's turns.
    told: Option<Subagents>,
    agents: HashMap<String, Native>,
    /// Codex may start a conversation's turns before it says the conversation is a subagent's. Oldest first.
    early: VecDeque<(String, String)>,
    turns: Turns,
    /// Subagents' turns that run under a stopped turn, held until the app-server is asked to interrupt them.
    late: Vec<(String, String)>,
}

#[derive(Default)]
struct Turns {
    /// The thread's own conversation's running turn.
    own: Option<String>,
    /// Turns of any conversation that ended without completing, or that the user stopped.
    stopped: HashSet<String>,
}

impl Turns {
    fn ended(&mut self, turn: Option<&String>, status: TurnStatus) {
        if let Some(turn) = turn.filter(|_| matches!(status, TurnStatus::Interrupted | TurnStatus::Failed)) {
            self.stopped.insert(turn.clone());
        }
    }
}

struct Native {
    told: Subagent,
    /// As Codex said it was started on.
    model: Option<String>,
    /// None where the thread's own conversation started it.
    within: Option<String>,
    /// The parent's turn it was started in, or that was running as its latest turn started.
    asked_in: Option<String>,
    translator: Option<Translator>,
    running: bool,
    /// Its latest turn is a later one, not its first, and has yet to tell the parent so, which the turn's first item or
    /// its end does.
    again: bool,
    numbers: HashMap<String, u64>,
    ended: bool,
    replied: String,
}

impl Natives {
    pub(super) fn new(told: Option<Subagents>) -> Self {
        Self { told, agents: HashMap::new(), early: VecDeque::new(), turns: Turns::default(), late: Vec::new() }
    }

    pub(super) fn knows(&self, conversation: &str) -> bool {
        self.agents.contains_key(conversation)
    }

    /// A nested request appears in the root conversation, which lists only its direct children.
    pub(super) fn direct_child<'a>(&'a self, mut conversation: &'a str) -> Option<&'a str> {
        while let Some(parent) = &self.agents.get(conversation)?.within {
            conversation = parent;
        }
        Some(conversation)
    }

    /// Whether any of them still runs.
    pub(super) fn run(&self) -> bool {
        self.agents.values().any(|native| native.running)
    }

    pub(super) fn model(&self, conversation: &str) -> Option<String> {
        self.agents.get(conversation)?.model.clone()
    }

    pub(super) fn translator(&self, conversation: &str) -> Option<&Translator> {
        self.agents.get(conversation)?.translator.as_ref()
    }

    pub(super) fn hear_own(&mut self, about: &About, notification: &Notification) {
        match notification {
            Notification::TurnStarted => self.turns.own.clone_from(&about.turn),
            Notification::TurnCompleted(completed) => {
                self.turns.ended(about.turn.as_ref(), completed.turn.status);
                self.turns.own.take_if(|own| about.turn.as_ref() == Some(own));
            }
            notification => drop(self.lifecycle(None, about.turn.as_deref(), notification)),
        }
    }

    /// Returns the requests Codex says it no longer waits on.
    pub(super) fn hear(&mut self, about: &About, notification: Notification) -> Vec<RequestId> {
        let Some(conversation) = about.conversation.as_deref() else { return Vec::new() };
        if let Notification::TurnCompleted(completed) = &notification {
            self.turns.ended(about.turn.as_ref(), completed.turn.status);
        }
        if self.told.is_none() || self.lifecycle(Some(conversation), about.turn.as_deref(), &notification) {
            return Vec::new();
        }
        let (Notification::TurnStarted, Some(turn)) = (&notification, &about.turn) else {
            let Some(native) = self.agents.get_mut(conversation) else { return Vec::new() };
            return native.hear(about.turn.as_deref(), notification, &self.turns);
        };
        if self.agents.contains_key(conversation) {
            self.begin(conversation, turn.clone());
        } else {
            if self.early.len() == EARLY_TURNS {
                self.early.pop_front();
            }
            self.early.push_back((conversation.to_owned(), turn.clone()));
        }
        Vec::new()
    }

    /// `turn` counts as stopped from now, before Codex says it ended.
    pub(super) fn stop(&mut self, turn: &str) {
        self.turns.stopped.insert(turn.to_owned());
        let under = self.agents.iter().filter_map(|(conversation, native)| {
            let running = native.running_turn()?;
            self.descends(conversation, |asked_in| asked_in == turn).then(|| (conversation.clone(), running.to_owned()))
        });
        let under: Vec<_> = under.collect();
        self.late.extend(under);
    }

    pub(super) fn late(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.late)
    }

    fn begin(&mut self, conversation: &str, turn: String) {
        let parent = |native: &Native| match &native.within {
            None => self.turns.own.clone(),
            Some(within) => self.agents.get(within).and_then(Native::running_turn).map(str::to_owned),
        };
        // The parent's turn running as this turn starts is taken as what asked it.
        let parent = self.agents.get(conversation).and_then(parent);
        if let (Some(parent), Some(native)) = (parent, self.agents.get_mut(conversation)) {
            native.asked_in = Some(parent);
        }
        let late = self.after_stopped(conversation);
        let Some(native) = self.agents.get_mut(conversation) else { return };
        if late {
            let result = native.replied.clone();
            native.end(TaskStatus::Interrupted, result, &self.turns);
            self.late.push((conversation.to_owned(), turn));
            return;
        }
        native.begin(turn);
    }

    fn after_stopped(&self, conversation: &str) -> bool {
        self.descends(conversation, |turn| self.turns.stopped.contains(turn))
    }

    fn descends(&self, conversation: &str, from: impl Fn(&str) -> bool) -> bool {
        let mut at = self.agents.get(conversation);
        while let Some(native) = at {
            if native.asked_in.as_deref().is_some_and(&from) {
                return true;
            }
            at = native.within.as_deref().and_then(|within| self.agents.get(within));
        }
        false
    }

    /// Returns whether the notification spoke of subagents. Codex's word of how one stands holds whichever turn it
    /// comes in, since a subagent outlives the turn that started it.
    fn lifecycle(&mut self, within: Option<&str>, turn: Option<&str>, notification: &Notification) -> bool {
        let (item, completed) = match notification {
            Notification::ItemStarted(ItemNotification { item }) => (item, false),
            Notification::ItemCompleted(ItemNotification { item }) => (item, true),
            _ => return false,
        };
        match item {
            ThreadItem::CollabAgentToolCall {
                id,
                tool: CollabTool::SpawnAgent,
                receiver_thread_ids,
                prompt,
                model,
                ..
            } => {
                // Codex names the conversations it started only once the call completes.
                if completed {
                    for conversation in receiver_thread_ids {
                        let started = NewSubagent {
                            call: format!("{id}:{conversation}"),
                            native: conversation.clone(),
                            title: String::new(),
                            prompt: prompt.clone().unwrap_or_default(),
                            model: model.clone().filter(|model| !model.trim().is_empty()),
                            stops: None,
                        };
                        self.start(within, turn, conversation, started);
                    }
                }
            }
            ThreadItem::CollabAgentToolCall { agents_states, .. } => {
                for (conversation, AgentState { status, message }) in agents_states.iter().filter(|_| completed) {
                    let (Some(native), Some(status)) = (self.agents.get_mut(conversation), settled(*status)) else {
                        continue;
                    };
                    let result = message.clone().unwrap_or_else(|| native.replied.clone());
                    native.end(status, result, &self.turns);
                }
            }
            ThreadItem::SubAgentActivity { id, kind: ActivityKind::Started, agent_thread_id, agent_path, model } => {
                let started = NewSubagent {
                    call: format!("{id}:{agent_thread_id}"),
                    native: agent_thread_id.clone(),
                    title: agent_path.clone(),
                    prompt: String::new(),
                    model: model.clone().filter(|model| !model.trim().is_empty()),
                    stops: None,
                };
                self.start(within, turn, agent_thread_id, started);
            }
            ThreadItem::SubAgentActivity { kind, agent_thread_id, .. } => {
                let status = match kind {
                    ActivityKind::Completed => TaskStatus::Completed,
                    ActivityKind::Interrupted => TaskStatus::Interrupted,
                    _ => return true,
                };
                if let Some(native) = self.agents.get_mut(agent_thread_id).filter(|_| completed) {
                    let result = native.replied.clone();
                    native.end(status, result, &self.turns);
                }
            }
            _ => return false,
        }
        true
    }

    fn start(&mut self, within: Option<&str>, turn: Option<&str>, conversation: &str, started: NewSubagent) {
        if self.agents.contains_key(conversation) {
            return;
        }
        let model = started.model.clone();
        let told = match within {
            None => self.told.as_ref().map(|told| told.start(started)),
            Some(within) => self.agents.get(within).map(|parent| parent.told.start(started)),
        };
        let Some(told) = told else { return };
        let native = Native {
            told,
            model,
            within: within.map(str::to_owned),
            asked_in: turn.map(str::to_owned),
            translator: None,
            running: false,
            again: false,
            numbers: HashMap::new(),
            ended: false,
            replied: String::new(),
        };
        self.agents.insert(conversation.to_owned(), native);
        let (early, others) = std::mem::take(&mut self.early).into_iter().partition(|(early, _)| early == conversation);
        self.early = others;
        for (_, turn) in early {
            self.begin(conversation, turn);
        }
    }
}

impl Native {
    fn begin(&mut self, turn: String) {
        self.again = self.translator.is_some();
        self.translator = Some(Translator::new(turn));
        self.running = true;
        self.replied.clear();
    }

    fn running_turn(&self) -> Option<&str> {
        self.translator.as_ref().filter(|_| self.running).map(Translator::turn)
    }

    fn hear(&mut self, turn: Option<&str>, notification: Notification, turns: &Turns) -> Vec<RequestId> {
        let Some(translator) = &mut self.translator else { return Vec::new() };
        if turn.is_some_and(|turn| turn != translator.turn()) {
            return Vec::new();
        }
        let item = match &notification {
            Notification::ItemStarted(ItemNotification { item }) => Some(item),
            _ => None,
        };
        let shows = matches!(
            notification,
            Notification::ItemStarted(_) | Notification::ItemCompleted(_) | Notification::TurnCompleted(_)
        );
        if self.again && shows {
            self.again = false;
            let sent = match item {
                Some(ThreadItem::UserMessage { content, .. }) => text(content),
                _ => String::new(),
            };
            self.told.resume(translator.turn().to_owned(), sent);
            self.ended = false;
        }
        if let Some(ThreadItem::CommandExecution { command, command_actions, .. }) = item
            && !self.ended
            && let Some(progress) = first_line(&command_title(command, command_actions))
        {
            self.told.progress(progress.to_owned());
        }
        if let Notification::ItemCompleted(ItemNotification {
            item: ThreadItem::AgentMessage { text, phase: None | Some(MessagePhase::FinalAnswer), .. },
        }) = &notification
        {
            self.replied.clone_from(text);
        }
        let interrupted = matches!(&notification, Notification::TurnCompleted(completed)
            if completed.turn.status == TurnStatus::Interrupted);
        if let Notification::TurnCompleted(_) = notification {
            self.running = false;
        }
        let mut resolved = Vec::new();
        for step in translator.read(notification) {
            let step = match step {
                Translated::Item(step) => step.keyed(|key| self.number(key)),
                Translated::Resolved(id) => {
                    resolved.push(id);
                    continue;
                }
                Translated::Ended(outcome) => {
                    let (status, result) = match outcome {
                        Ok(()) => (TaskStatus::Completed, self.replied.clone()),
                        Err(_) if interrupted => (TaskStatus::Interrupted, self.replied.clone()),
                        Err(why) => (TaskStatus::Failed, why),
                    };
                    self.end(status, result, turns);
                    continue;
                }
                // What the subagent's conversation runs on, how full its context is, its plan, and what it was sent,
                // are not its parent's.
                Translated::Settled(_) | Translated::Context(_) | Translated::Todos(_) | Translated::Steered(_) => {
                    continue;
                }
            };
            // Codex's word of how it stands may end it before its turn does.
            if !self.ended {
                self.told.show(step);
            }
        }
        resolved
    }

    fn number(&mut self, key: String) -> u64 {
        let next = self.numbers.len() as u64;
        *self.numbers.entry(key).or_insert(next)
    }

    fn end(&mut self, status: TaskStatus, result: String, turns: &Turns) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        // Unread only while no turn of the thread's runs, since a running turn hears of the end from Codex, and never
        // when the turn that asked the subagent was stopped.
        let unread = self.within.is_none()
            && matches!(status, TaskStatus::Completed | TaskStatus::Failed)
            && turns.own.is_none()
            && self.asked_in.as_ref().is_none_or(|turn| !turns.stopped.contains(turn));
        self.told.end(status, result, unread);
    }
}

fn settled(status: AgentStatus) -> Option<TaskStatus> {
    Some(match status {
        AgentStatus::Interrupted => TaskStatus::Interrupted,
        AgentStatus::Completed => TaskStatus::Completed,
        AgentStatus::Errored | AgentStatus::NotFound => TaskStatus::Failed,
        AgentStatus::Shutdown => TaskStatus::Cancelled,
        AgentStatus::PendingInit | AgentStatus::Running | AgentStatus::Other => return None,
    })
}

fn text(content: &[UserContent]) -> String {
    let texts = content.iter().filter_map(|content| match content {
        UserContent::Text { text } => Some(text.as_str()),
        UserContent::Other => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}
