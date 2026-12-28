//! What a part of the window is, and what it may ask of the shell around it: the contract every feature slice builds
//! to.
//!
//! # Views and features
//!
//! Everything the window shows beside the shell's own frame is a [`View`]: a GPUI entity that draws itself
//! ([`gpui::Render`]) and answers the shell's questions. A view the window has one of, in one place, is a [`Feature`]:
//! the projects column, the page, the activity line, the message box, the details column, and each dialog. It is made
//! once, as the window opens, by one line in [`crate::features::register`], and a new feature is a new module under
//! `features/` and that one line.
//!
//! # A view that shows more than once
//!
//! A conversation, a diff, a terminal or a file can show more than once: the page's conversation and a side chat's
//! beside it are two conversations. Such a view is made for what it shows, with a constructor of its own that takes
//! it, as `Conversation::new(at, window, cx)`, and it implements [`View`] and not [`Feature`]. Whatever holds it, the
//! page for the page's thread or a pane beside it, makes it, renders it as a child view, and hands it the shell's
//! questions about the commands it owns. Panes are views of this kind kept by the shell, each found by what it shows,
//! a [`crate::shown::PaneOf`], opened with [`Ask::OpenPane`], and made by the one line for its kind in
//! [`crate::panes`], which says how to add one and what a pane's view answers that a view held by the page does not.
//! The shell asks a view only through [`View`], and holds each by its own entity, never by its type, so that two of
//! one kind can be held.
//!
//! # Reading
//!
//! What the daemons hold is read from the client library's snapshot, `Daemons::global(cx).snapshot()` in
//! [`crate::daemons`], at render. What the window shows, the page's thread or new thread, the panes, and what is said
//! on the page, is read from [`crate::shown::Showing::global`]. The look is read from [`crate::look::Look::global`].
//!
//! # Hearing and redrawing
//!
//! Each view hears everything in [`View::heard`]: each notice from the daemons, once the snapshot holds what it tells;
//! how the link stands moving, as it starts, fails, drops or comes back; what the window shows moving; and what other
//! views say. It calls `cx.notify()` only for what moved of what it draws from. Nothing else draws it again: the shell
//! draws each column and the page as a cached view, so that one view redrawing leaves the others as they were. The
//! activity line and the message box take their height from what they hold, which a cached view cannot, so they are
//! drawn whenever the window is, the text cursor's blink included: their render reads and lays out, and does no other
//! work. A conversation reads [`lithium_client::client::OfThread::since`] the revision it last drew, to draw only
//! what changed of the thread.
//!
//! # Sending
//!
//! A view sends through the client, `Daemons::global(cx).client()`, whose commands each return a ticket at once. What
//! came of one comes to every view as a [`Heard::Notice`] holding a `Notice::Answered` with that ticket, and the view
//! that kept the ticket takes it.
//!
//! # Asking the shell
//!
//! A view never reaches past itself. What it wants of the shell, it emits as an [`Ask`] with `cx.emit(ask)`; GPUI
//! delivers it once the view has returned, and the shell carries it out: what the page shows, a dialog, a
//! confirmation, a note, a command run, a pane, or a word for the other views.
//!
//! # Dialogs
//!
//! A dialog is a feature at [`Place::Dialog`] whose [`View::OWNERS`] name each kind of dialog it is shown as. Anything
//! puts one up with [`Ask::PutUp`] and an [`Opening`] that says what it is to show, and the dialog sets itself up from
//! that opening in [`View::opened`], and nowhere else. The dialog can ask to close with [`Ask::Close`], or the shell
//! can dismiss it, including on a click outside. Either way, [`View::put_away`] releases what it held only while open,
//! such as a typed secret. When the shell shows a confirmation ([`Ask::Confirm`]), a click outside cancels just the
//! confirmation. The view that asked hears [`Heard::Confirmed`] only if the user goes on.
//!
//! # Keys
//!
//! Where a key goes is the client library's to say, as it says it for the terminal interface: it offers the key down
//! what has the keys, top first (the dialog, a column, then the page's layers), each in turn after the table's
//! commands it lets through, until a command runs, a view takes it, or it goes on to what GPUI has focused, which types
//! it. A view says which of the commands it owns can run now ([`View::available`]), runs them ([`View::run`]), takes
//! a key it is offered ([`View::key`]), names its keys for the keys line ([`View::hints`]), says what is true of it
//! for a rule's `when` ([`View::context`]), and says what it has up that changes where a key goes
//! ([`View::key_state`]): the conversation its find, choosing or review, the message box its menu, the projects column
//! a question it asks, the details column a row marked, a dialog the command that put it up, a pane what kind of pane
//! it is. The page's layers are
//! offered to the conversation or the message box with [`View::key_at`], which a view with more than one of them uses
//! to tell them apart. The view that has the keys is the one whose [`View::focus`] holds GPUI's focus, or holds a
//! widget that has it: a view takes the keys by focusing itself, and one that can be clicked focuses itself on the
//! click, so the keys always go where the user last put them.
//!
//! The app has the terminal interface's keys and no others: the leader, then a thing's letter, then an action's, with
//! the shell showing the list the keys so far have opened, and the few keys pressed on their own that move, scroll or
//! choose. A view's own keys move, edit or choose inside it, and its hints name each command by its place under the
//! leader. What a window adds is its text fields': copy, cut, paste, select all and undo, which no command takes, with
//! a picture pasted into the message box attached.
use crate::keys::{Command, DialogKind, Hint, KeyContext, Owner, PageLayer, ThreadPane, entry_of};
use crate::shown::PaneOf;
use gpui::{
    AnyView, App, AppContext, Context, Div, Entity, EntityId, EventEmitter, FocusHandle, Image, Keystroke,
    ParentElement, Render, StyleRefinement, Styled, Subscription, Window, div,
};
use lithium_client::agents::AgentGroup;
use lithium_client::client::Notice;
use lithium_client::daemons::Page;
use lithium_client::data::{ItemId, OrganizeAction, SendId, Upload};
use lithium_client::keys::PaneKeys;
use lithium_client::listing::DraftId;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::palette::Tone;
use lithium_client::panes::FileId;
use lithium_client::search::{KeysOrigin, Offered};
use lithium_client::settings::Section;
use lithium_client::standing::ThreadStanding;
use lithium_client::unsent::DraftOf;
use std::path::PathBuf;
use std::sync::Arc;

