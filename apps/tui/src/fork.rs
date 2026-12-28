//! Choosing the reply a new thread is forked from.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Model};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Action, ItemId, Thread, ThreadId};
use lithium_client::fork::{self, SAID, TITLE};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::thread::ThreadResponse;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

#[derive(Debug, PartialEq, Eq)]
pub enum ForkChoice {
    Fork { thread: ThreadId, reply: ItemId },
    Back,
}

/// A fork asked for, which the daemon has yet to answer.
struct Asked {
    ticket: Ticket,
    of: ThreadAt,
    /// The thread whose page the fork takes the place of.
    leaves: ThreadAt,
}

pub struct Fork {
    pub view: View,
    title: Text,
    said: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    thread: Option<ThreadId>,
    /// The thread whose page the fork takes the place of.
    leaves: Option<ThreadId>,
    replies: Vec<(ItemId, String)>,
    cursor: usize,
    window: Window<usize>,
    room: Room,
    asked: Vec<Asked>,
}

impl Fork {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, TITLE).wrap(WrapMode::None);
        let said = Text::new(app, "").padding_x(1).wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden).padding_edge(Edge::Top, 1);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &View::new(app).column().child(&said).child(&rows), &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            said,
            rows,
            keys,
            named,
            thread: None,
            leaves: None,
            replies: Vec::new(),
            cursor: 0,
            window,
            room: room.clone(),
            asked: Vec::new(),
        }
    }

    pub fn show(&mut self, app: &App, thread: &Thread) {
        self.thread = Some(thread.id);
        self.leaves = Some(fork::leaves(thread));
        self.replies = fork::replies(thread);
        self.cursor = self.replies.len().saturating_sub(1);
        self.view.visible(true);
        self.draw(app);
    }

    /// A key held down, where the terminal says so, is pressed once.
    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<ForkChoice> {
        let last = self.replies.len().saturating_sub(1);
        let moved = match () {
            () if key.matches("escape") || back => return Some(ForkChoice::Back),
            () if key.matches("up") => self.cursor.saturating_sub(1),
            () if key.matches("down") => (self.cursor + 1).min(last),
            () if key.kind == KeyEventKind::Repeat => return None,
            () if key.matches("enter") => {
                let (thread, (reply, _)) = (self.thread?, self.replies.get(self.cursor)?);
                return Some(ForkChoice::Fork { thread, reply: *reply });
            }
            () => return None,
        };
        if moved != self.cursor {
            self.cursor = moved;
            self.draw(app);
        }
        None
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.said.fg(theme.muted);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let said = wrapped(app, SAID, inside);
        self.keys.set_text(self.keys_line(app));
        let keys = crate::keys_line::lines(app, &Self::keys_named(), usize::from(width), usize::MAX).len();
        let room = usize::from(height).saturating_sub(2 + keys + said.len());
        let shown = self.window.show_with(self.replies.len(), room, self.cursor);
        self.said.set_text(said.join("\n")).height(u16::try_from(said.len()).unwrap_or(u16::MAX));
        self.rows.clear();
        for (at, (_, text)) in self.replies.iter().enumerate().skip(shown.start).take(shown.len()) {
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

    fn keys_named() -> Vec<Hint> {
        fork::KEYS.into()
    }

    fn keys_line(&self, app: &App) -> Vec<Span<'static>> {
        self.named.asked(app, &Self::keys_named(), usize::from(self.room.width()))
    }
}

impl Dialog for Fork {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        (fork::HERE, self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Fork)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        if let Some(thread) = around.thread() {
            self.show(app, &thread);
        }
    }

    /// The fork shows once the daemon answers, if the page still shows the thread it was forked from, or the thread a side
    /// chat it was forked from is beside.
    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match Fork::key(self, app, key, back) {
            Some(ForkChoice::Fork { thread, reply }) => {
                let of = ThreadAt::new(around.on(), thread);
                let leaves = ThreadAt::new(around.on(), self.leaves.unwrap_or(thread));
                if around.reachable()
                    && let Ok(ticket) = around.daemons().fork_thread(of, reply)
                {
                    around.hear(ticket);
                    self.asked.push(Asked { ticket, of, leaves });
                }
                DialogOutcome::Close
            }
            Some(ForkChoice::Back) => DialogOutcome::Close,
            None => DialogOutcome::Took,
        }
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.cursor = self.window.pointed(row)?;
        Some(PointerAction::Marked)
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        Fork::draw(self, app);
    }
}

impl Feature for Fork {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        let thread = model.shown().and_then(|shown| model.thread(shown));
        thread.is_some_and(|thread| fork::available(&thread, model.reachable()))
    }

    fn why_not(&self, _: &App, _: Command, model: &Model) -> Option<&'static str> {
        model.thread(model.shown().filter(|_| model.reachable())?)?.refuses(Action::Fork)
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        cx.cover(DialogKind::Fork);
    }

    /// The page goes to the fork only where it still shows the thread the fork takes the place of.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(at) = self.asked.iter().position(|asked| asked.ticket == ticket) else { return };
        let Asked { of, leaves, .. } = self.asked.remove(at);
        let refused = match answer {
            Answer::Response(Response::Thread(ThreadResponse::Opened(thread))) => {
                return cx.queue(Ask::Leave { thread: leaves, to: Some(ThreadAt::new(machine, thread)) });
            }
            Answer::Response(Response::Refused(reason)) => reason,
            Answer::Response(_) => return,
            Answer::Dropped => DROPPED.to_owned(),
        };
        cx.queue(Ask::Tell(of, fork::refused(&shown_reason(app, &refused))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{ClientMessage, ForkedFrom, ItemKind};

    fn two_turns() -> Thread {
        let mut thread = earlier();
        let item = |id: u64, kind: ItemKind, text: &str| {
            let mut item = thread.items[0].clone();
            item.id = ItemId(id);
            item.kind = kind;
            item.text = text.to_owned();
            item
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
        crate::testing::shortcut(&app, "t f");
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
}
