//! Codex says a conversation's running total after each request, the thread's own and each subagent's, and says it
//! again where nothing more was used: as an app-server takes up a conversation from before, and as a turn starts.

use super::protocol::{Notification, NotificationMethod, ThreadResponse, TokenUsageBreakdown, Unread};
use super::subagents::Natives;
use crate::usage::{Count, Speed};
use lithium_protocol::Tokens;
use std::collections::HashMap;

pub(super) struct Totals {
    own: String,
    conversations: HashMap<String, Conversation>,
}

#[derive(Default)]
struct Conversation {
    total: Option<TokenUsageBreakdown>,
    /// It had a total before this app-server, which Codex says again before anything new.
    resumed: bool,
    /// As Codex last said it runs on.
    model: Option<String>,
    speed: Option<Speed>,
}

impl Conversation {
    fn runs_on(&mut self, model: Option<String>, tier: Option<&str>) {
        self.model = model.or(self.model.take());
        self.speed = Some(match tier {
            Some("priority" | "fast") => Speed::Priority,
            Some("ultrafast") => Speed::Ultrafast,
            _ => Speed::Standard,
        });
    }

    /// What is new in `total`, where `last` is the last request's share of it. The first total told of a fork, of a
    /// subagent started from its parent's conversation, or after a revert holds what was counted before.
    fn since(&mut self, total: TokenUsageBreakdown, last: TokenUsageBreakdown) -> Option<TokenUsageBreakdown> {
        match self.total.replace(total) {
            Some(before) => total.since(&before),
            None => (!self.resumed).then_some(last),
        }
    }
}

impl Totals {
    pub(super) fn new(opened: &ThreadResponse, resumed: bool) -> Self {
        let mut own = Conversation { resumed, ..Conversation::default() };
        own.runs_on(opened.model.clone(), opened.service_tier.as_deref());
        let id = opened.thread.id.clone();
        Self { own: id.clone(), conversations: HashMap::from([(id, own)]) }
    }

    /// To be told as the thread's own conversation is taken back to an earlier turn. Codex takes its total back with it
    /// and does not say so.
    pub(super) fn reverted(&mut self) {
        if let Some(own) = self.conversations.get_mut(&self.own) {
            (own.total, own.resumed) = (None, false);
        }
    }

    /// Returns what is new in it. Every notification must be heard, once and as it is read, whichever turn it is of,
    /// since what is new in a total is told from the one before. One that cannot be read is left to its other reader to
    /// say so.
    pub(super) fn hear(&mut self, kind: NotificationMethod, message: &Unread, natives: &Natives) -> Option<Count> {
        if !matches!(kind, NotificationMethod::TokenUsageUpdated | NotificationMethod::ThreadSettingsUpdated) {
            return None;
        }
        let (id, notification) = (message.about.conversation.as_ref()?, kind.read(message).ok()?);
        let conversation = self.conversations.entry(id.clone()).or_default();
        let usage = match notification {
            Notification::ThreadSettingsUpdated(updated) => {
                let settings = updated.thread_settings;
                conversation.runs_on(settings.model, settings.service_tier.as_deref());
                return None;
            }
            Notification::TokenUsageUpdated(updated) => updated.token_usage,
            _ => return None,
        };
        let used = conversation.since(usage.total, usage.last)?;
        // A subagent runs as the thread does where Codex has not said otherwise.
        let (model, speed) = (conversation.model.clone(), conversation.speed);
        let own = self.conversations.get(&self.own);
        let model = model.or_else(|| natives.model(id)).or_else(|| own?.model.clone())?;
        let speed = speed.or_else(|| own?.speed).unwrap_or_default();
        Some(Count { speed, prompt: usage.last.input_tokens, ..Count::of(&model, used.tokens()) })
    }
}

impl TokenUsageBreakdown {
    /// `None` where any of it is less than before.
    fn since(&self, before: &Self) -> Option<Self> {
        Some(Self {
            input_tokens: self.input_tokens.checked_sub(before.input_tokens)?,
            cached_input_tokens: self.cached_input_tokens.checked_sub(before.cached_input_tokens)?,
            cache_write_input_tokens: self.cache_write_input_tokens.checked_sub(before.cache_write_input_tokens)?,
            output_tokens: self.output_tokens.checked_sub(before.output_tokens)?,
            reasoning_output_tokens: self.reasoning_output_tokens.checked_sub(before.reasoning_output_tokens)?,
            total_tokens: self.total_tokens.checked_sub(before.total_tokens)?,
        })
    }

    fn tokens(&self) -> Tokens {
        let (cache_read, cache_write) = (self.cached_input_tokens, self.cache_write_input_tokens);
        Tokens {
            input: self.input_tokens.saturating_sub(cache_read + cache_write),
            cache_read,
            cache_write,
            output: self.output_tokens,
            thinking: Some(self.reasoning_output_tokens),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::protocol::Incoming;
    use super::*;
    use serde_json::{Value, json};

    /// Input, of it read from the cache, and output.
    fn breakdown([input, cached, output]: [u64; 3]) -> Value {
        json!({"inputTokens": input, "cachedInputTokens": cached, "outputTokens": output, "reasoningOutputTokens": 0,
            "totalTokens": input + output})
    }

    fn heard(totals: &mut Totals, conversation: &str, total: [u64; 3], last: [u64; 3]) -> Option<(String, Tokens)> {
        let usage = json!({"total": breakdown(total), "last": breakdown(last)});
        let params = json!({"threadId": conversation, "turnId": "turn", "tokenUsage": usage});
        let line = json!({"method": "thread/tokenUsage/updated", "params": params}).to_string();
        let Ok(Incoming::Notification { kind, message }) = Incoming::read(&line) else { panic!("it does not read") };
        totals.hear(kind, &message, &Natives::new(None)).map(|count| (count.model, count.tokens))
    }

    #[test]
    fn a_request_is_counted_once_however_often_codex_says_the_total_and_whatever_total_a_conversation_begins_with() {
        let opened = serde_json::from_value(json!({"thread": {"id": "own"}, "model": "gpt-6.2-sol"})).unwrap();
        let counted = |input, cache_read, output| {
            let tokens = Tokens { input, cache_read, cache_write: 0, output, thinking: Some(0) };
            Some(("gpt-6.2-sol".to_owned(), tokens))
        };

        let mut begun = Totals::new(&opened, false);
        assert_eq!(heard(&mut begun, "own", [300, 200, 10], [300, 200, 10]), counted(100, 200, 10));
        assert_eq!(heard(&mut begun, "own", [300, 200, 10], [300, 200, 10]), counted(0, 0, 0));
        assert_eq!(heard(&mut begun, "own", [600, 450, 20], [300, 250, 10]), counted(50, 250, 10));

        let mut resumed = Totals::new(&opened, true);
        assert_eq!(heard(&mut resumed, "own", [300, 200, 10], [300, 200, 10]), None);
        assert_eq!(heard(&mut resumed, "own", [600, 450, 20], [300, 250, 10]), counted(50, 250, 10));
        assert_eq!(heard(&mut resumed, "subagent", [70, 0, 7], [70, 0, 7]), counted(70, 0, 7));
        resumed.reverted();
        assert_eq!(heard(&mut resumed, "own", [600, 450, 20], [300, 250, 10]), counted(50, 250, 10));

        let mut forked = Totals::new(&opened, false);
        assert_eq!(heard(&mut forked, "own", [900, 600, 30], [300, 200, 10]), counted(100, 200, 10));
    }
}
