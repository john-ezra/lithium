//! The user's editor run in the terminal, which it has until it ends. Which program, how it is given the file, and what
//! is said of how it ended are the client library's, in [`lithium_client::opener`].

use lithium_client::opener::{editing, editor, failure};
use opentui::prelude::*;
use std::path::PathBuf;

pub use lithium_client::opener::browse;

/// Why an editor the user chose did not run as asked, for the screen to say.
pub struct EditorFailure(pub String);

/// The file an editor had, once it ends however it ends, since it may have written the file before it failed.
pub struct EditorExited(pub PathBuf);

/// In the user's editor, at the line, counted from one.
pub fn edit(app: &App, path: PathBuf, line: u32) {
    app.release_terminal(move |cx| {
        let editor = editor();
        let ran = editing(&editor, line, &path).status();
        let _ = cx.app().proxy().send(EditorExited(path));
        if let Some(failed) = failure(&editor, ran) {
            let _ = cx.app().proxy().send(EditorFailure(failed));
        }
    });
}
