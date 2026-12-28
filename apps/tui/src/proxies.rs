//! The proxy connections of a machine: connecting a proxy, and renaming, moving, switching off or removing a
//! connection. Each connection's row says what the machine found at its proxy, as soon as it has asked.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::press;
use crate::keys_line::KeysLine;
use crate::private_prompt::SecretInput;
use crate::window::Window;
use lithium_client::daemons::{Offers, Ticket};
use lithium_client::data::{ProxyChange, ProxyConnection, ProxyRouting};
use lithium_client::keys::Hint;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::revision::Revision;
use lithium_client::settings::proxies::{self, Action, ProxyAsk};
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;

/// By the connection's id.
type Row = proxies::Row<String>;

/// How far a connection's fields, and what failed at it, are set in under its name.
const FIELD: &str = "      ";

#[derive(Clone, Debug)]
enum Prompt {
    /// With the connection's id, which is empty for a new one.
    Edit(ProxyAsk, String),
    /// What is asked of the daemon once confirmed.
    Remove { change: ProxyChange, question: String, choice: Confirm },
}

pub struct Proxies {
    pub view: View,
    title: Text,
    switcher: crate::settings::MachinePicker,
    rows: View,
    prompt: Text,
    /// What is asked for, under the question.
    about: Text,
    notice: Text,
    keys: Text,
    pub named: KeysLine,
    offers: Offers,
    /// `None` where the interface links to only one machine.
    machine: Option<String>,
    cursor: Row,
    window: Window<Row>,
    /// What is asked, and what has been typed.
    asking: Option<(Prompt, String)>,
    /// What is typed of a management key, in place of the text beside what is asked. Only its mask reaches a widget.
    secret: SecretInput,
    room: Room,
    /// Whose daemon's connections show.
    on: Machine,
    opening: Option<Machine>,
    /// The tickets the changes asked are answered under.
    changing: Vec<Ticket>,
    /// The machine and the offers as it last drew them.
    drawn: (Machine, Revision),
}

