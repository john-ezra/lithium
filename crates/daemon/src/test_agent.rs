use crate::agent::{Agent, ChooseFuture, FromUser, OfferFuture, Settling, Start, Turn, TurnFuture};
use nullcode_protocol::{Choosable, ItemKind, Offer, Part, Setting, Settings, ThreadId};
use std::time::Duration;

/// What the test agent answers to every message.
pub const REPLY: &str = "Hello from the **built-in test agent**. I answer every message with this same reply, \
streamed in pieces, so Null Code runs and can be tested without a provider.\n\n\
- The daemon sends each piece as a change to this item.\n\
- The interface appends each piece as it arrives.\n";

/// The models the test agent offers, by id, name, and description, which all give the same reply.
const MODELS: [(&str, &str, &str); 2] = [
    ("first", "first", "The test agent's reply, which every model of it gives."),
    ("second", "second", "The same reply. The test agent has a second model so that one can be chosen."),
];

/// The permission modes the test agent offers, by id, name, and description, and whether each skips the checks.
const MODES: [(&str, &str, &str, bool); 2] = [
    ("asks", "asks first", "Asks before what its settings do not allow. The test agent never needs to.", false),
    ("skips", "skips checks", "Skips every permission check. The test agent has none to skip.", true),
];

/// The built-in agent: it answers every message with [`REPLY`], one word at a time, and stops where it is when
/// interrupted. It offers models and permission modes that change nothing, and runs on each as soon as it is chosen,
/// as it has no program to ask.
pub struct TestAgent {
    piece_delay: Duration,
}

impl TestAgent {
    /// An agent that waits `piece_delay` before each piece of its reply, so the stream can be watched.
    pub fn new(piece_delay: Duration) -> Self {
        Self { piece_delay }
    }
}

impl Default for TestAgent {
    fn default() -> Self {
        Self::new(Duration::from_millis(40))
    }
}

impl Agent for TestAgent {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let reply = turn.start_item(ItemKind::AssistantText, "");
            for piece in REPLY.split_inclusive(' ') {
                tokio::select! {
                    () = tokio::time::sleep(self.piece_delay) => turn.append(&reply, piece),
                    FromUser::Interrupt = turn.from_user() => return Ok(()),
                }
            }
            turn.complete(reply);
            Ok(())
        })
    }

    fn offer(&mut self, _thread: ThreadId) -> OfferFuture<'_> {
        let choosable = |(id, name, description, skips_checks): (&str, &str, &str, bool)| Choosable {
            id: id.to_owned(),
            name: name.to_owned(),
            description: description.to_owned(),
            skips_checks,
            said_as: None,
        };
        let models = MODELS.map(|(id, name, description)| choosable((id, name, description, false)));
        let offer = Offer::Choices { models: models.to_vec(), modes: MODES.map(choosable).to_vec() };
        Box::pin(std::future::ready(offer))
    }

    fn choose<'a>(&'a mut self, part: Part, choice: &'a Choosable, settling: &'a mut Settling) -> ChooseFuture<'a> {
        let said = Setting::new(choice.name.clone());
        settling.settings(match part {
            Part::Model => Settings { model: said, mode: None },
            Part::Mode => Settings { model: None, mode: said },
        });
        Box::pin(std::future::ready(()))
    }
}
