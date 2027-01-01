//! The scheduled tasks of one machine as every app lists them: which is chosen, what its keys do, what each act is
//! called where it fails, and how a task's schedule, next run and last run are put in words. A deletion is asked
//! first, by each app in its own way, with [`delete_question`] and [`DELETE_CHOICES`].

use super::ScheduledTasks;
use super::form::{Form, FormKey, Offered, Typed};
use crate::data::{ProjectId, RunStatus, Schedule, ScheduleAct, ScheduleId, ScheduledTask};
use crate::keys::{Hint, Press};
use crate::link::DROPPED;
use crate::machine::Machine;
use crate::palette::Tone;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use std::collections::HashMap;
use std::hash::Hash;

const KEYS: &[Hint] = &[
    Hint::control("n", "new task"),
    Hint::control("r", "run now"),
    Hint::control("p", "pause"),
    Hint::control("d", "delete"),
    Hint::own("esc", "back"),
    Hint::own("↑↓", "choose"),
];
const PAUSED_KEYS: &[Hint] = &[
    Hint::control("n", "new task"),
    Hint::control("r", "run now"),
    Hint::control("p", "resume"),
    Hint::control("d", "delete"),
    Hint::own("esc", "back"),
    Hint::own("↑↓", "choose"),
];
const EMPTY_KEYS: &[Hint] = &[Hint::control("n", "new task"), Hint::own("esc", "back")];

/// The buttons of a deletion asked first, the safe one first.
pub const DELETE_CHOICES: [&str; 2] = ["Keep", "Delete"];

pub(super) const WHEN_FORMAT: &str = "%Y-%m-%d %H:%M";

/// What a key asks of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chosen {
    /// Sent to the machine's daemon, and told to [`Tasks::sent`] with the ticket it went under.
    Act(ScheduleAct),
    /// Back to Settings, where the list is shown from.
    Back,
    /// The task is deleted only once the user says so, asked as [`delete_question`] says.
    Delete(ScheduledTask),
    /// A form is up, its text fields to hold what is typed here.
    Begun(Typed),
    /// The form is put away.
    Ended,
}

/// The list, and the form a new task is made in, known by the ticket `T` each act went under.
pub struct Tasks<T> {
    /// As last listed. `None` until the daemon has told them.
    listing: Option<ScheduledTasks>,
    zone: TimeZone,
    cursor: usize,
    form: Option<Form<T>>,
    said: Option<String>,
    /// What each act sent is called where it fails.
    asked: HashMap<T, &'static str>,
    /// Whose daemon's tasks show.
    on: Machine,
}

impl<T> Default for Tasks<T> {
    fn default() -> Self {
        Self {
            listing: None,
            zone: TimeZone::UTC,
            cursor: 0,
            form: None,
            said: None,
            asked: HashMap::new(),
            on: Machine::HERE,
        }
    }
}

impl<T: Copy + Eq + Hash> Tasks<T> {
    pub fn on(&self) -> Machine {
        self.on
    }

    /// Shows `on`'s tasks, as `held` has them, where it showed another machine's.
    pub fn show_on(&mut self, on: Machine, held: Option<&ScheduledTasks>) {
        if self.on == on {
            return;
        }
        self.on = on;
        match held {
            Some(listing) => self.listed(listing.clone()),
            None => self.forget(),
        }
    }

    pub fn forget(&mut self) {
        self.listing = None;
        self.cursor = 0;
        self.said = None;
        self.form = None;
    }

    /// Put away: the form goes, and what was said.
    pub fn hide(&mut self) {
        self.form = None;
        self.said = None;
    }

    /// Lists what `held` holds, where it differs from what was last listed. Whether it did.
    pub fn refresh(&mut self, held: Option<&ScheduledTasks>) -> bool {
        let Some(held) = held.filter(|held| self.listing.as_ref() != Some(*held)) else { return false };
        self.listed(held.clone());
        true
    }

    /// The task chosen stays chosen wherever it moved, and a form is left as it is. A time typed is read in the zone the
    /// daemon's clock keeps, whatever the app's, so that the task runs when the user meant.
    fn listed(&mut self, listing: ScheduledTasks) {
        let chosen = self.tasks().get(self.cursor).map(|task| task.id);
        let tasks = &listing.tasks;
        self.cursor = chosen.and_then(|id| tasks.iter().position(|task| task.id == id)).unwrap_or(self.cursor);
        self.cursor = self.cursor.min(tasks.len().saturating_sub(1));
        self.zone = TimeZone::get(&listing.time_zone).unwrap_or(TimeZone::UTC);
        self.listing = Some(listing);
    }

    pub fn listing(&self) -> Option<&ScheduledTasks> {
        self.listing.as_ref()
    }

    pub fn tasks(&self) -> &[ScheduledTask] {
        self.listing.as_ref().map_or(&[], |listing| &listing.tasks)
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn chosen(&self) -> Option<&ScheduledTask> {
        self.tasks().get(self.cursor)
    }

    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }

