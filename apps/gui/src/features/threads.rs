//! The projects and their threads, in the column on the left, as the terminal interface lists them: the rows, their
//! order and what each says are the client library's ([`lithium_client::listing`] and
//! [`lithium_client::standing`]); this keeps which row is chosen, whether the archive or the Settled shelf shows, and
//! what it asked of the daemons, and draws. Its commands act on the row chosen, or on the page's own row where they are
//! run from the page; the row actions and their answers are in [`actions`].

mod actions;
mod browse;
mod prompts;
mod rename;
mod rows;

use crate::daemons::{Daemons, Link};
use crate::feature::KeyState;
use crate::feature::{Ask, Feature, Heard, Place, View, Word};
use crate::keys::{self, Command, Hint};
use crate::listing::Listed;
use crate::look::{self, UNIT};
use crate::preferences;
use crate::shown::Showing;
use actions::Awaiting;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, Keystroke,
    ListAlignment, ListState, MouseButton, ParentElement, Pixels, Render, Styled, Subscription,
    UniformListScrollHandle, Window, canvas, div, px,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::client::{Notice, Part, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::ThreadPlace;
use lithium_client::keys::Placed;
use lithium_client::listing::{self, Beside, DraftId, Listing, Row, Spot};
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::unsent::{DraftOf, has_draft};
use prompts::Asking;
pub use rename::Rename;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub struct Threads {
    focus: FocusHandle,
    /// The row chosen, which the keys act on.
    cursor: Option<Spot>,
    /// The rows as last drawn, and where the thread chosen stood then, which tells a thread settled or archived just
    /// now from one that already was.
    seen: Vec<Spot>,
    chosen_place: Option<(ThreadAt, ThreadPlace)>,
    archive: bool,
    settled_open: bool,
    said: Option<Said>,
    awaiting: HashMap<Ticket, Awaiting>,
    /// The threads asked to be deleted, until their daemon answers.
    deleting: HashSet<ThreadAt>,
    /// The settled threads archived together, told of in one line once each has its answer.
    shelving: Option<lithium_client::listing::Shelving>,
    rows_list: ListState,
    /// Shape of row heights last synced into `rows_list` (total count, apart-padded indices, settled index and spacer).
    rows_shape: rows::RowsShape,
    /// Measured viewport height of the rows list, used to push the Settled shelf to the foot when rows are short.
    rows_height: Pixels,
    /// Whether the cursor row should be scrolled into view after syncing `rows_list` on next render.
    follow: bool,
    /// Of the folders listed under the field of a project being added.
    folders: UniformListScrollHandle,
    /// The column's width as last laid out, which says whether a row's state is told in a word beside its mark.
    wide: Pixels,
    /// Whether it has the keys.
    keyed: bool,
    /// What it asked to confirm deleting or removing.
    confirming: Option<actions::Removal>,
    /// Whether it put a question to the user that has the keys, which it takes back keeping the row it asked of.
    questioned: bool,
    /// Whether it took the keys from the page for one menu or question, as the terminal's screen covers the page with
    /// it, and so gives them back once that is answered.
    acting: bool,
    /// What it asks the user in place, and the field a name or a folder is typed into.
    asking: Option<Asking>,
    input: Entity<InputState>,
    /// The folders of the machine a project is being added on, under the field its path is typed into.
    browser: Option<browse::Browser>,
    _focus: [Subscription; 3],
}

/// What its status line says, at its foot.
struct Said {
    text: String,
    refusing: bool,
}

/// How wide the column is for each state to be told in a word beside its mark: the terminal's 48 columns.
const WORDS_FROM: Pixels = px(360.);

impl EventEmitter<Ask> for Threads {}

/// The row of the page's own new thread.
fn current_draft(read: &Listed) -> DraftId {
    read.snapshot().new_thread().aside.current
}

impl Threads {
    /// The project the page's new thread is in, where the page shows one, which the list shows though it has no
    /// thread.
    fn drafting(&self, read: &Listed, cx: &App) -> Option<ProjectAt> {
        let Page::New(machine) = Showing::global(cx).page() else { return None };
        let project = read.list().project_in(machine, &read.snapshot().new_thread().choices.folder)?;
        Some(ProjectAt::new(machine, project.id))
    }

    /// The project of the page's new thread's own row, which shows as the user asked for it or something is typed in
    /// it.
    fn drafted(&self, read: &Listed, cx: &App) -> Option<ProjectAt> {
        let drafted = has_draft(Showing::global(cx).asked(), &read.snapshot().draft(DraftOf::New));
        self.drafting(read, cx).filter(|_| drafted)
    }

    fn listing(&self, read: &Listed, cx: &App) -> Listing {
        match self.archive {
            true => Listing::Archive,
            false => self.jumps(read, cx),
        }
    }

    /// What a number jumps among: the projects' rows, whether or not the archive shows.
    fn jumps(&self, read: &Listed, cx: &App) -> Listing {
        let here = Showing::global(cx).page().thread();
        Listing::Projects { here: listing::row_shown(read.list(), read.family(), here), open: self.settled_open }
    }

    fn ordered<'a>(&self, read: &'a Listed, listing: Listing, cx: &App) -> Vec<Row<'a>> {
        let drafting = self.drafting(read, cx);
        let drafts = read.snapshot().new_thread().aside.rows(read.list(), self.drafted(read, cx));
        let every_project = preferences::in_force(cx).every_project.unwrap_or(false);
        let beside = Beside { drafts: &drafts, drafting, every_project };
        listing::ordered(read.list(), read.family(), read.groups(), listing, beside)
    }

    fn order(&self, read: &Listed, cx: &App) -> Vec<Spot> {
        self.ordered(read, self.listing(read, cx), cx).iter().map(Row::spot).collect()
    }

    fn jump_rows(&self, read: &Listed, cx: &App) -> Vec<Spot> {
        listing::jump_rows(&self.ordered(read, self.jumps(read, cx), cx))
    }

    /// The row chosen moves with the rows, as the terminal's does: it stays where it still shows, and else goes to the
    /// nearest that does.
    fn rows_moved(&mut self, cx: &App) {
        let read = Listed::of(cx);
        let order = self.order(&read, cx);
        if let Some(cursor) = self.cursor {
            let left = match (cursor, self.chosen_place) {
                (Spot::Thread(at), Some((chosen, held))) if chosen == at => {
                    read.list().threads.get(&at).is_some_and(|t| {
                        (held.settled.is_none() && t.place.settled.is_some())
                            || (held.archived.is_none() && t.place.archived.is_some())
                    })
                }
                _ => false,
            };
            self.cursor = listing::chosen_after(cursor, &self.seen, &order, left, read.list());
        }
        if self.cursor.is_none_or(|cursor| !order.contains(&cursor)) {
            let rows = self.ordered(&read, self.listing(&read, cx), cx);
            self.cursor = listing::first(&rows);
        }
        self.remember(&read, order);
    }

    fn remember(&mut self, read: &Listed, order: Vec<Spot>) {
        self.seen = order;
        self.chosen_place = match self.cursor {
            Some(Spot::Thread(at)) => read.list().threads.get(&at).map(|thread| (at, thread.place)),
            _ => None,
        };
    }

    /// As the list takes the keys: the row of a thread asking, else the page's, else the one chosen before.
    fn choose_on_showing(&mut self, cx: &App) {
        let read = Listed::of(cx);
        let rows = self.ordered(&read, self.listing(&read, cx), cx);
        let shown = Showing::global(cx).page().thread();
        self.cursor = listing::chosen_on_showing(&rows, read.list(), read.family(), shown, self.cursor);
        let order = rows.iter().map(Row::spot).collect();
        self.remember(&read, order);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let read = Listed::of(cx);
        let order = self.order(&read, cx);
        if let Some(stepped) = listing::stepped(&order, self.cursor, by) {
            self.cursor = Some(stepped);
            self.remember(&read, order);
            self.follow_cursor();
            cx.notify();
        }
    }

    fn follow_cursor(&mut self) {
        self.follow = true;
    }

    /// Enter on the row chosen: a thread opens, a project opens on its thread, the page's new thread shows, and the
    /// shelf opens or shuts. The keys go back to the page but for the shelf's.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spot) = self.cursor else { return };
        match spot {
            Spot::Settled if !self.archive => {
                self.settled_open = !self.settled_open;
                self.rows_moved(cx);
                cx.notify();
            }
            Spot::Settled => {}
            Spot::Thread(at) if !self.archive => self.open(Ask::Open(at), cx),
            Spot::Thread(_) => {}
            Spot::Project(key) if !self.archive => {
                let read = Listed::of(cx);
                let machine = Showing::global(cx).machine();
                if let Some(group) = read.group(key) {
                    let (at, _) = group.acts_on(machine);
                    self.open(Ask::Enter(at), cx);
                }
            }
            Spot::Project(_) => {}
            Spot::Draft(id) => self.open_draft(id, cx),
        }
        _ = window;
    }

    /// The page's own new thread's row puts the column away, and another's shows that one.
    fn open_draft(&mut self, id: DraftId, cx: &mut Context<Self>) {
        match id == current_draft(&Listed::of(cx)) {
            true => cx.emit(Ask::Close),
            false => self.open(Ask::OpenDraft(id), cx),
        }
    }

    /// What it took the keys from the page for is answered, so the page has them again, as the terminal's screen
    /// shows the page again once the list no longer asks anything.
    fn done_acting(&mut self, cx: &mut Context<Self>) {
        if self.acting && self.asking.is_none() && !self.questioned {
            self.acting = false;
            cx.emit(Ask::Close);
        }
    }

    fn open(&mut self, ask: Ask, cx: &mut Context<Self>) {
        cx.emit(ask);
        cx.emit(Ask::Close);
    }

    fn say(&mut self, text: String, refusing: bool) {
        self.said = Some(Said { text, refusing });
    }

    /// The hint for enter, where enter does something on the row chosen.
    fn enter_hint(&self, cx: &App) -> Option<&'static str> {
        match self.cursor {
            _ if self.archive || Daemons::global(cx).snapshot().list().projects.is_empty() => None,
            Some(Spot::Project(_)) => Some("open project"),
            Some(Spot::Settled) if self.settled_open => Some("hide settled"),
            Some(Spot::Settled) => Some("show settled"),
            _ => Some("open"),
        }
    }
}

