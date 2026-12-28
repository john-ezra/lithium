//! The icons: line drawings sixteen pixels square, each named here by its job in the app. All but a few are Lucide's,
//! taken at build time from the files the kit's assets crate carries, so that only those named below are in the
//! program; the marks of how a thread stands that Lucide has no drawing for are Lithium's own, written out here.
//!
//! GPUI draws a drawing by the path its asset source knows it by, and keeps what it has drawn by that path, so the
//! icons are the app's asset source ([`Icons`]). Their paths are in a folder of their own: the kit asks the same
//! source for its own icons by other paths, and is answered as before, with nothing.

use crate::look::{ICON, LINE, SMALL_ICON};
use gpui::{AssetSource, Div, Hsla, IntoElement, ParentElement, SharedString, Styled, Svg, div, svg};
use std::borrow::Cow;

/// One of Lucide's drawings, by the name of its file.
macro_rules! lucide {
    ($file:literal) => {
        include_bytes!(concat!(env!("LITHIUM_LUCIDE_DIR"), "/", $file, ".svg"))
    };
}

/// A drawing of Lithium's own: lines of an icon's weight on a square of sixteen.
macro_rules! own {
    ($drawn:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" "#,
            r#"stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
            $drawn,
            "</svg>"
        )
        .as_bytes()
    };
}

