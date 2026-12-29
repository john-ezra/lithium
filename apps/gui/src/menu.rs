//! The Mac's menu bar: the application menu, Edit and Window, and the keys macOS gives their items. Those keys are the
//! system's conventions and no commands of Lithium's, so they are not in the client library's table, which
//! [`crate::keys`] meets: each is bound here to the item it is written beside in the menu, and a press of one is the
//! menu's wherever the keys are, before the shell routes anything ([`takes`]). Edit's items are the text field's own
//! actions under the keys the toolkit already gives them, so macOS shows each only where what has the keys does it.
//! No other system has a menu bar, or these keys: the platform modifier there is the window manager's.

use gpui::{App, KeyBinding, Keystroke, Menu, MenuItem, OsAction, Window, actions};
use gpui_component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};

actions!(menu, [Quit, CloseWindow, Hide, HideOthers, ShowAll, Minimize, Zoom]);

/// The keys of the menu's own items, which macOS writes beside each.
fn keys() -> [KeyBinding; 5] {
    [
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]
}

/// Puts the menu bar up. After the toolkit has bound its keys, which Edit's items show.
pub fn start(cx: &mut App) {
    cx.bind_keys(keys());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| in_window(cx, |window, _| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_window(cx, |window, _| window.zoom_window()));
    cx.set_menus([
        Menu::new("Lithium").items([
            MenuItem::action("Hide Lithium", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Lithium", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
    ]);
}

/// Quit and Close Window end the app as `end` does: one window is the app, so closing it ends the app.
pub fn ends_by(end: impl Fn(&mut Window, &mut App) + Clone + 'static, cx: &mut App) {
    let quit = end.clone();
    cx.on_action(move |_: &Quit, cx| in_window(cx, quit.clone()));
    cx.on_action(move |_: &CloseWindow, cx| in_window(cx, end.clone()));
}

/// Whether the press is the key of one of the menu's own items.
pub fn takes(keystroke: &Keystroke) -> bool {
    let pressed = std::slice::from_ref(keystroke);
    keystroke.modifiers.platform && keys().iter().any(|key| key.match_keystrokes(pressed) == Some(false))
}

/// In the app's one window, once GPUI has let go of it: an action chosen with the window in front is told of while
/// GPUI holds the window, and one chosen with it put away is told of with no window in front at all.
fn in_window(cx: &mut App, act: impl FnOnce(&mut Window, &mut App) + 'static) {
    cx.defer(move |cx| {
        if let Some(window) = cx.windows().first() {
            _ = window.update(cx, |_, window, cx| act(window, cx));
        }
    });
}