/// What a view has up that changes where a key goes. Each view sets only what it has, and leaves the rest as
/// [`KeyState::default`] has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyState {
    /// Over the page's conversation and its message box, top down: find, the box's menu, a choosing among the
    /// conversation's steps or links with the command that ends it, and a request the user reviews.
    pub page: ThreadPane,
    /// The projects column asks the user something, as a rename in place does, and keeps every key but those that
    /// run over it, so that its field types them.
    pub asking: bool,
    /// The details column has a row marked, without which a key goes past it to the page.
    pub marked: bool,
    /// A dialog: the command whose key put it up, which puts it away pressed again.
    pub opened_by: Option<Command>,
    /// A view in a pane: what the keys need of it, its kind first, by which the table's commands for that kind reach
    /// it. With none, no key reaches the pane but those that run anywhere.
    pub pane: Option<PaneKeys>,
}

/// What a pane's bar says beyond the pane's name, as the terminal interface's panes say it in their bars, given by
/// [`View::bar`]. The shell draws it along the pane's top, in one line: on the left the title and, quiet beside it,
/// the detail, cut at its start where room runs short so that its end, as a file's name, still shows; on the right the
/// parts in turn, each in full where all of them fit beside the title and else each in its short form, then the
/// choice, and last how what the pane shows stands. The shell picks the colors: the title in the bar's ink, the
/// parts' words quieter and their keys in chips.
///
/// ```ignore
/// fn bar(&self, cx: &App) -> Option<PaneBar> {
///     // The key the user's bindings give the command now, where the pane can run it.
///     let close = keys::bindings(cx).key_of(Command::ClosePane, |command| command == Command::ClosePane);
///     let part = |key| BarPart { key: Some((key, Command::ClosePane)), words: "close".into(), short: "close".into() };
///     let parts = close.map(part).into_iter().collect();
///     Some(PaneBar { detail: Some(self.path_as_shown.clone()), parts, ..PaneBar::default() })
/// }
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneBar {
    /// In place of the pane's name, where the view names itself, as "terminal 2". `None` keeps the pane's name.
    pub title: Option<String>,
    /// What the pane shows, as a folder or a file's path, already shortened as the app shows paths.
    pub detail: Option<String>,
    pub parts: Vec<BarPart>,
    /// A choice between two ways the pane shows what it does, both named and the one in force lit.
    pub choice: Option<BarChoice>,
    /// How what the pane shows stands, where that is a thread: in a pill at the bar's right, as the page's bar says
    /// how its thread stands.
    pub standing: Option<BarStanding>,
    /// Something waits on the user, as the thread's question, which draws the pane's edge and its name in the
    /// warning's color.
    pub asking: bool,
}

/// A choice at the right of a pane's bar between two ways of showing what the pane does, as a file's Source and its
/// Preview. A click on the one not in force gives the pane the keys and tells the view which, in [`View::chose`].
#[derive(Clone, Debug, PartialEq)]
pub struct BarChoice {
    pub values: [String; 2],
    /// Which of the two is in force, counted from the first.
    pub in_force: usize,
}

/// How the thread a pane shows stands, at the right of the pane's bar: the words in the tone, and before them the
/// mark of the standing, where the words tell of one.
#[derive(Clone, Debug, PartialEq)]
pub struct BarStanding {
    pub words: String,
    pub tone: Tone,
    pub mark: Option<ThreadStanding>,
}

/// One part on the right of a pane's bar: words alone, as a status, or a key and what it does. A click on a part with a
/// key runs its command as the key would, where the command can run. Give the key as the user's bindings name it now,
/// so that it follows a rule in `keybindings.json`, and leave the part out where no key runs the command.
#[derive(Clone, Debug, PartialEq)]
pub struct BarPart {
    pub key: Option<(String, Command)>,
    pub words: String,
    /// Said where the parts in full do not fit; the same as `words` where there is nothing shorter to say.
    pub short: String,
}

