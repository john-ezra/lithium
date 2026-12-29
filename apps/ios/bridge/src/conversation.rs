//! One conversation the phone shows: its thread followed while the app holds this, and given to Swift as the edits that
//! bring the rows it draws up to date, with what stands around them, each time it is told something changed. The rows
//! are the library's, in `lithium_client::conversation::rows`; what is here is following the thread, by the library's
//! calls, and marking it read as the user sees it.

use crate::session::{Listener, Said, Shared};
use crate::{Ink, ink};
use lithium_client::agents::{listed_title, thread_title};
use lithium_client::client::{Client, Notice, OfThread, Outcome, Part, Snapshot, Ticket};
use lithium_client::conversation::activity::{self, Seen};
use lithium_client::conversation::rows::{Edit, RowId, Rows};
use lithium_client::conversation::steps;
use lithium_client::conversation::words::{elapsed, one_line};
use lithium_client::daemons::NotReopened;
use lithium_client::data::{Thread, ThreadState, ToolCalls};
use lithium_client::down;
use lithium_client::history::Visited;
use lithium_client::link::Outage;
use lithium_client::listing::{NEW_THREAD, UNTITLED};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::phone::{said, sentence};
use lithium_client::response::Response;
use lithium_client::review::{self, Answers, PRIVATE_REQUEST, Review};
use lithium_client::settings::{self, Kept, StoredToolCalls};
use lithium_client::standing::{Mark, ThreadStanding};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(uniffi::Object)]
pub struct Conversation {
    shared: Arc<Shared>,
    held: Arc<Held>,
}

/// What is held of a conversation while it is open.
pub(crate) struct Held {
    pub(crate) at: ThreadAt,
    listener: Arc<dyn Listener>,
    state: Mutex<State>,
}

struct State {
    rows: Rows,
    /// Of the asking that opens the thread, until it is answered.
    opening: Option<Ticket>,
    /// Why the thread shows no more, once its machine no longer has it or would not open it.
    closed: Option<String>,
    visited: Visited,
}

#[uniffi::export]
impl Conversation {
    /// What brings what Swift was given before up to the thread as it stands. Each call's edits follow the last's, so
    /// the app calls it from one place at a time, away from the thread it draws on.
    pub fn update(&self) -> Update {
        let (at, now) = (self.held.at, now());
        let mut state = self.held.state();
        let Some(client) = self.shared.client() else { return Update::of(state.rows.clear(), Around::default(), None) };
        let snapshot = client.snapshot();
        let removed = snapshot.machines().iter().any(|state| {
            state.machine == Machine::HERE && state.down.as_ref().is_some_and(|down| down.outage == Outage::Removed)
        });
        // The machine took the phone's access away: nothing it said stays on the phone's screen.
        if removed {
            return Update::of(state.rows.clear(), Around::default(), None);
        }
        let mut around = Around::of(&snapshot, at, &self.shared.name);
        if let Some(why) = &state.closed {
            around.said = Some(why.clone());
            return Update::of(state.rows.clear(), around, None);
        }
        let Some(of) = snapshot.thread(at) else {
            around.said = around.away.is_none().then(|| said::OPENING.to_owned());
            around.opening = around.said.is_some();
            return Update::of(state.rows.clear(), around, None);
        };
        let visibility = tool_calls(&snapshot);
        state.rows.set_visibility(visibility);
        let edits = snapshot.follow_rows(at, &mut state.rows, now).unwrap_or_default();
        let thread = of.thread();
        if state.rows.is_empty() {
            around.said = Some(said::NOTHING_SAID.to_owned());
        }
        around.asks = asks(&snapshot, at, &thread);
        let counts = around.act(&of, visibility, now) || thread.tasks.iter().any(|task| task.ended.is_none());
        // What counts seconds says the next one as it comes.
        let since = thread.running_turn.and_then(|turn| thread.items.iter().rfind(|item| item.id == turn)?.started);
        let into = since.map_or(0, |since| now.saturating_sub(since) % 1000);
        Update::of(edits, around, counts.then(|| u32::try_from(1000 - into).unwrap_or(1000)))
    }

    /// The reader opens or shuts what a row opens.
    pub fn toggle(&self, row: RowId) {
        self.held.state().rows.toggle(row);
        self.held.listener.changed();
    }
}

