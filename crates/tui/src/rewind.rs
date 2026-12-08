//! The keys that rewind act, and are named, only once the question has shown, its message chosen and unchanged, for
//! [`ARM_AFTER`], and only while the keys line has room to name them.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::conversation::ARM_AFTER;
use crate::dialog;
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Context, Feature, Model};
use crate::fit::{cut_end, one_line, wrapped};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::{self, KeysLine};
use crate::window::Window;
use lithium_client::data::{Action, ItemId, Thread, ThreadId};
use lithium_client::machine::ThreadAt;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// T3 Code's question, but for the files a message attached, which do not return with its prompt here.
const TITLE: &str = "Edit from here?";
const SAID: &str = "Rewind chat to before this message. Your prompt returns to the composer. “Revert files too” \
                    also undoes your own edits.";

/// The one that reverts the files last, so that it gives way first.
const KEEP: Hint = Hint::own("ctrl+y", "revert and keep changes");
const REVERT: Hint = Hint::own("ctrl+w", "revert files too");

#[derive(Debug, PartialEq, Eq)]
pub enum RewindChoice {
    Rewind { thread: ThreadId, message: ItemId, files: bool, prompt: String },
    Back,
}

pub struct Rewind {
    pub view: View,
    title: Text,
    said: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    thread: Option<ThreadId>,
    messages: Vec<(ItemId, String)>,
    cursor: usize,
    window: Window<usize>,
    worktree: bool,
    /// A new one for each showing: of another message, or at another size.
    armed: Rc<Cell<bool>>,
    showing: Option<(ItemId, (u16, u16))>,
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

    pub fn messages(thread: &Thread) -> Vec<(ItemId, String)> {
        let rewound_to = thread.rewind_points();
        rewound_to.map(|item| (item.id, lithium_client::comments::typed(&item.text))).collect()
    }

    pub fn show(&mut self, app: &App, thread: &Thread) {
        self.thread = Some(thread.id);
        self.messages = Self::messages(thread);
        self.cursor = self.messages.len().saturating_sub(1);
        self.worktree = thread.worktree;
        self.view.visible(true);
        self.draw(app);
    }

    /// A key held down, where the terminal says so, is pressed once.
    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<RewindChoice> {
        let last = self.messages.len().saturating_sub(1);
        let moved = match () {
            () if key.matches("escape") || back => return Some(RewindChoice::Back),
            () if key.matches("up") => self.cursor.saturating_sub(1),
            () if key.matches("down") => (self.cursor + 1).min(last),
            () if key.kind == KeyEventKind::Repeat => return None,
            () if key.matches("ctrl+y") || key.matches("ctrl+w") => {
                let files = key.matches("ctrl+w");
                if !keys_line::plain(&self.keys_line(app)).contains(&(if files { REVERT } else { KEEP }).to_string()) {
                    return None;
                }
                let (thread, (message, prompt)) = (self.thread?, self.messages.get(self.cursor)?.clone());
                return Some(RewindChoice::Rewind { thread, message, files, prompt });
            }
            () => return None,
        };
        if moved != self.cursor {
            self.cursor = moved;
            self.draw(app);
        }
        None
    }

    /// While the terminal is too short to draw the chosen message, or the wheel has moved it out of view, the keys do
    /// not act.
    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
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

    fn keys_named(&self, acting: bool) -> Vec<Hint> {
        let rewinding = [Some(KEEP), self.worktree.then_some(REVERT)];
        let rewinding = rewinding.into_iter().flatten().filter(|_| acting);
        let after = [Hint::own("esc", "cancel"), Hint::own("ctrl+c", "quit")];
        [Hint::own("↑↓", "message")].into_iter().chain(rewinding).chain(after).collect()
    }

    fn keys_line(&self, app: &App) -> Vec<Span<'static>> {
        self.named.asked(app, &self.keys_named(self.armed.get()), usize::from(self.room.width()))
    }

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

impl Dialog for Rewind {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in Edit from here", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Rewind)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        if let Some(thread) = around.thread() {
            self.show(app, &thread);
        }
    }

    fn hide(&mut self) {
        self.view.visible(false);
        (self.armed, self.showing) = (Rc::default(), None);
    }

    /// So that its keys act only once it has shown for [`ARM_AFTER`] again.
    fn shown_again(&mut self, _: &App) {
        (self.armed, self.showing) = (Rc::default(), None);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match Rewind::key(self, app, key, back) {
            Some(RewindChoice::Rewind { thread, message, files, prompt }) => {
                around.rewind(ThreadAt::new(around.on(), thread), message, files, prompt);
                around.close();
            }
            Some(RewindChoice::Back) => around.close(),
            None => {}
        }
        DialogOutcome::Took
    }

    /// A click only marks; the keys rewind once it has shown so for [`ARM_AFTER`].
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.cursor = self.window.pointed(row)?;
        Some(PointerAction::Marked)
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        Rewind::draw(self, app);
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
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
    use crate::testing::*;
    use lithium_client::link::Reconnected;
    use lithium_protocol::request;
    use lithium_protocol::{ClientMessage, Item, ItemKind, ItemState, ThreadEvent};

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
