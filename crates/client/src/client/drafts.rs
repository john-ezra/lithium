//! The boxes: what is typed for each thread and for the new one, with its files and comments, sending it, and editing a
//! message of the user's that waits. A command that changes a box returns nothing; what the box then holds, the edit
//! under way included, is read from the snapshot.

use super::snapshot::{Read, moved};
use super::{Client, Part, Snapshot, Ticket};
use crate::comments::Comment;
use crate::daemons::{Daemons, Shown};
use crate::machine::ThreadAt;
use crate::reopen::Typed;
use crate::unsent::{self, Draft, DraftOf, EditEnd, EditTakenUp, Reached};
use lithium_protocol::{ItemId, ThreadId, Upload};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// The commands, each as [`Daemons`]' own says.
impl Client {
    pub fn type_into(&self, of: DraftOf, text: String) {
        self.change(move |daemons| daemons.type_into(of, text));
    }

    /// Of a box whose field may be ahead of what the library tells it, as [`crate::message_box::typing::Typing`] says.
    /// The edit's number.
    pub(crate) fn type_ahead(&self, of: DraftOf, text: String, shows: u64) -> u64 {
        let number = self.typed.fetch_add(1, Ordering::Relaxed) + 1;
        self.change(move |daemons| daemons.type_ahead(of, unsent::Typed { text, number, shows }));
        number
    }

    pub fn put_back(&self, of: DraftOf, text: String) {
        self.change(move |daemons| daemons.put_back(of, text));
    }

    pub fn clear_draft(&self, of: DraftOf) {
        self.change(move |daemons| daemons.clear_draft(of));
    }

    pub fn attach_files(&self, of: DraftOf, files: Vec<Upload>) {
        self.change(move |daemons| daemons.attach_files(of, files));
    }

    /// Of a box whose field may be ahead of what the library tells it, as [`crate::message_box::typing::Typing`] says.
    /// The attachment's number among the field's edits.
    pub(crate) fn attach_ahead(&self, of: DraftOf, files: Vec<Upload>) -> u64 {
        let number = self.typed.fetch_add(1, Ordering::Relaxed) + 1;
        self.change(move |daemons| daemons.attach_ahead(of, files, number));
        number
    }

    pub fn remove_file(&self, of: DraftOf, index: usize) {
        self.change(move |daemons| daemons.remove_file(of, index));
    }

    pub fn remove_last_attachment(&self, of: DraftOf) {
        self.change(move |daemons| daemons.remove_last_attachment(of));
    }

    pub fn add_comment(&self, of: DraftOf, comment: Comment) {
        self.change(move |daemons| daemons.add_comment(of, comment));
    }

    pub fn remove_comment(&self, of: DraftOf, comment: Comment) {
        self.change(move |daemons| daemons.remove_comment(of, comment));
    }

    pub fn refer_to_thread(&self, of: DraftOf, thread: ThreadId, title: String) {
        self.change(move |daemons| daemons.refer_to_thread(of, thread, title));
    }

    /// Sends `text` as the user's message, joining `steer` if the turn still runs and its settings match.
    pub fn send(&self, at: ThreadAt, text: String, steer: Option<ItemId>) -> Ticket {
        self.ask(move |daemons| daemons.send_typed(at, text, steer))
    }

    /// Sends what the thread's box holds.
    pub fn send_draft(&self, at: ThreadAt, steer: Option<ItemId>) -> Ticket {
        self.ask(move |daemons| daemons.send_draft(at, steer))
    }

    /// Answered [`super::Outcome::Sent`] with the message's `send_id`. A refusal leaves `text` as the box's
    /// [`Snapshot::refused_action`], apart from what the box holds.
    pub fn send_command(&self, at: ThreadAt, text: String) -> Ticket {
        self.ask(move |daemons| daemons.send_command(at, text))
    }

    pub fn edit_next(&self, at: ThreadAt) {
        self.change(move |daemons| _ = daemons.edit_next(at));
    }

    /// A refusal, or a link down, puts the edit back in the box and is told as [`super::Notice::NotChanged`].
    pub fn end_edit(&self, at: ThreadAt, how: EditEnd) {
        self.change(move |daemons| _ = daemons.end_edit(at, how));
    }

    pub fn edit_gone(&self, at: ThreadAt) {
        self.change(move |daemons| _ = daemons.edit_gone(at));
    }

    /// What the user typed that no daemon has taken, for the app that takes this one's place after an update to take
    /// up. Waits for the library's thread to read it, and is empty where that thread has ended.
    pub fn typed(&self) -> Typed {
        self.wait_for(|daemons| Typed::of(daemons)).unwrap_or_default()
    }

    /// As the page shows a thread whose box held an edit begun before: what became of the edit. Waits for the
    /// library's thread, as the page says what came of it.
    pub fn take_up_edit(&self, at: ThreadAt) -> Option<EditTakenUp> {
        self.wait_for(move |daemons| daemons.take_up_edit(at)).flatten()
    }

    /// What `read` makes of what the library holds, once its thread has run it, and `None` where that thread has ended.
    fn wait_for<T: Send + 'static>(&self, read: impl FnOnce(&mut Daemons) -> T + Send + 'static) -> Option<T> {
        let (answer, answered) = std::sync::mpsc::sync_channel(1);
        self.change(move |daemons| _ = answer.send(read(daemons)));
        answered.recv().ok()
    }

    pub fn send_now(&self, at: ThreadAt) {
        self.change(move |daemons| _ = daemons.send_now(at));
    }
}

impl Snapshot {
    /// What the box holds: empty for a thread nothing is typed or kept for.
    pub fn draft(&self, of: DraftOf) -> Draft {
        self.drafts.drafts.get(&of).map(|draft| Draft::clone(draft)).unwrap_or_default()
    }

    pub(crate) fn reached(&self) -> Reached {
        self.drafts.reached
    }

    /// The words of a command the daemon refused, or that could not reach it, kept apart from what the box holds.
    pub fn refused_action(&self, of: DraftOf) -> Option<String> {
        self.drafts.refused.get(&of).cloned()
    }

    /// Whether anything the user typed has yet to be taken by a daemon, or sent every file of.
    pub fn has_input(&self) -> bool {
        self.drafts.has_input
    }
}

/// What is typed and sent that no daemon has taken.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Drafts {
    drafts: HashMap<DraftOf, Arc<Draft>>,
    refused: HashMap<DraftOf, String>,
    has_input: bool,
    reached: Reached,
}

/// Small, and compared by value: the drafts are shared, and refusals are few.
impl Read for Drafts {
    const PART: Part = Part::Drafts;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let unsent = daemons.unsent();
        let of = unsent.threads().map(DraftOf::Thread).chain([DraftOf::New]);
        let drafts: HashMap<DraftOf, Arc<Draft>> = of.map(|of| (of, unsent.draft(of))).collect();
        let refused = daemons.refused_actions().clone();
        moved(Self { drafts, refused, has_input: daemons.has_input(), reached: unsent.reached() }, before)
    }
}
