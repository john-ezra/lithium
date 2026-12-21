use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{cut_end, one_line, wrapped};
use crate::frame::Room;
use crate::keys::key_named;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::keys::Hint;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::welcome::{self, Answered, Key, Welcomed};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;

pub struct Welcome {
    view: View,
    title: Text,
    rows: View,
    note: Text,
    keys: Text,
    named: KeysLine,
    window: Window<usize>,
    room: Room,
    welcome: welcome::Welcome<Ticket>,
}

impl Welcome {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column();
        let note = Text::new(app, "").padding_x(1).margin_edge(Edge::Top, 1);
        let body = View::new(app).column().child(&rows).child(&note);
        let keys = Text::new(app, "");
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        Self {
            view,
            title,
            rows,
            note,
            keys,
            named,
            room: room.clone(),
            window: Window::new(clicks),
            welcome: welcome::Welcome::default(),
        }
    }

    pub fn open(&mut self, on: Machine, first: bool, hosts_projects: bool) {
        self.welcome.open(on, first, hosts_projects);
    }

    pub fn first_launch(&self) -> bool {
        self.welcome.first_launch()
    }

    fn outcome(welcomed: Welcomed) -> DialogOutcome {
        match welcomed {
            Welcomed::Took => DialogOutcome::Took,
            Welcomed::Passed => DialogOutcome::Passed,
            Welcomed::Close => DialogOutcome::Close,
            Welcomed::Run(command) => DialogOutcome::Run(command),
        }
    }

    fn row(&self, app: &App, at: usize, label: &str, detail: &str) {
        let theme = app.theme();
        let marked = at == self.welcome.cursor();
        let arrow = if marked { "›" } else { " " };
        let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let name = Text::new(app, format!("{arrow} {label:<21}")).wrap(WrapMode::None).fg(theme.foreground);
        let detail = Text::new(app, detail.to_owned()).wrap(WrapMode::None).fg(theme.muted);
        if marked {
            line.bg(theme.highlight_bg);
        }
        line.add(&name);
        line.add(&detail);
        self.window.row(&line, at);
        self.rows.add(&line);
    }
}

impl Dialog for Welcome {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in setup", self.named.all())
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.view.visible(true);
        self.welcome.shown(around.model().offered(self.welcome.on()).as_ref());
        self.draw(app, around);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if key.kind == KeyEventKind::Release {
            return DialogOutcome::Passed;
        }
        let taken = [("escape", Key::Escape), ("up", Key::Up), ("down", Key::Down)]
            .into_iter()
            .chain(
                (key.kind != KeyEventKind::Repeat)
                    .then_some([("enter", Key::Enter), ("j", Key::Join), ("space", Key::Toggle)])
                    .into_iter()
                    .flatten(),
            )
            .find_map(|(name, taken)| key.matches(name).then_some(taken));
        let Some(taken) = taken else {
            return if key.kind == KeyEventKind::Repeat { DialogOutcome::Took } else { DialogOutcome::Passed };
        };
        let on = self.welcome.on();
        let (offer, up) = (around.model().offered(on), around.up(on));
        let mut send = |change| {
            let ticket = around.daemons().change_account(on, change).ok()?;
            around.hear(ticket);
            Some(ticket)
        };
        Self::outcome(self.welcome.key(taken, offer.as_ref(), up, &mut send))
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let key = self.welcome.point(self.window.pointed(row)?);
        Some(if key == Key::Enter { PointerAction::enter() } else { PointerAction::Press(key_named("space")?) })
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        dialog::apply_theme(app, &self.title, None, &self.keys);
        let width = usize::from(self.room.width());
        let inner = width.saturating_sub(2);
        self.rows.clear();
        self.window.afresh();
        let on = self.welcome.on();
        let (offer, machine) = (around.model().offered(on), around.machine_named(app, on));
        for (at, action) in self.welcome.actions().iter().enumerate() {
            self.row(app, at, action.title, "");
        }
        for (at, provider) in self.welcome.providers(offer.as_ref()).into_iter().enumerate() {
            let check = if provider.on { "[x]" } else { "[ ]" };
            self.row(app, at, &format!("{check} {}", provider.name), &one_line(app, &provider.detail));
        }
        let theme = app.theme();
        let note = self.welcome.note(offer.as_ref(), around.up(on), machine.as_deref());
        let color = if note.fault { theme.error } else { theme.muted };
        self.title.set_text(cut_end(app, &self.welcome.title(machine.as_deref()), inner));
        self.note.set_text(wrapped(app, &note.said, inner).join("\n")).fg(color);
        self.keys.set_text(self.named.asked(app, &self.welcome.hints(), width));
    }
}

impl Feature for Welcome {
    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        let answer = match answer {
            Answer::Response(Response::Refused(reason)) => Answered::Refused(one_line(app, &reason)),
            Answer::Dropped => Answered::Dropped,
            _ => Answered::Done,
        };
        if self.welcome.answered(&ticket, answer) == Some(Welcomed::Close) {
            cx.close();
        }
    }
}
