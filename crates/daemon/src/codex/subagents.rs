//! Codex's subagents, as its app-server tells of them, read as T3 Code reads them. Each runs in a conversation of its
//! own in the same app-server, which Codex names as it starts the subagent, by one of two kinds of tool: a completed
//! call of `spawnAgent` names the conversation of each subagent it started, and the subagent's start, by the other
//! kind, says it. The subagent's conversation runs as turns, as any does: the first does what it was asked, and each
//! later turn, which its parent starts by sending it more, runs it again. Its turns end it, and so does Codex's word
//! of how it stands, by either kind of tool, unless it ended already. A subagent may start subagents of its own,
//! whose tasks show in its child, as T3 Code shows them.
//!
//! Every notification of a subagent's conversation is heard here, whatever turn of the parent's it falls in, since a
//! subagent goes on between them, in the order the daemon reads them, each once.

use super::protocol::{
    About, ActivityKind, AgentState, AgentStatus, CollabTool, ItemNotification, MessagePhase, Notification, RequestId,
    ThreadItem, TurnStatus, UserContent,
};
use super::translate::{Step as Translated, Translator, command_title, first_line};
use crate::subagents::{Started, Step, Subagent, Subagents};
use lithium_protocol::TaskStatus;
use std::collections::{HashMap, VecDeque};

/// The most turns remembered of conversations Codex is yet to say are a subagent's, as T3 Code remembers them, so
/// that conversations that never turn out to be one's cannot add up.
const EARLY_TURNS: usize = 64;

/// Codex's subagents in one app-server, as its notifications tell of them.
pub(super) struct Natives {
    /// Where they are told of; none for an app-server that runs no thread's turns.
    told: Option<Subagents>,
    /// The subagents started, by the conversation each runs in.
    agents: HashMap<String, Native>,
    /// The turns that started in conversations Codex is yet to say are a subagent's, by conversation, oldest first.
    early: VecDeque<(String, String)>,
}

/// A subagent that started.
struct Native {
    told: Subagent,
    /// The translation of its conversation's latest turn, once one has started.
    translator: Option<Translator>,
    /// Whether its latest turn, not its first, runs it again and is yet to say so, which the turn's first item, or its
    /// end, does, with what the parent sent it where the item is that.
    again: bool,
    /// The numbers its items are told by, by Codex's id for each.
    numbers: HashMap<String, u64>,
    ended: bool,
    /// The text of the latest answer of its latest turn.
    replied: String,
}

impl Natives {
    pub(super) fn new(told: Option<Subagents>) -> Self {
        Self { told, agents: HashMap::new(), early: VecDeque::new() }
    }

    /// Whether `conversation` is a subagent's.
    pub(super) fn knows(&self, conversation: &str) -> bool {
        self.agents.contains_key(conversation)
    }

    /// The translation of the latest turn of the subagent whose conversation is `conversation`, if one has started.
    pub(super) fn translator(&self, conversation: &str) -> Option<&Translator> {
        self.agents.get(conversation)?.translator.as_ref()
    }

    /// Hears `notification`, of the thread's own conversation.
    pub(super) fn hear_own(&mut self, notification: &Notification) {
        self.lifecycle(None, notification);
    }

    /// Hears `notification`, of the conversation `about` names, which is not the thread's own, returning Codex's ids
    /// for the requests it says Codex no longer waits on.
    pub(super) fn hear(&mut self, about: &About, notification: Notification) -> Vec<RequestId> {
        let Some(conversation) = about.conversation.as_deref() else { return Vec::new() };
        if self.told.is_none() || self.lifecycle(Some(conversation), &notification) {
            return Vec::new();
        }
        let Some(native) = self.agents.get_mut(conversation) else {
            if let (Notification::TurnStarted, Some(turn)) = (&notification, &about.turn) {
                if self.early.len() == EARLY_TURNS {
                    self.early.pop_front();
                }
                self.early.push_back((conversation.to_owned(), turn.clone()));
            }
            return Vec::new();
        };
        match notification {
            Notification::TurnStarted => {
                if let Some(turn) = &about.turn {
                    native.begin(turn.clone());
                }
                Vec::new()
            }
            notification => native.hear(about.turn.as_deref(), notification),
        }
    }

