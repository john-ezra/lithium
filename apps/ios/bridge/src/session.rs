//! The phone's one session with the machine it is paired with: started from what the phone kept of the pairing, tried
//! again while the machine cannot be reached, as the desktop app tries its own daemon, and read by Swift as one page,
//! ready to draw, each time it is told something changed.

use crate::actions::{self, Acting, ActionAsks, ActionSaid, ThreadAction};
use crate::conversation::{Conversation, Held};
use crate::message_box::untaken;
use crate::new_thread::{self, NewThread};
use crate::{Ink, ink};
use lithium_client::client::{Client, MachineState, Notice, Observer, Snapshot, StartFailed};
use lithium_client::connection_log::ConnectionLog;
use lithium_client::daemons::{self, Shown};
use lithium_client::down;
use lithium_client::family::Family;
use lithium_client::home::LastProject;
use lithium_client::link::{Disconnected, Outage};
use lithium_client::listing::{
    self, Beside, By, Listing, NEW_THREAD, NO_THREADS, PROJECTS, REMOVING, ReadHere, Row, SETTLED, UNTITLED,
};
use lithium_client::machine::{Machine, Roster, ThreadAt};
use lithium_client::new_thread::Carried;
use lithium_client::palette::Tone;
use lithium_client::phone::{PairedDaemon, logged, said, sentence};
use lithium_client::project_picker;
use lithium_client::reopen::Typed;
use lithium_client::review::Answers;
use lithium_client::standing::{Mark, ThreadStanding};
use lithium_client::thread_list::ThreadList;
use lithium_client::unsent::DraftOf;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

/// Between one try to start and the next, while the machine cannot be reached, as the desktop app waits for its daemon.
const AGAIN: Duration = Duration::from_secs(2);

/// For as long as the pages take a machine as they last knew it once its link drops, counted from when a page first
/// found it so or from when the app last came to the front. iOS holds an app still in the background, where its machine
/// ends a connection it hears nothing on, so nearly every return finds the link down and has it back within this.
const UNSAID: Duration = Duration::from_millis(500);

/// Told whenever what [`Session::page`] gives has changed, on a thread of the library's own.
#[uniffi::export(with_foreign)]
pub trait Listener: Send + Sync {
    fn changed(&self);
}

#[derive(uniffi::Object)]
pub struct Session {
    pub(crate) shared: Arc<Shared>,
}

pub(crate) struct Shared {
    /// The machine's name, as it gave it when the phone paired.
    pub(crate) name: String,
    state: Mutex<State>,
    /// Ends a wait between tries, where the app woke or let the session go.
    tried: Condvar,
    pub(crate) listener: Arc<dyn Listener>,
    /// What the user began of answers they have yet to send, by thread, for as long as the session lasts.
    pub(crate) answers: Answers,
    /// What became of the connection, for as long as the session lasts.
    log: ConnectionLog,
}

pub(crate) struct State {
    pub(crate) client: Option<Arc<Client>>,
    /// Why the last try to start did not, until one does.
    failed: Option<Disconnected>,
    /// Whether the Settled shelf is open.
    settled: bool,
    /// What the list does to its threads, and asks and says of it.
    pub(crate) acting: Acting,
    /// The app let the session go, so nothing more is tried.
    ended: bool,
    /// The app came back to the front since the last try.
    woke: bool,
    /// The app is in front, so what it shows is seen.
    front: bool,
    /// The conversations open, each opened from the one before it, of which the last is the one that shows.
    open: Vec<Arc<Held>>,
    /// The new thread's page, while it is open.
    new: Option<Arc<new_thread::Held>>,
    /// The machine the new thread would start on.
    new_on: Machine,
    /// What the conversation last shown ran on, which the next new thread starts on where its project says nothing else,
    /// as on the desktop.
    carried: Option<Carried>,
    /// The project a message last went to. A phone keeps nothing, so it is known only while the app runs.
    last: Option<LastProject>,
    /// Why the last message to a thread, or to start one, was not sent or not taken, while its user has yet to read it.
    untaken: HashMap<DraftOf, String>,
    /// Whether something sent was yet to be taken as the app was last told.
    sending: bool,
    /// Each machine whose link the log says is down, so that a link tried again and again is written once.
    logged_down: HashSet<Machine>,
    /// Each machine a page found with its link being brought back, or back and yet to list its threads again, and since
    /// when [`UNSAID`] counts.
    unsettled: HashMap<Machine, Instant>,
}

