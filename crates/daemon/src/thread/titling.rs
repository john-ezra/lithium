//! Titling a thread from what was said in it, one request at a time: a request's title is kept only while it is the
//! latest, and a title the user gives stands over one being written.

use super::Thread;
use super::log::{Log, Shown};
use crate::naming::TitleOutcome;
use crate::naming::{ConversationMessage, TitleRequest, TitledFrom};
use lithium_protocol::{At, Attachment, ItemKind, ItemState, SendId, ThreadEvent};

#[derive(Default)]
pub(super) struct TitlingState {
    request: Option<u64>,
    next: u64,
}

impl TitlingState {
    pub(super) fn begin(&mut self, log: &mut Log, send_id: SendId) -> Option<TitleRequest> {
        let thread = log.thread();
        if thread.renamed.is_some() || thread.delegated_from.is_some() || log.live().is_none() {
            return None;
        }
        let items = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
        let items = items.map(|item| (item.send_id, &item.text, &item.attachments));
        let waiting = thread.waiting.iter().map(|message| (message.send_id, &message.text, &message.attachments));
        let mut sent = None;
        for (named, text, attachments) in items.chain(waiting) {
            match named == Some(send_id) {
                true => sent = Some((text, attachments)),
                false if !keeps_the_program(text, attachments) => return None,
                false => {}
            }
        }
        let (text, attachments) = sent.filter(|(text, attachments)| !keeps_the_program(text, attachments))?;
        let from = TitledFrom::First { text: text.clone(), attachments: attachments.clone() };
        Some(TitleRequest { request: self.start(log), from })
    }

    fn begin_again(&mut self, log: &mut Log) -> Option<TitleRequest> {
        let said = log.live()?.items.iter().filter(|item| item.state != ItemState::Open);
        let said = said.filter_map(|item| {
            let user = match item.kind {
                ItemKind::UserMessage if !item.requests_compaction() => true,
                ItemKind::AssistantText => false,
                _ => return None,
            };
            Some(ConversationMessage { user, text: item.text.clone(), attachments: item.attachments.clone() })
        });
        let from = TitledFrom::Conversation(said.collect());
        Some(TitleRequest { request: self.start(log), from })
    }

    fn start(&mut self, log: &mut Log) -> u64 {
        let request = self.next;
        self.next += 1;
        self.request = Some(request);
        if !log.thread().titling {
            log.show(Shown::Titling(true));
        }
        request
    }

    pub(super) fn stop(&mut self, log: &mut Log) {
        self.request = None;
        if log.thread().titling {
            log.show(Shown::Titling(false));
        }
    }

    pub(super) fn titled(&mut self, log: &mut Log, request: u64, came_to: &TitleOutcome) -> bool {
        if self.request != Some(request) || log.live().is_none() {
            return false;
        }
        if let TitleOutcome::Renamed { title } = came_to {
            log.publish(ThreadEvent::Titled { title: title.clone() });
        }
        self.stop(log);
        true
    }
}

fn keeps_the_program(text: &str, attachments: &[Attachment]) -> bool {
    lithium_protocol::is_compact_command(text, attachments)
        || (attachments.is_empty() && text.trim().eq_ignore_ascii_case("/logout"))
}

/// The thread as its titling reaches it.
pub(crate) struct Titling<'a>(pub(super) &'a Thread);

impl Titling<'_> {
    /// With where it showed as begun.
    pub(crate) fn begin(&self, send_id: SendId) -> Option<(TitleRequest, At)> {
        let state = &mut *self.0.record.lock();
        let begun = state.titling.begin(&mut state.log, send_id)?;
        Some((begun, state.log.at()))
    }

    pub(crate) fn begin_again(&self) -> Option<(String, TitleRequest)> {
        let state = &mut *self.0.record.lock();
        let titling = state.titling.begin_again(&mut state.log)?;
        Some((state.log.thread().agent.clone(), titling))
    }

    pub(crate) fn is_current(&self, request: u64) -> bool {
        self.0.record.peek().titling.request == Some(request)
    }

    /// Where it took effect, unless the thread asked for another title since, or the user titled it.
    pub(crate) fn titled(&self, request: u64, came_to: &TitleOutcome) -> Option<At> {
        let state = &mut *self.0.record.peek();
        state.titling.titled(&mut state.log, request, came_to).then(|| state.log.at())
    }
}
