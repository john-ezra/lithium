use crate::agent::{
    Agent, Between, ChooseFuture, FromUser, OfferFuture, Program, RunsOn, SkipsChecks, Start, Turn, TurnFuture,
};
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
/// first time it is asked what it offers or sent a message, which is itself and never ends, and runs on each as soon
/// as it is chosen.
pub struct TestAgent {
    piece_delay: Duration,
    program: Option<Program>,
}

impl TestAgent {
    /// An agent that waits `piece_delay` before each piece of its reply, so the stream can be watched.
    pub fn new(piece_delay: Duration) -> Self {
        Self { piece_delay, program: None }
    }

    /// Starts its program by `start`, if it has none, on what the thread holds, its first model and mode standing for
    /// what the thread has never run on, and says at once that it runs on that.
    fn run(&mut self, start: impl FnOnce(RunsOn) -> (Program, RunsOn)) {
        if self.program.is_none() {
            let (program, on) = start(RunsOn { model: Some(models()[0].clone()), mode: Some(modes()[0].clone()) });
            program.said(said(&on), on);
            self.program = Some(program);
        }
    }
}

fn models() -> [Choosable; 2] {
    MODELS.map(choosable)
}

fn modes() -> [Choosable; 2] {
    MODES.map(|(id, name, description, _)| choosable((id, name, description)))
}

/// Whether the test agent's choice `id` of the `part` skips its checks, as [`MODES`] says.
fn skips_checks(part: Part, id: &str) -> bool {
    part == Part::Mode && MODES.iter().any(|&(mode, .., skips)| mode == id && skips)
}

/// One of the test agent's choices, by its id, name, and description.
fn choosable((id, name, description): (&str, &str, &str)) -> Choosable {
    let said_as = Some(name.to_owned());
    Choosable { id: id.to_owned(), name: name.to_owned(), description: description.to_owned(), said_as }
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
    fn skips_checks(&self) -> SkipsChecks {
        skips_checks
    }

    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.run(|defaults| turn.start_program(defaults));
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

    fn offer<'a>(&'a mut self, between: &'a mut Between) -> OfferFuture<'a> {
        self.run(|defaults| between.start_program(defaults));
        Box::pin(std::future::ready(Offer::choices(models().to_vec(), modes().to_vec(), skips_checks)))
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
