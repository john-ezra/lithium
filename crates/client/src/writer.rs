//! The text generation model: which provider, model and options a machine's daemon writes titles and other text
//! with, chosen from Settings. What it lists, where its cursor goes, what a choice takes, and what it says are written
//! here once, and every app draws it.

use crate::chooser::{Models, favorite_hint};
use crate::daemons::WriterOffer;
use crate::keys::Hint;
use crate::machine::Machine;
use crate::models::provider_name;
use crate::revision::Revision;
use lithium_protocol::{Account, Model, ModelList, OptionValue, Options, Writer};

pub const TITLE: &str = "Text generation model";
pub(crate) const SAME_AS_CONVERSATION: &str = "Same as conversation";
const KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move")];

pub(crate) fn writer_name(accounts: &[Account], agent: &str) -> String {
    let Some(account) = accounts.iter().find(|a| a.id == agent) else { return agent.to_owned() };
    let provider = provider_name(&account.provider);
    if account.name == provider { account.name.clone() } else { format!("{provider} · {}", account.name) }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    Conversation,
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
    Said(String),
    Choice { choice: Choice, name: String, description: String, chosen: bool },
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
    Chose(Option<Writer>),
}

/// What it shows of one machine's writer and where its cursor is.
#[derive(Default)]
pub struct WriterPicker {
    offer: Option<WriterOffer>,
    /// Where the models stood as it showed, which asks for the writer's models afresh: a list from before is not
    /// shown.
    shown_at: Revision,
    on: Machine,
    cursor: Choice,
    refusal: Option<String>,
}

impl WriterPicker {
    pub fn show(&mut self, on: Machine, told: Option<WriterOffer>, models: &impl Models) {
        self.on = on;
        self.shown_at = models.revision();
        self.offer = told;
        self.cursor = self.selected();
        self.refusal = None;
    }

    /// Only a newly confirmed provider needs a model list.
    pub fn told(&mut self, told: WriterOffer) -> Option<&str> {
        let changed = self.agent() != told.agent();
        self.offer = Some(told);
        if !changed {
            return None;
        }
        self.cursor = self.selected();
        self.agent()
    }

