use super::question::{Layout, Warning};
use super::{Awaiting, List, StatusLine, TITLE_LEAST, Target, named, runs};
use crate::confirm::Confirm;
use crate::feature::{Answer, Ask, Context};
use crate::fit::{columns, cut_end, cut_start, folder_as_shown, one_line, shown_reason, wrapped};
use lithium_client::data::{RemovableWorktree, SendId, ThreadId, ThreadSummary, UncommittedCounts};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::ThreadResponse;
use opentui::input::KeyEvent;
use opentui::prelude::{App, Color};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Removal {
    confirming: Option<Confirmation>,
    pending_delete: Option<Target>,
    deleting: HashMap<ThreadAt, Deletion>,
}

pub(super) enum Request {
    Delete(ThreadAt),
    /// With the name it shows by, which the removal is said under.
    RemoveProject(String),
    /// Of the thread whose deletion is being confirmed.
    Worktree(ThreadAt),
}

struct Deletion {
    /// As when the deletion was confirmed, since the daemon may unlist the thread before it answers.
    title: String,
    remove_worktree: bool,
    /// Names the thread's saved panes; kept since the daemon may unlist the thread first.
    started_by: Option<SendId>,
}

struct Confirmation {
    target: Target,
    offer: Offer,
    showing: Option<Showing>,
}

enum Offer {
    /// No key confirms until the daemon says what deleting the thread could remove of its worktree.
    Asking,
    Nothing,
    Worktree(RemovableWorktree),
}

struct Showing {
    asked: Warning,
    choice: Confirm,
}

const DELETES: &str = "Lithium permanently deletes this thread from disk. \
                       Any transcript the provider keeps is unaffected. Usage totals stay the same.";

const DELETE_DROPPED: &str = "The link to the daemon dropped before it answered the deletion, which it may have carried \
                              out: the list shows whether the thread is still there once the link is back.";

pub const REMOVE_DROPPED: &str = "The link to the daemon dropped before it answered the removal, which it may have carried \
                              out: the list shows whether the project is still there once the link is back.";

const REMOVES_THREADS: &str = "Those threads are deleted from Lithium. Provider sessions are kept.";
const REMOVES: &[&str] =
    &["This removes only the project entry, not the files on disk.", "This action cannot be undone."];
const REMOVES_CHECKOUT: &[&str] =
    &["This removes only the checkout's entry, not the files on disk or the project.", "This action cannot be undone."];

impl Removal {
    pub(super) fn confirming(&self) -> bool {
        self.confirming.is_some()
    }

    pub(super) fn is_deleting(&self, id: ThreadAt) -> bool {
        self.deleting.contains_key(&id)
    }

    pub(super) fn cancel_pending(&mut self) {
        self.pending_delete = None;
    }

    pub(super) fn hide(&mut self) {
        self.confirming = None;
        self.cancel_pending();
    }

    pub(super) fn shown_again(&mut self) {
        if let Some(confirming) = &mut self.confirming {
            confirming.showing = None;
        }
    }

    pub(super) fn forget(&mut self, machine: Machine) {
        self.deleting.retain(|at, _| at.machine != machine);
        self.confirming.take_if(|confirming| confirming.target.belongs_to(machine));
    }
}

impl Confirmation {
    fn is_removal(&self) -> bool {
        matches!(self.target, Target::Project(_))
    }

    fn not_done(&self) -> &'static str {
        if self.is_removal() { "Not removed" } else { "Not deleted" }
    }

    fn choices(&self) -> Confirm {
        match (&self.target, &self.offer) {
            (Target::Project(_), _) => Confirm::new("Keep", "Remove"),
            (Target::Draft(_), _) => Confirm::new("Keep", "Discard"),
            (Target::Thread(_), Offer::Worktree(_)) => {
                Confirm::new("Keep", "Delete thread").also("Delete with worktree")
            }
            _ => Confirm::new("Keep", "Delete"),
        }
    }
}

/// In the past tense, so it stays true once the terminal grows.
fn too_small(confirming: &Confirmation) -> String {
    format!("{}, as the terminal was too small to ask.", confirming.not_done())
}

