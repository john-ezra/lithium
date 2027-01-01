//! The agents a thread runs on. It is on one at a time, and each it has been on stays, so that the thread takes that
//! agent's conversation up again where it left it, and what the agent left running in the background goes on.

use super::{Record, fork};
use crate::account::{Account, LimitsFollower};
use crate::accounts::LaunchState;
use crate::agent::{self, Agent, Conversation, EndedFuture, Turn, TurnFailed, TurnFuture, TurnOpener, TurnStart};
use crate::thread::TurnRecord;
use lithium_protocol::{Limits, Selection, WaitingMessage};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Poll;

/// One of the daemon's agents, carrying on a thread's conversation. Making one starts no program.
pub(crate) struct Seated {
    pub(crate) agent: Box<dyn Agent>,
    pub(crate) account: Account,
    /// It takes the user's choice of what it runs on.
    pub(crate) chooses: bool,
}

impl Seated {
    /// Retain the thread's selection and identity without constructing a provider on a different login.
    pub(crate) fn removed(name: &'static str) -> Self {
        Self { agent: Box::new(Removed), account: Account::removed(name), chooses: true }
    }
}

struct Removed;

impl Agent for Removed {
    fn run_turn<'a>(&'a mut self, _: TurnStart<'a>, _: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async { Err(TurnFailed("Choose another agent to continue.".into())) })
    }
}

/// Makes the agent of a name to work in the folder given, which is its thread's; `None` where the daemon has none.
pub(crate) type Seating = Arc<dyn Fn(&str, Conversation, &Path) -> Option<Seated> + Send + Sync>;

/// What is asked of a thread's agents from outside the task that answers its messages.
pub(super) struct Attending {
    /// Whether the one the thread is on may run.
    pub(super) state: LaunchState,
    /// Shows the limits of the one the thread is on; `None` once the thread is deleted.
    limits: Option<LimitsFollower>,
    /// Of each, as [`Agent::ended`] gives it.
    ended: Vec<EndedFuture>,
}

/// Shared by the thread and the task that answers its messages.
#[derive(Clone)]
pub(super) struct Attendance(Arc<Mutex<Attending>>);

impl Attendance {
    pub(super) fn lock(&self) -> MutexGuard<'_, Attending> {
        self.0.lock().expect("the thread's agents are consistent")
    }

    /// For a deleted thread, which shows no limits.
    pub(super) fn leave(&self) {
        let limits = self.lock().limits.take();
        // Let go of outside the lock, as it waits for the account, which may be showing this thread its limits.
        drop(limits);
    }

    /// Only once every agent has been dropped. Whether nothing that any of them started still runs.
    pub(super) async fn ended(&self) -> bool {
        let ended = std::mem::take(&mut self.lock().ended);
        let ending: tokio::task::JoinSet<bool> = ended.into_iter().collect();
        ending.join_all().await.into_iter().all(|known| known)
    }
}

struct Seat {
    name: String,
    agent: Box<dyn Agent>,
    account: Account,
    state: LaunchState,
    chooses: bool,
    /// An agent that panicked as it waited to wake is not asked again until it has taken a turn.
    listening: bool,
    /// What the thread ran on as it left the agent.
    left: Option<Selection>,
}

/// Whose turn a message opens.
#[derive(Clone, Copy)]
pub(super) struct Wanted {
    /// `None` where the daemon no longer has the agent the message names.
    at: Option<usize>,
    /// The thread goes on with that agent, and does not come back after the turn.
    stays: bool,
}

pub(super) enum Heard {
    /// Whether one of the agents may run.
    Enabled,
    /// One began a turn of its own, for the reason it gives.
    Woke(Wanted, String),
}

/// `Ok` once whether an agent may run changes, or else the seat whose agent's [`agent::wake`] this is, with what it said.
type Waiting<'a> = Pin<Box<dyn Future<Output = Result<(), (usize, Option<String>)>> + Send + 'a>>;

pub(super) struct Seats {
    record: TurnRecord,
    seating: Seating,
    attendance: Attendance,
    seats: Vec<Seat>,
    /// The one the thread is on.
    on: usize,
    /// While another agent takes a turn that is its own to take, the one the thread comes back to, and what it ran on.
    back: Option<(usize, Option<Selection>)>,
}