impl Conversation {
    pub(crate) fn open(shared: Arc<Shared>, at: ThreadAt, listener: Arc<dyn Listener>) -> Arc<Self> {
        let state =
            State { rows: Rows::new(ToolCalls::default()), opening: None, closed: None, visited: Visited::default() };
        let held = Arc::new(Held { at, listener, state: Mutex::new(state) });
        if let Some(client) = shared.client() {
            held.ask(&client);
        }
        shared.opened(held.clone());
        shared.visit();
        Arc::new(Self { shared, held })
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.shared.closed(&self.held);
    }
}

impl Held {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks its machine for the thread. The answer waits for the ticket to be held, as it comes under the same lock.
    fn ask(&self, client: &Client) {
        let mut state = self.state();
        state.opening = Some(client.open(self.at));
    }

    /// On the library's own thread, of everything it tells.
    pub(crate) fn heard(&self, notice: &Notice, client: &Client) {
        let moved = match notice {
            Notice::Answered { ticket, outcome, last } => {
                let mut state = self.state();
                if state.opening != Some(*ticket) {
                    return;
                }
                if *last {
                    state.opening = None;
                }
                // Out of reach, it is asked for again as the link comes back.
                if let Outcome::Response(Response::Refused(reason)) = outcome {
                    state.closed = Some(sentence(reason));
                }
                true
            }
            Notice::Reconnected(machine) if *machine == self.at.machine => {
                if client.snapshot().thread(self.at).is_none() && self.state().closed.is_none() {
                    self.ask(client);
                }
                true
            }
            Notice::Gone { at, .. } if *at == self.at => {
                self.state().closed = Some(said::DELETED.to_owned());
                true
            }
            Notice::NotReopened { at, why, .. } if *at == self.at => {
                self.state().closed = Some(match why {
                    NotReopened::Refused(reason) => sentence(reason),
                    NotReopened::Another(_) => said::NO_LONGER_HAS.to_owned(),
                });
                true
            }
            // Of a thread under it as well, whose asking shows here.
            Notice::Thread(_) | Notice::Reopened(_) | Notice::Dropped { .. } | Notice::Reconnected(_) => true,
            Notice::Changed(part) => matches!(part, Part::Machines | Part::Group | Part::List | Part::Models),
            _ => false,
        };
        if moved {
            self.listener.changed();
        }
    }

    /// The user sees the conversation: a turn of it that ended since is marked seen.
    pub(crate) fn visit(&self, client: &Client) {
        let Some(of) = client.snapshot().thread(self.at).filter(|of| of.follows()) else { return };
        let thread = of.thread();
        self.state().visited.visit(thread.ended, thread.unseen(), |turn| {
            client.mark_seen(self.at, turn);
            true
        });
    }
}

/// What brings the page up to date.
#[derive(uniffi::Record)]
pub struct Update {
    /// Taken in order.
    pub edits: Vec<Edit>,
    pub around: Around,
    /// In how many milliseconds what it says changes with nothing told, as a time that counts does.
    pub again: Option<u32>,
}

impl Update {
    fn of(edits: Vec<Edit>, around: Around, again: Option<u32>) -> Self {
        Self { edits, around, again }
    }
}

/// What a conversation's page says around its rows.
#[derive(Default, uniffi::Record)]
pub struct Around {
    pub title: String,
    /// False where the thread has no title yet, and `title` says so.
    pub titled: bool,
    /// The thread's project and its machine.
    pub on: String,
    pub stands: Option<Standing>,
    /// How the link to its machine stands, where that is another than the phone is paired with and it is down.
    pub away: Option<Away>,
    /// In place of its rows where it has none.
    pub said: Option<String>,
    /// Its thread is on its way.
    pub opening: bool,
    pub activity: Option<Doing>,
    pub asks: Option<Asks>,
}

/// How the thread stands, by a mark and in a word.
#[derive(uniffi::Record)]
pub struct Standing {
    pub mark: Mark,
    pub ink: Ink,
    pub word: String,
}

/// A machine that is out of reach, in a word and in a sentence.
#[derive(uniffi::Record)]
pub struct Away {
    pub word: Said,
    pub said: String,
}

/// What the agent is doing.
#[derive(uniffi::Record)]
pub struct Doing {
    pub mark: Mark,
    pub ink: Ink,
    pub said: String,
    /// How long the turn has run, or empty.
    pub time: String,
    /// The opening of what it last thought or said, where the group's preference hides its work.
    pub preview: String,
}

/// What waits for an answer.
#[derive(uniffi::Record)]
pub struct Asks {
    pub said: String,
    pub how: String,
}

