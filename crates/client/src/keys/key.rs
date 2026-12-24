//! A key as a keybindings file names it and as an app reports a press, in no toolkit's terms: each app turns its own
//! key event into a [`Press`] at its edge.

use std::fmt;
use std::ops::{BitOr, BitOrAssign};

/// The modifiers that change what a key means. Lock keys are not among them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers(u8);

impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const SHIFT: Self = Self(1);
    pub const ALT: Self = Self(1 << 1);
    pub const CTRL: Self = Self(1 << 2);
    /// The Super, Windows, or Command key.
    pub const SUPER: Self = Self(1 << 3);
    pub const HYPER: Self = Self(1 << 4);
    const LEADER: Self = Self(1 << 6);
    pub const META: Self = Self(1 << 5);

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl BitOr for Modifiers {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, other: Self) {
        *self = *self | other;
    }
}

/// Which key, whatever modifiers are held. Shift and Tab are Tab with [`Modifiers::SHIFT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyCode {
    /// A key that types a character, with Shift already applied: Shift and A is `'A'`.
    Char(char),
    Enter,
    /// The line feed a terminal sends for Ctrl+J, and some for Ctrl+Enter, apart from Enter.
    LineFeed,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1 to F35.
    F(u8),
    CapsLock,
    ScrollLock,
    NumLock,
    PrintScreen,
    Pause,
    Menu,
    /// The keypad's middle key.
    KeypadBegin,
    /// A key with no name here, by the number the kitty keyboard protocol gives it, written `key57441`.
    Other(u32),
}

/// The names a keybindings file writes keys by, besides characters, `f1` to `f35`, and `key` with a number.
const NAMED: &[(KeyCode, &str)] = &[
    (KeyCode::Enter, "enter"),
    (KeyCode::LineFeed, "linefeed"),
    (KeyCode::Tab, "tab"),
    (KeyCode::Backspace, "backspace"),
    (KeyCode::Escape, "escape"),
    (KeyCode::Up, "up"),
    (KeyCode::Down, "down"),
    (KeyCode::Left, "left"),
    (KeyCode::Right, "right"),
    (KeyCode::Home, "home"),
    (KeyCode::End, "end"),
    (KeyCode::PageUp, "pageup"),
    (KeyCode::PageDown, "pagedown"),
    (KeyCode::Insert, "insert"),
    (KeyCode::Delete, "delete"),
    (KeyCode::CapsLock, "capslock"),
    (KeyCode::ScrollLock, "scrolllock"),
    (KeyCode::NumLock, "numlock"),
    (KeyCode::PrintScreen, "printscreen"),
    (KeyCode::Pause, "pause"),
    (KeyCode::Menu, "menu"),
    (KeyCode::KeypadBegin, "keypadbegin"),
];

/// A key and its modifiers, the same however it was written: Shift is part of a character, so `shift+e` and `E` are one
/// key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    code: KeyCode,
    modifiers: Modifiers,
}

impl Key {
    pub fn new(code: KeyCode, modifiers: Modifiers) -> Self {
        match code {
            KeyCode::Char(character) if modifiers.contains(Modifiers::SHIFT) => Self {
                code: KeyCode::Char(single_uppercase(character)),
                modifiers: modifiers.without(Modifiers::SHIFT),
            },
            code => Self { code, modifiers },
        }
    }

    /// A key as a keybindings file writes it: modifiers and a key joined by `+`, in any case and order, as `ctrl+k`,
    /// `alt+shift+enter`, or `ctrl++`. `mod` is Ctrl, since a terminal hands a program no Command key, and the file
    /// means the same in every app; `cmd` and `meta` are the Super key a terminal reports.
    pub fn parse(text: &str) -> Option<Self> {
        let lower = text.to_lowercase();
        let (mut modifiers, lower) = match lower.strip_prefix("leader ") {
            Some(key) => (Modifiers::LEADER, key),
            None => (Modifiers::NONE, lower.as_str()),
        };
        let mut tokens: Vec<&str> = lower.split('+').map(str::trim).collect();
        let mut trailing = 0;
        while tokens.last() == Some(&"") {
            tokens.pop();
            trailing += 1;
        }
        match trailing {
            0 => {}
            2 => tokens.push("+"),
            _ => return None,
        }
        if tokens.is_empty() || tokens.iter().any(|token| token.is_empty()) {
            return None;
        }
        let mut key = None;
        for token in tokens {
            modifiers |= match token {
                "mod" | "ctrl" | "control" => Modifiers::CTRL,
                "cmd" | "super" | "meta" => Modifiers::SUPER,
                "shift" => Modifiers::SHIFT,
                "alt" | "option" => Modifiers::ALT,
                name if key.is_none() => {
                    key = Some(name);
                    continue;
                }
                _ => return None,
            };
        }
        let (code, shifted) = code_named(key?)?;
        Some(Self::new(code, if shifted { modifiers | Modifiers::SHIFT } else { modifiers }))
    }

