use crate::chooser::{ChooserLine, draw_choices, favorite_hint};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Context, Feature};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::daemons::{Offers, WriterOffer};
use lithium_client::data::{Account, Model, ModelList, ModelOption, OptionValue, Options, Writer};
use lithium_client::machine::Machine;
use lithium_client::models::Catalog;
use lithium_client::revision::Revision;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

#[derive(Debug, PartialEq, Eq)]
pub enum WriterChoice {
    Back,
    Chose(Writer),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    Agent(String),
    Model(Model),
    Value(String, OptionValue),
}

const KEYS: &[Hint] =
    &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

pub struct WriterPage {
    pub view: View,
    title: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    writer: Option<Writer>,
    writers: Vec<String>,
    models: Catalog,
    /// Where the catalog stood as the page showed, which asks for the writer's models afresh: a list from before is not
    /// shown.
    shown_at: Revision,
    /// The machine and the offers as it last took the writer from them.
    drawn: (Machine, Revision),
    offers: Offers,
    machine: Option<String>,
    cursor: Option<Choice>,
    window: Window<usize>,
    room: Room,
    /// Whose daemon's writer shows.
    on: Machine,
}

/// `haiku` is the name Claude's own model list gives Haiku, an alias of its default.
fn provider_default(provider: &str, agent: &str) -> Writer {
    let model = match provider {
        "codex" => Writer::default().model,
        "claude" => Some("haiku".to_owned()),
        _ => None,
    };
    Writer { agent: agent.to_owned(), model, options: Options::new() }
}