/// Where the shell shows a feature. Each place but [`Place::Dialog`] holds one feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The projects and their threads, in the column on the left.
    Threads,
    /// The page in the middle: its bar, and the conversation of the thread it shows or the new thread.
    Page,
    /// The fixed line under the conversation that says what the agent is doing.
    Activity,
    /// The request that asks of the page's thread, over the message box, which takes the message box's place while the
    /// user reviews it.
    Request,
    MessageBox,
    /// The column on the right.
    Details,
    /// The layer over everything, which shows one dialog at a time.
    Dialog,
}

/// What a view hears, each thing by every view.
#[derive(Clone, Copy, Debug)]
pub enum Heard<'a> {
    /// The daemons told something, which the snapshot now holds.
    Notice(&'a Notice),
    /// How the link to this machine's daemon stands moved, as [`crate::daemons::Daemons::link`] reads it: the client started or could
    /// not, or the link dropped or came back, heard after that notice.
    Link,
    /// What the window shows moved: the page, its panes, or what is said on it.
    Shown,
    /// What another view said, for whichever view it concerns.
    Word(&'a Word),
    /// The user went on with what this view asked to confirm, by the choice at this place among the confirmation's
    /// [`Confirmation::choices`], never the first, which backs out. Only the view that asked hears it; where the user
    /// backs out, nothing is heard.
    Confirmed(usize),
}

/// What a view says for other views, carried by the shell to every one of them as [`Heard::Word`], as the terminal
/// interface's features say them to each other through its screen.
#[derive(Clone, Debug, PartialEq)]
#[expect(dead_code, reason = "contract for the views of later slices; the first to use all of it removes this")]
pub enum Word {
    /// The thread goes on the page's message box as a reference to read.
    Refer { thread: ThreadAt, title: String },
    /// What the page's message box holds changed, as though typed: the conversation marks the message edited, and the
    /// panes show what goes with it.
    Typed,
    /// The projects list asks the thread's daemon for the change, and tells of the answer as of its own rows'.
    Organize(ThreadAt, OrganizeAction),
    /// The projects list says the project, by the name it showed by, is removed.
    Removed(String),
    /// The box of the chat the goal dialog acted on sends the `/goal` command it made, to the chat's thread or as the
    /// first message of its new thread, where it still can.
    Goal(Page, String),
    /// Said in the place's own notice line.
    Say(SaidIn, String),
    /// Select the project in the list without opening a conversation.
    SelectProject(Option<ProjectAt>),
    /// The projects list shows the archived threads, with the keys, as Settings' Archive opens it.
    Archive,
    /// The projects list, which has the keys, asks whether the page's new thread goes, and gives the keys back to the
    /// page once it is answered.
    DiscardDraft,
    /// The leader was pressed: a menu a view has up over its own rows goes, for the leader's lists to act on what it
    /// was opened for.
    Led,
    /// A shared preference kept on this machine changed, so that what is in force may have, as
    /// [`crate::preferences::in_force`] reads it.
    Preferences,
    /// The check for updates as the app opened found one for so many machines, which the page tells of.
    UpdatesFound(usize),
    /// The pane showing the file marks the line, counted from one, and brings it into sight in Source, as a link that
    /// names a line opens it. Said after [`Ask::OpenPane`] opens the file's pane.
    ShowLine(FileId, u32),
    /// The user's editor here had the file at this path, and may have changed it: a pane showing it reads it again.
    Edited(PathBuf),
}

/// Said of the key or click just made, where the user is, until the next one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remark {
    pub said: String,
    pub tone: Tone,
}

impl Remark {
    /// Of something done as asked, rather than refused.
    pub fn done(said: impl Into<String>) -> Self {
        Self { said: said.into(), tone: Tone::Muted }
    }
}

impl<S: Into<String>> From<S> for Remark {
    fn from(said: S) -> Self {
        Self { said: said.into(), tone: Tone::Error }
    }
}

/// A place with a notice line of its own, which a view elsewhere says something in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaidIn {
    /// The projects list's status line, whether or not the list shows: as in the terminal interface, it shows while
    /// the list has the keys, until the list's next key.
    List(Tone),
    /// Settings' notice line where Settings shows, and else a note on the page.
    Settings,
}

/// What a view asks the user before it does what cannot be taken back, in a dialog over everything, as the terminal
/// interface asks in its own: a button for each named choice, the first of them the safe one, which backs out and is
/// chosen as the dialog opens. The arrow keys or a click move the choice, Enter or a click on the chosen button makes
/// it, and Escape backs out, as [`lithium_client::confirm`] has every app choose.
///
/// A choice beside going on, as deleting a thread with its worktree beside deleting it alone, is one more name:
///
/// ```ignore
/// let asked = Confirmation::new(question, says, ["Keep", "Delete thread", "Delete with worktree"]);
/// cx.emit(Ask::Confirm(asked));
/// // and in `heard`: `Heard::Confirmed(1)` deletes the thread alone, `Heard::Confirmed(2)` its worktree too.
/// ```
///
/// Ask the thread's machine whether the thread has a worktree to delete before asking the user, so that the second
/// choice is offered only where it does something, as the terminal's list does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub question: Question,
    /// What going on costs, under the question.
    pub says: String,
    pub updates: Option<Box<lithium_client::settings::UpdateReview>>,
    /// The word of each button, left to right: first the safe one, as "Keep", then each way on, as "Delete".
    pub choices: Vec<String>,
    /// What going on loses that no later step brings back, as a worktree's uncommitted changes, said in the warning
    /// color under what it costs.
    pub warns: Option<String>,
}

