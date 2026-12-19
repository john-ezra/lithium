//! The page, which draws what it shows and the rows around it. Its rows are shared out here from numbers alone, rather
//! than left to the layout, so that what shows is the same on every terminal and the keys that answer a request can know
//! that they are on screen.

use crate::chooser;
use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::composer::{self, Label};
use crate::conversation;
use crate::feature::{self, Ask, Context, Lent, Model, Tone};
use crate::find::{self, FindLine};
use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::focus::PageLayer;
use crate::frame::{self, Room};
use crate::group::NO_PROJECT;
use crate::issues;
use crate::keys::{self, Command, Hint};
use crate::keys_line::{self, KeysLine};
use crate::limits::{self, Form, LimitsText};
use crate::list::{ThreadStanding, branch_shown, running_badge, watch_holds_for};
use crate::menu::{self, Then};
use crate::message_box::{MessageBox, SendMode};
use crate::recall::Direction;
use crate::search::capitalized;
use crate::shown::{LeavePermit, PageContents, Shown};
use crate::theme::{self, BAR, BLOCK_SIDES, LEFT, RIGHT};
use crate::tray::Tray;
use crate::worktree::WorktreeChoice;
use lithium_client::daemons::Daemons;
use lithium_client::data::{
    Action, GitStanding, GoalStatus, ItemId, ItemKind, ModelList, OptionValue, Selection, TaskStatus, Thread, ThreadId,
    ThreadState,
};
use lithium_client::link::{Disconnected, Outage};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::{Draft, DraftOf, EditEnd, Unsent};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WantedRows {
    pub session: bool,
    pub request: Option<RequestRows>,
    pub refusal: u16,
    pub choice: u16,
    pub notice: bool,
    pub goal: bool,
    pub cue: bool,
    /// At least one.
    pub message: u16,
    pub footer: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestRows {
    pub line: u16,
    /// The rows of the line that show with the keys or not at all.
    pub lead: u16,
    pub glance: u16,
    /// The fewest rows that can show the details or one page of them.
    pub minimum_glance: u16,
    /// None while they cannot act.
    pub keys: u16,
}

/// A part given none is not drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub bar: u16,
    pub session: u16,
    pub conversation: u16,
    pub gap: u16,
    pub line: u16,
    pub glance: u16,
    pub keys: u16,
    pub choice: u16,
    pub refusal: u16,
    pub notice: u16,
    pub goal: u16,
    pub cue: u16,
    /// Shown only with at least one line, and then with the [`BOX_ROWS`] around them.
    pub message: u16,
    /// None, or [`FOOTER_ROWS`] with the row that sets it off from the text.
    pub footer: u16,
}

/// The space above and below the text.
pub const BOX_ROWS: u16 = 2;

/// An empty row between the footer and the text, and the footer's own.
pub const FOOTER_ROWS: u16 = 2;

pub const CONVERSATION_LEAST: u16 = 5;

pub const CONVERSATION_BESIDE_SESSION: u16 = 3;

/// Each part takes its rows in turn, so the order of the steps is their order of priority.
pub fn share(height: u16, wants: WantedRows) -> Rows {
    let mut left = Left(height);
    let mut rows = Rows { bar: left.take(1), ..Rows::default() };
    let footer = if wants.footer { FOOTER_ROWS } else { 0 };
    // Review takes the box's place only if the choices and their context fit together.
    if let Some(request) = wants.request.filter(|request| request.keys > 0)
        && left.take_whole(request.keys.saturating_add(request.lead).saturating_add(request.minimum_glance)) > 0
    {
        rows.keys = request.keys;
        rows.line = request.lead;
        rows.glance = request.minimum_glance + left.take(request.glance - request.minimum_glance);
    } else {
        rows.message = left.take_whole(BOX_ROWS + footer + 1).min(1);
        rows.footer = if rows.message > 0 { footer } else { 0 };
    }
    if let Some(request) = wants.request {
        rows.line += left.take(request.line.saturating_sub(rows.line));
    }
    rows.choice = left.take(wants.choice);
    rows.refusal = left.take(wants.refusal);
    rows.notice = left.take(u16::from(wants.notice));
    rows.goal = left.take(u16::from(wants.goal));
    rows.cue = left.take(u16::from(wants.cue));
    if rows.message > 0 {
        rows.message += left.take(wants.message.saturating_sub(1));
    }
    rows.conversation = left.take(CONVERSATION_LEAST);
    if rows.keys == 0 {
        rows.glance = left.take(wants.request.map_or(0, |request| request.glance));
    }
    rows.conversation += left.take(u16::MAX);
    if rows.line > 0 && rows.conversation > 1 {
        rows.gap = 1;
        rows.conversation -= 1;
    }
    if wants.session && has_room_for_session(rows) {
        rows.session = 1;
        rows.conversation -= 1;
    }
    rows
}

/// The bar and the session row.
pub const OVER_COMPANION: u16 = 2;

pub fn over_companion(height: u16) -> Rows {
    let mut left = Left(height);
    Rows { bar: left.take(1), session: left.take(OVER_COMPANION - 1), ..Rows::default() }
}

pub fn has_room_for_session(given: Rows) -> bool {
    given.session > 0 || given.conversation > CONVERSATION_BESIDE_SESSION
}

struct Left(u16);

impl Left {
    fn take(&mut self, want: u16) -> u16 {
        let given = want.min(self.0);
        self.0 -= given;
        given
    }

    fn take_whole(&mut self, want: u16) -> u16 {
        if want <= self.0 { self.take(want) } else { 0 }
    }
}

/// The page: the thread shown with its conversation, or a new thread with the question that starts it, under a bar
/// and the session row, over the message box and the rows around it. It holds what it shows and the box, draws all of
/// it from the model and from the facts the shell works out once per draw, and shares out its own rows.
pub struct Page {
    pub shown: Shown,
    pub message_box: MessageBox,
    pub find: FindLine,
    pub choice: WorktreeChoice,
    /// Said under the bar until cleared.
    pub notes: Vec<Note>,
    /// The keys the page names, which the keys view lists too.
    pub named: KeysLine,
    pub view: View,
    /// The thread's pane.
    pub room: Room,
    /// What the conversation, the message box, and the rows around them keep to.
    pub lane: Room,
    /// Whether a thread keeps to the lane, as a new thread always does.
    readable: bool,
    /// What shows under the bar: the conversation, or the new thread's question.
    body: View,
    /// Turns of the wheel beside the lane, which scroll the conversation as those over it do.
    wheeled: Rc<Cell<isize>>,
    hero: View,
    foot: View,
    bar: View,
    title: Text,
    status: Text,
    session: View,
    limits: Text,
    session_said: RefCell<SessionLine>,
    session_room: Cell<bool>,
    refusal: Text,
    refusal_row: View,
    updates: Text,
    asks: Text,
    /// A click on the project the page names chooses another.
    asks_keys: keys_line::NamedKeys,
    aside: Text,
    aside_keys: KeysLine,
    others: Text,
    others_row: View,
    goal: Text,
    goal_row: View,
    cue: Text,
    cue_row: View,
    composer: View,
    footer: composer::Row,
    strip: composer::Row,
    subagent_bar: View,
    subagent_lead: Text,
    runs_alone: Text,
    unmarked: Unmarked,
}

/// What the page draws from that is worked out by the shell, once for each time it is drawn.
pub struct PageFacts {
    /// The key of each command [`Page::named_commands`] gives and of [`Self::halts`], where the command works and its
    /// key is its own.
    pub keys: HashMap<Command, String>,
    /// The command the table puts on the send button that stands in for sending now, as stopping a turn does.
    pub halts: Option<Command>,
    pub keyed: Keyed,
    /// Whether the thread's pane is the one the panes give the keys to, which lights the box's edge.
    pub lit: bool,
    /// Whether a pane beside covers the thread's, which then keeps only its bar and session row.
    pub covered: bool,
    /// The thread's title, as the projects list names it.
    pub title: String,
    /// The title of the page's project, as the projects list has it.
    pub project: Option<String>,
    /// Whether the page waits to learn whether there is a project, before asking for one.
    pub awaiting_projects: bool,
    pub asking: Asking,
    pub child: Option<(Machine, String)>,
    /// The link to the page's daemon, while it is down.
    pub down: Option<Disconnected>,
    /// What the projects list says of each machine it could not list.
    pub not_listed: Vec<String>,
    pub updates: usize,
    /// Whether the details column says all the session row would.
    pub detailed: bool,
}