impl Around {
    fn of(snapshot: &Snapshot, at: ThreadAt, paired: &str) -> Self {
        let list = snapshot.list();
        let listed = list.threads.get(&at);
        let held = snapshot.thread(at).map(|of| of.thread());
        let title = match &held {
            Some(thread) => thread_title(thread),
            None => listed.map(|thread| listed_title(thread).to_owned()).unwrap_or_default(),
        };
        let (title, titled) = match one_line(&title) {
            title if title.is_empty() && held.as_ref().is_some_and(|thread| thread.items.is_empty()) => {
                (NEW_THREAD.to_owned(), false)
            }
            title if title.is_empty() => (UNTITLED.to_owned(), false),
            title => (title, true),
        };
        let project = held.map(|thread| thread.project).or(listed.map(|thread| thread.project));
        let project = project.filter(|_| !snapshot.without_project(at)).and_then(|project| {
            let key = snapshot.key_of(ProjectAt::new(at.machine, project));
            let group = snapshot.groups(&list).into_iter().find(|group| group.key == key)?;
            Some(group.title().to_owned())
        });
        let machine = match at.machine {
            Machine::HERE => paired.to_owned(),
            machine => snapshot.roster().name(machine),
        };
        let on = [project, Some(machine)].into_iter().flatten().filter(|on| !on.is_empty());
        let stands = listed.map(|thread| {
            let activity = snapshot.family().activity(&list, at);
            ThreadStanding::listed(thread, &activity, list.activity_current(at.machine), false)
        });
        let stands = stands.filter(|stands| *stands != ThreadStanding::In(ThreadState::Idle));
        Self {
            title,
            titled,
            on: on.collect::<Vec<_>>().join(" · "),
            stands: stands.map(|stands| Standing {
                mark: stands.icon(),
                ink: ink(stands.tone()),
                word: stands.word().to_owned(),
            }),
            away: away(snapshot, at.machine),
            ..Self::default()
        }
    }

    /// Says what the agent is doing, as the desktop app's line does, and whether that counts the time.
    fn act(&mut self, of: &OfThread, visibility: ToolCalls, now: u64) -> bool {
        let thread = of.thread();
        let left_out = steps::left_out_by(&thread, visibility);
        let seen = Seen {
            reachable: of.follows(),
            submitting_compaction: of.submitting_compaction(),
            visibility,
            left_out: &left_out,
        };
        let Some(doing) = activity::now(&thread, &seen) else { return false };
        self.activity = Some(Doing {
            mark: doing.stands.icon(),
            ink: ink(doing.stands.tone()),
            said: doing.said.unwrap_or_default(),
            time: doing.since.map(|since| elapsed(now.saturating_sub(since))).unwrap_or_default(),
            preview: doing.preview.map(|preview| one_line(&preview)).unwrap_or_default(),
        });
        doing.since.is_some()
    }
}

fn away(snapshot: &Snapshot, machine: Machine) -> Option<Away> {
    let machines = snapshot.machines();
    let state = machines.iter().find(|state| state.machine == machine && machine != Machine::HERE)?;
    let down = state.down.as_ref()?;
    let (word, tone) = down::word(machine, down.outage, state.updating, false);
    let said = down::apart(&state.name, down.outage).unwrap_or_else(|| down.reason.clone());
    Some(Away { word: Said { text: format!("{} {word}", state.name), ink: ink(tone) }, said: sentence(&said) })
}

/// What asks in the thread, or in a task under it, as the desktop app's line over the message box says it.
fn asks(snapshot: &Snapshot, at: ThreadAt, thread: &Thread) -> Option<Asks> {
    let children = snapshot.delegated(at).into_iter().filter_map(|id| {
        let child = snapshot.thread(ThreadAt::new(at.machine, id))?;
        child.follows().then(|| child.thread())
    });
    let (delegated, private) = review::delegated(children);
    let mut review = Review::new(at.machine, Answers::default());
    review.set_delegated(delegated, private);
    review.follow(thread, "");
    let said = match (review.asking(), review.private(thread)) {
        (Some(asking), _) => review.summary(asking, one_line),
        (None, Some((_, _, title))) => format!("{PRIVATE_REQUEST} · {}", one_line(title)),
        (None, None) => return None,
    };
    Some(Asks { said, how: said::ANSWER_ELSEWHERE.to_owned() })
}

/// Which of the agent's work a conversation shows: the group's preference, as a phone keeps none of its own.
fn tool_calls(snapshot: &Snapshot) -> ToolCalls {
    let listed = snapshot.machines_listed();
    let group = listed.as_ref().and_then(|group| group.preferences.as_deref());
    let in_force = settings::in_force(group, &Kept::kept_nowhere(), &StoredToolCalls::kept_nowhere());
    in_force.tool_calls.unwrap_or_default()
}

/// Milliseconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}
