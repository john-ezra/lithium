//! The keys that rewind act, and are named, only once the question has shown, its message chosen and unchanged, for
//! [`ARM_AFTER`], and only while the keys line has room to name them.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog::{self, ItemPicker};
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Context, Feature, Model};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::{self, KeysLine};
use lithium_client::data::{Action, ItemId};
use lithium_client::machine::ThreadAt;
use opentui::input::KeyEvent;
use opentui::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

/// T3 Code's question, but for the files a message attached, which do not return with its prompt here.
const TITLE: &str = "Edit from here?";
const SAID: &str = "Rewind chat to before this message. Your prompt returns to the composer. “Revert files too” \
                    also undoes your own edits.";

/// The one that reverts the files last, so that it gives way first.
const KEEP: Hint = Hint::own("ctrl+y", "revert and keep changes");
const REVERT: Hint = Hint::own("ctrl+w", "revert files too");

pub struct Rewind {
    picker: ItemPicker,
    worktree: bool,
    /// A new one for each showing: of another message, or at another size.
    armed: Rc<Cell<bool>>,
    showing: Option<(ItemId, (u16, u16))>,
}

impl Rewind {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        Self {
            picker: ItemPicker::new(app, TITLE, room, named, clicks),
            worktree: false,
            armed: Rc::default(),
            showing: None,
        }
    }

    fn keys_named(worktree: bool, acting: bool) -> Vec<Hint> {
        let rewinding = [Some(KEEP), worktree.then_some(REVERT)].into_iter().flatten().filter(|_| acting);
        let after = [Hint::own("esc", "cancel"), Hint::own("ctrl+c", "quit")];
        [Hint::own("↑↓", "message")].into_iter().chain(rewinding).chain(after).collect()
    }

    /// While the terminal is too short to draw the chosen message, or the wheel has moved it out of view, the keys do
    /// not act.
    fn draw_picker(&mut self, app: &App) {
        let (worktree, armed, showing) = (self.worktree, &mut self.armed, &mut self.showing);
        let reserved = Self::keys_named(worktree, true);
        self.picker.draw(app, SAID, &reserved, |picker, shown, size| {
            let message = picker.items.get(picker.cursor).filter(|_| shown.contains(&picker.cursor));
            let now = message.map(|(message, _)| (*message, size));
            if now != *showing {
                *showing = now;
                *armed = match now {
                    Some(_) => {
                        let (keys, room, line, named) =
                            (picker.keys.clone(), picker.room.clone(), picker.named.clone(), reserved.clone());
                        dialog::armed_after_then(app, move |cx| {
                            keys.set_text(line.asked(cx.app(), &named, usize::from(room.width())));
                        })
                    }
                    None => Rc::default(),
                };
            }
            picker.keys_line(app, &Self::keys_named(worktree, armed.get()))
        });
    }
}

impl Dialog for Rewind {
    fn view(&self) -> &View {
        &self.picker.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in Edit from here", self.picker.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Rewind)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        if let Some(thread) = around.thread() {
            let messages =
                thread.rewind_points().map(|item| (item.id, lithium_client::comments::typed(&item.text))).collect();
            self.worktree = thread.worktree;
            self.picker.show(thread.id, messages);
            self.draw_picker(app);
        }
    }

    fn hide(&mut self) {
        self.picker.view.visible(false);
        (self.armed, self.showing) = (Rc::default(), None);
    }

    /// So that its keys act only once it has shown for [`crate::conversation::ARM_AFTER`] again.
    fn shown_again(&mut self, _: &App) {
        (self.armed, self.showing) = (Rc::default(), None);
    }

    /// A key held down, where the terminal says so, is pressed once.
    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if key.matches("escape") || back {
            around.close();
            return DialogOutcome::Took;
        }
        if let Some(changed) = self.picker.move_cursor(key) {
            if changed {
                self.draw_picker(app);
            }
            return DialogOutcome::Took;
        }
        if !ItemPicker::is_repeat(key) && (key.matches("ctrl+y") || key.matches("ctrl+w")) {
            let files = key.matches("ctrl+w");
            let line = self.picker.keys_line(app, &Self::keys_named(self.worktree, self.armed.get()));
            if keys_line::plain(&line).contains(&(if files { REVERT } else { KEEP }).to_string())
                && let Some(thread) = self.picker.thread
                && let Some((message, prompt)) = self.picker.items.get(self.picker.cursor).cloned()
            {
                around.rewind(ThreadAt::new(around.on(), thread), message, files, prompt);
                around.close();
            }
        }
        DialogOutcome::Took
    }

    /// A click only marks; the keys rewind once it has shown so for [`crate::conversation::ARM_AFTER`].
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.picker.point(row)
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        self.draw_picker(app);
    }
}