    pub fn refused(&mut self, reason: String) {
        self.refusal = Some(reason);
        self.cursor = self.selected();
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    pub fn agent(&self) -> Option<&str> {
        self.offer.as_ref()?.agent()
    }

    fn selected(&self) -> Choice {
        self.agent().map_or(Choice::Conversation, |agent| Choice::Agent(agent.to_owned()))
    }

    /// The key and, on Enter, the choice to send.
    pub fn key(&mut self, key: Key, models: &impl Models, accounts: &[Account]) -> Option<Chosen> {
        self.refusal = None;
        let by: isize = match key {
            Key::Escape => return Some(Chosen::Back),
            Key::Up => -1,
            Key::Down => 1,
            Key::Enter => return self.take(accounts),
        };
        let choices = self.choices(models);
        let at = choices.iter().position(|choice| choice == &self.cursor).unwrap_or(0);
        if !choices.is_empty() {
            self.cursor = choices[at.saturating_add_signed(by).min(choices.len() - 1)].clone();
        }
        None
    }

    /// The choice clicked, counted among the choices, takes the cursor.
    pub fn point(&mut self, at: usize, models: &impl Models) {
        if let Some(choice) = self.choices(models).into_iter().nth(at) {
            self.cursor = choice;
        }
    }

    /// The model under the cursor, whose star the user toggles, by the machine, the agent and its id.
    pub fn starring(&self) -> Option<(Machine, String, String)> {
        let (Some(agent), Choice::Model(model)) = (self.agent(), &self.cursor) else { return None };
        Some((self.on, agent.to_owned(), model.id.clone()))
    }

    fn take(&self, accounts: &[Account]) -> Option<Chosen> {
        let mut writer = self.offer.as_ref()?.writer.clone();
        match &self.cursor {
            // A previous choice may still be on its way to the daemon. Let it decide what is unchanged.
            Choice::Conversation => writer = None,
            Choice::Agent(agent) => {
                if writer.as_ref().is_none_or(|chosen| chosen.agent != *agent) {
                    let account = accounts.iter().find(|account| account.id == *agent);
                    writer = Some(Writer::for_provider(account.map_or(agent, |account| &account.provider), agent));
                }
            }
            Choice::Model(model) => {
                let chosen = writer.as_mut()?;
                if chosen.model.as_ref() == Some(&model.id) {
                    return None;
                }
                (chosen.model, chosen.options) = (Some(model.id.clone()), Options::new());
            }
            Choice::Value(option, value) => {
                writer.as_mut()?.options.insert(option.clone(), value.clone());
            }
        }
        Some(Chosen::Chose(writer))
    }

    fn choices(&self, models: &impl Models) -> Vec<Choice> {
        self.rows(models, &[])
            .into_iter()
            .filter_map(|row| match row {
                Row::Choice { choice, .. } => Some(choice),
                _ => None,
            })
            .collect()
    }

    pub fn on_cursor(&self, choice: &Choice) -> bool {
        &self.cursor == choice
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

    /// Its rows, an account named by its name where one of `accounts` is it.
    pub fn rows(&self, models: &impl Models, accounts: &[Account]) -> Vec<Row> {
        let Some(offer) = &self.offer else { return vec![Row::Said("Asking the daemon who writes.".to_owned())] };
        let choice = |choice: Choice, name: String, description: String, chosen: bool| Row::Choice {
            choice,
            name,
            description,
            chosen,
        };
        let named = |agent: &str| writer_name(accounts, agent);
        let mut rows = Vec::new();
        rows.extend(self.refusal.clone().map(Row::Said));
        rows.push(choice(
            Choice::Conversation,
            SAME_AS_CONVERSATION.to_owned(),
            "A light model from the current provider".to_owned(),
            offer.writer.is_none(),
        ));
        let selected = offer.agent();
        if offer.writers.is_empty() {
            rows.push(Row::Said("Enable a provider in Settings > Providers.".to_owned()));
        } else {
            rows.push(Row::Heading("Override for all conversations on this machine".to_owned()));
            for agent in &offer.writers {
                rows.push(choice(Choice::Agent(agent.clone()), named(agent), String::new(), selected == Some(agent)));
            }
        }
        let Some(writer) = &offer.writer else { return rows };
        let Some(agent) = selected else {
            rows.push(Row::Said(format!("{} is unavailable.", named(&writer.agent))));
            return rows;
        };
        rows.push(Row::Heading("Model".to_owned()));
        let fresh = models.listed_at(self.on, agent).is_some_and(|at| at > self.shown_at);
        let list = fresh.then(|| models.list(self.on, agent)).flatten();
        let (all_models, default, options_map) = match list.as_deref() {
            None => {
                rows.push(Row::Said("Asking the provider which models it offers.".to_owned()));
                return rows;
            }
            Some(ModelList::Unavailable { reason }) => {
                rows.push(Row::Said(if reason.is_empty() { "Models unavailable.".to_owned() } else { reason.clone() }));
                return rows;
            }
            Some(ModelList::Listed { models, options, default, .. }) => (models, default, options),
        };
        if all_models.is_empty() {
            rows.push(Row::Said("The provider lists none.".to_owned()));
        }
        let mut listed: Vec<&Model> = all_models.iter().collect();
        listed.sort_by_key(|model| !models.favorite(self.on, agent, &model.id));
        let current = writer.model.as_deref().or(default.as_deref());
        let options = current.and_then(|id| options_map.get(id)).map(Vec::as_slice).unwrap_or(&[]);
        for model in listed {
            let chosen = current == Some(model.id.as_str());
            let mut name = model.name.clone();
            if models.favorite(self.on, agent, &model.id) {
                name = format!("★ {name}");
            }
            let description = model.description.clone();
            rows.push(choice(Choice::Model(model.clone()), name, description, chosen));
        }
        for option in options {
            rows.push(Row::Heading(option.label.clone()));
            for value in &option.values {
                let chosen = match writer.options.get(&option.id) {
                    Some(chosen) => chosen.id == value.id,
                    None if option.id == "reasoningEffort" => value.id == Writer::CODEX_EFFORT,
                    None => value.default,
                };
                let (name, description) = (value.label.clone(), value.description.clone());
                rows.push(choice(Choice::Value(option.id.clone(), value.clone()), name, description, chosen));
            }
        }
        rows
    }
}
