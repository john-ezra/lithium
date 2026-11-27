use crate::agent::{Agent, Between, ChooseFuture, FromUser, OfferFuture, Program, RunsOn, Start, Turn, TurnFuture};
use nullcode_protocol::{Choosable, ItemKind, Offer, Part, Setting, Settings};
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
/// interrupted. It offers models and permission modes that change nothing, as the program it says it runs from the
/// first time it is asked what it offers, which is itself and never ends, and runs on each as soon as it is chosen.
pub struct TestAgent {
    piece_delay: Duration,
    program: Option<Program>,
}

impl TestAgent {
    /// An agent that waits `piece_delay` before each piece of its reply, so the stream can be watched.
    pub fn new(piece_delay: Duration) -> Self {
        Self { piece_delay, program: None }
    }
}

/// One of the test agent's choices, by its id, name, and description, and whether it skips the checks.
fn choosable((id, name, description, skips_checks): (&str, &str, &str, bool)) -> Choosable {
    let said_as = Some(name.to_owned());
    Choosable { id: id.to_owned(), name: name.to_owned(), description: description.to_owned(), skips_checks, said_as }
}

/// What the test agent runs on of `on`, in the thread's words.
fn said(on: &RunsOn) -> Settings {
    let said = |part| on.of(part).and_then(|choice: &Choosable| Setting::new(choice.name.clone()));
    Settings { model: said(Part::Model), mode: said(Part::Mode) }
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

    /// Starts its program the first time, on what the thread holds, its first model and mode standing for what the
    /// thread has never run on, and says at once that it runs on that.
    fn offer<'a>(&'a mut self, between: &'a mut Between) -> OfferFuture<'a> {
        let models = MODELS.map(|(id, name, description)| choosable((id, name, description, false)));
        let modes = MODES.map(choosable);
        if self.program.is_none() {
            let defaults = RunsOn { model: Some(models[0].clone()), mode: Some(modes[0].clone()) };
            let (program, on) = between.start_program(defaults);
            program.said(said(&on), on);
            self.program = Some(program);
        }
        Box::pin(std::future::ready(Offer::Choices { models: models.to_vec(), modes: modes.to_vec() }))
    }

    fn choose<'a>(&'a mut self, part: Part, choice: &'a Choosable, _between: &'a mut Between) -> ChooseFuture<'a> {
        if let Some(program) = &self.program {
            let mut on = RunsOn::default();
            on.set(part, Some(choice.clone()));
            program.said(said(&on), on);
        }
        Box::pin(std::future::ready(()))
    }
}
