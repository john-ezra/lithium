use crate::chooser::{ChooserLine, draw_choices};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::machine::Machine;
use lithium_protocol::{Account, ClientMessage, Model, ModelList, OptionValue, Options, Writer};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashMap;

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
    models: HashMap<String, ModelList>,
    accounts: Vec<Account>,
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
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &rows, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        let (writer, writers, models, cursor) = (None, Vec::new(), HashMap::new(), None);
        let (accounts, machine) = (Vec::new(), None);
        Self {
            view,
            title,
            rows,
            keys,
            named,
            writer,
            writers,
            models,
            accounts,
            machine,
            cursor,
            window,
            room: room.clone(),
            on: Machine::HERE,
        }
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    fn agent(&self) -> Option<String> {
        self.writer.as_ref().map(|writer| writer.agent.clone())
    }

    fn show(
        &mut self,
        app: &App,
        told: Option<(Writer, Vec<String>)>,
        accounts: Vec<Account>,
        machine: Option<String>,
    ) {
        let (writer, writers) = told.unzip();
        (self.writer, self.writers, self.accounts, self.machine) =
            (writer, writers.unwrap_or_default(), accounts, machine);
        self.models.clear();
        self.cursor = self.writer.as_ref().map(|writer| Choice::Agent(writer.agent.clone()));
        self.window.to_first();
        self.view.visible(true);
        self.draw(app);
    }

    pub fn set_writer(&mut self, writer: Writer, writers: Vec<String>) {
        (self.writer, self.writers) = (Some(writer), writers);
    }

    pub fn accounts(&mut self, accounts: Vec<Account>) {
        self.accounts = accounts;
    }

    fn name<'a>(&'a self, agent: &'a str) -> &'a str {
        self.account(agent).map_or(agent, |account| account.name.as_str())
    }

    fn account(&self, agent: &str) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == agent)
    }

    pub fn listed(&mut self, agent: &str, models: ModelList) {
        self.models.insert(agent.to_owned(), models);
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
                writer = provider_default(self.account(agent).map_or(agent, |account| &account.provider), agent);
            }
            Choice::Model(model) if writer.model.as_ref() == Some(&model.id) => return None,
            Choice::Model(model) => (writer.model, writer.options) = (Some(model.id.clone()), Options::new()),
            Choice::Value(option, value) => {
                writer.options.insert(option.clone(), value.clone());
            }
        }
        Some(writer)
    }

    fn listing(&self) -> (&[Model], Option<&str>, &[lithium_protocol::ModelOption]) {
        let Some(writer) = &self.writer else { return (&[], None, &[]) };
        match self.models.get(&writer.agent) {
            Some(ModelList::Listed { models, options, default, .. }) => {
                let current = writer.model.as_deref().or(default.as_deref());
                let offered = current.and_then(|id| options.get(id));
                (models, current, offered.map_or(&[], Vec::as_slice))
            }
            _ => (&[], None, &[]),
        }
    }

    fn choices(&self) -> Vec<Choice> {
        let (models, _, options) = self.listing();
        let agents = self.writers.iter().cloned().map(Choice::Agent);
        let models = models.iter().cloned().map(Choice::Model);
        let values = options
            .iter()
            .flat_map(|option| option.values.iter().map(move |value| Choice::Value(option.id.clone(), value.clone())));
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
        self.keys.set_text(self.named.row(app, KEYS.to_vec(), usize::from(width)));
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
            let name = one_line(app, self.name(agent));
            lines.push(choice(Choice::Agent(agent.clone()), name, String::new(), chosen));
        }
        lines.push(ChooserLine::Heading("Model".to_owned()));
        let said = match self.models.get(&writer.agent) {
            None => Some("Asking the provider which models it offers.".to_owned()),
            Some(ModelList::Unavailable { reason }) => Some(shown_reason(app, reason)),
            Some(ModelList::Listed { models, .. }) => models.is_empty().then(|| "The provider lists none.".to_owned()),
        };
        lines.extend(said.iter().flat_map(|said| wrapped(app, said, inside)).map(ChooserLine::Said));
        let (models, current, options) = self.listing();
        for model in models {
            let chosen = current == Some(model.id.as_str());
            let (name, description) = (one_line(app, &model.name), one_line(app, &model.description));
            lines.push(choice(Choice::Model(model.clone()), name, description, chosen));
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
        let (told, accounts) = (around.writer(self.on), around.accounts(self.on));
        if let Some((writer, _)) = &told
            && around.up(self.on)
        {
            around.send(self.on, ClientMessage::Models { agent: writer.agent.clone() });
        }
        let machine = around.machine_named(app, self.on);
        self.show(app, told, accounts, machine);
    }

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let (agent, on) = (self.agent(), self.on);
        match WriterPage::key(self, app, key) {
            Some(WriterChoice::Chose(writer)) if around.up(on) => {
                if agent.as_ref() != Some(&writer.agent) {
                    around.send(on, ClientMessage::Models { agent: writer.agent.clone() });
                }
                around.send(on, ClientMessage::SetWriter { writer });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage};

    #[test]
    fn choosing_another_provider_has_it_write_on_its_default_at_once() {
        let (app, sent) = showing(100, 24, earlier());
        let writers = vec!["antigravity".to_owned(), "claude".to_owned(), "codex".to_owned()];
        app.proxy().send(DaemonMessage::Writer { writer: Writer::default(), writers }).unwrap();
        in_settings(&app, &["Providers", "Text generation model"]);
        let model =
            |id: &str, name: &str| Model { id: id.to_owned(), name: name.to_owned(), description: String::new() };
        let models = vec![model("gpt-6-luna", "GPT-6 Luna"), model("gpt-6", "GPT-6")];
        let listed =
            ModelList::Listed { models, options: Default::default(), default: None, resolved: Default::default() };
        app.proxy().send(DaemonMessage::Models { agent: "codex".to_owned(), models: listed }).unwrap();
        let frame = settled(&app);
        app.press("up");
        app.press("enter");
        settled(&app);

        assert!(frame.contains("● GPT-6 Luna"), "{frame}");
        let sent = sent.borrow();
        let chosen = sent.iter().rev().find_map(|sent| match sent {
            ClientMessage::SetWriter { writer } => Some(writer.clone()),
            _ => None,
        });
        assert_eq!(chosen, Some(provider_default("claude", "claude")));
        assert!(sent.iter().any(|sent| matches!(sent, ClientMessage::Models { agent } if agent == "claude")));
    }
}