macro_rules! icons {
    ($($(#[$said:meta])* $name:ident = $drawn:expr,)*) => {
        /// An icon, by what it stands for. A new one is a line below: its job, and the drawing that does it.
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub enum Icon {
            $($(#[$said])* $name,)*
        }

        impl Icon {
            const ALL: &[Self] = &[$(Self::$name,)*];

            fn path(self) -> &'static str {
                match self {
                    $(Self::$name => concat!("lithium/", stringify!($name), ".svg"),)*
                }
            }

            fn drawn(self) -> &'static [u8] {
                match self {
                    $(Self::$name => $drawn,)*
                }
            }
        }
    };
}

// In the order of the alphabet, so that two added in different changes seldom land on the same line.
icons! {
    /// The section of Settings that signs in to providers.
    Accounts = lucide!("circle-user"),
    /// What a thread has running under it: its subagents.
    Agents = lucide!("corner-down-right"),
    /// The arc that turns while a thread works: a quarter of [`Icon::Ring`].
    Arc = own!(r#"<path d="M8 2.75A5.25 5.25 0 0 1 13.25 8"/>"#),
    /// The section of Settings that shows the archived threads.
    Archive = lucide!("archive"),
    /// A thread that asks, a request while it does, and a check that waits on someone.
    Asking = lucide!("circle-alert"),
    /// A thread whose terminal waits to be answered, and a notice of what went wrong.
    Blocked = lucide!("triangle-alert"),
    /// A thread's branch.
    Branch = lucide!("git-branch"),
    /// A check that was cancelled.
    Cancelled = lucide!("circle-slash"),
    /// The changes pane.
    Changes = lucide!("diff"),
    /// A side chat's pane.
    Chat = lucide!("messages-square"),
    /// A task that is done, and a copy just taken.
    Check = lucide!("check"),
    /// A command of the agent's: a step that ran one, and one it left running.
    Command = lucide!("terminal"),
    /// A comment written on the lines of a change.
    Comment = lucide!("message-square"),
    /// What copies something.
    Copy = lucide!("copy"),
    /// A thread being deleted.
    Deleting = lucide!("trash"),
    /// The task being done: [`Icon::Ring`] with a dot in it.
    Doing = own!(
        r#"<circle cx="8" cy="8" r="5.25"/><circle cx="8" cy="8" r="2.25" fill="currentColor" stroke="none"/>"#
    ),
    /// A new thread not yet started.
    Draft = lucide!("square-pen"),
    /// Beside a value the keys turn through those it can take: toward the one before it. [`Icon::Later`] is its pair.
    Earlier = lucide!("chevron-left"),
    /// A step that changed a file.
    Edit = lucide!("pencil"),
    /// A pane with nothing in it yet.
    Empty = lucide!("square-dashed"),
    /// A thread that failed, a step, a turn or a check that did, and what could not be shown.
    Failed = lucide!("circle-x"),
    /// A file's pane.
    File = lucide!("file-text"),
    /// A file a change adds, one it changes, one whose two sides conflict, one it moves or copies, and one it removes.
    FileAdded = lucide!("square-plus"),
    FileChanged = lucide!("square-dot"),
    FileConflict = lucide!("square-exclamation-point"),
    FileMoved = lucide!("square-arrow-right"),
    FileRemoved = lucide!("square-minus"),
    /// What shows more when chosen, while that is hidden, and what opens to something more.
    Folded = lucide!("chevron-right"),
    /// A project, and a folder of a machine.
    Folder = lucide!("folder"),
    /// The value in force, among those a setting can take.
    InForce = lucide!("check"),
    Group = lucide!("network"),
    /// The section of Settings for how the app looks and tells of things.
    Interface = lucide!("palette"),
    /// A linked issue.
    Issue = lucide!("circle-check"),
    /// The section of Settings that lists the keys.
    Keybindings = lucide!("keyboard"),
    /// Beside a value the keys turn through those it can take: toward the one after it.
    Later = lucide!("chevron-right"),
    /// The section of Settings for the library of skills and instructions.
    Library = lucide!("library"),
    /// The agent's list of its work.
    List = lucide!("list-todo"),
    /// The section of Settings for the group's machines.
    Machines = lucide!("monitor"),
    /// A pull request that was merged.
    Merged = lucide!("git-merge"),
    /// Beside the figure of a limit that is nearly spent, or of a context that is filling.
    Near = lucide!("triangle-alert"),
    /// A check that ended neither passed nor failed.
    Neutral = lucide!("circle"),
    /// The button that starts something new.
    New = lucide!("plus"),
    /// A check that passed.
    Passed = lucide!("circle-check"),
    /// The choice picked, of a question that takes one.
    Picked = lucide!("check"),
    /// The section of Settings for the providers each machine offers.
    Providers = lucide!("plug"),
    /// A pull request's pane, and a pull request that is open.
    PullRequest = lucide!("git-pull-request"),
    /// A pull request that was closed unmerged.
    PullRequestClosed = lucide!("git-pull-request-closed"),
    /// A pull request still a draft.
    PullRequestDraft = lucide!("git-pull-request-draft"),
    /// What takes a thing off a draft.
    Remove = lucide!("x"),
    Remote = lucide!("server"),
    /// The message box's button, where it has the daemon go on with the messages it holds.
    Resume = lucide!("play"),
    /// The ring a working thread's arc turns on, and a task yet to start.
    Ring = own!(r#"<circle cx="8" cy="8" r="5.25"/>"#),
    /// The message box's button, where it saves the edit of a waiting message.
    Save = lucide!("check"),
    /// The section of Settings for the tasks that run on a schedule.
    Schedules = lucide!("calendar-clock"),
    /// The button that opens search, and the field that finds among a dialog's rows as it is typed into.
    Search = lucide!("search"),
    /// The message box's button, where it sends what the box holds.
    Send = lucide!("arrow-up"),
    /// The button that opens Settings.
    Settings = lucide!("settings-2"),
    /// A check that was skipped.
    Skipped = lucide!("circle-minus"),
    /// Beside the figure of a limit that is spent, or of a context all but full.
    Spent = lucide!("octagon-alert"),
    /// The row that opens a new pane.
    Split = lucide!("columns-2"),
    /// The message box's button, where it stops the turn.
    Stop = own!(r#"<rect x="4.5" y="4.5" width="7" height="7" rx="1.5" fill="currentColor" stroke="none"/>"#),
    /// A terminal's pane, and a thread whose terminal is open.
    Terminal = lucide!("square-terminal"),
    /// A step the agent thought in.
    Thought = lucide!("lightbulb"),
    /// The section of Settings for how new threads start.
    Threads = lucide!("messages-square"),
    /// A choice ticked, of a question that takes several, and a file a commit takes, among those it may.
    Ticked = lucide!("square-check"),
    /// A step that used a tool.
    Tool = lucide!("wrench"),
    /// What shows more when chosen, while that shows.
    Unfolded = lucide!("chevron-down"),
    /// A thread whose standing is not known.
    Unknown = lucide!("circle-question-mark"),
    /// A thread with a reply not yet read.
    Unread = own!(r#"<circle cx="8" cy="8" r="3" fill="currentColor" stroke="none"/>"#),
    /// A choice not ticked, of a question that takes several, and a file a commit leaves out.
    Unticked = lucide!("square"),
    /// The section of Settings for Lithium's versions.
    Updates = lucide!("download"),
    /// The button that opens Usage.
    Usage = lucide!("chart-no-axes-column"),
    /// A thread that waits on others, or on a command it left running.
    Waiting = lucide!("ellipsis"),
}

/// The app's asset source: the icons, and nothing else.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(Icon::ALL.iter().find(|icon| icon.path() == path).map(|icon| Cow::Borrowed(icon.drawn())))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Icon::ALL.iter().map(|icon| icon.path().into()).collect())
    }
}

/// The icon, in `color`: a drawing takes no color from what it stands in, so each is given its own.
pub fn icon(icon: Icon, color: Hsla) -> Svg {
    svg().path(icon.path()).flex_none().size(ICON).text_color(color)
}

/// The icon set small, beside [`crate::look::SMALL`] text.
pub fn small_icon(drawn: Icon, color: Hsla) -> Svg {
    icon(drawn, color).size(SMALL_ICON)
}

/// An icon before words that may run to several lines, in the middle of the first of them.
pub fn leading(icon: impl IntoElement) -> Div {
    div().flex_none().h(LINE).flex().items_center().child(icon)
}
