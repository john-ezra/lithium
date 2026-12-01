//! The writer, which w in the list shows in its place: who writes the text Lithium has written for the user, a new
//! thread's title, a new worktree's branch's name, a commit's message, and a pull request's title and description, as
//! T3 Code's one setting of its text generation model offers it: the providers that can write, the models the one
//! chosen lists, and the options its provider offers beside the model chosen. Each choice goes to the daemon as it is
//! made, as T3 Code saves a setting as it changes.

use crate::chooser::{Drawn, draw_choices};
use crate::click::{Clicked, Clicks, Pointed};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::{KeysLine, Shown};
use crate::window::Window;
use lithium_protocol::{Account, Model, ModelList, OptionValue, Options, Writer};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashMap;

/// What the user did in the writer.
#[derive(Debug, PartialEq, Eq)]
pub enum Wrote {
    Back,
    /// Chose this to write from now on.
    Chose(Writer),
}

/// One of the writer's choices.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    Agent(String),
    Model(Model),
    /// A value of the option of this id.
    Value(String, OptionValue),
}

/// The keys that work in the writer, the most important first.
const KEYS: &[Hint] =
    &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

pub struct WriterPage {
    pub view: View,
    title: Text,
    rows: View,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// Who writes, and the agents that can, once the daemon has said.
    writer: Option<Writer>,
    writers: Vec<String>,
    /// The models each agent lists, by its name, once the daemon has said.
    models: HashMap<String, ModelList>,
    /// The user's accounts with the providers, each the agent of its id.
    accounts: Vec<Account>,
    /// The name of the machine whose writer shows, where the interface links to more than one.
    machine: Option<String>,
    cursor: Option<Choice>,
    /// Which of the writer's lines show.
    window: Window<usize>,
    theme: Theme,
    /// Where it draws.
    room: Room,
}

/// Who writes once the agent `agent`, an account with the provider named `provider`, is chosen, as T3 Code has each
/// provider write by default: Codex on its text generation model at low effort, Claude on Haiku, by the name Claude's
/// own list gives it, which T3 Code takes as an alias of its default, and Antigravity on the model its sessions run
/// unless told.
fn provider_default(provider: &str, agent: &str) -> Writer {
    let model = match provider {
        "codex" => Writer::default().model,
        "claude" => Some(Model { id: "haiku".to_owned(), name: "Haiku".to_owned(), description: String::new() }),
        _ => None,
    };
    Writer { agent: agent.to_owned(), model, options: Options::new() }
}