impl List {
    /// The threads its daemon deletes with it: its side chats and its subagents' threads, and theirs.
    fn deleted_with(&self, id: ThreadAt) -> usize {
        let list = self.copy.read();
        let mut found = vec![id.id];
        let mut next = 0;
        while let Some(&at) = found.get(next) {
            let under = |(child, summary): (&ThreadAt, &ThreadSummary)| {
                (child.machine == id.machine && summary.parent == Some(at) && !found.contains(&child.id))
                    .then_some(child.id)
            };
            let children: Vec<ThreadId> = list.threads.iter().filter_map(under).collect();
            found.extend(children);
            next += 1;
        }
        found.len() - 1
    }

    /// A task delegated to another machine has its thread there, which no deletion here reaches.
    fn running_elsewhere(&self, id: ThreadAt) -> usize {
        let list = self.copy.read();
        let running = |child: &&ThreadAt| {
            child.machine != id.machine && list.threads.get(child).is_some_and(|child| runs(child.state))
        };
        self.family().children(id).iter().filter(running).count()
    }

    pub fn offered(&mut self, thread: ThreadAt, removable: Option<RemovableWorktree>) {
        if let Some(confirming) =
            self.removal.confirming.as_mut().filter(|confirming| confirming.target == Target::Thread(thread))
            && matches!(confirming.offer, Offer::Asking)
        {
            confirming.offer = removable.map_or(Offer::Nothing, Offer::Worktree);
        }
    }

    fn deleting(&mut self, thread: ThreadAt, remove_worktree: bool) {
        let list = self.copy.read();
        let summary = list.threads.get(&thread);
        let title = summary.map(|thread| thread.title.clone()).unwrap_or_default();
        let started_by = summary.and_then(|thread| thread.started_by);
        self.removal.deleting.insert(thread, Deletion { title, remove_worktree, started_by });
    }

    pub fn deleted(&mut self, app: &App, thread: ThreadAt, not_removed: Option<&str>) -> Option<SendId> {
        let Deletion { title, remove_worktree, started_by } = self.removal.deleting.remove(&thread)?;
        let named = named(app, &title);
        let what = if remove_worktree && not_removed.is_none() { format!("{named} and its worktree") } else { named };
        let mut said = format!("Deleted {what}.");
        if let Some(why) = not_removed {
            said += &format!(" Its worktree was not removed: {}.", shown_reason(app, why));
        }
        self.said = Some(StatusLine { text: said, refusing: not_removed.is_some() });
        started_by
    }

    fn unasked(&mut self) {
        self.removal.confirming = None;
        self.tell("Not deleted, as the daemon could not be reached.".to_owned());
    }

    pub fn not_deleted(&mut self, app: &App, thread: ThreadAt, reason: &str) {
        self.removal.deleting.remove(&thread);
        self.tell(format!("Cannot delete it: {}", shown_reason(app, reason)));
    }

    /// As a removal is said.
    pub fn named(&self, app: &App, id: ProjectAt) -> String {
        let (title, on) = self.project_named(app, id).unwrap_or_default();
        match self.copy.read().projects.get(&id).is_some_and(|kept| kept.checkout) {
            true => format!("the checkout of “{title}”{on}"),
            false => format!("“{title}”{on}"),
        }
    }

    /// Of a project this client asked to remove, by [`List::named`].
    pub fn removed(&mut self, named: &str) {
        self.say(format!("Removed {named}."));
    }

    pub fn ask_delete_current_draft(&mut self, app: &App, cx: &mut dyn Context) {
        self.mark_current_draft();
        self.ask_delete(app, Target::Draft(self.current_draft()), cx);
    }

