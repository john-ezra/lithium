//! The project dialog switches a draft to an existing project or adds a folder on a chosen machine.
//! The two paths share a field, a scrolling list and the shell's dialog lifecycle.

mod browse;

use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::listing::Listed;
use crate::look::one_line;
use crate::parts::Icon;
use crate::shown::Showing;
use browse::Folder;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Keystroke, ParentElement,
    Render, ScrollHandle, StatefulInteractiveElement, Subscription, Window,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::client::{Notice, Part, Snapshot};
use lithium_client::daemons::Page;
use lithium_client::group::PickableProject;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::project_picker::{self, ASKS, Chosen, Key, NONE_FOUND, ProjectPicker, Row, TITLE};

pub struct Projects {
    input: Entity<InputState>,
    mode: Mode,
    scroll: ScrollHandle,
    _typed: Subscription,
}

enum Mode {
    Pick(ProjectPicker),
    Machine(Machine),
    Folder(Folder),
}

pub(super) fn add_project(snapshot: &Snapshot) -> Ask {
    let unpaired = snapshot.machines_listed().is_some_and(|group| group.members.is_empty());
    if unpaired && snapshot.roster().is_controller(Machine::HERE) {
        return Ask::Run(Command::Pair);
    }
    match machines(snapshot)[..] {
        [] => Ask::Remark("No machine is available to add a folder.".into()),
        [on] => Ask::PutUp(Opening::ProjectFolder { on, first: false }),
        [first, ..] => Ask::PutUp(Opening::ProjectMachine(first)),
    }
}

fn machines(snapshot: &Snapshot) -> Vec<Machine> {
    lithium_client::asking::add_on(&snapshot.roster(), |machine| !snapshot.up(machine))
}

/// The projects offered, the new thread's own first.
fn offered_now(cx: &App) -> Vec<PickableProject> {
    let read = Listed::of(cx);
    let Page::New(machine) = Showing::global(cx).page() else { return read.pickable_from(None) };
    let folder = read.snapshot().new_thread().choices.folder;
    let own = read.list().projects.iter().find(|(at, project)| at.machine == machine && project.folder == folder);
    read.pickable_from(own.map(|(at, _)| *at))
}

impl Projects {
    fn rows(&self, offered: &[PickableProject], cx: &App) -> Vec<Row> {
        project_picker::rows(&self.input.read(cx).value(), offered)
    }

    fn take(&mut self, key: Key, cx: &mut Context<Self>) {
        let offered = offered_now(cx);
        let rows = self.rows(&offered, cx);
        let Mode::Pick(picking) = &mut self.mode else { return };
        match picking.key(key, &rows) {
            None => {}
            Some(Chosen::Back) => cx.emit(Ask::Close),
            Some(Chosen::Project(at)) => {
                cx.emit(Ask::Close);
                Self::move_to(at, cx);
            }
            Some(Chosen::Add) => cx.emit(Ask::Run(Command::AddProject)),
        }
        cx.notify();
    }

    fn move_to(at: ProjectAt, cx: &mut Context<Self>) {
        let list = Daemons::global(cx).snapshot().list();
        if let Some(project) = list.projects.get(&at) {
            cx.emit(Ask::MoveNew { machine: at.machine, folder: project.folder.clone() });
        }
    }
}

impl EventEmitter<Ask> for Projects {}

