//! The interface every agent sits behind, the built-in test agent and each provider alike.

use crate::store::Store;
use crate::thread::Record;
use nullcode_protocol::{Answer, ItemId, ItemKind, ThreadEvent, ThreadId};
use std::any::Any;
use std::future::Future;
use std::io;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use tokio::sync::mpsc;

/// An agent that answers a thread's messages. The thread runs one turn at a time and never asks which agent it
/// holds.
pub trait Agent: Send + 'static {
    /// Answers `prompt`, reporting each item of the answer through `turn` as it happens. The turn completes when
    /// the returned future does, and any item still open then is completed with it. A turn that fails, or whose
    /// agent panics, in this call or in the future, ends with the reason shown in the conversation, and the agent is
    /// given the next message as usual.
    ///
    /// The agent may ask the user's permission with [`Turn::ask`], and the user's answer comes from
    /// [`Turn::from_user`]. The user may interrupt the turn, which `from_user` also reports, and the agent should then
    /// stop soon. However
    /// the future ends after that, the turn ends as interrupted, keeping what it reported. A future that has not ended
    /// a few seconds later is dropped, and the agent must take the next message as usual after that too.
    fn run_turn<'a>(&'a mut self, prompt: &'a str, turn: &'a mut Turn) -> TurnFuture<'a>;
}

pub type TurnFuture<'a> = Pin<Box<dyn Future<Output = Result<(), TurnFailed>> + Send + 'a>>;

/// Makes an agent for a thread whose agent works in the given folder, an absolute path, handing it what an agent of
/// the thread last kept with [`Turn::keep`], if anything.
pub type Constructor = Box<dyn Fn(&Path, Option<String>) -> Box<dyn Agent> + Send + Sync>;

/// Why a turn ended in failure, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnFailed(pub String);

/// Runs `agent`'s turn, and fails it if the agent panics, whether in the call that starts the turn or in the turn.
pub(crate) async fn run_turn(agent: &mut dyn Agent, prompt: &str, turn: &mut Turn) -> Result<(), TurnFailed> {
    let start = move || {
        // Moved in, so that the future may borrow them for as long as they were lent.
        let (agent, turn) = (agent, turn);
        agent.run_turn(prompt, turn)
    };
    let mut future = std::panic::catch_unwind(AssertUnwindSafe(start)).map_err(panicked)?;
    // The future is dropped unpolled after a panic, and only the turn, which fails, sees what it left behind.
    std::future::poll_fn(|context| {
        std::panic::catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(context)))
            .unwrap_or_else(|panic| Poll::Ready(Err(panicked(panic))))
    })
    .await
}

/// The failure of a turn whose agent panicked with `panic`.
fn panicked(panic: Box<dyn Any + Send>) -> TurnFailed {
    let message = match (panic.downcast_ref::<&str>(), panic.downcast_ref::<String>()) {
        (Some(message), _) => message,
        (None, Some(message)) => message.as_str(),
        (None, None) => "it panicked",
    };
    TurnFailed(format!("The agent failed unexpectedly: {message}"))
}

/// A turn in progress. Each report reaches the thread's record and every client as it is made.
pub struct Turn {
    record: Arc<Record>,
    store: Store,
    open: Vec<ItemId>,
    /// The open items that are requests for permission.
    asking: Vec<ItemId>,
    from_user: mpsc::UnboundedReceiver<FromUser>,
}

/// What the user did that the agent of a running turn must act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FromUser {
    /// Stop the turn.
    Interrupt,
    /// The user answered the request [`Turn::ask`] made as the item `request`.
    Answer { request: ItemId, answer: Answer },
}

/// How a turn ends.
pub(crate) enum Ending {
    Completed,
    Failed(TurnFailed),
    /// The user interrupted it, and why it ended, in words for the user.
    Interrupted(String),
}

/// An item the agent has started and not yet completed.
#[must_use = "an item stays open until it is completed"]
pub struct OpenItem(ItemId);

impl OpenItem {
    pub fn id(&self) -> ItemId {
        self.0
    }
}

impl Turn {
    /// Starts the turn that answers the waiting message `message`, which joins the conversation.
    pub(crate) fn begin(
        record: Arc<Record>,
        store: Store,
        message: ItemId,
        from_user: mpsc::UnboundedReceiver<FromUser>,
    ) -> Self {
        record.publish(ThreadEvent::TurnStarted { message });
        Self { record, store, open: Vec::new(), asking: Vec::new(), from_user }
    }

    /// The turn a daemon that stopped left running in the thread, with the items it left open, if there is one.
    pub(crate) fn left_running(record: Arc<Record>, store: Store) -> Option<Self> {
        let open = record.running_turns_open_items()?;
        Some(Self { record, store, open, asking: Vec::new(), from_user: mpsc::unbounded_channel().1 })
    }