fn activity_word(app: &App, model: &Model, facts: &PageFacts, thread: &Thread) -> String {
    let mut parts = Vec::new();
    let terminal = thread.terminal_hints().next();
    match ThreadStanding::of(thread) {
        ThreadStanding::Running | ThreadStanding::TerminalOpen | ThreadStanding::TerminalBlocked => {}
        ThreadStanding::In(ThreadState::Idle) if facts.child.is_some() || terminal.is_some() => {}
        ThreadStanding::In(ThreadState::Waiting) => {
            if thread.running_turn.is_some() || thread.awaits_a_command() || facts.child.is_none() {
                let reason = thread.wait_reason().unwrap_or_else(|| "waiting".to_owned());
                parts.push(one_line(app, &reason));
            }
        }
        own => parts.push(own.word(&app.theme()).0.to_owned()),
    }
    parts.extend(watch_holds_for(thread));
    if let Some((machine, label)) = &facts.child {
        let place = if *machine != model.on() {
            format!(" on {}", one_line(app, &model.machine_name(*machine)))
        } else {
            String::new()
        };
        parts.push(format!("{}{place}", one_line(app, label)));
    }
    if let Some(hint) = terminal {
        let mut label = if hint.unknown() && thread.terminals.len() == 1 {
            "terminal open".to_owned()
        } else {
            crate::terminal::label(hint)
        };
        let others = thread.terminals.len().saturating_sub(usize::from(thread.terminals.contains(&hint.number)));
        if others > 0 {
            label.push_str(&format!(" · {others} more open"));
        }
        parts.push(label);
    }
    parts.join(" · ")
}

impl PageFacts {
    fn key(&self, command: Command) -> Option<String> {
        self.keys.get(&command).cloned()
    }

    fn hint(&self, command: Command, does: &'static str) -> Option<Hint> {
        Some(Hint { key: self.key(command)?.into(), does, command: Some(command) })
    }
}

/// Said under the page's bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub said: String,
    pub tone: Tone,
}

impl From<String> for Note {
    fn from(said: String) -> Self {
        Self { said, tone: Tone::Fault }
    }
}

/// The commands whose keys every page names.
const NAMED: [Command; 6] =
    [Command::Project, Command::Model, Command::Mode, Command::Settings, Command::Updates, Command::Queue];

/// Those a new thread's page names besides, for where and how the thread starts.
const NAMED_NEW: [Command; 4] = [Command::NewWithoutProject, Command::Host, Command::Worktree, Command::Branch];

/// Whether the page has the keys, and so names its own on its keys line.
pub enum Keyed {
    Here,
    /// What has the keys names these on the page's line.
    Elsewhere(Vec<Hint>),
}

/// The threads besides the one shown that ask, and the keys that go to them, where those keys reach the page.
#[derive(Default)]
pub struct Asking {
    pub threads: usize,
    /// Those of the thread shown whose panes are not on screen.
    pub side_chats: usize,
    pub threads_key: Option<String>,
    pub side_chats_key: Option<String>,
}

/// The page's features, as each acts through a context of its own, so that what it asks is carried out as its own and
/// what comes back finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Conversation,
    MessageBox,
}

/// Lent to the page as it acts: the context each of its features acts through in turn, which keeps what each asked,
/// in the order asked.
pub struct Around<'a> {
    lent: Lent<'a>,
    part: Part,
    asked: Vec<(Part, Vec<Ask>)>,
}

impl<'a> Around<'a> {
    pub fn new(lent: Lent<'a>) -> Self {
        Self { lent, part: Part::MessageBox, asked: Vec::new() }
    }

    fn by(&mut self, part: Part) -> &mut dyn Context {
        self.part = part;
        self
    }

    /// What each feature asked, a run of asks at a time.
    pub fn done(self) -> Vec<(Part, Vec<Ask>)> {
        self.asked
    }
}

impl Context for Around<'_> {
    fn model(&self) -> Model<'_> {
        self.lent.model()
    }

    fn daemons(&mut self) -> &mut Daemons {
        self.lent.daemons()
    }

    fn queue(&mut self, ask: Ask) {
        match self.asked.last_mut() {
            Some((part, asks)) if *part == self.part => asks.push(ask),
            _ => self.asked.push((self.part, vec![ask])),
        }
    }
}

/// What the page last drew of what features change without a word: its own draft, the new thread's choices where it
/// starts one and the branch its folder is moving to, the model chosen for the thread shown and whether it is
/// rewinding.
#[derive(Default, PartialEq)]
struct Unmarked {
    draft: Arc<Draft>,
    new: Option<Arc<NewThread>>,
    switching: Option<String>,
    runs_on: Option<(String, Option<Selection>)>,
    rewinding: bool,
}

#[derive(Clone, Copy, Default)]
struct Queue {
    editing: bool,
    held: bool,
    running: bool,
}

/// Which of the foot's lines above the message box have words to show.
#[derive(Clone, Copy)]
struct Footing {
    notice: bool,
    goal: bool,
    cue: bool,
}

const REWINDING: &str = "rewinding conversation";

const RUNS_ALONE: &str = "Runs on its own";

const BUILD_IN: &str = "What should we build in ";

/// What the page asks, the key to start another way, and a blank row.
const HERO_ROWS: u16 = 3;

/// A blank row between the strip and the box, and the strip's own.
const STRIP_ROWS: u16 = 2;

const PROJECT_LEAST: usize = 12;

const TITLE_LEAST: usize = 2;

/// So the start of a long name, such as a cloud provider's model identifier, still fits the footer.
const SETTING_MOST: usize = 24;

const IDLE_BUTTON: f32 = 0.64;

const STRIP_LEAD: &str = " │ ";

type SessionLine = Vec<Span<'static>>;

pub struct RunSettings {
    model: String,
    options: Vec<String>,
    pub mode: String,
}

