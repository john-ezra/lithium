//! What the list does to a thread: the menu that holding its row opens, which is the one a right click opens in the
//! other apps, and the swipe that settles it. Here is what it asks first and what it says once the thread's machine has
//! answered. Which actions a thread takes, and every word, are the library's, in `lithium_client::listing`.

use crate::ink;
use crate::session::{Said, Session, Shared};
use lithium_client::asking::{self, THREAD_ACTIONS};
use lithium_client::client::{Client, Notice, Outcome, Snapshot, Ticket};
use lithium_client::conversation::words::one_line;
use lithium_client::data::{OrganizeAction, RemovableWorktree, ThreadSummary};
use lithium_client::group::GroupKey;
use lithium_client::keys::{Command, entry_of};
use lithium_client::listing::{self, Chosen, Spot};
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::palette::Tone;
use lithium_client::phone::{said, sentence};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::search::capitalized;
use std::collections::HashMap;

/// An action as the list offers it. What it does is settled as it is offered, so that a button that says it settles a
/// thread never un-settles one settled elsewhere since.
#[derive(uniffi::Record)]
pub struct ThreadAction {
    pub title: String,
    pub act: Act,
}

/// What [`Session::act`] does to a thread.
#[derive(Clone, uniffi::Enum)]
pub enum Act {
    Organize {
        change: OrganizeAction,
    },
    /// Asks for the title first, as [`ActionAsks::Rename`].
    Rename,
    Retitle,
    MarkUnread,
    TurnIntoProject,
    /// Asks first, as [`ActionAsks::Delete`].
    Delete,
}

/// What the list asks before it acts on a thread, until its user answers or puts it away.
#[derive(Clone, uniffi::Enum)]
pub enum ActionAsks {
    /// Answered with [`Session::rename`].
    Rename { thread: ThreadAt, question: String, title: String, confirm: String },
    /// Answered with [`Session::delete`]: with the worktree too, where the thread's machine said it could go.
    Delete {
        thread: ThreadAt,
        question: String,
        says: String,
        keep: String,
        delete: String,
        with_worktree: Option<String>,
    },
}

/// What came of the last action.
struct Told {
    text: String,
    refusing: bool,
}

/// What the list says of the last action, until the next or until its user has read it.
#[derive(uniffi::Record)]
pub struct ActionSaid {
    pub said: Said,
    /// Whether it stays until its user closes it, as what was not done does. What was done goes by itself.
    pub stays: bool,
}

#[derive(Default)]
pub(crate) struct Acting {
    awaiting: HashMap<Ticket, Awaiting>,
    asks: Option<ActionAsks>,
    told: Option<Told>,
}

/// What a thread's machine was asked, with the thread's title then, since one deleted leaves the list before it is told
/// of.
struct Awaiting {
    at: ThreadAt,
    title: String,
    asked: Asked,
}

enum Asked {
    Organize(OrganizeAction),
    Retitle,
    MarkUnread,
    TurnIntoProject,
    /// What deleting the thread could remove of its worktree, which the deletion's question waits for.
    Worktree,
    Delete {
        worktree: bool,
    },
}

#[uniffi::export]
impl Session {
    /// The menu of a thread's row: of the actions every app's menu lists, in their order, those the thread takes now.
    pub fn actions(&self, thread: ThreadAt) -> Vec<ThreadAction> {
        let Some(client) = self.shared.client() else { return Vec::new() };
        let snapshot = client.snapshot();
        let list = snapshot.list();
        let Some(listed) = list.threads.get(&thread) else { return Vec::new() };
        let project = ProjectAt::new(thread.machine, listed.project);
        let chosen = Chosen {
            spot: Some(Spot::Thread(thread)),
            thread: Some(listed),
            alone: snapshot.group_of(project) == Some(GroupKey::NoProject),
            missing: false,
            page_folder: false,
            shelf: false,
        };
        let offered = THREAD_ACTIONS.iter().filter(|command| listing::offers(**command, &chosen));
        offered
            .filter_map(|&command| {
                let act = match command {
                    Command::Rename => Act::Rename,
                    Command::Retitle => Act::Retitle,
                    Command::ToggleRead => Act::MarkUnread,
                    Command::TurnIntoProject => Act::TurnIntoProject,
                    Command::Delete => Act::Delete,
                    command => Act::Organize { change: listing::organizing(command, &listed.place)? },
                };
                Some(ThreadAction { title: listing::title(command, &chosen).to_owned(), act })
            })
            .collect()
    }