impl Confirmation {
    pub fn new(
        question: impl Into<Question>,
        says: impl Into<String>,
        choices: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let choices = choices.into_iter().map(Into::into).collect();
        Self { question: question.into(), says: says.into(), choices, warns: None, updates: None }
    }

    pub fn warning(self, warns: Option<String>) -> Self {
        Self { warns, ..self }
    }
}

/// A confirmation's question: its words, with what it names among them held to the line and cut where it runs long, as
/// the terminal's questions cut a name typed at length.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Question {
    pub before: String,
    pub named: String,
    pub after: String,
}

impl Question {
    pub fn naming(before: impl Into<String>, named: impl Into<String>, after: impl Into<String>) -> Self {
        Self { before: before.into(), named: named.into(), after: after.into() }
    }
}

impl From<String> for Question {
    fn from(before: String) -> Self {
        Self { before, ..Self::default() }
    }
}

impl From<&str> for Question {
    fn from(before: &str) -> Self {
        before.to_owned().into()
    }
}

/// How a dialog is put up: its kind, and what it is to show where the kind alone does not say. A dialog slice whose
/// dialog opens on something adds its variant here.
#[derive(Clone, Debug, PartialEq)]
pub enum Opening {
    /// A dialog its kind says all of.
    Plain(DialogKind),
    /// The palette, as the command that shows it has it: search, search among the commands alone, or the keys view.
    /// With each command listed as it stands under the palette, and the keys of what had them. The shell makes this
    /// of the command run, or of [`Opening::Plain`] with [`DialogKind::Search`] or [`DialogKind::Keys`].
    Palette(Command, Vec<Offered>, KeysOrigin),
    /// The keys list reached from Settings. Escape returns to the Keybindings row.
    Keybindings,
    /// The chooser, choosing what the command chooses, for the thread named or else the page's.
    Chooser(Command, Option<ThreadAt>),
    /// Settings, open at the section's page.
    Settings(Section),
    /// The update command checks releases. Opening the page only reads installed versions.
    CheckUpdates,
    /// Return from a settings dialog that also lets the user choose the machine.
    SettingsBack(Machine),
    /// Startup and connectivity for one machine.
    Connection(Machine),
    /// The provider that writes titles and summaries for one machine.
    Writer(Machine),
    /// Sign in to the account the conversation uses.
    SignIn(Machine, String),
    /// Issues, at the personal API key that connects Linear, as Settings > Group > Linear opens it.
    LinearKey,
    /// First launch offers where to work. Other openings go straight to the agent picker.
    Welcome { on: Machine, first: bool },
    /// Continue where setup left off, waiting for the chosen machine if necessary.
    ResumeSetup,
    /// The machines page at adding a machine, as pairing opens it, where Settings opens it at the group's machines.
    Pairing(Command),
    /// A private request of the thread, by its id: a secret to save, or a step of project setup to approve.
    Private(ThreadAt, SendId),
    /// The agents' view, the group shown whole, as the details column's row that counts the rest opens it.
    Agents(AgentGroup),
    /// The chooser, choosing the model and mode new threads of the project start on, from Settings' projects page,
    /// which it goes back to as [`Opening::Project`].
    Defaults(ProjectAt),
    /// Settings, open at the projects page on the project's row for its new threads.
    Project(ProjectAt),
    /// Add a new project, choosing a machine when several are available.
    ProjectMachine(Machine),
    /// First setup suggests the launch folder and continues to permissions.
    ProjectFolder { on: Machine, first: bool },
    /// Settings, adding the project to another machine.
    AddProject(ProjectAt),
    /// Pictures shown large, one at a time.
    Large(Enlarged),
}

/// Pictures shown large, as [`lithium_client::pictures::Large`] looks through them: each with its line of words, and
/// what it shows where it has come. Of a draft, each is one of the draft's files, which can be taken off it from there.
#[derive(Clone, Debug, PartialEq)]
pub struct Enlarged {
    pub pictures: Vec<(String, Option<Arc<Image>>)>,
    /// Which shows first.
    pub at: usize,
    /// Whose draft they are of, and the draft's file each one is.
    pub draft: Option<(DraftOf, Vec<Upload>)>,
}

impl Opening {
    pub fn kind(&self) -> DialogKind {
        match self {
            Self::Plain(kind) => *kind,
            Self::Palette(Command::Keys, ..) | Self::Keybindings => DialogKind::Keys,
            Self::Palette(..) => DialogKind::Search,
            Self::Chooser(..) | Self::Defaults(_) => DialogKind::Chooser,
            Self::Settings(_)
            | Self::CheckUpdates
            | Self::SettingsBack(_)
            | Self::SignIn(..)
            | Self::Project(_)
            | Self::AddProject(_) => DialogKind::Settings,
            Self::Welcome { .. } | Self::ResumeSetup => DialogKind::Welcome,
            Self::ProjectMachine(_) | Self::ProjectFolder { .. } => DialogKind::Projects,
            Self::Pairing(_) | Self::Connection(_) => DialogKind::Machines,
            Self::Writer(_) => DialogKind::Writer,
            Self::Private(..) => DialogKind::Private,
            Self::Agents(_) => DialogKind::Agents,
            Self::LinearKey => DialogKind::Issues,
            Self::Large(_) => DialogKind::Large,
        }
    }
}