    pub(super) fn ask_delete(&mut self, app: &App, target: Target, cx: &mut dyn Context) {
        let list = self.copy.read();
        // The catalogue can be behind the owner's thread count and worktree status. Ask for
        // confirmation only once the owner has told us what would actually be deleted.
        if let Some(machine) = target.machine()
            && !list.listed.contains(&machine)
            && cx.daemons().dormant(machine)
        {
            cx.daemons().connect(machine);
            self.removal.pending_delete = Some(target);
            self.say("Checking with the machine…".to_owned());
            return;
        }
        let offer = match target {
            Target::Thread(id) if list.threads.get(&id).is_some_and(|thread| thread.worktree) => Offer::Asking,
            Target::Thread(id) if !list.threads.contains_key(&id) => return,
            _ => Offer::Nothing,
        };
        let confirmation = Confirmation { target, offer, showing: None };
        let pending = match target {
            Target::Draft(_) => false,
            Target::Thread(id) => self.removal.is_deleting(id),
            Target::Project(id) => cx.model().removing(id),
        };
        if pending {
            let being = if confirmation.is_removal() { "removed" } else { "deleted" };
            self.tell(format!("It is being {being} already: the daemon has yet to answer."));
        } else if self.whole(app, &confirmation).is_none() {
            self.tell(too_small(&confirmation));
        } else {
            let asks = match (target, &confirmation.offer) {
                (Target::Thread(id), Offer::Asking) => Some(id),
                _ => None,
            };
            self.removal.confirming = Some(confirmation);
            if let Some(id) = asks {
                match cx.daemons().find_removable_worktree(id) {
                    Ok(ticket) => {
                        cx.hear(ticket);
                        self.awaiting.insert(ticket, Awaiting::Removal(Request::Worktree(id)));
                    }
                    Err(_) => self.unasked(),
                }
            }
        }
    }

    pub(super) fn confirm(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) {
        let Some(confirmation) = self.removal.confirming.as_mut() else { return };
        let answer = match &mut confirmation.showing {
            Some(showing) => showing.choice.key(key),
            None => key.matches("escape").then_some(0),
        };
        let Some(answer) = answer else { return };
        let target = confirmation.target;
        self.removal.confirming = None;
        if answer == 0 {
            return;
        }
        match target {
            Target::Draft(id) if id == self.current_draft() => cx.queue(Ask::DiscardDraft),
            Target::Draft(id) => {
                self.take_draft(id);
            }
            Target::Thread(thread) => self.ask_deletion(thread, answer == 2, cx),
            Target::Project(project) => self.ask_removal(app, project, cx),
        }
    }

    /// None where too little of what it names fits to tell it by.
    fn confirmation(&self, app: &App, confirming: &Confirmation) -> Option<Warning> {
        match confirming.target {
            Target::Draft(id) => {
                let inside = self.asked_inside();
                let title = self.draft(id).map_or("", |draft| draft.input.text.as_str());
                let question = question(app, "Delete draft “", title, "”?", inside)
                    .unwrap_or_else(|| wrapped(app, "Delete this draft?", inside));
                Some(Warning {
                    question,
                    says: colored(app, "Its unsent input will be lost.", inside, app.theme().muted),
                })
            }
            Target::Thread(thread) => self.deletion(app, thread, &confirming.offer),
            Target::Project(project) => self.removal(app, project, self.asked_inside()),
        }
    }

    fn deletion(&self, app: &App, thread: ThreadAt, offer: &Offer) -> Option<Warning> {
        let theme = app.theme();
        let (inside, muted) = (self.asked_inside(), theme.muted);
        let question = question(app, "Delete “", &self.copy.read().threads.get(&thread)?.title, "”?", inside)
            .unwrap_or_else(|| wrapped(app, "Delete this new thread?", inside));
        let mut says = colored(app, DELETES, inside, muted);
        let with = match self.deleted_with(thread) {
            0 => None,
            1 => Some("The thread under it is deleted with it.".to_owned()),
            count => Some(format!("The {count} threads under it are deleted with it.")),
        };
        let running = match self.running_elsewhere(thread) {
            0 => None,
            1 => Some("Its task running on another machine runs on there, and its result is dropped.".to_owned()),
            count => Some(format!(
                "Its {count} tasks running on other machines run on there, and their results are dropped."
            )),
        };
        says.extend(with.iter().chain(&running).flat_map(|line| colored(app, line, inside, muted)));
        if let Offer::Worktree(RemovableWorktree { folder, uncommitted }) = offer {
            let name = one_line(app, folder.rsplit('/').next().unwrap_or(folder));
            let offer = format!(
                "It is the only thread in its worktree, {name}, which “Delete with worktree” removes too. Its branch stays either way."
            );
            says.extend(colored(app, &offer, inside, muted));
            if let Some(losing) = losing(*uncommitted) {
                says.extend(colored(app, &losing, inside, theme.warning));
            }
        }
        Some(Warning { question, says })
    }

