//! What the user typed that no daemon has taken, as an app leaves it for the one that replaces it. A message sent and
//! not yet shown taken keeps its `send_id`, so that the daemon takes it once whichever app sends it.
//!
//! The app that reads it is the newer of the two, so a field added to anything held here is absent from what an older
//! app wrote, and needs a default.

use super::{Choice, Daemons, Page, SideChat, SubmittedMessage};
use crate::machine::ThreadAt;
use crate::new_thread::NewThread;
use crate::unsent::{Draft, DraftOf, Start};
use lithium_protocol::{Selection, ThreadId};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Untaken {
    threads: Vec<OfThread>,
    /// Where the page shows one.
    new: Option<(NewThread, Draft)>,
    starting: Option<Starting>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    side_chats: Vec<(Option<String>, SideChat)>,
}

/// `machine` is this machine's daemon's name for a member of its group, and `None` is this machine.
#[derive(Clone, Serialize, Deserialize)]
struct OfThread {
    machine: Option<String>,
    thread: ThreadId,
    draft: Draft,
    sent: Vec<SubmittedMessage>,
    /// Those the thread took whose files are still to follow them, which are not sent again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    following: Vec<SubmittedMessage>,
    /// What its next message is to run on.
    chosen: Option<Selection>,
    /// The one `chosen` is a choice of.
    #[serde(default)]
    agent: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Starting {
    machine: Option<String>,
    start: Start,
}

impl Untaken {
    /// Let the interface recognize its standalone actions in the messages carried across an update.
    pub(crate) fn identify_commands(&mut self, is_command: impl Fn(&str) -> bool) {
        for sent in self.threads.iter_mut().flat_map(|thread| &mut thread.sent) {
            sent.command = sent.files.is_empty() && sent.contexts.is_empty() && is_command(&sent.text);
        }
        if let Some(Starting { start, .. }) = &mut self.starting {
            start.command = start.files.is_empty() && start.contexts.is_empty() && is_command(&start.first);
        }
    }

    /// Of the new thread the page showed, where it showed one.
    pub(crate) fn new_folder(&self) -> Option<&str> {
        self.new.as_ref().map(|(new, _)| new.folder.as_str())
    }
}

impl Daemons {
    pub(crate) fn untaken(&self) -> Untaken {
        let drafted = self.unsent().threads();
        let held = self.each.iter().flat_map(|(machine, daemon)| {
            let held = daemon.submitted.keys().chain(daemon.following.keys()).chain(daemon.chosen.keys());
            held.map(|thread| ThreadAt::new(*machine, *thread))
        });
        let threads: HashSet<ThreadAt> = drafted.chain(held).collect();
        let threads = threads.into_iter().map(|id| {
            let daemon = self.each.get(&id.machine);
            let (agent, chosen) = self.chosen(id);
            OfThread {
                machine: self.machines().paired_name(id.machine),
                thread: id.id,
                draft: Arc::unwrap_or_clone(self.unsent().draft(DraftOf::Thread(id))),
                sent: daemon.and_then(|daemon| daemon.submitted.get(&id.id)).cloned().unwrap_or_default(),
                following: daemon.and_then(|daemon| daemon.following.get(&id.id)).cloned().unwrap_or_default(),
                chosen,
                agent,
            }
        });
        let new = matches!(self.shows().page, Page::New(_)).then(|| {
            let draft = self.unsent().draft(DraftOf::New);
            (Arc::unwrap_or_clone(self.unsent().new_thread()), Arc::unwrap_or_clone(draft))
        });
        let starting = self.unsent().starting.clone();
        let side_chats = self.each.iter().flat_map(|(&machine, daemon)| {
            daemon.side_chats.values().map(move |chat| (self.machines().paired_name(machine), chat.clone()))
        });
        Untaken {
            threads: threads.collect(),
            side_chats: side_chats.collect(),
            new,
            starting: starting.map(|start| Starting { machine: self.machines().paired_name(start.machine), start }),
        }
    }

    /// By an app that has typed and sent nothing yet. What was sent is sent again once its thread shows it never came.
    /// What was typed for a machine no longer in the group goes, as it does when one leaves.
    pub(crate) fn take_up(&mut self, untaken: Untaken) {
        let Untaken { threads, new, starting, side_chats } = untaken;
        for OfThread { machine, thread, draft, sent, following, chosen, agent } in threads {
            let Some(machine) = self.machines().of_paired(machine.as_deref()) else { continue };
            let id = ThreadAt::new(machine, thread);
            self.unsent.hold(id, draft);
            let daemon = self.daemon(machine);
            if let Some(selection) = chosen {
                daemon.chosen.insert(thread, Choice { agent, selection });
            }
            if !following.is_empty() {
                daemon.following.insert(thread, following);
            }
            if !sent.is_empty() {
                daemon.submitted.insert(thread, sent);
                self.follow_sent(id);
            }
            self.send_pieces(machine);
        }
        for (machine, chat) in side_chats {
            let Some(machine) = self.machines().of_paired(machine.as_deref()) else { continue };
            let parent = ThreadAt::new(machine, chat.parent);
            self.ask_side_chat(parent, chat.send_id, Some(chat.first), true);
        }
        if let Some((new, draft)) = new {
            self.unsent.open_new(new);
            self.unsent.replace_new(Arc::new(draft));
        }
        if let Some(Starting { machine, start }) = starting
            && let Some(machine) = self.machines().of_paired(machine.as_deref())
        {
            self.unsent.starting = Some(Start { machine, ..start });
            self.ask_start(machine);
        }
    }
}