    /// Has it done, or asks what it asks first. What the list said or asked before goes.
    pub fn act(&self, thread: ThreadAt, act: Act) {
        self.shared.acting(|acting, client| {
            let snapshot = client.snapshot();
            let list = snapshot.list();
            let Some(listed) = list.threads.get(&thread) else { return };
            let (ticket, asked) = match act {
                Act::Rename => return acting.asks = Some(renaming(thread, listed)),
                Act::Delete if acting.deleting(thread) => return acting.refuse(listing::BEING_DELETED.to_owned()),
                Act::Delete if !listed.worktree => return acting.asks = deletion(&snapshot, thread, None),
                // The list can be behind the thread's machine, which says what would go before its user is asked.
                Act::Delete => (client.find_removable_worktree(thread), Asked::Worktree),
                Act::Organize { change } => (client.organize_thread(thread, change.clone()), Asked::Organize(change)),
                Act::Retitle => (client.regenerate_title(thread), Asked::Retitle),
                Act::MarkUnread => (client.mark_unread(thread), Asked::MarkUnread),
                Act::TurnIntoProject => (client.make_project_from(thread), Asked::TurnIntoProject),
            };
            acting.wait_for(ticket, thread, one_line(&listed.title), asked);
        });
    }

    /// The title typed where [`ActionAsks::Rename`] asked for one.
    pub fn rename(&self, thread: ThreadAt, typed: String) {
        self.shared.acting(|acting, client| {
            let list = client.snapshot().list();
            let Some(listed) = list.threads.get(&thread) else { return };
            match asking::name_refused(false, &typed) {
                Some(why) => acting.refuse(why.to_owned()),
                None if typed.trim() == listed.title => {}
                None => {
                    let change = OrganizeAction::Rename(typed.trim().to_owned());
                    let ticket = client.organize_thread(thread, change.clone());
                    acting.wait_for(ticket, thread, one_line(&listed.title), Asked::Organize(change));
                }
            }
        });
    }

    /// The user went on where [`ActionAsks::Delete`] asked.
    pub fn delete(&self, thread: ThreadAt, worktree: bool) {
        self.shared.acting(|acting, client| {
            let list = client.snapshot().list();
            let title = list.threads.get(&thread).map(|listed| one_line(&listed.title)).unwrap_or_default();
            acting.wait_for(client.delete_thread(thread, worktree), thread, title, Asked::Delete { worktree });
        });
    }

    /// The user answered what the list asked, or put it away. What the answer had the list say stays, since an alert
    /// closes after the button in it has acted.
    pub fn close_asked(&self) {
        self.shared.state().acting.asks = None;
        self.shared.listener.changed();
    }

    /// The user has read what the list said.
    pub fn close_said(&self) {
        self.shared.state().acting.told = None;
        self.shared.listener.changed();
    }
}

impl Shared {
    /// Has `does` act for the user, whom the list asks and tells nothing of before it any more.
    fn acting(&self, does: impl FnOnce(&mut Acting, &Client)) {
        let mut state = self.state();
        let Some(client) = state.client.clone() else { return };
        state.acting.leave();
        // Under the lock, so that an answer is never heard before what it answers is known.
        does(&mut state.acting, &client);
        drop(state);
        self.listener.changed();
    }

    /// Takes the answer to something the list asked of a thread's machine, and says what came of it.
    pub(crate) fn acted(&self, notice: &Notice, client: &Client) {
        let Notice::Answered { ticket, outcome, last } = notice else { return };
        let mut state = self.state();
        if state.acting.answered(*ticket, outcome, *last, client) {
            drop(state);
            self.listener.changed();
        }
    }
}

impl Acting {
    /// What the list asks and says goes, as where its user acts again or opens a page over it.
    pub(crate) fn leave(&mut self) {
        (self.asks, self.told) = (None, None);
        self.awaiting.retain(|_, awaiting| !matches!(awaiting.asked, Asked::Worktree));
    }

    pub(crate) fn asks(&self) -> Option<ActionAsks> {
        self.asks.clone()
    }

    pub(crate) fn said(&self) -> Option<ActionSaid> {
        let Told { text, refusing } = self.told.as_ref()?;
        let tone = if *refusing { Tone::Error } else { Tone::Muted };
        Some(ActionSaid { said: Said { text: text.clone(), ink: ink(tone) }, stays: *refusing })
    }

