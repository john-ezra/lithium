use crate::chooser::{ChooserLine, draw_choices};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, SaidIn};
use crate::fit::{one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::chooser::STAR;
use lithium_client::daemons::{Offers, Ticket, WriterOffer};
use lithium_client::keys::Hint;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::models::Catalog;
use lithium_client::response::Response;
use lithium_client::revision::Revision;
use lithium_client::writer::{Chosen, Key, Row, WriterPicker};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

pub struct WriterPage {
    pub view: View,
    title: Text,
    switcher: crate::settings::MachinePicker,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    picker: WriterPicker,
    models: Catalog,
    /// The machine and the offers as it last took the writer from them.
    drawn: (Machine, Revision),
    on: Machine,
    offers: Offers,
    machine: Option<String>,
    window: Window<usize>,
    room: Room,
}

impl WriterPage {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, offers: Offers, models: Catalog) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let switcher = crate::settings::MachinePicker::new(app, clicks);
        let view = dialog::content(app, &title, Some(&switcher.label), &rows, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            switcher,
            rows,
            keys,
            named,
            picker: WriterPicker::default(),
            models,
            drawn: (Machine::HERE, Revision::default()),
            on: Machine::HERE,
            offers,
            machine: None,
            window,
            room: room.clone(),
        }
    }

    pub fn on_machine(&mut self, on: Machine) {
        self.on = on;
    }

    fn show(&mut self, app: &App, on: Machine, told: Option<WriterOffer>, machine: Option<String>) {
        self.picker.show(on, told, &self.models);
        self.machine = machine;
        self.window.to_first();
        self.view.visible(true);
        self.draw(app);
        self.drawn = (on, self.offers.revision());
    }

    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<Chosen> {
        let keys = [("escape", Key::Escape), ("up", Key::Up), ("down", Key::Down), ("enter", Key::Enter)];
        let taken = keys.into_iter().find_map(|(named, taken)| key.matches(named).then_some(taken))?;
        let chosen = self.picker.key(taken, &self.models, &self.offers.accounts(self.picker.on()));
        self.draw(app);
        chosen
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.switcher.label), &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(self.picker.title(None));
        self.switcher.draw(app, self.machine.as_deref().filter(|_| self.picker.on() != Machine::HERE), true, inside);
        if self.switcher.waiting(app, &self.rows, &self.keys, &self.named, width) {
            return;
        }
        self.keys.set_text(self.named.row(
            app,
            self.switcher.hints(self.picker.hints(&self.models)),
            usize::from(width),
        ));
        let accounts = self.offers.accounts(self.picker.on());
        let mut lines = Vec::new();
        for row in self.picker.rows(&self.models, &accounts) {
            match row {
                Row::Heading(heading) => lines.push(ChooserLine::Heading(one_line(app, &heading))),
                Row::Said(said) => {
                    let said = shown_reason(app, &said);
                    lines.extend(wrapped(app, &said, inside).into_iter().map(ChooserLine::Said));
                }
                Row::Choice { choice, name, description, chosen } => lines.push(ChooserLine::Choice {
                    on_cursor: self.picker.on_cursor(&choice),
                    name: one_line(app, &name),
                    description: one_line(app, &description),
                    chosen,
                }),
            }
        }
        let room = usize::from(height).saturating_sub(1 + self.named.rows());
        draw_choices(app, &self.rows, &lines, &self.window, room, inside, &theme);
    }
}

impl Dialog for WriterPage {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the writer", self.named.all())
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        let on = self.on;
        self.switcher.connect(app, on, around);
        let told = around.writer(on);
        let machine = around.machine_named(app, on);
        self.show(app, on, told, machine);
        if let Some(agent) = self.picker.agent()
            && around.up(on)
        {
            let _ = around.daemons().refresh_models(on, agent.to_owned());
        }
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if let Some(outcome) = self.switcher.key(key, back) {
            return outcome;
        }
        let on = self.picker.on();
        if key.matches(STAR)
            && let Some((on, agent, id)) = self.picker.starring()
        {
            around.daemons().toggle_favorite(on, &agent, &id);
            return DialogOutcome::Took;
        }
        match WriterPage::key(self, app, key) {
            Some(Chosen::Chose(writer)) => {
                if around.up(on)
                    && let Ok(ticket) = around.daemons().set_writer(on, writer)
                {
                    around.hear(ticket);
                } else {
                    self.picker.refused(DROPPED.to_owned());
                    self.draw(app);
                }
            }
            None => {}
            Some(Chosen::Back) => return DialogOutcome::Settings(None),
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let at = self.window.pointed(row)?;
        self.picker.point(at, &self.models);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        WriterPage::draw(self, app);
    }
}

/// It takes its machine's writer as the daemon offers it, while it has the keys. It compares nothing of the catalog: a
/// listing of models changes no state of its own, and the screen draws the dialog on top again whenever the library
/// moves.
impl Feature for WriterPage {
    fn heard(&mut self, app: &App, _: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let reason = match answer {
            Answer::Response(Response::Refused(reason)) => reason,
            Answer::Dropped => DROPPED.to_owned(),
            _ => return,
        };
        if machine == self.picker.on() && cx.model().has_keys() {
            self.picker.refused(reason);
            self.draw(app);
        } else {
            cx.queue(Ask::Say(SaidIn::Settings, reason));
        }
    }

    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let on = self.picker.on();
        let now = (on, self.offers.revision());
        if !cx.model().has_keys() {
            return false;
        }
        let changed = self.switcher.follow(app, on, cx);
        if now == self.drawn && !changed {
            return false;
        }
        if let Some(told) = self.offers.of(on).and_then(|offered| offered.writer)
            && let Some(agent) = self.picker.told(told)
            && cx.model().up(on)
        {
            let _ = cx.daemons().refresh_models(on, agent.to_owned());
        }
        self.drawn = now;
        self.draw(app);
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, WorkspaceUpdate, request};

    #[test]
    fn settings_can_clear_a_codex_override_before_its_confirmation_arrives() {
        let (app, sent) = showing(100, 24, earlier());
        let writers = vec!["claude".to_owned(), "codex".to_owned()];
        app.proxy().send(WorkspaceUpdate::Writer { writer: None, writers }).unwrap();
        in_settings(&app, &["This machine", "Providers", "Text generation model"]);
        mark(&app, "codex");
        app.press("enter");
        settled(&app);
        mark(&app, "Same as conversation");
        app.press("enter");
        settled(&app);

        let sent = sent.borrow();
        let choices: Vec<_> = sent
            .iter()
            .filter_map(|sent| match sent {
                ClientMessage::SetWriter(request::SetWriter { writer }) => {
                    Some(writer.as_ref().map(|writer| writer.agent.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(choices, [Some("codex"), None]);
    }
}
