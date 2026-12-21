use crate::accounts::provider_name;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::key_named;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Account, AccountChange};
use lithium_client::keys::{Command, Hint};
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::BTreeSet;

pub struct Welcome {
    view: View,
    title: Text,
    rows: View,
    note: Text,
    keys: Text,
    named: KeysLine,
    window: Window<usize>,
    room: Room,
    on: Machine,
    actions: &'static [Action],
    next: bool,
    cursor: usize,
    chosen: BTreeSet<String>,
    saving: Vec<Ticket>,
    error: Option<String>,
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
            on: Machine::HERE,
            actions: &[],
            next: false,
            cursor: 0,
            chosen: BTreeSet::new(),
            saving: Vec::new(),
            error: None,
        }
    }

    pub fn open(&mut self, on: Machine, first: bool, hosts_projects: bool) {
        self.on = on;
        self.actions = match (first, hosts_projects) {
            (false, _) => &[],
            (true, true) => &LOCAL_ACTIONS,
            (true, false) => &[CONNECT],
        };
        self.next = false;
        self.chosen.clear();
        self.saving.clear();
        self.error = None;
        self.cursor = 0;
    }

    pub fn first_launch(&self) -> bool {
        !self.actions.is_empty()
    }

    fn accounts(&self, around: &dyn DialogSurroundings) -> Vec<Account> {
        around.model().offered(self.on).into_iter().flat_map(|offer| offer.accounts).filter(Account::is_first).collect()
    }

    fn can_join(&self) -> bool {
        self.first_launch() && !self.next && self.chosen.is_empty()
    }

    fn advance(&mut self) -> DialogOutcome {
        if !self.first_launch() {
            return DialogOutcome::Close;
        }
        self.next = true;
        self.cursor = 0;
        DialogOutcome::Took
    }

    fn apply(&mut self, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if self.chosen.is_empty() {
            return self.advance();
        }
        if !around.up(self.on) {
            self.error = Some(DROPPED.into());
            return DialogOutcome::Took;
        }
        // Send only new opt-ins. Another interface may have enabled a provider meanwhile.
        for account in self.accounts(around) {
            if account.enabled || !self.chosen.contains(&account.provider) {
                continue;
            }
            let change = AccountChange::SetProviderEnabled { provider: account.provider, enabled: true };
            match around.daemons().change_account(self.on, change) {
                Ok(ticket) => {
                    around.hear(ticket);
                    self.saving.push(ticket);
                }
                Err(_) => self.error = Some(DROPPED.into()),
            }
        }
        if self.saving.is_empty() && self.error.is_none() {
            return self.advance();
        }
        DialogOutcome::Took
    }

    fn row(&self, app: &App, at: usize, label: &str, detail: &str) {
        let theme = app.theme();
        let marked = at == self.cursor;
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

struct Action {
    title: &'static str,
    help: &'static str,
    command: Command,
}

const CONNECT: Action = Action {
    title: "Connect another machine",
    help: "Join a group using Tailscale or a one-time code.",
    command: Command::Pair,
};
const LOCAL_ACTIONS: [Action; 3] = [
    Action { title: "Open a project", help: "Choose a folder to work in.", command: Command::AddProject },
    Action {
        title: "Start a conversation",
        help: "Start a thread without a project.",
        command: Command::NewWithoutProject,
    },
    CONNECT,
];

impl Dialog for Welcome {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in setup", self.named.all())
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.view.visible(true);
        self.cursor =
            self.accounts(around).iter().position(|a| !a.enabled && a.missing_programs.is_empty()).unwrap_or(0);
        self.draw(app, around);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if key.kind == KeyEventKind::Release {
            return DialogOutcome::Passed;
        }
        if key.matches("escape") && self.saving.is_empty() {
            self.error = None;
            return if self.next { DialogOutcome::Close } else { self.advance() };
        }
        if !self.saving.is_empty() {
            return DialogOutcome::Took;
        }
        self.error = None;
        let count = if self.next { self.actions.len() } else { self.accounts(around).len() };
        if key.matches("up") {
            self.cursor = self.cursor.saturating_sub(1);
        } else if key.matches("down") {
            self.cursor = (self.cursor + 1).min(count.saturating_sub(1));
        } else if key.kind == KeyEventKind::Repeat {
            return DialogOutcome::Took;
        } else if key.matches("enter") {
            if !self.next {
                return self.apply(around);
            }
            return DialogOutcome::Run(self.actions[self.cursor].command);
        } else if self.can_join() && key.matches("j") {
            return DialogOutcome::Run(Command::Pair);
        } else if !self.next && key.matches("space") {
            if let Some(account) = self.accounts(around).get(self.cursor)
                && !account.enabled
                && !self.chosen.remove(&account.provider)
                && account.missing_programs.is_empty()
            {
                self.chosen.insert(account.provider.clone());
            }
        } else {
            return DialogOutcome::Passed;
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.cursor = self.window.pointed(row)?;
        Some(if self.next { PointerAction::enter() } else { PointerAction::Press(key_named("space")?) })
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        dialog::apply_theme(app, &self.title, None, &self.keys);
        let width = usize::from(self.room.width());
        let inner = width.saturating_sub(2);
        self.rows.clear();
        self.window.afresh();
        let mut hints = vec![Hint::own("↑↓", "move")];
        let (title, help) = if self.next {
            for (at, action) in self.actions.iter().enumerate() {
                self.row(app, at, action.title, "");
            }
            hints.push(Hint::own("enter", "choose"));
            ("Get started".to_owned(), self.actions[self.cursor].help.to_owned())
        } else {
            let title = around
                .machine_named(app, self.on)
                .map_or_else(|| "Choose your providers".to_owned(), |name| format!("Choose providers on {name}"));
            let accounts = self.accounts(around);
            for (at, account) in accounts.iter().enumerate() {
                let check = if account.enabled || self.chosen.contains(&account.provider) { "[x]" } else { "[ ]" };
                let label = format!("{check} {}", provider_name(&account.provider));
                let detail = if !account.missing_programs.is_empty() {
                    format!("Missing {}", one_line(app, &account.missing_programs.join(", ")))
                } else if account.enabled {
                    "Enabled".into()
                } else {
                    "Detected".into()
                };
                self.row(app, at, &label, &detail);
            }
            hints.push(Hint::own("space", "toggle"));
            hints.push(Hint::own("enter", if self.first_launch() { "continue" } else { "done" }));
            if self.can_join() {
                hints.push(Hint::own("j", "join a group"));
            }
            let help = match accounts.get(self.cursor) {
                _ if !around.up(self.on) => DROPPED.to_owned(),
                None => "Waiting for providers…".into(),
                Some(account) => {
                    let host = around.machine_named(app, self.on).unwrap_or_else(|| "this machine".into());
                    let cli = if account.provider == "antigravity" { "agy" } else { &account.provider };
                    if account.missing_programs.is_empty() {
                        format!("Enable the agents you want to use. To sign in, run {cli} on {host}.")
                    } else {
                        let guides = account
                            .missing_programs
                            .iter()
                            .map(|name| match name.as_str() {
                                "codex" => "developers.openai.com/codex/cli",
                                "claude" => "code.claude.com/docs/en/setup",
                                "node" => "nodejs.org/en/download",
                                "agy" => "antigravity.google/download",
                                _ => "",
                            })
                            .collect::<Vec<_>>()
                            .join(" · ");
                        format!(
                            "Install {} on {host}, then run {cli} to sign in. {guides}",
                            account.missing_programs.join(" and ")
                        )
                    }
                }
            };
            (title, help)
        };
        if self.saving.is_empty() {
            hints.push(Hint::own("esc", if self.first_launch() { "skip" } else { "cancel" }));
        } else {
            hints.clear();
        }
        let theme = app.theme();
        let (help, color) = if !self.saving.is_empty() {
            ("Enabling providers…", theme.muted)
        } else if let Some(reason) = &self.error {
            (reason.as_str(), theme.error)
        } else {
            (help.as_str(), theme.muted)
        };
        self.title.set_text(cut_end(app, &title, inner));
        self.note.set_text(wrapped(app, help, inner).join("\n")).fg(color);
        self.keys.set_text(self.named.asked(app, &hints, width));
    }
}

impl Feature for Welcome {
    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(index) = self.saving.iter().position(|&waiting| waiting == ticket) else { return };
        self.saving.swap_remove(index);
        match answer {
            Answer::Response(Response::Refused(reason)) => self.error = Some(shown_reason(app, &reason)),
            Answer::Dropped => self.error = Some(DROPPED.into()),
            _ => {}
        }
        if self.saving.is_empty() && self.error.is_none() && matches!(self.advance(), DialogOutcome::Close) {
            cx.close();
        }
    }
}
