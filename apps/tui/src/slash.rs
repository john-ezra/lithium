//! Lithium's own slash commands as the page stands, by the rules the library keeps.

use crate::feature::Model;
use lithium_client::keys::Command;
use lithium_client::machine::FolderAt;
use lithium_client::message_box::slash::{self, Here};
pub use lithium_client::message_box::slash::{CHECKING, Typed, alone, name, refused};

/// How the page stands for Lithium's commands, given to `with`.
fn here<R>(model: &Model, with: impl FnOnce(&Here) -> R) -> R {
    let (thread, agent, shown) = (model.thread_shown(), model.agent(), model.shown());
    let new = model.unsent().new_thread();
    let folder = thread.as_ref().map_or_else(|| new.working_folder().to_owned(), |thread| thread.folder.clone());
    let listed = agent.as_deref().and_then(|agent| model.commands(&FolderAt { machine: model.on(), folder }, agent));
    let chooses = |command| lithium_client::chooser::can_choose(model, command);
    with(&Here {
        reachable: model.reachable(),
        starting: model.unsent().starting(),
        shown: shown.is_some(),
        thread: thread.as_deref(),
        placed: !new.folder.is_empty(),
        needs_provider: model.needs_provider(),
        rewinding: shown.is_some_and(|id| model.rewinding(id)),
        resumes: model.resumes_runs(),
        lacks_workflows: model.offered(model.on()).is_some_and(|offer| offer.lacks_workflows()),
        unsettled: shown.is_some_and(|id| model.unsettled(id)),
        agent: agent.as_deref(),
        listed,
        chooses: &chooses,
    })
}

pub fn reason(command: Command, model: &Model) -> Option<&'static str> {
    here(model, |here| slash::reason(command, here))
}

pub fn allowed(model: &Model) -> Vec<Command> {
    here(model, slash::allowed)
}

pub fn typed<'t>(text: &'t str, model: &Model) -> Typed<'t> {
    here(model, |here| slash::typed(text, here))
}
