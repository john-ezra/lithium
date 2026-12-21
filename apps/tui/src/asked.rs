//! What the screen asked of a daemon, kept by the ticket the client library gave the asking, so that the answer the
//! library hands back under that ticket finds what it answers.

use crate::companions::Opened;
use crate::conversation::Conversation;
use lithium_client::daemons::Ticket;
use lithium_client::data::ThreadId;
use lithium_client::keys::DialogKind;
use lithium_client::machine::{Machine, ThreadAt};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Weak;

#[derive(Default)]
pub struct Asked {
    pending: HashMap<Ticket, PendingRequest>,
}

impl Asked {
    pub fn expect(&mut self, ticket: Ticket, request: PendingRequest) {
        self.pending.insert(ticket, request);
    }

    /// Each answer consumes the registration. A feature expecting more registers again with the same ticket.
    pub fn answered(&mut self, ticket: Ticket) -> Option<PendingRequest> {
        let asked = self.pending.remove(&ticket);
        debug_assert!(asked.is_some(), "nothing hears the answer under {ticket:?}");
        asked
    }

    pub fn cancel(&mut self, ticket: Ticket) {
        self.pending.remove(&ticket);
    }

    /// Subscriptions can outlast the command that opened them. A group request has no link to lose.
    pub fn disconnected(&mut self, machine: Machine) -> Vec<(Ticket, Instance)> {
        let mut lost = Vec::new();
        self.pending.retain(|ticket, request| {
            if let PendingRequest::Heard { by, from: Some(from) } = request
                && *from == machine
            {
                lost.push((*ticket, by.clone()));
                false
            } else {
                true
            }
        });
        lost.sort_by_key(|(ticket, _)| *ticket);
        lost
    }

    /// After features have heard the drop, recover what the screen itself was waiting for.
    pub fn unanswered(&mut self, tickets: Vec<Ticket>) -> Vec<PendingRequest> {
        tickets.into_iter().filter_map(|ticket| self.pending.remove(&ticket)).collect()
    }
}

pub enum PendingRequest {
    Thread(ThreadId),
    /// Whose answers go to the feature `by`, through [`crate::feature::Feature::heard`]: from the daemon on `from`, or,
    /// with none, from the group.
    Heard {
        by: Instance,
        from: Option<Machine>,
    },
    Delete(ThreadId),
    /// Of the thread, whose prompt goes back to the box once it is rewound.
    Rewind {
        thread: ThreadId,
        prompt: String,
    },
}

/// One feature where it is on the screen, so that what it asked finds it again wherever the keys have gone.
#[derive(Clone)]
pub enum Instance {
    /// The page's, gone once the page shows another; a side chat's is reached through its pane.
    Conversation(Weak<RefCell<Conversation>>),
    /// Gone with that opening of the pane, as [`Opened`] says.
    Pane(Opened),
    List,
    MessageBox,
    Dialog(DialogKind),
}

impl Instance {
    /// The thread beside the one shown that the feature acts as, where it is a pane of one.
    pub fn beside(&self) -> Option<ThreadAt> {
        match self {
            Instance::Pane(opened) => opened.companion.beside(),
            _ => None,
        }
    }
}