impl RunSettings {
    pub fn model_and_options(&self) -> String {
        let parts = [&self.model].into_iter().chain(&self.options).filter(|part| !part.is_empty());
        parts.map(String::as_str).collect::<Vec<_>>().join(" · ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrimaryAction {
    /// A command the table puts on the button.
    Halt(Command),
    Save,
    Resume,
    Steer,
    Send,
    Idle,
}

impl Page {
    /// `room` is the thread's pane, and `lane` what `shown`'s conversation was made in and the box keeps to.
    pub fn new(
        app: &App,
        shown: PageContents,
        room: Room,
        lane: Room,
        clicks: &Clicks,
        named: impl Fn() -> KeysLine,
    ) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let margins = |row: View| row.padding_edge(Edge::Left, LEFT).padding_edge(Edge::Right, RIGHT);
        let bar = margins(View::new(app).row().justify(Justify::SpaceBetween)).child(&title).child(&status);
        let limits = Text::new(app, "").wrap(WrapMode::None);
        let session = margins(View::new(app).row().justify(Justify::End)).child(&limits);
        session.visible(false);
        // Broken into rows by hand before it is shown.
        let refusal = Text::new(app, "").wrap(WrapMode::None);
        let updates = Text::new(app, "").wrap(WrapMode::None).visible(false);
        clicks.on(&updates, Click::Command(Command::Updates));
        let refusal_row = margins(View::new(app).column()).child(&refusal).child(&updates).visible(false);
        // Alt+Enter is unbound so that it does nothing where neither the queue nor background sends work, rather than
        // OpenTUI's default of submitting.
        let message = Textarea::new(app)
            .bind("enter", EditorAction::Submit)
            .bind("shift+enter", EditorAction::Newline)
            .unbind("alt+enter");
        let subagent_lead = Text::new(app, "").wrap(WrapMode::None);
        let runs_alone = Text::new(app, RUNS_ALONE).wrap(WrapMode::None);
        let subagent_bar =
            View::new(app).row().justify(Justify::SpaceBetween).child(&subagent_lead).child(&runs_alone).visible(false);
        let asks = Text::new(app, "").wrap(WrapMode::None);
        let aside = Text::new(app, "").wrap(WrapMode::None);
        let hero = View::new(app)
            .column()
            .grow(1.0)
            .justify(Justify::End)
            .align_items(Align::Center)
            .padding_edge(Edge::Bottom, 1)
            .child(&asks)
            .child(&aside);
        let footer = composer::Row::new(app, clicks);
        footer.view.padding_edge(Edge::Top, FOOTER_ROWS - 1);
        let message_box = MessageBox::new(app, message.clone(), &lane, clicks, [&subagent_bar, &footer.view]);
        let composer =
            View::new(app).padding_edge(Edge::Left, BAR).padding_edge(Edge::Right, RIGHT).child(&message_box.view);
        let strip = composer::Row::new(app, clicks);
        let within = LEFT - BAR - 1;
        strip
            .view
            .padding_edge(Edge::Top, STRIP_ROWS - 1)
            .padding_edge(Edge::Left, LEFT)
            .padding_edge(Edge::Right, RIGHT + within)
            .visible(false);
        // A column outside the page's words at each end, for the space that leads the keys and the one that ends them.
        let cue = Text::new(app, "").wrap(WrapMode::None);
        let cue_row = View::new(app)
            .padding_edge(Edge::Left, LEFT - 1)
            .padding_edge(Edge::Right, RIGHT - 1)
            .child(&cue)
            .visible(false);
        let others = Text::new(app, "").wrap(WrapMode::None);
        let others_row = margins(View::new(app)).child(&others).visible(false);
        let goal = Text::new(app, "").wrap(WrapMode::None);
        let goal_row = margins(View::new(app)).child(&goal).visible(false);
        let choice = WorktreeChoice::new(app, &lane, &message);
        let find = FindLine::new(app, &lane);
        let body = View::new(app).column();
        let wheeled = Rc::new(Cell::new(0));
        let across = View::new(app).child(&body);
        clicks.wheel(&across, {
            let wheeled = wheeled.clone();
            move |by| wheeled.set(wheeled.get() + by)
        });
        let foot = View::new(app)
            .column()
            .child(&others_row)
            .child(&goal_row)
            .child(&cue_row)
            .child(&choice.view)
            .child(&composer)
            .child(&strip.view)
            .child(&message_box.menu.view);
        let view = View::new(app)
            .column()
            .grow(1.0)
            .child(&bar)
            .child(&session)
            .child(&refusal_row)
            .child(&find.view)
            .child(&across)
            .child(&foot);
        let named_page = named();
        named_page.clicked_in(&cue);
        let aside_keys = named();
        aside_keys.clicked_in(&aside);
        let asks_keys = keys_line::NamedKeys::new(clicks);
        asks_keys.clicked_in(&asks);
        fill(&body, &hero, &shown);
        Self {
            shown: Shown::new(shown),
            message_box,
            find,
            choice,
            notes: Vec::new(),
            named: named_page,
            view,
            room,
            lane,
            readable: false,
            body,
            wheeled,
            hero,
            foot,
            bar,
            title,
            status,
            session,
            limits,
            session_said: RefCell::default(),
            session_room: Cell::new(false),
            refusal,
            refusal_row,
            updates,
            asks,
            asks_keys,
            aside,
            aside_keys,
            others,
            others_row,
            goal,
            goal_row,
            cue,
            cue_row,
            composer,
            footer,
            strip,
            subagent_bar,
            subagent_lead,
            runs_alone,
            unmarked: Unmarked::default(),
        }
    }

    /// The page shows `shown` in place of what it showed, which it gives back.
    pub fn show(&mut self, leave: LeavePermit, shown: PageContents) -> PageContents {
        self.body.clear();
        fill(&self.body, &self.hero, &shown);
        self.shown.replace(leave, shown)
    }

    /// The commands whose keys the page names for what it shows, which [`PageFacts::keys`] carries.
    pub fn named_commands(&self) -> impl Iterator<Item = Command> + use<> {
        let new = matches!(*self.shown, PageContents::New(_));
        NAMED.into_iter().chain(NAMED_NEW.into_iter().filter(move |_| new))
    }

    /// The thread's pane is `width` wide on a screen `height` tall. A pane beside that covers it leaves the page only
    /// the rows of its bar and its session row, `covered_to`.
    pub fn place(&self, width: u16, height: u16, page_height: u16) {
        self.room.set(width, height);
        self.fit_lane();
        self.view.grow(0.0).width(width).height(page_height);
    }

    pub fn keep_readable(&mut self, readable: bool) {
        self.readable = readable;
        self.fit_lane();
    }

    pub fn fit_lane(&self) {
        let (page, height) = self.room.size();
        let kept = self.readable || matches!(*self.shown, PageContents::New(_));
        let (before, lane) = frame::lane(page, kept);
        self.lane.set(lane, height);
        // Filled, the lane takes a column more on the left, so that the message box's bar is as far from its edge as
        // the box's right side is. It is filled only where that leaves a column of the page between it and whatever is
        // beside the page, which may be filled in the same color.
        let filled = before > 1;
        self.lane.fill(filled);
        let edge = u16::from(filled);
        for view in [&self.find.view, &self.body, &self.foot] {
            view.margin_edge(Edge::Left, before - edge).padding_edge(Edge::Left, edge).width(lane + edge);
        }
    }

    pub fn draw(&mut self, app: &App, model: &Model, facts: &PageFacts) {
        self.unmarked = self.unmarked(model);
        let menu = self.message_box.menu_shown().is_some();
        self.draw_once(app, model, facts);
        // The keys the page names leave out those the box's menu takes, and whether it shows is settled only as the page
        // is laid out.
        if self.message_box.menu_shown().is_some() != menu {
            self.draw_once(app, model, facts);
        }
    }

    /// The branch the new thread's folder was switching to when the page was last drawn.
    pub fn switching_drawn(&self) -> Option<&str> {
        self.unmarked.switching.as_deref()
    }

    /// Whether what features change without a word has changed since the page was last drawn.
    pub fn unmarked_changed(&self, model: &Model) -> bool {
        self.unmarked(model) != self.unmarked
    }

    fn unmarked(&self, model: &Model) -> Unmarked {
        let unsent = model.unsent();
        let new = self.new_shown(unsent);
        Unmarked {
            draft: unsent.draft(self.draft_of(model.on())),
            switching: new.as_ref().and_then(|new| model.switching(new.working_folder())),
            new,
            runs_on: model.shown().and_then(|_| Some((model.agent()?, model.selection()))),
            rewinding: self.rewinding(model),
        }
    }

    fn draw_once(&mut self, app: &App, model: &Model, facts: &PageFacts) {
        let theme = app.theme();
        self.apply_theme(app, facts.lit);
        let on = model.on();
        let width = usize::from(self.room.width());
        let rewinding = self.rewinding(model);
        let (title, project, branch, agent, state, (scrolls, away), queue) = match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let state = if rewinding { REWINDING.to_owned() } else { activity_word(app, model, facts, &thread) };
                let (project, agent) = (facts.project.clone(), thread.agent.clone());
                let (title, branch) = (facts.title.clone(), branch_shown(app, thread.head.as_ref(), thread.worktree));
                let badge = one_line(app, &issues::badge(&thread.issues));
                let branch =
                    [branch, badge].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                let scrolled = (conversation.scrolls(), conversation.away_from_end());
                let queue = Queue {
                    editing: conversation.editing().is_some(),
                    held: thread.holds_queue(),
                    running: thread.running_turn.is_some(),
                };
                (title, project, branch, agent, state, scrolled, queue)
            }
            PageContents::New(new) => {
                let state = if new.starting() { "starting" } else { "idle" }.to_owned();
                let agent = model.agent().unwrap_or_default();
                let nothing = (false, false);
                (String::new(), facts.project.clone(), String::new(), agent, state, nothing, Queue::default())
            }
        };
        let alone = model.alone();
        let project = if alone { Some(NO_PROJECT.to_owned()) } else { project };
        let commands = match &*self.shown {
            PageContents::Thread(conversation) => conversation.borrow().thread().commands_running(),
            PageContents::New(_) => 0,
        };
        let among_steps = match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                conversation.steps_hints().or_else(|| conversation.links_hints())
            }
            PageContents::New(_) => None,
        };
        let catching_up = model.shown().is_some_and(|at| !model.follows(at));
        let status_color = match (&*self.shown, facts.down.is_some() || catching_up) {
            (_, true) => theme.warning,
            (PageContents::Thread(conversation), false) if !rewinding => {
                ThreadStanding::of(&conversation.borrow().thread()).word(&theme).1
            }
            _ => theme.muted,
        };
        let status = match model.down(model.on()) {
            Some(down) => down.to_owned(),
            None if catching_up => "refreshing".to_owned(),
            None => {
                let running = Some(running_badge(0, commands, false)).filter(|running| !running.is_empty());
                let state = Some(state).filter(|state| !state.is_empty());
                [state, running].into_iter().flatten().collect::<Vec<_>>().join(" · ")
            }
        };
        let status = match model.several_machines() {
            true => format!("on {} · {status}", one_line(app, &model.machine_name(on))),
            false => status,
        };
        let margins = usize::from(LEFT + RIGHT);
        let room = width.saturating_sub(margins);
        let status = cut_end(app, &status, room.saturating_sub((room / 4).min(20)));
        let agent = model.offered(on).map_or_else(|| agent.clone(), |offered| offered.name_of(&agent).to_owned());
        let (title, agent) = (one_line(app, &title), one_line(app, &agent));
        let title = if title.is_empty() { "new thread" } else { &title };
        let project = one_line(app, &project.unwrap_or_default());
        // The bar's margins, and a gap before the status.
        let room = width.saturating_sub(margins + 2 + columns(app, &status));
        let (title, rest) = bar(app, title, &project, &branch, &agent, room);
        // An empty title would still take a column of the bar, which the status may need.
        self.title.visible(!title.is_empty() || !rest.is_empty());
        self.title.set_text(vec![title.fg(theme.foreground).bold(), rest.into()]);
        self.status.fg(status_color).set_text(status);
        let session = !facts.detailed && self.say_session(app, model, width);
        let about = self.about_daemon(app, model, facts);
        let reachable = model.reachable();
        let unsent = model.unsent();
        let choosing = self.to_start(unsent);
        let worktree = choosing && self.wants_worktree(unsent) && model.offers_worktree();
        let naming = choosing && self.choice.has_keyboard();
        let Queue { editing, held, running } = queue;
        let subagent = self.subagent_parent(on).is_some();
        let takes = matches!(*self.shown, PageContents::New(_)) || self.shown_allows(Action::Send);
        let sends = reachable && !naming && !rewinding && takes && !self.unplaced(unsent);
        let resumes = held && self.message_box.text().trim().is_empty() && !self.draft(unsent, on).carries();
        let sendable = self.typed_any(unsent, on);
        let steers = sends && !editing && running && sendable;
        let primary = match facts.halts {
            Some(command) if !sendable && !editing => PrimaryAction::Halt(command),
            _ if sends && editing => PrimaryAction::Save,
            _ if sends && resumes => PrimaryAction::Resume,
            _ if steers => PrimaryAction::Steer,
            _ if sends && sendable && !self.shown.starting() => PrimaryAction::Send,
            _ => PrimaryAction::Idle,
        };
        let enter = match () {
            () if resumes => "resume",
            () if running => "steer",
            () => "send",
        };
        let enter = (sends && !editing).then(|| Hint::own("enter", enter));
        let cue = [
            enter.clone().filter(|_| steers),
            facts.hint(Command::Queue, "queue").filter(|_| steers),
            (sends && editing).then(|| Hint::own("enter", "save")),
            (reachable && editing).then(|| Hint::own("esc", "cancel")),
            subagent.then(|| Hint::own("enter", "open parent")),
            naming.then(|| Hint::own("tab", "message")),
            (worktree && !naming).then(|| Hint::own("tab", "branch")),
        ];
        // The page names no command's key here: the keys view lists every command's, and the cue its own.
        let hints = [
            enter.filter(|_| !steers),
            (reachable && editing).then(|| Hint::own("ctrl+x", "remove")),
            away.then(|| Hint::own("ctrl+end", "latest")),
            self.unattaches(unsent, on).then(|| Hint::own("backspace", "unattach")),
            (!naming && !subagent).then(|| Hint::own("shift+enter", "new line")),
            scrolls.then(|| Hint::own("pgup pgdn", "scroll")),
        ];
        let pair = self.unplaced(unsent) && model.controller_setup().is_some();
        // As T3 Code offers its project picker below the headline of a thread without one.
        let aside = match () {
            () if pair => Some(Hint::own("enter", "connect via Tailscale or a code")),
            () if alone => facts.hint(Command::Project, "choose a project"),
            () if choosing => facts.hint(Command::NewWithoutProject, "start without a project"),
            () => None,
        };
        let headline_key = if pair {
            keys::key_named("enter")
        } else {
            facts.key(Command::Project).and_then(|key| keys::key_named(&key))
        };
        let menu = self.message_box.menu_shown();
        let untaken = |hint: &Hint| menu.is_none_or(|menu| !menu.takes(&hint.key));
        let finding = self.find.is_open() && matches!(*self.shown, PageContents::Thread(_));
        let (hints, cue): (Vec<Hint>, Vec<Hint>) = match (among_steps, finding) {
            (Some(cue), _) => (cue.clone(), cue),
            (None, true) => {
                let scroll = scrolls.then(|| Hint::own("pgup pgdn", "scroll"));
                let cue =
                    vec![Hint::own("enter", "next"), Hint::own("shift+enter", "previous"), Hint::own("esc", "close")];
                (cue.iter().cloned().chain(scroll).collect(), cue)
            }
            (None, false) => {
                let cue: Vec<Hint> = cue.into_iter().flatten().filter(untaken).collect();
                let menu = self.message_box.menu_hints().iter().cloned();
                (menu.chain(cue.iter().cloned()).chain(hints.into_iter().flatten().filter(untaken)).collect(), cue)
            }
        };
        if let PageContents::Thread(conversation) = &*self.shown {
            self.find.show_count(app, conversation.borrow().found());
        }
        let (hints, cue, aside) = match &facts.keyed {
            Keyed::Here => (hints, cue, aside),
            Keyed::Elsewhere(named) => (named.clone(), named.clone(), None),
        };
        let width = usize::from(self.lane.width());
        let room = width.saturating_sub(margins);
        let (asks, chooses) = self.asks(app, model, facts, room);
        self.asks.set_text(asks);
        let chooses = chooses.zip(headline_key.map(Click::Key));
        self.asks_keys.show(vec![keys_line::Line::clickable(chooses.into_iter().collect())]);
        self.aside.set_text(self.aside_keys.beside(app, &Vec::from_iter(aside), room));
        // The box's sides, which the strip's words keep to as well.
        self.say_composer(app, model, facts, primary, usize::from(self.lane.width().saturating_sub(BLOCK_SIDES)));
        if let PageContents::Thread(conversation) = &*self.shown
            && subagent
        {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            let chosen = thread.selection.as_ref().and_then(|selection| selection.model.as_ref());
            let listed = model.models(&thread.agent);
            let chosen =
                chosen.map(|id| listed.as_ref().and_then(|listed| listed.model(id)).map_or(id, |model| &model.name));
            let lead = format!("{} · {}", one_line(app, chosen.map_or("default model", String::as_str)), ran(&thread));
            // The box's border and margins, and a gap before the words at the row's end.
            let room = width.saturating_sub(5 + columns(app, RUNS_ALONE));
            self.subagent_lead.set_text(cut_end(app, &lead, room));
        }
        self.named.take(hints);
        // The row's margins, less the column its words begin with.
        let cue = self.named.beside(app, &cue, width.saturating_sub(margins - 2));
        let cued = !keys_line::plain(&cue).is_empty();
        self.cue.set_text(cue);
        let reached = |key: &Option<String>| key.as_ref().map(|key| format!(" · {key}")).unwrap_or_default();
        let Asking { threads: others, side_chats, threads_key, side_chats_key } = &facts.asking;
        let (others, side_chats, threads_key, agents_key) =
            (*others, *side_chats, reached(threads_key), reached(side_chats_key));
        let says = match (side_chats, others) {
            (0, 0) => Vec::new(),
            (1, _) => vec![format!("a side chat is asking{agents_key}"), "a side chat is asking".to_owned()],
            (0, 1) => vec![format!("another thread is asking{threads_key}"), "another thread is asking".to_owned()],
            (0, others) => {
                vec![format!("{others} other threads are asking{threads_key}"), format!("{others} others are asking")]
            }
            (chats, _) => vec![format!("{chats} side chats are asking{agents_key}"), format!("{chats} side chats ask")],
        };
        let said = says.into_iter().find(|said| columns(app, said) <= width.saturating_sub(margins));
        let notice = said.is_some();
        self.others.set_text(said.unwrap_or_default());
        let goal = self.goal_says(app, width.saturating_sub(margins));
        let goaled = !goal.is_empty();
        self.goal.set_text(goal);
        self.lay_out(app, model, facts, &about, Footing { notice, goal: goaled, cue: cued }, session);
    }

    /// As T3 Code words a goal's state, with what the goal is after it.
    fn goal_says(&self, app: &App, room: usize) -> Vec<Span<'static>> {
        let PageContents::Thread(conversation) = &*self.shown else { return Vec::new() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let Some(goal) = &thread.goal else { return Vec::new() };
        // A message handed over is worked on before its turn starts, which some agents start only as they first answer.
        let working = matches!(thread.state(), ThreadState::Working | ThreadState::Asking);
        let title = match goal.status {
            GoalStatus::Active if working => "Pursuing goal",
            GoalStatus::Active => "Goal set",
            GoalStatus::Paused => "Goal paused",
            GoalStatus::Blocked => "Goal blocked",
            GoalStatus::UsageLimited => "Goal hit a usage limit",
            GoalStatus::BudgetLimited => "Goal reached its token budget",
            GoalStatus::Complete => "Goal complete",
        };
        let theme = app.theme();
        let title = cut_end(app, title, room);
        let rest = cut_end(app, &format!(" · {}", one_line(app, &goal.objective)), room - columns(app, &title));
        vec![title.fg(theme.foreground), rest.fg(theme.muted)]
    }

    fn say_session(&self, app: &App, model: &Model, width: usize) -> bool {
        let said = self.session_says(app, model, width);
        let says = !said.is_empty();
        self.limits.visible(says).set_text(said.clone());
        *self.session_said.borrow_mut() = said;
        says
    }

    fn session_says(&self, app: &App, model: &Model, width: usize) -> SessionLine {
        let PageContents::Thread(conversation) = &*self.shown else { return Vec::new() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let theme = app.theme();
        let said = limits::text(&thread.limits, model.now(), &theme);
        let said = limits::with_context(said, thread.context, &theme);
        session(app, &said, width.saturating_sub(usize::from(LEFT + RIGHT)))
            .map(|form| form.0.clone())
            .unwrap_or_default()
    }

    /// As time passes, the session row says it anew. Says whether the page must be drawn again, as the row appears or
    /// goes, which changes how the page shares its rows; else the row alone is said again, if it changed.
    pub fn age(&self, app: &App, model: &Model, detailed: bool) -> bool {
        if detailed || !self.session_room.get() {
            return false;
        }
        let width = usize::from(self.room.width());
        let said = self.session_says(app, model, width);
        let before = self.session_said.borrow().clone();
        if said == before {
            return false;
        }
        if said.is_empty() != before.is_empty() {
            return true;
        }
        self.say_session(app, model, width);
        false
    }

    /// The footer, the strip, and the details all take it from here, so they cannot differ.
    pub fn runs_on(&self, app: &App, model: &Model) -> Option<RunSettings> {
        let shown = |part: Option<&str>| part.map(|part| cut_end(app, &one_line(app, part), SETTING_MOST));
        let listed = model.agent().and_then(|agent| model.models(&agent));
        let listed = listed.as_ref();
        let default = || match listed? {
            ModelList::Listed { models, default, .. } => {
                models.iter().find(|model| Some(&model.id) == default.as_ref()).map(|model| model.name.as_str())
            }
            ModelList::Unavailable { .. } => None,
        };
        fn name<'a>(listed: Option<&'a ModelList>, id: &'a str) -> &'a str {
            listed.and_then(|listed| listed.model(id)).map_or(id, |model| &model.name)
        }
        let chosen = |Selection { model, mode, plan, options }: Selection, reported: Option<&str>| {
            let mode = chooser::mode_name(mode);
            let mode = if plan { format!("{mode} · {}", chooser::PLAN) } else { mode.to_owned() };
            let id = model.as_deref().or(reported);
            let model = shown(id.map(|id| name(listed, id))).or_else(|| shown(default())).unwrap_or_default();
            // Until the model's options are listed, only options chosen otherwise than their default can be named.
            let values: Vec<&OptionValue> = match listed.map_or(&[][..], |listed| listed.options_of(id)) {
                [] => options.values().filter(|value| !value.default).collect(),
                offered => offered
                    .iter()
                    .enumerate()
                    .filter_map(|(at, option)| {
                        let value =
                            options.get(&option.id).or_else(|| option.values.iter().find(|value| value.default));
                        value.filter(|value| at == 0 || !value.default)
                    })
                    .collect(),
            };
            let options = values.into_iter().filter_map(|value| shown(Some(&value.label)));
            RunSettings { model, options: options.filter(|option| !option.is_empty()).collect(), mode }
        };
        match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                Some(match model.selection() {
                    Some(mut selection) => {
                        // A message sent in the mode the thread runs in goes to the program's session as it is, which
                        // the program may have moved into another mode by itself.
                        let here = model.agent().as_ref() == Some(&thread.agent);
                        let held = thread.selection.as_ref().filter(|_| here).map(|held| (held.mode, held.plan));
                        if held == Some((selection.mode, selection.plan)) {
                            match (thread.settings.runtime_mode, thread.settings.plan) {
                                (Some(mode), _) => (selection.mode, selection.plan) = (mode, false),
                                (None, plan) => selection.plan |= plan,
                            }
                        }
                        chosen(selection, thread.settings.model.as_deref().filter(|_| here))
                    }
                    None => {
                        let (model, mode) = (thread.settings.model.as_deref(), thread.settings.mode.as_deref());
                        let (model, mode) = (
                            shown(model.map(|id| name(listed, id))).unwrap_or_default(),
                            shown(mode).unwrap_or_default(),
                        );
                        RunSettings { model, options: Vec::new(), mode }
                    }
                })
            }
            PageContents::New(_) => Some(chosen(model.selection()?, None)),
        }
    }

    fn say_composer(&self, app: &App, model: &Model, facts: &PageFacts, primary: PrimaryAction, room: usize) {
        let runs_on = self.runs_on(app, model);
        let key = |command| facts.key(command).and_then(|key| keys::key_named(&key)).map(Click::Key);
        let label = |text: &str, color, lead, click, gives_way| {
            let style = Style::new().fg(color);
            (!text.is_empty()).then(|| Label { text: one_line(app, text), style, lead, click, gives_way })
        };
        let theme = app.theme();
        let new = self.new_shown(model.unsent());
        let mut left = Vec::new();
        if let Some(RunSettings { model, options, mode }) = &runs_on {
            left.extend(label(model, theme.foreground, "", key(Command::Model), 0));
            let effort = Some(Click::Command(Command::Effort));
            left.extend(label(&options.join(" · "), theme.muted, " · ", effort, 2));
            if new.is_none() {
                left.extend(label(mode, theme.muted, " · ", key(Command::Mode), 3));
            }
        }
        let pressed = match primary {
            PrimaryAction::Halt(command) => key(command),
            PrimaryAction::Idle => None,
            PrimaryAction::Save | PrimaryAction::Resume | PrimaryAction::Steer | PrimaryAction::Send => {
                keys::key_named("enter").map(Click::Key)
            }
        };
        let fill = if matches!(primary, PrimaryAction::Halt(_)) { theme.error } else { theme.accent };
        // The theme keeps the accent and the error color legible on the page, so the page's color is legible on them.
        let ink = theme::painted(&theme).background;
        // A send that cannot go yet is the same button faded into the box, at the opacity T3 Code gives it.
        let shown = |color| {
            if primary == PrimaryAction::Idle { theme::mixed(theme.input_bg, color, IDLE_BUTTON) } else { color }
        };
        let style = Style::new().fg(shown(ink)).bg(shown(fill));
        let text = format!(" {} ", primary_word(primary));
        let button = Label { text, style, lead: "", click: pressed, gives_way: 0 };
        self.footer.show(app, left, vec![button], room);
        let Some(new) = new.filter(|new| !new.folder.is_empty()) else { return };
        let host = key(Command::Host);
        let shows_machine = model.on() != Machine::HERE || model.can_change_host();
        let (mut left, mut right) = (Vec::new(), Vec::new());
        if shows_machine {
            left.extend(label(&model.machine_name(model.on()), theme.muted, "", host.clone(), 0));
        }
        let offers_worktree = model.offers_worktree();
        if offers_worktree {
            let worktree = self.wants_worktree(model.unsent());
            let workspace = if worktree { chooser::NEW_WORKTREE } else { chooser::CURRENT_CHECKOUT };
            let chooses = host.or_else(|| key(Command::Worktree));
            left.extend(label(workspace, theme.muted, STRIP_LEAD, chooses, 2));
        }
        if (offers_worktree || new.handoff.is_some())
            && let Some(branch) = strip_branch(app, model, &new)
        {
            right.extend(label(&branch, theme.muted, STRIP_LEAD, key(Command::Branch), 3));
        }
        if let Some(RunSettings { mode, .. }) = &runs_on {
            right.extend(label(mode, theme.muted, STRIP_LEAD, key(Command::Mode), 1));
        }
        self.strip.show(app, left, right, room);
    }

    fn about_daemon(&self, app: &App, model: &Model, facts: &PageFacts) -> Vec<Note> {
        let link = match &facts.down {
            Some(disconnected) => {
                let tone = model.down_tone(model.on()).unwrap_or(Tone::Fault);
                Some(Note { said: down_said(app, model, facts, disconnected), tone })
            }
            None if !model.reachable() => {
                Some("Catching up with the daemon; nothing is sent until then.".to_owned().into())
            }
            None if model.needs_provider() => {
                let key = facts.key(Command::Model).map(|key| format!(" ({key})")).unwrap_or_default();
                Some(format!("Choose a provider{key} to start a conversation.").into())
            }
            None => None,
        };
        let not_listed = facts.not_listed.iter().cloned().map(Note::from);
        link.into_iter().chain(not_listed).chain(self.notes.iter().cloned()).collect()
    }

    fn lay_out(&self, app: &App, model: &Model, facts: &PageFacts, about: &[Note], footing: Footing, session: bool) {
        let Footing { notice, goal, cue } = footing;
        let (width, height) = self.room.size();
        let (on, unsent) = (model.on(), model.unsent());
        let room = usize::from(width).saturating_sub(usize::from(LEFT + RIGHT));
        let about: Vec<(String, Tone)> = (about.iter())
            .flat_map(|note| wrapped(app, &note.said, room).into_iter().map(|line| (line, note.tone)))
            .collect();
        let conversation = match &*self.shown {
            PageContents::Thread(conversation) => Some(conversation),
            PageContents::New(_) => None,
        };
        let inside = self.lane.width().saturating_sub(BLOCK_SIDES);
        let typed = self.message_box.rows_wanted(app, inside);
        let subagent = self.subagent_parent(on).is_some();
        let page = self.draft(unsent, on);
        let tray = if subagent || self.editing().is_some() { 0 } else { Tray::rows_wanted(&page) };
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        // While the menu shows, what asks neither shows nor answers, since its keys must be seen to act. The menu takes
        // no key while find is open, so it does not show then.
        let menu = if self.find.is_open() { 0 } else { self.message_box.menu.wants() };
        let wants = WantedRows {
            session,
            request: conversation
                .filter(|_| menu == 0)
                .and_then(|conversation| conversation.borrow_mut().wants(app, facts.hint(Command::Review, "review"))),
            refusal: rows(about.len() + usize::from(facts.updates > 0)),
            notice,
            goal,
            cue: cue && !conversation.is_some_and(|shown| shown.borrow().reviewing_approval()),
            choice: match conversation {
                None => u16::from(self.wants_worktree(unsent) && model.offers_worktree()),
                Some(_) if self.find.is_open() => find::ROWS,
                Some(_) => 0,
            },
            message: if subagent { 1 } else { typed + tray },
            footer: !subagent,
        };
        let covered = facts.covered;
        let mut given = if covered { over_companion(height) } else { share(height, wants) };
        self.session_room.set(has_room_for_session(given));
        self.bar.height(given.bar).visible(given.bar > 0);
        self.session.height(given.session).visible(given.session > 0);
        let show_updates = usize::from(given.refusal) > about.len();
        self.refusal.visible(!about.is_empty()).set_text(about_shown(app, about, room, usize::from(given.refusal)));
        self.updates.visible(show_updates);
        if show_updates {
            let key = facts.key(Command::Updates).unwrap_or_else(|| "Settings > Updates".into());
            let notice = match facts.updates {
                1 => format!("Update available for 1 machine · {key}"),
                n => format!("Updates available for {n} machines · {key}"),
            };
            let notice =
                if columns(app, &notice) <= room { notice } else { format!("Updates ({}) · {key}", facts.updates) };
            self.updates.fg(app.theme().accent).set_text(cut_end(app, &notice, room));
        }
        self.refusal_row.height(given.refusal).visible(given.refusal > 0);
        let unplaced = self.unplaced(unsent);
        let stripped = conversation.is_none() && !unplaced && given.message > 0 && given.conversation >= STRIP_ROWS;
        let strip = if stripped { STRIP_ROWS } else { 0 };
        let (above, body, below) = match conversation {
            Some(_) => {
                let padding = u16::from(given.message > 0 && given.conversation > CONVERSATION_LEAST);
                given.conversation -= padding;
                (0, given.conversation + given.gap + given.line + given.glance + given.keys, padding)
            }
            None => around_box(given.conversation - strip),
        };
        self.body.margin_edge(Edge::Top, above).height(body);
        self.hero.visible(conversation.is_none() && given.conversation - strip >= HERO_ROWS);
        self.strip.view.height(strip).visible(strip > 0);
        let padding = below.min(1);
        self.foot.padding_edge(Edge::Bottom, padding).margin_edge(Edge::Bottom, below - padding);
        let wheeled = self.wheeled.replace(0);
        // Covered, the conversation keeps the rows it had, which it has again once it shows.
        if let Some(conversation) = conversation.filter(|_| !covered) {
            conversation.borrow_mut().fit(app, given);
            conversation.borrow().wheel(wheeled);
        }
        self.body.visible(!covered);
        self.foot.visible(!covered);
        self.others_row.height(given.notice).visible(given.notice > 0);
        self.goal_row.height(given.goal).visible(given.goal > 0);
        self.cue_row.height(given.cue).visible(given.cue > 0);
        let branch = self.new_shown(unsent).map(|new| new.branch.clone()).unwrap_or_default();
        self.choice.lay_out(app, if conversation.is_none() { given.choice } else { 0 }, &branch);
        self.find.lay_out(app, if conversation.is_some() { given.choice } else { 0 });
        let composer = if given.message > 0 { given.message + BOX_ROWS + given.footer } else { 0 };
        let over = height.saturating_sub(given.bar + composer + strip + below);
        let menu = if composer > 0 && over > menu::AROUND { menu.min(over - menu::AROUND) } else { 0 };
        self.message_box.lay_out_menu(app, menu, composer + strip + padding);
        self.subagent_bar.visible(subagent);
        self.footer.view.height(given.footer).visible(given.footer > 0);
        // Shown before the message box is laid out, which takes the keyboard only where it shows.
        self.composer.visible(given.message > 0 && !unplaced);
        let shows = !subagent && !unplaced;
        let naming = self.choice.has_keyboard();
        let keys = matches!(facts.keyed, Keyed::Here) && !self.find.is_open();
        let keyboard = given.message > 0 && keys && !naming && shows;
        self.message_box.lay_out(app, &page, inside, given.message, tray, shows, keyboard, given.footer);
        if let Some(conversation) = conversation.filter(|_| keys) {
            conversation.borrow().keep_keyboard();
        }
    }

    /// With the columns that choose another project, which are the project's name or the words asking for one.
    fn asks(
        &self,
        app: &App,
        model: &Model,
        facts: &PageFacts,
        room: usize,
    ) -> (Vec<Span<'static>>, Option<Range<usize>>) {
        let Some(new) = self.new_shown(model.unsent()) else { return (Vec::new(), None) };
        let project = facts.project.as_deref().map(|project| one_line(app, project));
        let asks = match project {
            _ if self.shown.starting() && new.worktree => "Setting up worktree…",
            _ if self.shown.starting() => "Thinking",
            _ if model.alone() => "What should we work on?",
            _ if new.folder.is_empty() && facts.awaiting_projects => "",
            _ if new.folder.is_empty() => {
                let label =
                    model.controller_setup().map_or("Add a project to start", crate::machines_page::pairing_title);
                let asks = cut_end(app, label, room);
                let chooses = 0..columns(app, &asks);
                return (vec![asks.into()], Some(chooses));
            }
            Some(project) if columns(app, &format!("{BUILD_IN}{project}?")) <= room => {
                let chooses = columns(app, BUILD_IN)..columns(app, &format!("{BUILD_IN}{project}"));
                return (vec![BUILD_IN.into(), project.bold(), "?".into()], Some(chooses));
            }
            _ => "What should we build?",
        };
        (vec![cut_end(app, asks, room).into()], None)
    }

    /// Only the widgets whose colors stay as they are drawn.
    fn apply_theme(&self, app: &App, lit: bool) {
        let theme = app.theme();
        for quiet in [&self.title, &self.status, &self.runs_alone, &self.aside, &self.cue] {
            quiet.fg(theme.muted);
        }
        for plain in [&self.asks, &self.subagent_lead, &self.limits] {
            plain.fg(theme.foreground);
        }
        self.others.fg(theme.warning);
        self.message_box.apply_theme(&theme, box_edge(&theme, lit));
        let lane = if self.lane.filled() { theme.surface } else { Color::TRANSPARENT };
        for view in [&self.find.view, &self.body, &self.foot] {
            view.bg(lane);
        }
    }

    /// Hears a key offered to one of its layers, acting through its features as each is lent.
    pub fn key(&mut self, app: &App, layer: PageLayer, key: &KeyEvent, around: &mut Around) -> feature::Keyed {
        match layer {
            PageLayer::Find => self.find_key(app, key),
            PageLayer::Menu => self.menu_key(key, around.by(Part::MessageBox)),
            PageLayer::Choosing(_) => self.choosing_key(app, key, around.by(Part::Conversation)),
            PageLayer::Review => self.review_key(app, key, around.by(Part::Conversation)),
            PageLayer::MessageBox => self.box_key(key, around.by(Part::MessageBox)),
            PageLayer::Shown => self.shown_key(app, key, around),
            PageLayer::Typing => self.typing_key(key, around.by(Part::MessageBox)),
        }
    }

    fn find_key(&mut self, app: &App, key: &KeyEvent) -> feature::Keyed {
        let PageContents::Thread(conversation) = &*self.shown else { return feature::Keyed::Passed };
        let conversation = conversation.clone();
        let forward = match () {
            () if key.matches("escape") => {
                self.find.close();
                conversation.borrow_mut().end_find(app);
                if !conversation.borrow().holds_keys() {
                    self.message_box.focus();
                }
                return feature::Keyed::Took;
            }
            () if key.matches("enter") => true,
            () if key.matches("shift+enter") => false,
            () if conversation.borrow().scroll_key(key) => return feature::Keyed::Took,
            () => return feature::Keyed::Passed,
        };
        if self.find.looked() {
            conversation.borrow_mut().find_step(app, forward);
        } else {
            self.find_due(app, self.find.latest());
        }
        feature::Keyed::Took
    }

    /// Looks for what find holds, once what was typed last is due. Says whether it looked.
    pub fn find_due(&mut self, app: &App, typed: u64) -> bool {
        if !self.find.due(typed) {
            return false;
        }
        if let PageContents::Thread(conversation) = &*self.shown {
            conversation.borrow_mut().find(app, &self.find.query(), None);
        }
        self.find.ran();
        true
    }

    fn menu_key(&mut self, key: &KeyEvent, cx: &mut dyn Context) -> feature::Keyed {
        let Some(then) = self.message_box.menu_key(key) else { return feature::Keyed::Passed };
        self.typed(false, cx);
        match then {
            Then::Edit => {}
            Then::Send => self.message_box.send(SendMode::Steering, cx),
        }
        feature::Keyed::Took
    }

    /// Choosing among the steps or the links takes every key until it ends.
    fn choosing_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> feature::Keyed {
        let PageContents::Thread(conversation) = &*self.shown else { return feature::Keyed::Passed };
        if conversation.borrow_mut().choose(app, key, cx) { feature::Keyed::Took } else { feature::Keyed::Changed }
    }

    fn review_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> feature::Keyed {
        let PageContents::Thread(conversation) = &*self.shown else { return feature::Keyed::Passed };
        if conversation.borrow_mut().review_key(app, key, cx) { feature::Keyed::Took } else { feature::Keyed::Changed }
    }

    fn box_key(&mut self, key: &KeyEvent, cx: &mut dyn Context) -> feature::Keyed {
        let on = cx.model().on();
        // The last chip shown goes, and the contexts show after the files.
        if self.unattaches(cx.model().unsent(), on) && key.matches("backspace") {
            cx.daemons().remove_last_attachment(self.draft_of(on));
            cx.queue(Ask::Typed);
            return feature::Keyed::Took;
        }
        if !cx.model().reachable() || self.editing().is_none() {
            return feature::Keyed::Passed;
        }
        match () {
            () if key.matches("enter") => self.message_box.send(SendMode::Queued, cx),
            () if key.matches("escape") => self.message_box.end_edit(EditEnd::Cancelled, cx),
            () if key.matches("ctrl+x") => self.message_box.end_edit(EditEnd::Removed, cx),
            () => return feature::Keyed::Passed,
        }
        feature::Keyed::Took
    }

    fn shown_key(&mut self, app: &App, key: &KeyEvent, around: &mut Around) -> feature::Keyed {
        let cx = around.by(Part::MessageBox);
        if key.matches("enter") && self.unplaced(cx.model().unsent()) && cx.model().controller_setup().is_some() {
            cx.queue(Ask::Run(Command::Pair));
            return feature::Keyed::Took;
        }
        let taken = || crate::slash::typed(&self.message_box.text(), &cx.model()).taken();
        if key.matches("enter") && self.editing().is_none() && taken() {
            self.message_box.send(SendMode::Steering, cx);
            return feature::Keyed::Took;
        }
        let conversation = match &*self.shown {
            PageContents::Thread(conversation) => conversation.clone(),
            PageContents::New(new) if !new.starting() && key.matches("escape") => {
                cx.queue(Ask::ConfirmDiscardDraft);
                return feature::Keyed::Took;
            }
            PageContents::New(_) if self.wants_worktree(cx.model().unsent()) && key.matches("tab") => {
                self.choice.switch(&self.message_box.message);
                return feature::Keyed::Took;
            }
            PageContents::New(_) => return feature::Keyed::Passed,
        };
        let cx = around.by(Part::Conversation);
        if let Some(parent) = self.subagent_parent(cx.model().on())
            && key.matches("enter")
        {
            cx.queue(Ask::Open(parent));
            return feature::Keyed::Took;
        }
        if conversation.borrow_mut().key(app, key, cx).took() { feature::Keyed::Took } else { feature::Keyed::Changed }
    }

    /// Up and down bring back what was sent before, where the thread takes messages.
    fn typing_key(&mut self, key: &KeyEvent, cx: &mut dyn Context) -> feature::Keyed {
        let direction = match () {
            () if key.matches("up") => Direction::Back,
            () if key.matches("down") => Direction::Forward,
            () => return feature::Keyed::Passed,
        };
        let Some(id) = cx.model().shown() else { return feature::Keyed::Passed };
        let PageContents::Thread(conversation) = &*self.shown else { return feature::Keyed::Passed };
        if !self.shown_allows(Action::Send) || !self.message_box.recall(id, conversation, direction) {
            return feature::Keyed::Passed;
        }
        self.typed(false, cx);
        feature::Keyed::Took
    }

    /// What the layer does with a click on a row, or `None` where the click goes on to the layer beneath: the menu
    /// takes its own rows, and the page shown takes the conversation's.
    pub fn point(&mut self, app: &App, layer: PageLayer, row: RowClick, around: &mut Around) -> Option<PointerAction> {
        match layer {
            PageLayer::Menu => self.message_box.menu.point(row),
            PageLayer::MessageBox => {
                let took = self.message_box.point(app, row, around.by(Part::MessageBox));
                took.then_some(PointerAction::Marked)
            }
            PageLayer::Shown => {
                let PageContents::Thread(conversation) = &*self.shown else { return None };
                let took = conversation.borrow_mut().point(app, row, around.by(Part::Conversation));
                took.then_some(PointerAction::Marked)
            }
            _ => None,
        }
    }

    /// What the box holds is taken as the draft of what the page shows, as the box's change handler reports only what
    /// the user typed, and its menu follows it.
    pub fn typed(&mut self, edited: bool, cx: &mut dyn Context) {
        let on = cx.model().on();
        cx.daemons().type_into(self.draft_of(on), self.message_box.text());
        self.follow_menu(edited, cx);
    }

    /// The box's menu follows what the box holds.
    pub fn follow_menu(&mut self, edited: bool, cx: &mut dyn Context) {
        self.message_box.follow_menu(edited, cx);
    }

    /// The box's edge is lit while the thread's pane is the one the panes give the keys to.
    pub fn light_box(&self, app: &App, lit: bool) {
        self.message_box.view.border_color(box_edge(&app.theme(), lit));
    }

    pub fn shown_id(&self, on: Machine) -> Option<ThreadAt> {
        match &*self.shown {
            PageContents::Thread(conversation) => Some(ThreadAt::new(on, conversation.borrow().thread().id)),
            PageContents::New(_) => None,
        }
    }

    /// The library's choices for the new thread, where the page shows one.
    pub fn new_shown(&self, unsent: &Unsent) -> Option<Arc<NewThread>> {
        matches!(*self.shown, PageContents::New(_)).then(|| unsent.new_thread())
    }

    /// A new thread that has a folder and is not yet starting.
    fn to_start(&self, unsent: &Unsent) -> bool {
        !self.shown.starting() && self.new_shown(unsent).is_some_and(|new| !new.folder.is_empty())
    }

    fn unplaced(&self, unsent: &Unsent) -> bool {
        self.new_shown(unsent).is_some_and(|new| new.folder.is_empty())
    }

    pub fn wants_worktree(&self, unsent: &Unsent) -> bool {
        self.new_shown(unsent).is_some_and(|new| new.worktree)
    }

    /// The thread a subagent shown was delegated from, on the same machine.
    fn subagent_parent(&self, on: Machine) -> Option<ThreadAt> {
        let PageContents::Thread(conversation) = &*self.shown else { return None };
        let from = conversation.borrow().thread().delegated_from.clone()?;
        from.native.then(|| ThreadAt::new(on, from.thread))
    }

    fn shown_allows(&self, action: Action) -> bool {
        let PageContents::Thread(conversation) = &*self.shown else { return false };
        conversation.borrow().thread().allows(action)
    }

    fn rewinding(&self, model: &Model) -> bool {
        model.shown().is_some_and(|shown| model.rewinding(shown))
    }

    pub fn editing(&self) -> Option<(ThreadId, ItemId)> {
        let PageContents::Thread(conversation) = &*self.shown else { return None };
        let conversation = conversation.borrow();
        conversation.editing().map(|editing| (conversation.thread().id, editing))
    }

    /// Whose draft the page's box holds.
    pub fn draft_of(&self, on: Machine) -> DraftOf {
        match &*self.shown {
            PageContents::Thread(conversation) => DraftOf::Thread(ThreadAt::new(on, conversation.borrow().thread().id)),
            PageContents::New(_) => DraftOf::New,
        }
    }

    pub fn draft(&self, unsent: &Unsent, on: Machine) -> Arc<Draft> {
        unsent.draft(self.draft_of(on))
    }

    /// Nothing typed in the page's box, and nothing to go with it.
    pub fn box_empty(&self, unsent: &Unsent, on: Machine) -> bool {
        self.message_box.text().is_empty() && !self.draft(unsent, on).carries()
    }

    pub fn typed_any(&self, unsent: &Unsent, on: Machine) -> bool {
        !self.message_box.text().trim().is_empty() || self.draft(unsent, on).carries()
    }

    /// Whether backspace takes the last attachment or context, as the box holds no text.
    fn unattaches(&self, unsent: &Unsent, on: Machine) -> bool {
        self.message_box.unattaches(&self.draft(unsent, on), self.editing().is_some())
    }
}

