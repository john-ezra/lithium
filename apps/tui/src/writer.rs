use crate::chooser::{ChooserLine, draw_choices};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Context, Feature};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::daemons::{Offers, WriterOffer};
use lithium_client::keys::Hint;
use lithium_client::machine::Machine;
use lithium_client::models::Catalog;
use lithium_client::revision::Revision;
use lithium_client::writer::{Chosen, Key, Row, WriterPicker};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

pub struct WriterPage {
    pub view: View,
    title: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    picker: WriterPicker,
    models: Catalog,
    /// The machine and the offers as it last took the writer from them.
    drawn: (Machine, Revision),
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
        let view = dialog::content(app, &title, None, &rows, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            rows,
            keys,
            named,
            picker: WriterPicker::default(),
            models,
            drawn: (Machine::HERE, Revision::default()),
            offers,
            machine: None,
            window,
            room: room.clone(),
        }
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
        dialog::apply_theme(app, &self.title, None, &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(cut_end(app, &self.picker.title(self.machine.as_deref()), inside));
        self.keys.set_text(self.named.row(app, self.picker.hints(&self.models), usize::from(width)));
        if let Some(asking) = self.picker.asking() {
            self.rows.clear();
            let said = Text::new(app, asking).fg(theme.muted).wrap(WrapMode::None);
            self.rows.add(&View::new(app).padding_x(1).child(&said));
            return;
        }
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
        let on = around.on();
        let told = around.writer(on);
        if let Some(WriterOffer { writer, writers }) = &told
            && writers.contains(&writer.agent)
            && around.up(on)
        {
            let _ = around.daemons().refresh_models(on, writer.agent.clone());
        }
        let machine = around.machine_named(app, on);
        self.show(app, on, told, machine);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let (agent, on) = (self.picker.agent(), self.picker.on());
        if key.matches("f")
            && let Some((on, agent, id)) = self.picker.starring()
        {
            around.daemons().toggle_favorite(on, &agent, &id);
            return DialogOutcome::Took;
        }
        match WriterPage::key(self, app, key) {
            Some(Chosen::Chose(writer)) if around.up(on) => {
                if agent.as_ref() != Some(&writer.agent) {
                    let _ = around.daemons().refresh_models(on, writer.agent.clone());
                }
                let _ = around.daemons().set_writer(on, writer);
            }
            Some(Chosen::Chose(_)) | None => {}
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
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        // Only an offer the daemon made since overrides the writer just chosen here.
        let on = self.picker.on();
        let now = (on, self.offers.revision());
        if now == self.drawn || !cx.model().has_keys() {
            return false;
        }
        if let Some(told) = self.offers.of(on).and_then(|offered| offered.writer) {
            self.picker.told(told);
        }
        self.drawn = now;
        self.draw(app);
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_client::data::{Model, ModelList, Writer};
    use lithium_client::writer::provider_default;
    use lithium_protocol::request;
    use lithium_protocol::{ClientMessage, WorkspaceUpdate};

    #[test]
    fn choosing_another_provider_has_it_write_on_its_default_at_once() {
        let (app, sent) = showing(100, 24, earlier());
        let writers = vec!["antigravity".to_owned(), "claude".to_owned(), "codex".to_owned()];
        app.proxy().send(WorkspaceUpdate::Writer { writer: Writer::default(), writers }).unwrap();
        in_settings(&app, &["Providers", "This machine", "Text generation model"]);
        let model =
            |id: &str, name: &str| Model { id: id.to_owned(), name: name.to_owned(), description: String::new() };
        let models = vec![model("gpt-6-luna", "GPT-6 Luna"), model("gpt-6", "GPT-6")];
        let listed =
            ModelList::Listed { models, options: Default::default(), default: None, resolved: Default::default() };
        app.proxy().send(models_offered("codex", listed)).unwrap();
        let frame = settled(&app);
        app.press("up");
        app.press("enter");
        settled(&app);

        assert!(frame.contains("● GPT-6 Luna"), "{frame}");
        let sent = sent.borrow();
        let chosen = sent.iter().rev().find_map(|sent| match sent {
            ClientMessage::SetWriter(request::SetWriter { writer }) => Some(writer.clone()),
            _ => None,
        });
        assert_eq!(chosen, Some(provider_default("claude", "claude")));
        assert!(
            sent.iter()
                .any(|sent| matches!(sent, ClientMessage::Models(request::Models { agent }) if agent == "claude"))
        );
    }
}
