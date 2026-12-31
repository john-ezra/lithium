use super::{Awaiting, GUTTER, List, ListChoice, Spot, Target};
use crate::browse::{self, Browser, Step};
use crate::click::{PointerAction, RowClick};
use crate::feature::{Answer, Ask, Context};
use crate::fit::{columns, cut_end, one_line, shown_reason};
use crate::keys;
use lithium_client::asking::{self, ADD_FROM};
use lithium_client::browse::Sought;
use lithium_client::daemons::Ticket;
use lithium_client::data::{FolderListing, OrganizeAction};
use lithium_client::keys::{Command, CommandPlace, KeyContext, KeyResolution};
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::sync::Arc;

pub(super) enum ListPrompt {
    /// The machine under the cursor.
    Machine(Machine),
    Folder(Browser),
    Name(Target),
    Actions(ThreadActionsMenu),
}

pub(super) enum Request {
    RenameProject,
    /// The folder as typed, to ask for again if the daemon cannot add it.
    AddProject(String),
    /// The project whose folder moved, and where it went as typed, to ask for again if the daemon does not take it.
    LocateProject(ProjectAt, String),
    /// The folder browser's, which tells its answers apart by their tickets.
    Browse,
}

/// What can be done to the thread under the mark, which goes when the mark leaves it.
#[derive(Clone, Copy)]
pub(super) struct ThreadActionsMenu {
    row: Spot,
    /// The entry under the menu's own mark.
    on: Command,
}

/// The menu's padding at each side, and the mark before each entry.
const MENU_SIDES: usize = 4;

impl List {
    pub fn ask_first_project(&mut self, machine: Machine) {
        self.first_project = true;
        self.ask_folder(machine, &lithium_client::welcome::project_path(machine));
    }

    pub(super) fn ask_to_add(&mut self) {
        self.first_project = false;
        match self.can_add_on()[..] {
            [only] => self.ask_folder(only, ADD_FROM),
            [] => self.say("No machine is available to add a folder.".into()),
            [first, ..] => self.asking = Some(ListPrompt::Machine(first)),
        }
    }

    /// Asks where the folder of `project` went, from the folder that `folder` was in.
    pub(super) fn ask_to_locate(&mut self, project: ProjectAt, folder: &str) {
        self.first_project = false;
        self.ask_moved(project, &asking::locate_from(folder));
    }

    fn ask_moved(&mut self, project: ProjectAt, value: &str) {
        let from = self.start_from(project.machine);
        self.question.asked.to_first();
        self.ask(ListPrompt::Folder(Browser::locating(project, from)), value);
    }

    pub(super) fn ask_rename(&mut self, target: Target, title: &str) {
        self.ask(ListPrompt::Name(target), title);
    }

    pub(super) fn open_menu(&mut self, app: &App, row: Spot) {
        if let Some(on) = self.actions(app).first().copied() {
            // The wheel can leave the menu's anchor outside the visible rows.
            self.window.follow();
            self.asking = Some(ListPrompt::Actions(ThreadActionsMenu { row, on }));
        }
    }

    pub(super) fn check_menu(&mut self, app: &App) {
        if let Some(ListPrompt::Actions(actions)) = &self.asking
            && self.chosen(app) != Some(actions.row)
        {
            self.asking = None;
        }
    }

    pub(super) fn forget_prompt(&mut self, app: &App, machine: Machine) {
        let asked = match &self.asking {
            Some(ListPrompt::Folder(browser)) => browser.machine() == machine,
            Some(ListPrompt::Name(target)) => target.belongs_to(machine),
            Some(ListPrompt::Actions(actions)) => matches!(actions.row, Spot::Thread(at) if at.machine == machine),
            Some(ListPrompt::Machine(_)) | None => false,
        };
        if asked {
            self.asking = None;
            self.hide_question(app);
        }
    }

    pub(super) fn stop_browsing(&mut self, machine: Machine) {
        if let Some(ListPrompt::Folder(browser)) = &mut self.asking
            && browser.machine() == machine
        {
            browser.unasked();
        }
    }

    pub(super) fn point_prompt(&mut self, row: RowClick) -> Option<PointerAction> {
        if let (Some(command), Some(ListPrompt::Actions(actions))) = (self.offered.pointed(row), &mut self.asking) {
            actions.on = command;
            return Some(PointerAction::enter());
        }
        let (at, machines) = (self.question.asked.pointed(row)?, self.can_add_on());
        match &mut self.asking {
            Some(ListPrompt::Machine(on)) => *on = *machines.get(at)?,
            Some(ListPrompt::Folder(browser)) => browser.highlight(at),
            _ => return None,
        }
        Some(PointerAction::enter())
    }