    /// The next thing the user does that the agent must act on: an interrupt, or the answer to a request of this
    /// turn's that is still open, which the thread then holds. It never comes for a turn no one can interrupt.
    pub async fn from_user(&mut self) -> FromUser {
        loop {
            let Some(action) = self.from_user.recv().await else {
                return std::future::pending().await;
            };
            if let FromUser::Answer { request, answer } = action {
                if !self.asking.contains(&request) {
                    continue;
                }
                self.close(request, ThreadEvent::Answered { item: request, answer });
            }
            return action;
        }
    }

    /// Asks the user's permission to use a tool, in the one line `text`, about the tool call `call` if the agent has
    /// started it, and only to be allowed deliberately if `deliberate`, as [`ItemKind::PermissionRequest`] says. The
    /// request is an item that stays open until the user's answer comes from [`Self::from_user`]; an agent that no
    /// longer needs the answer fails it, and a request still open when the turn ends fails with it.
    pub fn ask(&mut self, text: &str, call: Option<&OpenItem>, deliberate: bool) -> OpenItem {
        let (text, call) = (text.to_owned(), call.map(OpenItem::id));
        let item = self.record.start(|item| ThreadEvent::Asked { item, text, call, deliberate });
        self.open.push(item);
        self.asking.push(item);
        OpenItem(item)
    }

    /// The thread the turn is in.
    pub fn thread(&self) -> ThreadId {
        self.record.id()
    }

    /// Starts an item that holds `text` so far.
    pub fn start_item(&mut self, kind: ItemKind, text: &str) -> OpenItem {
        let text = text.to_owned();
        let id = self.record.start(|item| ThreadEvent::ItemStarted { item, kind, text });
        self.open.push(id);
        OpenItem(id)
    }

    pub fn append(&mut self, item: &OpenItem, text: &str) {
        self.record.publish(ThreadEvent::TextAppended { item: item.0, text: text.to_owned() });
    }

    /// Hands `item` content whose media type is `media_type`, such as a tool's output or an image. The daemon keeps
    /// text of up to 8 KiB in the conversation whole; anything else it keeps once, in a file named by the content's
    /// hash, and the conversation refers to that file. The error says why the content could not be kept, and the
    /// item is then left without it.
    pub async fn attach(&mut self, item: &OpenItem, media_type: &str, content: Vec<u8>) -> io::Result<()> {
        let (store, media_type) = (self.store.clone(), media_type.to_owned());
        let kept = tokio::task::spawn_blocking(move || store.keep(&media_type, content)).await;
        let attachment = kept.map_err(io::Error::other)??;
        self.record.publish(ThreadEvent::AttachmentAdded { item: item.0, attachment });
        Ok(())
    }

    /// Keeps `kept` in the thread's record for the thread's agent, in place of whatever it kept before, such as the
    /// provider's identifier for the conversation. Clients never see it; when the daemon next loads the thread, it
    /// hands the last value kept to the agent's constructor.
    pub fn keep(&mut self, kept: &str) {
        self.record.keep(kept);
    }

    pub fn complete(&mut self, OpenItem(item): OpenItem) {
        self.close(item, ThreadEvent::ItemCompleted { item });
    }

    /// Completes the item as one that ended in failure.
    pub fn fail(&mut self, OpenItem(item): OpenItem) {
        self.close(item, ThreadEvent::ItemFailed { item });
    }

    /// Publishes `event`, which ends `item`, unless the item has ended already, as an answered request has.
    fn close(&mut self, item: ItemId, event: ThreadEvent) {
        let Some(position) = self.open.iter().position(|id| *id == item) else {
            return;
        };
        self.open.remove(position);
        self.asking.retain(|id| *id != item);
        self.record.publish(event);
    }

    /// Ends the turn as `ending` says. The items the agent left open are completed, and those of a turn that failed
    /// or was interrupted fail with it, since they never finished, as do requests no one answered; an item of its own
    /// then says why the turn ended.
    pub(crate) fn finish(self, ending: Ending) {
        let why = match ending {
            Ending::Completed => None,
            Ending::Failed(TurnFailed(reason)) => Some((ItemKind::Failure, reason)),
            Ending::Interrupted(reason) => Some((ItemKind::Interruption, reason)),
        };
        for item in self.open {
            self.record.publish(match why {
                None if !self.asking.contains(&item) => ThreadEvent::ItemCompleted { item },
                _ => ThreadEvent::ItemFailed { item },
            });
        }
        if let Some((kind, why)) = why {
            let item = self.record.start(|item| ThreadEvent::ItemStarted { item, kind, text: why });
            self.record.publish(ThreadEvent::ItemCompleted { item });
        }
        self.record.publish(ThreadEvent::TurnCompleted);
    }
}