impl Seats {
    /// With `seated` the agent the thread is on.
    pub(super) fn new(record: TurnRecord, seated: Seated, seating: Seating) -> (Self, Attendance) {
        let (id, name) = (record.id(), record.agent());
        let attending = Attending {
            state: seated.account.launch_state(),
            limits: Some(follow_limits(&record.0, &seated.account)),
            ended: vec![seated.agent.ended(id)],
        };
        let attendance = Attendance(Arc::new(Mutex::new(attending)));
        let seats = vec![Seat::new(name, seated)];
        (Self { record, seating, attendance: attendance.clone(), seats, on: 0, back: None }, attendance)
    }

    pub(super) fn agent(&mut self) -> &mut dyn Agent {
        self.seats[self.on].agent.as_mut()
    }

    pub(super) fn account(&self) -> Account {
        self.seats[self.on].account.clone()
    }

    pub(super) fn state(&self) -> &LaunchState {
        &self.seats[self.on].state
    }

    /// Whether a turn can go to it now. One the daemon no longer has is not waited for: its turn fails.
    pub(super) fn ready(&self, wanted: Wanted) -> bool {
        wanted.at.is_none_or(|at| self.seats[at].state.removed() || self.seats[at].state.enabled())
    }

    /// The agent the message names, or the one that delegated the tasks it tells the end of, or else the one the thread
    /// is on.
    pub(super) fn wanted(&mut self, message: &WaitingMessage) -> Wanted {
        if let Some(named) = &message.agent {
            return Wanted { at: self.seat(named), stays: true };
        }
        // A task result cannot choose another login for a thread whose entry was removed.
        if self.state().removed() {
            return Wanted { at: Some(self.on), stays: false };
        }
        let delegated = self.record.delegated_on(message.id).and_then(|agent| self.seat(&agent));
        let at = delegated.filter(|at| self.seats[*at].state.enabled()).unwrap_or(self.on);
        Wanted { at: Some(at), stays: false }
    }

    /// Of a turn that goes on where the daemon stopped in it.
    pub(super) fn seated_on(&self) -> Wanted {
        Wanted { at: Some(self.on), stays: false }
    }

    fn seat(&mut self, name: &str) -> Option<usize> {
        if let Some(at) = self.seats.iter().position(|seat| seat.name == name) {
            return Some(at);
        }
        let seated = self.seated(name, self.record.conversation(name))?;
        self.attendance.lock().ended.push(seated.agent.ended(self.record.id()));
        self.seats.push(Seat::new(name.to_owned(), seated));
        Some(self.seats.len() - 1)
    }

    fn seated(&self, name: &str, conversation: Conversation) -> Option<Seated> {
        (self.seating)(name, conversation, Path::new(&self.record.0.folder()))
    }

    /// The thread's folder is elsewhere now: each agent is made again to work there, taking up what it kept of the
    /// conversation, as a daemon newly started would make it. Only between turns.
    pub(super) fn work_elsewhere(&mut self) {
        for at in 0..self.seats.len() {
            let name = self.seats[at].name.clone();
            let Some(seated) = self.seated(&name, self.record.conversation(&name)) else { continue };
            self.attendance.lock().ended.push(seated.agent.ended(self.record.id()));
            let seat = &mut self.seats[at];
            (seat.agent, seat.listening) = (seated.agent, true);
        }
    }

