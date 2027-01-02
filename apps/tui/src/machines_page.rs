//! The machines page, whose rules, words and lines are the client library's ([`lithium_client::machines_page`]): this
//! draws its lines on the terminal, takes its keys, and asks to confirm with buttons.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOpen, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Model};
use crate::fit::{columns, cut_end, wrapped};
use crate::frame::Room;
use crate::keys::press;
use crate::keys_line::KeysLine;
use crate::settings::{Section, TerminalFit};
use crate::theme::toned;
use crate::window::Window;
use lithium_client::daemons::{Daemons, MachinesListed, Reachability, Ticket};
use lithium_client::data::Phones;
use lithium_client::home::pairing_title;
use lithium_client::keys::{Command, DialogKind};
use lithium_client::link::Disconnected;
use lithium_client::machine::Machine;
use lithium_client::machines_page::{self, Asked, Asking, Cell, Leave, Line, Mark, Stretch, Width};
use lithium_client::palette::Tone;
use lithium_client::response::Response;
use lithium_client::response::machines::MachinesResponse;
use lithium_client::revision::Revision;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;

pub struct MachinesPage {
    pub view: View,
    title: Text,
    switcher: crate::settings::MachinePicker,
    rows: View,
    notice: Text,
    prompt: Text,
    keys: Text,
    pub named: KeysLine,
    model: machines_page::MachinesPage<Ticket>,
    remote: Option<String>,
    window: Window<Mark>,
    choice: Confirm,
    room: Room,
}

/// What the page asks, through the library, each answer heard by the page.
struct Asks<'a>(&'a mut dyn Context);

impl Asking for Asks<'_> {
    type Ticket = Ticket;

    fn ask(&mut self, asked: Asked) -> Ticket {
        let daemons: &mut Daemons = self.0.daemons();
        let ticket = match asked {
            Asked::Refresh => daemons.refresh_machines(),
            Asked::Devices => daemons.list_tailnet(),
            Asked::Allow(name, access) => daemons.make_pairing_code(name, access),
            Asked::Approve(request, access) => daemons.approve_pairing(request.id, access),
            Asked::InspectPairing { name, link } => daemons.inspect_pairing(name, link),
            Asked::Discover => daemons.discover(),
            Asked::ConfirmPairing(plan) => daemons.confirm_pairing(plan),
            Asked::Hub(action) => daemons.hub(action),
            Asked::Forget(name) => daemons.forget_machine(name),
            Asked::Switch { name, on } => daemons.switch_machine(name, on),
            Asked::SetLan(on) => daemons.set_lan(on),
            Asked::SetReachability(by) => daemons.set_reachability(by),
            Asked::SetAccess { machine, access } => daemons.set_access(machine, access),
            Asked::Revoke(machine, code) => daemons.revoke_pairing_code(machine, code),
            Asked::AllowPhone(machine) => daemons.make_phone_code(machine, None),
            Asked::ForgetPhone(machine, name) => daemons.forget_phone(machine, name),
        };
        self.0.hear(ticket);
        ticket
    }

    fn stop_hearing(&mut self, ticket: Ticket) {
        self.0.stop_hearing(ticket);
    }

    fn release_status(&mut self) -> Ticket {
        let ticket = self.0.daemons().manage_release(None, lithium_client::data::ReleaseAction::Status);
        self.0.hear(ticket);
        ticket
    }

    fn startup(&mut self, machine: Option<String>, enabled: Option<bool>) -> Ticket {
        let ticket = self.0.daemons().startup(machine, enabled);
        self.0.hear(ticket);
        ticket
    }

    fn phones(&mut self, machine: String, known: Option<Phones>) -> Ticket {
        let ticket = self.0.daemons().phones(Some(machine), known);
        self.0.hear(ticket);
        ticket
    }

    fn group_told(&mut self) -> (Revision, Revision) {
        self.0.daemons().group_told()
    }

    fn machines_listed(&mut self) -> Option<MachinesListed> {
        self.0.daemons().machines_listed().cloned()
    }

    fn reachability(&mut self) -> Option<Reachability> {
        self.0.daemons().reachability().cloned()
    }
}