    pub fn form(&self) -> Option<&Form<T>> {
        self.form.as_ref()
    }

    /// What it says under the list, a refusal, until the next key.
    pub fn said(&self) -> Option<&str> {
        self.said.as_deref()
    }

    pub fn say(&mut self, said: String) {
        self.said = Some(said);
    }

    /// The task pointed at is chosen. Not while a form is up.
    pub fn point(&mut self, at: usize) {
        if self.form.is_none() && at < self.tasks().len() {
            self.cursor = at;
        }
    }

    /// A field of the form pointed at, as [`Form::point`] has it.
    pub fn form_mut(&mut self) -> Option<&mut Form<T>> {
        self.form.as_mut()
    }

    /// What the press asks, `None` where nothing of the app's: `offered` is what the machine has for a
    /// task, and `here` is the project of the page shown, which a new task starts in. `typed` reads what the form's text fields hold, only as
    /// it is saved. `now` is milliseconds since the Unix epoch.
    pub fn key(
        &mut self,
        press: &Press,
        offered: &Offered,
        here: Option<ProjectId>,
        now: u64,
        reachable: bool,
        typed: impl FnOnce() -> Typed,
    ) -> Option<Chosen> {
        if let Some(form) = &mut self.form {
            let key = form.key(press, offered)?;
            self.said = None;
            return match key {
                FormKey::Cancel => {
                    self.form = None;
                    Some(Chosen::Ended)
                }
                FormKey::Took => None,
                FormKey::Save => match form.drafted(&typed(), offered, &self.zone, now) {
                    Ok(task) => self.act(ScheduleAct::Add { task }, reachable),
                    Err(why) => {
                        self.said = Some(why);
                        None
                    }
                },
            };
        }
        self.said = None;
        let last = self.tasks().len().saturating_sub(1);
        let chosen = self.chosen().cloned();
        match () {
            () if press.matches("up") => self.cursor = self.cursor.saturating_sub(1),
            () if press.matches("down") => self.cursor = (self.cursor + 1).min(last),
            () if press.matches("escape") => return Some(Chosen::Back),
            () if press.matches("n") => match Form::begin(offered, here, now, &self.zone) {
                Some((form, typed)) => {
                    self.form = Some(form);
                    return Some(Chosen::Begun(typed));
                }
                None => self.said = Some("A task runs in a project: add one in the list first.".to_owned()),
            },
            () if press.matches("r") => return self.act(ScheduleAct::RunNow { task: chosen?.id }, reachable),
            () if press.matches("p") => {
                let task = chosen?;
                return self.act(ScheduleAct::Enable { task: task.id, enabled: !task.enabled }, reachable);
            }
            () if press.matches("d") => return Some(Chosen::Delete(chosen?)),
            () => {}
        }
        None
    }

    /// The deletion the user said yes to.
    pub fn delete(&mut self, task: ScheduleId, reachable: bool) -> Option<Chosen> {
        self.act(ScheduleAct::Delete { task }, reachable)
    }

    fn act(&mut self, act: ScheduleAct, reachable: bool) -> Option<Chosen> {
        if !reachable {
            self.said = Some(format!("{}, as the daemon could not be reached.", not_done(&act)));
            return None;
        }
        Some(Chosen::Act(act))
    }

    /// The act went under `ticket`, or `None` where the daemon could not be sent it.
    pub fn sent(&mut self, act: &ScheduleAct, ticket: Option<T>) {
        let what = not_done(act);
        let Some(ticket) = ticket else {
            self.said = Some(format!("{what}, as the daemon could not be reached."));
            return;
        };
        self.asked.insert(ticket, what);
        if let Some(form) = self.form.as_mut().filter(|_| matches!(act, ScheduleAct::Add { .. })) {
            form.send(Some(ticket));
        }
    }

    /// The daemon answered the act sent under `ticket`, `refused` saying why where it did not do it. A task saved puts
    /// the form away. Whether the answer was to one of its own.
    pub fn acted(&mut self, ticket: T, refused: Option<&str>) -> bool {
        let Some(what) = self.asked.remove(&ticket) else { return false };
        let saving = self.form.as_ref().and_then(Form::sent_as) == Some(ticket);
        match refused {
            Some(reason) => {
                self.said = Some(format!("{what}: {reason}"));
                if let Some(form) = self.form.as_mut().filter(|_| saving) {
                    form.send(None);
                }
            }
            None if saving => self.form = None,
            None => {}
        }
        true
    }

    /// The link dropped before the act sent under `ticket` was answered.
    pub fn dropped(&mut self, ticket: T) -> bool {
        self.acted(ticket, Some(DROPPED))
    }

    /// The dialog's title, on the machine named where the group has several.
    pub fn heading(&self, machine: Option<&str>) -> String {
        let heading = if self.form.is_some() { "New scheduled task" } else { "Scheduled tasks" };
        match machine {
            Some(machine) => format!("{heading} on {machine}"),
            None => heading.to_owned(),
        }
    }

