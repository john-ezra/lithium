//! The chats on screen, each on a page of its own: the main one, and each side chat in its pane. What the screen does
//! for a page's message box, notes, and draft it does here for whichever of them, so that a side chat's page does as
//! the main one does.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Chat {
    /// The thread shown's, or the new thread's.
    Main,
    Side(ThreadAt),
}

impl Chat {
    pub(super) fn pane(self) -> Pane {
        match self {
            Self::Main => Pane::Thread,
            Self::Side(id) => Pane::Companion(Companion::Child(id)),
        }
    }
}

/// The dialogs that act on a conversation, and so on the chat with the keys, rather than on the workspace it is in.
fn of_a_chat(kind: DialogKind) -> bool {
    matches!(kind, DialogKind::Rewind | DialogKind::Fork | DialogKind::Goal | DialogKind::Rename)
}

impl Screen {
    pub(super) fn chats(&self) -> Vec<Chat> {
        std::iter::once(Chat::Main).chain(self.companions.side_chats().map(|(id, _)| Chat::Side(id))).collect()
    }

    /// The side chat's page goes with its pane, and what is said of it then is said on the main one's.
    pub(super) fn page_of(&self, chat: Chat) -> &Page {
        match chat {
            Chat::Side(id) => self.companions.side_chat(id).unwrap_or(&self.page),
            Chat::Main => &self.page,
        }
    }

    pub(super) fn page_of_mut(&mut self, chat: Chat) -> &mut Page {
        match chat {
            Chat::Side(id) => self.companions.side_chat_mut(id).unwrap_or(&mut self.page),
            Chat::Main => &mut self.page,
        }
    }

    /// `None` for a new thread's.
    pub(super) fn thread_of(&self, chat: Chat) -> Option<ThreadAt> {
        match chat {
            Chat::Main => self.shown_id(),
            Chat::Side(id) => Some(id),
        }
    }