/// What a view wants of the shell, carried out in the order asked once the view has returned, as the terminal
/// interface's features ask of its screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// The view asking goes: its dialog is put away, or its pane closes; of a column, the keys go back to the page.
    Close,
    /// The dialog shows over everything, with the keys, set up from the opening.
    PutUp(Opening),
    /// Asked in a dialog over everything. [`Heard::Confirmed`] comes back with the choice made where the user goes on.
    Confirm(Confirmation),
    /// The command runs where it works, as its key would, and from a terminal too where it works anywhere: from the
    /// palette, once the palette has gone.
    Run(Command),
    /// The page shows the thread, opening it where the library holds no copy of it.
    Open(ThreadAt),
    /// As [`Ask::Open`], and where `find` names a message, find shows the words there.
    Found {
        thread: ThreadAt,
        find: Option<(String, ItemId)>,
    },
    /// The page leaves the thread, where it still shows it, for `to` or, with none, a new thread in its project.
    Leave {
        thread: ThreadAt,
        to: Option<ThreadAt>,
    },
    /// A new thread's page, in the project of the page shown.
    NewHere,
    /// A new thread's page in the folder, with `text` in its box.
    New {
        machine: Machine,
        folder: String,
        text: Option<String>,
    },
    /// The page shows the new thread put aside, putting aside the one it showed.
    OpenDraft(DraftId),
    /// Where the page's new thread is a draft, the projects list asks whether it goes, on its row and with the keys,
    /// as escape on the new thread's page asks in the terminal interface.
    ConfirmDiscardDraft,
    /// What the page's new thread holds goes, and so does its row, as it is no longer one the user asked for.
    DiscardDraft,
    /// The new thread's page on the machine, showing the new thread as it stands, which was set up for it, and saying
    /// this on it.
    ShowNew {
        machine: Machine,
        said: String,
    },
    /// The page goes to the project: its thread last shown, or its most lately active, or a new thread in it.
    Enter(ProjectAt),
    /// Where setup continues after enabling an agent or reaching a newly paired machine.
    FirstWorkspace(Machine, lithium_client::welcome::Next),
    GroupProjects,
    /// The new thread the page shows moves to the folder on the machine, keeping what was typed, and the page follows.
    MoveNew {
        machine: Machine,
        folder: String,
    },
    /// The new thread the page shows starts, with `text` as its first message or else what its box holds: `alone` in
    /// no project, and with `then_new` a new thread's page follows once it has, in place of the thread it makes.
    Start {
        alone: bool,
        then_new: bool,
        text: Option<String>,
    },
    /// Said on the page, under its bar.
    Note(String),
    /// Said of the key or click just made, where the user is, until the next one.
    Remark(Remark),
    /// What is said on the page, or on a side chat's, goes.
    ClearNotes(Page),
    /// Said of the thread: on the page where it shows, on its own where it is a side chat, and else kept until it shows.
    Tell(ThreadAt, String),
    /// The pane showing this shows beside the page, opening it.
    OpenPane(PaneOf),
    /// Told to every view, as [`Heard::Word`].
    Say(Word),
    /// This machine is updated, or the user asked in Settings: the app replaces itself with the one installed, once
    /// nothing the user has begun would be cut short.
    Reopen,
}