impl Proxies {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, offers: Offers) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::Word).visible(false);
        let prompt = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let about = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&rows).child(&notice).child(&prompt).child(&about);
        let switcher = crate::settings::MachinePicker::new(app, clicks);
        let view = dialog::content(app, &title, Some(&switcher.label), &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            switcher,
            rows,
            prompt,
            about,
            notice,
            keys,
            named,
            offers,
            machine: None,
            cursor: Row::New,
            window,
            asking: None,
            secret: SecretInput::default(),
            room: room.clone(),
            on: Machine::HERE,
            opening: None,
            changing: Vec::new(),
            drawn: (Machine::HERE, Revision::default()),
        }
    }

    pub fn on_machine(&mut self, machine: Machine) {
        self.opening = Some(machine);
    }

    /// As the daemon last listed them.
    fn connections(&self) -> Vec<ProxyConnection> {
        self.offers.proxies(self.on)
    }

    fn routing(&self) -> Option<&str> {
        match &self.cursor {
            Row::Mode(id, _) => Some(id),
            _ => None,
        }
    }

    fn lines(&self, connections: &[ProxyConnection]) -> Vec<proxies::Line<String>> {
        let mut lines = vec![proxies::connect()];
        for connection in connections {
            let id = &connection.id;
            for mut line in proxies::lines(connection, id.clone()) {
                let routing = matches!(line.row, Row::Routing(_));
                if routing {
                    if self.routing() != Some(id.as_str()) {
                        line.said.push_str(" ▾");
                    }
                    if connection.routing != ProxyRouting::Optional {
                        line.said.push_str(" · ");
                        line.said.push_str(proxies::TO_DISABLE);
                    }
                }
                lines.push(line);
                if routing && self.routing() == Some(id.as_str()) {
                    lines.extend(proxies::MODES.map(|mode| proxies::Line {
                        row: Row::Mode(id.clone(), mode),
                        name: proxies::label(mode).into(),
                        said: proxies::about(mode).into(),
                        failed: Vec::new(),
                    }));
                }
            }
        }
        lines
    }

    fn show(&mut self, app: &App, machine: Option<String>) {
        self.machine = machine;
        self.stop_asking();
        self.cursor = Row::New;
        self.notice.visible(false);
        self.view.visible(true);
        self.draw(app);
        self.drawn = (self.on, self.offers.revision());
    }

    /// The cursor stays on its row, on its connection's own row where the row has gone, and on the first where the
    /// connection has.
    fn listed(&mut self, app: &App) {
        let rows: Vec<Row> = self.lines(&self.connections()).into_iter().map(|line| line.row).collect();
        if !rows.contains(&self.cursor) {
            let own = self.cursor.connection().map(|id| Row::Connection(id.clone()));
            self.cursor = own.filter(|row| rows.contains(row)).unwrap_or(Row::New);
        }
        self.draw(app);
    }

    fn tell(&mut self, app: &App, reason: &str) {
        self.notice.set_text(shown_reason(app, reason)).visible(true);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<Option<ProxyChange>> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        self.notice.visible(false);
        if self.asking.is_some() {
            let change = self.typed(app, key);
            self.draw(app);
            return change.map(Some);
        }
        let connections = self.connections();
        let rows: Vec<Row> = self
            .lines(&connections)
            .into_iter()
            .map(|line| line.row)
            .filter(|row| self.routing().is_none() || matches!(row, Row::Mode(..)))
            .collect();
        let at = rows.iter().position(|row| *row == self.cursor)?;
        let own = self.cursor.connection().and_then(|id| connections.iter().find(|connection| connection.id == *id));
        if key.matches("escape") || back {
            let Some(id) = self.routing() else { return Some(None) };
            self.cursor = Row::Routing(id.to_owned());
        } else if key.matches("up") {
            self.cursor = rows[at.saturating_sub(1)].clone();
        } else if key.matches("down") {
            self.cursor = rows[(at + 1).min(rows.len() - 1)].clone();
        } else if key.matches("d") {
            if let Some((change, question)) = own.and_then(|connection| self.cursor.removal(connection)) {
                self.ask(Prompt::Remove { change, question, choice: Confirm::new("Keep", "Remove") }, "");
            }
        } else if key.matches("enter") && key.kind != KeyEventKind::Repeat {
            let action = if let Some(connection) = own
                && let Some(saved) = self.cursor.routing(connection)
            {
                self.cursor = Row::Mode(connection.id.clone(), saved);
                None
            } else {
                let action = proxies::choose(&self.cursor, own, &connections);
                if let Some(id) = self.routing() {
                    self.cursor = Row::Routing(id.to_owned());
                }
                action
            };
            match action {
                Some(Action::Ask(ask, connection, text)) => self.ask(Prompt::Edit(ask, connection), &text),
                Some(Action::Change(change)) => {
                    self.draw(app);
                    return Some(Some(change));
                }
                None => {}
            }
        }
        self.draw(app);
        None
    }

    fn typed(&mut self, app: &App, key: &KeyEvent) -> Option<ProxyChange> {
        let (asking, typed) = self.asking.as_mut()?;
        let (ask, connection) = match asking {
            Prompt::Remove { change, choice, .. } => {
                let answer = choice.key(key)?;
                let change = change.clone();
                self.stop_asking();
                return (answer == 1).then_some(change);
            }
            Prompt::Edit(ask, connection) => (ask, connection),
        };
        match key.code {
            KeyCode::Escape => self.stop_asking(),
            KeyCode::Enter => {
                let answer = if ask.masked() { self.secret.take().0 } else { typed.clone() };
                match ask.answer(connection.clone(), answer) {
                    Ok(Some(Action::Change(change))) => {
                        self.stop_asking();
                        return Some(change);
                    }
                    Ok(Some(Action::Ask(next, connection, text))) => self.ask(Prompt::Edit(next, connection), &text),
                    Ok(None) => self.stop_asking(),
                    Err(why) => self.tell(app, &why),
                }
            }
            _ if ask.masked() => self.secret.key(&press(key)),
            KeyCode::Backspace => drop(typed.pop()),
            _ if key.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(char) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(char),
            _ => {}
        }
        None
    }

    fn ask(&mut self, asking: Prompt, value: &str) {
        self.secret.clear();
        self.asking = Some((asking, value.to_owned()));
    }

    fn stop_asking(&mut self) {
        self.secret.clear();
        self.asking = None;
    }

    fn keys_now(&self, connections: &[ProxyConnection]) -> Vec<Hint> {
        if let Some((Prompt::Edit(ask, _), typed)) = &self.asking {
            let blank = if ask.masked() { self.secret.is_blank() } else { typed.trim().is_empty() };
            return vec![
                Hint::control("enter", ask.submit(blank)),
                Hint::control("esc", "cancel"),
                Hint::control("ctrl+u", "clear"),
            ];
        }
        let own = self.cursor.connection().and_then(|id| connections.iter().find(|connection| connection.id == *id));
        let mut keys = self.cursor.hints(own);
        let escape = if self.routing().is_some() { "cancel" } else { "back" };
        keys.extend([Hint::own("esc", escape), Hint::own("↑↓", "move")]);
        keys
    }

    /// The question with what is typed, and what it asks for.
    fn asked(&self, app: &App, connections: &[ProxyConnection]) -> Option<(String, Option<&'static str>)> {
        let (asking, typed) = self.asking.as_ref()?;
        let (ask, id) = match asking {
            Prompt::Remove { question, .. } => return Some((question.clone(), None)),
            Prompt::Edit(ask, id) => (ask, id),
        };
        let name = connections.iter().find(|connection| connection.id == *id).map_or("", |c| c.name.as_str());
        let question = ask.question(name);
        let typed = if ask.masked() {
            let room = usize::from(self.room.width()).saturating_sub(3 + columns(app, &question));
            self.secret.masked(room)
        } else {
            one_line(app, typed)
        };
        Some((format!("{question}{typed}▏"), Some(ask.about())))
    }

    fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.switcher.label), &self.keys);
        self.notice.fg(theme.error);
        self.prompt.fg(theme.foreground);
        self.about.fg(theme.muted);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text("Proxies");
        self.switcher.draw(
            app,
            self.machine.as_deref().filter(|_| self.on != Machine::HERE),
            self.asking.is_none() && self.routing().is_none(),
            inside,
        );
        if self.switcher.waiting(app, &self.rows, &self.keys, &self.named, width) {
            return;
        }
        let connections = self.connections();
        let asked = self.asked(app, &connections);
        let (prompt, about) = match (&self.asking, &asked) {
            (Some((Prompt::Remove { .. }, _)), Some((text, _))) => (wrapped(app, text, inside), Vec::new()),
            (_, Some((text, about))) => {
                (vec![cut_end(app, text, inside)], about.map_or_else(Vec::new, |about| wrapped(app, about, inside)))
            }
            _ => (Vec::new(), Vec::new()),
        };
        self.prompt.visible(!prompt.is_empty()).set_text(prompt.join("\n"));
        self.about.visible(!about.is_empty()).set_text(about.join("\n"));
        let below = prompt.len() + about.len();
        let named = match &self.asking {
            Some((Prompt::Remove { choice, .. }, _)) => {
                choice.draw(app, &self.named, usize::from(width), usize::from(height).saturating_sub(1 + below))
            }
            _ => self.named.row(app, self.switcher.hints(self.keys_now(&connections)), usize::from(width)),
        };
        self.keys.set_text(named);
        self.rows.clear();
        let mut lines: Vec<(Option<Row>, View)> = Vec::new();
        let plain = |text: String, color| View::new(app).row().padding_x(1).child(&Text::new(app, text).fg(color));
        for proxies::Line { row, name, said, failed } in self.lines(&connections) {
            if matches!(row, Row::Connection(_)) {
                lines.push((None, View::new(app).height(1)));
            }
            if row.field() {
                let fields = self.fields(app, &row, &name, &said, &connections);
                lines.extend(fields.into_iter().map(|view| (Some(row.clone()), view)));
            } else {
                let view = self.heading(app, &row, &name, &said);
                lines.push((Some(row), view));
            }
            // Under the connection's fields would part it from them, so what failed shows right under its name.
            for line in failed.iter().flat_map(|why| wrapped(app, why, inside.saturating_sub(FIELD.len()))) {
                lines.push((None, plain(format!("{FIELD}{line}"), theme.error)));
            }
        }
        if connections.is_empty() {
            lines.push((None, View::new(app).height(1)));
            lines.extend(
                wrapped(app, proxies::NONE_YET, inside).into_iter().map(|line| (None, plain(line, theme.muted))),
            );
        }
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + below);
        let at = lines.iter().position(|(row, _)| row.as_ref() == Some(&self.cursor)).unwrap_or(0);
        let count = lines[at..].iter().take_while(|(row, _)| row.as_ref() == Some(&self.cursor)).count();
        let shown = self.window.show(lines.len(), room, Some((self.cursor.clone(), at..at + count)));
        for (row, line) in &lines[shown] {
            if let Some(row) = row {
                self.window.row(line, row.clone());
            }
            self.rows.add(line);
        }
    }

    /// The row that connects a proxy, or a connection's own, with what the machine found at its proxy beside it.
    fn heading(&self, app: &App, row: &Row, name: &str, said: &str) -> View {
        let theme = app.theme();
        let view = self.line(app, row, true);
        let room = usize::from(self.room.width()).saturating_sub(4);
        let said = cut_end(app, &one_line(app, said), room.saturating_sub(columns(app, name).min(room / 2) + 2));
        let taken = if said.is_empty() { 0 } else { columns(app, &said) + 2 };
        let name = cut_end(app, &one_line(app, name), room.saturating_sub(taken));
        view.add(&Text::new(app, name).grow(1.0).wrap(WrapMode::None));
        view.add(&Text::new(app, said).fg(theme.muted).wrap(WrapMode::None));
        view
    }

    fn fields(&self, app: &App, row: &Row, label: &str, said: &str, connections: &[ProxyConnection]) -> Vec<View> {
        let theme = app.theme();
        // Under the mark's two columns, so that a field stands where what failed does.
        let label = if let Row::Mode(id, mode) = row {
            let selected = connections.iter().any(|c| c.id == *id && c.routing == *mode);
            let dot = if selected { "✓" } else { " " };
            format!("{FIELD}{dot} {label:<12}")
        } else {
            format!("{}{label:<16}", &FIELD[2..])
        };
        let indent = columns(app, &label);
        let room = usize::from(self.room.width()).saturating_sub(4 + indent);
        let parts = if matches!(row, Row::Routing(_) | Row::Mode(..) | Row::Key(_)) {
            wrapped(app, said, room.max(1))
        } else {
            vec![cut_end(app, &one_line(app, said), room)]
        };
        parts
            .into_iter()
            .enumerate()
            .map(|(i, part)| {
                let view = self.line(app, row, i == 0);
                let name = if i == 0 { label.as_str() } else { "" };
                let (name_color, value_color) = if matches!(row, Row::Mode(..)) {
                    (theme.foreground, theme.muted)
                } else {
                    (theme.muted, theme.foreground)
                };
                view.add(&Text::new(app, name).width(indent as u16).fg(name_color).wrap(WrapMode::None));
                view.add(&Text::new(app, part).fg(value_color).wrap(WrapMode::None));
                view
            })
            .collect()
    }

    fn line(&self, app: &App, row: &Row, first: bool) -> View {
        let theme = app.theme();
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let chosen = *row == self.cursor;
        if chosen {
            view.bg(theme.highlight_bg);
        }
        view.add(&Text::new(app, if chosen && first { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None));
        view
    }
}

