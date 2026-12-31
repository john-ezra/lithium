//! The new thread's page: the new thread the library holds, placed where home places one until its user does, what the
//! page says around its message box, and the choosers of its project, its machine, its model with its options, and its
//! permissions. What they list, what a choice takes and what each starts at are the library's, in
//! `lithium_client::{home, project_picker, chooser}`, as in the desktop app.
//!
//! A phone starts threads only where projects already are, so it reads the page without what prepares a place for one:
//! worktrees, and giving a project to another machine.

use crate::conversation::{Away, away};
use crate::message_box::{Writer, Writes};
use crate::session::{Listener, Shared};
use lithium_client::chooser::{self, Chooser, Facts, Part, Row, Taken};
use lithium_client::client::{Client, Notice, PageFacts, Part as Moved, Snapshot};
use lithium_client::daemons::Page;
use lithium_client::home::{Headline, NewPage, Placing};
use lithium_client::keys::Command;
use lithium_client::listing::NEW_THREAD;
use lithium_client::machine::{FolderAt, Machine, ThreadAt};
use lithium_client::new_thread::{self, Carried};
use lithium_client::placement;
use lithium_client::project_picker::{self, Chosen, Key, ProjectPicker};
use lithium_client::unsent::DraftOf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(uniffi::Object)]
pub struct NewThread {
    shared: Arc<Shared>,
    held: Arc<Held>,
}

/// What is held of the page while it is open.
pub(crate) struct Held {
    listener: Arc<dyn Listener>,
    placing: Mutex<Placing>,
    /// The page opened afresh, and the snapshot may yet show the new thread that was there before.
    fresh: AtomicBool,
    /// The thread it became, which the app then shows in its place.
    started: Mutex<Option<ThreadAt>>,
}

#[uniffi::export]
impl NewThread {
    /// Its message box, which says what the page shows around it too, so that both are of one moment.
    pub fn writer(&self) -> Arc<Writer> {
        Writer::of(self.shared.clone(), Writes::New(self.held.clone()))
    }

    /// The thread it became, once its machine made it.
    pub fn started(&self) -> Option<ThreadAt> {
        *lock(&self.held.started)
    }

    /// Opens the chooser of `what`, where it can be chosen now. The page's listener is told as what it lists moves.
    pub fn choose(&self, what: Chooses) -> Option<Arc<Choosing>> {
        let client = self.shared.client()?;
        let snapshot = client.snapshot();
        let facts = facts(&snapshot);
        let command = what.command();
        let lists = if what == Chooses::Project {
            project_picker::available(&facts).then_some(Lists::Projects)?
        } else {
            let mut choosing = Chooser::default();
            if !chooser::available(&facts, command) || !choosing.open(&facts, &*snapshot, command, None) {
                return None;
            }
            if choosing.runs_on() {
                facts.run_on().into_iter().for_each(|at| client.ask_head(at.machine, at.folder));
            }
            for agent in choosing.agents() {
                client.refresh_models(choosing.on(), agent.clone());
            }
            Lists::RunsOn(Box::new(choosing))
        };
        Some(Arc::new(Choosing { shared: self.shared.clone(), lists: Mutex::new(lists) }))
    }
}

impl NewThread {
    pub(crate) fn open(shared: Arc<Shared>, listener: Arc<dyn Listener>) -> Arc<Self> {
        let client = shared.client();
        let fresh = client.as_ref().is_some_and(|client| empty(&client.snapshot()));
        let held = Arc::new(Held {
            listener,
            placing: Mutex::new(Placing::only_in_projects()),
            fresh: AtomicBool::new(fresh),
            started: Mutex::default(),
        });
        shared.opened_new(held.clone());
        if let Some(client) = client {
            if fresh {
                shared.tell_untaken(DraftOf::New, None);
                shared.turn_new(Machine::HERE);
                client.open_new_thread(new_thread::NewThread::with(None, shared.carried(), String::new()));
            }
            held.place(&shared, &client);
        }
        Arc::new(Self { shared, held })
    }
}

impl Drop for NewThread {
    /// What was typed and not sent stays, with where it would start and what was chosen for it, and so does a start under
    /// way, for the page opened next.
    fn drop(&mut self) {
        self.shared.left_new(&self.held);
    }
}

/// Whether the new thread holds nothing its user would miss.
fn empty(snapshot: &Snapshot) -> bool {
    !snapshot.new_thread().starting && snapshot.draft(DraftOf::New).is_empty()
}

impl Held {
    /// On the library's own thread, of everything it tells.
    pub(crate) fn heard(&self, notice: &Notice, shared: &Shared, client: &Client) {
        match notice {
            Notice::Started(at) => *lock(&self.started) = Some(*at),
            Notice::Changed(
                Moved::List | Moved::Machines | Moved::NewThread | Moved::Offers | Moved::Drafts | Moved::Group,
            ) => self.place(shared, client),
            Notice::Changed(Moved::Models | Moved::Git)
            | Notice::NotStarted { .. }
            | Notice::Dropped { .. }
            | Notice::Reconnected(_) => {}
            _ => return,
        }
        self.changed();
    }

