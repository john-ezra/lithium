//! Where OpenTUI's keys meet the client library's: the commands, the keybindings file, and what a press runs are the
//! library's, in [`lithium_client::keys`], and this turns a key event into a press and a key into its event.

use lithium_client::keys::{Key, KeyCode, Modifiers, Press};
use opentui::input::{self, KeyEvent};
use opentui::prelude::{App, EditorAction, Textarea};

/// Stock terminals send a line feed (already a newline), enhanced keyboards can send Ctrl+J itself.
pub fn multiline(app: &App) -> Textarea {
    Textarea::new(app).bind("ctrl+j", EditorAction::Newline).bind("shift+enter", EditorAction::Newline)
}

pub fn press(event: &KeyEvent) -> Press {
    let mut modifiers = MODIFIERS
        .iter()
        .filter(|(theirs, _)| event.modifiers.contains(*theirs))
        .fold(Modifiers::NONE, |held, (_, ours)| held | *ours);
    if event.code == input::KeyCode::BackTab {
        modifiers |= Modifiers::SHIFT;
    }
    let repeat = event.kind == input::KeyEventKind::Repeat;
    Press { code: ours(event.code), modifiers, base_layout: event.base_layout, repeat }
}

/// The event of a press of the key.
pub fn event(key: Key) -> KeyEvent {
    let modifiers = MODIFIERS
        .iter()
        .filter(|(_, ours)| key.modifiers().contains(*ours))
        .fold(input::Modifiers::NONE, |held, (theirs, _)| held | *theirs);
    KeyEvent::new(theirs(key.code(), key.modifiers().contains(Modifiers::SHIFT)), modifiers)
}

/// The event of a press of the key a keybindings file would write as `name`.
pub fn key_named(name: &str) -> Option<KeyEvent> {
    Key::from_hint(name).map(event)
}

/// Every modifier but the lock keys, which change no key's meaning.
const MODIFIERS: [(input::Modifiers, Modifiers); 6] = [
    (input::Modifiers::SHIFT, Modifiers::SHIFT),
    (input::Modifiers::ALT, Modifiers::ALT),
    (input::Modifiers::CTRL, Modifiers::CTRL),
    (input::Modifiers::SUPER, Modifiers::SUPER),
    (input::Modifiers::HYPER, Modifiers::HYPER),
    (input::Modifiers::META, Modifiers::META),
];

fn ours(code: input::KeyCode) -> KeyCode {
    match code {
        input::KeyCode::Char(character) => KeyCode::Char(character),
        input::KeyCode::Enter => KeyCode::Enter,
        input::KeyCode::LineFeed => KeyCode::LineFeed,
        input::KeyCode::Tab | input::KeyCode::BackTab => KeyCode::Tab,
        input::KeyCode::Backspace => KeyCode::Backspace,
        input::KeyCode::Escape => KeyCode::Escape,
        input::KeyCode::Up => KeyCode::Up,
        input::KeyCode::Down => KeyCode::Down,
        input::KeyCode::Left => KeyCode::Left,
        input::KeyCode::Right => KeyCode::Right,
        input::KeyCode::Home => KeyCode::Home,
        input::KeyCode::End => KeyCode::End,
        input::KeyCode::PageUp => KeyCode::PageUp,
        input::KeyCode::PageDown => KeyCode::PageDown,
        input::KeyCode::Insert => KeyCode::Insert,
        input::KeyCode::Delete => KeyCode::Delete,
        input::KeyCode::F(number) => KeyCode::F(number),
        input::KeyCode::CapsLock => KeyCode::CapsLock,
        input::KeyCode::ScrollLock => KeyCode::ScrollLock,
        input::KeyCode::NumLock => KeyCode::NumLock,
        input::KeyCode::PrintScreen => KeyCode::PrintScreen,
        input::KeyCode::Pause => KeyCode::Pause,
        input::KeyCode::Menu => KeyCode::Menu,
        input::KeyCode::KeypadBegin => KeyCode::KeypadBegin,
        input::KeyCode::Other(number) => KeyCode::Other(number),
    }
}

/// OpenTUI's Shift and Tab is a key of its own.
fn theirs(code: KeyCode, shifted: bool) -> input::KeyCode {
    match code {
        KeyCode::Char(character) => input::KeyCode::Char(character),
        KeyCode::Enter => input::KeyCode::Enter,
        KeyCode::LineFeed => input::KeyCode::LineFeed,
        KeyCode::Tab if shifted => input::KeyCode::BackTab,
        KeyCode::Tab => input::KeyCode::Tab,
        KeyCode::Backspace => input::KeyCode::Backspace,
        KeyCode::Escape => input::KeyCode::Escape,
        KeyCode::Up => input::KeyCode::Up,
        KeyCode::Down => input::KeyCode::Down,
        KeyCode::Left => input::KeyCode::Left,
        KeyCode::Right => input::KeyCode::Right,
        KeyCode::Home => input::KeyCode::Home,
        KeyCode::End => input::KeyCode::End,
        KeyCode::PageUp => input::KeyCode::PageUp,
        KeyCode::PageDown => input::KeyCode::PageDown,
        KeyCode::Insert => input::KeyCode::Insert,
        KeyCode::Delete => input::KeyCode::Delete,
        KeyCode::F(number) => input::KeyCode::F(number),
        KeyCode::CapsLock => input::KeyCode::CapsLock,
        KeyCode::ScrollLock => input::KeyCode::ScrollLock,
        KeyCode::NumLock => input::KeyCode::NumLock,
        KeyCode::PrintScreen => input::KeyCode::PrintScreen,
        KeyCode::Pause => input::KeyCode::Pause,
        KeyCode::Menu => input::KeyCode::Menu,
        KeyCode::KeypadBegin => input::KeyCode::KeypadBegin,
        KeyCode::Other(number) => input::KeyCode::Other(number),
    }
}