impl MachinesPage {
    pub fn opened_from_settings(&self) -> bool {
        self.model.from_settings()
    }

    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "Machines").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let prompt = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&rows).child(&notice).child(&prompt);
        let switcher = crate::settings::MachinePicker::new(app, clicks);
        let view = dialog::content(app, &title, Some(&switcher.label), &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            switcher,
            rows,
            notice,
            prompt,
            keys,
            named,
            window,
            model: machines_page::MachinesPage::default(),
            remote: None,
            choice: Confirm::new("Cancel", "Remove"),
            room: room.clone(),
        }
    }

    pub fn open(&mut self, app: &App, command: Option<Command>, cx: &mut dyn Context) {
        self.remote = None;
        self.title.set_text(Section::Environments.name());
        self.model.open(command, &mut Asks(cx));
        self.confirm(app);
        cx.cover(DialogKind::Machines);
    }

    pub fn connection(&mut self, app: &App, machine: Option<String>, cx: &mut dyn Context) {
        self.title.set_text(Section::Connection.name());
        self.remote = machine.clone();
        self.model.connection(machine, &mut Asks(cx));
        self.confirm(app);
        cx.cover(DialogKind::Machines);
    }

    pub fn daemon_lost(&mut self) {
        self.model.daemon_lost();
    }

    /// A key held down, where the terminal says so, is pressed once, but for the arrows. While the page asks to
    /// confirm, the buttons take the keys.
    fn key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> Option<Leave> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        let fit = TerminalFit { app, inside: 0 };
        let confirming = self.model.confirming(&fit).is_some();
        let leave = self.model.key(&press(key), &mut Asks(cx));
        if confirming {
            let choice = self.choice.key(key)?;
            self.model.confirmed(choice != 0, &mut Asks(cx));
            return None;
        }
        self.confirm(app);
        leave
    }

    fn confirm(&mut self, app: &App) {
        if let Some(confirming) = self.model.confirming(&TerminalFit { app, inside: 0 }) {
            self.choice = Confirm::new("Cancel", confirming.go);
        }
    }

    /// `now` is seconds since the Unix epoch.
    pub fn draw(&mut self, app: &App, now: u64, down: impl Fn(&str) -> Option<Disconnected>) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.switcher.label), &self.keys);
        self.notice.fg(theme.muted);
        self.prompt.fg(theme.foreground);
        self.model.at(now);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let fit = TerminalFit { app, inside };
        let confirming = self.model.confirming(&fit);
        // A question to confirm is broken into lines, so that all of it is read; what is typed stays on one.
        let asked = match (&confirming, self.model.prompt(&fit)) {
            (Some(confirming), _) => wrapped(app, &format!("{} {}", confirming.question, confirming.says), inside),
            (None, Some((question, typed))) => vec![cut_end(app, &format!("{question}{typed}▏"), inside)],
            (None, None) => Vec::new(),
        };
        self.prompt.visible(!asked.is_empty()).set_text(asked.join("\n"));
        self.switcher.draw(app, self.remote.as_deref(), asked.is_empty(), inside);
        let said = self.model.notice();
        // A reason from the daemon can be long, so it is broken into lines rather than cut.
        let noticed = said.as_ref().map_or(Vec::new(), |(said, _)| wrapped(app, said, inside));
        self.notice.visible(!noticed.is_empty()).set_text(noticed.join("\n"));
        if let Some((_, refusing)) = said {
            self.notice.fg(if refusing { theme.error } else { theme.muted });
        }
        let named = match confirming {
            Some(_) => self.choice.draw(
                app,
                &self.named,
                usize::from(width),
                usize::from(height).saturating_sub(1 + asked.len() + noticed.len()),
            ),
            None => self.named.row(app, self.switcher.hints(self.model.hints()), usize::from(width)),
        };
        self.keys.set_text(named);
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + asked.len() + noticed.len());
        let (drawn, rows) = (Vec::new(), Vec::new());
        let mut lines = Lines { app, theme, inside, room, drawn, kept: None, marked: None, rows };
        lines.all(&self.model.lines(&fit, &down));
        self.rows.clear();
        let shown = self.window.show(lines.drawn.len(), room, lines.marked.clone().zip(lines.kept.clone()));
        for line in &lines.drawn[shown] {
            self.rows.add(line);
        }
        for (mark, row) in lines.rows {
            self.window.row(&row, mark);
        }
    }
}

