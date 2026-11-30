//! What a session has been told of Lithium's guidance, which the Agent Client Protocol has no field for, so that it
//! goes on the prompt, as T3 Code sends it. How to use the daemon's tools goes around the user's message, and where
//! the agent runs as a block of its own after the message and its files, each sent only where the session does not
//! hold it already: with the first prompt of the session in each `agy`, and again once the session has compacted its
//! context, and where the agent runs again whenever its words change, as with another model. What a prompt told is
//! held once the agent takes the prompt. A command goes untold, since it runs only where the prompt starts with it.

use super::rpc::Refusal;
use super::translate;
use crate::guidance::Guidance;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use serde_json::value::RawValue;

#[derive(Default)]
pub(super) struct Told {
    held: Held,
    /// What the last prompt sent told, by the prompt's id, until the prompt is answered.
    telling: Option<(i64, Held)>,
}

/// What of the guidance a session holds, or a prompt tells.
#[derive(Default)]
pub(super) struct Held {
    orchestration: bool,
    runtime: Option<String>,
}

impl Told {
    /// Puts in `blocks`, the prompt of the user's message `text`, what the session does not hold of `guidance`, where
    /// the agent runs said without how to link pull requests if `linked`, as the session's own prompt carries that, and
    /// returns what it put there.
    pub(super) fn tell(&self, text: &str, blocks: &mut Vec<ContentBlock>, guidance: &Guidance, linked: bool) -> Held {
        let mut told = Held::default();
        if text.trim_start().starts_with('/') {
            return told;
        }
        if !self.held.orchestration
            && let Some(ContentBlock::Text(message)) = blocks.first_mut()
            && let Some(around) = guidance.around(&message.text)
        {
            message.text = around;
            told.orchestration = true;
        }
        let runtime = if linked { guidance.runtime_info() } else { guidance.runtime() };
        if self.held.runtime.as_ref() != Some(&runtime) {
            blocks.push(ContentBlock::Text(TextContent::new(runtime.as_str())));
            told.runtime = Some(runtime);
        }
        told
    }

    /// Notes that the prompt `prompt` was sent telling `told`.
    pub(super) fn sent(&mut self, prompt: i64, told: Held) {
        self.telling = Some((prompt, told));
    }

    /// Takes the answer `outcome` to the prompt `prompt`: what it told is held from now on if the agent took it.
    pub(super) fn answered(&mut self, prompt: i64, outcome: &Result<Box<RawValue>, Refusal>) {
        let Some((_, told)) = self.telling.take_if(|(telling, _)| *telling == prompt) else { return };
        if outcome.as_ref().is_ok_and(|result| translate::taken(result)) {
            self.held.orchestration |= told.orchestration;
            if told.runtime.is_some() {
                self.held.runtime = told.runtime;
            }
        }
    }

    /// Forgets what the session held, which its context, compacted, holds no longer.
    pub(super) fn compacted(&mut self) {
        *self = Self::default();
    }
}

/// Whether the user's message `text` is Antigravity's command `compact`, which compacts the session's context.
pub(super) fn compacts(text: &str) -> bool {
    text.trim().strip_prefix("/compact").is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}
