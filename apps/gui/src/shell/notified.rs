//! A notification the user chooses brings the app to the thread it tells of, as a click on the thread's row would.

use super::Shell;
use crate::notify;
use gpui::{Context, Window};

impl Shell {
    pub(super) fn open_chosen(window: &mut Window, cx: &mut Context<Self>) {
        let (shell, handle) = (cx.weak_entity(), window.window_handle());
        cx.on_system_notification_response(move |response, cx| {
            let Some(at) = notify::chosen(&response.tag, cx) else { return };
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                shell.update(cx, |shell, cx| shell.open(at, None, window, cx))
            });
        });
    }
}
