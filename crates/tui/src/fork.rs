//! Where T3 Code offers "Fork from this response" on each reply, the keyboard chooses the reply here.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model, Owner};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_protocol::{ClientMessage, DaemonMessage, Item, ItemId, ItemKind, ItemState, SendId, Thread, ThreadId};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

const TITLE: &str = "Fork from a reply";
const SAID: &str = "Start a new thread that carries on the conversation through this reply's turn. This thread stays \
                    as it is.";

#[derive(Debug, PartialEq, Eq)]
pub enum ForkChoice {
    Fork { thread: ThreadId, reply: ItemId },
    Back,
}

pub struct Fork {
    pub view: View,
    title: Text,
    said: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    thread: Option<ThreadId>,
    replies: Vec<(ItemId, String)>,
    cursor: usize,
    window: Window<usize>,
    room: Room,
    /// Each fork asked for, with the thread it was asked from.
    asked: Vec<(Ticket, ThreadId)>,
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
            replies: Vec::new(),
            cursor: 0,
            window,
            room: room.clone(),
            asked: Vec::new(),
        }
    }

    pub fn replies(thread: &Thread) -> Vec<(ItemId, String)> {
        Self::forked_from(thread).map(|item| (item.id, item.text.clone())).collect()
    }

    /// The agent's replies whose turns have ended, those the thread was forked with among them. None for a subagent
    /// that ran in its provider's own conversation, which the daemon does not fork.
    fn forked_from(thread: &Thread) -> impl Iterator<Item = &Item> {
        let native = thread.delegated_from.as_ref().is_some_and(|from| from.native);
        let running = thread.running_turn.and_then(|turn| thread.items.iter().position(|item| item.id == turn));
        let ended = if native { &[][..] } else { &thread.items[..running.unwrap_or(thread.items.len())] };
        let reply = |item: &&Item| {
            item.kind == ItemKind::AssistantText && item.state == ItemState::Complete && !item.text.trim().is_empty()
        };
        ended.iter().filter(reply)
    }

    pub fn show(&mut self, app: &App, thread: &Thread) {
        self.thread = Some(thread.id);
        self.replies = Self::replies(thread);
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
        [Hint::own("↑↓", "reply"), Hint::own("enter", "fork"), Hint::own("esc", "cancel"), Hint::own("ctrl+c", "quit")]
            .into()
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
        ("Here, in Fork from a reply", self.named.all())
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

    fn hide(&mut self) {
        self.view.visible(false);
    }

    /// The fork shows once the daemon answers, if the thread it was forked from still shows.
    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match Fork::key(self, app, key, back) {
            Some(ForkChoice::Fork { thread, reply }) => {
                let send_id = SendId::new().expect("the system has randomness");
                let fork = ClientMessage::Fork { thread, reply, send_id };
                if around.reachable()
                    && let Some(ticket) = around.ask_for(around.on(), fork, Owner::Dialog(DialogKind::Fork))
                {
                    self.asked.push((ticket, thread));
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

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }
}

impl Feature for Fork {
    /// Asked on every keystroke, so it stops at the first reply rather than gathering them all.
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        let thread = model.shown().and_then(|shown| model.thread(shown));
        model.reachable() && thread.is_some_and(|thread| Self::forked_from(&thread).next().is_some())
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        cx.cover(DialogKind::Fork);
    }

    /// As T3 Code goes to a fork only from the thread it was forked from.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(at) = self.asked.iter().position(|(asked, _)| *asked == ticket) else { return };
        let (_, from) = self.asked.remove(at);
        let refused = match answer {
            Answer::Said(DaemonMessage::Opened { thread }) => {
                if cx.model().shown() == Some(ThreadAt::new(machine, from)) {
                    cx.show(ThreadAt::new(machine, thread.id));
                }
                return;
            }
            Answer::Said(DaemonMessage::Refused { reason }) => reason.as_str(),
            Answer::Said(_) => return,
            Answer::Dropped => DROPPED,
        };
        cx.note(format!("Cannot fork: {}", shown_reason(app, refused)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage, ForkedFrom, Item};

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
        app.proxy().send(DaemonMessage::Opened { thread: fork }).unwrap();
        let shown = settled(&app);

        let forks: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Fork { thread, reply, .. } => Some((*thread, *reply)),
                _ => None,
            })
            .collect();
        assert_eq!(forks, [(THREAD, ItemId(1))]);
        assert!(shown.contains("Earlier question fork"), "{shown}");
    }
}
