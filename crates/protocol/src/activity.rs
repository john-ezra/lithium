//! A short view of the work behind a thread's status. A reply can be ready with commands still running.
//! The live thread retains the full lists. Keep workspace updates and agent tool replies bounded.

use crate::{ItemId, ItemKind, ItemState, Task, TerminalHint, Thread, ThreadId, ThreadState};
use serde::{Deserialize, Serialize};

const PREVIEWS: usize = 12;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ThreadActivity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<InputNeeded>,
    /// Only the item number travels with the live group listing. No prompt or answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_item: Option<ItemId>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandActivity>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskActivity>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub watches: Vec<WatchActivity>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<TerminalHint>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

impl ThreadActivity {
    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputNeeded {
    Question,
    Permission,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandActivity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub description: String,
    pub awaited: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskActivity {
    pub task_id: u32,
    pub child_thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchActivity {
    pub repository: String,
    pub number: u64,
    pub until_merged: bool,
}

fn preview(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(160) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

/// The name given to a delegation, also used to recognize a wait without a request key.
pub fn task_title(asked: Option<&str>, task: &str) -> String {
    const TITLE_LIMIT: usize = 72;
    let line = asked.map(str::trim).filter(|title| !title.is_empty());
    let line = line.or_else(|| task.lines().map(str::trim).find(|line| !line.is_empty())).unwrap_or("Delegated task");
    match line.char_indices().nth(TITLE_LIMIT) {
        Some(_) => {
            let cut = line.char_indices().nth(TITLE_LIMIT - 3).map_or(line.len(), |(at, _)| at);
            format!("{}...", &line[..cut])
        }
        None => line.to_owned(),
    }
}

impl Thread {
    pub fn activity(&self) -> ThreadActivity {
        // Agent replies need the kind of input. Only an interface comparing
        // successive listings needs to identify the request.
        ThreadActivity { input_item: None, ..self.listed_activity() }
    }

    pub fn listed_activity(&self) -> ThreadActivity {
        self.listed_activity_with_state(self.state())
    }

    /// As [`Self::listed_activity`], using a `state` already read from this thread.
    pub fn listed_activity_with_state(&self, state: ThreadState) -> ThreadActivity {
        let mut activity = ThreadActivity::default();
        if state == ThreadState::Waiting {
            activity.waiting_on = self.wait_reason();
        }
        if state == ThreadState::Asking {
            let asking = self
                .items
                .iter()
                .rev()
                .take_while(|i| Some(i.id) != self.running_turn)
                .find(|i| i.state == ItemState::Open && i.kind.asks_the_user());
            activity.input_item = asking.map(|i| i.id);
            activity.input = asking
                .map(|i| {
                    if i.kind == ItemKind::PermissionRequest { InputNeeded::Permission } else { InputNeeded::Question }
                })
                .or_else(|| self.private_request.as_ref().map(|_| InputNeeded::Permission));
        }
        let awaited = self.commands.iter().filter(|c| c.awaited);
        let independent = self.commands.iter().filter(|c| !c.awaited);
        activity.commands = awaited
            .chain(independent)
            .take(PREVIEWS)
            .map(|c| CommandActivity { id: c.id.clone(), description: preview(&c.text), awaited: c.awaited })
            .collect();
        activity.more = self.commands.len() > PREVIEWS;
        let mut terminals = self.terminal_hints();
        activity.terminals = terminals.by_ref().take(PREVIEWS).collect();
        activity.more |= terminals.next().is_some();
        for task in self.tasks.iter().filter(|t| t.ended.is_none()) {
            if activity.tasks.len() == PREVIEWS {
                activity.more = true;
                break;
            }
            activity.tasks.push(TaskActivity {
                task_id: task.id,
                child_thread_id: task.child,
                environment_id: task.machine.clone(),
                title: preview(&task.title),
            });
        }
        for link in &self.pull_requests {
            let Some(watch) = link.watching().filter(|w| w.holds()) else { continue };
            if activity.watches.len() == PREVIEWS {
                activity.more = true;
                break;
            }
            activity.watches.push(WatchActivity {
                repository: link.repository.clone(),
                number: link.number,
                until_merged: watch.until_merged,
            });
        }
        activity
    }

    fn wait_calls(&self, turn: ItemId) -> impl Iterator<Item = serde_json::Value> {
        let open = self.items.iter().rev().take_while(move |item| item.id != turn);
        open.filter(|item| item.state == ItemState::Open && item.waits_on_a_thread()).filter_map(|item| {
            let mut input = item.tool_input()?;
            if let Some(arguments) = input.get_mut("Arguments") {
                input = arguments.take();
            }
            Some(input)
        })
    }

    /// Between turns all unfinished tasks hold the parent. During a turn count only tasks named by open waits.
    /// A thread number is local to a machine. A delegation can be retried under the same request key.
    pub fn awaited_tasks(&self) -> Vec<&Task> {
        let pending = self.tasks.iter().filter(|task| task.ended.is_none());
        let Some(turn) = self.running_turn else {
            return if self.awaits_a_command() { Vec::new() } else { pending.collect() };
        };
        let mut tasks: Vec<&Task> = Vec::new();
        for input in self.wait_calls(turn) {
            let mut available = pending.clone().rev().filter(|task| !tasks.iter().any(|t| t.id == task.id));
            let target = if let Some(id) = input["threadId"].as_u64() {
                let machine = input["environmentId"].as_str();
                available.find(|t| t.child == ThreadId(id) && t.machine.as_deref() == machine)
            } else if let Some(key) = input["clientRequestId"].as_str() {
                available.find(|t| t.request.as_deref() == Some(key))
            } else {
                let machine = input["target"]["environmentId"].as_str();
                let title = task_title(input["title"].as_str(), input["task"].as_str().unwrap_or_default());
                available.find(|t| !t.is_native() && t.machine.as_deref() == machine && t.title == title)
            };
            tasks.extend(target);
        }
        tasks
    }

    /// A short explanation for the thread itself and the card in its parent.
    pub fn wait_reason(&self) -> Option<String> {
        if let Some(turn) = self.running_turn {
            let input = self.wait_calls(turn).next()?;
            if let Some(target) = input["threadId"].as_u64() {
                return Some(format!("Waiting on thread {target}"));
            }
            let title = preview(input["title"].as_str()?);
            return Some(format!("Waiting on {title}"));
        }
        if let Some(command) = self.commands.iter().find(|command| command.awaited) {
            let name = preview(&command.text);
            return Some(format!("Waiting on {name}"));
        }
        if let Some(task) = self.tasks.iter().find(|task| task.ended.is_none()) {
            let place = task.machine.as_ref().map(|machine| format!(" on {machine}")).unwrap_or_default();
            return Some(format!("Waiting on {}{place}", task.title));
        }
        None
    }
}
