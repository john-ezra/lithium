//! A short view of the work behind a thread's status. A reply can be ready with commands still running.
//! The live thread retains the full lists. Keep workspace updates and agent tool replies bounded.

use crate::{ItemId, ItemKind, ItemState, TerminalHint, Thread, ThreadId, ThreadState};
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

impl Thread {
    pub fn activity(&self) -> ThreadActivity {
        // Agent replies need the kind of input. Only an interface comparing
        // successive listings needs to identify the request.
        ThreadActivity { input_item: None, ..self.listed_activity() }
    }

    pub fn listed_activity(&self) -> ThreadActivity {
        let state = self.state();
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

    /// A short explanation for the thread itself and the card in its parent.
    pub fn wait_reason(&self) -> Option<String> {
        if let Some(turn) = self.running_turn {
            let open = self.items.iter().rev().take_while(|item| item.id != turn);
            let call = open.filter(|item| item.state == ItemState::Open).find(|item| item.waits_on_a_thread())?;
            let input = call.tool_input()?;
            let input = input.get("Arguments").unwrap_or(&input);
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
