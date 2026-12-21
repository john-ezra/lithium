//! The user's own editor, run for a file a thread names, as the terminal interface runs it. Which program, how it is
//! given the file, and what is said of how it ended are the client library's, in [`lithium_client::opener`]. A window
//! has no terminal to lend it, so the editor runs apart from the app, which waits for it on a thread of its own and
//! leaves no process behind.

use crate::feature::{Ask, Word};
use crate::shown::Showing;
use futures::channel::oneshot;
use gpui::{Context, EventEmitter};
use lithium_client::conversation::links::local;
use lithium_client::machine::Machine;
use lithium_client::opener::{ELSEWHERE, editing, editor, failure};
use lithium_client::panes::FileId;
use std::process::Stdio;

/// The file in the user's editor, at the line, counted from one, where it is on this machine, which the editor here
/// can reach; else a note says why not. Once the editor ends, however it ends, every pane showing the file reads it
/// again, since it may have written the file, and a note says why where it did not run as asked.
pub fn edit<V: EventEmitter<Ask>>(file: FileId, line: u32, cx: &mut Context<V>) {
    if file.machine(Showing::global(cx).machine()) != Machine::HERE {
        cx.emit(Ask::Note(ELSEWHERE.to_owned()));
        return;
    }
    let (path, editor) = (local(&file.path()), editor());
    let (ended, ends) = oneshot::channel();
    let mut command = editing(&editor, line, &path);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    std::thread::spawn(move || {
        let ran = command.status();
        let _ = ended.send(failure(&editor, ran));
    });
    cx.spawn(async move |view, cx| {
        let Ok(failed) = ends.await else { return };
        let _ = view.update(cx, |_, cx| {
            cx.emit(Ask::Say(Word::Edited(path)));
            if let Some(failed) = failed {
                cx.emit(Ask::Note(failed));
            }
        });
    })
    .detach();
}
