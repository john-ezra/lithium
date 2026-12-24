//! Where GPUI's keys meet the client library's. The commands, the keybindings file, and what a press runs are the
//! library's, in [`lithium_client::keys`]: the app keeps no list of keys of its own. This turns a GPUI keystroke into
//! the library's press, and holds the user's keybindings, read again as the window comes back to the front. The keys
//! are a window's: where the table gives a window other keys than a terminal, as Ctrl+C copying rather than quitting,
//! these are those.

use gpui::{App, Global, Keystroke};
use lithium_client::keys::{Host, KeyCode, Keys, Modifiers, Press};
use std::path::Path;
use std::rc::Rc;

pub use lithium_client::keys::{
    Answers, COMMANDS, Column, Command, CommandPlace, DialogKind, Hears, Hint, KeyContext, KeyResolution, Layer, Owner,
    PageLayer, PaneDirection, Routed, Shown, Stack, ThreadPane, can_review, entry_of, key_shown, returns_to_thread,
    route, works,
};

/// The owner that answers the command in the window: the table's, but the projects column for each command that
/// runs only in the list. Each of those acts on the row marked in the column, which only the column holds; the
/// terminal's screen hands that row to whichever feature the table names, as it does to Settings for a project's
/// defaults. A command the list's keys line only names beside the page's, as opening Settings, keeps the table's
/// owner: it needs no row, and must run from the page too.
pub fn owner_of(command: Command) -> Owner {
    let entry = entry_of(command);
    if entry.place_in(Host::Window) == CommandPlace::List { Owner::List } else { entry.owner }
}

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
