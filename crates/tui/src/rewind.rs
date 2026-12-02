//! T3 Code's "Edit from here", which ctrl+e shows as a dialog while no turn runs: the user's messages that opened its
//! turns, the newest chosen, and T3 Code's question of what rewinding to before the one chosen does. Ctrl+Y rewinds the
//! conversation and keeps the files, T3 Code's "Revert and keep changes", and ctrl+w, for a thread in a worktree the
//! daemon made, as T3 Code offers it only there, reverts the files too; each acts, and is named, once the question has
//! shown, its message chosen and unchanged, for [`ARM_AFTER`], as the list's question to delete does, and acts only
//! while the keys line has room to name it, which leaves ctrl+w off first.

use crate::click::{Clicked, Clicks, Pointed};
use crate::conversation::ARM_AFTER;
use crate::dialog;
use crate::fit::{cut_end, one_line, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::{self, KeysLine};
use crate::window::Window;
use lithium_protocol::{ItemId, ItemKind, Thread, ThreadId};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// What T3 Code's question says, but that the files a message attached do not return with its prompt here.
const TITLE: &str = "Edit from here?";
const SAID: &str = "Rewind chat to before this message. Your prompt returns to the composer. “Revert files too” \
                    also undoes your own edits.";

/// The keys that rewind, as the keys line names them, the one that reverts the files last, so that it gives way first.
const KEEP: Hint = Hint::own("ctrl+y", "revert and keep changes");
const REVERT: Hint = Hint::own("ctrl+w", "revert files too");

/// What the user chose in the view.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    /// Rewind the thread to before the message, with its files too or not, its prompt going back to the box.
    Rewind {
        thread: ThreadId,
        message: ItemId,
        files: bool,
        prompt: String,
    },
    Back,
}

pub struct Rewind {
    pub view: View,
    title: Text,
    said: Text,
    rows: View,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    thread: Option<ThreadId>,
    /// The messages that may be rewound to before, oldest first, by their item and their text.
    messages: Vec<(ItemId, String)>,
    /// The message chosen.
    cursor: usize,
    /// Which of the messages show.
    window: Window<usize>,
    /// Whether the thread is in a worktree the daemon made, where the files may be reverted too.
    worktree: bool,
    /// Whether the question, as it shows now, has shown for long enough that its keys act; a new one for each showing:
    /// of another message, or at another size.
    armed: Rc<Cell<bool>>,
    showing: Option<(ItemId, (u16, u16))>,
    /// Where it draws.
    room: Room,
}

