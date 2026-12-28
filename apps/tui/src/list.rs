//! The projects list owns focus and the daemon tickets for its commands. The rows remember their order across
//! changes to the daemon's copy. Prompts and confirmations share a popup, but only the latter authorize deletion.

mod display;
mod projects;
mod prompts;
mod question;
mod removal;
mod rows;
#[cfg(test)]
mod tests;

use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::composer;
use crate::dialog::{self, AnchoredPopup, Layer};
use crate::feature::{Answer, Ask, Context, Feature, Model, Tone, down_word};
use crate::fit::{one_line, shown_reason, wrapped, wrapped_within};
use crate::frame::Room;
use crate::keys;
use crate::keys_line::KeysLine;
use crate::not_loaded;
use crate::window::Window;
pub use display::{StandingWord, branch_shown, standing_word};
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::data::{OrganizeAction, Thread};
pub use lithium_client::group::PickableProject;
use lithium_client::group::{GroupKey, Grouping};
use lithium_client::keys::{Command, CommandPlace, Hint, KeyContext, KeyResolution, Keys};
use lithium_client::link::{DROPPED, UNREACHED};
pub use lithium_client::listing::REMOVE_DROPPED;
use lithium_client::listing::{self, Chosen, Shelving};
pub(crate) use lithium_client::listing::{DraftId, Spot};
use lithium_client::machine::{Machine, Machines, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::{RetitleOutcome, ThreadResponse};
pub use lithium_client::standing::ThreadStanding;
pub use lithium_client::thread_list::projects_in_order;
use lithium_client::thread_list::{ListCopy, ThreadList};
use lithium_client::unsent::Aside;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
pub use projects::{NO_START_ON_MACHINE, OnMachine};
use prompts::ListPrompt;
use question::Question;
use removal::Removal;
use rows::Rows;
pub(crate) use rows::choice;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Debug, PartialEq, Eq)]
pub enum ListChoice {
    Draft(DraftId),
    Open(ThreadAt),
    Resume(GroupKey),
    LeftArchive,
    /// The command runs as every feature's does, through the shell: the list's own, or another's its key ran.
    Run(Command),
}

/// What the list asked of a daemon, kept by the ticket its answer comes back under.
enum Awaiting {
    Organize {
        thread: ThreadAt,
        change: OrganizeAction,
        /// The page leaves a thread settled or archived while it shows: for a thread settled, for the first open thread
        /// of those listed after it as they stood when it was asked, since it then leaves its row, and for a thread
        /// archived, for none.
        leaving: Option<Vec<ThreadAt>>,
    },
    Prompt(prompts::Request),
    Removal(removal::Request),
    /// With the thread's title, which the project takes.
    TurnIntoProject(String),
    NoProject,
    Retitle,
}

/// What the page shows, as the list last saw it, which a folder typed from `.` starts from.
struct Page {
    machine: Machine,
    project: Option<ProjectAt>,
    folder: String,
}

pub use lithium_client::unsent::Parked;

pub struct List {
    pub view: View,
    room: Room,
    column: bool,
    keyboard: bool,
    bar: View,
    title: Text,
    status: Text,
    body: View,
    foot: View,
    said: Option<StatusLine>,
    removal: Removal,
    shelving: Option<Shelving>,
    awaiting: HashMap<Ticket, Awaiting>,
    asking: Option<ListPrompt>,
    first_project: bool,
    pub popup: Layer,
    pub menu: AnchoredPopup,
    /// The menu's entries as drawn.
    offered: Window<Command>,
    question: Question,
    notice: Text,
    keys: Text,
    keys_margin: View,
    buttons: composer::Row,
    pub named: KeysLine,
    foot_rows: usize,
    /// Whether `named` and `foot_rows` were last worked out with the keyboard, as they stay while the list asks.
    named_with_keys: bool,
    copy: ListCopy,
    rows: Rows,
    grouping: Grouping,
    page: Page,
    covered: bool,
    /// Seconds since the Unix epoch, by the machine's clock.
    now: Box<dyn Fn() -> u64>,
    window: Window<Spot>,
    home: Option<String>,
    machines: Machines,
    down: HashMap<Machine, (&'static str, Tone)>,
    bindings: Rc<RefCell<Keys>>,
    turn: usize,
    /// The turning marks drawn, which a turn of the spinner changes without drawing the rows again.
    spinning: Vec<(Text, lithium_client::standing::ThreadStanding)>,
}

struct StatusLine {
    text: String,
    refusing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Draft(DraftId),
    Thread(ThreadAt),
    Project(ProjectAt),
}

impl Target {
    fn machine(&self) -> Option<Machine> {
        match self {
            Target::Draft(_) => None,
            Target::Thread(at) => Some(at.machine),
            Target::Project(at) => Some(at.machine),
        }
    }

