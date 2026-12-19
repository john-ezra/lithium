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

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog::{self, AnchoredPopup, Layer};
use crate::feature::{Answer, Ask, Context, Feature, Model, Tone, down_word};
use crate::fit::{one_line, shown_reason, wrapped, wrapped_within};
use crate::frame::Room;
use crate::keys::{Command, CommandPlace, Hint, KeyResolution, Keys, entry_of};
use crate::keys_line::KeysLine;
use crate::not_loaded;
use crate::window::Window;
pub(crate) use display::running_badge;
pub use display::{SPIN_EVERY, ThreadStanding, branch_shown, standing_word, watch_holds_for};
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::data::{Action, OrganizeAction, Thread, ThreadId, ThreadState, ThreadSummary};
use lithium_client::group::{GroupKey, Grouping};
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::{Machine, Machines, ProjectAt, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::{RetitleOutcome, ThreadResponse};
use lithium_client::thread_list::{ListCopy, ThreadList};
use lithium_client::unsent::Draft;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
pub use projects::{NO_START_ON_MACHINE, OnMachine, PickableProject, projects_in_order};
use prompts::ListPrompt;
use question::Question;
pub use removal::REMOVE_DROPPED;
use removal::Removal;
use rows::Rows;
pub(crate) use rows::{Spot, listed_thread};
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
        /// As T3 Code's does, the page leaves a thread settled or archived while it shows: for a thread settled, for
        /// the first open thread of those listed after it as they stood when it was asked, since it then leaves its
        /// row, and for a thread archived, for none.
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

pub struct Parked {
    pub machine: Machine,
    pub new: Arc<NewThread>,
    pub input: Arc<Draft>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DraftId(u64);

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
    pub popup: Layer,
    pub menu: AnchoredPopup,
    /// The menu's entries as drawn.
    offered: Window<Command>,
    question: Question,
    notice: Text,
    keys: Text,
    keys_margin: View,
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
    spinning: Vec<(Text, ThreadStanding)>,
}

struct StatusLine {
    text: String,
    refusing: bool,
}

/// The settled threads archived together, told of in one line once each has its answer.
#[derive(Default)]
struct Shelving {
    /// Each named as when the shelf was archived, since an archived thread leaves the list before it is told of.
    left: HashMap<ThreadAt, String>,
    archived: usize,
    refused: Vec<String>,
    dropped: usize,
}

impl Shelving {
    fn said(&self) -> StatusLine {
        let threads = |count: usize| match count {
            1 => "1 settled thread".to_owned(),
            count => format!("{count} settled threads"),
        };
        let mut said = Vec::new();
        if self.archived > 0 {
            said.push(format!("Archived {}.", threads(self.archived)));
        }
        said.extend(self.refused.iter().cloned());
        if self.dropped > 0 {
            said.push(format!(
                "The link to the daemon dropped before it answered for {}, which it may have archived: the list shows \
                 which once the link is back.",
                threads(self.dropped)
            ));
        }
        StatusLine { text: said.join(" "), refusing: !self.refused.is_empty() || self.dropped > 0 }
    }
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

pub struct PageContext<'a> {
    pub draft: bool,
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
        usize::from(list.room.height()).saturating_sub(head)
    }

    fn keys_least(self, list: &List) -> usize {
        if self.keyboard() { list.foot_rows.max(1) } else { 0 }
    }

    fn notice_rows(self, list: &List, app: &App) -> usize {
        let said = list.said.as_ref().filter(|_| self == Self::List);
        let lines = said.map_or(0, |said| wrapped(app, &said.text, list.inside()).len());
        lines.min(self.rows_left(list).saturating_sub(self.keys_least(list)))
    }

    fn fits(self, list: &List, app: &App) -> usize {
        if list.room.width() < 3 {
            return 0;
        }
        self.rows_left(list).saturating_sub(self.notice_rows(list, app) + self.keys_least(list))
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
        let view = View::new(app).column().shrink(0.0).child(&bar).child(&body).child(&foot);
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
            popup,
            menu,
            offered: Window::new(clicks),
            question,
            notice,
            keys,
            keys_margin,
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
        self.forget_rows(machine, shown);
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
        self.titled_for(on, &thread.title(), thread.delegated_from.as_ref().map(|from| from.thread))
    }

    pub fn titled_for(&self, on: Machine, title: &str, parent: Option<ThreadId>) -> String {
        let list = self.copy.read();
        match parent.and_then(|parent| list.threads.get(&ThreadAt::new(on, parent))) {
            Some(parent) if !parent.title.is_empty() => format!("{title} · for {}", parent.title),
            _ => title.to_owned(),
        }
    }

    pub fn show(&mut self, here: &PageContext) {
        self.keyboard = true;
        self.window.follow();
        self.take_here(here);
    }

    pub fn hide(&mut self) {
        self.keyboard = false;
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

    pub fn asks_the_user(&self) -> bool {
        self.asking.is_some() || self.removal.confirming()
    }

    fn organized(&mut self, app: &App, thread: ThreadAt, change: &OrganizeAction) {
        if self.answered_on_shelf(app, thread, change, None) {
            return;
        }
        if let (OrganizeAction::Archive | OrganizeAction::Unarchive, Some(summary)) =
            (change, self.copy.read().threads.get(&thread))
        {
            let (_, done) = organizing(change);
            let text = format!("{} {}.", capitalized(done), named(app, &summary.title));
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
        let Some(title) = shelving.left.remove(&thread) else { return false };
        match refused {
            None => shelving.archived += 1,
            Some(reason) => {
                shelving.refused.push(format!("Cannot archive {}: {}", named(app, &title), shown_reason(app, reason)));
            }
        }
        self.shelved();
        true
    }

    fn shelved(&mut self) {
        if let Some(shelving) = self.shelving.take_if(|shelving| shelving.left.is_empty()) {
            self.said = Some(shelving.said());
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
            key,
            CommandPlace::List,
            |command| Some(Some(command) == elsewhere || self.works(app, command, &model)),
            |_| false,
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
        let (chosen, list) = (self.chosen(app), self.copy.read());
        let thread = self.chosen_thread(app, &list).map(|(_, thread)| thread);
        let project = matches!(chosen, Some(Spot::Project(_)));
        let shown = !self.shows_archive();
        let draft = matches!(chosen, Some(Spot::Draft(_)));
        let allows = |action: Action| thread.is_some_and(|thread| thread.allows(action));
        match command {
            Command::NewThread => {
                shown && (thread.is_some() || project || draft || (chosen.is_none() && !self.page.folder.is_empty()))
            }
            Command::Rename => shown && (thread.is_some() || project),
            Command::Retitle => shown && thread.is_some(),
            Command::Pin => shown && allows(Action::Pin),
            Command::Settle => shown && thread.is_some_and(|thread| thread.allows(settling(thread))),
            Command::Archive => shown && allows(Action::Archive),
            Command::ArchiveSettled => shown && !self.on_shelf().is_empty(),
            Command::Unread => shown && allows(Action::MarkUnread),
            Command::Unarchive => self.shows_archive() && allows(Action::Unarchive),
            Command::TurnIntoProject => {
                let moves =
                    |(at, thread): (ThreadAt, &ThreadSummary)| self.alone(at) && thread.allows(Action::ChangeProject);
                shown && self.chosen_thread(app, &list).is_some_and(moves)
            }
            Command::Delete => thread.is_some() || (shown && (project || draft)),
            Command::ThreadActions => thread.is_some() || (shown && draft),
            Command::AddProject => shown,
            _ => false,
        }
    }

    pub fn title(&self, app: &App, command: Command) -> &'static str {
        let list = self.copy.read();
        let thread = self.chosen_thread(app, &list).map(|(_, thread)| thread);
        let chosen = self.chosen(app);
        let project = matches!(chosen, Some(Spot::Project(_)));
        match command {
            Command::Pin if thread.is_some_and(|thread| thread.place.pinned.is_some()) => "Unpin thread",
            Command::Settle if thread.is_some_and(|thread| thread.place.settled.is_some()) => "Un-settle thread",
            Command::Delete if project => "Remove project",
            Command::Delete if matches!(chosen, Some(Spot::Draft(_))) => "Delete draft",
            Command::Rename if project => "Rename project",
            Command::Rename => "Rename thread",
            command => entry_of(command).title,
        }
    }

    fn inside(&self) -> usize {
        usize::from(self.room.width().saturating_sub(self.margin() + 1))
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
            self.check_menu();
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
        self.draw_question(app, presentation);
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
        let thread = self.chosen_thread(app, &list).map(|(_, thread)| thread);
        let place = thread.map(|thread| thread.place).unwrap_or_default();
        let project = matches!(self.cursor(), Some(Spot::Project(_)));
        match command {
            // Named among the threads and on the shelf it archives, not on a project's row.
            Command::ArchiveSettled if project => None,
            // Of the two ways to start, only the one its rows lead to: in a project where it lists one, else without.
            Command::NewThread if !self.lists_projects() => None,
            Command::NewWithoutProject if self.lists_projects() => None,
            _ if !self.works(app, command, model) => None,
            Command::Pin if place.pinned.is_some() => Some("unpin"),
            Command::Settle if place.settled.is_some() => Some("un-settle"),
            Command::Retitle if thread.is_some_and(|thread| thread.titling) => Some("regenerating…"),
            Command::Delete if project => Some("remove"),
            command => Some(entry_of(command).hint),
        }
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
        let rows = presentation.keys_least(self).min(presentation.rows_left(self).saturating_sub(notice));
        let named = if asks { vec![Span::from(vec![" "; rows].join("\n"))] } else { named };
        self.keys.visible(rows > 0).set_text(named);
    }
}

fn named(app: &App, title: &str) -> String {
    match one_line(app, title).as_str() {
        "" => "the new thread".to_owned(),
        title => format!("“{title}”"),
    }
}

pub fn cycle(len: usize, current: Option<usize>, previous: bool) -> Option<usize> {
    match (len, current, previous) {
        (0, _, _) | (1, Some(_), _) => None,
        (_, None, true) => Some(len - 1),
        (_, None, false) => Some(0),
        (_, Some(i), true) => Some((i + len - 1) % len),
        (_, Some(i), false) => Some((i + 1) % len),
    }
}

fn organizing(change: &OrganizeAction) -> (&'static str, &'static str) {
    match change {
        OrganizeAction::Rename(_) => ("rename", "renamed"),
        OrganizeAction::Pin => ("pin", "pinned"),
        OrganizeAction::Unpin => ("unpin", "unpinned"),
        OrganizeAction::Settle => ("settle", "settled"),
        OrganizeAction::Unsettle => ("un-settle", "un-settled"),
        OrganizeAction::Archive => ("archive", "archived"),
        OrganizeAction::Unarchive => ("unarchive", "unarchived"),
    }
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// What settling or un-settling it, as the one command does, asks of its daemon to allow.
fn settling(thread: &ThreadSummary) -> Action {
    if thread.place.settled.is_some() { Action::Unsettle } else { Action::Settle }
}

pub(crate) fn runs(state: ThreadState) -> bool {
    matches!(state, ThreadState::Working | ThreadState::Asking | ThreadState::Waiting)
}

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

    fn organize_one(&mut self, thread: ThreadAt, change: OrganizeAction, cx: &mut dyn Context) {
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
        let left = threads.iter().filter_map(|at| Some((*at, list.threads.get(at)?.title.clone()))).collect();
        self.shelving = Some(Shelving { left, ..Shelving::default() });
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
            Command::Pin if thread.place.pinned.is_some() => OrganizeAction::Unpin,
            Command::Pin => OrganizeAction::Pin,
            Command::Settle => settle_change(thread),
            Command::Archive => OrganizeAction::Archive,
            Command::Unarchive => OrganizeAction::Unarchive,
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
            Command::Unread => {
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

    /// Said where the user is, since a thread is settled from its page as well as from the list.
    fn tell_of(&mut self, thread: ThreadAt, said: String, cx: &mut dyn Context) {
        if cx.model().has_keys() {
            self.tell(said);
        } else {
            cx.queue(Ask::Tell(thread, said));
        }
    }
}

/// Its commands act on the row chosen, so only while it has the keys, but for settling the thread the page shows and
/// starting one without a project.
impl Feature for List {
    fn available(&self, app: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::SettleCurrent => {
                let list = self.copy.read();
                let shown = model.shown().and_then(|id| list.threads.get(&id));
                shown.is_some_and(|thread| thread.allows(settling(thread)))
            }
            Command::NewWithoutProject => model.starts_alone().is_some(),
            command => model.has_keys() && self.offers(app, command),
        }
    }

    fn hint(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        match command {
            Command::SettleCurrent => self.available(app, command, model).then(|| entry_of(command).hint),
            command => model.has_keys().then(|| self.word(app, command, model)).flatten(),
        }
    }

    fn title(&self, app: &App, command: Command, model: &Model) -> &'static str {
        let list = self.copy.read();
        let shown = model.shown().and_then(|id| list.threads.get(&id));
        match command {
            Command::SettleCurrent if shown.is_some_and(|thread| thread.place.settled.is_some()) => "Un-settle thread",
            command => List::title(self, app, command),
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        match (command, self.chosen(app)) {
            (Command::SettleCurrent, _) => {
                let list = self.copy.read();
                let shown = cx.model().shown().and_then(|id| Some((id, settle_change(list.threads.get(&id)?))));
                if let Some((id, change)) = shown {
                    self.organize_one(id, change, cx);
                }
            }
            (Command::NewWithoutProject, _) => {
                let Some(machine) = cx.model().starts_alone() else { return };
                if let Ok(ticket) = cx.daemons().open_scratch_project(machine) {
                    cx.hear(ticket);
                    self.awaiting.insert(ticket, Awaiting::NoProject);
                }
            }
            _ if !self.offers(app, command) => {}
            (Command::NewThread, chosen) => {
                let (on, avoided) = (cx.model().on(), cx.model().avoided());
                let Some((machine, folder)) = self.starts_in(chosen, on, &avoided) else { return };
                cx.queue(Ask::New { machine, folder, text: None });
            }
            (Command::ArchiveSettled, _) => self.archive_settled(app, cx),
            (Command::AddProject, _) if cx.model().controller_setup().is_some() => cx.queue(Ask::Run(Command::Pair)),
            (Command::AddProject, _) => self.ask_to_add(),
            (Command::Rename, Some(Spot::Project(key))) => {
                let list = self.copy.read();
                let Some(group) = self.group(&list, key) else { return };
                let (id, project) = group.acts_on(cx.model().on());
                let title = project.title.clone();
                self.ask_rename(Target::Project(id), &title);
            }
            (Command::ThreadActions, Some(row)) => self.open_menu(app, row),
            (Command::Delete, Some(Spot::Draft(id))) => self.ask_delete(app, Target::Draft(id), cx),
            (Command::Delete, Some(Spot::Project(key))) => {
                let list = self.copy.read();
                let Some(group) = self.group(&list, key) else { return };
                let (id, _) = group.acts_on(cx.model().on());
                self.ask_delete(app, Target::Project(id), cx);
            }
            (command, Some(Spot::Thread(id))) => self.act_on(app, id, command, cx),
            _ => {}
        }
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
                    && shelving.left.remove(&thread).is_some()
                {
                    shelving.dropped += 1;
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

/// What settling or un-settling it, as the one command does, asks of its daemon.
fn settle_change(thread: &ThreadSummary) -> OrganizeAction {
    if thread.place.settled.is_some() { OrganizeAction::Unsettle } else { OrganizeAction::Settle }
}