impl View for Projects {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Projects)];

    fn available(&self, _command: Command, cx: &App) -> bool {
        let shows_thread = Showing::global(cx).page().thread().is_some();
        project_picker::available(shows_thread, Daemons::global(cx).snapshot().new_thread().starting)
    }

    fn run(&mut self, _command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        match Daemons::global(cx).snapshot().any_project() {
            true => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Projects))),
            false => cx.emit(Ask::Run(Command::AddProject)),
        }
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Mode::Folder(folder) = &mut self.mode {
            return folder.key(keystroke, &self.input, window, cx);
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        let key = match keystroke.key.as_str() {
            "escape" => Key::Escape,
            "up" => Key::Up,
            "down" => Key::Down,
            "enter" => Key::Enter,
            _ => return false,
        };
        if let Mode::Machine(on) = &mut self.mode {
            let offered = machines(Daemons::global(cx).snapshot());
            let at = offered.iter().position(|machine| machine == on);
            match key {
                Key::Escape => cx.emit(Ask::Close),
                Key::Enter if at.is_some() => cx.emit(Ask::PutUp(Opening::ProjectFolder { on: *on, first: false })),
                Key::Enter => {}
                Key::Up | Key::Down => {
                    let by = if key == Key::Up { -1 } else { 1 };
                    let next = at.map_or(0, |at| at.saturating_add_signed(by));
                    if let Some(machine) = offered.get(next) {
                        *on = *machine;
                        self.scroll.scroll_to_item(next);
                        cx.notify();
                    }
                }
            }
        } else {
            self.take(key, cx);
        }
        true
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        match &self.mode {
            Mode::Pick(_) | Mode::Machine(_) => project_picker::KEYS.to_vec(),
            Mode::Folder(folder) => folder.hints(&self.input.read(cx).value()),
        }
    }

    fn has_input(&self, _cx: &App) -> bool {
        matches!(self.mode, Mode::Folder(_))
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        // The browser uses Leader P N to add the typed path while a child folder is highlighted.
        let opened_by = matches!(self.mode, Mode::Pick(_)).then_some(Command::Project);
        KeyState { opened_by, ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        (!matches!(self.mode, Mode::Machine(_))).then(|| self.input.focus_handle(cx))
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Changed(
                Part::List | Part::Machines | Part::Group | Part::NewThread | Part::Offers,
            )) => cx.notify(),
            Heard::Notice(Notice::Answered { ticket, outcome, last: true }) => {
                if let Mode::Folder(folder) = &mut self.mode {
                    folder.answered(*ticket, outcome, cx);
                }
            }
            _ => {}
        }
    }

    fn opened(&mut self, opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.scroll = ScrollHandle::new();
        self.mode = match *opening {
            Opening::ProjectMachine(on) => Mode::Machine(on),
            Opening::ProjectFolder { on, first } => Mode::Folder(Folder::open(on, first, &self.input, window, cx)),
            _ => {
                self.input.update(cx, |input, cx| {
                    input.set_placeholder(ASKS, window, cx);
                    input.set_value("", window, cx);
                });
                Mode::Pick(ProjectPicker::default())
            }
        };
        cx.notify();
    }

    fn put_away(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.mode = Mode::Pick(ProjectPicker::default());
    }
}

impl Feature for Projects {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let typed = cx.subscribe_in(&input, window, |projects: &mut Self, input, event: &InputEvent, window, cx| {
            if let InputEvent::Change = event {
                match &mut projects.mode {
                    Mode::Pick(picking) => picking.afresh(),
                    Mode::Machine(_) => {}
                    Mode::Folder(folder) => folder.typed(input, window, cx),
                }
                cx.notify();
            }
        });
        Self { input, mode: Mode::Pick(ProjectPicker::default()), scroll: ScrollHandle::new(), _typed: typed }
    }
}

impl Render for Projects {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picking = match &mut self.mode {
            Mode::Pick(picking) => picking,
            Mode::Machine(on) => return machine_list(*on, &self.scroll, cx),
            Mode::Folder(folder) => return folder.draw(&self.input, &self.scroll, cx),
        };
        let offered = offered_now(cx);
        let rows = project_picker::rows(&self.input.read(cx).value(), &offered);
        let at = picking.at(&rows);
        let mut lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .filter_map(|(number, row)| {
                let (name, on) = project_picker::named(*row, &offered)?;
                let beside = Some(one_line(&on)).filter(|on| !on.is_empty());
                let on_cursor = Some(number) == at;
                Some(Line::Choice {
                    name: one_line(&name),
                    description: String::new(),
                    beside,
                    chosen: false,
                    on_cursor,
                })
            })
            .collect();
        if lines.is_empty() {
            lines.push(Line::Said(NONE_FOUND.to_owned()));
        }
        let clicked = |projects: &mut Self, number: usize, _: &mut Window, cx: &mut Context<Self>| {
            let offered = offered_now(cx);
            let Some(row) = projects.rows(&offered, cx).into_iter().nth(number) else { return };
            let Mode::Pick(picking) = &mut projects.mode else { return };
            picking.point(row);
            projects.take(Key::Enter, cx);
        };
        let field = dialog::field(Icon::Search, &self.input, cx);
        let rows = choices::rows(lines, &self.scroll, true, clicked, cx);
        dialog::frame(TITLE, None::<&str>, cx).child(field).child(rows)
    }
}

fn machine_list(on: Machine, scroll: &ScrollHandle, cx: &mut Context<Projects>) -> gpui::Div {
    let snapshot = Daemons::global(cx).snapshot();
    let roster = snapshot.roster();
    let offered = machines(snapshot);
    let frame = dialog::frame(project_picker::ADD, None::<&str>, cx);
    if offered.is_empty() {
        return frame.child(dialog::said("No machine is available to add a folder.", cx));
    }
    let rows = offered.into_iter().enumerate().map(|(at, machine)| {
        let name = roster.paired_name(machine).map_or_else(|| "This machine".to_owned(), |name| one_line(&name));
        dialog::row(("machine", at), on == machine, name, None, cx).on_click(
            cx.listener(move |_, _, _, cx| cx.emit(Ask::PutUp(Opening::ProjectFolder { on: machine, first: false }))),
        )
    });
    frame.child(dialog::list("machines", scroll).children(rows))
}