impl WriterPage {
    /// A writer, hidden.
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).bg(theme.highlight_bg).child(&title);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&keys);
        view.visible(false);
        named.clicked_in(&keys, Shown::Text);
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
            theme,
            room: room.clone(),
        }
    }

    /// The agent that writes, once the daemon has said.
    pub fn agent(&self) -> Option<String> {
        self.writer.as_ref().map(|writer| writer.agent.clone())
    }

    /// Shows the writer of the machine named `machine` where the interface links to more than one, as its daemon
    /// `told` of it, if it has, with `accounts`, the machine's, its cursor on the provider that writes.
    pub fn show(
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

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Takes it that `writer` writes, and that `writers` can.
    pub fn told(&mut self, writer: Writer, writers: Vec<String>) {
        (self.writer, self.writers) = (Some(writer), writers);
    }

    /// Takes `accounts` as the machine's accounts now.
    pub fn accounts(&mut self, accounts: Vec<Account>) {
        self.accounts = accounts;
    }

    /// The name of the agent `agent`: the account's it is, or else its own.
    fn name<'a>(&'a self, agent: &'a str) -> &'a str {
        self.account(agent).map_or(agent, |account| account.name.as_str())
    }

    fn account(&self, agent: &str) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == agent)
    }

    /// Takes `models` as what the agent `agent` lists.
    pub fn listed(&mut self, agent: &str, models: ModelList) {
        self.models.insert(agent.to_owned(), models);
    }

    /// Acts on `key`, and says what the user did by it, if anything.
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<Wrote> {
        if key.matches("escape") {
            return Some(Wrote::Back);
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
                return Some(Wrote::Chose(taken));
            }
            () => return None,
        };
        if !choices.is_empty() {
            self.cursor = Some(choices[at.saturating_add_signed(by).min(choices.len() - 1)].clone());
        }
        self.draw(app);
        None
    }

    /// Puts the cursor on `row`, if it is one of the choices drawn, as a click on it does, which then does what enter
    /// does there.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        let choice = self.window.pointed(row).and_then(|at| self.choices().into_iter().nth(at))?;
        self.cursor = Some(choice);
        Some(Pointed::enter())
    }

    /// Who writes once `choice` is taken, if anything changes.
    fn taking(&self, choice: &Choice) -> Option<Writer> {
        let mut writer = self.writer.clone()?;
        match choice {
            Choice::Agent(agent) if *agent == writer.agent => return None,
            Choice::Agent(agent) => {
                writer = provider_default(self.account(agent).map_or(agent, |account| &account.provider), agent);
            }
            Choice::Model(model) if writer.model.as_ref().is_some_and(|chosen| chosen.id == model.id) => return None,
            Choice::Model(model) => (writer.model, writer.options) = (Some(model.clone()), Options::new()),
            Choice::Value(option, value) => {
                writer.options.insert(option.clone(), value.clone());
            }
        }
        Some(writer)
    }

    /// The models the agent that writes lists, the id of the one it writes on, which is the model chosen, or else the
    /// one it lists as running on unless told, as T3 Code marks it, and the options listed with that model.
    fn listing(&self) -> (&[Model], Option<&str>, &[lithium_protocol::ModelOption]) {
        let Some(writer) = &self.writer else { return (&[], None, &[]) };
        match self.models.get(&writer.agent) {
            Some(ModelList::Listed { models, options, default, .. }) => {
                let current = writer.model.as_ref().map(|model| model.id.as_str()).or(default.as_deref());
                let offered = current.and_then(|id| options.get(id));
                (models, current, offered.map_or(&[], Vec::as_slice))
            }
            _ => (&[], None, &[]),
        }
    }

    /// The choices, in the order of the writer's lines.
    fn choices(&self) -> Vec<Choice> {
        let (models, _, options) = self.listing();
        let agents = self.writers.iter().cloned().map(Choice::Agent);
        let models = models.iter().cloned().map(Choice::Model);
        let values = options
            .iter()
            .flat_map(|option| option.values.iter().map(move |value| Choice::Value(option.id.clone(), value.clone())));
        agents.chain(models).chain(values).collect()
    }

    /// Draws the writer as it stands, from the line that keeps the cursor in view.
    pub fn draw(&mut self, app: &App) {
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
            let said = Text::new(app, "Asking the daemon who writes.").fg(self.theme.muted).wrap(WrapMode::None);
            self.rows.add(&View::new(app).padding_x(1).child(&said));
            return;
        };
        let choice = |choice: Choice, name: String, description: String, chosen: bool| Drawn::Choice {
            on_cursor: Some(&choice) == self.cursor.as_ref(),
            name,
            description,
            chosen,
        };
        let mut lines = vec![Drawn::Heading("Provider".to_owned())];
        for agent in &self.writers {
            let chosen = *agent == writer.agent;
            let name = one_line(app, self.name(agent));
            lines.push(choice(Choice::Agent(agent.clone()), name, String::new(), chosen));
        }
        lines.push(Drawn::Heading("Model".to_owned()));
        let said = match self.models.get(&writer.agent) {
            None => Some("Asking the provider which models it offers.".to_owned()),
            Some(ModelList::Unavailable { reason }) => Some(shown_reason(app, reason)),
            Some(ModelList::Listed { models, .. }) => models.is_empty().then(|| "The provider lists none.".to_owned()),
        };
        lines.extend(said.iter().flat_map(|said| wrapped(app, said, inside)).map(Drawn::Said));
        let (models, current, options) = self.listing();
        for model in models {
            let chosen = current == Some(model.id.as_str());
            let (name, description) = (one_line(app, &model.name), one_line(app, &model.description));
            lines.push(choice(Choice::Model(model.clone()), name, description, chosen));
        }
        for option in options {
            lines.push(Drawn::Heading(one_line(app, &option.label)));
            for value in &option.values {
                // An option with no value chosen holds its default.
                let chosen = writer.options.get(&option.id).map_or(value.default, |chosen| chosen.id == value.id);
                let (name, description) = (one_line(app, &value.label), one_line(app, &value.description));
                lines.push(choice(Choice::Value(option.id.clone(), value.clone()), name, description, chosen));
            }
        }
        let room = usize::from(height).saturating_sub(2);
        draw_choices(app, &self.rows, &lines, &self.window, room, inside, &self.theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage};

    /// Choosing another provider in the writer has it write at once on what T3 Code has it write on by default, and
    /// asks which models it offers.
    #[test]
    fn choosing_another_provider_has_it_write_on_its_default_at_once() {
        let (app, sent) = showing(100, 24, earlier());
        let writers = vec!["antigravity".to_owned(), "claude".to_owned(), "codex".to_owned()];
        app.proxy().send(DaemonMessage::Writer { writer: Writer::default(), writers }).unwrap();
        app.press("ctrl+t");
        app.press("w");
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