/// What the shell asks of anything it shows. Every method has a default, so a view says only what it has.
pub trait View: Render + EventEmitter<Ask> + Sized + 'static {
    /// The owners the shared command table names for the view's commands. A dialog owns each of its kinds, by which it
    /// is put up: the palette is both [`DialogKind::Search`] and [`DialogKind::Keys`], as in the terminal.
    const OWNERS: &[Owner] = &[];

    /// Asked only of the commands the table says the view owns.
    fn available(&self, _command: Command, _cx: &App) -> bool {
        false
    }

    /// What the palette calls one of its commands, where it says more than the table's title.
    fn title(&self, command: Command, _cx: &App) -> &'static str {
        entry_of(command).title
    }

    fn run(&mut self, _command: Command, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Of the projects column: what the row the command would act on now is called, which the leader's list names
    /// over its actions. `None` where it would act on none.
    fn acts_on(&self, _command: Command, _cx: &App) -> Option<String> {
        None
    }

    /// A key offered to the view where the keys go down to it, the table's commands it lets through having passed it
    /// by. Says whether it took it; one no view takes goes on to what GPUI has focused, which types it.
    fn key(&mut self, _keystroke: &Keystroke, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }

    /// A key offered at one of the page's layers that the view hears: the conversation's find, choosing, review and
    /// its own keys, and the message box's menu, its own keys and, last of all, recalling what was sent. A view with
    /// more than one layer tells them apart here; else it hears each in [`View::key`].
    fn key_at(
        &mut self,
        _layer: PageLayer,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.key(keystroke, window, cx)
    }

    /// What it has up that changes where a key goes, which the shell reads as each key is pressed.
    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState::default()
    }

    /// The keys it names, the most useful first, as the last give way where room runs short. The shell names them where
    /// the view is, while it has the keys: inside the projects column, under a dialog's panel, or on the line at the
    /// foot of the pane that shows a thread's page. Any other pane names its own at its foot whether or not it has the
    /// keys, as the terminal interface's do.
    fn hints(&self, _cx: &App) -> Vec<Hint> {
        Vec::new()
    }

    /// The Keys view can list shortcuts that need no reminder while the user works.
    fn listed_keys(&self, cx: &App) -> Vec<Hint> {
        self.hints(cx)
    }

    /// What GPUI focuses while the view has the keys. Focusing it, as a click on the view does, gives it the keys.
    /// Focus that lands anywhere outside it while the view has the keys, as on a reply's text or a button, is taken
    /// back to it once the frame is drawn, so a view that shows a field of its own names the field here while it has
    /// it up, and one whose field takes a click says so before the next frame, as the goal dialog's does. The shell
    /// reads it once as the view is made, to hear focus enter the view, so what it names then wraps the whole view.
    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        None
    }

    /// Sets what is true of the view for a rule's `when` in `keybindings.json`: the message box whether it is empty,
    /// the conversation whether a turn runs, a terminal whether it has the keys. `keyed` says whether it has them.
    fn context(&self, _context: &mut KeyContext, _keyed: bool, _cx: &App) {}

    fn heard(&mut self, _heard: Heard, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Whether it holds something the user typed and has not sent that only it keeps: a field of a dialog, a name
    /// asked for, an answer begun. Quitting asks first where any view does, or the library holds anything typed that
    /// no daemon has taken, as [`lithium_client::confirm::QUIT`] says. A dialog is asked only while it is up.
    fn has_input(&self, _cx: &App) -> bool {
        false
    }

    /// Of a dialog: whether the app may be replaced after an update while it is up, as it may while Settings shows its
    /// updates, as the terminal interface's may. Any other dialog keeps it waiting until it goes.
    fn lets_reopen(&self, _cx: &App) -> bool {
        false
    }

    /// What the app that takes this one's place after an update is to say, read as this one leaves: Settings' which
    /// other machines were not updated, as the terminal interface's are.
    fn left_notes(&self, _cx: &App) -> Vec<String> {
        Vec::new()
    }

    /// Why the command cannot run, as its own rule says it, where it has one: a slash command's, as the message box
    /// that would send it says, or the thread's it acts on. Search and the leader's list say it where the command does
    /// not work. `None`, the default, leaves search to say why.
    fn why_not(&self, _command: Command, _cx: &App) -> Option<&'static str> {
        None
    }

    /// Of a view in a pane, what the pane's bar says beyond its name: the one way a pane says more there. The shell
    /// asks each time it draws the pane, so read what is said from what the view holds, and keep it cheap. `None`, the
    /// default, shows the pane's name alone. See [`PaneBar`].
    fn bar(&self, _cx: &App) -> Option<PaneBar> {
        None
    }

    /// Of a view in a pane, whether it shows a page as the thread's own pane does, as a side chat's does: the page's bar
    /// stands in place of the pane's, and its keys are named on the page's line while it has them.
    fn shows_page(&self, _cx: &App) -> bool {
        false
    }

    /// Of a view in a pane whose bar gives a [`BarChoice`]: the value at `value`, counted from the first, was clicked
    /// while another was in force, and the view turns to it.
    fn chose(&mut self, _value: usize, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Of the page: the paths of the files its replies shown name, in the order they read, which "Show in this pane"
    /// offers as the terminal interface's does. Only the page is asked, as the pane menu opens.
    fn files_named(&self, _cx: &App) -> Vec<String> {
        Vec::new()
    }

    /// A dialog is put up with this opening, of one of its kinds. It sets itself up from it here, starting afresh.
    fn opened(&mut self, _opening: &Opening, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Of a view in a pane, its pane closed, as the user closed it or another took its place, and not as the page
    /// turned to another thread, which drops the view too. A side chat never used is deleted here.
    fn closed(&mut self, _cx: &mut Context<Self>) {}

    /// A dialog releases what it held only while open, however it closed. A pane saves work that should survive
    /// closing the pane or leaving the page here, before the library hears what the window shows. GPUI reports
    /// the view's removal too late for that.
    fn put_away(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}
}

/// A view the window has one of, in one place, made once as the window opens.
pub trait Feature: View {
    const PLACE: Place;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self;
}

/// A view as the shell holds it, whatever its type.
pub struct Registered {
    /// `None` for a view that is not a feature, as a pane.
    pub place: Option<Place>,
    pub owners: &'static [Owner],
    pub id: EntityId,
    pub view: AnyView,
    held: Box<dyn Held>,
    _asks: Subscription,
}

/// The shell carries out a view's asks, told which view asked.
pub trait Asked: Sized + 'static {
    fn asked(&mut self, by: EntityId, ask: Ask, window: &mut Window, cx: &mut Context<Self>);
}