impl View for Threads {
    const OWNERS: &[keys::Owner] = &[keys::Owner::List];

    fn available(&self, command: Command, cx: &App) -> bool {
        self.works(command, cx)
    }

    fn why_not(&self, command: Command, cx: &App) -> Option<&'static str> {
        self.refuses(command, cx)
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        self.titled(command, cx)
    }

    fn acts_on(&self, command: Command, cx: &App) -> Option<String> {
        self.named(command, cx)
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.said = None;
        self.act(command, window, cx);
        cx.notify();
    }

    /// The keys that move the row chosen and open it, and escape, which leaves the archive or gives the keys back.
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.asking.is_some() {
            let took = self.prompt_key(keystroke, window, cx);
            self.done_acting(cx);
            return took;
        }
        // What it said stays until the next key, whatever that key does, as in the terminal interface.
        if self.said.take().is_some() {
            cx.notify();
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        let page = isize::try_from(self.seen.len().min(20)).unwrap_or(1).max(1);
        let taken = match keystroke.key.as_str() {
            "up" => Some(-1),
            "down" => Some(1),
            "pageup" => Some(-page),
            "pagedown" => Some(page),
            _ => None,
        };
        if let Some(by) = taken {
            self.step(by, cx);
            return true;
        }
        match keystroke.key.as_str() {
            "escape" if self.archive => {
                self.archive = false;
                self.cursor = None;
                self.rows_moved(cx);
                cx.notify();
                true
            }
            "escape" => {
                cx.emit(Ask::Close);
                true
            }
            "enter" => {
                self.enter(window, cx);
                true
            }
            _ => false,
        }
    }

    /// Enter's own word first, then the commands the table places on the list's keys line.
    fn hints(&self, cx: &App) -> Vec<Hint> {
        if let Some(asking) = self.asking_hints(cx) {
            return asking;
        }
        let enter = self.enter_hint(cx);
        let bindings = keys::bindings(cx);
        let works = |command: Command| self.works(command, cx);
        let commands = keys::COMMANDS.iter().filter(|entry| entry.placed == Placed::List);
        let commands = commands.filter_map(|entry| {
            // The list of commands is the shell's to show, whatever row is chosen.
            let shells = entry.command == Command::Commands;
            let does = if shells { entry.hint } else { self.word(entry.command, cx)? };
            (enter != Some(does)).then(|| bindings.hint(entry.command, does, works)).flatten()
        });
        let rows = self.archive || !Daemons::global(cx).snapshot().list().projects.is_empty();
        let before = enter.map(|does| Hint::own("enter", does)).into_iter().chain([Hint::own("esc", "back")]);
        let after = rows.then(|| Hint::own("↑↓", "choose")).into_iter();
        before.chain(commands).chain(after).collect()
    }

    /// The field, while it asks for a name or a folder.
    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(if self.typing() { self.input.focus_handle(cx) } else { self.focus.clone() })
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { asking: self.asking.is_some(), ..KeyState::default() }
    }

    /// A name or a folder asked for, as the terminal's list counts what it asks.
    fn has_input(&self, _cx: &App) -> bool {
        self.asking.is_some_and(|asking| asking.types())
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Link | Heard::Notice(Notice::Changed(Part::Machines | Part::Group)) => cx.notify(),
            // A new thread put aside, taken up or discarded moves the rows, and the row chosen with them.
            Heard::Notice(Notice::Changed(Part::Drafts | Part::NewThread)) => {
                self.rows_moved(cx);
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::List)) => {
                self.rows_moved(cx);
                cx.notify();
            }
            // Which projects it lists follows "Projects in the list".
            heard if preferences::moved(heard) => {
                self.rows_moved(cx);
                cx.notify();
            }
            Heard::Notice(Notice::Answered { ticket, outcome, last }) => {
                if self.answered(*ticket, outcome, *last, window, cx) {
                    cx.notify();
                }
            }
            Heard::Shown => {
                self.rows_moved(cx);
                cx.notify();
            }
            Heard::Word(Word::FirstFolder(on)) => self.first_folder(*on, window, cx),
            Heard::Word(Word::FirstProject(project)) => {
                let read = Listed::of(cx);
                let group = project.map_or(lithium_client::group::GroupKey::NoProject, |at| read.group_of(at));
                self.cursor = Some(Spot::Project(group));
                self.rows_moved(cx);
                self.follow_cursor();
                cx.notify();
            }
            Heard::Word(Word::Archive) => {
                self.archive = true;
                self.cursor = None;
                self.rows_moved(cx);
                window.focus(&self.focus, cx);
                cx.notify();
            }
            Heard::Word(Word::DiscardDraft) => self.ask_discard_current(cx),
            // What it said goes, as with any key, and a row's menu, the leader's lists acting on the row it was opened
            // for.
            Heard::Word(Word::Led) => {
                self.said = None;
                if matches!(self.asking, Some(Asking::Actions(..))) {
                    self.asking = None;
                }
                cx.notify();
            }
            Heard::Word(Word::Say(crate::feature::SaidIn::List, said)) => {
                self.say(said.clone(), true);
                cx.notify();
            }
            Heard::Word(Word::Organize(at, change)) => self.organize_one(*at, change.clone(), cx),
            Heard::Confirmed(choice) => self.confirmed(choice, cx),
            _ => {}
        }
    }
}

