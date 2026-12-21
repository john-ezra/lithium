//! The keys of an app with a window of its own, where the table gives it other keys than a terminal's.

use lithium_client::keys::{Command, CommandPlace, Host, Key, KeyContext, KeyResolution, Keys, Press};

/// Ctrl+C quitting where the user meant to copy would close the window over a draft.
#[test]
fn a_window_leaves_copy_and_paste_to_its_text_and_quits_with_ctrl_q() {
    let keys = Keys::of(Host::Window, None);
    let pressed = |key| {
        let press = Press::of(Key::parse(key).expect("a key"));
        keys.pressed(&press, CommandPlace::Page, |_| Some(true), &KeyContext::default())
    };
    assert_eq!(pressed("ctrl+c"), KeyResolution::Unbound);
    assert_eq!(pressed("ctrl+v"), KeyResolution::Unbound);
    assert_eq!(pressed("ctrl+q"), KeyResolution::Runs(Command::Quit));
}