#[uniffi::export]
impl Session {
    /// Starts on a thread of its own, telling `listener` as it goes. `kept` is what [`crate::pair`] gave.
    #[uniffi::constructor]
    pub fn new(kept: String, listener: Arc<dyn Listener>) -> Arc<Self> {
        let paired = PairedDaemon::from_kept(&kept);
        let name = paired.as_ref().map_or_else(|_| String::new(), |paired| paired.name.clone());
        let state = State {
            client: None,
            failed: None,
            settled: false,
            acting: Acting::default(),
            ended: false,
            woke: false,
            front: false,
            open: Vec::new(),
            new: None,
            new_on: Machine::HERE,
            carried: None,
            last: None,
            untaken: HashMap::new(),
            sending: false,
            logged_down: HashSet::new(),
            unsettled: HashMap::new(),
        };
        let log = ConnectionLog::new({
            let listener = listener.clone();
            move || listener.changed()
        });
        let shared = Arc::new(Shared {
            name,
            state: Mutex::new(state),
            tried: Condvar::new(),
            listener,
            answers: Answers::default(),
            log: log.clone(),
        });
        match paired {
            Ok(paired) => {
                let starting = Arc::downgrade(&shared);
                std::thread::Builder::new()
                    .name("lithium-session".to_owned())
                    .spawn(move || start(&starting, &paired, &log))
                    .ok();
            }
            Err(reason) => shared.state().failed = Some(Disconnected { reason, outage: Outage::Refused }),
        }
        Arc::new(Self { shared })
    }

    /// The app is in front, maybe after the system held it still: what the page shows is brought up to date within
    /// moments, a machine that could not be reached is tried at once, with [`UNSAID`] to come back in before a page says
    /// so, and a conversation that shows is seen.
    pub fn woke(&self) {
        self.shared.log.note(logged::FRONT);
        let mut state = self.shared.state();
        (state.woke, state.front) = (true, true);
        if let Some(client) = &state.client {
            client.woke();
        }
        let now = Instant::now();
        state.unsettled.values_mut().for_each(|since| *since = now);
        let unsettled = !state.unsettled.is_empty();
        self.shared.tried.notify_all();
        drop(state);
        if unsettled {
            self.shared.say_later();
        }
        self.shared.visit();
    }

    /// The app is no longer in front, so a turn that ends has not been seen.
    pub fn left(&self) {
        self.shared.log.note(logged::BACKGROUND);
        self.shared.state().front = false;
    }

    /// What became of the connection to the machine since the app began, oldest first. The listener is told as it
    /// grows.
    pub fn log(&self) -> Vec<Logged> {
        self.shared.log.entries().into_iter().map(|entry| Logged { at: entry.at, said: entry.said }).collect()
    }

    /// Opens the conversation of a thread the list, or a card of another conversation, names, telling `listener` of
    /// every change. It is followed until the app lets go of what this gives.
    pub fn open(&self, thread: ThreadAt, listener: Arc<dyn Listener>) -> Arc<Conversation> {
        Conversation::open(self.shared.clone(), thread, listener)
    }

    /// Opens the new thread's page, telling `listener` of every change, until the app lets go of what this gives. What
    /// was typed there and not sent is there again, and otherwise it starts afresh.
    pub fn new_thread(&self, listener: Arc<dyn Listener>) -> Arc<NewThread> {
        NewThread::open(self.shared.clone(), listener)
    }