fn box_edge(theme: &Theme, lit: bool) -> Color {
    if lit { theme.accent } else { theme.border }
}

fn strip_branch(app: &App, model: &Model, new: &NewThread) -> Option<String> {
    let Some(GitStanding::At(head)) = model.head(new.working_folder()) else { return None };
    if new.worktree {
        let from = model.new_base().unwrap_or_else(|| branch_shown(app, Some(&head), false));
        return Some(format!("From {from}"));
    }
    Some(model.switching(new.working_folder()).unwrap_or_else(|| branch_shown(app, Some(&head), false)))
}

fn fill(body: &View, hero: &View, shown: &PageContents) {
    match shown {
        PageContents::Thread(conversation) => body.add(&conversation.borrow().view),
        PageContents::New(_) => body.add(hero),
    };
}

fn around_box(rows: u16) -> (u16, u16, u16) {
    let above = if rows < HERO_ROWS { rows } else { (rows / 2).max(HERO_ROWS) };
    let body = above.min(HERO_ROWS + 1);
    (above - body, body, rows - above)
}

fn ran(thread: &Thread) -> &'static str {
    let stopped = thread.items.last().is_some_and(|last| last.kind == ItemKind::Interruption);
    match thread.state() {
        ThreadState::Working | ThreadState::Asking | ThreadState::Waiting => "running",
        ThreadState::Failed => conversation::outcome(TaskStatus::Failed),
        ThreadState::Idle if stopped => conversation::outcome(TaskStatus::Cancelled),
        ThreadState::Idle => conversation::outcome(TaskStatus::Completed),
    }
}

