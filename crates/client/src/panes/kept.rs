//! Each thread's arrangement of panes, kept between showings and between runs: in `interface.json` in the state
//! directory, under `panes`, one entry for each thread that has panes beside its own, by the identifier of the start
//! that made the thread. Every app on the machine keeps them there, so a thread arranged in one shows as arranged in
//! another. A thread's panes that cannot be read are taken as none. A write changes one thread's panes and keeps every
//! other key of the file as it was, so that of two apps each writes what it last changed.

use super::{Companion, Panes, StoredChild};
use crate::data::{SendId, Task, Thread, ThreadId};
use crate::local::edit_interface;
use crate::machine::ThreadAt;
use crate::thread_list::ThreadList;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The part of `interface.json` that holds the panes, and the rest of it as it was.
#[derive(Default, Serialize, Deserialize)]
struct KeptFile {
    #[serde(default, deserialize_with = "threads", skip_serializing_if = "Map::is_empty")]
    panes: Map<String, Value>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// So that panes it cannot read cost none of the rest.
fn threads<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Map<String, Value>, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Object(threads) => Ok(threads),
        _ => Ok(Map::new()),
    }
}

/// The arrangements kept, as read when the app started and as it has changed them since.
pub struct Layouts {
    kept: Map<String, Value>,
    state: Option<PathBuf>,
}

impl Layouts {
    pub fn in_state(state: &Path) -> Self {
        let text = std::fs::read_to_string(state.join("interface.json")).ok();
        let file: Option<KeptFile> = text.and_then(|text| serde_json::from_str(&text).ok());
        Self { kept: file.map(|file| file.panes).unwrap_or_default(), state: Some(state.to_owned()) }
    }

    /// For where no state directory can be named.
    pub fn kept_nowhere() -> Self {
        Self { kept: Map::new(), state: None }
    }

    /// A child's pane names the child by the number of its task.
    pub fn panes(&self, thread: SendId) -> Option<Panes<StoredChild>> {
        serde_json::from_value(self.kept.get(&thread.to_string())?.clone()).ok()
    }

    /// `None` keeps none for the thread.
    pub fn keep(&mut self, thread: SendId, panes: Option<&Panes<StoredChild>>) {
        let thread = thread.to_string();
        let layout = panes.and_then(|panes| serde_json::to_value(panes).ok());
        if self.kept.get(&thread) == layout.as_ref() {
            return;
        }
        let set = |kept: &mut Map<String, Value>, layout: Option<Value>| match layout {
            Some(panes) => kept.insert(thread.clone(), panes),
            None => kept.remove(&thread),
        };
        set(&mut self.kept, layout.clone());
        if let Some(state) = &self.state {
            // A browser belongs in this window's layout for this run only. Restoring it from disk could start a
            // new process without being asked, and the terminal interface shares the file.
            let saved = match panes {
                Some(panes) if panes.companions().contains(&Companion::Browser) => {
                    let shared = panes.map(|pane| (pane != Companion::Browser).then_some(pane));
                    shared.has_companions().then(|| serde_json::to_value(shared).ok()).flatten()
                }
                _ => layout,
            };
            let _ = edit_interface(state, |file: &mut KeptFile| {
                set(&mut file.panes, saved);
            });
        }
    }
}

/// The arrangement as it is kept for `thread`: a child by the number of its task, as `child_of` finds where each task's
/// child runs, and a side chat by its own number where `side_chat` says it may be one of the thread's. `None` where only
/// the thread's own pane is left, so that nothing is kept.
pub fn to_keep(
    panes: &Panes,
    thread: &Thread,
    child_of: impl Fn(&Task) -> Option<ThreadAt>,
    side_chat: impl Fn(ThreadAt) -> bool,
) -> Option<Panes<StoredChild>> {
    let kept = panes.map(|companion| {
        companion.map_child(|id| match thread.tasks.iter().find(|task| child_of(task) == Some(id)) {
            Some(task) => Some(StoredChild::Task(task.id)),
            None => side_chat(id).then_some(StoredChild::SideChat { side_chat: id.id.0 }),
        })
    });
    kept.has_companions().then_some(kept)
}

/// The arrangement kept for `thread`, which is `here`, but for what is known to be gone: a child its task no longer
/// names or that `listed` says the list no longer has, a side chat `side_chat` says is not the thread's, and, where the
/// daemon can be reached, a terminal whose shell has ended, which only the user starts again.
pub fn remembered(
    kept: &Panes<StoredChild>,
    thread: &Thread,
    here: ThreadAt,
    reachable: bool,
    child_of: impl Fn(&Task) -> Option<ThreadAt>,
    listed: impl Fn(ThreadAt) -> bool,
    side_chat: impl Fn(ThreadAt) -> bool,
) -> Panes {
    kept.map(|companion| match companion {
        Companion::Terminal(number) if reachable && !thread.terminals.contains(&number) => None,
        companion => companion.map_child(|beside| {
            let id = match beside {
                StoredChild::Task(task) => child_of(thread.tasks.iter().find(|named| named.id == task)?)?,
                StoredChild::SideChat { side_chat } => ThreadAt::new(here.machine, ThreadId(side_chat)),
            };
            let beside = matches!(beside, StoredChild::Task(_)) || side_chat(id);
            (listed(id) && beside).then_some(id)
        }),
    })
}

/// The thread `id` is a side chat beside, as its summary in the list or the copy `held` of it says.
pub fn side_chat_parent(id: ThreadAt, list: &ThreadList, held: Option<&Thread>) -> Option<ThreadAt> {
    let listed = list.threads.get(&id).filter(|summary| summary.side_chat).and_then(|summary| summary.parent);
    let held = || held.and_then(Thread::side_chat_of);
    listed.or_else(held).map(|parent| ThreadAt::new(id.machine, parent))
}

/// Whether `id` may be a side chat of `parent`: yes while neither the list nor a copy of the thread has come, as they
/// have not as the app starts, so that a pane remembered then is not lost before it can be told.
pub fn may_be_side_chat_of(id: ThreadAt, parent: ThreadAt, list: &ThreadList, held: Option<&Thread>) -> bool {
    let known = list.threads.contains_key(&id) || held.is_some();
    !known || side_chat_parent(id, list, held) == Some(parent)
}

/// Whether the list has the thread, or its machine has not listed its threads yet, so that it may.
pub fn listed(id: ThreadAt, list: &ThreadList) -> bool {
    !list.listed.contains(&id.machine) || list.threads.contains_key(&id)
}