struct Lines<'a> {
    app: &'a App,
    theme: Theme,
    inside: usize,
    /// How many lines show at once.
    room: usize,
    drawn: Vec<View>,
    kept: Option<std::ops::Range<usize>>,
    marked: Option<Mark>,
    rows: Vec<(Mark, View)>,
}

type Part = (String, Option<Color>);

/// What a cell beside a machine's name says, in its shorter words where the whole would cut the names.
fn beside_said(beside: &Cell, brief: bool) -> &str {
    beside.shorter.as_deref().filter(|_| brief).unwrap_or(&beside.text)
}

impl Lines<'_> {
    fn part(&self, cell: &Cell) -> Part {
        (cell.text.clone(), self.color(cell.tone))
    }

    fn color(&self, tone: Tone) -> Option<Color> {
        (tone != Tone::Foreground).then(|| toned(&self.theme, tone))
    }

    /// Each line the library made, a machine's name set in a column as wide as the widest that leaves room for what
    /// is said beside it and at its right.
    fn all(&mut self, lines: &[Line]) {
        let app = self.app;
        let widest = |cell: fn(&Line) -> Option<&Cell>| {
            lines.iter().filter_map(cell).map(|cell| columns(app, &cell.text)).max().unwrap_or(0)
        };
        let names = lines
            .iter()
            .filter_map(|line| match line {
                Line::Machine { name, .. } => Some(columns(app, name)),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let rights = widest(|line| match line {
            Line::Machine { right, .. } => right.as_ref(),
            _ => None,
        });
        let besides = |brief: bool| {
            let said = lines.iter().filter_map(|line| match line {
                Line::Machine { beside, .. } => beside.as_ref(),
                _ => None,
            });
            said.map(|beside| columns(app, beside_said(beside, brief))).max().unwrap_or(0)
        };
        let mut room = self.inside.saturating_sub(4);
        let minimum = names.min(lithium_client::pairing::THIS_MACHINE.len());
        let show_right = rights > 0 && room >= minimum + 3 + rights;
        if show_right {
            room -= 3 + rights;
        }
        // What is said beside a name gives way before the name does.
        let brief = room < names + 3 + besides(false);
        let besides = besides(brief);
        let show_beside = besides > 0 && room >= minimum + 3 + besides;
        if show_beside {
            room -= 3 + besides;
        }
        let width = names.min(room);
        for line in lines {
            match line {
                Line::Machine { mark, chosen, name, beside, right } => {
                    let mut parts = vec![(pad(app, &cut_end(app, name, width), width), None)];
                    let beside = beside.as_ref().filter(|_| show_beside);
                    parts.extend(beside.map(|beside| (beside_said(beside, brief).to_owned(), self.color(beside.tone))));
                    let right = right.as_ref().filter(|_| show_right).map(|right| self.part(right));
                    self.add(mark.as_ref().map(|_| *chosen), &parts, right);
                    if let Some(mark) = mark {
                        self.on(mark.clone(), *chosen);
                    }
                }
                Line::Setting { mark, chosen, name, width, cells } => {
                    let width = width.characters();
                    let mut parts = vec![(pad(app, name, width), None)];
                    let room = self.inside.saturating_sub(4 + width + 3);
                    parts.extend(cells.iter().map(|cell| match &cell.shorter {
                        Some(shorter) if columns(app, &cell.text) > room => (shorter.clone(), self.color(cell.tone)),
                        _ => self.part(cell),
                    }));
                    self.add(Some(*chosen), &parts, None);
                    self.on(mark.clone(), *chosen);
                }
                Line::Detail { name, value } => {
                    let label = format!("    {}", pad(app, name, Width::Label.characters()));
                    self.add(None, &[(label, Some(self.theme.muted)), (value.clone(), None)], None);
                }
                Line::Action { mark, chosen, name } => {
                    self.add(Some(*chosen), &[(name.clone(), None)], None);
                    self.on(mark.clone(), *chosen);
                }
                Line::Value { mark, chosen, in_force, name } => {
                    let shown = format!("{} {name}", if *in_force { "✓" } else { " " });
                    self.add(Some(*chosen), &[(shown, None)], None);
                    self.on(mark.clone(), *chosen);
                }
                Line::Heading { cells, right } => {
                    let parts: Vec<Part> = cells.iter().map(|cell| self.part(cell)).collect();
                    let right = right.as_ref().map(|right| self.part(right));
                    self.add(None, &parts, right);
                }
                Line::Said { text, indent, tone } => {
                    let color = self.color(*tone).unwrap_or(self.theme.foreground);
                    self.said_in(text, usize::from(*indent), color);
                }
                Line::Gap => self.text(""),
                Line::Secret { text, .. } => {
                    // Codes and links are ASCII and have no spaces for word wrapping.
                    for chunk in text.as_bytes().chunks(self.inside.saturating_sub(4).max(1)) {
                        self.continuation(std::str::from_utf8(chunk).expect("ASCII pairing link"));
                    }
                }
                Line::Qr(code) => {
                    let squares = code.lines();
                    // A code cut short cannot be read, so it shows whole, with its row over it, or not at all.
                    if squares.len() < self.room && 4 + code.side() <= self.inside {
                        squares.iter().for_each(|line| self.squares(line));
                    } else {
                        self.said_in(QR_NEEDS_ROOM, 4, self.theme.muted);
                    }
                }
            }
        }
    }

    fn on(&mut self, mark: Mark, chosen: bool) {
        if chosen {
            self.marked = Some(mark.clone());
        }
        if let Some(line) = self.drawn.last() {
            self.rows.push((mark, line.clone()));
        }
    }

    fn add(&mut self, chosen: Option<bool>, parts: &[Part], right: Option<Part>) {
        let app = self.app;
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let mut room = self.inside;
        if let Some(chosen) = chosen {
            if chosen {
                self.kept = Some(self.drawn.len()..self.drawn.len() + 1);
                view.bg(self.theme.highlight_bg);
            }
            view.add(&Text::new(app, if chosen { "  › " } else { "    " }).shrink(0.0).wrap(WrapMode::None));
            room = room.saturating_sub(4);
        }
        let kept = right.as_ref().map_or(0, |(right, _)| columns(app, right) + 3);
        room = room.saturating_sub(kept);
        let shown = |text: String, color: Option<Color>| {
            let text = Text::new(app, text).wrap(WrapMode::None);
            color.map_or(text.clone(), |color| text.fg(color))
        };
        for (at, (part, color)) in parts.iter().enumerate() {
            if at > 0 {
                let gap = cut_end(app, "   ", room);
                room = room.saturating_sub(columns(app, &gap));
                view.add(&shown(gap, None));
            }
            let part = cut_end(app, part, room);
            room = room.saturating_sub(columns(app, &part));
            view.add(&shown(part, *color));
        }
        if let Some((right, color)) = right {
            view.add(&shown(format!("{}{right}", " ".repeat(room + kept - columns(app, &right))), color));
        }
        self.drawn.push(view);
    }

    /// The next line stays in view with the chosen row it follows, while there is room for both.
    fn keep_next(&mut self) {
        if let Some(range) = &mut self.kept
            && range.end == self.drawn.len()
            && range.len() < self.room
        {
            range.end += 1;
        }
    }

    /// Keep the code in view with the row that revokes it.
    fn continuation(&mut self, text: &str) {
        self.keep_next();
        let indent = self.inside.saturating_sub(columns(self.app, text)).min(4);
        self.text(&format!("{}{text}", " ".repeat(indent)));
    }

    /// A line of a QR code, in black and white whatever the theme, as a camera needs.
    fn squares(&mut self, line: &[Stretch]) {
        self.keep_next();
        let app = self.app;
        let (black, white) = (Color::rgb(0, 0, 0), Color::rgb(255, 255, 255));
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        view.add(&Text::new(app, "    ").shrink(0.0).wrap(WrapMode::None));
        for Stretch { dark, text } in line {
            let (ink, ground) = if *dark { (white, black) } else { (black, white) };
            view.add(&Text::new(app, text.as_str()).shrink(0.0).wrap(WrapMode::None).fg(ink).bg(ground));
        }
        self.drawn.push(view);
    }

    fn text(&mut self, text: &str) {
        self.add(None, &[(text.to_owned(), None)], None);
    }

    fn said_in(&mut self, said: &str, indent: usize, color: Color) {
        for piece in wrapped(self.app, said, self.inside.saturating_sub(indent)) {
            self.add(None, &[(format!("{}{piece}", " ".repeat(indent)), Some(color))], None);
        }
    }
}

const QR_NEEDS_ROOM: &str = "The QR code needs a larger terminal.";

fn pad(app: &App, text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(columns(app, text))))
}

