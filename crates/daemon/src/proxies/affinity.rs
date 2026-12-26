//! Which of a proxy's pooled accounts each thread is on. A proxy can keep a conversation on the account it first
//! picked, and moves it to another when that one is full. Some proxies say where each conversation is, and that is
//! asked for the threads that someone follows, so that a thread shows the limits of the account it runs on.
//!
//! A proxy moves a conversation only as it serves a request of that conversation. So it is asked as the thread is
//! opened or goes on with another agent, after each answer its agent hears and as each turn ends, and then no more
//! often than the proxy's accounts are read. It is never an error for a proxy not to say: the thread then shows its
//! whole pool.

use super::api::Binding;
use super::{Proxies, Read};
use crate::rereads::Rereads;
use crate::thread::{Proxied, Thread};
use lithium_protocol::{ProxyFailure, SendId, ThreadEvent};
use std::sync::Arc;
use tokio::task::spawn_blocking;

/// Must be called inside a Tokio runtime.
pub(crate) fn follow(thread: &Arc<Thread>, proxies: &Arc<Proxies>) -> Rereads {
    // The context a request filled is told with its answer. A request that failed ends the turn.
    let moved = |event: &ThreadEvent| {
        use ThreadEvent::{ContextChanged, Switched, TurnCompleted};
        matches!(event, Switched { .. } | ContextChanged { .. } | TurnCompleted { .. })
    };
    let proxies = proxies.clone();
    Rereads::follow(thread, moved, move |thread| {
        let proxies = proxies.clone();
        async move {
            let Some(asked) = thread.proxied() else { return };
            let account = proxies.account_of(&asked).await;
            thread.set_pooled_account(asked, account);
        }
    })
}

impl Proxies {
    /// The pooled account the conversation is on. `None` where the proxy does not say, or names one it did not list.
    async fn account_of(&self, asked: &Proxied) -> Option<SendId> {
        if !self.lock().iter().any(|held| held.stored.id == asked.connection && held.says_accounts()) {
            return None;
        }
        let (proxy, conversation) = (self.proxy(&asked.connection)?.ok()?, asked.conversation.clone());
        let said = spawn_blocking(move || proxy.bindings(&conversation)).await.ok()?;
        let mut held = self.lock();
        let held = held.iter_mut().find(|held| held.stored.id == asked.connection)?;
        if let Err(ProxyFailure::Status { status: 404 }) = said {
            held.lacks_affinity = true;
        }
        let bindings = said.ok()?;
        let Read::Accounts(accounts) = &held.read else { return None };
        let index = &bound(&bindings, asked.model.as_deref())?.auth_index;
        Some(accounts.iter().find(|pooled| pooled.index == *index)?.id)
    }
}

/// Of the bindings of one conversation, most recently used first, the one its own turns are on. A proxy keeps one for
/// each model, and Claude Code asks others than the thread's for small work of its own.
fn bound<'a>(bindings: &'a [Binding], model: Option<&str>) -> Option<&'a Binding> {
    let model = model.map(crate::claude::requested_model);
    bindings.iter().find(|binding| model == Some(&binding.model)).or(bindings.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_is_on_the_account_bound_for_its_own_model_and_else_on_the_one_last_used() {
        let binding = |auth_index: &str, model: &str| Binding { auth_index: auth_index.into(), model: model.into() };
        let bindings = [binding("a", "claude-haiku-5-5"), binding("b", "claude-sonnet-4-6")];
        let on = |model| bound(&bindings, model).map(|binding| binding.auth_index.as_str());

        assert_eq!(on(Some("claude-sonnet-4-6")), Some("b"));
        // As Claude Code names it with its larger window, which its requests do not.
        assert_eq!(on(Some("claude-sonnet-4-6[1m]")), Some("b"));
        assert_eq!(on(Some("claude-opus-5-6")), Some("a"));
        assert_eq!(on(None), Some("a"));
    }
}