fn bar(app: &App, title: &str, project: &str, branch: &str, agent: &str, room: usize) -> (String, String) {
    let rest = [project, branch, agent].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let after =
        |title: &str, rest: String| if title.is_empty() || rest.is_empty() { rest } else { format!(" · {rest}") };
    let rest = after(title, rest);
    if columns(app, title) + columns(app, &rest) <= room {
        return (title.to_owned(), rest);
    }
    let beside_branch = room.checked_sub(3 + columns(app, branch)).filter(|_| !branch.is_empty());
    if let Some((title, project)) = beside_branch.and_then(|room| with_project(app, title, project, room)) {
        return (title, format!(" · {project} · {branch}"));
    }
    if let Some((title, project)) = with_project(app, title, project, room) {
        return (title, format!(" · {project}"));
    }
    let whole = columns(app, title) <= room;
    (if whole || room >= TITLE_LEAST { cut_end(app, title, room) } else { String::new() }, String::new())
}

fn with_project(app: &App, title: &str, project: &str, room: usize) -> Option<(String, String)> {
    if columns(app, title) + 3 + columns(app, project) <= room {
        return Some((title.to_owned(), project.to_owned()));
    }
    let length = columns(app, project);
    let kept = length.min(room / 2);
    if kept < length.min(PROJECT_LEAST) || room < kept + 3 + TITLE_LEAST {
        return None;
    }
    let project = cut_end(app, project, kept);
    Some((cut_end(app, title, room.saturating_sub(3 + columns(app, &project))), project))
}

