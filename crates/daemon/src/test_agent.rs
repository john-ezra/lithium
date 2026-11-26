use crate::agent::{Agent, FromUser, Start, Turn, TurnFuture};
use nullcode_protocol::ItemKind;
use std::time::Duration;

/// What the test agent answers to every message.
pub const REPLY: &str = "Hello from the **built-in test agent**. I answer every message with this same reply, \
streamed in pieces, so Null Code runs and can be tested without a provider.\n\n\
- The daemon sends each piece as a change to this item.\n\
- The interface appends each piece as it arrives.\n";

/// The built-in agent: it answers every message with [`REPLY`], one word at a time, and stops where it is when
/// interrupted.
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
}
