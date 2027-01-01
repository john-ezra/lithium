//! Where GPUI's keys meet the client library's. The commands, the leader's lists, the keybindings file, and what a
//! press runs are the library's, in [`lithium_client::keys`]: the app keeps no list of keys of its own, and has the
//! keys the terminal interface has. This turns a GPUI keystroke into the library's press, and back, and holds the
//! user's keybindings, read again as the window comes back to the front. The one difference a window makes is the
//! table's: Ctrl+V and Ctrl+Shift+V are left to the field that has the keys, which pastes.

use gpui::{App, Global, Keystroke};
use lithium_client::keys::{Host, Keys};
use std::path::Path;
use std::rc::Rc;

pub use lithium_client::keys::{
    Answers, COMMANDS, Column, Command, CommandPlace, DISCARD, DialogKind, Hears, Hint, Key, KeyCode, KeyContext,
    KeyResolution, Layer, Modifiers, Owner, PageLayer, PaneDirection, Press, Routed, Shown, Stack, ThreadPane,
    can_review, entry_of, guide, key_shown, led, returns_to_thread, route, works,
};

/// Shared, so that a key can be routed through them while the views it reaches change the app.
pub struct Bindings(Rc<Keys>);

impl Global for Bindings {}

pub fn start(state: Option<&Path>, cx: &mut App) {
    cx.set_global(Bindings(Rc::new(Keys::of(Host::Window, state))));
}

/// The keybindings file may have changed while the app was in the back.
pub fn read_again(cx: &mut App) {
    Rc::make_mut(&mut cx.global_mut::<Bindings>().0).read_again();
}

pub fn bindings(cx: &App) -> Rc<Keys> {
    cx.global::<Bindings>().0.clone()
}

/// The library's press of a GPUI keystroke, `repeat` where the key is held down. A key that types a character is that
/// character, with Shift already part of it, as the library wants it; a modifier pressed alone is no press.
pub fn press(keystroke: &Keystroke, repeat: bool) -> Option<Press> {
    let held = &keystroke.modifiers;
    let mut modifiers = Modifiers::NONE;
    for (down, modifier) in [
        (held.shift, Modifiers::SHIFT),
        (held.alt, Modifiers::ALT),
        (held.control, Modifiers::CTRL),
        (held.platform, Modifiers::SUPER),
    ] {
        if down {
            modifiers |= modifier;
        }
    }
    let code = match keystroke.key.as_str() {
        "enter" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "backspace" => KeyCode::Backspace,
        "escape" => KeyCode::Escape,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "insert" => KeyCode::Insert,
        "delete" => KeyCode::Delete,
        "space" => KeyCode::Char(' '),
        "shift" | "control" | "alt" | "platform" | "function" | "capslock" => return None,
        key => match key.strip_prefix('f').and_then(|number| number.parse::<u8>().ok()) {
            Some(number) => KeyCode::F(number),
            None => {
                let mut characters = key.chars();
                match (characters.next(), characters.next()) {
                    (Some(character), None) => KeyCode::Char(character),
                    _ => return None,
                }
            }
        },
    };
    // GPUI names a character key by the character it gives on a US layout, as the table writes its keys, so a layout
    // of another script needs no character of its own here.
    Some(Press { code, modifiers, base_layout: None, repeat })
}

/// The keystroke GPUI would tell of for the library's key, to press a view's own key for it.
pub fn keystroke(key: Key) -> Option<Keystroke> {
    let named = match key.code() {
        KeyCode::Enter => "enter".to_owned(),
        KeyCode::Tab => "tab".to_owned(),
        KeyCode::Backspace => "backspace".to_owned(),
        KeyCode::Escape => "escape".to_owned(),
        KeyCode::Up => "up".to_owned(),
        KeyCode::Down => "down".to_owned(),
        KeyCode::Left => "left".to_owned(),
        KeyCode::Right => "right".to_owned(),
        KeyCode::Home => "home".to_owned(),
        KeyCode::End => "end".to_owned(),
        KeyCode::PageUp => "pageup".to_owned(),
        KeyCode::PageDown => "pagedown".to_owned(),
        KeyCode::Insert => "insert".to_owned(),
        KeyCode::Delete => "delete".to_owned(),
        KeyCode::Char(' ') => "space".to_owned(),
        KeyCode::Char(character) => character.to_string(),
        KeyCode::F(number) => format!("f{number}"),
        _ => return None,
    };
    let held = key.modifiers();
    let modifiers = gpui::Modifiers {
        control: held.contains(Modifiers::CTRL),
        alt: held.contains(Modifiers::ALT),
        shift: held.contains(Modifiers::SHIFT),
        platform: held.contains(Modifiers::SUPER),
        function: false,
    };
    Some(Keystroke { modifiers, key: named, key_char: None })
}

/// As [`press`], but a key that types a character is the character it types, with whatever Shift or the layout makes of
/// it, as a field of the app's own drawing takes it: Shift and 1 is `!`.
pub fn typed(keystroke: &Keystroke, repeat: bool) -> Option<Press> {
    let held = &keystroke.modifiers;
    let typed = keystroke.key_char.as_deref().filter(|_| !(held.control || held.alt || held.platform));
    let mut characters = typed.unwrap_or_default().chars();
    match (characters.next(), characters.next()) {
        (Some(character), None) if !character.is_control() => {
            Some(Press { code: KeyCode::Char(character), modifiers: Modifiers::NONE, base_layout: None, repeat })
        }
        _ => press(keystroke, repeat),
    }
}

/// The terminal encoder and Chromium use the same names for keys and separately need the text the key types.
pub struct KeyParts {
    pub code: String,
    pub text: String,
    pub unshifted: Option<char>,
}

pub fn key_parts(keystroke: &Keystroke) -> KeyParts {
    let key = keystroke.key.as_str();
    let single = {
        let mut characters = key.chars();
        match (characters.next(), characters.next()) {
            (Some(character), None) => Some(character),
            _ => None,
        }
    };
    let code = match key {
        "space" => "Space".to_owned(),
        "enter" => "Enter".to_owned(),
        "tab" => "Tab".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "escape" => "Escape".to_owned(),
        "up" => "ArrowUp".to_owned(),
        "down" => "ArrowDown".to_owned(),
        "left" => "ArrowLeft".to_owned(),
        "right" => "ArrowRight".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" => "PageUp".to_owned(),
        "pagedown" => "PageDown".to_owned(),
        "insert" => "Insert".to_owned(),
        "delete" => "Delete".to_owned(),
        _ => match single {
            Some(character) if character.is_ascii_alphabetic() => format!("Key{}", character.to_ascii_uppercase()),
            Some(character) if character.is_ascii_digit() => format!("Digit{character}"),
            _ => match key.strip_prefix('f').and_then(|number| number.parse::<u8>().ok()) {
                Some(number @ 1..=25) => format!("F{number}"),
                _ => String::new(),
            },
        },
    };
    let typed = match key {
        "space" => Some(" ".to_owned()),
        _ => keystroke.key_char.clone().or_else(|| single.map(String::from)),
    };
    let text = typed.filter(|text| !text.chars().any(char::is_control)).unwrap_or_default();
    let unshifted = match key {
        "space" => Some(' '),
        _ => single.map(|character| character.to_lowercase().next().unwrap_or(character)),
    };
    KeyParts { code, text, unshifted }
}