    pub(crate) fn changed(&self) {
        self.listener.changed();
    }

    /// Whether the snapshot has the page as the app has it: the new thread that was there before is gone, and this one is
    /// on the machine it was last turned to.
    pub(crate) fn settled(&self, shared: &Shared, snapshot: &Snapshot) -> bool {
        !self.fresh.load(Ordering::Relaxed) && snapshot.new_thread().machine == shared.new_on()
    }

    /// Places the new thread where it is home's to.
    fn place(&self, shared: &Shared, client: &Client) {
        let snapshot = client.snapshot();
        // Placed by a snapshot from before the page was turned to where it is, it could be taken from there.
        let new = snapshot.new_thread();
        if new.machine != shared.new_on() || (self.fresh.load(Ordering::Relaxed) && !new.choices.folder.is_empty()) {
            return;
        }
        self.fresh.store(false, Ordering::Relaxed);
        let last = shared.last_project();
        let to = lock(&self.placing).place(&snapshot, shared.new_on(), last.as_ref(), false);
        if let Some((machine, folder)) = to {
            move_new(shared, client, machine, folder);
        }
    }

    /// What the page says around its message box.
    pub(crate) fn around(&self, snapshot: &Snapshot, mode: Option<&str>, shared: &Arc<Shared>) -> Starts {
        let new = snapshot.new_thread();
        let project = snapshot.new_project_title(new.machine);
        let unplaced = new.choices.folder.is_empty();
        let page = NewPage {
            starting: new.starting,
            worktree: new.choices.worktree,
            alone: false,
            unplaced,
            // Home may have placed it with the snapshot yet to show it there.
            awaiting: !lock(&self.placing).homing() || snapshot.unlisted(),
            project: project.as_deref(),
            pairing: None,
        };
        let headline = page.headline();
        let (asks, named) = headline.words();
        let row = placement::row(&facts(snapshot), mode).unwrap_or_default();
        let parts = |parts: Vec<placement::Part>| {
            let part = |part: placement::Part| Some(Opens { said: part.said, what: Chooses::of(part.opens)? });
            parts.into_iter().filter_map(part).collect()
        };
        let on = project.iter().cloned().chain((!unplaced).then(|| snapshot.roster().name(new.machine)));
        Starts {
            title: NEW_THREAD.to_owned(),
            on: on.collect::<Vec<_>>().join(" · "),
            asks: asks.to_owned(),
            project: named.map(str::to_owned),
            asks_after: if matches!(headline, Headline::BuildIn(_)) { "?" } else { "" }.to_owned(),
            chooses_project: page.chooses() == Some(Command::Project),
            left: parts(row.left),
            right: parts(row.right),
            away: away(snapshot, new.machine, &shared.unsaid(snapshot)),
        }
    }
}

/// What a phone reads of the new thread's page.
pub(crate) fn facts(snapshot: &Snapshot) -> PageFacts<'_> {
    snapshot.facts(page(snapshot)).without_preparing()
}

pub(crate) fn page(snapshot: &Snapshot) -> Page {
    Page::New(snapshot.new_thread().machine)
}

/// What the thread's next message would run on, for the new thread opened after it.
pub(crate) fn carried(snapshot: &Snapshot, at: ThreadAt) -> Option<Carried> {
    let facts = snapshot.facts(Page::Thread(at));
    facts.agent().map(|agent| Carried { agent, selection: facts.selection() })
}

fn move_new(shared: &Shared, client: &Client, machine: Machine, folder: String) {
    client.move_new(machine, folder);
    shared.turn_new(machine);
}

fn lock<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the new thread's page says around its message box: where the thread would start, and its permissions.
#[derive(Default, uniffi::Record)]
pub struct Starts {
    pub title: String,
    /// The project and the machine.
    pub on: String,
    /// What the page asks: these words, then the project's name where it names one, then what follows that.
    pub asks: String,
    pub project: Option<String>,
    pub asks_after: String,
    /// Whether a tap on what it asks chooses the project.
    pub chooses_project: bool,
    /// What stands under the box, at its left and at its right.
    pub left: Vec<Opens>,
    pub right: Vec<Opens>,
    /// How the link to its machine stands, as in a conversation.
    pub away: Option<Away>,
}

impl Starts {
    /// Nothing but the title.
    pub(crate) fn unsettled() -> Self {
        Self { title: NEW_THREAD.to_owned(), ..Self::default() }
    }
}

/// Words that say something of what a thread would start as, and what a tap on them chooses.
#[derive(uniffi::Record)]
pub struct Opens {
    pub said: String,
    pub what: Chooses,
}

/// What is chosen for a new thread.
#[derive(Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Chooses {
    Project,
    Machine,
    Model,
    Effort,
    Permissions,
}

impl Chooses {
    fn of(command: Command) -> Option<Self> {
        [Self::Project, Self::Machine, Self::Model, Self::Effort, Self::Permissions]
            .into_iter()
            .find(|what| what.command() == command)
    }

    fn command(self) -> Command {
        match self {
            Self::Project => Command::Project,
            Self::Machine => Command::Host,
            Self::Model => Command::Model,
            Self::Effort => Command::Effort,
            Self::Permissions => Command::Mode,
        }
    }
}

