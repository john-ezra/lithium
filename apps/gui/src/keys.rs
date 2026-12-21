//! Where GPUI's keys meet the client library's. The commands, the keybindings file, and what a press runs are the
//! library's, in [`lithium_client::keys`]: the app keeps no list of keys of its own. This turns a GPUI keystroke into
//! the library's press, and holds the user's keybindings, read again as the window comes back to the front.

use gpui::{App, Global, Keystroke};
use lithium_client::keys::{KeyCode, Keys, Modifiers, Press};
use std::path::Path;

pub use lithium_client::keys::{
    COMMANDS, Command, CommandPlace, DialogKind, Hint, KeyContext, KeyResolution, Owner, PaneDirection, entry_of,
};

pub struct Bindings(pub Keys);

impl Global for Bindings {}

pub fn start(state: Option<&Path>, cx: &mut App) {
    cx.set_global(Bindings(state.map_or_else(Keys::defaults, Keys::in_state)));
}

/// The keybindings file may have changed while the app was in the back.
pub fn read_again(cx: &mut App) {
    cx.global_mut::<Bindings>().0.read_again();
}

pub fn bindings(cx: &App) -> &Keys {
    &cx.global::<Bindings>().0
}

/// The library's press of a GPUI keystroke. A key that types a character is that character, with Shift already part
/// of it, as the library wants it; a modifier pressed alone is no press.
pub fn press(keystroke: &Keystroke) -> Option<Press> {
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
    Some(Press { code, modifiers, base_layout: None })
}
