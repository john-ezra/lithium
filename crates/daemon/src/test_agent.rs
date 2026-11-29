use crate::agent::{Agent, FromUser, Lister, RewindFuture, Start, Turn, TurnFuture};
use nullcode_protocol::{ItemId, ItemKind, Model, ModelList, ModelOption, OptionValue};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// What the test agent answers to every message.
pub const REPLY: &str = "Hello from the **built-in test agent**. I answer every message with this same reply, \
streamed in pieces, so Null Code runs and can be tested without a provider.\n\n\
- The daemon sends each piece as a change to this item.\n\
- The interface appends each piece as it arrives.\n";

/// The built-in agent: it answers every message with [`REPLY`], one word at a time, and stops where it is when
/// interrupted. Registered with [`Self::lister`], it offers two models, the first with a choice of effort that changes nothing, and takes the user's choice of what it runs on,
/// all of which give the same reply, so that choosing can be tried without a provider.
pub struct TestAgent {
    piece_delay: Duration,
}

impl TestAgent {
    /// An agent that waits `piece_delay` before each piece of its reply, so the stream can be watched.
    pub fn new(piece_delay: Duration) -> Self {
        Self { piece_delay }
    }

    /// How the test agent lists its models, for it to take the user's choice of what it runs on.
    pub fn lister() -> Lister {
        let model =
            |id: &str| Model { id: id.to_owned(), name: id.to_owned(), description: "The same reply.".to_owned() };
        let value = |id: &str, label: &str, default| OptionValue {
            id: id.to_owned(),
            label: label.to_owned(),
            description: String::new(),
            default,
        };
        let values = vec![value("default", "Default", true), value("low", "Low", false), value("high", "High", false)];
        let effort = ModelOption { id: "effort".to_owned(), label: "Reasoning".to_owned(), values };
        Arc::new(move || {
            let models = vec![model("first"), model("second")];
            let options = BTreeMap::from([("first".to_owned(), vec![effort.clone()])]);
            Box::pin(std::future::ready(ModelList::Listed {
                models,
                options,
                default: None,
                resolved: BTreeMap::new(),
            }))
        })
    }
}

impl Default for TestAgent {
    fn default() -> Self {
        Self::new(Duration::from_millis(40))
    }
}

impl Agent for TestAgent {
    /// A message sent into the turn ends the reply where it is and starts the reply to it, in the same turn.
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            turn.handing_over()?;
            let mut reply = turn.start_item(ItemKind::AssistantText, "");
            let mut pieces = REPLY.split_inclusive(' ');
            let mut piece = pieces.next();
            while let Some(next) = piece {
                tokio::select! {
                    () = tokio::time::sleep(self.piece_delay) => {
                        turn.append(&reply, next);
                        piece = pieces.next();
                    }
                    action = turn.from_user() => match action {
                        FromUser::Interrupt => return Ok(()),
                        FromUser::Steer(message) if turn.steer(message).is_some() => {
                            let answering = turn.start_item(ItemKind::AssistantText, "");
                            turn.complete(std::mem::replace(&mut reply, answering));
                            pieces = REPLY.split_inclusive(' ');
                            piece = pieces.next();
                        }
                        _ => {}
                    },
                }
            }
            turn.complete(reply);
            Ok(())
        })
    }

    /// It keeps nothing of the conversation, so any turn is one it can go back to before.
    fn rewinds(&self) -> bool {
        true
    }

    fn rewind(&mut self, _to: ItemId, _kept: usize) -> RewindFuture<'_> {
        Box::pin(std::future::ready(Ok(())))
    }
}
