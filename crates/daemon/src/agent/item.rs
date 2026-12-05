//! What every provider's translation says of a turn's items, and the one place it is done to the turn. A provider's own
//! steps carry these beside what only it says.

use super::{ItemInput, OpenItem, Turn};
use lithium_protocol::ItemKind;
use std::collections::HashMap;
use std::hash::Hash;

/// Items are named by the provider's keys for them.
#[derive(Debug, PartialEq, Eq)]
pub enum Step<K> {
    Start {
        key: K,
        kind: ItemKind,
        text: String,
    },
    Append {
        key: K,
        text: String,
    },
    /// Whole, in place of what was said of it before.
    Input {
        key: K,
        given: ItemInput,
    },
    Attach {
        key: K,
        media_type: String,
        content: Vec<u8>,
    },
    Complete {
        key: K,
    },
    Fail {
        key: K,
    },
}

impl<K> Step<K> {
    pub fn keyed<L>(self, rekey: impl FnOnce(K) -> L) -> Step<L> {
        match self {
            Self::Start { key, kind, text } => Step::Start { key: rekey(key), kind, text },
            Self::Append { key, text } => Step::Append { key: rekey(key), text },
            Self::Input { key, given } => Step::Input { key: rekey(key), given },
            Self::Attach { key, media_type, content } => Step::Attach { key: rekey(key), media_type, content },
            Self::Complete { key } => Step::Complete { key: rekey(key) },
            Self::Fail { key } => Step::Fail { key: rekey(key) },
        }
    }
}

/// For a provider that gives some items no name of its own. Unique among those one [`Keys`] makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(pub u64);

#[derive(Default)]
pub struct Keys(u64);

impl Keys {
    pub fn next(&mut self) -> Key {
        self.0 += 1;
        Key(self.0)
    }
}

/// The items of a turn its provider has started and not yet ended.
pub struct Open<K> {
    items: HashMap<K, OpenItem>,
}

impl<K: Eq + Hash> Default for Open<K> {
    fn default() -> Self {
        Self { items: HashMap::new() }
    }
}

impl<K: Eq + Hash> Open<K> {
    /// A step about an item that is not open changes nothing.
    pub async fn apply(&mut self, turn: &mut Turn, step: Step<K>) {
        match step {
            Step::Start { key, kind, text } => {
                self.items.insert(key, turn.start_item(kind, &text));
            }
            Step::Append { key, text } => {
                if let Some(item) = self.items.get(&key) {
                    turn.append(item, &text);
                }
            }
            Step::Input { key, given } => {
                if let Some(item) = self.items.get(&key) {
                    turn.give_input(item, given).await;
                }
            }
            Step::Attach { key, media_type, content } => {
                if let Some(item) = self.items.get(&key)
                    && let Err(error) = turn.attach(item, &media_type, content).await
                {
                    // Short text stays in the conversation, which keeping it there cannot fail.
                    let missing = format!("The daemon could not keep this {media_type}: {error}");
                    let _ = turn.attach(item, "text/plain", missing.into_bytes()).await;
                }
            }
            Step::Complete { key } => {
                if let Some(item) = self.items.remove(&key) {
                    turn.complete(item);
                }
            }
            Step::Fail { key } => {
                if let Some(item) = self.items.remove(&key) {
                    turn.fail(item);
                }
            }
        }
    }

    pub fn get(&self, key: &K) -> Option<&OpenItem> {
        self.items.get(key)
    }

    /// For an item started otherwise, as a request put to the user is, that the provider's steps end.
    pub fn insert(&mut self, key: K, item: OpenItem) {
        self.items.insert(key, item);
    }
}

/// Text that streams in pieces. It becomes an item only once it holds more than whitespace, so neither blank lines
/// before a tool call nor thinking with no text make one.
pub struct TextBlock<K> {
    kind: ItemKind,
    text: String,
    item: Option<K>,
    ended: bool,
}

impl<K: Clone> TextBlock<K> {
    pub fn new(kind: ItemKind) -> Self {
        Self { kind, text: String::new(), item: None, ended: false }
    }

    pub fn kind(&self) -> ItemKind {
        self.kind
    }

    /// Whether it has become an item.
    pub fn shown(&self) -> bool {
        self.item.is_some()
    }

    /// `key` names the item, if this piece makes one. Once the block has ended, nothing more shows.
    pub fn show<S: From<Step<K>>>(&mut self, text: &str, key: impl FnOnce() -> K, steps: &mut Vec<S>) {
        if self.ended || text.is_empty() {
            return;
        }
        self.text.push_str(text);
        match &self.item {
            Some(item) => steps.push(Step::Append { key: item.clone(), text: text.to_owned() }.into()),
            None if !self.text.trim().is_empty() => {
                let item = key();
                self.item = Some(item.clone());
                steps.push(Step::Start { key: item, kind: self.kind, text: self.text.clone() }.into());
            }
            None => {}
        }
    }

    /// Shows what the whole text holds beyond what the block has, and ends it. A shown item can only be added to, so a
    /// whole text that does not go on from what the block has is not shown, and the result is false.
    pub fn settle<S: From<Step<K>>>(&mut self, whole: &str, key: impl FnOnce() -> K, steps: &mut Vec<S>) -> bool {
        let rest = whole.strip_prefix(self.text.as_str());
        if let Some(rest) = rest {
            self.show(rest, key, steps);
        }
        self.end(steps);
        rest.is_some()
    }

    pub fn end<S: From<Step<K>>>(&mut self, steps: &mut Vec<S>) {
        self.close(|key| Step::Complete { key }, steps);
    }

    /// Ends it as text that never finished.
    pub fn cut_off<S: From<Step<K>>>(&mut self, steps: &mut Vec<S>) {
        self.close(|key| Step::Fail { key }, steps);
    }

    fn close<S: From<Step<K>>>(&mut self, ending: fn(K) -> Step<K>, steps: &mut Vec<S>) {
        if let (Some(item), false) = (&self.item, self.ended) {
            steps.push(ending(item.clone()).into());
        }
        self.ended = true;
    }
}