impl Feature for Threads {
    const PLACE: Place = Place::Threads;

    /// It hears itself take the keys and give them up, before the shell asks what its keys line names.
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        // GPUI tells of focus while it draws, when a notice to draw again goes unheard, so it is sent once it is done.
        let taken = cx.on_focus_in(&focus, window, |threads, window, cx| {
            threads.keyed = true;
            // A menu opened as the list took the keys stays on the row it is for, as the row a question was put of does
            // once it is answered.
            let questioned = std::mem::take(&mut threads.questioned);
            if threads.asking.is_none() && !questioned {
                threads.choose_on_showing(cx);
            }
            threads.follow_cursor();
            threads.done_acting(cx);
            cx.defer_in(window, |_, _, cx| cx.notify());
        });
        // A question it asked takes the keys from it, and it takes them back once it is answered. A menu or prompt of
        // its own goes as anything else takes them, as a click elsewhere or the column hidden, as the terminal
        // interface's list lets its prompt go as it hides.
        let given = cx.on_focus_out(&focus, window, |threads, _, window, cx| {
            threads.keyed = false;
            threads.said = None;
            threads.acting &= threads.questioned;
            if !threads.questioned {
                (threads.asking, threads.browser) = (None, None);
            }
            cx.defer_in(window, |_, _, cx| cx.notify());
        });
        let input = cx.new(|cx| InputState::new(window, cx));
        let typed = cx.subscribe_in(&input, window, |threads, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                threads.typed(window, cx);
            }
        });
        Self {
            focus,
            cursor: None,
            seen: Vec::new(),
            chosen_place: None,
            archive: false,
            settled_open: false,
            said: None,
            awaiting: HashMap::new(),
            deleting: HashSet::new(),
            shelving: None,
            rows_list: ListState::new(0, ListAlignment::Top, px(400.)),
            rows_shape: rows::RowsShape::default(),
            rows_height: px(0.),
            follow: false,
            folders: UniformListScrollHandle::new(),
            wide: px(0.),
            keyed: false,
            confirming: None,
            questioned: false,
            acting: false,
            asking: None,
            browser: None,
            input,
            _focus: [taken, given, typed],
        }
    }
}

