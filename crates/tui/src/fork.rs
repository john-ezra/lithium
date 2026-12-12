//! Where T3 Code offers "Fork from this response" on each reply, the keyboard chooses the reply here.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog::ItemPicker;
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model};
use crate::fit::shown_reason;
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Action, ThreadId};
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::{Response, ThreadResponse};
use opentui::input::KeyEvent;
use opentui::prelude::*;

const TITLE: &str = "Fork from a reply";
const SAID: &str = "Start a new thread that carries on the conversation through this reply's turn. This thread stays \
                    as it is.";
const KEYS: &[Hint] =
    &[Hint::own("↑↓", "reply"), Hint::own("enter", "fork"), Hint::own("esc", "cancel"), Hint::own("ctrl+c", "quit")];

pub struct Fork {
    picker: ItemPicker,
    /// Each fork asked for, with the thread it was asked from.
    asked: Vec<(Ticket, ThreadId)>,
}

impl Fork {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        Self { picker: ItemPicker::new(app, TITLE, room, named, clicks), asked: Vec::new() }
    }

    fn draw_picker(&mut self, app: &App) {
        self.picker.draw(app, SAID, KEYS, |picker, _, _| picker.keys_line(app, KEYS));
    }
}

impl Dialog for Fork {
    fn view(&self) -> &View {
        &self.picker.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in Fork from a reply", self.picker.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Fork)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        if let Some(thread) = around.thread() {
            let replies = if thread.allows(Action::Fork) {
                thread.fork_replies().map(|item| (item.id, item.text.clone())).collect()
            } else {
                Vec::new()
            };
            self.picker.show(thread.id, replies);
            self.draw_picker(app);
        }
    }

    /// The fork shows once the daemon answers, if the thread it was forked from still shows. A key held down, where
    /// the terminal says so, is pressed once.
    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if key.matches("escape") || back {
            return DialogOutcome::Close;
        }
        if let Some(changed) = self.picker.move_cursor(key) {
            if changed {
                self.draw_picker(app);
            }
            return DialogOutcome::Took;
        }
        if !ItemPicker::is_repeat(key)
            && key.matches("enter")
            && let Some(thread) = self.picker.thread
            && let Some(&(reply, _)) = self.picker.items.get(self.picker.cursor)
        {
            let at = ThreadAt::new(around.on(), thread);
            if around.reachable()
                && let Ok(ticket) = around.daemons().fork_thread(at, reply)
            {
                around.hear(ticket);
                self.asked.push((ticket, thread));
            }
            return DialogOutcome::Close;
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.picker.point(row)
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        self.draw_picker(app);
    }
}

impl Feature for Fork {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        let thread = model.shown().and_then(|shown| model.thread(shown));
        model.reachable() && thread.is_some_and(|thread| thread.allows(Action::Fork))
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        cx.cover(DialogKind::Fork);
    }

    /// As T3 Code goes to a fork only from the thread it was forked from.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(at) = self.asked.iter().position(|(asked, _)| *asked == ticket) else { return };
        let (_, from) = self.asked.remove(at);
        let refused = match answer {
            Answer::Response(Response::Thread(ThreadResponse::Opened(thread))) => {
                if cx.model().shown() == Some(ThreadAt::new(machine, from)) {
                    cx.show(ThreadAt::new(machine, thread));
                }
                return;
            }
            Answer::Response(Response::Refused(reason)) => reason,
            Answer::Response(_) => return,
            Answer::Dropped => DROPPED.to_owned(),
        };
        cx.note(format!("Cannot fork: {}", shown_reason(app, &refused)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{ClientMessage, ForkedFrom, Item, ItemId, ItemKind, Thread};

    fn two_turns() -> Thread {
        let mut thread = earlier();
        let item = |id: u64, kind: ItemKind, text: &str| Item {
            id: ItemId(id),
            kind,
            text: text.to_owned(),
            ..thread.items[0].clone()
        };
        thread.items.extend([
            item(2, ItemKind::UserMessage, "Second question"),
            item(3, ItemKind::AssistantText, "Second answer"),
        ]);
        thread.turns.push(ItemId(2));
        thread
    }

    #[test]
    fn the_reply_chosen_is_forked_from_and_the_fork_shows_once_the_daemon_answers() {
        let (app, sent) = showing(100, 24, two_turns());
        app.press("ctrl+alt+e");
        settled(&app);
        app.press("up");
        app.press("enter");
        settled(&app);
        let mut fork = earlier();
        fork.id = ThreadId(2);
        fork.forked_from = Some(ForkedFrom {
            thread: THREAD,
            turn: Some(ItemId(0)),
            title: "Earlier question fork".to_owned(),
            side_chat: false,
        });
        app.proxy().send(thread_given(fork)).unwrap();
        let shown = settled(&app);

        let forks: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Fork(request::Fork { thread, reply, .. }) => Some((*thread, *reply)),
                _ => None,
            })
            .collect();
        assert_eq!(forks, [(THREAD, ItemId(1))]);
        assert!(shown.contains("Earlier question fork"), "{shown}");
    }

    /// The answer goes back to the feature that asked, wherever the keys have gone since.
    #[test]
    fn a_refusal_that_comes_once_the_keys_have_gone_to_the_list_is_said_on_the_page() {
        let (app, _) = showing(100, 24, two_turns());
        app.press("ctrl+alt+e");
        settled(&app);
        app.press("up");
        app.press("enter");
        app.press("alt+l");
        settled(&app);
        app.proxy().send(refusing("no reply to fork from")).unwrap();
        settled(&app);
        app.press("escape");
        let shown = settled(&app);

        assert!(shown.contains("Cannot fork: no reply to fork from"), "{shown}");
    }
}