    /// Opens or shuts the Settled shelf.
    pub fn show_settled(&self, open: bool) {
        self.shared.state().settled = open;
        self.shared.listener.changed();
    }

    /// Whether something sent has yet to be taken by its machine. It is in the app's memory alone until then, so the app
    /// asks the system for time to finish as it leaves the front. The listener is told as this changes.
    pub fn sending(&self) -> bool {
        self.shared.client().is_some_and(|client| client.snapshot().sending())
    }

    pub fn page(&self) -> Page {
        let state = self.shared.state();
        let name = &self.shared.name;
        let mut page = Page {
            machine: name.clone(),
            connection: Connection::Linking { said: down::linking(Some(name)) },
            heading: PROJECTS.to_owned(),
            asking: None,
            down: Vec::new(),
            rows: Vec::new(),
            empty: Vec::new(),
            new_thread: None,
            asks: None,
            said: None,
            forget_asked: said::forget_asked(name),
            forget_says: said::forget_says(name),
            replace_says: said::replace_says(name),
        };
        let Some(client) = state.client.clone() else {
            if let Some(failed) = &state.failed {
                page.connection = Connection::down(failed, false);
            }
            return page;
        };
        let settled = state.settled;
        let (asks, acted) = (state.acting.asks(), state.acting.said());
        drop(state);
        let snapshot = client.snapshot();
        let machines = snapshot.machines();
        let roster = snapshot.roster();
        let unsaid = self.shared.unsaid(&snapshot);
        let mut removed = false;
        for state in &machines {
            let Some(down) = unsaid.down(state) else { continue };
            if state.machine == Machine::HERE {
                removed = down.outage == Outage::Removed;
                page.connection = Connection::down(down, state.updating);
            } else if roster.permits_link(state.machine) {
                let (word, tone) = down::word(state.machine, down.outage, state.updating, false);
                page.down.push(Said { text: format!("{} {word}", state.name), ink: ink(tone) });
            }
        }
        if matches!(page.connection, Connection::Linking { .. }) {
            page.connection = Connection::Up;
        }
        // The machine took the phone's access away, as its user does with a phone that was lost: nothing it said stays on
        // the phone's screen.
        if removed {
            page.down.clear();
            return page;
        }
        (page.asks, page.said) = (asks, acted);
        let (list, family) = (snapshot.list(), snapshot.family());
        let asking = listing::asking_said(listing::asking_besides(&list, &family, None));
        page.asking = asking.map(|text| Said { text, ink: ink(Tone::Warning) });
        let listed = Listing::Projects { here: None, read: ReadHere::default(), open: settled, by: By::Project };
        let rows = listing::ordered(&list, &family, snapshot.groups(&list), listed, Beside::default());
        page.empty = match () {
            () if list.projects.is_empty() => listing::empty_projects(snapshot.machines_listed().as_ref())
                .iter()
                .map(|&said| said.to_owned())
                .collect(),
            () if rows.is_empty() => vec![NO_THREADS.to_owned()],
            () => Vec::new(),
        };
        let starts = project_picker::any(&snapshot.pickable(daemons::Page::New(Machine::HERE)));
        page.new_thread = starts.then(|| NEW_THREAD.to_owned());
        page.rows = rows.iter().map(|row| ListRow::of(row, &snapshot, &list, &family, &roster, &unsaid)).collect();
        page
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.state().ended = true;
        self.shared.tried.notify_all();
    }
}

impl Shared {
    pub(crate) fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn client(&self) -> Option<Arc<Client>> {
        self.state().client.clone()
    }

    pub(crate) fn untaken(&self, of: DraftOf) -> Option<String> {
        self.state().untaken.get(&of).cloned()
    }