/// [`View`]'s methods, callable on a view of any type.
trait Held {
    fn available(&self, command: Command, cx: &App) -> bool;
    fn title(&self, command: Command, cx: &App) -> &'static str;
    fn run(&self, command: Command, window: &mut Window, cx: &mut App);
    fn acts_on(&self, command: Command, cx: &App) -> Option<String>;
    fn key(&self, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool;
    fn chose(&self, value: usize, window: &mut Window, cx: &mut App);
    fn key_at(&self, layer: PageLayer, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool;
    fn key_state(&self, cx: &App) -> KeyState;
    fn hints(&self, cx: &App) -> Vec<Hint>;
    fn listed_keys(&self, cx: &App) -> Vec<Hint>;
    fn focus(&self, cx: &App) -> Option<FocusHandle>;
    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App);
    fn heard(&self, heard: Heard, window: &mut Window, cx: &mut App);
    fn has_input(&self, cx: &App) -> bool;
    fn lets_reopen(&self, cx: &App) -> bool;
    fn left_notes(&self, cx: &App) -> Vec<String>;
    fn why_not(&self, command: Command, cx: &App) -> Option<&'static str>;
    fn bar(&self, cx: &App) -> Option<PaneBar>;
    fn shows_page(&self, cx: &App) -> bool;
    fn files_named(&self, cx: &App) -> Vec<String>;
    fn opened(&self, opening: &Opening, window: &mut Window, cx: &mut App);
    fn closed(&self, cx: &mut App);
    fn put_away(&self, window: &mut Window, cx: &mut App);
}

impl<V: View> Held for Entity<V> {
    fn available(&self, command: Command, cx: &App) -> bool {
        self.read(cx).available(command, cx)
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        self.read(cx).title(command, cx)
    }

    fn run(&self, command: Command, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.run(command, window, cx));
    }

    fn acts_on(&self, command: Command, cx: &App) -> Option<String> {
        self.read(cx).acts_on(command, cx)
    }

    fn key(&self, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |view, cx| view.key(keystroke, window, cx))
    }

    fn chose(&self, value: usize, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.chose(value, window, cx));
    }

    fn key_at(&self, layer: PageLayer, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |view, cx| view.key_at(layer, keystroke, window, cx))
    }

    fn key_state(&self, cx: &App) -> KeyState {
        self.read(cx).key_state(cx)
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.read(cx).hints(cx)
    }

    fn listed_keys(&self, cx: &App) -> Vec<Hint> {
        self.read(cx).listed_keys(cx)
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        self.read(cx).focus(cx)
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        self.read(cx).context(context, keyed, cx);
    }

    fn heard(&self, heard: Heard, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.heard(heard, window, cx));
    }

    fn has_input(&self, cx: &App) -> bool {
        self.read(cx).has_input(cx)
    }

    fn lets_reopen(&self, cx: &App) -> bool {
        self.read(cx).lets_reopen(cx)
    }

    fn left_notes(&self, cx: &App) -> Vec<String> {
        self.read(cx).left_notes(cx)
    }

    fn why_not(&self, command: Command, cx: &App) -> Option<&'static str> {
        self.read(cx).why_not(command, cx)
    }

    fn bar(&self, cx: &App) -> Option<PaneBar> {
        self.read(cx).bar(cx)
    }

    fn shows_page(&self, cx: &App) -> bool {
        self.read(cx).shows_page(cx)
    }

    fn files_named(&self, cx: &App) -> Vec<String> {
        self.read(cx).files_named(cx)
    }

    fn opened(&self, opening: &Opening, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.opened(opening, window, cx));
    }

    fn closed(&self, cx: &mut App) {
        self.update(cx, |view, cx| view.closed(cx));
    }

    fn put_away(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.put_away(window, cx));
    }
}

impl Registered {
    /// Holds the view, and has the shell hear what it asks.
    pub fn of<V: View, S: Asked>(
        view: Entity<V>,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<S>,
    ) -> Self {
        let id = view.entity_id();
        let asks = cx.subscribe_in(&view, window, move |shell: &mut S, _, ask: &Ask, window, cx| {
            shell.asked(id, ask.clone(), window, cx);
        });
        Self { place, owners: V::OWNERS, id, view: view.clone().into(), held: Box::new(view), _asks: asks }
    }

    pub fn available(&self, command: Command, cx: &App) -> bool {
        self.held.available(command, cx)
    }

