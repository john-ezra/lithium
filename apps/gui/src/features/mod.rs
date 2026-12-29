//! Every feature of the window, each a module of its own. A new one is registered here with one line; what a feature is
//! and may do is in [`crate::feature`].

mod activity;
mod agents;
mod branches;
mod chooser;
mod details;
mod fork;
mod git_actions;
mod goal;
mod help;
mod issues;
mod large;
mod machines;
mod message_box;
mod page;
mod palette;
mod private;
mod projects;
mod request;
mod rewind;
mod schedules;
mod settings;
mod threads;
mod usage;
mod welcome;
mod writer;

pub use activity::Activity;
pub use chooser::chooses;
pub use message_box::MessageBox;
pub use page::Page;
pub use request::{Request, answering};

use crate::feature::{Asked, Features};
use gpui::{Context, Window};

/// What the page shows, as the pickers' rules and a new thread asked from it read it.
pub(crate) use chooser::page as chooser_page;

pub fn register<S: Asked>(features: &mut Features, window: &mut Window, cx: &mut Context<S>) {
    features.add::<threads::Threads, S>(window, cx);
    features.add::<page::Page, S>(window, cx);
    features.add::<activity::Activity, S>(window, cx);
    features.add::<request::Request, S>(window, cx);
    features.add::<message_box::MessageBox, S>(window, cx);
    features.add::<details::Details, S>(window, cx);
    features.add::<settings::Settings, S>(window, cx);
    features.add::<help::Help, S>(window, cx);
    features.add::<usage::Usage, S>(window, cx);
    features.add::<schedules::Schedules, S>(window, cx);
    features.add::<issues::Issues, S>(window, cx);
    features.add::<chooser::Chooser, S>(window, cx);
    features.add::<branches::BranchPicker, S>(window, cx);
    features.add::<projects::Projects, S>(window, cx);
    features.add::<writer::Writer, S>(window, cx);
    features.add::<palette::Palette, S>(window, cx);
    features.add::<private::Private, S>(window, cx);
    features.add::<threads::Rename, S>(window, cx);
    features.add::<large::Large, S>(window, cx);
    features.add::<welcome::Welcome, S>(window, cx);
    features.add::<agents::Agents, S>(window, cx);
    features.add::<machines::Machines, S>(window, cx);
    features.add::<git_actions::Actions, S>(window, cx);
    features.add::<rewind::Rewind, S>(window, cx);
    features.add::<fork::Fork, S>(window, cx);
    features.add::<goal::Goal, S>(window, cx);
}