    /// Says over the message box why what was sent did not go, or no longer.
    pub(crate) fn tell_untaken(&self, of: DraftOf, why: Option<String>) {
        let mut state = self.state();
        match why {
            Some(why) => _ = state.untaken.insert(of, why),
            None => _ = state.untaken.remove(&of),
        }
        let open: Vec<Arc<Held>> = state.open.iter().filter(|open| DraftOf::Thread(open.at) == of).cloned().collect();
        let new = state.new.clone().filter(|_| of == DraftOf::New);
        drop(state);
        open.iter().for_each(|held| held.changed());
        new.iter().for_each(|held| held.changed());
    }

    /// A message goes from the page, whose project new threads start in from now on.
    pub(crate) fn sent_from(&self, page: daemons::Page, snapshot: &Snapshot) {
        if let Some(used) = snapshot.used_project(page) {
            self.state().last = Some(used);
        }
    }

    pub(crate) fn carried(&self) -> Option<Carried> {
        self.state().carried.clone()
    }

    pub(crate) fn last_project(&self) -> Option<LastProject> {
        self.state().last.clone()
    }

    pub(crate) fn new_on(&self) -> Machine {
        self.state().new_on
    }

    /// The new thread's page shows from now on, whatever conversation the app is still letting go of.
    pub(crate) fn opened_new(&self, held: Arc<new_thread::Held>) {
        let mut state = self.state();
        state.carry();
        state.acting.leave();
        state.new = Some(held);
        state.show();
    }

    /// The new thread's page shows no more, unless it was opened again since.
    pub(crate) fn left_new(&self, held: &Arc<new_thread::Held>) {
        let mut state = self.state();
        state.new = state.new.take().filter(|shown| !Arc::ptr_eq(shown, held));
    }

    /// The new thread is on `machine` from now on, which the library follows.
    pub(crate) fn turn_new(&self, machine: Machine) {
        let mut state = self.state();
        state.new_on = machine;
        state.show();
    }

    /// `held` shows from now on, over what showed before it.
    pub(crate) fn opened(&self, held: Arc<Held>) {
        let mut state = self.state();
        state.acting.leave();
        state.new = None;
        state.open.push(held);
        state.show();
    }

    /// `held` shows no more, and its thread is let go of unless another conversation open is of it too. What it showed
    /// over is seen again.
    pub(crate) fn closed(&self, held: &Arc<Held>) {
        let mut state = self.state();
        if state.new.is_none() && state.open.last().is_some_and(|shown| Arc::ptr_eq(shown, held)) {
            state.carry();
        }
        state.open.retain(|open| !Arc::ptr_eq(open, held));
        state.show();
        if let Some(client) = &state.client
            && !state.open.iter().any(|open| open.at == held.at)
        {
            client.release(held.at);
        }
        drop(state);
        self.visit();
    }

    /// The machines the pages take as they last knew them, of those the snapshot has unsettled: with a link that is down
    /// and being brought back, or back with its threads yet to be listed again. A page that finds one so starts
    /// [`UNSAID`] for it, and is told when that is over. What needs its user to act is never held back.
    pub(crate) fn unsaid(self: &Arc<Self>, snapshot: &Snapshot) -> Unsaid {
        let (list, now) = (snapshot.list(), Instant::now());
        let (mut held, mut began) = (Vec::new(), false);
        let mut state = self.state();
        for MachineState { machine, down, .. } in snapshot.machines() {
            let unsettled = match down {
                Some(down) => matches!(down.outage, Outage::Untried | Outage::Retrying),
                None => !list.activity_current(machine),
            };
            if !unsettled {
                state.unsettled.remove(&machine);
                continue;
            }
            let since = *state.unsettled.entry(machine).or_insert_with(|| {
                began = true;
                now
            });
            if now.duration_since(since) < UNSAID {
                held.push(machine);
            }
        }
        drop(state);
        if began {
            self.say_later();
        }
        Unsaid(held)
    }