impl Feature for Rewind {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        let Some(shown) = model.shown() else { return false };
        let allows = model.thread(shown).is_some_and(|thread| thread.allows(Action::Rewind));
        model.reachable() && allows && !model.rewinding(shown)
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        cx.cover(DialogKind::Rewind);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ARM_AFTER;
    use crate::testing::*;
    use lithium_client::link::Reconnected;
    use lithium_protocol::request;
    use lithium_protocol::{ClientMessage, Item, ItemKind, ItemState, Thread, ThreadEvent};

    fn two_turns() -> Thread {
        let mut thread = earlier();
        let item = |id: u64, kind: ItemKind, text: &str| Item {
            id: ItemId(id),
            kind,
            text: text.to_owned(),
            attachments: Vec::new(),
            state: ItemState::Complete,
            request: None,
            questions: None,
            todos: Vec::new(),
            send_id: None,
            started: None,
            ended: None,
            input: None,
        };
        thread.items.extend([
            item(2, ItemKind::UserMessage, "Second question"),
            item(3, ItemKind::AssistantText, "Second answer"),
        ]);
        thread.turns.push(ItemId(2));
        thread
    }

    #[test]
    fn ctrl_y_rewinds_to_before_the_newest_message_and_gives_its_text_back_to_the_box() {
        let (app, sent) = showing(100, 24, two_turns());
        app.press("alt+e");
        settled(&app);
        app.press("ctrl+y");
        let early =
            sent.borrow().iter().any(|message| matches!(message, ClientMessage::Rewind(request::Rewind { .. })));
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+y");
        settled(&app);
        app.proxy().send(event(ThreadEvent::Rewound { message: ItemId(2) })).unwrap();
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Rewind(_)), Ok(()))).unwrap();
        let rewound = settled(&app);

        assert!(!early, "ctrl+y rewound before the question had shown for long enough");
        let rewinds: Vec<_> = sent
            .borrow()
            .iter()
            .filter(|message| matches!(message, ClientMessage::Rewind(request::Rewind { .. })))
            .cloned()
            .collect();
        assert_eq!(
            rewinds,
            [ClientMessage::Rewind(request::Rewind { thread: THREAD, message: ItemId(2), files: false })]
        );
        assert!(rewound.contains("Earlier answer") && !rewound.contains("Second answer"), "{rewound}");
        assert!(rows(&rewound).iter().any(|row| row.contains("Second question")), "{rewound}");
    }

    #[test]
    fn a_rewind_the_link_dropped_before_it_was_answered_gives_its_text_back() {
        let (app, sent) = showing(100, 24, two_turns());
        app.press("alt+e");
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+y");
        settled(&app);
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        app.proxy().send(thread_given(earlier())).unwrap();
        settled(&app);
        app.press("enter");
        settled(&app);

        assert_eq!(besides_visits(&sent.borrow()).last(), Some(&message(THREAD, "Second question")));
    }

    /// The quiet fault is a thread followed for as long as the app runs once nothing holds it: here what is shown did
    /// not move, and the refusal that lets the thread go came as a response.
    #[test]
    fn a_thread_left_while_its_rewind_waits_is_let_go_once_the_rewind_is_refused() {
        let (app, sent) = showing(100, 24, two_turns());
        app.press("alt+e");
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+y");
        settled(&app);
        app.press("alt+n");
        settled(&app);
        let held = sent.borrow().contains(&leaving(THREAD));
        let refused = Err(lithium_protocol::Failure::refused("The thread is busy."));
        app.proxy().send(replying::<()>(|asked| matches!(asked, ClientMessage::Rewind(_)), refused)).unwrap();
        settled(&app);

        assert!(!held, "the thread was let go while its rewind waited");
        assert!(sent.borrow().contains(&leaving(THREAD)), "the thread is still followed");
    }
}