    /// What the list asks before it removes a project, a line to a row, for a view that asks it in the list's place.
    pub fn removal_asked(&self, app: &App, id: ProjectAt, inside: usize) -> Option<Vec<String>> {
        let Warning { question, says } = self.removal(app, id, inside)?;
        Some(question.into_iter().chain(says.into_iter().map(|(said, _)| said)).collect())
    }

    fn removal(&self, app: &App, id: ProjectAt, inside: usize) -> Option<Warning> {
        let muted = app.theme().muted;
        let list = self.copy.read();
        let project = list.projects.get(&id)?;
        // The daemon removes every thread in this checkout, including work shown under a parent elsewhere.
        let count =
            list.threads.iter().filter(|(at, thread)| at.machine == id.machine && thread.project == id.id).count();
        let (title, on) = self.project_named(app, id)?;
        let after = match count {
            0 => format!("”{on}?"),
            1 => format!("”{on} and delete its 1 thread?"),
            count => format!("”{on} and delete its {count} threads?"),
        };
        let (asks, removes) = match project.checkout {
            true => ("Remove the checkout of “", REMOVES_CHECKOUT),
            false => ("Remove project “", REMOVES),
        };
        let question = question(app, asks, &title, &after, inside)?;
        let folder = one_line(app, &folder_as_shown(&project.folder, self.home.as_deref()));
        let path = format!("Path: {}", cut_start(app, &folder, inside.saturating_sub(columns(app, "Path: "))));
        let mut says = vec![(path, muted)];
        let said = (count > 0).then_some(REMOVES_THREADS).into_iter().chain(removes.iter().copied());
        says.extend(said.flat_map(|said| colored(app, said, inside, muted)));
        Some(Warning { question, says })
    }

    fn whole(&self, app: &App, confirming: &Confirmation) -> Option<Layout> {
        let warning = self.confirmation(app, confirming)?;
        Layout::fit(app, self.popup.room(), warning, &confirming.choices())
    }

    pub(super) fn draw_confirmation(&mut self, app: &App) {
        let Some(confirmation) = &self.removal.confirming else { return };
        let Some(layout) = self.whole(app, confirmation) else { return };
        let confirmation = self.removal.confirming.as_mut().expect("a confirmation is asked");
        if matches!(confirmation.offer, Offer::Asking) {
            confirmation.showing = None;
            self.question.warn(app, &self.named, &layout, None);
            return;
        }
        let choice = confirmation
            .showing
            .take()
            .filter(|showing| showing.asked == layout.warning)
            .map_or_else(|| confirmation.choices(), |showing| showing.choice);
        self.question.warn(app, &self.named, &layout, Some(&choice));
        confirmation.showing = Some(Showing { asked: layout.warning, choice });
    }

    pub(super) fn end_unaskable(&mut self, app: &App) {
        let machine = self.removal.confirming.as_ref().and_then(|confirming| confirming.target.machine());
        let down = machine.is_some_and(|machine| self.down.contains_key(&machine));
        let list = self.copy.read();
        let listed = machine.is_none_or(|machine| list.listed.contains(&machine));
        let ended = match &self.removal.confirming {
            Some(confirming) if down => Some(format!("{}, as the daemon could not be reached.", confirming.not_done())),
            Some(confirming) if !listed => {
                Some(format!("{}, as the daemon had yet to list its threads again.", confirming.not_done()))
            }
            Some(Confirmation { target: Target::Thread(thread), .. }) if !list.threads.contains_key(thread) => {
                Some("That thread has been deleted.".to_owned())
            }
            Some(Confirmation { target: Target::Project(project), .. }) if !list.projects.contains_key(project) => {
                Some("That project has been removed.".to_owned())
            }
            Some(confirming) if self.whole(app, confirming).is_none() => Some(too_small(confirming)),
            _ => None,
        };
        if let Some(ended) = ended {
            self.removal.confirming = None;
            self.tell(ended);
        }
    }