    pub fn passes(&self, key: &KeyEvent) -> bool {
        let browses = matches!(self.asking, Some(ListPrompt::Folder(_))) && browse::takes(key);
        self.types() && !self.removal.confirming() && !key.matches("enter") && !key.matches("escape") && !browses
    }

    pub fn types(&self) -> bool {
        matches!(self.asking, Some(ListPrompt::Folder(_) | ListPrompt::Name(_)))
    }

    fn actions(&self, app: &App) -> Vec<Command> {
        asking::THREAD_ACTIONS.iter().copied().filter(|command| self.offers(app, *command)).collect()
    }

    /// The command chosen runs as its key would, the menu gone.
    fn act(&mut self, app: &App, key: &KeyEvent, actions: ThreadActionsMenu) -> Option<ListChoice> {
        let offered = self.actions(app);
        let bindings = self.bindings.clone();
        let entry = |command| offered.contains(&command).then_some(true);
        if let KeyResolution::Runs(command) =
            bindings.borrow().pressed(&keys::press(key), CommandPlace::List, entry, &KeyContext::default())
        {
            return Some(ListChoice::Run(command));
        }
        let at = offered.iter().position(|command| *command == actions.on).unwrap_or(0);
        let by = match () {
            () if key.matches("enter") => return Some(ListChoice::Run(*offered.get(at)?)),
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () => 0,
        };
        let on = offered.get(at.saturating_add_signed(by).min(offered.len().saturating_sub(1)));
        self.asking = on.map(|on| ListPrompt::Actions(ThreadActionsMenu { on: *on, ..actions }));
        None
    }

    fn can_add_on(&self) -> Vec<Machine> {
        asking::add_on(&self.machines.read(), |machine| self.down.contains_key(&machine))
    }

    pub(super) fn machine_choices(&self, at: Machine) -> (Vec<Machine>, usize) {
        let machines = self.can_add_on();
        let place = machines.iter().position(|machine| *machine == at).unwrap_or(0);
        (machines, place)
    }

    fn choose_machine(&mut self, key: &KeyEvent, at: Machine) -> Option<ListChoice> {
        let (machines, place) = self.machine_choices(at);
        if machines.is_empty() {
            self.asking = None;
            self.say("No machine is available to add a folder.".into());
            return None;
        }
        let by = match () {
            () if key.matches("enter") => {
                self.ask_folder(machines[place], ADD_FROM);
                return None;
            }
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () => 0,
        };
        let place = place.saturating_add_signed(by).min(machines.len() - 1);
        self.asking = Some(ListPrompt::Machine(machines[place]));
        None
    }

    pub(super) fn answered(
        &mut self,
        app: &App,
        key: &KeyEvent,
        mut asking: ListPrompt,
        cx: &mut dyn Context,
    ) -> Option<ListChoice> {
        self.said = None;
        if key.matches("escape") {
            self.hide_question(app);
            if self.first_project
                && let ListPrompt::Folder(browser) = asking
            {
                cx.queue(Ask::FirstProject(browser.machine(), None));
            }
            return None;
        }
        let value = self.question.input.value();
        let refusal = match &mut asking {
            ListPrompt::Machine(at) => return self.choose_machine(key, *at),
            ListPrompt::Actions(actions) => return self.act(app, key, *actions),
            ListPrompt::Folder(browser) => {
                let machine = browser.machine();
                let step = browse::key(key).map_or(Step::Stays, |taken| browser.key(taken, &value));
                match step {
                    Step::Stays => None,
                    Step::Types(value) => {
                        self.question.input.set_value(&value);
                        None
                    }
                    Step::Adds(path) => match self.folder_from(machine, &path) {
                        Ok(folder) => {
                            self.hide_question(app);
                            match browser.sought() {
                                Sought::New => self.add(machine, folder, cx),
                                Sought::Moved(project) => self.locate(project, folder, cx),
                            }
                            return None;
                        }
                        Err(why) => Some(why),
                    },
                }
            }
            ListPrompt::Name(target)
                if let Some(why) = asking::name_refused(matches!(target, Target::Project(_)), &value) =>
            {
                Some(why.to_owned())
            }
            ListPrompt::Name(target) => {
                self.hide_question(app);
                self.rename(*target, value.trim().to_owned(), cx);
                return None;
            }
        };
        if let Some(why) = refusal {
            self.tell(why);
        }
        self.asking = Some(asking);
        None
    }