    fn deleting(&self, thread: ThreadAt) -> bool {
        self.awaiting.values().any(|awaiting| awaiting.at == thread && matches!(awaiting.asked, Asked::Delete { .. }))
    }

    fn refuse(&mut self, text: String) {
        self.told = Some(Told { text: sentence(&text), refusing: true });
    }

    fn wait_for(&mut self, ticket: Ticket, at: ThreadAt, title: String, asked: Asked) {
        self.awaiting.insert(ticket, Awaiting { at, title, asked });
    }

    /// Whether what the list asks or says changed.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome, last: bool, client: &Client) -> bool {
        if matches!(outcome, Outcome::Taken) && !last {
            return false;
        }
        let Some(Awaiting { at, title, asked }) = self.awaiting.remove(&ticket) else { return false };
        if let (Asked::Worktree, Outcome::Response(Response::Thread(ThreadResponse::Worktree(removable)))) =
            (&asked, outcome)
        {
            self.asks = deletion(&client.snapshot(), at, removable.as_ref());
            return self.asks.is_some();
        }
        match asked.said(&title, outcome) {
            None => return false,
            Some((text, true)) => self.refuse(text),
            Some((text, false)) => self.told = Some(Told { text, refusing: false }),
        }
        true
    }
}

impl Asked {
    /// What the list says of the answer, where it says anything, and whether it tells of something not done.
    fn said(&self, title: &str, outcome: &Outcome) -> Option<(String, bool)> {
        if let Some(reason) = outcome.refused() {
            let reason = one_line(reason);
            let said = match self {
                Self::Organize(change) => listing::not_organized(change, &reason),
                Self::Retitle => listing::NOT_RETITLED.to_owned(),
                Self::MarkUnread => listing::NOT_MARKED_UNREAD.to_owned(),
                Self::TurnIntoProject => listing::not_turned(&reason),
                Self::Worktree | Self::Delete { .. } => listing::not_deleted(&reason),
            };
            return Some((said, true));
        }
        let Outcome::Response(response) = outcome else { return None };
        match (self, response) {
            (Self::Organize(change), Response::Thread(ThreadResponse::Organized(worktree))) => {
                listing::organized_said(change, title, *worktree).map(|said| (said, false))
            }
            (Self::Retitle, Response::Thread(ThreadResponse::Retitled(retitled))) => {
                listing::retitled_said(retitled, one_line)
            }
            (Self::TurnIntoProject, Response::Project(ProjectResponse::Changed)) => {
                Some((listing::turned_said(title), false))
            }
            (Self::Delete { worktree }, Response::Thread(ThreadResponse::Deleted(not_removed))) => {
                let not_removed = not_removed.as_deref().map(one_line);
                let said = listing::deleted_said(&listing::named(title), *worktree, not_removed.as_deref());
                Some((said, not_removed.is_some()))
            }
            _ => None,
        }
    }
}

/// What the swipe on a thread's row does, where the thread takes it: settles it, or un-settles it on the shelf.
pub(crate) fn settling(thread: &ThreadSummary) -> Option<ThreadAction> {
    let change = listing::settle_change(&thread.place);
    let (verb, _) = listing::organized_words(&change);
    let title = capitalized(verb);
    thread.allows(listing::settling(&thread.place)).then_some(ThreadAction { title, act: Act::Organize { change } })
}

fn renaming(thread: ThreadAt, listed: &ThreadSummary) -> ActionAsks {
    ActionAsks::Rename {
        thread,
        question: entry_of(Command::Rename).title.to_owned(),
        title: listed.title.clone(),
        confirm: said::RENAME.to_owned(),
    }
}

/// The deletion's question, with the worktree the thread's machine said it could remove, if any. None where the thread
/// has gone.
fn deletion(snapshot: &Snapshot, thread: ThreadAt, removable: Option<&RemovableWorktree>) -> Option<ActionAsks> {
    let list = snapshot.list();
    let question = listing::deletion_question(&one_line(&list.threads.get(&thread)?.title));
    let mut says = listing::deletion_says(&list, &snapshot.family(), thread);
    if let Some((offer, losing)) = removable.map(listing::worktree_offer) {
        says.push(offer);
        says.extend(losing);
    }
    let mut choices = listing::deletion_choices(removable.is_some()).iter().map(|&choice| choice.to_owned());
    Some(ActionAsks::Delete {
        thread,
        question,
        says: says.join("\n\n"),
        keep: choices.next()?,
        delete: choices.next()?,
        with_worktree: choices.next(),
    })
}
