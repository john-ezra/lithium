//! The text generation model: which provider, model and options a machine's daemon writes titles and other text
//! with, chosen from Settings. What it lists, where its cursor goes, what a choice takes, and what it says are written
//! here once, and every app draws it.

use crate::chooser::{Models, favorite_hint};
use crate::daemons::WriterOffer;
use crate::keys::Hint;
use crate::machine::Machine;
use crate::revision::Revision;
use lithium_protocol::{Account, Model, ModelList, ModelOption, OptionValue, Options, Writer};

pub const TITLE: &str = "Text generation model";
const KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move")];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The agent's name.
    Agent(String),
    Model(Model),
    /// The option's id.
    Value(String, OptionValue),
}

/// A row, top down, as every app shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Heading(String),
    /// Said in place of models.
    Said(String),
    Choice {
        choice: Choice,
        name: String,
        description: String,
        chosen: bool,
    },
}

/// A key it takes, as the app reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Up,
    Down,
    Enter,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Back,
    /// The writer to set, which it now shows as chosen.
    Chose(Writer),
}

/// `haiku` is the name Claude's own model list gives Haiku, an alias of its default.
pub fn provider_default(provider: &str, agent: &str) -> Writer {
    let model = match provider {
        "codex" => Writer::default().model,
        "claude" => Some("haiku".to_owned()),
        _ => None,
    };
    Writer { agent: agent.to_owned(), model, options: Options::new() }
}

/// What it shows of one machine's writer and where its cursor is.
#[derive(Default)]
pub struct WriterPicker {
    writer: Option<Writer>,
    writers: Vec<String>,
    /// Where the models stood as it showed, which asks for the writer's models afresh: a list from before is not
    /// shown.
    shown_at: Revision,
    on: Machine,
    cursor: Option<Choice>,
}

impl WriterPicker {
    /// As it shows for `on`, with the writer the daemon there `told` of; its cursor on the writer's agent.
    pub fn show(&mut self, on: Machine, told: Option<WriterOffer>, models: &impl Models) {
        let (writer, writers) = told.map(|told| (told.writer, told.writers)).unzip();
        (self.on, self.writer, self.writers) = (on, writer, writers.unwrap_or_default());
        self.shown_at = models.revision();
        let agent = self.agent().filter(|agent| self.writers.contains(agent));
        self.cursor = agent.or_else(|| self.writers.first().cloned()).map(Choice::Agent);
    }