    fn ask_deletion(&mut self, thread: ThreadAt, remove_worktree: bool, cx: &mut dyn Context) {
        match cx.daemons().delete_thread(thread, remove_worktree) {
            Ok(ticket) => {
                cx.hear(ticket);
                self.awaiting.insert(ticket, Awaiting::Removal(Request::Delete(thread)));
                self.deleting(thread, remove_worktree);
            }
            Err(_) => self.tell("Not deleted, as the daemon could not be reached.".to_owned()),
        }
    }

    fn ask_removal(&mut self, app: &App, project: ProjectAt, cx: &mut dyn Context) {
        match cx.remove_project(project) {
            Some(ticket) => {
                _ = self.awaiting.insert(ticket, Awaiting::Removal(Request::RemoveProject(self.named(app, project))))
            }
            None => self.tell("Not removed, as the daemon could not be reached.".to_owned()),
        }
    }

    pub(super) fn cancel_relisted(&mut self) {
        if let Some(confirming) = self.removal.confirming.take() {
            let not = confirming.not_done();
            self.tell(format!("{not}, as the daemon listed its threads again as it was asked: d asks again."));
        }
    }

    pub(super) fn unlist_deletions(&mut self, machine: Machine) {
        let before = self.removal.deleting.len();
        self.removal.deleting.retain(|at, _| at.machine != machine);
        if self.removal.deleting.len() < before {
            self.tell(DELETE_DROPPED.to_owned());
        }
    }

    pub(super) fn wake_pending_delete(&mut self, app: &App, cx: &mut dyn Context) {
        if let Some(target) = self.removal.pending_delete
            && let Some(machine) = target.machine()
        {
            if !self.machines.has(machine) || !cx.model().up(machine) {
                self.removal.pending_delete = None;
                self.unasked();
            } else if self.has_listed(machine) {
                self.removal.pending_delete = None;
                self.unsay();
                self.ask_delete(app, target, cx);
            }
        }
    }

    pub(super) fn removal_answer(&mut self, app: &App, request: Request, answer: Answer, cx: &mut dyn Context) {
        match (request, answer) {
            (Request::Delete(thread), Answer::Response(Response::Thread(ThreadResponse::Deleted(not_removed)))) => {
                if let Some(started_by) = self.deleted(app, thread, not_removed.as_deref()) {
                    cx.queue(Ask::Forget(started_by));
                }
            }
            (Request::Delete(thread), Answer::Response(Response::Refused(reason))) => {
                self.not_deleted(app, thread, &reason);
            }
            (Request::RemoveProject(named), Answer::Response(Response::Project(ProjectResponse::Removed))) => {
                self.removed(&named);
            }
            (Request::RemoveProject(_), Answer::Response(Response::Refused(reason))) => {
                self.tell(format!("Cannot remove it: {}", shown_reason(app, &reason)));
            }
            (Request::RemoveProject(_), Answer::Dropped) => self.tell(REMOVE_DROPPED.to_owned()),
            (Request::Worktree(thread), Answer::Response(Response::Thread(ThreadResponse::Worktree(removable)))) => {
                self.offered(thread, removable);
            }
            _ => {}
        }
    }
}

fn question(app: &App, before: &str, title: &str, after: &str, inside: usize) -> Option<Vec<String>> {
    let title = one_line(app, title);
    if title.is_empty() {
        return None;
    }
    let room = inside.saturating_sub(columns(app, before) + columns(app, after)).max(TITLE_LEAST.min(inside));
    Some(wrapped(app, &format!("{before}{}{after}", cut_end(app, &title, room)), inside))
}

fn colored(app: &App, text: &str, inside: usize, color: Color) -> Vec<(String, Color)> {
    wrapped(app, text, inside).into_iter().map(|line| (line, color)).collect()
}

fn losing(uncommitted: Option<UncommittedCounts>) -> Option<String> {
    let Some(UncommittedCounts { changed, untracked }) = uncommitted else {
        return Some("Git could not say what removing it would lose.".to_owned());
    };
    let counted = |count: u64, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {many}")),
    };
    let lost: Vec<String> = [
        counted(changed, "uncommitted change", "uncommitted changes"),
        counted(untracked, "untracked file", "untracked files"),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!lost.is_empty()).then(|| format!("Removing it loses {}.", lost.join(" and ")))
}