impl Rewind {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, TITLE).wrap(WrapMode::None);
        let said = Text::new(app, "").padding_x(1).wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden).padding_edge(Edge::Top, 1);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &View::new(app).column().child(&said).child(&rows), &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        let armed = Rc::default();
        let messages = Vec::new();
        Self {
            view,
            title,
            said,
            rows,
            keys,
            named,
            thread: None,
            messages,
            cursor: 0,
            window,
            worktree: false,
            armed,
            showing: None,
            room: room.clone(),
        }
    }

    /// The messages of `thread` the conversation may be rewound to before: the user's own that opened a turn, not the
    /// daemon's word of ended tasks, nor a child thread's task from its parent.
    pub fn messages(thread: &Thread) -> Vec<(ItemId, String)> {
        let task = thread.delegated_from.as_ref().and_then(|_| thread.items.first()).map(|first| first.id);
        let users = |item: &&lithium_protocol::Item| {
            item.kind == ItemKind::UserMessage && Some(item.id) != task && thread.woken_by(item.id).next().is_none()
        };
        let opened = |item: &&lithium_protocol::Item| thread.turns.contains(&item.id);
        thread.items.iter().filter(users).filter(opened).map(|item| (item.id, item.text.clone())).collect()
    }

    /// Shows the question for `thread`, the newest of its messages chosen.
    pub fn show(&mut self, app: &App, thread: &Thread) {
        self.thread = Some(thread.id);
        self.messages = Self::messages(thread);
        self.cursor = self.messages.len().saturating_sub(1);
        self.worktree = thread.worktree;
        self.view.visible(true);
        self.draw(app);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
        (self.armed, self.showing) = (Rc::default(), None);
    }

    /// Acts on `key`, and says what the user chose by it, if anything. A key held down, where the terminal says so, is
    /// pressed once.
    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<Chosen> {
        let last = self.messages.len().saturating_sub(1);
        let moved = match () {
            () if key.matches("escape") || back => return Some(Chosen::Back),
            () if key.matches("up") => self.cursor.saturating_sub(1),
            () if key.matches("down") => (self.cursor + 1).min(last),
            () if key.kind == KeyEventKind::Repeat => return None,
            () if key.matches("ctrl+y") || key.matches("ctrl+w") => {
                let files = key.matches("ctrl+w");
                if !keys_line::plain(&self.keys_line(app)).contains(&(if files { REVERT } else { KEEP }).to_string()) {
                    return None;
                }
                let (thread, (message, prompt)) = (self.thread?, self.messages.get(self.cursor)?.clone());
                return Some(Chosen::Rewind { thread, message, files, prompt });
            }
            () => return None,
        };
        if moved != self.cursor {
            self.cursor = moved;
            self.draw(app);
        }
        None
    }

    /// Puts the mark on `row`, if it is one of the messages drawn, as a click on it does, and no more: the keys that
    /// rewind to before it say which way, and act once it has shown so for [`ARM_AFTER`].
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.cursor = self.window.pointed(row)?;
        Some(Pointed::Marked)
    }

    /// Draws the question as it stands, its keys acting once its message chosen has been in sight for
    /// [`ARM_AFTER`]: while the terminal is too short to draw it, or the wheel has moved it out of view, they do not
    /// act at all.
    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::dress(app, &self.title, None, &self.keys);
        self.said.fg(theme.muted);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let said = wrapped(app, SAID, inside);
        // The keys take the rows they would once they act, so that the messages do not move when they do.
        let keys = keys_line::lines(app, &self.keys_named(true), usize::from(width), usize::MAX).len();
        let room = usize::from(height).saturating_sub(2 + keys + said.len());
        let shown = self.window.show_with(self.messages.len(), room, self.cursor);
        let message = self.messages.get(self.cursor).filter(|_| shown.contains(&self.cursor));
        let showing = message.map(|(message, _)| (*message, (width, height)));
        if showing != self.showing {
            self.showing = showing;
            match showing {
                Some(_) => self.arm(app),
                None => self.armed = Rc::default(),
            }
        }
        self.said.set_text(said.join("\n")).height(u16::try_from(said.len()).unwrap_or(u16::MAX));
        self.keys.set_text(self.keys_line(app));
        self.rows.clear();
        for (at, (_, text)) in self.messages.iter().enumerate().skip(shown.start).take(shown.len()) {
            let chosen = at == self.cursor;
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            self.window.row(&view, at);
            if chosen {
                view.bg(theme.highlight_bg);
            }
            let line = format!("{}{}", if chosen { "› " } else { "  " }, one_line(app, text));
            view.add(&Text::new(app, cut_end(app, &line, inside)).wrap(WrapMode::None));
            self.rows.add(&view);
        }
    }

    /// Takes it that the question shows again, having been covered, so that its keys act only once it has shown for
    /// [`ARM_AFTER`] again, as on any showing.
    pub fn shown_again(&mut self) {
        (self.armed, self.showing) = (Rc::default(), None);
    }

    /// The keys the view names, the ones that rewind only once they act.
    fn keys_named(&self, acting: bool) -> Vec<Hint> {
        let rewinding = [Some(KEEP), self.worktree.then_some(REVERT)];
        let rewinding = rewinding.into_iter().flatten().filter(|_| acting);
        let after = [Hint::own("esc", "cancel"), Hint::own("ctrl+c", "quit")];
        [Hint::own("↑↓", "message")].into_iter().chain(rewinding).chain(after).collect()
    }

    /// The keys line as it is drawn now, each key that rewinds on it only once it acts and while it fits.
    fn keys_line(&self, app: &App) -> Vec<Span<'static>> {
        self.named.asked(app, &self.keys_named(self.armed.get()), usize::from(self.room.width()))
    }

    /// Has the keys that rewind act, and be named, once what shows now has shown for [`ARM_AFTER`].
    fn arm(&mut self, app: &App) {
        self.armed = Rc::default();
        let (armed, keys, named) = (Rc::downgrade(&self.armed), self.keys.clone(), self.keys_named(true));
        let (room, line) = (self.room.clone(), self.named.clone());
        app.set_timeout(ARM_AFTER, move |cx| {
            if let Some(armed) = Weak::upgrade(&armed) {
                armed.set(true);
                keys.set_text(line.asked(cx.app(), &named, usize::from(room.width())));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Reconnected;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage, Item, ItemState, ThreadEvent};

    /// [`earlier`] with a second exchange after the first, its message the item 2.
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

    /// Ctrl+E, then Ctrl+Y once the question has shown for its half second, rewinds the thread to before its newest
    /// message, keeping its files, and once the thread is rewound the message's text is back in the box.
    #[test]
    fn ctrl_y_rewinds_to_before_the_newest_message_and_gives_its_text_back_to_the_box() {
        let (app, sent) = showing(100, 24, two_turns());
        app.press("ctrl+e");
        settled(&app);
        app.press("ctrl+y");
        let early = sent.borrow().iter().any(|message| matches!(message, ClientMessage::Rewind { .. }));
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+y");
        settled(&app);
        app.proxy().send(event(ThreadEvent::Rewound { message: ItemId(2) })).unwrap();
        let rewound = settled(&app);

        assert!(!early, "ctrl+y rewound before the question had shown for long enough");
        let rewinds: Vec<_> =
            sent.borrow().iter().filter(|message| matches!(message, ClientMessage::Rewind { .. })).cloned().collect();
        assert_eq!(rewinds, [ClientMessage::Rewind { thread: THREAD, message: ItemId(2), files: false }]);
        assert!(rewound.contains("Earlier answer") && !rewound.contains("Second answer"), "{rewound}");
        assert!(rows(&rewound).iter().any(|row| row.contains("Second question")), "{rewound}");
    }

    /// A rewind the daemon finished while the link was down, so that its word of it never came, is taken as done once
    /// the thread, opened again, shows it so: the message's text is back in the box, and the thread sends it.
    #[test]
    fn a_rewind_done_while_the_link_was_down_gives_its_text_back_once_the_thread_shows_it() {
        let (app, sent) = showing(100, 24, two_turns());
        app.press("ctrl+e");
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+y");
        settled(&app);
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        settled(&app);
        app.press("enter");
        settled(&app);

        assert_eq!(besides_visits(&sent.borrow()).last(), Some(&message(THREAD, "Second question")));
    }
}