    /// Has every page read again once [`UNSAID`] has passed, so that what was held back until then shows.
    fn say_later(self: &Arc<Self>) {
        let shared = Arc::downgrade(self);
        let later = move || {
            std::thread::sleep(UNSAID);
            let Some(shared) = shared.upgrade() else { return };
            let (open, new) = {
                let state = shared.state();
                (state.open.clone(), state.new.clone())
            };
            shared.listener.changed();
            open.iter().for_each(|held| held.changed());
            new.iter().for_each(|held| held.changed());
        };
        std::thread::Builder::new().name("lithium-unsaid".to_owned()).spawn(later).ok();
    }

    /// Writes a link's going down, once however often it is tried again, and its coming back, as each happens, whatever
    /// the pages hold back.
    fn log_link(&self, notice: &Notice) {
        let (machine, down) = match notice {
            Notice::Dropped { machine, .. } => (*machine, true),
            Notice::Reconnected(machine) => (*machine, false),
            _ => return,
        };
        let mut state = self.state();
        let name = match (machine, &state.client) {
            (Machine::HERE, _) | (_, None) => self.name.clone(),
            (machine, Some(client)) => client.snapshot().roster().name(machine),
        };
        let said = match down {
            true if !state.logged_down.insert(machine) => return,
            true => logged::link_down(&name),
            false => {
                state.logged_down.remove(&machine);
                logged::link_back(&name)
            }
        };
        drop(state);
        self.log.note(said);
    }

    /// The user sees the conversation that shows, where the app is in front.
    pub(crate) fn visit(&self) {
        let state = self.state();
        let shown = state.open.last().filter(|_| state.new.is_none()).cloned();
        let (Some(client), Some(shown), true) = (state.client.clone(), shown, state.front) else {
            return;
        };
        drop(state);
        shown.visit(&client);
    }
}

impl State {
    /// The conversation that shows is about to be left, and the next new thread starts on what it runs on.
    fn carry(&mut self) {
        if let (Some(client), Some(shown)) = (&self.client, self.open.last()) {
            self.carried = new_thread::carried(&client.snapshot(), shown.at);
        }
    }

    /// The library follows the page that shows and the conversations open.
    fn show(&self) {
        let Some(client) = &self.client else { return };
        let mut open = self.open.iter().map(|held| held.at);
        let shown = if self.new.is_some() { None } else { open.next_back() };
        let page = shown.map_or(daemons::Page::New(self.new_on), daemons::Page::Thread);
        client.show(Shown { page, panes: open.collect(), answering: Vec::new() });
    }
}

/// Tries to start until it does, or until nothing but pairing again can bring the machine back, or the app lets the
/// session go.
fn start(starting: &Weak<Shared>, paired: &PairedDaemon, log: &ConnectionLog) {
    // Why the last try did not start, which the log says once for as long as each try gives it.
    let mut logged_failed = None;
    loop {
        let told = Box::new(Told(starting.clone()));
        let started = Client::start_paired(paired.clone(), None, told, Typed::default(), log.clone());
        let Some(shared) = starting.upgrade() else { return };
        let mut state = shared.state();
        match started {
            Ok(client) => {
                state.client = Some(Arc::new(client));
                state.failed = None;
                drop(state);
                shared.listener.changed();
                return;
            }
            Err(StartFailed { reason, outage }) => {
                if logged_failed.as_ref() != Some(&reason) {
                    log.note(logged::not_started(&reason));
                    logged_failed = Some(reason.clone());
                }
                state.failed = Some(Disconnected { reason, outage });
                drop(state);
                shared.listener.changed();
                if matches!(outage, Outage::Newer | Outage::Refused | Outage::Removed) {
                    return;
                }
                let state = shared.state();
                let (mut state, _) = shared
                    .tried
                    .wait_timeout_while(state, AGAIN, |state| !state.woke && !state.ended)
                    .unwrap_or_else(PoisonError::into_inner);
                if state.ended {
                    return;
                }
                state.woke = false;
            }
        }
    }
}

/// Tells the app of what it shows: the list of anything that changes it, and each conversation open of what may change
/// that. Holds the session weakly, as the session holds the library that tells it.
struct Told(Weak<Shared>);