impl MachinesPage {
    /// What the screen does once the page has gone on.
    fn chose(&mut self, app: &App, chosen: Option<Leave>, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match chosen {
            Some(Leave::Back) if self.model.from_settings() => DialogOutcome::Settings(None),
            Some(Leave::Back) => DialogOutcome::Close,
            Some(Leave::CopyLink) => {
                self.model.copy_link(|link| app.copy_to_clipboard(link));
                DialogOutcome::Took
            }
            Some(Leave::Updates) => {
                around.close();
                around.queue(Ask::Run(Command::Settings));
                around.queue(Ask::OpenDialog(DialogOpen::Settings(Section::Updates)));
                DialogOutcome::Took
            }
            None => DialogOutcome::Took,
        }
    }
}

impl Feature for MachinesPage {
    fn available(&self, _: &App, command: Command, model: &Model) -> bool {
        model.up(Machine::HERE)
            && !model.starting()
            && lithium_client::pairing::available(command, model.machines_listed())
    }

    fn title(&self, _: &App, command: Command, model: &Model) -> &'static str {
        match command {
            Command::Pair => model.machines_listed().map_or("Pair a machine", pairing_title),
            _ => lithium_client::keys::entry_of(command).title,
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        self.open(app, Some(command), cx);
    }

    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        let answer = match answer {
            Answer::Response(response) => Some(response),
            Answer::Dropped => None,
        };
        let fit = TerminalFit { app, inside: 0 };
        let confirming = self.model.confirming(&fit).is_some();
        if matches!(answer, Some(Response::Machines(MachinesResponse::PairingPending { .. }))) {
            cx.hear(ticket);
        }
        self.model.heard(ticket, answer, &mut Asks(cx), &fit);
        if !confirming {
            self.confirm(app);
        }
        if let Some(step) = self.model.take_paired() {
            cx.queue(Ask::Paired(step));
        }
    }

    fn refresh(&mut self, _: &App, cx: &mut dyn Context) -> bool {
        self.model.follow(&mut Asks(cx))
    }
}