impl WriterPage {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, offers: Offers, models: Catalog) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &rows, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        let (writer, writers, cursor, machine) = (None, Vec::new(), None, None);
        Self {
            view,
            title,
            rows,
            keys,
            named,
            writer,
            writers,
            models,
            shown_at: Revision::default(),
            drawn: (Machine::HERE, Revision::default()),
            offers,
            machine,
            cursor,
            window,
            room: room.clone(),
            on: Machine::HERE,
        }
    }

    fn agent(&self) -> Option<String> {
        self.writer.as_ref().map(|writer| writer.agent.clone())
    }

    fn show(&mut self, app: &App, told: Option<WriterOffer>, machine: Option<String>) {
        let (writer, writers) = told.map(|told| (told.writer, told.writers)).unzip();
        (self.writer, self.writers, self.machine) = (writer, writers.unwrap_or_default(), machine);
        self.shown_at = self.models.revision();
        self.cursor = self
            .agent()
            .filter(|agent| self.writers.contains(agent))
            .or_else(|| self.writers.first().cloned())
            .map(Choice::Agent);
        self.window.to_first();
        self.view.visible(true);
        self.draw(app);
        self.drawn = (self.on, self.offers.revision());
    }

    fn name(&self, agent: &str) -> String {
        self.account(agent).map_or_else(|| agent.to_owned(), |account| account.name)
    }

    fn account(&self, agent: &str) -> Option<Account> {
        self.offers.accounts(self.on).into_iter().find(|account| account.id == agent)
    }

    /// `None` until the agent's models are listed since the page showed.
    fn list(&self, agent: &str) -> Option<ModelList> {
        if !self.writers.iter().any(|offered| offered == agent) {
            return None;
        }
        let listed = self.models.listed_at(self.on, agent).is_some_and(|at| at > self.shown_at);
        listed.then(|| self.models.list(self.on, agent)).flatten()
    }

    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<WriterChoice> {
        if key.matches("escape") {
            return Some(WriterChoice::Back);
        }
        let choices = self.choices();
        let at = choices.iter().position(|choice| Some(choice) == self.cursor.as_ref()).unwrap_or(0);
        let by: isize = match () {
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("enter") => {
                let taken = self.cursor.as_ref().and_then(|choice| self.taking(choice))?;
                self.writer = Some(taken.clone());
                self.draw(app);
                return Some(WriterChoice::Chose(taken));
            }
            () => return None,
        };
        if !choices.is_empty() {
            self.cursor = Some(choices[at.saturating_add_signed(by).min(choices.len() - 1)].clone());
        }
        self.draw(app);
        None
    }

    fn taking(&self, choice: &Choice) -> Option<Writer> {
        let mut writer = self.writer.clone()?;
        match choice {
            Choice::Agent(agent) if *agent == writer.agent => return None,
            Choice::Agent(agent) => {
                let account = self.account(agent);
                writer = provider_default(account.as_ref().map_or(agent, |account| &account.provider), agent);
            }
            Choice::Model(model) if writer.model.as_ref() == Some(&model.id) => return None,
            Choice::Model(model) => (writer.model, writer.options) = (Some(model.id.clone()), Options::new()),
            Choice::Value(option, value) => {
                writer.options.insert(option.clone(), value.clone());
            }
        }
        Some(writer)
    }

    fn listing(&self) -> (Vec<Model>, Option<String>, Vec<ModelOption>) {
        let Some(writer) = &self.writer else { return Default::default() };
        match self.list(&writer.agent) {
            Some(ModelList::Listed { mut models, mut options, default, .. }) => {
                models.sort_by_key(|model| !self.models.favorite(self.on, &writer.agent, &model.id));
                let current = writer.model.clone().or(default);
                let offered = current.as_ref().and_then(|id| options.remove(id));
                (models, current, offered.unwrap_or_default())
            }
            _ => Default::default(),
        }
    }

    fn choices(&self) -> Vec<Choice> {
        let (models, _, options) = self.listing();
        let agents = self.writers.iter().cloned().map(Choice::Agent);
        let models = models.into_iter().map(Choice::Model);
        let values = options
            .into_iter()
            .flat_map(|option| option.values.into_iter().map(move |value| Choice::Value(option.id.clone(), value)));
        agents.chain(models).chain(values).collect()
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let title = self
            .machine
            .as_ref()
            .map_or_else(|| "Text generation model".to_owned(), |on| format!("Text generation model on {on}"));
        self.title.set_text(cut_end(app, &title, inside));
        let mut keys = KEYS.to_vec();
        if let (Some(writer), Some(Choice::Model(model))) = (&self.writer, &self.cursor) {
            keys.insert(1, favorite_hint(self.models.favorite(self.on, &writer.agent, &model.id)));
        }
        self.keys.set_text(self.named.row(app, keys, usize::from(width)));
        let Some(writer) = &self.writer else {
            self.rows.clear();
            let said = Text::new(app, "Asking the daemon who writes.").fg(theme.muted).wrap(WrapMode::None);
            self.rows.add(&View::new(app).padding_x(1).child(&said));
            return;
        };
        let choice = |choice: Choice, name: String, description: String, chosen: bool| ChooserLine::Choice {
            on_cursor: Some(&choice) == self.cursor.as_ref(),
            name,
            description,
            chosen,
        };
        let mut lines = vec![ChooserLine::Heading("Provider".to_owned())];
        for agent in &self.writers {
            let chosen = *agent == writer.agent;
            let name = one_line(app, &self.name(agent));
            lines.push(choice(Choice::Agent(agent.clone()), name, String::new(), chosen));
        }
        lines.push(ChooserLine::Heading("Model".to_owned()));
        let said = match self.list(&writer.agent).as_ref() {
            None if self.writers.is_empty() => Some("Enable a provider in Settings > Providers.".to_owned()),
            None if !self.writers.contains(&writer.agent) => {
                Some("Choose an enabled provider for text generation.".to_owned())
            }
            None => Some("Asking the provider which models it offers.".to_owned()),
            Some(ModelList::Unavailable { reason }) => Some(shown_reason(app, reason)),
            Some(ModelList::Listed { models, .. }) => models.is_empty().then(|| "The provider lists none.".to_owned()),
        };
        lines.extend(said.iter().flat_map(|said| wrapped(app, said, inside)).map(ChooserLine::Said));
        let (models, current, options) = self.listing();
        for model in models {
            let chosen = current.as_ref() == Some(&model.id);
            let mut name = one_line(app, &model.name);
            if self.models.favorite(self.on, &writer.agent, &model.id) {
                name = format!("★ {name}");
            }
            let description = one_line(app, &model.description);
            lines.push(choice(Choice::Model(model), name, description, chosen));
        }
        for option in options {
            lines.push(ChooserLine::Heading(one_line(app, &option.label)));
            for value in &option.values {
                let chosen = writer.options.get(&option.id).map_or(value.default, |chosen| chosen.id == value.id);
                let (name, description) = (one_line(app, &value.label), one_line(app, &value.description));
                lines.push(choice(Choice::Value(option.id.clone(), value.clone()), name, description, chosen));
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
        self.on = around.on();
        let told = around.writer(self.on);
        if let Some(WriterOffer { writer, writers }) = &told
            && writers.contains(&writer.agent)
            && around.up(self.on)
        {
            let _ = around.daemons().refresh_models(self.on, writer.agent.clone());
        }
        let machine = around.machine_named(app, self.on);
        self.show(app, told, machine);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let (agent, on) = (self.agent(), self.on);
        if key.matches("f")
            && let (Some(agent), Some(Choice::Model(model))) = (&agent, &self.cursor)
        {
            around.daemons().toggle_favorite(on, agent, &model.id);
            return DialogOutcome::Took;
        }
        match WriterPage::key(self, app, key) {
            Some(WriterChoice::Chose(writer)) if around.up(on) => {
                if agent.as_ref() != Some(&writer.agent) {
                    let _ = around.daemons().refresh_models(on, writer.agent.clone());
                }
                let _ = around.daemons().set_writer(on, writer);
            }
            Some(WriterChoice::Chose(_)) | None => {}
            Some(WriterChoice::Back) => return DialogOutcome::Settings(None),
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let choice = self.window.pointed(row).and_then(|at| self.choices().into_iter().nth(at))?;
        self.cursor = Some(choice);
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
        let now = (self.on, self.offers.revision());
        if now == self.drawn || !cx.model().has_keys() {
            return false;
        }
        if let Some(WriterOffer { writer, writers }) = self.offers.of(self.on).and_then(|offered| offered.writer) {
            (self.writer, self.writers) = (Some(writer), writers);
        }
        self.drawn = now;
        self.draw(app);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{ClientMessage, WorkspaceUpdate};

    #[test]
    fn choosing_another_provider_has_it_write_on_its_default_at_once() {
        let (app, sent) = showing(100, 24, earlier());
        let writers = vec!["antigravity".to_owned(), "claude".to_owned(), "codex".to_owned()];
        app.proxy().send(WorkspaceUpdate::Writer { writer: Writer::default(), writers }).unwrap();
        in_settings(&app, &["Providers", "Text generation model"]);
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