impl Observer for Told {
    fn notice(&self, notice: Notice) {
        let Some(shared) = self.0.upgrade() else { return };
        shared.log_link(&notice);
        if !matches!(notice, Notice::Thread(_) | Notice::Answered { .. }) {
            shared.listener.changed();
        }
        let (client, open, new) = {
            let state = shared.state();
            (state.client.clone(), state.open.clone(), state.new.clone())
        };
        let Some(client) = client else { return };
        shared.acted(&notice, &client);
        for (of, why) in untaken(&notice, &client) {
            shared.tell_untaken(of, Some(why));
        }
        match (&notice, new) {
            (_, Some(new)) => new.heard(&notice, &shared, &client),
            // Its page was left before it was made, so it is only listed.
            (Notice::Started(at), None) => client.release(*at),
            _ => {}
        }
        if !open.is_empty() {
            open.iter().for_each(|held| held.heard(&notice, &client));
            shared.visit();
        }
        let sending = client.snapshot().sending();
        if std::mem::replace(&mut shared.state().sending, sending) != sending {
            shared.listener.changed();
        }
    }
}

/// An entry of the connection log.
#[derive(uniffi::Record)]
pub struct Logged {
    /// When it happened, in milliseconds since the Unix epoch, which the app says in the phone's own time.
    pub at: u64,
    pub said: String,
}

/// What the phone shows of the machine it is paired with.
#[derive(uniffi::Record)]
pub struct Page {
    /// The machine's name.
    pub machine: String,
    pub connection: Connection,
    pub heading: String,
    /// How many threads ask, where any do.
    pub asking: Option<Said>,
    /// Each other machine of its group whose link is down, and how.
    pub down: Vec<Said>,
    pub rows: Vec<ListRow>,
    /// What the button that opens the new thread's page says, where there is a project to start one in.
    pub new_thread: Option<String>,
    /// What the list says in place of its rows where it has none: a line, and any under it.
    pub empty: Vec<String>,
    /// What the list asks before it acts on a thread.
    pub asks: Option<ActionAsks>,
    /// What came of the last it did to one.
    pub said: Option<ActionSaid>,
    /// Asked before the phone forgets the machine, while the machine still has it.
    pub forget_asked: String,
    pub forget_says: String,
    /// Said where a pairing link is opened while the machine still has the phone.
    pub replace_says: String,
}

/// How the phone's link to the machine stands.
#[derive(uniffi::Enum)]
pub enum Connection {
    /// Before the machine has first answered.
    Linking {
        said: String,
    },
    Up,
    /// It dropped and is being brought back, and no attempt has yet failed, so there is a word for it and no reason.
    Dropped {
        word: Said,
    },
    /// In a word, and in a sentence that says why and what brings it back, with the way out the page offers.
    Down {
        word: Said,
        said: String,
        /// Nothing but pairing again brings it back, so the phone forgets the pairing without asking first.
        over: bool,
        /// What the way out says: pairing again where the pairing is over, and forgetting the machine where not.
        leave: String,
    },
}

impl Connection {
    pub(crate) fn down(down: &Disconnected, updating: bool) -> Self {
        let (word, tone) = down::word(Machine::HERE, down.outage, updating, false);
        let word = Said { text: word.to_owned(), ink: ink(tone) };
        let Some(why) = why(down) else { return Self::Dropped { word } };
        let over = !down.outage.ends();
        Self::Down {
            word,
            said: sentence(why),
            over,
            leave: if over { said::PAIR_AGAIN } else { said::FORGET }.to_owned(),
        }
    }
}

/// The machines whose pages say nothing new of them yet: see [`Shared::unsaid`].
pub(crate) struct Unsaid(Vec<Machine>);

