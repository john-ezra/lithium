//! A terminal's second way to press a shortcut. Keep one binding for both spellings, so a user rule,
//! a dialog's toggle key and a click on a hint all go through exactly the same resolution.

use super::{COMMANDS, Command, Host, Key, KeyCode, Keys, Modifiers};
use std::sync::LazyLock;

impl Host {
    /// Removing a waiting message or stopping the turn asking a question.
    pub fn discard_key(self) -> &'static str {
        match self {
            Self::Terminal => "ctrl+g",
            Self::Window => "ctrl+x",
        }
    }
}

impl Keys {
    pub(super) fn label(&self, key: Key) -> String {
        if self.has_leader() { key.terminal_label() } else { key.to_string() }
    }

    /// A user binding on Ctrl+X keeps the key for itself.
    pub fn has_leader(&self) -> bool {
        self.host == Host::Terminal
            && !self.bindings.iter().any(|binding| {
                binding.key == Key::new(KeyCode::Char('x'), Modifiers::CTRL)
                    && !binding.when.as_ref().is_some_and(|(when, _)| when.never())
            })
    }

    /// Both the key after Ctrl+X and the binding it stands for, including any rebindings.
    pub fn sequences(&self) -> impl Iterator<Item = (Key, Key, Command)> + '_ {
        self.bindings.iter().rev().filter_map(|binding| Some((binding.key.following()?, binding.key, binding.command)))
    }
}

impl Key {
    pub fn following(self) -> Option<Self> {
        SEQUENCES.iter().find_map(|&(key, next)| (key == self).then_some(next))
    }

    pub fn terminal_label(self) -> String {
        self.following().map_or_else(|| self.to_string(), |next| format!("ctrl+x {next}"))
    }

    /// A click can also press a sequence. The user's keybindings file still names individual keys.
    pub fn from_hint(text: &str) -> Option<Self> {
        let Some(suffix) = text.strip_prefix("ctrl+x ") else { return Self::parse(text) };
        let next = Self::parse(suffix)?;
        SEQUENCES.iter().find_map(|&(key, follow)| (next == follow).then_some(key))
    }
}

// Only keys the table uses get a second spelling. In particular, Alt+B, Alt+D and Alt+F stay with
// the editor. Control digits and modified Page keys need plain alternatives on a stock terminal.
static SEQUENCES: LazyLock<Vec<(Key, Key)>> = LazyLock::new(|| {
    let mut pairs = Vec::new();
    for entry in COMMANDS {
        for name in entry.keys_in(Host::Terminal) {
            let key = Key::parse(name).expect("a key in the command table");
            let alt = Modifiers::ALT;
            let both = alt | Modifiers::CTRL;
            let next = match (key.modifiers(), key.code()) {
                (Modifiers::CTRL, KeyCode::Char(digit @ '1'..='9')) => KeyCode::Char(digit),
                (Modifiers::ALT, KeyCode::PageUp) => KeyCode::Char('['),
                (Modifiers::ALT, KeyCode::PageDown) => KeyCode::Char(']'),
                // M pressed before Control is released arrives as Enter. Never send a draft for it.
                (Modifiers::ALT, KeyCode::Enter) => KeyCode::Char('d'),
                (Modifiers::ALT, code) => code,
                (held, KeyCode::Enter) if held == both => KeyCode::Char('b'),
                (held, KeyCode::Enter) if held == alt | Modifiers::SHIFT => KeyCode::Char('!'),
                (held, KeyCode::PageUp) if held == both => KeyCode::Char('{'),
                (held, KeyCode::PageDown) if held == both => KeyCode::Char('}'),
                (held, KeyCode::Char('\\')) if held == both => KeyCode::Char('|'),
                (held, code) if held == both => {
                    pairs.push((key, Key::new(code, Modifiers::SHIFT)));
                    continue;
                }
                _ => continue,
            };
            pairs.push((key, Key::new(next, Modifiers::NONE)));
        }
    }
    pairs
});