    fn belongs_to(&self, machine: Machine) -> bool {
        self.machine().is_none_or(|on| on == machine)
    }
}

/// Holds the open thread's mark and the chosen row's.
const GUTTER: u16 = 3;

const TITLE_LEAST: usize = 12;

/// The height from which the buttons show, which leaves rows for threads over every key the column names.
const BUTTONS_FROM: u16 = 20;

/// Their own and a blank one, which parts them from what is above.
const BUTTON_ROWS: u16 = 2;

pub struct PageContext<'a> {
    pub draft: bool,
    /// The new threads put aside, which the list shows under their projects.
    pub aside: Arc<Aside>,
    pub machine: Machine,
    pub thread: Option<ThreadAt>,
    pub folder: &'a str,
    pub project: Option<ProjectAt>,
}

/// The palette draws a passive list behind it. Its commands still target the live list and use its full foot height.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Presentation {
    Passive,
    List,
    Menu,
    Prompt,
    Confirmation,
}

impl Presentation {
    fn keyboard(self) -> bool {
        self != Self::Passive
    }

    fn asks(self) -> bool {
        matches!(self, Self::Menu | Self::Prompt | Self::Confirmation)
    }

    fn rows_left(self, list: &List) -> usize {
        let head = match (list.column, self.keyboard()) {
            (false, _) => 1,
            (true, false) => 4,
            (true, true) => 5,
        };
        usize::from(list.room.height()).saturating_sub(head + usize::from(list.button_rows()))
    }

    fn key_rows(self, list: &List) -> usize {
        if !self.keyboard() {
            return 0;
        }
        // The shortcuts and the space they leave under a menu must both leave room for its target.
        list.foot_rows.max(1).min(self.rows_left(list).saturating_sub(1))
    }

    fn notice_rows(self, list: &List, app: &App) -> usize {
        let said = list.said.as_ref().filter(|_| self == Self::List);
        let lines = said.map_or(0, |said| wrapped(app, &said.text, list.inside()).len());
        lines.min(self.rows_left(list).saturating_sub(self.key_rows(list)))
    }

    fn fits(self, list: &List, app: &App) -> usize {
        if list.room.width() < 3 {
            return 0;
        }
        self.rows_left(list).saturating_sub(self.notice_rows(list, app) + self.key_rows(list))
    }
}