    pub(super) fn model_of(&self, chat: Chat) -> Model<'_> {
        match chat {
            Chat::Main => self.model(),
            Chat::Side(id) => self.model().for_thread(id),
        }
    }

    pub(super) fn draft_of(&self, chat: Chat) -> DraftOf {
        self.thread_of(chat).map_or(DraftOf::New, DraftOf::Thread)
    }

    /// The chat whose box holds the draft, where it is on screen.
    pub(super) fn chat_writing(&self, of: DraftOf) -> Option<Chat> {
        self.chats().into_iter().find(|chat| self.draft_of(*chat) == of)
    }

    pub(super) fn chat_with_keys(&self) -> Option<Chat> {
        let keys = self.stack().pane()?;
        self.chats().into_iter().find(|chat| chat.pane() == keys)
    }

    /// The chat a command of a conversation acts on, whatever covers the panes: the side chat whose pane the panes give
    /// the keys to, and else the main one.
    pub(super) fn chat_acted_on(&self) -> Chat {
        let keys = self.panes.keys();
        self.chats().into_iter().find(|chat| chat.pane() == keys).unwrap_or(Chat::Main)
    }

    pub(super) fn chat_under(&self, dialog: DialogKind) -> Chat {
        if of_a_chat(dialog) { self.chat_acted_on() } else { Chat::Main }
    }

    /// The chat a feature acts on, on whose page is said what the feature says.
    pub(super) fn chat_of(&self, feature: &Instance) -> Chat {
        match feature {
            Instance::Pane(opened) => match opened.companion {
                Companion::Child(id) if self.companions.side_chat(id).is_some() => Chat::Side(id),
                _ => Chat::Main,
            },
            Instance::Dialog(kind) => self.chat_under(*kind),
            Instance::Conversation(_) | Instance::List | Instance::MessageBox => Chat::Main,
        }
    }

    pub(super) fn mark_chat(&mut self, app: &App, chat: Chat) {
        match chat {
            Chat::Main => self.marks.page(app),
            Chat::Side(id) => self.marks.pane(app, Companion::Child(id)),
        }
    }

    /// Lends the chat's page its surroundings, then carries out what each of its features asked as that feature's.
    /// `None` where the side chat's pane has closed.
    pub(super) fn page_acts<R>(
        &mut self,
        app: &App,
        chat: Chat,
        act: impl FnOnce(&mut Page, &mut Around) -> R,
    ) -> Option<R> {
        if let Chat::Side(id) = chat {
            return self.lend_panes(app, |companions, around| companions.page_acts(id, around, act)).0;
        }
        let conversation =
            self.page_conversation().map(|conversation| Instance::Conversation(Rc::downgrade(&conversation)));
        let (shown, standing, alone) = (self.shown_id(), self.standing(), self.alone());
        let has_keys = self.stack().pane() == Some(Pane::Thread);
        let mut lent = Lent::new(&mut self.daemons, self.on, shown, has_keys, alone, &*self.now).standing(standing);
        let mut around = Around::new(&mut lent);
        let acted = act(&mut self.page, &mut around);
        for (part, asks) in around.done() {
            let by = match part {
                Part::Conversation => conversation.clone(),
                Part::MessageBox => Some(Instance::MessageBox),
            };
            if let Some(by) = by {
                self.carry_out(app, &by, asks);
            }
        }
        Some(acted)
    }

    /// The chat's box tells the screen of what is typed, pasted, and sent in it.
    pub(super) fn listen_to_box(&self, chat: Chat) {
        let message = self.page_of(chat).message_box.message.clone();
        let told = |tell: fn(&mut Screen, &App, Chat)| {
            let screen = self.this.clone();
            move |app: &App| {
                if let Some(screen) = screen.upgrade() {
                    tell(&mut screen.borrow_mut(), app, chat);
                }
            }
        };
        message.on_change({
            let typed = told(|screen, app, chat| {
                screen.page_acts(app, chat, |page, around| page.typed(true, around));
                screen.mark_chat(app, chat);
            });
            move |cx, _| typed(cx.app())
        });
        message.on_cursor_change({
            let moved = told(Self::follow_box);
            move |cx, _, _| moved(cx.app())
        });
        message.on_submit({
            let sent = told(|screen, app, chat| {
                screen.page_acts(app, chat, |page, around| page.send(SendMode::Steering, around));
                screen.mark_chat(app, chat);
            });
            move |cx, _| sent(cx.app())
        });
        // Before the editor types a paste, the box can take it as an attachment.
        let screen = self.this.clone();
        message.on_paste(move |cx, text| {
            let Some(screen) = screen.upgrade() else { return };
            let mut screen = screen.borrow_mut();
            screen.flush_pending(cx.app());
            screen.guide.dismiss(cx.app());
            if screen.held() || screen.paste(cx.app(), chat, text) {
                cx.prevent_default();
                cx.stop_propagation();
            }
        });
    }

    fn paste(&mut self, app: &App, chat: Chat, text: &str) -> bool {
        let of = self.draft_of(chat);
        let draft = self.daemons.unsent().draft(of);
        if draft.edit.is_some() {
            return false;
        }
        // A terminal's paste carries only text, so with an image on the clipboard some send an empty paste.
        if text.is_empty() {
            attach::clip(app, of);
            return true;
        }
        let files = match attach::pasted(text, &draft.files, self.home.as_deref()) {
            PasteOutcome::Text => return false,
            PasteOutcome::Files(files) => Ok(files),
            PasteOutcome::Long(file) => Ok(vec![file]),
            PasteOutcome::Refused(why) => Err(why),
        };
        drop(draft);
        self.attach(app, chat, files);
        true
    }

    /// A terminal pastes the files dropped on it to whatever has the keys. A column types nothing, so the files go to
    /// the box of the chat the user is in, which takes the keys, where that box is in sight and the list asks nothing.
    pub(super) fn dropped_on_column(&mut self, app: &App, text: &str) {
        let chat = self.chat_acted_on();
        if !self.page_shows() || self.list.asks_the_user() || !self.page_of(chat).message_box.in_sight() {
            return;
        }
        let draft = self.daemons.unsent().draft(self.draft_of(chat));
        if draft.edit.is_some() {
            return;
        }
        let Some(files) = attach::dropped(text, &draft.files, self.home.as_deref()) else { return };
        drop(draft);
        self.attach(app, chat, files);
        self.panes.current.give(chat.pane());
        self.reveal(app);
    }

    /// The files go with the chat's draft, and each image among them is placed in its text where the cursor is, by the
    /// number it has among the draft's images now that it is the last of them.
    pub(super) fn attach(&mut self, app: &App, chat: Chat, files: Result<Vec<Upload>, String>) {
        match files {
            Ok(files) => {
                let of = self.draft_of(chat);
                let held = self.daemons.unsent().draft(of).images();
                self.daemons.attach_files(of, files);
                let images = self.daemons.unsent().draft(of).images();
                if self.page_of(chat).message_box.place(held + 1..=images) {
                    self.page_acts(app, chat, |page, around| page.typed(false, around));
                }
            }
            Err(why) => self.page_of_mut(chat).note(why),
        }
        self.mark_chat(app, chat);
    }

    pub(super) fn follow_box(&mut self, app: &App, chat: Chat) {
        self.page_acts(app, chat, |page, around| page.follow_menu(false, around));
        self.mark_chat(app, chat);
    }

    pub(super) fn clear_command(&mut self, app: &App, chat: Chat) {
        self.daemons.type_into(self.draft_of(chat), String::new());
        self.page_of(chat).message_box.message.set_text("");
        self.follow_box(app, chat);
    }

    /// The chat's conversation marks the waiting message its draft edits, if any.
    pub(super) fn mark_editing(&mut self, app: &App, chat: Chat) {
        let on = self.thread_of(chat).map_or(self.on, |id| id.machine);
        self.page_of(chat).mark_editing(app, self.daemons.unsent(), on);
    }

    /// The edit of a waiting message the chat's box held as it left the screen goes on, or ends, as it shows again.
    pub(super) fn take_up_edit(&mut self, app: &App, chat: Chat) {
        let Some(id) = self.thread_of(chat) else { return };
        match self.daemons.take_up_edit(id) {
            Some(EditTakenUp::Editing(_)) => self.mark_editing(app, chat),
            Some(EditTakenUp::InBox) => self.page_of_mut(chat).note(EDIT_IN_BOX.to_owned()),
            Some(EditTakenUp::Ended) | None => {}
        }
    }

    /// Each box on screen shows what the library holds of its draft where that moved since the screen last looked:
    /// what the library put back, or took once the thread took it. What the user types goes to the draft as it is
    /// typed, so that it never moves the draft from what the box shows.
    pub(super) fn show_drafts(&mut self, app: &App) {
        let held = |of: DraftOf| (of, self.daemons.unsent().draft(of).shown());
        let shown: HashMap<DraftOf, String> = self.chats().into_iter().map(|chat| held(self.draft_of(chat))).collect();
        // A box not yet looked at is set to what the library holds, which may have moved since the box was made.
        for (of, draft) in &shown {
            if self.drafts_shown.get(of).is_none_or(|before| before != draft) {
                self.show_draft(app, *of);
            }
        }
        self.drafts_shown = shown;
    }

    /// The box on screen that holds what is typed for `of` shows what the library holds of it.
    pub(super) fn show_draft(&mut self, app: &App, of: DraftOf) {
        let Some(chat) = self.chat_writing(of) else { return };
        let text = self.daemons.unsent().draft(of).shown();
        let message = &self.page_of(chat).message_box.message;
        if message.text() != text {
            message.set_text(text);
            self.follow_box(app, chat);
        }
    }

    pub(super) fn show_page_draft(&mut self, app: &App) {
        self.show_draft(app, self.draft_of(Chat::Main));
    }

    /// Said on the page of the thread's chat, or once it is next on screen.
    pub(super) fn tell(&mut self, app: &App, id: ThreadAt, said: &str) {
        match self.chat_writing(DraftOf::Thread(id)) {
            Some(chat) => self.note_on(app, chat, said.to_owned()),
            None => self.page.message_box.park_note(id, said),
        }
    }

    pub(super) fn note_on(&mut self, app: &App, chat: Chat, note: impl Into<Note>) {
        self.page_of_mut(chat).note(note);
        self.mark_chat(app, chat);
    }

    /// Said on the main chat's page.
    pub(super) fn note(&mut self, note: impl Into<Note>) {
        self.page.note(note);
    }

    pub(super) fn clear_notes(&mut self, chat: Chat) {
        self.page_of_mut(chat).notes.clear();
    }

    /// As the main page's is as it comes to show a thread, a side chat's page made for it takes up what is kept for the
    /// thread: what was typed for it, an edit of a waiting message, and what has yet to be said of it.
    pub(super) fn begin_side_chat(&mut self, app: &App, id: ThreadAt) {
        let chat = Chat::Side(id);
        self.listen_to_box(chat);
        self.page_of_mut(chat).notes = self.page.message_box.take_notes(id);
        self.take_up_edit(app, chat);
        self.show_draft(app, DraftOf::Thread(id));
        if self.stack().companion() == Some(Companion::Child(id)) {
            app.blur();
            self.page_of(chat).focus();
        }
    }

    /// Kept for the page that next shows the side chat, as the main page's are for a thread it leaves.
    pub(super) fn end_side_chat(&mut self, id: ThreadAt) {
        if let Some(page) = self.companions.side_chat_mut(id) {
            let notes = mem::take(&mut page.notes);
            self.page.message_box.park_notes(id, notes);
        }
    }
}