    /// Takes what `notification`, of the conversation `within`, or else of the thread's own, says of the subagents
    /// the conversation started, returning whether it said anything of them. Codex's word of how one stands holds
    /// whichever turn it comes in, since a subagent outlives the turn that started it.
    fn lifecycle(&mut self, within: Option<&str>, notification: &Notification) -> bool {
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
                        let started = Started {
                            call: format!("{id}:{conversation}"),
                            native: conversation.clone(),
                            title: String::new(),
                            prompt: prompt.clone().unwrap_or_default(),
                            model: model.clone().filter(|model| !model.trim().is_empty()),
                        };
                        self.start(within, conversation, started);
                    }
                }
            }
            ThreadItem::CollabAgentToolCall { agents_states, .. } => {
                for (conversation, AgentState { status, message }) in agents_states.iter().filter(|_| completed) {
                    let (Some(native), Some(status)) = (self.agents.get_mut(conversation), settled(*status)) else {
                        continue;
                    };
                    let result = message.clone().unwrap_or_else(|| native.replied.clone());
                    native.end(status, result);
                }
            }
            ThreadItem::SubAgentActivity { id, kind: ActivityKind::Started, agent_thread_id, agent_path, model } => {
                let started = Started {
                    call: format!("{id}:{agent_thread_id}"),
                    native: agent_thread_id.clone(),
                    title: agent_path.clone(),
                    prompt: String::new(),
                    model: model.clone().filter(|model| !model.trim().is_empty()),
                };
                self.start(within, agent_thread_id, started);
            }
            ThreadItem::SubAgentActivity { kind, agent_thread_id, .. } => {
                let status = match kind {
                    ActivityKind::Completed => TaskStatus::Completed,
                    ActivityKind::Interrupted => TaskStatus::Interrupted,
                    _ => return true,
                };
                if let Some(native) = self.agents.get_mut(agent_thread_id).filter(|_| completed) {
                    let result = native.replied.clone();
                    native.end(status, result);
                }
            }
            _ => return false,
        }
        true
    }

    /// Tells of the subagent that `started` in `conversation`, which the conversation `within` started, or else the
    /// thread's own, and goes on with the turns its conversation started before then.
    fn start(&mut self, within: Option<&str>, conversation: &str, started: Started) {
        if self.agents.contains_key(conversation) {
            return;
        }
        let told = match within {
            None => self.told.as_ref().map(|told| told.start(started)),
            Some(within) => self.agents.get(within).map(|parent| parent.told.start(started)),
        };
        let Some(told) = told else { return };
        let mut native = Native {
            told,
            translator: None,
            again: false,
            numbers: HashMap::new(),
            ended: false,
            replied: String::new(),
        };
        for (_, turn) in self.early.iter().filter(|(early, _)| early == conversation) {
            native.begin(turn.clone());
        }
        self.early.retain(|(early, _)| early != conversation);
        self.agents.insert(conversation.to_owned(), native);
    }
}

impl Native {
    /// A turn of the subagent's conversation began, which Codex named `turn`.
    fn begin(&mut self, turn: String) {
        self.again = self.translator.is_some();
        self.translator = Some(Translator::new(turn));
        self.replied.clear();
    }

    /// Hears `notification`, of the subagent's conversation, and of the turn `turn` if it names one, returning
    /// Codex's ids for the requests it says Codex no longer waits on.
    fn hear(&mut self, turn: Option<&str>, notification: Notification) -> Vec<RequestId> {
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
                Some(ThreadItem::UserMessage { content }) => text(content),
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
        let mut resolved = Vec::new();
        for step in translator.read(notification) {
            let step = match step {
                Translated::Start { key, kind, text } => Step::Start { item: self.number(key), kind, text },
                Translated::Append { key, text } => Step::Append { item: self.number(key), text },
                Translated::Input { key, given } => Step::Input { item: self.number(key), given },
                Translated::Attach { key, content } => {
                    let media_type = "text/plain".to_owned();
                    Step::Attach { item: self.number(key), media_type, content: content.into_bytes() }
                }
                Translated::Complete { key } => Step::Complete { item: self.number(key) },
                Translated::Fail { key } => Step::Fail { item: self.number(key) },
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
                    self.end(status, result);
                    continue;
                }
                // What the subagent's conversation runs on, and how full its context is, are not its parent's.
                Translated::Settled(_) | Translated::Context(_) => continue,
            };
            // Its child's turn ends with it, as Codex's word of how it stands may end it before its turn does.
            if !self.ended {
                self.told.show(step);
            }
        }
        resolved
    }

    /// The number the item Codex names `key` is told by.
    fn number(&mut self, key: String) -> u64 {
        let next = self.numbers.len() as u64;
        *self.numbers.entry(key).or_insert(next)
    }

    /// The subagent ended as `status` says, coming to `result`, unless it ended already.
    fn end(&mut self, status: TaskStatus, result: String) {
        if !std::mem::replace(&mut self.ended, true) {
            self.told.end(status, result);
        }
    }
}

/// The status of a subagent Codex says stands as `status`, if that ends it, as T3 Code reads it.
fn settled(status: AgentStatus) -> Option<TaskStatus> {
    Some(match status {
        AgentStatus::Interrupted => TaskStatus::Interrupted,
        AgentStatus::Completed => TaskStatus::Completed,
        AgentStatus::Errored | AgentStatus::NotFound => TaskStatus::Failed,
        AgentStatus::Shutdown => TaskStatus::Cancelled,
        AgentStatus::PendingInit | AgentStatus::Running | AgentStatus::Other => return None,
    })
}

/// The text of `content`, what a conversation's turn was given.
fn text(content: &[UserContent]) -> String {
    let texts = content.iter().filter_map(|content| match content {
        UserContent::Text { text } => Some(text.as_str()),
        UserContent::Other => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}