impl Render for Threads {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keyed = self.keyed;
        let read = Rc::new(Listed::of(cx));
        let daemons = Daemons::global(cx);
        // The library keeps its copy through a drop, as the terminal interface lists it; before the daemon first
        // answers there is nothing to list, and the page says why.
        let body = match daemons.link() {
            _ if daemons.client().is_some() => self.rows(Rc::clone(&read), keyed, window, cx).into_any_element(),
            Link::Starting => look::note("Linking to the daemon", cx).px(UNIT * 2.).into_any_element(),
            Link::Down(_) | Link::Linked => div().into_any_element(),
        };
        let measured_width = cx.entity().downgrade();
        let measured_height = cx.entity().downgrade();
        // GPUI does not hear a notice to draw again while it draws, so the rows are drawn again once it is done.
        let measure = canvas(
            move |bounds, window, cx| {
                _ = measured_width.update(cx, |threads, cx| {
                    if threads.wide != bounds.size.width {
                        threads.wide = bounds.size.width;
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                });
            },
            move |_, _, window, cx| {
                _ = measured_height.update(cx, |threads, cx| {
                    let height = threads.rows_list.viewport_bounds().size.height;
                    if threads.rows_height != height {
                        threads.rows_height = height;
                        if threads.rows_shape.settled.is_some() {
                            cx.defer_in(window, |_, _, cx| cx.notify());
                        }
                    }
                });
            },
        )
        .absolute()
        .size_full();
        // The shell keeps the window's margin about the column, so what it holds runs from edge to edge of its room:
        // a row's fill as wide as the buttons under the list, and its words in line with theirs.
        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, cx.listener(|threads, _, window, cx| window.focus(&threads.focus, cx)))
            .child(measure)
            .child(self.head(&read, cx))
            .children(self.question(&read, cx))
            .child(body)
            .children(self.foot(keyed, cx))
    }
}