    /// Said at the right of the title: why the machine cannot be reached, where it cannot, and else the zone its times
    /// are in.
    pub fn beside(&self, down: Option<&str>) -> String {
        match down {
            Some(down) => down.to_owned(),
            None => format!("times in {}", self.zone.iana_name().unwrap_or("UTC")),
        }
    }

    /// Said in place of the tasks where there are none.
    pub fn empty(&self) -> &'static str {
        if self.listing.is_some() { "No scheduled tasks." } else { "Reading the scheduled tasks…" }
    }

    /// The keys of the list, or of the field chosen in the form.
    pub fn keys(&self) -> &'static [Hint] {
        match &self.form {
            Some(form) => form.field().keys(),
            None if self.tasks().is_empty() => EMPTY_KEYS,
            None if self.chosen().is_some_and(|task| !task.enabled) => PAUSED_KEYS,
            None => KEYS,
        }
    }
}

/// What an act is called where it was not done.
pub fn not_done(act: &ScheduleAct) -> &'static str {
    match act {
        ScheduleAct::Add { .. } => "Not saved",
        ScheduleAct::RunNow { .. } => "Not run",
        ScheduleAct::Enable { enabled: true, .. } => "Not resumed",
        ScheduleAct::Enable { enabled: false, .. } => "Not paused",
        ScheduleAct::Delete { .. } => "Not deleted",
    }
}

/// Asked before the task is deleted, its title set on one line by the app.
pub fn delete_question(title: &str) -> String {
    format!("Delete “{title}”? This cannot be undone.")
}

/// How the task's last run went, in a word, and the tone it is said in.
pub fn last_run(task: &ScheduledTask) -> (&'static str, Tone) {
    match task.last_run_status {
        RunStatus::Never => ("", Tone::Muted),
        RunStatus::Running => ("running", Tone::Foreground),
        RunStatus::Succeeded => ("succeeded", Tone::Muted),
        RunStatus::Failed => ("failed", Tone::Error),
    }
}

/// Said under the task: why its last run failed, where it did, and else its prompt, after the workflow it is given to
/// where it runs one.
pub fn under(task: &ScheduledTask, offered: &Offered) -> (String, Tone) {
    match (&task.last_run_error, task.last_run_status) {
        (Some(error), RunStatus::Failed) => (error.clone(), Tone::Error),
        _ => {
            let workflow = offered.workflow_of(task).map(|name| format!("{name} · ")).unwrap_or_default();
            (format!("{workflow}{}", task.prompt), Tone::Muted)
        }
    }
}

/// When the task runs and when it next does, as "Weekdays at 09:00 PST · Next run in 3h". `now` is milliseconds since
/// the Unix epoch.
pub fn when(task: &ScheduledTask, zone: &TimeZone, now: u64) -> String {
    format!("{} · {}", schedule_label(&task.schedule, zone), next_label(task, now))
}

fn schedule_label(schedule: &Schedule, zone: &TimeZone) -> String {
    let abbreviation = |at: Timestamp| zone.to_offset_info(at).abbreviation().to_owned();
    match schedule {
        Schedule::Once { run_at } => {
            let at = Timestamp::from_millisecond(i64::try_from(*run_at).unwrap_or(0)).unwrap_or(Timestamp::UNIX_EPOCH);
            format!("Once, {} {}", at.to_zoned_datetime(zone.clone()).strftime(WHEN_FORMAT), abbreviation(at))
        }
        Schedule::Interval { every_ms } if every_ms % 60_000 == 0 => format!("Every {} min", every_ms / 60_000),
        Schedule::Interval { every_ms } => format!("Every {} sec", (every_ms + 500) / 1_000),
        Schedule::FixedTime { time_of_day, weekdays } => {
            let zone = abbreviation(Timestamp::now());
            let time = time_of_day.trim();
            let time = if time.len() == 4 { format!("0{time}") } else { time.to_owned() };
            match weekdays.as_slice() {
                [] => format!("Daily at {time} {zone}"),
                days if days.len() == 5 && days.iter().all(|day| (1..=5).contains(day)) => {
                    format!("Weekdays at {time} {zone}")
                }
                days => {
                    let names: Vec<&str> =
                        days.iter().filter_map(|day| super::WEEKDAYS.get(usize::from(*day)).copied()).collect();
                    format!("{} at {time} {zone}", names.join(", "))
                }
            }
        }
    }
}

fn next_label(task: &ScheduledTask, now: u64) -> String {
    if !task.enabled {
        return "Paused".to_owned();
    }
    let Some(next) = task.next_run_at else { return "Not scheduled".to_owned() };
    let Some(ahead) = next.checked_sub(now).filter(|ahead| *ahead > 0) else { return "Next run just now".to_owned() };
    let minutes = ahead.div_ceil(60_000);
    let hours = (minutes + 30) / 60;
    match () {
        () if minutes < 2 => "Next run in under a minute".to_owned(),
        () if minutes < 60 => format!("Next run in {minutes}m"),
        () if hours < 24 => format!("Next run in {hours}h"),
        () => format!("Next run in {}d", (hours + 12) / 24),
    }
}