impl List {
    /// `now` gives the time in seconds since the Unix epoch.
    pub fn new(
        app: &App,
        room: &Room,
        home: Option<String>,
        daemons: &Daemons,
        bindings: Rc<RefCell<Keys>>,
        clicks: &Clicks,
        now: impl Fn() -> u64 + 'static,
    ) -> Self {
        // Cut to fit, never wrapped, so each line takes the one row counted for it and the row chosen is always drawn.
        // The bar keeps its row while it says nothing, so the rows under it never move as a status comes and goes.
        let title = Text::new(app, "").bold().height(1).wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).child(&title).child(&status);
        let body = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let keys_margin = View::new(app).shrink(0.0).child(&keys);
        let named = KeysLine::new(&bindings, clicks);
        named.clicked_in(&keys);
        let foot = View::new(app).column().shrink(0.0).child(&notice).child(&keys_margin);
        let popup = Layer::new(app, clicks, dialog::QUESTION);
        let question = Question::new(app, clicks, &popup, &named);
        let menu = AnchoredPopup::new(app, clicks);
        let buttons = composer::Row::new(app, clicks);
        buttons.view.shrink(0.0).padding_edge(Edge::Top, BUTTON_ROWS - 1);
        let view = View::new(app).column().shrink(0.0).child(&bar).child(&body).child(&foot).child(&buttons.view);
        view.visible(false);
        let window = Window::over(clicks, &view);
        let mut list = Self {
            view,
            room: room.clone(),
            column: false,
            keyboard: false,
            bar,
            title,
            status,
            body,
            foot,
            said: None,
            removal: Removal::default(),
            shelving: None,
            awaiting: HashMap::new(),
            asking: None,
            first_project: false,
            popup,
            menu,
            offered: Window::new(clicks),
            question,
            notice,
            keys,
            keys_margin,
            buttons,
            copy: daemons.thread_list(),
            rows: Rows::default(),
            grouping: daemons.grouping(),
            page: Page { machine: Machine::HERE, project: None, folder: String::new() },
            covered: false,
            now: Box::new(now),
            window,
            home,
            machines: daemons.machines(),
            down: HashMap::new(),
            named,
            foot_rows: 1,
            named_with_keys: false,
            bindings,
            turn: 0,
            spinning: Vec::new(),
        };
        list.set_column(false);
        list
    }

    pub fn set_column(&mut self, column: bool) {
        self.column = column;
        let (margin, left) = (u16::from(column), self.margin());
        self.view.padding_y(margin);
        self.bar.padding_edge(Edge::Bottom, margin);
        self.bar.padding_edge(Edge::Left, left);
        self.notice.padding_edge(Edge::Left, left);
        self.keys_margin.padding_edge(Edge::Left, left - 1);
        self.buttons.view.padding_edge(Edge::Left, left);
    }

    fn margin(&self) -> u16 {
        if self.column { GUTTER } else { 1 }
    }

    pub fn unlist(&mut self, machine: Machine) {
        self.stop_browsing(machine);
        self.unlist_deletions(machine);
    }

    /// Once the library has forgotten the machine.
    pub fn forget(&mut self, app: &App, machine: Machine, shown: Option<ThreadAt>) {
        self.removal.forget(machine);
        self.forget_prompt(app, machine);
        self.forget_rows(shown);
    }

    /// A line for each machine whose daemon has threads on disk that it does not list.
    pub fn not_listed(&self, app: &App) -> Vec<String> {
        let list = self.copy.read();
        let mut machines: Vec<&Machine> = list.not_loaded.keys().collect();
        machines.sort_unstable();
        let said = |machine: &Machine| {
            let named = self.machines.paired_name(*machine);
            not_loaded::message(app, &list.not_loaded[machine], self.home.as_deref(), named.as_deref())
        };
        machines.into_iter().filter_map(said).collect()
    }

    pub fn has_listed(&self, machine: Machine) -> bool {
        self.copy.read().listed.contains(&machine)
    }

    /// The library's copy as it stands, to be read and let go.
    pub fn read(&self) -> Arc<ThreadList> {
        self.copy.read()
    }

    /// Named as a page or a pane's bar names it, with the thread it is for where it is a child: of a thread on the
    /// machine of the page shown.
    pub fn titled(&self, on: Machine, thread: &Thread) -> String {
        self.copy.read().titled(on, thread)
    }

    pub fn show(&mut self, here: &PageContext) {
        self.keyboard = true;
        self.window.follow();
        self.take_here(here);
    }

    pub fn hide(&mut self) {
        self.keyboard = false;
        self.unsay();
        self.first_project = false;
        self.left_list();
        self.removal.hide();
        self.asking = None;
        self.covered = false;
        self.popup.show(false);
        self.menu.view.visible(false);
    }

    pub fn covered(&mut self) {
        self.removal.cancel_pending();
        self.covered = true;
    }

    pub fn shown_again(&mut self) {
        self.covered = false;
        self.removal.shown_again();
    }

    pub fn dismiss_actions(&mut self) {
        if matches!(self.asking, Some(ListPrompt::Actions(_))) {
            self.asking = None;
        }
    }

    pub fn asks_the_user(&self) -> bool {
        self.asking.is_some() || self.removal.confirming()
    }

    fn organized(&mut self, app: &App, thread: ThreadAt, change: &OrganizeAction) {
        if self.answered_on_shelf(app, thread, change, None) {
            return;
        }
        let said = self
            .copy
            .read()
            .threads
            .get(&thread)
            .and_then(|summary| listing::organized_said(change, &one_line(app, &summary.title)));
        if let Some(text) = said {
            self.said = Some(StatusLine { text, refusing: false });
        }
    }

    /// `reason` comes from outside, so it goes through [`shown_reason`] and nothing in it reaches past it.
    /// What is left to say of a refusal once the Settled shelf has taken its own.
    fn not_organized(&mut self, app: &App, thread: ThreadAt, change: &OrganizeAction, reason: &str) -> Option<String> {
        if self.answered_on_shelf(app, thread, change, Some(reason)) {
            return None;
        }
        let (verb, _) = organizing(change);
        Some(format!("Cannot {verb} it: {}", shown_reason(app, reason)))
    }

    /// Whether the answer was for a thread archived with the shelf, which is told of with the rest.
    fn answered_on_shelf(
        &mut self,
        app: &App,
        thread: ThreadAt,
        change: &OrganizeAction,
        refused: Option<&str>,
    ) -> bool {
        let Some(shelving) = self.shelving.as_mut().filter(|_| *change == OrganizeAction::Archive) else {
            return false;
        };
        if !shelving.answered(thread, refused.map(|reason| shown_reason(app, reason)).as_deref()) {
            return false;
        }
        self.shelved();
        true
    }

    fn shelved(&mut self) {
        if let Some((text, refusing)) = self.shelving.as_ref().and_then(Shelving::said) {
            self.shelving = None;
            self.said = Some(StatusLine { text, refusing });
        }
    }

    fn retitled(&mut self, app: &App, retitled: &RetitleOutcome) {
        self.said = match retitled {
            RetitleOutcome::Renamed => return,
            RetitleOutcome::Kept => Some(StatusLine {
                text: "Title kept: the current title already fits this thread.".to_owned(),
                refusing: false,
            }),
            RetitleOutcome::Failed { reason } => Some(StatusLine {
                text: format!("Failed to regenerate the thread's title: {}", shown_reason(app, reason)),
                refusing: true,
            }),
        };
    }

    /// `reason` comes from outside, so it goes through [`shown_reason`] and nothing in it reaches past it.
    pub fn refuse(&mut self, app: &App, reason: &str) {
        self.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
    }

    pub fn tell(&mut self, said: String) {
        self.said = Some(StatusLine { text: said, refusing: true });
    }

    pub fn say(&mut self, said: String) {
        self.said = Some(StatusLine { text: said, refusing: false });
    }

    pub fn unsay(&mut self) {
        self.said = None;
    }

    /// A passive list draws no status line. Return a command's result to the page that can show it.
    pub fn page_notice(&mut self) -> Option<String> {
        if self.keyboard { None } else { self.said.take().map(|line| line.text) }
    }

    /// `elsewhere` is the command of another feature's that the key runs, if one does, which the list gives it to run.
    pub fn key(
        &mut self,
        app: &App,
        key: &KeyEvent,
        elsewhere: Option<Command>,
        cx: &mut dyn Context,
    ) -> Option<ListChoice> {
        self.removal.cancel_pending();
        if self.removal.confirming() {
            self.confirm(app, key, cx);
            return None;
        }
        if let Some(asking) = self.asking.take() {
            return self.answered(app, key, asking, cx);
        }
        self.said = None;
        let page = isize::try_from(self.window.count()).unwrap_or(1).max(1);
        let moved = match () {
            () if key.matches("up") => Some(-1),
            () if key.matches("down") => Some(1),
            () if key.matches("pageup") => Some(-page),
            () if key.matches("pagedown") => Some(page),
            () => None,
        };
        if let Some(by) = moved {
            self.step(by);
            return None;
        }
        if self.shows_archive() && key.matches("escape") {
            return Some(ListChoice::LeftArchive);
        }
        if key.matches("escape") {
            return Some(ListChoice::Run(Command::Threads));
        }
        if key.matches("enter") && !self.shows_archive() {
            return self.enter(app);
        }
        let (bindings, model) = (self.bindings.clone(), cx.model());
        let pressed = bindings.borrow().pressed(
            &keys::press(key),
            CommandPlace::List,
            |command| Some(Some(command) == elsewhere || self.works(app, command, &model)),
            &KeyContext::default(),
        );
        match pressed {
            KeyResolution::Runs(command) => Some(ListChoice::Run(command)),
            KeyResolution::Idle | KeyResolution::Unbound => None,
        }
    }

    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        if self.removal.confirming() {
            return None;
        }
        if self.asking.is_some() {
            return self.point_prompt(row);
        }
        self.point_row(row).then(PointerAction::enter)
    }

    /// Of its own commands, whether one would run while it has the keys.
    fn works(&self, app: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::NewWithoutProject => model.starts_alone().is_some(),
            command => self.offers(app, command),
        }
    }

    /// Of its own commands that act on the row chosen, whether one would while the list has the keys.
    fn offers(&self, app: &App, command: Command) -> bool {
        self.offers_at(command, self.chosen(app))
    }

    /// The row the command acts on, of the row chosen. A project's own commands act on the project a thread's row is
    /// under, and renaming or deleting a thread leaves a project's row to them.
    pub fn acted_on(&self, command: Command, chosen: Option<Spot>) -> Option<Spot> {
        match (command, chosen?) {
            (Command::RenameProject | Command::RemoveProject, spot) => self.project_row(spot).map(Spot::Project),
            (Command::Rename | Command::Delete, Spot::Project(_)) => None,
            (_, spot) => Some(spot),
        }
    }

    pub fn offers_at(&self, command: Command, spot: Option<Spot>) -> bool {
        let list = self.copy.read();
        let mut chosen = self.chosen_for(self.acted_on(command, spot), &list);
        // Ordering every row to count the shelf is left to the one command that needs it.
        chosen.shelf = command == Command::ArchiveSettled && !self.on_shelf().is_empty();
        listing::offers(command, &chosen)
    }

    /// Why the command does not act on the row at `spot`, where the row's thread is what stands in its way.
    pub fn why_not_at(&self, command: Command, spot: Option<Spot>) -> Option<&'static str> {
        listing::why_not(command, &self.chosen_for(self.acted_on(command, spot), &self.copy.read()))
    }

    /// The row chosen, as its commands act on it.
    fn chosen_for<'a>(&self, spot: Option<Spot>, list: &'a ThreadList) -> Chosen<'a> {
        let thread = match spot {
            Some(Spot::Thread(id)) => list.threads.get(&id).map(|thread| (id, thread.as_ref())),
            _ => None,
        };
        Chosen {
            spot,
            thread: thread.map(|(_, thread)| thread),
            alone: thread.is_some_and(|(at, _)| self.alone(at)),
            archive: self.shows_archive(),
            page_folder: !self.page.folder.is_empty(),
            shelf: false,
        }
    }

    pub fn title(&self, app: &App, command: Command) -> &'static str {
        self.title_at(command, self.chosen(app))
    }

    pub fn title_at(&self, command: Command, spot: Option<Spot>) -> &'static str {
        listing::title(command, &self.chosen_for(self.acted_on(command, spot), &self.copy.read()))
    }

    fn inside(&self) -> usize {
        usize::from(self.room.width().saturating_sub(self.margin() + 1))
    }

    fn button_rows(&self) -> u16 {
        if self.room.height() < BUTTONS_FROM { 0 } else { BUTTON_ROWS }
    }

    fn live(&self) -> Presentation {
        if !self.keyboard {
            Presentation::Passive
        } else if self.removal.confirming() {
            Presentation::Confirmation
        } else {
            match self.asking {
                Some(ListPrompt::Actions(_)) => Presentation::Menu,
                Some(_) => Presentation::Prompt,
                None => Presentation::List,
            }
        }
    }

    fn presentation(&self) -> Presentation {
        if self.covered { Presentation::Passive } else { self.live() }
    }

    /// Settles what it shows for the page and the row chosen, before what its keys line names is asked and it is drawn.
    pub fn ready(&mut self, app: &App, here: &PageContext) {
        self.ready_rows(here);
        if !self.covered {
            self.end_unaskable(app);
            self.check_menu(app);
        }
    }

    /// `named` holds the commands its keys line names, in the table's order, with the word for each.
    pub fn draw(&mut self, app: &App, named: &[(Command, &'static str)], model: &Model) {
        let presentation = self.presentation();
        let theme = app.theme();
        let fill = if self.column { theme.surface } else { theme.background };
        self.view.bg(fill);
        self.bar.bg(fill);
        self.status.fg(theme.foreground);
        self.keys.fg(theme.muted);
        self.draw_foot(app, named, model, presentation);
        self.draw_buttons(app);
        self.draw_question(app, presentation, model);
        self.menu.view.visible(false);
        let marked = self.draw_rows(app, model, presentation);
        if presentation == Presentation::Menu {
            self.draw_menu(app, model, marked);
        }
    }

    /// The row's own keys, around the commands their owners name: one the row's enter does is named by enter alone.
    fn keys_now(&self, app: &App, named: &[(Command, &'static str)], model: &Model) -> Vec<Hint> {
        let enter = self.enter_hint();
        let rows = self.shows_archive() || self.lists_projects();
        let bindings = self.bindings.borrow();
        let works = |command: Command| self.works(app, command, model);
        let commands = named.iter().filter(|(_, does)| enter != Some(*does));
        let commands = commands.filter_map(|(command, does)| bindings.hint(*command, does, works));
        let before = enter.map(|does| Hint::own("enter", does)).into_iter().chain([Hint::own("esc", "back")]);
        let after = rows.then(|| Hint::own("↑↓", "choose")).into_iter();
        before.chain(commands).chain(after).collect()
    }

    /// The word its keys line names one of its own commands by, where it would act on the row chosen.
    fn word(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        let list = self.copy.read();
        let mut chosen = self.chosen_for(self.chosen(app), &list);
        // Its project's row names its commands whether or not a row fits.
        chosen.spot = self.cursor().filter(|cursor| matches!(cursor, Spot::Project(_))).or(chosen.spot);
        listing::hint(command, &chosen, self.lists_projects(), self.works(app, command, model))
    }

    /// While the list asks, its rows of keys stay as they were named with the keyboard, empty, so nothing under the dialog
    /// moves.
    fn draw_foot(&mut self, app: &App, named: &[(Command, &'static str)], model: &Model, presentation: Presentation) {
        let theme = app.theme();
        self.foot.padding_edge(Edge::Top, u16::from(self.column && presentation.keyboard()));
        if !presentation.keyboard() {
            self.notice.visible(false);
            self.keys.visible(false);
            if !self.covered {
                self.named.take(Vec::new());
                (self.foot_rows, self.named_with_keys) = (0, false);
            }
            return;
        }
        let asks = presentation.asks();
        let named = if asks && self.named_with_keys {
            Vec::new()
        } else {
            let keys = self.keys_now(app, named, model);
            let named = self.named.row(app, keys, usize::from(self.room.width().saturating_sub(self.margin() - 1)));
            (self.foot_rows, self.named_with_keys) = (self.named.rows(), true);
            named
        };
        let notice = presentation.notice_rows(self, app);
        let said = self.said.as_ref().filter(|_| !asks);
        let (said, refusing) = said.map_or(("", true), |said| (said.text.as_str(), said.refusing));
        let said = wrapped_within(app, said, self.inside(), notice);
        self.notice.fg(if refusing { theme.error } else { theme.muted }).visible(!said.is_empty());
        self.notice.set_text(said.join("\n"));
        let rows = presentation.key_rows(self);
        self.keys.height(rows as u16).visible(rows > 0).set_text(if asks { Vec::new() } else { named });
    }

    fn draw_buttons(&self, app: &App) {
        self.buttons.view.visible(self.button_rows() > 0);
        let style = Style::new().fg(app.theme().muted);
        let buttons = listing::BUTTONS.map(|(name, command)| composer::Label {
            text: name.to_owned(),
            style,
            lead: " · ",
            click: Some(Click::Command(command)),
            gives_way: 0,
        });
        self.buttons.show(app, buttons.into(), Vec::new(), self.inside());
    }
}

fn named(app: &App, title: &str) -> String {
    listing::named(&one_line(app, title))
}

fn organizing(change: &OrganizeAction) -> (&'static str, &'static str) {
    listing::organized_words(change)
}

pub(crate) use lithium_client::listing::{settle_change, settling};

pub(crate) use lithium_client::agents::runs;

impl List {
    /// Whether the daemon was asked, which then answers to [`Feature::heard`].
    fn organize(&mut self, thread: ThreadAt, change: OrganizeAction, cx: &mut dyn Context) -> bool {
        let Ok(ticket) = cx.daemons().organize_thread(thread, change.clone()) else { return false };
        cx.hear(ticket);
        let leaving = match change {
            _ if cx.model().shown() != Some(thread) => None,
            OrganizeAction::Settle => Some(self.after(thread)),
            OrganizeAction::Archive => Some(Vec::new()),
            _ => None,
        };
        self.awaiting.insert(ticket, Awaiting::Organize { thread, change, leaving });
        true
    }

    /// Of a row, or of a thread that has none, as a side chat settled from its pane has not, for the page or a pane to
    /// hear of the answer as the list's own do.
    pub(crate) fn organize_one(&mut self, thread: ThreadAt, change: OrganizeAction, cx: &mut dyn Context) {
        if !self.organize(thread, change.clone(), cx) {
            let (_, done) = organizing(&change);
            self.tell_of(thread, format!("Not {done}, as the daemon could not be reached."), cx);
        }
    }

    fn archive_settled(&mut self, app: &App, cx: &mut dyn Context) {
        if self.shelving.is_some() {
            return self.tell("They are being archived already: a daemon has yet to answer.".to_owned());
        }
        let (threads, list) = (self.on_shelf(), self.copy.read());
        let left = threads.iter().filter_map(|at| Some((*at, one_line(app, &list.threads.get(at)?.title)))).collect();
        self.shelving = Some(Shelving::of(left));
        for thread in threads {
            if !self.organize(thread, OrganizeAction::Archive, cx) {
                self.answered_on_shelf(app, thread, &OrganizeAction::Archive, Some(UNREACHED));
            }
        }
    }

    fn act_on(&mut self, app: &App, id: ThreadAt, command: Command, cx: &mut dyn Context) {
        let list = self.copy.read();
        let Some(thread) = list.threads.get(&id) else { return };
        let change = match command {
            command if let Some(change) = listing::organizing(command, &thread.place) => change,
            Command::Rename => {
                let title = thread.title.clone();
                return self.ask_rename(Target::Thread(id), &title);
            }
            Command::TurnIntoProject => {
                let title = thread.title.clone();
                match cx.daemons().make_project_from(id) {
                    Ok(ticket) => {
                        cx.hear(ticket);
                        self.awaiting.insert(ticket, Awaiting::TurnIntoProject(title));
                    }
                    Err(_) => self.tell("Not turned into a project, as the daemon could not be reached.".to_owned()),
                }
                return;
            }
            Command::Delete => return self.ask_delete(app, Target::Thread(id), cx),
            Command::Retitle => {
                let asked = cx.daemons().regenerate_title(id);
                if let Ok(ticket) = asked {
                    cx.hear(ticket);
                    self.awaiting.insert(ticket, Awaiting::Retitle);
                }
                return self.sent(asked.is_ok(), "Not regenerated");
            }
            Command::ToggleRead => {
                let sent = cx.daemons().mark_unread(id).is_ok();
                return self.sent(sent, "Not marked unread");
            }
            _ => return,
        };
        self.organize_one(id, change, cx);
    }

    fn sent(&mut self, sent: bool, unsent: &str) {
        if !sent {
            self.tell(format!("{unsent}, as the daemon could not be reached."));
        }
    }

    fn not_alone(&mut self, app: &App, reason: &str, cx: &mut dyn Context) {
        let said = format!("Could not start without a project: {}", shown_reason(app, reason));
        if cx.model().has_keys() {
            self.tell(said);
        } else {
            cx.note(said);
        }
    }

    /// Said where the user is, since a thread is settled from its page or its side chat's pane as well as from the list.
    fn tell_of(&mut self, thread: ThreadAt, said: String, cx: &mut dyn Context) {
        if cx.model().has_keys() {
            self.tell(said);
        } else {
            cx.queue(Ask::Tell(thread, said));
        }
    }

    /// Opens the menu of what can be done to the row chosen, as a right click on it does.
    pub fn open_actions(&mut self, app: &App) {
        self.said = None;
        let has_actions = |row| listing::has_actions(&self.chosen_for(Some(row), &self.copy.read()));
        if let Some(row) = self.chosen(app).filter(|&row| has_actions(row)) {
            self.open_menu(app, row);
        }
    }

    pub fn run_at(&mut self, app: &App, command: Command, spot: Option<Spot>, cx: &mut dyn Context) {
        self.said = None;
        match (command, self.acted_on(command, spot)) {
            (Command::NewWithoutProject, _) => {
                let Some(machine) = cx.model().starts_alone() else { return };
                if let Ok(ticket) = cx.daemons().open_scratch_project(machine) {
                    cx.hear(ticket);
                    self.awaiting.insert(ticket, Awaiting::NoProject);
                }
            }
            _ if !self.offers_at(command, spot) => {}
            (Command::NewThread, chosen) => {
                let (on, avoided) = (cx.model().on(), cx.model().avoided());
                let Some((machine, folder)) = self.starts_in(chosen, on, &avoided) else { return };
                cx.queue(Ask::New { machine, folder, text: None });
            }
            (Command::ArchiveSettled, _) => self.archive_settled(app, cx),
            (Command::AddProject, _) if cx.model().controller_setup().is_some() => cx.queue(Ask::Run(Command::Pair)),
            (Command::AddProject, _) => self.ask_to_add(),
            (Command::RenameProject, Some(Spot::Project(key))) => {
                let list = self.copy.read();
                let Some(group) = self.group(&list, key) else { return };
                let (id, project) = group.acts_on(cx.model().on());
                let title = project.title.clone();
                self.ask_rename(Target::Project(id), &title);
            }
            (Command::Delete, Some(Spot::Draft(id))) => self.ask_delete(app, Target::Draft(id), cx),
            (Command::RemoveProject, Some(Spot::Project(key))) => {
                let list = self.copy.read();
                let Some(group) = self.group(&list, key) else { return };
                let (id, _) = group.acts_on(cx.model().on());
                self.ask_delete(app, Target::Project(id), cx);
            }
            (command, Some(Spot::Thread(id))) => self.act_on(app, id, command, cx),
            _ => {}
        }
    }
}

impl Feature for List {
    fn available(&self, app: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::NewWithoutProject => model.starts_alone().is_some(),
            command => model.has_keys() && self.offers(app, command),
        }
    }

    fn why_not(&self, app: &App, command: Command, _: &Model) -> Option<&'static str> {
        self.why_not_at(command, self.chosen(app))
    }

    fn hint(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        model.has_keys().then(|| self.word(app, command, model)).flatten()
    }

    fn title(&self, app: &App, command: Command, _: &Model) -> &'static str {
        List::title(self, app, command)
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        self.run_at(app, command, self.chosen(app), cx);
    }

    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(awaited) = self.awaiting.remove(&ticket) else { return };
        match (awaited, answer) {
            (
                Awaiting::Organize { thread, change, leaving },
                Answer::Response(Response::Thread(ThreadResponse::Organized)),
            ) => {
                self.organized(app, thread, &change);
                if let Some(then) = leaving {
                    cx.queue(Ask::Leave { thread, to: self.first_open(&then) });
                }
            }
            (Awaiting::Organize { thread, change, .. }, Answer::Response(Response::Refused(reason))) => {
                if let Some(said) = self.not_organized(app, thread, &change, &reason) {
                    self.tell_of(thread, said, cx);
                }
            }
            (Awaiting::Organize { thread, change: OrganizeAction::Archive, .. }, Answer::Dropped) => {
                if let Some(shelving) = &mut self.shelving
                    && shelving.dropped(thread)
                {
                    self.shelved();
                }
            }
            (Awaiting::Removal(request), answer) => self.removal_answer(app, request, answer, cx),
            (Awaiting::Prompt(request), answer) => self.answer_prompt(app, ticket, machine, request, answer, cx),
            (Awaiting::TurnIntoProject(title), Answer::Response(Response::Project(ProjectResponse::Changed))) => {
                self.turned(app, &title);
            }
            (Awaiting::TurnIntoProject(_), Answer::Response(Response::Refused(reason))) => {
                self.tell(format!("Could not turn thread into a project: {}", shown_reason(app, &reason)));
            }
            (Awaiting::TurnIntoProject(_), Answer::Dropped) => {
                self.tell(format!("Could not turn thread into a project: {}", shown_reason(app, DROPPED)));
            }
            (Awaiting::NoProject, Answer::Response(Response::Project(ProjectResponse::Made(project)))) => {
                let project = ProjectAt::new(machine, project);
                let Some(folder) = cx.model().project(project).map(|project| project.folder) else { return };
                // Where the page's new thread is starting, the page stays and so does the row chosen.
                if !cx.model().starting() {
                    self.choose_project(project);
                }
                cx.queue(Ask::New { machine, folder, text: None });
            }
            (Awaiting::NoProject, Answer::Response(Response::Refused(reason))) => self.not_alone(app, &reason, cx),
            (Awaiting::NoProject, Answer::Dropped) => self.not_alone(app, DROPPED, cx),
            (Awaiting::Retitle, Answer::Response(Response::Thread(ThreadResponse::Retitled(retitled)))) => {
                self.retitled(app, &retitled);
            }
            _ => {}
        }
    }

    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let down = |machine| Some((machine, down_word(cx.daemons(), machine)?));
        let down: HashMap<_, _> = self.machines.all().into_iter().filter_map(down).collect();
        let turned = self.down != down;
        self.down = down;
        match self.row_change() {
            rows::Change::Unchanged => return turned,
            rows::Change::Relisted => {
                self.restore_cursor(cx.model().shown());
                self.cancel_relisted();
            }
            rows::Change::Changed => {}
        }
        self.refresh_rows();
        self.wake_pending_delete(app, cx);
        true
    }
}