impl Dialog for Proxies {
    fn shown_again(&mut self, _: &App) {
        if let Some((Prompt::Remove { choice, .. }, _)) = &mut self.asking {
            choice.reset();
        }
    }

    fn has_input(&self) -> bool {
        self.asking.as_ref().is_some_and(|(_, text)| !text.is_empty()) || !self.secret.is_empty()
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.stop_asking();
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the proxies", self.named.all())
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.on = self.opening.take().unwrap_or_else(|| around.on());
        self.switcher.connect(app, self.on, around);
        let machine = around.machine_named(app, self.on);
        self.show(app, machine);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if let Some(outcome) = self.switcher.key(key, back) {
            return outcome;
        }
        match Proxies::key(self, app, key, back) {
            Some(Some(change)) => {
                let on = self.on;
                match around.up(on).then(|| around.daemons().change_proxy(on, change).ok()).flatten() {
                    Some(ticket) => {
                        around.hear(ticket);
                        self.changing.push(ticket);
                    }
                    None => {
                        self.tell(app, DROPPED);
                        Proxies::draw(self, app);
                    }
                }
                DialogOutcome::Took
            }
            Some(None) => DialogOutcome::Settings(None),
            None => DialogOutcome::Took,
        }
    }

    /// Does nothing while the view asks for something, which enter would answer.
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let pointed = self.window.pointed(row).filter(|_| self.asking.is_none())?;
        if self.routing().is_some() && !matches!(pointed, Row::Mode(..)) {
            return crate::keys::key_named("escape").map(PointerAction::Press);
        }
        self.cursor = pointed;
        Some(PointerAction::enter())
    }

    fn paste(&mut self, app: &App, text: &str, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        if let Some((Prompt::Edit(ask, _), typed)) = &mut self.asking {
            if ask.masked() {
                self.secret.paste(text);
                if let Some(issue) = self.secret.issue() {
                    self.tell(app, issue);
                }
            } else {
                typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
            }
            Proxies::draw(self, app);
        }
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        Proxies::draw(self, app);
    }
}

