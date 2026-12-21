//! A reply goes only to the operation that asked, never to the provider or the conversation.
use super::{Log, Shown, Thread};
pub(crate) use lithium_protocol::PrivatePrompt;
use lithium_protocol::{At, PrivateRequest, SecretValue, SendId};
use std::collections::VecDeque;
use tokio::sync::oneshot;

struct Waiting {
    request: PrivateRequest,
    reply: oneshot::Sender<Option<SecretValue>>,
}

impl Waiting {
    fn accepts(&self, id: SendId, value: Option<&SecretValue>) -> bool {
        self.request.id == id
            && match value {
                None => true,
                Some(value) if self.request.prompt.secret => !value.0.is_empty() && !value.0.contains(char::is_control),
                Some(value) => value.0.is_empty(),
            }
    }
}

/// Calls can arrive in parallel. Only the first pending request can be answered.
#[derive(Default)]
pub(super) struct Pending(VecDeque<Waiting>);

impl Pending {
    fn show(&self, log: &mut Log) {
        log.show(Shown::PrivateRequest(self.0.front().map(|waiting| Box::new(waiting.request.clone()))));
    }

    pub(super) fn clear(&mut self, log: &mut Log) {
        if !self.0.is_empty() {
            self.0.clear();
            self.show(log);
        }
    }
}

/// A tool connection can close while the turn continues.
struct Asking<'a>(&'a Thread, SendId);

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        let state = &mut *self.0.record.peek();
        let Some(pending) = state.turn.private() else { return };
        if let Some(index) = pending.0.iter().position(|waiting| waiting.request.id == self.1) {
            pending.0.remove(index);
            if index == 0 {
                pending.show(&mut state.log);
            }
        }
    }
}

pub(crate) async fn ask(thread: &Thread, prompt: PrivatePrompt) -> Result<Option<String>, String> {
    let id = SendId::new().map_err(|_| "Could not identify the private request.".to_owned())?;
    let (reply, replied) = oneshot::channel();
    {
        let state = &mut *thread.record.peek();
        let Some(pending) = state.turn.private() else { return Ok(None) };
        pending.0.push_back(Waiting { request: PrivateRequest { id, prompt }, reply });
        if pending.0.len() == 1 {
            pending.show(&mut state.log);
        }
    }
    let _asking = Asking(thread, id);
    Ok(replied.await.unwrap_or(None).map(|value| value.0))
}

impl Thread {
    pub(crate) fn reply_privately(&self, id: SendId, value: Option<SecretValue>) -> At {
        let state = &mut *self.record.peek();
        if let Some(pending) = state.turn.private()
            && let Some(waiting) = pending.0.pop_front_if(|waiting| waiting.accepts(id, value.as_ref()))
        {
            pending.show(&mut state.log);
            let _ = waiting.reply.send(value);
        }
        state.log.at()
    }
}