    /// Dropped, it loses nothing. While the daemon `works`, each agent that may run is asked whether it woke.
    pub(super) async fn heard(&mut self, works: bool) -> Heard {
        loop {
            let mut waiting: Vec<Waiting<'_>> = Vec::with_capacity(2 * self.seats.len());
            let listens = works && !self.state().removed();
            for (at, Seat { agent, state, listening, .. }) in self.seats.iter_mut().enumerate() {
                let asked = listens && *listening && state.enabled();
                waiting.push(Box::pin(async move {
                    match state.changed().await {
                        Ok(()) => Ok(()),
                        Err(_) => std::future::pending().await,
                    }
                }));
                if asked {
                    waiting.push(Box::pin(async move { Err((at, agent::wake(agent.as_mut()).await)) }));
                }
            }
            let first = std::future::poll_fn(|context| {
                let ready = waiting.iter_mut().find_map(|waiting| match waiting.as_mut().poll(context) {
                    Poll::Ready(heard) => Some(heard),
                    Poll::Pending => None,
                });
                ready.map_or(Poll::Pending, Poll::Ready)
            });
            let heard = first.await;
            drop(waiting);
            match heard {
                Ok(()) => return Heard::Enabled,
                Err((at, Some(why))) => return Heard::Woke(Wanted { at: Some(at), stays: false }, why),
                Err((at, None)) => self.seats[at].listening = false,
            }
        }
    }

    /// Puts the thread on the agent wanted for the turn about to begin. The error is why that cannot be; `Ok(false)`
    /// once the store has closed.
    pub(super) fn go_on(&mut self, wanted: Wanted, opening: &TurnOpener) -> Result<bool, String> {
        let at = wanted.at.ok_or("This daemon no longer has the provider this message was for.")?;
        self.seats[at].state.require()?;
        if at == self.on {
            self.back = self.back.take().filter(|_| !wanted.stays);
            return Ok(true);
        }
        let held = self.record.selection();
        self.seats[self.on].left.clone_from(&held);
        if wanted.stays {
            self.back = None;
            self.agent().rest();
        } else if self.back.is_none() {
            self.back = Some((self.on, held.clone()));
        }
        let named = match opening {
            TurnOpener::Message(message) if wanted.stays => message.selection.clone(),
            _ => None,
        };
        let selection = named.unwrap_or_else(|| {
            let (held, left) = (held.unwrap_or_default(), self.seats[at].left.clone().unwrap_or_default());
            Selection { mode: held.mode, plan: held.plan, ..left }
        });
        Ok(self.move_to(at, Some(selection)))
    }

    /// Once the turn has ended. False once the store has closed.
    pub(super) fn come_back(&mut self) -> bool {
        self.seats[self.on].listening = true;
        let Some((at, selection)) = self.back.take() else { return true };
        self.agent().rest();
        self.move_to(at, selection)
    }

    fn move_to(&mut self, at: usize, selection: Option<Selection>) -> bool {
        let seat = &self.seats[at];
        let selection = selection.filter(|_| seat.chooses);
        // Before the switch is told, since whoever hears of it may ask at once whether the agent may run.
        self.attendance.lock().state = seat.state.clone();
        if !self.record.switch(&seat.name, selection, seat.agent.rewinds(), seat.account.limits()) {
            return false;
        }
        self.on = at;
        let limits = follow_limits(&self.record.0, &seat.account);
        let mut attending = self.attendance.lock();
        // A thread deleted meanwhile follows none. Either is let go of outside the lock, as in [`Attendance::leave`].
        let unused = match attending.limits.is_some() {
            true => attending.limits.replace(limits),
            false => Some(limits),
        };
        drop(attending);
        drop(unused);
        true
    }

    /// For a fork about to take its first turn of its own: its agent, made again to carry on from where the thread it
    /// was forked from stands now. False for no fork, and once that thread is gone or no longer has the turn forked at.
    pub(super) fn refork(&mut self) -> bool {
        let seat = &mut self.seats[self.on];
        let Some(conversation) = fork::conversation(&self.record.0, &seat.name) else { return false };
        let Some(seated) = (self.seating)(&seat.name, conversation, Path::new(&self.record.0.folder())) else {
            return false;
        };
        seat.agent = seated.agent;
        true
    }
}

impl Seat {
    fn new(name: String, Seated { agent, account, chooses }: Seated) -> Self {
        Self { name, agent, state: account.launch_state(), account, chooses, listening: true, left: None }
    }
}

/// Not recorded in the thread's file: limits are the account's, which the daemon does not keep.
fn follow_limits(record: &Arc<Record>, account: &Account) -> LimitsFollower {
    let record = record.clone();
    account.follow(move |limits: &Limits| record.peek().log.show_limits(limits.clone()))
}