/// It draws its machine's connections as the daemon offers them, so that what the machine finds at a proxy shows as it
/// is found, and hears whether the daemon took a change it asked, saying why not where it still shows that machine's.
impl Feature for Proxies {
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let now = (self.on, self.offers.revision());
        if !cx.model().has_keys() {
            return false;
        }
        let changed = self.asking.is_none() && self.switcher.follow(app, self.on, cx);
        if now == self.drawn && !changed {
            return false;
        }
        if changed && let Some(id) = self.routing() {
            self.cursor = Row::Routing(id.to_owned());
        }
        self.drawn = now;
        self.listed(app);
        true
    }

    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, _: &mut dyn Context) {
        let Some(at) = self.changing.iter().position(|asked| *asked == ticket) else { return };
        self.changing.remove(at);
        if let Answer::Response(Response::Refused(reason)) = answer
            && machine == self.on
        {
            self.tell(app, &reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, ProxyReading, ProxyRouting, WorkspaceUpdate};

    #[test]
    fn routing_sends_only_confirmed_changes_to_the_connection_owner() {
        let (app, machines, sent) = among(90, 28, thread_page(earlier()), &["Studio"], |_| Machine::HERE);
        let studio = machines.named("Studio").unwrap();
        let mut said = WorkspaceUpdate::from(WholeList::default());
        if let WorkspaceUpdate::Snapshot { ref mut workspace } = said {
            workspace.proxies.push(ProxyConnection {
                id: "proxy".into(),
                name: "Office".into(),
                address: None,
                enabled: true,
                routing: ProxyRouting::Preferred,
                reading: ProxyReading::NotYetRead,
            });
        }
        app.proxy().send(FromMachine { machine: studio, said }).unwrap();
        settled(&app);
        in_settings(&app, &["Remote machines", "Studio", "Proxies", "Routing"]);
        mark(&app, "Optional");
        app.press("esc");
        // Reopening on the saved choice and accepting it should also leave routing unchanged.
        app.press("enter");
        app.press("enter");
        choose_value(&app, "Routing", "Required");

        let changes = sent
            .borrow()
            .iter()
            .filter_map(|(on, msg)| match msg {
                ClientMessage::ChangeProxy(request) => Some((*on, request.change.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            changes,
            [(studio, ProxyChange::SetRouting { connection: "proxy".into(), routing: ProxyRouting::Required })]
        );
    }
}
