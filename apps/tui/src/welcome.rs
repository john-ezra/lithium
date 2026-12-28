use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::theme::toned;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::Account;
use lithium_client::keys::Hint;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::welcome::{Key, Step, Welcome as Setup};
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
    state: Setup<Ticket>,
    resuming: Option<String>,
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
            state: Setup::default(),
            resuming: None,
        }
    }

    pub fn open(&mut self, on: Machine, first: bool, hosts_projects: bool) {
        self.resuming = None;
        self.state = Setup::open(on, first, hosts_projects);
    }

    pub fn resuming(&mut self, name: String) {
        self.resuming = Some(name);
    }

    pub fn first_launch(&self) -> bool {
        self.resuming.is_some() || self.state.first_launch()
    }

    fn accounts(&self, around: &dyn DialogSurroundings) -> Vec<Account> {
        let offered = around.model().offered(self.state.on());
        Setup::<Ticket>::listed(offered.map(|offer| offer.accounts).as_deref().unwrap_or_default())
    }

    fn row(&self, app: &App, at: usize, label: &str, detail: &str) {
        let theme = app.theme();
        let marked = at == self.state.cursor();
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

    fn step(&mut self, key: Key, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let (accounts, on) = (self.accounts(around), self.state.on());
        let up = around.up(on);
        let step = self.state.key(key, &accounts, up, |change| {
            let ticket = around.daemons().change_account(on, change).ok()?;
            around.hear(ticket);
            Some(ticket)
        });
        match step {
            Step::Passed => DialogOutcome::Passed,
            Step::Took => DialogOutcome::Took,
            Step::Close => {
                if self.first_launch() {
                    around.queue(Ask::SkipSetup);
                }
                DialogOutcome::Close
            }
            Step::Enabled(machine) => {
                around.queue(Ask::AgentEnabled(machine));
                DialogOutcome::Took
            }
            Step::Run(command) => DialogOutcome::Run(command),
        }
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
        self.state.shown(&self.accounts(around));
        self.draw(app, around);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if key.kind == KeyEventKind::Release {
            return DialogOutcome::Passed;
        }
        if self.resuming.is_some() {
            if key.matches("escape") {
                around.queue(Ask::SkipSetup);
                return DialogOutcome::Close;
            }
            return DialogOutcome::Passed;
        }
        let named = [("escape", Key::Escape), ("up", Key::Up), ("down", Key::Down), ("enter", Key::Enter)];
        let named = named.iter().find(|&&(name, _)| key.matches(name)).map(|&(_, named)| named);
        // Held, a key moves the cursor and does nothing else.
        let held = key.kind == KeyEventKind::Repeat && !matches!(named, Some(Key::Up | Key::Down | Key::Escape));
        match named {
            _ if held => DialogOutcome::Took,
            Some(named) => self.step(named, around),
            None if self.state.waiting() => DialogOutcome::Took,
            None => DialogOutcome::Passed,
        }
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.state.point(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        dialog::apply_theme(app, &self.title, None, &self.keys);
        let width = usize::from(self.room.width());
        let inner = width.saturating_sub(2);
        self.rows.clear();
        self.window.afresh();
        if let Some(name) = &self.resuming {
            self.title.set_text("Resume setup");
            self.note
                .set_text(cut_end(app, &format!("Waiting for {}…", one_line(app, name)), inner))
                .fg(app.theme().muted);
            self.keys.set_text(self.named.row(app, vec![Hint::control("esc", "skip for now")], width));
            return;
        }
        let accounts = self.accounts(around);
        let on = self.state.on();
        for (at, row) in self.state.rows(&accounts).into_iter().enumerate() {
            self.row(app, at, &row.name, &one_line(app, &row.detail));
        }
        let name = around.machine_named(app, on);
        let host = name.clone().unwrap_or_else(|| "this machine".into());
        let (help, tone) = self.state.said(&accounts, around.up(on), &host);
        let theme = app.theme();
        self.title.set_text(cut_end(app, &self.state.title(name.as_deref()), inner));
        self.note.set_text(wrapped(app, &help, inner).join("\n")).fg(toned(&theme, tone));
        self.keys.set_text(self.named.row(app, self.state.hints(&accounts), width));
    }
}

impl Feature for Welcome {
    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        let refused = match answer {
            Answer::Response(Response::Refused(reason)) => Some(shown_reason(app, &reason)),
            Answer::Dropped => Some(DROPPED.into()),
            _ => None,
        };
        if let Step::Enabled(machine) = self.state.heard(ticket, refused) {
            cx.queue(Ask::AgentEnabled(machine));
        }
    }
}
