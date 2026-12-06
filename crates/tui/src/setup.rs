//! A project's setup command, set as T3 Code sets the script that runs when a worktree is made: the command, and
//! whether the agent waits for it to finish.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogKind, DialogOpen, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature};
use crate::fit::{cut_end, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::{Hint, key_named};
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_protocol::{ClientMessage, DaemonMessage, Project, ProjectAction};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

pub enum SetupChoice {
    Back,
    /// The project's actions as they are to be kept, the setup command among them or gone.
    Actions(Vec<ProjectAction>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Command,
    Waits,
}

const COMMAND_KEYS: &[Hint] = &[Hint::own("enter", "save"), Hint::own("↑↓", "field"), Hint::own("esc", "cancel")];
const WAITS_KEYS: &[Hint] = &[
    Hint::own("enter", "save"),
    Hint::own("space", "on or off"),
    Hint::own("↑↓", "field"),
    Hint::own("esc", "cancel"),
];

const SAID: &str = "Runs in each new worktree made for a thread of this project, with LITHIUM_PROJECT_ROOT and \
                    LITHIUM_WORKTREE_PATH set. Leave it empty to run nothing.";

const WAITS: &str = "Wait for it to finish before the agent starts";

/// The name T3 Code gives the script it makes for this.
const NAMED: &str = "Setup";

pub struct SetupPage {
    pub view: View,
    title: Text,
    said: Text,
    command_mark: Text,
    command: Input,
    waits_text: Text,
    keys: Text,
    pub named: KeysLine,
    rows: Window<Field>,
    field: Field,
    waits: bool,
    /// As the project held them when the page opened.
    actions: Vec<ProjectAction>,
    room: Room,
    /// Whose setup command shows.
    project: Option<ProjectAt>,
    /// The tickets that a setup command saved comes back under.
    saving: Vec<Ticket>,
}

impl SetupPage {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let said = Text::new(app, "").padding_x(1).margin_edge(Edge::Bottom, 1);
        let command_mark = Text::new(app, "").shrink(0.0).wrap(WrapMode::None);
        let command = Input::new(app).placeholder("npm ci").grow(1.0);
        let command_row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let command_row = command_row.child(&command_mark).child(&command);
        let waits_text = Text::new(app, "").padding_x(1).wrap(WrapMode::None);
        let body = View::new(app).column().child(&said).child(&command_row).child(&waits_text);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let rows = Window::new(clicks);
        rows.row(&command_row, Field::Command);
        rows.row(&waits_text, Field::Waits);
        Self {
            view,
            title,
            said,
            command_mark,
            command,
            waits_text,
            keys,
            named,
            rows,
            field: Field::Command,
            waits: false,
            actions: Vec::new(),
            room: room.clone(),
            project: None,
            saving: Vec::new(),
        }
    }

    /// `name` is the project's as the list shows it.
    pub fn show(&mut self, app: &App, id: ProjectAt, project: &Project, name: &str) {
        self.project = Some(id);
        let setup = project.setup();
        self.command.set_value(setup.map_or("", |setup| setup.command.as_str()));
        self.waits = setup.is_some_and(|setup| setup.agent_waits);
        self.actions = project.actions.clone();
        self.field = Field::Command;
        self.title.set_text(format!("Setup command · {name}"));
        self.view.visible(true);
        self.command.focus();
        self.draw(app);
    }

    /// What is typed goes to the command.
    pub fn passes(&self, key: &KeyEvent) -> bool {
        let ours = ["enter", "escape", "up", "down", "tab", "shift+tab", "ctrl+c"];
        self.field == Field::Command && !ours.iter().any(|ours| key.matches(*ours))
    }

    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<SetupChoice> {
        match () {
            () if key.matches("escape") => return Some(SetupChoice::Back),
            () if key.matches("enter") => return Some(SetupChoice::Actions(self.actions())),
            () if key.matches("up") || key.matches("shift+tab") => self.field = Field::Command,
            () if key.matches("down") || key.matches("tab") => self.field = Field::Waits,
            () if self.field == Field::Waits && key.matches("space") => self.waits = !self.waits,
            () => return None,
        }
        if self.field == Field::Command {
            self.command.focus()
        } else {
            app.blur()
        }
        self.draw(app);
        None
    }

    /// The setup command keeps its id and whatever else the project's record says of it; a new one is named as T3
    /// Code names it.
    fn actions(&self) -> Vec<ProjectAction> {
        let command = self.command.value().trim().to_owned();
        let mut actions = self.actions.clone();
        let at = actions.iter().position(|action| action.run_on_worktree_create);
        match (at, command.is_empty()) {
            (Some(at), true) => {
                actions.remove(at);
            }
            (Some(at), false) => (actions[at].command, actions[at].agent_waits) = (command, self.waits),
            (None, true) => {}
            (None, false) => {
                let taken = |id: &str| actions.iter().any(|action| action.id == id);
                let id = (1..).map(|n| if n == 1 { "setup".to_owned() } else { format!("setup-{n}") });
                let id = id.into_iter().find(|id| !taken(id)).expect("some id is free");
                let (name, run_on_worktree_create, agent_waits) = (NAMED.to_owned(), true, self.waits);
                actions.push(ProjectAction { id, name, command, run_on_worktree_create, agent_waits });
            }
        }
        actions
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.command.in_theme(&theme);
        let width = usize::from(self.room.width());
        let inside = width.saturating_sub(2);
        self.said.set_text(wrapped(app, SAID, inside).join("\n")).fg(theme.muted);
        let chosen = |field| if self.field == field { "› " } else { "  " };
        self.command_mark.set_text(chosen(Field::Command)).fg(theme.foreground);
        let check = if self.waits { "[x]" } else { "[ ]" };
        let waits = cut_end(app, &format!("{}{check} {WAITS}", chosen(Field::Waits)), inside);
        let color = if self.field == Field::Waits { theme.foreground } else { theme.muted };
        self.waits_text.set_text(waits).fg(color);
        let keys = if self.field == Field::Command { COMMAND_KEYS } else { WAITS_KEYS };
        self.keys.set_text(self.named.row(app, keys.to_vec(), width));
    }
}

impl Dialog for SetupPage {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the setup command", self.named.all())
    }

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if self.passes(key) {
            return DialogOutcome::Passed;
        }
        match SetupPage::key(self, app, key) {
            Some(SetupChoice::Back) => DialogOutcome::Settings(None),
            Some(SetupChoice::Actions(actions)) => {
                let project = self.project.expect("the setup command shows only of a project");
                let set = ClientMessage::SetProjectActions { project: project.id, actions };
                match around.ask(project.machine, set) {
                    Some(ticket) => {
                        self.saving.push(ticket);
                        DialogOutcome::Settings(None)
                    }
                    None => DialogOutcome::Settings(Some("Not saved, as the daemon could not be reached.")),
                }
            }
            None => DialogOutcome::Took,
        }
    }

    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        let field = self.rows.pointed(row)?;
        self.field = field;
        if field == Field::Command {
            self.command.focus()
        } else {
            app.blur()
        }
        Some(if field == Field::Waits {
            key_named("space").map_or(PointerAction::Marked, PointerAction::Press)
        } else {
            PointerAction::Marked
        })
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        SetupPage::draw(self, app);
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }
}

/// It owns no command yet, but hears whether the daemon kept a setup command saved, and says why not in Settings, which
/// the page goes back to on saving, or, once Settings no longer shows, on the page.
impl Feature for SetupPage {
    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(at) = self.saving.iter().position(|asked| *asked == ticket) else { return };
        self.saving.remove(at);
        let reason = match answer {
            Answer::Said(DaemonMessage::Refused { reason }) => reason.as_str(),
            Answer::Dropped => DROPPED,
            _ => return,
        };
        let said = format!("Cannot keep its setup command: {}", shown_reason(app, reason));
        match cx.model().over() {
            Some(DialogKind::Settings) => cx.queue(Ask::OpenDialog(DialogOpen::SettingsSays(said))),
            _ => cx.note(said),
        }
    }
}