    /// The physical second key of a shortcut, independent of the configured prefix.
    pub fn following(self) -> Option<Self> {
        self.modifiers
            .contains(Modifiers::LEADER)
            .then(|| Self::new(self.code, self.modifiers.without(Modifiers::LEADER)))
    }

    pub fn code(self) -> KeyCode {
        self.code
    }

    /// Without Shift where the key is a character, which Shift is part of.
    pub fn modifiers(self) -> Modifiers {
        self.modifiers
    }
}

/// The key a name means, and whether it means it with Shift.
fn code_named(name: &str) -> Option<(KeyCode, bool)> {
    let mut characters = name.chars();
    if let (Some(character), None) = (characters.next(), characters.next()) {
        return Some((KeyCode::Char(character), false));
    }
    let code = match name {
        "arrowup" => KeyCode::Up,
        "arrowdown" => KeyCode::Down,
        "arrowleft" => KeyCode::Left,
        "arrowright" => KeyCode::Right,
        "return" => KeyCode::Enter,
        "esc" => KeyCode::Escape,
        "del" => KeyCode::Delete,
        "space" => KeyCode::Char(' '),
        "backtab" => return Some((KeyCode::Tab, true)),
        name => match NAMED.iter().find(|(_, known)| *known == name) {
            Some(&(code, _)) => code,
            None => match name.strip_prefix('f').and_then(|number| number.parse::<u8>().ok()) {
                Some(number @ 1..=35) => KeyCode::F(number),
                _ => KeyCode::Other(name.strip_prefix("key")?.parse().ok()?),
            },
        },
    };
    Some((code, false))
}

fn single_uppercase(character: char) -> char {
    let mut upper = character.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(single), None) => single,
        _ => character,
    }
}

/// As the keys line, the palette, and the keys view show it, such as `ctrl+shift+k` or `alt+esc`, which
/// [`Key::parse`] reads back.
impl fmt::Display for Key {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(next) = self.following() {
            return write!(formatter, "leader {next}");
        }
        let mut modifiers = self.modifiers;
        let name = match self.code {
            KeyCode::Char(' ') => "space".to_owned(),
            KeyCode::Char(character) => {
                let lower: String = character.to_lowercase().collect();
                if lower.chars().count() == 1 && lower != character.to_string() {
                    modifiers |= Modifiers::SHIFT;
                    lower
                } else {
                    character.to_string()
                }
            }
            KeyCode::Escape => "esc".to_owned(),
            KeyCode::F(number) => format!("f{number}"),
            KeyCode::Other(number) => format!("key{number}"),
            code => NAMED.iter().find(|(known, _)| *known == code).map_or("unknown", |&(_, name)| name).to_owned(),
        };
        for (modifier, label) in [
            (Modifiers::CTRL, "ctrl"),
            (Modifiers::ALT, "alt"),
            (Modifiers::SHIFT, "shift"),
            (Modifiers::SUPER, "super"),
            (Modifiers::HYPER, "hyper"),
            (Modifiers::META, "meta"),
        ] {
            if modifiers.contains(modifier) {
                write!(formatter, "{label}+")?;
            }
        }
        formatter.write_str(&name)
    }
}

/// A key as it was pressed, which an app makes of its toolkit's key event. A release is no press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub code: KeyCode,
    pub modifiers: Modifiers,
    /// The character the key at the same place gives on a US layout, where the layout in use gives another, so that a
    /// key written with a Latin letter also works from a layout of another script: Ctrl and ㅊ on a Korean layout is
    /// `ctrl+c`.
    pub base_layout: Option<char>,
    /// Sent again as the key is held down.
    pub repeat: bool,
}

impl Press {
    pub fn of(key: Key) -> Self {
        Self { code: key.code, modifiers: key.modifiers, base_layout: None, repeat: false }
    }

    /// Whether it is the key a keybindings file writes as `name`, as `shift+tab`.
    pub fn matches(&self, name: &str) -> bool {
        Key::parse(name).is_some_and(|key| self.is(key))
    }

    pub fn is(&self, key: Key) -> bool {
        if Key::new(self.code, self.modifiers) == key {
            return true;
        }
        match (self.code, self.base_layout) {
            (KeyCode::Char(character), Some(base)) if !character.is_ascii() => {
                Key::new(KeyCode::Char(base), self.modifiers) == key
            }
            _ => false,
        }
    }
}
