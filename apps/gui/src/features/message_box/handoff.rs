//! A handoff asked from the box: the thread's agent is asked for a briefing, which opens as the new thread's draft once
//! written, for the user to edit before it starts the new thread. What is asked, which reply is the briefing and the
//! new thread it makes are the client library's, in [`lithium_client::handoff`], as the terminal's are.
//!
//! The terminal keeps a briefing the page has moved on from as a draft of its own in the thread list. The window has
//! one new thread, so a briefing opens only where the page shows the thread it was asked of with nothing typed there or
//! in the new thread, which it would otherwise take the place of, and waits until then.

use super::MessageBox;
use crate::daemons::Daemons;
use crate::feature::Ask;
use crate::shown::Showing;
use gpui::Context;
use lithium_client::client::{Client, Outcome, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::SendId;
use lithium_client::handoff::{self, Briefing};
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::unsent::DraftOf;

#[derive(Default)]
pub(super) struct Handoffs {
    /// Sent, until the library says which message asked.
    asked: Vec<(Ticket, ThreadAt)>,
    /// Each thread asked, with the message that asked it and whether it was told its briefing waits.
    waiting: Vec<(ThreadAt, SendId, bool)>,
}

impl Handoffs {
    pub(super) fn ask(&mut self, at: ThreadAt, client: &Client) {
        self.asked.push((client.send_command(at, handoff::REQUEST.to_owned()), at));
    }

    /// Whether the answer was to a handoff asked. One not sent is told of where the library leaves its refusal.
    pub(super) fn answered(&mut self, ticket: Ticket, outcome: &Outcome) -> bool {
        let Some(index) = self.asked.iter().position(|(asked, _)| *asked == ticket) else { return false };
        let (_, at) = self.asked.remove(index);
        if let Outcome::Sent(request) = outcome {
            self.waiting.push((at, *request, false));
        }
        true
    }
}

impl MessageBox {
    /// Each briefing written opens, where it can, and each reply that was none is told of.
    pub(super) fn finish_handoffs(&mut self, cx: &mut Context<Self>) {
        let (snapshot, page) = (Daemons::global(cx).snapshot(), Showing::global(cx).page());
        let mut asks = Vec::new();
        self.handoffs.waiting.retain_mut(|(at, request, told)| {
            // A thread the library no longer holds is waited on until the page shows it again.
            let Some(of) = snapshot.thread(*at) else { return true };
            let thread = of.thread();
            if of.unsettled() || thread.waiting.iter().any(|item| item.send_id == Some(*request)) {
                return true;
            }
            let text = match handoff::briefing(&thread, *request) {
                Briefing::Waiting => return true,
                Briefing::Failed => {
                    asks.push(Ask::Tell(*at, handoff::FAILED.to_owned()));
                    return false;
                }
                Briefing::Ready(text) => text,
            };
            if page != Page::Thread(*at) {
                return true;
            }
            let typed = |of| !snapshot.draft(of).is_empty();
            if typed(DraftOf::Thread(*at)) || typed(DraftOf::New) {
                if !*told {
                    asks.push(Ask::Note(handoff::WAITS.to_owned()));
                }
                *told = true;
                return true;
            }
            let project = snapshot
                .list()
                .projects
                .get(&ProjectAt::new(at.machine, thread.project))
                .map(|project| project.folder.clone());
            let folder = project.unwrap_or_else(|| thread.folder.clone());
            let (new, draft) = handoff::draft(&thread, folder, text);
            if let Some(client) = Daemons::global(cx).client() {
                client.open_new_thread(new);
                client.replace_new_draft(draft);
                asks.extend([Ask::ShowNew(at.machine), Ask::Note(handoff::REVIEW.to_owned())]);
            }
            false
        });
        for ask in asks {
            cx.emit(ask);
        }
    }
}