    pub fn title(&self, command: Command, cx: &App) -> &'static str {
        self.held.title(command, cx)
    }

    pub fn run(&self, command: Command, window: &mut Window, cx: &mut App) {
        self.held.run(command, window, cx);
    }

    pub fn acts_on(&self, command: Command, cx: &App) -> Option<String> {
        self.held.acts_on(command, cx)
    }

    pub fn key(&self, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
        self.held.key(keystroke, window, cx)
    }

    pub fn chose(&self, value: usize, window: &mut Window, cx: &mut App) {
        self.held.chose(value, window, cx);
    }

    pub fn key_at(&self, layer: PageLayer, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
        self.held.key_at(layer, keystroke, window, cx)
    }

    pub fn key_state(&self, cx: &App) -> KeyState {
        self.held.key_state(cx)
    }

    pub fn hints(&self, cx: &App) -> Vec<Hint> {
        self.held.hints(cx)
    }

    pub fn listed_keys(&self, cx: &App) -> Vec<Hint> {
        self.held.listed_keys(cx)
    }

    pub fn focus(&self, cx: &App) -> Option<FocusHandle> {
        self.held.focus(cx)
    }

    pub fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        self.held.context(context, keyed, cx);
    }

    pub fn heard(&self, heard: Heard, window: &mut Window, cx: &mut App) {
        self.held.heard(heard, window, cx);
    }

    pub fn has_input(&self, cx: &App) -> bool {
        self.held.has_input(cx)
    }

    pub fn lets_reopen(&self, cx: &App) -> bool {
        self.held.lets_reopen(cx)
    }

    pub fn left_notes(&self, cx: &App) -> Vec<String> {
        self.held.left_notes(cx)
    }

    pub fn why_not(&self, command: Command, cx: &App) -> Option<&'static str> {
        self.held.why_not(command, cx)
    }

    pub fn bar(&self, cx: &App) -> Option<PaneBar> {
        self.held.bar(cx)
    }

    pub fn shows_page(&self, cx: &App) -> bool {
        self.held.shows_page(cx)
    }

    pub fn files_named(&self, cx: &App) -> Vec<String> {
        self.held.files_named(cx)
    }

    pub fn opened(&self, opening: &Opening, window: &mut Window, cx: &mut App) {
        self.held.opened(opening, window, cx);
    }

    pub fn closed(&self, cx: &mut App) {
        self.held.closed(cx);
    }

    pub fn put_away(&self, window: &mut Window, cx: &mut App) {
        self.held.put_away(window, cx);
    }

    pub fn owns(&self, owner: Owner) -> bool {
        self.owners.contains(&owner)
    }
}

/// Every view the shell holds, in the order added; or, in a side chat's pane, those of the page it shows on, which this
/// draws and offers keys as it does the window's.
#[derive(Default)]
pub struct Features {
    all: Vec<Registered>,
}

impl Features {
    /// Makes the feature, and has the shell hear what it asks.
    pub fn add<F: Feature, S: Asked>(&mut self, window: &mut Window, cx: &mut Context<S>) {
        let feature = cx.new(|cx| F::new(window, cx));
        self.hold(feature, window, cx);
    }

    /// Holds a feature already made, as one made for a side chat.
    pub fn hold<F: Feature, S: Asked>(&mut self, feature: Entity<F>, window: &mut Window, cx: &mut Context<S>) {
        self.all.push(Registered::of(feature, Some(F::PLACE), window, cx));
    }

    pub fn all(&self) -> impl Iterator<Item = &Registered> {
        self.all.iter()
    }

    /// The one feature shown at a place, where one is registered.
    pub fn at(&self, place: Place) -> Option<&Registered> {
        self.all.iter().find(|view| view.place == Some(place))
    }

    pub fn get(&self, id: EntityId) -> Option<&Registered> {
        self.all.iter().find(|view| view.id == id)
    }

    /// A view the table names by this owner. A command of the shell's goes to the shell, so none is found here.
    pub fn owning(&self, owner: Owner) -> Option<&Registered> {
        self.all.iter().find(|view| view.owns(owner))
    }

    /// The view that does the command for its owner: of those the table names by it, the first that can run it now, and
    /// else the first. Two views can answer for one owner, each for its own commands, as the page's conversation and the
    /// request below it answer for the conversation's.
    pub fn doing(&self, owner: Owner, command: Command, cx: &App) -> Option<&Registered> {
        let mut owning = self.all.iter().filter(|view| view.owns(owner));
        let first = owning.clone().next();
        owning.find(|view| view.available(command, cx)).or(first)
    }

    /// What is open on the page.
    pub fn open(&self, cx: &App) -> ThreadPane {
        let mut page = ThreadPane::default();
        for view in [Place::Page, Place::Request, Place::MessageBox].into_iter().filter_map(|place| self.at(place)) {
            let open = view.key_state(cx).page;
            page.finding |= open.finding;
            page.menu |= open.menu;
            page.choosing = page.choosing.or(open.choosing);
            page.reviewing |= open.reviewing;
        }
        page
    }

    /// The view that hears the page's layer: the message box its menu, its own keys and recalling what was sent, the
    /// request its review, and the page the rest.
    pub fn hearing(&self, layer: PageLayer) -> Option<&Registered> {
        self.at(match layer {
            PageLayer::Menu | PageLayer::MessageBox | PageLayer::Typing => Place::MessageBox,
            PageLayer::Review => Place::Request,
            PageLayer::Find | PageLayer::Choosing(_) | PageLayer::Shown => Place::Page,
        })
    }

    /// The page's bar and conversation, in the room its pane has left.
    pub fn page(&self) -> Div {
        let page = self.at(Place::Page).map(|page| page.view.clone().cached(StyleRefinement::default().size_full()));
        div().flex_1().min_h_0().children(page)
    }

    /// What stands under the conversation: the activity line, what asks, and the message box. While the user reviews
    /// what asks, the request takes the box's place, which keeps its draft.
    pub fn page_foot(&self, cx: &App) -> impl Iterator<Item = AnyView> {
        let boxed = (!self.open(cx).reviewing).then_some(Place::MessageBox);
        let places = [Some(Place::Activity), Some(Place::Request), boxed].into_iter().flatten();
        places.filter_map(|place| Some(self.at(place)?.view.clone()))
    }
}