    fn folder_from(&self, machine: Machine, typed: &str) -> Result<String, String> {
        asking::folder_from(typed, self.start_from(machine).as_deref()).map_err(str::to_owned)
    }

    fn start_from(&self, machine: Machine) -> Option<String> {
        let (page, list) = (&self.page, self.copy.read());
        let project = match page.machine == machine {
            true => page
                .project
                .and_then(|id| list.projects.get(&id).map(Arc::as_ref))
                .or_else(|| list.project_in(machine, &page.folder)),
            false => None,
        };
        project.map(|project| project.folder.clone())
    }

    fn ask_folder(&mut self, machine: Machine, value: &str) {
        let from = self.start_from(machine);
        self.question.asked.to_first();
        self.ask(ListPrompt::Folder(Browser::new(machine, from)), value);
    }

    pub fn browse(&mut self, cx: &mut dyn Context) {
        if let Some(ListPrompt::Folder(browser)) = &mut self.asking
            && let Some(ticket) =
                browser.ask(&self.question.input.value(), cx.daemons().up(browser.machine()), |machine, path, from| {
                    cx.daemons().browse_folders(machine, path, from).ok()
                })
        {
            cx.hear(ticket);
            self.awaiting.insert(ticket, Awaiting::Prompt(Request::Browse));
        }
    }

