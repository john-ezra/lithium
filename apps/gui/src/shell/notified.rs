//! A notification the user chooses brings the app to the thread it tells of, as a click on the thread's row would.

use super::Shell;
use crate::notify;
use gpui::{Context, Window};

impl Shell {
    pub(super) fn open_chosen(window: &mut Window, cx: &mut Context<Self>) {
        let (shell, handle) = (cx.weak_entity(), window.window_handle());
        notify::listen(cx, move |at, cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                shell.update(cx, |shell, cx| shell.open(at, None, window, cx))
            });
        });
    }
}