/// Forms are tried in one order at every width, so a narrower row never shows what a wider one did not.
fn session<'a>(app: &App, said: &'a LimitsText, room: usize) -> Option<&'a Form> {
    said.fuller.iter().chain(&said.kept).find(|form| form.columns(app) <= room)
}

fn primary_word(primary: PrimaryAction) -> String {
    match primary {
        PrimaryAction::Halt(command) => capitalized(keys::entry_of(command).hint),
        PrimaryAction::Save => "Save".to_owned(),
        PrimaryAction::Resume => "Resume".to_owned(),
        PrimaryAction::Steer => "Steer".to_owned(),
        PrimaryAction::Send | PrimaryAction::Idle => "Send".to_owned(),
    }
}

/// Cut to its rows as one text is, the last holding the start of what is left out.
fn about_shown(app: &App, mut lines: Vec<(String, Tone)>, room: usize, rows: usize) -> Vec<Span<'static>> {
    if lines.len() > rows {
        let rest = lines.split_off(rows.saturating_sub(1));
        if let (Some((_, tone)), true) = (rest.first(), rows > 0) {
            let said: Vec<&str> = rest.iter().map(|(line, _)| line.as_str()).collect();
            lines.push((cut_end(app, &said.join(" "), room), *tone));
        }
    }
    let theme = app.theme();
    let count = lines.len();
    let ended = |(at, (line, tone)): (usize, (String, Tone))| {
        let end = if at + 1 < count { "\n" } else { "" };
        format!("{line}{end}").fg(tone.color(&theme))
    };
    lines.into_iter().enumerate().map(ended).collect()
}

fn down_said(app: &App, model: &Model, facts: &PageFacts, Disconnected { reason, outage }: &Disconnected) -> String {
    let on = model.on();
    let name = one_line(app, &model.machine_name(on));
    if model.updating(on) {
        return format!("Updating {name}… Nothing is sent until it is back, and what you type stays in the box.");
    }
    if on != Machine::HERE
        && let Some(apart) = feature::apart_said(&name, *outage)
    {
        let key = facts.key(Command::Updates).map(|key| format!(" ({key})")).unwrap_or_default();
        return format!("{apart}{key}. What you type stays in the box.");
    }
    let reason = shown_reason(app, reason);
    match outage {
        Outage::Newer => "Lithium was updated. Reopening…".to_owned(),
        Outage::Untried | Outage::Retrying | Outage::Older => format!(
            "No link to the daemon: {reason}. Reconnecting; until then nothing is sent, and what you type stays in the box."
        ),
        Outage::Refused => format!(
            "No link to the daemon, and lithium will not reconnect: {reason}. Nothing is sent, and what you type \
             stays in the box."
        ),
    }
}