    pub fn browsed(&mut self, machine: Machine, ticket: Ticket, listed: FolderListing) -> bool {
        match &mut self.asking {
            Some(ListPrompt::Folder(browser)) => browser.listed(machine, ticket, listed),
            _ => false,
        }
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.question.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed_anew(&mut self) {
        if let Some(ListPrompt::Folder(browser)) = &mut self.asking
            && let Some(path) = browser.typed_anew(&self.question.input.value())
        {
            self.question.input.set_value(path);
        }
    }

    fn ask(&mut self, asking: ListPrompt, value: &str) {
        self.asking = Some(asking);
        self.question.input.set_value(value);
        self.take_typing();
    }

    /// `marked` counts from the first row drawn. The list's view is at the screen's top left, where the menu is held
    /// from.
    pub(super) fn draw_menu(&self, app: &App, marked: Option<usize>) {
        let Some((ListPrompt::Actions(actions), marked)) = self.asking.as_ref().zip(marked) else { return };
        let on = actions.on;
        let theme = app.theme();
        let entries = self.actions(app);
        let titles = entries.iter().map(|&command| columns(app, self.title(app, command))).max().unwrap_or_default();
        // The menu is as wide as its rows, over the page beside a narrow column, as the pane's menu is.
        let (width, height) = (usize::from(app.size().0), usize::from(self.room.height()));
        let left = usize::from(GUTTER);
        let wide = (MENU_SIDES + titles).min(width.saturating_sub(left + 1));
        // Under the bar, and the margins around it in the column.
        let row = 1 + 2 * usize::from(self.column) + marked;
        let (below, above, tall) = (height.saturating_sub(row + 1), row, entries.len() + 2);
        let (top, tall) = match () {
            () if tall <= below || below >= above => (row + 1, tall.min(below)),
            () => (row - tall.min(above), tall.min(above)),
        };
        let shown = self.offered.show(entries.len(), tall.saturating_sub(2), {
            let at = entries.iter().position(|entry| *entry == on).unwrap_or(0);
            Some((on, at..at + 1))
        });
        let fill = if self.column { theme.input_bg } else { theme.surface };
        self.menu.panel.clear();
        self.menu.panel.bg(fill);
        let inside = wide.saturating_sub(MENU_SIDES);
        for command in &entries[shown] {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            if *command == on {
                view.bg(theme.highlight_bg);
            }
            let mark = Text::new(app, if *command == on { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            let title = cut_end(app, self.title(app, *command), inside);
            view.add(&mark).add(&Text::new(app, title).grow(1.0).wrap(WrapMode::None));
            self.offered.row(&view, *command);
            self.menu.panel.add(&view);
        }
        let size = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        self.menu.place(size(left), size(top), size(wide), size(tall));
        self.menu.view.visible(true);
    }

    pub fn rename_thread(&mut self, thread: ThreadAt, title: String, cx: &mut dyn Context) {
        self.rename(Target::Thread(thread), title, cx);
    }

    fn rename(&mut self, target: Target, title: String, cx: &mut dyn Context) {
        match target {
            Target::Draft(_) => (),
            Target::Thread(thread) => {
                if self.copy.read().threads.get(&thread).is_some_and(|listed| listed.title != title) {
                    self.organize_one(thread, OrganizeAction::Rename(title), cx);
                }
            }
            Target::Project(project) => match cx.daemons().rename_project(project, title) {
                Ok(ticket) => {
                    cx.hear(ticket);
                    self.awaiting.insert(ticket, Awaiting::Prompt(Request::RenameProject));
                }
                Err(_) => self.tell("Not renamed, as the daemon could not be reached.".to_owned()),
            },
        }
    }

    fn add(&mut self, machine: Machine, folder: String, cx: &mut dyn Context) {
        match cx.daemons().add_project(machine, folder.clone()) {
            Ok(ticket) => {
                cx.hear(ticket);
                self.awaiting.insert(ticket, Awaiting::Prompt(Request::AddProject(folder)));
            }
            Err(_) => self.tell("Not added, as the daemon could not be reached.".to_owned()),
        }
    }

    fn locate(&mut self, project: ProjectAt, folder: String, cx: &mut dyn Context) {
        match cx.daemons().locate_project(project, folder.clone()) {
            Ok(ticket) => {
                cx.hear(ticket);
                self.awaiting.insert(ticket, Awaiting::Prompt(Request::LocateProject(project, folder)));
            }
            Err(_) => self.tell("Not located, as the daemon could not be reached.".to_owned()),
        }
    }

    /// Where the daemon does not take the folder, it is asked for again as typed while the list has the keys.
    fn not_located(&mut self, app: &App, project: ProjectAt, folder: &str, reason: &str, cx: &mut dyn Context) {
        self.tell(format!("Cannot locate it: {}", shown_reason(app, reason)));
        if cx.model().has_keys() {
            self.ask_moved(project, folder);
        }
    }

    /// Where the daemon does not add it, it is asked for again as typed while the list has the keys.
    fn not_added(&mut self, app: &App, machine: Machine, folder: &str, reason: &str, cx: &mut dyn Context) {
        self.tell(format!("Cannot add it: {}", shown_reason(app, reason)));
        if cx.model().has_keys() {
            self.ask_folder(machine, folder);
        }
    }

    pub(super) fn answer_prompt(
        &mut self,
        app: &App,
        ticket: Ticket,
        machine: Machine,
        request: Request,
        answer: Answer,
        cx: &mut dyn Context,
    ) {
        match (request, answer) {
            (Request::RenameProject, Answer::Response(Response::Refused(reason))) => {
                self.tell(format!("Cannot rename it: {}", shown_reason(app, &reason)));
            }
            (Request::RenameProject, Answer::Dropped) => {
                self.tell(format!("Cannot rename it: {}", shown_reason(app, DROPPED)));
            }
            (Request::AddProject(_), Answer::Response(Response::Project(ProjectResponse::Made(id)))) => {
                let project = ProjectAt::new(machine, id);
                if !self.machines.hosts_projects(machine) {
                    self.choose_project(project);
                    let on = one_line(app, &self.machines.name(machine));
                    self.say(format!("Added a checkout on {on} for delegated work."));
                } else if cx.model().has_keys() {
                    cx.queue(if self.first_project {
                        Ask::FirstProject(machine, Some(project))
                    } else {
                        Ask::Enter(project)
                    });
                }
            }
            (Request::AddProject(folder), Answer::Response(Response::Refused(reason))) => {
                self.not_added(app, machine, &folder, &reason, cx);
            }
            (Request::AddProject(folder), Answer::Dropped) => self.not_added(app, machine, &folder, DROPPED, cx),
            (Request::LocateProject(project, folder), Answer::Response(Response::Refused(reason))) => {
                self.not_located(app, project, &folder, &reason, cx);
            }
            (Request::LocateProject(project, folder), Answer::Dropped) => {
                self.not_located(app, project, &folder, DROPPED, cx);
            }
            (Request::Browse, Answer::Response(Response::Project(ProjectResponse::Browsed(listed)))) => {
                self.browsed(machine, ticket, listed);
            }
            _ => {}
        }
    }
}