/// A chooser that shows. The app reads it again whenever the page's listener is told and as its user types.
#[derive(uniffi::Object)]
pub struct Choosing {
    shared: Arc<Shared>,
    lists: Mutex<Lists>,
}

enum Lists {
    Projects,
    RunsOn(Box<Chooser>),
}

/// What a chooser shows.
#[derive(uniffi::Record)]
pub struct Choices {
    pub title: String,
    /// What its empty field says, where what is typed finds among what it lists.
    pub finds: Option<String>,
    pub rows: Vec<ChoiceRow>,
}

/// A row of a chooser, top down.
#[derive(uniffi::Enum)]
pub enum ChoiceRow {
    Heading {
        said: String,
    },
    /// A heading under a heading, as an agent's name over its models.
    Under {
        said: String,
    },
    /// In place of choices.
    Said {
        said: String,
    },
    /// `id` tells the choice from every other for as long as it is listed, and [`Choosing::choose`] takes it. `beside` is
    /// the machine of a project, where that is said, and `chosen` whether it is in force now.
    Choice {
        id: String,
        name: String,
        description: String,
        beside: String,
        chosen: bool,
    },
}

#[uniffi::export]
impl Choosing {
    /// As it stands, with `typed` in its field.
    pub fn choices(&self, typed: String) -> Option<Choices> {
        let client = self.shared.client()?;
        let snapshot = client.snapshot();
        Some(match &mut *lock(&self.lists) {
            Lists::Projects => {
                let offered = snapshot.pickable(page(&snapshot));
                let row = |row: project_picker::Row| {
                    let (name, beside) = project_picker::named(row, &offered)?;
                    let (id, description) = (format!("{row:?}"), String::new());
                    Some(ChoiceRow::Choice { id, name, description, beside, chosen: false })
                };
                // A phone adds no project yet.
                let rows = project_picker::rows(&typed, &offered).into_iter();
                let mut rows: Vec<_> = rows.filter(|row| *row != project_picker::Row::Add).filter_map(row).collect();
                if rows.is_empty() {
                    rows.push(ChoiceRow::Said { said: project_picker::NONE_FOUND.to_owned() });
                }
                Choices { title: project_picker::TITLE.to_owned(), finds: Some(project_picker::ASKS.to_owned()), rows }
            }
            Lists::RunsOn(choosing) => {
                choosing.checkouts_moved(chooser::checkouts(&facts(&snapshot)));
                choosing.typed(&*snapshot, &typed);
                let row = |row: Row| match row {
                    Row::Heading(said) => ChoiceRow::Heading { said },
                    Row::Agent(said) => ChoiceRow::Under { said },
                    Row::Said(said) => ChoiceRow::Said { said },
                    Row::Choice(choice) => {
                        let (name, description) = choosing.named(&*snapshot, &choice);
                        let (id, chosen) = (format!("{choice:?}"), choosing.chosen(&*snapshot, &choice));
                        ChoiceRow::Choice { id, name, description, beside: String::new(), chosen }
                    }
                };
                Choices {
                    title: choosing.title(&*snapshot),
                    finds: choosing.searches().then(|| chooser::ASKS.to_owned()),
                    rows: choosing.rows(&*snapshot).into_iter().map(row).collect(),
                }
            }
        })
    }

    /// Takes the choice named `id`, where it is still listed. Whether the chooser is done with, as it is not where a model
    /// was chosen that is then asked how hard it reasons.
    pub fn choose(&self, id: String) -> bool {
        let Some(client) = self.shared.client() else { return true };
        let snapshot = client.snapshot();
        let facts = facts(&snapshot);
        match &mut *lock(&self.lists) {
            Lists::Projects => {
                let offered = snapshot.pickable(page(&snapshot));
                let mut rows = project_picker::rows("", &offered).into_iter();
                let Some(row) = rows.find(|row| format!("{row:?}") == id) else { return false };
                let mut picker = ProjectPicker::default();
                picker.point(row);
                if let Some(Chosen::MoveNew { machine, folder }) = picker.key(Key::Enter, "", &offered, &facts) {
                    move_new(&self.shared, &client, machine, folder);
                }
                true
            }
            Lists::RunsOn(choosing) => {
                let mut choices = choosing.choices(&*snapshot).into_iter();
                let Some(choice) = choices.find(|choice| format!("{choice:?}") == id) else { return false };
                choosing.point(choice);
                match choosing.choose(&*snapshot) {
                    Some(Taken::Took { agent, selection, part }) => client.apply_choice(None, agent, selection, part),
                    Some(Taken::Picked { agent, selection }) => {
                        client.apply_choice(None, agent, selection, Part::Model);
                        return false;
                    }
                    Some(Taken::Machine(to)) => {
                        let found = facts.run_on().into_iter().find(|at| at.machine == to);
                        if let Some(FolderAt { machine, folder }) = found {
                            move_new(&self.shared, &client, machine, folder);
                        }
                    }
                    Some(Taken::Defaults(..) | Taken::Add(_) | Taken::Worktree(_)) | None => {}
                }
                true
            }
        }
    }
}