impl Dialog for MachinesPage {
    fn shown_again(&mut self, _: &App) {
        self.choice.reset();
    }

    fn has_input(&self) -> bool {
        self.model.has_input()
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<lithium_client::keys::Hint>) {
        ("Here, among the machines", self.named.all())
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        self.model.close(&mut Asks(around));
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.view.visible(true);
        Dialog::draw(self, app, around);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if self.switcher.opens(key) {
            return DialogOutcome::SwitchMachine;
        }
        let chosen = MachinesPage::key(self, app, key, around);
        self.chose(app, chosen, around)
    }

    /// Not while the page asks for something, which enter would answer.
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let mark = self.window.pointed(row)?;
        self.model.point(&mark).then(PointerAction::enter)
    }

    fn paste(&mut self, _: &App, text: &str, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        self.model.paste(text);
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        MachinesPage::draw(self, app, around.now(), |name| around.disconnected(name));
    }
}

#[cfg(test)]
mod tests {
    use crate::screen::StartPage;
    use crate::testing::{Reconnected, in_settings, settled, starting};
    use lithium_client::link::{Disconnected, Outage};
    use lithium_protocol::GroupUpdate;
    use lithium_protocol::machines::{MachineAccess, Member, ReachableBy, WorkSwitches};

    fn line<'a>(frame: &'a str, text: &str) -> &'a str {
        frame.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("no {text:?} in\n{frame}"))
    }

    fn member(name: &str) -> Member {
        let addresses = vec!["192.0.2.7:7300".parse().unwrap()];
        Member {
            name: name.to_owned(),
            addresses,
            access: MachineAccess::Full(WorkSwitches::BOTH),
            off: false,
            connected: false,
            other_links: Some(Vec::new()),
            last_connected: None,
        }
    }

    fn listed(members: Vec<Member>) -> GroupUpdate {
        GroupUpdate::Machines(Box::new(lithium_protocol::MachinesListed { members, ..Default::default() }))
    }

    #[test]
    fn enabling_a_provider_on_a_paired_machine_leaves_the_current_machine_alone() {
        use crate::testing::{FromMachine, WholeList, among};
        use lithium_client::machine::Machine;
        use lithium_protocol::{Account, AccountChange, ClientMessage, Limits};

        let (app, machines, sent) = among(100, 24, StartPage::Home { agent: None }, &["studio"], |_| Machine::HERE);
        let studio = machines.named("studio").unwrap();
        let account = Account {
            id: "codex".into(),
            provider: "codex".into(),
            enabled: false,
            isolated: false,
            preferences: Vec::new(),
            missing_programs: vec![],
            name: "Codex".into(),
            arguments: None,
            through: None,
            limits: Limits::NoSource { pool: None },
            pooled: None,
        };
        let offer = WholeList { accounts: vec![account], ..Default::default() };
        app.proxy().send(offer.clone()).unwrap();
        app.proxy().send(FromMachine { machine: studio, said: offer }).unwrap();
        app.proxy().send(listed(vec![member("studio")])).unwrap();
        settled(&app);
        in_settings(&app, &["Remote machines", "studio", "Providers", "Codex"]);
        settled(&app);
        let changes: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|(machine, message)| match message {
                ClientMessage::ChangeAccount(request) => Some((*machine, request.change.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(changes, [(studio, AccountChange::SetProviderEnabled { provider: "codex".into(), enabled: true })]);
    }

    #[test]
    fn how_this_machine_can_be_reached_shows_only_while_its_daemon_is_there() {
        let (app, _) = starting(100, 24, StartPage::Home { agent: None });
        in_settings(&app, &["This machine", "Connection & startup"]);
        app.proxy().send(listed(vec![member("hs420")])).unwrap();
        let said = |by| GroupUpdate::Reachability {
            needs_access: false,
            access: MachineAccess::Full(WorkSwitches::BOTH),
            by: Some(by),
            lan: None,
            listening: Vec::new(),
        };
        app.proxy().send(said(ReachableBy::Tailscale)).unwrap();
        let told = settled(&app);
        app.press("enter");
        let choosing = settled(&app);
        app.proxy().send(Disconnected { reason: "the daemon stopped".to_owned(), outage: Outage::Retrying }).unwrap();
        let lost = settled(&app);
        app.press("enter");
        let pressed = settled(&app);
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(said(ReachableBy::Code)).unwrap();
        let again = settled(&app);

        let row =
            |frame: &str| line(frame, "Can be reached by").split("Can be reached by").nth(1).unwrap().trim().to_owned();
        assert!(row(&told).contains("Tailscale") && row(&told).contains("code"), "{told}");
        assert!(choosing.contains("Machines paired by code"), "{choosing}");
        assert_ne!(row(&lost), row(&told), "{lost}");
        assert_eq!(row(&pressed), row(&lost), "{pressed}");
        assert!(!pressed.contains("Machines paired by code"), "{pressed}");
        assert_eq!(row(&again), "Machines paired by code", "{again}");
    }
}