impl Unsaid {
    /// Why the machine's link is down, as a page says it.
    pub(crate) fn down<'a>(&self, state: &'a MachineState) -> Option<&'a Disconnected> {
        state.down.as_ref().filter(|_| !self.0.contains(&state.machine))
    }

    /// Whether the link is up, as a page takes it.
    pub(crate) fn up(&self, snapshot: &Snapshot, machine: Machine) -> bool {
        snapshot.up(machine) || self.0.contains(&machine)
    }

    /// Whether what the list has of the machine's threads is up to date, as a page takes it.
    pub(crate) fn current(&self, list: &ThreadList, machine: Machine) -> bool {
        list.activity_current(machine) || self.0.contains(&machine)
    }
}

/// Why the link is out of reach, once an attempt to reach its machine has ended. Until then the reason is only how the
/// last connection ended, as its links saw it, which is the same whoever ended it.
pub(crate) fn why(down: &Disconnected) -> Option<&str> {
    (down.outage != Outage::Untried).then_some(&down.reason)
}

/// Words, and the ink they are drawn in.
#[derive(uniffi::Record)]
pub struct Said {
    pub text: String,
    pub ink: Ink,
}

/// A row of the list, in the order the desktop app's projects column lists them. `id` tells the row from every other
/// for as long as it stays.
#[derive(uniffi::Enum)]
pub enum ListRow {
    /// A project, or a group of projects that are one, with the machines it is on where that is not only this one.
    Project { id: String, title: String, on: Option<String>, removing: Option<String> },
    /// `titled` false where it has no title yet and `title` says so; `project` where it is listed apart from its
    /// project, pinned or settled; `word` where the list says how it stands in a word too.
    Thread {
        id: String,
        title: String,
        titled: bool,
        unseen: bool,
        project: Option<String>,
        /// What [`Session::open`] opens.
        at: ThreadAt,
        mark: Mark,
        mark_ink: Ink,
        word: Option<Said>,
        /// What a swipe on the row does, where the thread takes it. The rest is [`Session::actions`].
        settling: Option<ThreadAction>,
    },
    /// The shelf of settled threads, which a tap opens or shuts.
    Settled { id: String, title: String, count: u32, open: bool },
}

impl ListRow {
    fn of(
        row: &Row,
        snapshot: &Snapshot,
        list: &ThreadList,
        family: &Family,
        roster: &Roster,
        unsaid: &Unsaid,
    ) -> Self {
        let id = row.spot().map(|spot| format!("{spot:?}")).unwrap_or_default();
        match row {
            Row::Draft { .. } | Row::Status(_) => unreachable!("the phone lists its threads by project with no drafts"),
            Row::Project(group) => {
                let removing = group.members().any(|(at, _)| snapshot.removing(at));
                Self::Project {
                    id,
                    title: group.title().to_owned(),
                    on: Some(group.placed(roster)).filter(|on| !on.is_empty()),
                    removing: removing.then(|| REMOVING.to_owned()),
                }
            }
            Row::Settled { count, open } => Self::Settled {
                id,
                title: SETTLED.to_owned(),
                count: u32::try_from(*count).unwrap_or(u32::MAX),
                open: *open,
            },
            Row::Thread { machine, thread, project } => {
                let activity = family.activity(list, ThreadAt::new(*machine, thread.id));
                let current = unsaid.current(list, *machine);
                let stands = ThreadStanding::listed(thread.state, thread.unseen, &activity, current, false);
                let mark = stands.marked(thread.unseen);
                let titled = !thread.title.trim().is_empty();
                let word = stands.said(true).then(|| Said { text: stands.word().to_owned(), ink: ink(stands.tone()) });
                Self::Thread {
                    id,
                    title: if titled { thread.title.clone() } else { UNTITLED.to_owned() },
                    titled,
                    unseen: thread.unseen,
                    project: project.map(str::to_owned),
                    at: ThreadAt::new(*machine, thread.id),
                    mark: mark.icon(),
                    mark_ink: ink(mark.tone()),
                    word,
                    settling: actions::settling(thread),
                }
            }
        }
    }
}
