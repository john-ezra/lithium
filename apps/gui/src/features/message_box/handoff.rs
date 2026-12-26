//! A handoff asked from the box: the thread's agent is asked for a briefing, which opens as the new thread's draft once
//! written, for the user to edit before it starts the new thread. What is asked, which reply is the briefing and the
//! new thread it makes are the client library's, in [`lithium_client::handoff`], as the terminal's are.
//!
//! The terminal keeps a briefing the page has moved on from as a draft of its own in the thread list. The window has
//! one new thread, so a briefing opens only where the thread it was asked of shows, on the page or in a side chat's
//! pane, with nothing typed there, on the page or in the new thread, which it would otherwise take the place of, and
//! waits until then.

use super::MessageBox;
use crate::daemons::Daemons;
use crate::feature::Ask;
use crate::shown::Showing;
use gpui::{App, Context, Global};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::SendId;
use lithium_client::handoff::{self, Briefing};
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::unsent::DraftOf;

/// The handoffs asked from every box, as a side chat's box goes with its pane before its briefing is written.
#[derive(Default)]
struct Handoffs {
    /// Sent, until the library says which message asked.
    asked: Vec<(Ticket, ThreadAt)>,
    waiting: Vec<Waiting>,
}

impl Global for Handoffs {}

struct Waiting {
    at: ThreadAt,
    /// The message that asked for the briefing.
    request: SendId,
    /// Whether the thread was told its briefing waits.
    told: bool,
}

/// Whether the thread was asked.
pub(super) fn ask(at: ThreadAt, cx: &mut App) -> bool {
    let Some(client) = Daemons::global(cx).client() else { return false };
    let ticket = client.send_command(at, handoff::REQUEST.to_owned());
    cx.default_global::<Handoffs>().asked.push((ticket, at));
    true
}

/// Whether the answer was to a handoff asked. One not sent is told of where the library leaves its refusal.
pub(super) fn answered(ticket: Ticket, outcome: &Outcome, cx: &mut App) -> bool {
    let handoffs = cx.default_global::<Handoffs>();
    let Some(index) = handoffs.asked.iter().position(|(asked, _)| *asked == ticket) else { return false };
    let (_, at) = handoffs.asked.remove(index);
    if let Outcome::Sent(request) = outcome {
        handoffs.waiting.push(Waiting { at, request: *request, told: false });
    }
    true
}

impl MessageBox {
    /// The briefing the box's thread wrote opens, where it can, and a reply that was none is told of.
    pub(super) fn finish_handoffs(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.page(cx).thread() else { return };
        let mut waiting = std::mem::take(&mut cx.default_global::<Handoffs>().waiting);
        waiting.retain_mut(|waiting| waiting.at != at || self.waits(waiting, cx));
        cx.default_global::<Handoffs>().waiting = waiting;
    }

    /// Whether the briefing still waits: to be written, or for the boxes its new thread would take the place of to
    /// hold nothing.
    fn waits(&self, Waiting { at, request, told }: &mut Waiting, cx: &mut Context<Self>) -> bool {
        let (snapshot, page) = (Daemons::global(cx).snapshot(), Showing::global(cx).page());
        let Some(of) = snapshot.thread(*at) else { return true };
        let thread = of.thread();
        if of.unsettled() || thread.waiting.iter().any(|item| item.send_id == Some(*request)) {
            return true;
        }
        let text = match handoff::briefing(&thread, *request) {
            Briefing::Waiting => return true,
            Briefing::Failed => {
                cx.emit(Ask::Tell(*at, handoff::FAILED.to_owned()));
                return false;
            }
            Briefing::Ready(text) => text,
        };
        let typed = |of| !snapshot.draft(of).is_empty();
        if typed(DraftOf::Thread(*at))
            || page.thread().is_some_and(|page| typed(DraftOf::Thread(page)))
            || typed(DraftOf::New)
        {
            if !std::mem::replace(told, true) {
                cx.emit(Ask::Tell(*at, handoff::WAITS.to_owned()));
            }
            return true;
        }
        let project =
            snapshot.list().projects.get(&ProjectAt::new(at.machine, thread.project)).map(|it| it.folder.clone());
        let (new, draft) = handoff::draft(&thread, project.unwrap_or_else(|| thread.folder.clone()), text);
        if let Some(client) = Daemons::global(cx).client() {
            client.open_new_thread(new);
            client.replace_new_draft(draft);
            cx.emit(Ask::ShowNew { machine: at.machine, said: handoff::REVIEW.to_owned() });
        }
        false
    }
}