    /// As the daemon tells of its writer anew.
    pub fn told(&mut self, told: WriterOffer) {
        (self.writer, self.writers) = (Some(told.writer), told.writers);
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    /// The agent that writes, as the daemon last said or as just chosen.
    pub fn agent(&self) -> Option<String> {
        self.writer.as_ref().map(|writer| writer.agent.clone())
    }

    /// Whether the agent that writes is one the daemon offers to write with, whose models are to be asked for.
    pub fn offered(&self) -> bool {
        self.agent().is_some_and(|agent| self.writers.contains(&agent))
    }

    /// `None` until the agent's models are listed since it showed.
    fn list(&self, models: &impl Models, agent: &str) -> Option<ModelList> {
        if !self.writers.iter().any(|offered| offered == agent) {
            return None;
        }
        let listed = models.listed_at(self.on, agent).is_some_and(|at| at > self.shown_at);
        listed.then(|| models.list(self.on, agent)).flatten()
    }

    /// The key; with Enter, the writer it takes, or nothing where it is the writer already.
    pub fn key(&mut self, key: Key, models: &impl Models, accounts: &[Account]) -> Option<Chosen> {
        let choices = self.choices(models);
        let at = choices.iter().position(|choice| Some(choice) == self.cursor.as_ref()).unwrap_or(0);
        let by: isize = match key {
            Key::Escape => return Some(Chosen::Back),
            Key::Up => -1,
            Key::Down => 1,
            Key::Enter => {
                let taken = self.cursor.as_ref().and_then(|choice| self.taking(choice, accounts))?;
                self.writer = Some(taken.clone());
                return Some(Chosen::Chose(taken));
            }
        };
        if !choices.is_empty() {
            self.cursor = Some(choices[at.saturating_add_signed(by).min(choices.len() - 1)].clone());
        }
        None
    }

    /// The choice clicked, counted among the choices, takes the cursor.
    pub fn point(&mut self, at: usize, models: &impl Models) {
        if let Some(choice) = self.choices(models).into_iter().nth(at) {
            self.cursor = Some(choice);
        }
    }

    /// The model under the cursor, which `f` stars or not, by the machine, the agent and its id.
    pub fn starring(&self) -> Option<(Machine, String, String)> {
        let (Some(agent), Some(Choice::Model(model))) = (self.agent(), &self.cursor) else { return None };
        Some((self.on, agent, model.id.clone()))
    }

    fn taking(&self, choice: &Choice, accounts: &[Account]) -> Option<Writer> {
        let mut writer = self.writer.clone()?;
        match choice {
            Choice::Agent(agent) if *agent == writer.agent => return None,
            Choice::Agent(agent) => {
                let account = accounts.iter().find(|account| account.id == *agent);
                writer = provider_default(account.map_or(agent, |account| &account.provider), agent);
            }
            Choice::Model(model) if writer.model.as_ref() == Some(&model.id) => return None,
            Choice::Model(model) => (writer.model, writer.options) = (Some(model.id.clone()), Options::new()),
            Choice::Value(option, value) => {
                writer.options.insert(option.clone(), value.clone());
            }
        }
        Some(writer)
    }

    fn listing(&self, models: &impl Models) -> (Vec<Model>, Option<String>, Vec<ModelOption>) {
        let Some(writer) = &self.writer else { return Default::default() };
        match self.list(models, &writer.agent) {
            Some(ModelList::Listed { models: mut listed, mut options, default, .. }) => {
                listed.sort_by_key(|model| !models.favorite(self.on, &writer.agent, &model.id));
                let current = writer.model.clone().or(default);
                let offered = current.as_ref().and_then(|id| options.remove(id));
                (listed, current, offered.unwrap_or_default())
            }
            _ => Default::default(),
        }
    }

    /// Its choices, top down.
    pub fn choices(&self, models: &impl Models) -> Vec<Choice> {
        let (listed, _, options) = self.listing(models);
        let agents = self.writers.iter().cloned().map(Choice::Agent);
        let listed = listed.into_iter().map(Choice::Model);
        let values = options
            .into_iter()
            .flat_map(|option| option.values.into_iter().map(move |value| Choice::Value(option.id.clone(), value)));
        agents.chain(listed).chain(values).collect()
    }

    pub fn on_cursor(&self, choice: &Choice) -> bool {
        self.cursor.as_ref() == Some(choice)
    }

    /// `machine` is the machine's name, where it is not this one.
    pub fn title(&self, machine: Option<&str>) -> String {
        machine.map_or_else(|| TITLE.to_owned(), |on| format!("{TITLE} on {on}"))
    }

    pub fn hints(&self, models: &impl Models) -> Vec<Hint> {
        let mut keys = KEYS.to_vec();
        if let Some((on, agent, id)) = self.starring() {
            keys.insert(1, favorite_hint(models.favorite(on, &agent, &id)));
        }
        keys
    }

    /// Said where it does not yet know who writes.
    pub fn asking(&self) -> Option<&'static str> {
        self.writer.is_none().then_some("Asking the daemon who writes.")
    }

    /// Its rows, an account named by its name where one of `accounts` is it.
    pub fn rows(&self, models: &impl Models, accounts: &[Account]) -> Vec<Row> {
        let Some(writer) = &self.writer else { return Vec::new() };
        let choice = |choice: Choice, name: String, description: String, chosen: bool| Row::Choice {
            choice,
            name,
            description,
            chosen,
        };
        let named =
            |agent: &str| accounts.iter().find(|a| a.id == agent).map_or_else(|| agent.to_owned(), |a| a.name.clone());
        let mut rows = vec![Row::Heading("Provider".to_owned())];
        for agent in &self.writers {
            rows.push(choice(Choice::Agent(agent.clone()), named(agent), String::new(), *agent == writer.agent));
        }
        rows.push(Row::Heading("Model".to_owned()));
        let said = match self.list(models, &writer.agent).as_ref() {
            None if self.writers.is_empty() => Some("Enable a provider in Settings > Providers.".to_owned()),
            None if !self.writers.contains(&writer.agent) => {
                Some("Choose an enabled provider for text generation.".to_owned())
            }
            None => Some("Asking the provider which models it offers.".to_owned()),
            Some(ModelList::Unavailable { reason }) if reason.is_empty() => {
                Some("the reason given shows as nothing".to_owned())
            }
            Some(ModelList::Unavailable { reason }) => Some(reason.clone()),
            Some(ModelList::Listed { models, .. }) => models.is_empty().then(|| "The provider lists none.".to_owned()),
        };
        rows.extend(said.map(Row::Said));
        let (listed, current, options) = self.listing(models);
        for model in listed {
            let chosen = current.as_ref() == Some(&model.id);
            let mut name = model.name.clone();
            if models.favorite(self.on, &writer.agent, &model.id) {
                name = format!("★ {name}");
            }
            let description = model.description.clone();
            rows.push(choice(Choice::Model(model), name, description, chosen));
        }
        for option in options {
            rows.push(Row::Heading(option.label.clone()));
            for value in &option.values {
                let chosen = writer.options.get(&option.id).map_or(value.default, |chosen| chosen.id == value.id);
                let (name, description) = (value.label.clone(), value.description.clone());
                rows.push(choice(Choice::Value(option.id.clone(), value.clone()), name, description, chosen));
            }
        }
        rows
    }
}
