//! A file opened in an editor, as the client library opens one from a window, which has no terminal to lend the editor
//! the terminal interface runs: which program, how it is given the file and line, and what is said where it did not
//! open are [`lithium_client::opener::edit_apart`]'s. What it starts runs apart from the app, which waits for it on a
//! thread of its own and leaves no process behind.

use crate::feature::{Ask, Word};
use crate::shown::Showing;
use futures::channel::oneshot;
use gpui::{Context, EventEmitter};
use lithium_client::conversation::links::local;
use lithium_client::machine::Machine;
use lithium_client::opener::{ELSEWHERE, edit_apart};
use lithium_client::panes::FileId;
use std::future::Future;
use std::path::PathBuf;

/// The file in an editor, at the line, counted from one, where it is on this machine, which an editor here can reach;
/// elsewhere it is said that it is not. Once what opened it ends, every pane showing the file reads it again, since the
/// editor may have written it, and a note says why where it did not open as asked.
pub fn edit<V: EventEmitter<Ask>>(file: FileId, line: u32, cx: &mut Context<V>) {
    if file.machine(Showing::global(cx).machine()) != Machine::HERE {
        cx.emit(Ask::Remark(ELSEWHERE.into()));
        return;
    }
    let path = local(&file.path());
    let ended = edit_here(path.clone(), Some(line));
    cx.spawn(async move |view, cx| {
        let failed = ended.await;
        let _ = view.update(cx, |_, cx| {
            cx.emit(Ask::Say(Word::Edited(path)));
            if let Some(failed) = failed {
                cx.emit(Ask::Note(failed));
            }
        });
    })
    .detach();
}

/// Opens the file of this machine in an editor, at the line where one is given, and comes to why it did not open as
/// asked, where it did not, once what opened it ends.
pub fn edit_here(path: PathBuf, line: Option<u32>) -> impl Future<Output = Option<String>> {
    let (ended, ends) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = ended.send(edit_apart(&path, line));
    });
    async move { ends.await.ok().flatten() }
}
