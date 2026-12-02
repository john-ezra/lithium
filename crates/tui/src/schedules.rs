//! The daemon's scheduled tasks, which Settings show as a dialog, as T3 Code's settings list them: each with its title,
//! when it runs and when next, how its last run went, and its prompt, or why that run failed. The user adds a task,
//! runs one now, pauses or resumes one, and deletes one, which asks to be confirmed first.

use crate::click::{Clicked, Clicks, Pointed};
use crate::conversation::ARM_AFTER;
use crate::dialog;
use crate::fit::{columns, cut_end, one_line, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys::key_named;
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use lithium_protocol::{NewSchedule, Project, ProjectId, RunStatus, Schedule, ScheduleAct, ScheduleId, ScheduledTask};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// What the user asked of the view, for the screen to send or do.
pub enum Chosen {
    Act(ScheduleAct),
    Back,
}

/// The fields of a new task, in the order they show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Prompt,
    Name,
    Project,
    Workspace,
    Repeats,
    /// The time of day of a task that runs at a time.
    Time,
    Days,
    /// When a task that runs once runs.
    When,
    /// How many minutes apart a task that runs at an interval runs.
    Every,
}

/// How a new task repeats, as T3 Code's form offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Repeats {
    AtTime,
    Once,
    Interval,
}

/// A task being added.
struct Form {
    field: Field,
    /// The project chosen, by its id, as T3 Code keeps it, since the list reorders as its projects are worked in.
    project: ProjectId,
    worktree: bool,
    repeats: Repeats,
    /// Which days a task that runs at a time runs on, from Sunday.
    days: [bool; 7],
    /// The day chosen among them.
    day: usize,
    /// The request it was sent as, while the daemon has yet to answer.
    sent: Option<u64>,
}

/// A field's row of the form, made once, so that the field the user types in keeps the focus as the form is drawn.
struct FieldRow {
    field: Field,
    row: View,
    mark: Text,
    label: Text,
    /// What a field the user chooses among holds.
    value: Text,
}

/// A deletion asked to be confirmed, with whether its key acts yet.
struct Confirming {
    task: ScheduleId,
    armed: Rc<Cell<bool>>,
}

pub struct Schedules {
    pub view: View,
    title: Text,
    zone_text: Text,
    rows: View,
    notice: Text,
    form: View,
    field_rows: Vec<FieldRow>,
    day_texts: Vec<Text>,
    minutes: Text,
    hint: Text,
    prompt: Input,
    name: Input,
    time: Input,
    when: Input,
    every: Input,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    tasks: Vec<ScheduledTask>,
    zone: TimeZone,
    /// Whether the daemon has told of its tasks on this connection.
    told: bool,
    cursor: usize,
    /// Which of the tasks show.
    window: Window<usize>,
    /// The rows of the form of a new task, and its days, which stay as they were made.
    form_rows: Window<FormRow>,
    adding: Option<Form>,
    confirming: Option<Confirming>,
    /// What the view says, until the next key: why something was not done.
    said: Option<String>,
    /// What each request sent and unanswered was, by its number, to say what was not done.
    asked: HashMap<u64, &'static str>,
    next_request: u64,
    /// Where it draws.
    room: Room,
}

/// A row of the form of a new task that a click acts on: a field, or one of its days.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FormRow {
    Field(Field),
    Day(usize),
}

const KEYS: &[Hint] = &[
    Hint::own("n", "new task"),
    Hint::own("r", "run now"),
    Hint::own("p", "pause"),
    Hint::own("d", "delete"),
    Hint::own("esc", "back"),
    Hint::own("↑↓", "choose"),
    Hint::own("ctrl+c", "quit"),
];
const PAUSED_KEYS: &[Hint] = &[
    Hint::own("n", "new task"),
    Hint::own("r", "run now"),
    Hint::own("p", "resume"),
    Hint::own("d", "delete"),
    Hint::own("esc", "back"),
    Hint::own("↑↓", "choose"),
    Hint::own("ctrl+c", "quit"),
];
const EMPTY_KEYS: &[Hint] = &[Hint::own("n", "new task"), Hint::own("esc", "back"), Hint::own("ctrl+c", "quit")];
const CONFIRM_KEYS: &[Hint] = &[Hint::own("ctrl+y", "delete"), Hint::own("any other key", "keeps it")];
const TEXT_KEYS: &[Hint] = &[Hint::own("enter", "save"), Hint::own("↑↓", "field"), Hint::own("esc", "cancel")];
const CHOICE_KEYS: &[Hint] =
    &[Hint::own("enter", "save"), Hint::own("←→", "change"), Hint::own("↑↓", "field"), Hint::own("esc", "cancel")];
const DAY_KEYS: &[Hint] = &[
    Hint::own("enter", "save"),
    Hint::own("←→", "day"),
    Hint::own("space", "on or off"),
    Hint::own("↑↓", "field"),
    Hint::own("esc", "cancel"),
];

/// The columns a row's state takes, its longest word and a gap.
const STATE_COLUMNS: usize = 11;

/// The columns a field's name takes.
const LABEL_COLUMNS: usize = 11;

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// How a time the user types for a task that runs once is written.
const WHEN_FORMAT: &str = "%Y-%m-%d %H:%M";

impl Schedules {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let zone_text = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let input = || Input::new(app).grow(1.0);
        let (prompt, name, time, when, every) = (input(), input(), input(), input(), input());
        let form = View::new(app).column().overflow(Overflow::Hidden).visible(false);
        let day_texts: Vec<Text> =
            WEEKDAYS.iter().map(|day| Text::new(app, format!(" {day} ")).wrap(WrapMode::None)).collect();
        let minutes = Text::new(app, " minutes").shrink(0.0).wrap(WrapMode::None);
        let form_rows = Window::new(clicks);
        for (day, text) in day_texts.iter().enumerate() {
            form_rows.row(text, FormRow::Day(day));
        }
        let field_rows: Vec<FieldRow> = ALL_FIELDS
            .iter()
            .map(|&field| {
                let mark = Text::new(app, "  ").shrink(0.0).wrap(WrapMode::None);
                let label = Text::new(app, label(field)).width(LABEL_COLUMNS as u16).shrink(0.0).wrap(WrapMode::None);
                let value = Text::new(app, "").wrap(WrapMode::None);
                let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).child(&mark).child(&label);
                match field {
                    Field::Prompt => row.add(&prompt),
                    Field::Name => row.add(&name),
                    Field::Time => row.add(&time),
                    Field::When => row.add(&when),
                    Field::Every => row.add(&every).add(&minutes),
                    Field::Days => day_texts.iter().fold(row.clone(), |row, day| row.add(day)),
                    Field::Project | Field::Workspace | Field::Repeats => row.add(&value),
                };
                form_rows.row(&row, FormRow::Field(field));
                form.add(&row);
                FieldRow { field, row, mark, label, value }
            })
            .collect();
        let hint = Text::new(app, "").padding_x(1).wrap(WrapMode::None);
        form.add(&hint);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&rows).child(&form).child(&notice);
        let view = dialog::content(app, &title, Some(&zone_text), &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            zone_text,
            rows,
            notice,
            form,
            field_rows,
            day_texts,
            minutes,
            hint,
            prompt,
            name,
            time,
            when,
            every,
            keys,
            named,
            tasks: Vec::new(),
            zone: TimeZone::UTC,
            told: false,
            cursor: 0,
            window,
            form_rows,
            adding: None,
            confirming: None,
            said: None,
            asked: HashMap::new(),
            next_request: 0,
            room: room.clone(),
        }
    }

    pub fn show(&mut self) {
        self.view.visible(true);
    }

    /// Hides the view, leaving any task being added.
    pub fn hide(&mut self) {
        self.view.visible(false);
        self.adding = None;
        self.confirming = None;
        self.form.visible(false);
    }

    /// Forgets the tasks it holds, and any being added, for another daemon's yet to be told.
    pub fn forget(&mut self) {
        self.tasks.clear();
        self.told = false;
        self.cursor = 0;
        self.said = None;
        self.adding = None;
        self.confirming = None;
        self.form.visible(false);
    }

    /// Takes the daemon's tasks, newest first, as they stand, with the name of the time zone its clock keeps.
    pub fn listed(&mut self, tasks: Vec<ScheduledTask>, zone: &str) {
        let chosen = self.tasks.get(self.cursor).map(|task| task.id);
        self.cursor = chosen.and_then(|id| tasks.iter().position(|task| task.id == id)).unwrap_or(self.cursor);
        self.cursor = self.cursor.min(tasks.len().saturating_sub(1));
        self.tasks = tasks;
        self.zone = TimeZone::get(zone).unwrap_or(TimeZone::UTC);
        self.told = true;
        if self.confirming.as_ref().is_some_and(|confirming| !self.tasks.iter().any(|task| task.id == confirming.task))
        {
            self.confirming = None;
        }
    }

    /// Takes what the daemon said of the request `request`: done, or why not.
    pub fn acted(&mut self, request: u64, refused: Option<&str>) {
        let what = self.asked.remove(&request);
        let adding = self.adding.as_ref().and_then(|form| form.sent) == Some(request);
        match refused {
            Some(reason) => {
                self.said = Some(format!("{}: {reason}", what.unwrap_or("Not done")));
                if let Some(form) = self.adding.as_mut().filter(|_| adding) {
                    form.sent = None;
                }
            }
            None if adding => {
                self.adding = None;
                self.form.visible(false);
            }
            None => {}
        }
    }

    /// Whether `key` goes on to the field the user types in, rather than to the view.
    pub fn passes(&self, key: &KeyEvent) -> bool {
        let Some(form) = &self.adding else { return false };
        let typed = matches!(form.field, Field::Prompt | Field::Name | Field::Time | Field::When | Field::Every);
        let ours = ["enter", "escape", "up", "down", "tab", "shift+tab"];
        typed && form.sent.is_none() && !ours.iter().any(|ours| key.matches(*ours)) && !key.matches("ctrl+c")
    }

    /// Acts on `key`, and says what the user chose by it, if anything. `projects` are the daemon's, in the list's
    /// order, and `here` the project of the page the screen shows, which a new task starts in; `now` is the time, in
    /// milliseconds since the Unix epoch, and `reachable` whether the daemon can be asked.
    pub fn key(
        &mut self,
        app: &App,
        key: &KeyEvent,
        projects: &[Project],
        here: Option<ProjectId>,
        now: u64,
        reachable: bool,
    ) -> Option<Chosen> {
        if self.adding.is_some() {
            return self.form_key(app, key, projects, now, reachable);
        }
        if let Some(confirming) = self.confirming.take() {
            if key.kind == KeyEventKind::Repeat || !key.matches("ctrl+y") {
                return None;
            }
            if !confirming.armed.get() {
                self.said = Some("Kept: ctrl+y deletes only once the question has shown for half a second.".to_owned());
                return None;
            }
            return self.act(ScheduleAct::Delete { task: confirming.task }, "Not deleted", reachable);
        }
        self.said = None;
        let last = self.tasks.len().saturating_sub(1);
        let chosen = self.tasks.get(self.cursor).cloned();
        match () {
            () if key.matches("up") => self.cursor = self.cursor.saturating_sub(1),
            () if key.matches("down") => self.cursor = (self.cursor + 1).min(last),
            () if key.matches("escape") => return Some(Chosen::Back),
            () if key.matches("n") => {
                if projects.is_empty() {
                    self.said = Some("A task runs in a project: add one in the list first.".to_owned());
                } else {
                    self.begin(app, projects, here, now);
                }
            }
            () if key.matches("r") => {
                let task = chosen?;
                return self.act(ScheduleAct::RunNow { task: task.id }, "Not run", reachable);
            }
            () if key.matches("p") => {
                let task = chosen?;
                let what = if task.enabled { "Not paused" } else { "Not resumed" };
                return self.act(ScheduleAct::Enable { task: task.id, enabled: !task.enabled }, what, reachable);
            }
            () if key.matches("d") => {
                let task = chosen?;
                self.confirming = Some(Confirming { task: task.id, armed: armed_after(app) });
            }
            () => {}
        }
        None
    }

    /// Puts the mark on `row`, if it is one drawn, as a click on it does. A task takes the mark and no more, since each
    /// of the keys named does something else with it, and not while a deletion asks to be confirmed. A field of a new
    /// task takes the keyboard: one that is typed in and no more, one that is chosen with what the right arrow does
    /// there, and a day with what space does.
    pub fn point(&mut self, app: &App, row: Clicked) -> Option<Pointed> {
        let Some(pointed) = self.form_rows.pointed(row) else {
            let idle = self.adding.is_none() && self.confirming.is_none();
            self.cursor = self.window.pointed(row).filter(|_| idle)?;
            return Some(Pointed::Marked);
        };
        let form = self.adding.as_mut().filter(|form| form.sent.is_none())?;
        let press = match pointed {
            FormRow::Field(field) => {
                form.field = field;
                matches!(field, Field::Project | Field::Workspace | Field::Repeats).then_some("right")
            }
            FormRow::Day(day) => {
                (form.field, form.day) = (Field::Days, day);
                Some("space")
            }
        };
        self.focus(app);
        Some(press.and_then(key_named).map_or(Pointed::Marked, Pointed::Press))
    }

    /// Takes it that the view shows again, having been covered, so that a deletion it asks to be confirmed is confirmed
    /// only once it has shown for [`ARM_AFTER`] again, as on any showing.
    pub fn shown_again(&mut self, app: &App) {
        if let Some(confirming) = &mut self.confirming {
            confirming.armed = armed_after(app);
        }
    }

    /// The act `act`, to send as a request of its own, or why it was not, as `what` names it.
    fn act(&mut self, act: ScheduleAct, what: &'static str, reachable: bool) -> Option<Chosen> {
        if !reachable {
            self.said = Some(format!("{what}, as the daemon could not be reached."));
            return None;
        }
        Some(Chosen::Act(act))
    }

    /// The number for the next request, kept as `what` to say what was not done if it is refused.
    pub fn request(&mut self, what: &'static str) -> u64 {
        self.next_request += 1;
        self.asked.insert(self.next_request, what);
        self.next_request
    }

    /// What a request sent as `act` is named when it is not done.
    pub fn not_done(act: &ScheduleAct) -> &'static str {
        match act {
            ScheduleAct::Add { .. } => "Not saved",
            ScheduleAct::RunNow { .. } => "Not run",
            ScheduleAct::Enable { enabled: true, .. } => "Not resumed",
            ScheduleAct::Enable { enabled: false, .. } => "Not paused",
            ScheduleAct::Delete { .. } => "Not deleted",
        }
    }

    /// Says the request `request`, which the screen could not send, was not done.
    pub fn unsent(&mut self, request: u64) {
        let what = self.asked.remove(&request).unwrap_or("Not done");
        self.said = Some(format!("{what}, as the daemon could not be reached."));
        if let Some(form) = self.adding.as_mut().filter(|form| form.sent == Some(request)) {
            form.sent = None;
        }
    }

    /// Takes it that the add sent as `request` is the form's, which waits for the daemon's answer.
    pub fn adding_as(&mut self, request: u64) {
        if let Some(form) = self.adding.as_mut() {
            form.sent = Some(request);
        }
    }

    /// Begins a new task, as T3 Code's form does: at 09:00 on weekdays, in a new worktree of the project `here`, or
    /// else the first.
    fn begin(&mut self, app: &App, projects: &[Project], here: Option<ProjectId>, now: u64) {
        let Some(first) = projects.first() else { return };
        let project = here.filter(|here| projects.iter().any(|project| project.id == *here)).unwrap_or(first.id);
        let days = [false, true, true, true, true, true, false];
        let form =
            Form { field: Field::Prompt, project, worktree: true, repeats: Repeats::AtTime, days, day: 1, sent: None };
        self.adding = Some(form);
        self.prompt.set_value("");
        self.name.set_value("");
        self.time.set_value("09:00");
        self.every.set_value("15");
        let in_an_hour = i64::try_from(now / 60_000 * 60_000 + 3_600_000).unwrap_or(0);
        let in_an_hour = Timestamp::from_millisecond(in_an_hour).unwrap_or(Timestamp::UNIX_EPOCH);
        self.when.set_value(in_an_hour.to_zoned_datetime(self.zone.clone()).strftime(WHEN_FORMAT).to_string());
        self.form.visible(true);
        self.focus(app);
    }

    /// Acts on `key` while a task is being added.
    fn form_key(
        &mut self,
        app: &App,
        key: &KeyEvent,
        projects: &[Project],
        now: u64,
        reachable: bool,
    ) -> Option<Chosen> {
        let form = self.adding.as_mut()?;
        if form.sent.is_some() {
            return None;
        }
        self.said = None;
        let fields = fields(form.repeats);
        let at = fields.iter().position(|field| *field == form.field).unwrap_or(0);
        match () {
            () if key.matches("escape") => {
                self.adding = None;
                self.form.visible(false);
                app.blur();
                return None;
            }
            () if key.matches("up") || key.matches("shift+tab") => form.field = fields[at.saturating_sub(1)],
            () if key.matches("down") || key.matches("tab") => form.field = fields[(at + 1).min(fields.len() - 1)],
            () if key.matches("enter") => {
                let task = match self.drafted(projects, now) {
                    Ok(task) => task,
                    Err(why) => {
                        self.said = Some(why);
                        return None;
                    }
                };
                return self.act(ScheduleAct::Add { task }, "Not saved", reachable);
            }
            () if key.matches("left") || key.matches("right") => {
                let by: isize = if key.matches("left") { -1 } else { 1 };
                match form.field {
                    Field::Project if !projects.is_empty() => {
                        let at = projects.iter().position(|project| project.id == form.project);
                        let at = at.map_or(0, |at| (at as isize + by).rem_euclid(projects.len() as isize) as usize);
                        form.project = projects[at].id;
                    }
                    Field::Workspace => form.worktree = !form.worktree,
                    Field::Repeats => {
                        let all = [Repeats::AtTime, Repeats::Once, Repeats::Interval];
                        let at = all.iter().position(|repeats| *repeats == form.repeats).unwrap_or(0);
                        form.repeats = all[(at as isize + by).rem_euclid(3) as usize];
                    }
                    Field::Days => form.day = (form.day as isize + by).rem_euclid(7) as usize,
                    _ => {}
                }
            }
            () if key.matches("space") && form.field == Field::Days => form.days[form.day] = !form.days[form.day],
            () => {}
        }
        self.focus(app);
        None
    }

    /// The task the form describes, or why it cannot be saved, in words for the user.
    fn drafted(&self, projects: &[Project], now: u64) -> Result<NewSchedule, String> {
        let form = self.adding.as_ref().ok_or("Nothing is being added.")?;
        let prompt = self.prompt.value();
        if prompt.trim().is_empty() {
            return Err("A scheduled task needs a prompt.".to_owned());
        }
        let project = projects.iter().find(|project| project.id == form.project);
        let project = project.ok_or("The project chosen is no longer listed: choose another.")?;
        let schedule = match form.repeats {
            Repeats::AtTime => {
                let weekdays: Vec<u8> = (0..7u8).filter(|day| form.days[usize::from(*day)]).collect();
                let weekdays = if weekdays.len() == 7 { Vec::new() } else { weekdays };
                Schedule::FixedTime { time_of_day: self.time.value().trim().to_owned(), weekdays }
            }
            Repeats::Once => {
                let typed = self.when.value();
                let at = DateTime::strptime(WHEN_FORMAT, typed.trim())
                    .ok()
                    .and_then(|at| at.to_zoned_datetime(self.zone.clone()).ok())
                    .and_then(|at| u64::try_from(at.timestamp().as_millisecond()).ok());
                let run_at = at.ok_or("Write when it runs as 2026-11-28 14:30.")?;
                if run_at <= now {
                    return Err("The run time has passed. Pick a time in the future.".to_owned());
                }
                Schedule::Once { run_at }
            }
            Repeats::Interval => {
                let minutes = self.every.value().trim().parse::<u64>().ok().filter(|minutes| *minutes > 0);
                let minutes = minutes.ok_or("Write how many minutes apart it runs, as a whole number.")?;
                Schedule::Interval { every_ms: minutes.saturating_mul(60_000) }
            }
        };
        let title = Some(self.name.value()).filter(|name| !name.trim().is_empty());
        Ok(NewSchedule { title, prompt, schedule, project: project.id, worktree: form.worktree, agent: None })
    }

    /// Gives the focus to the field chosen, if the user types in it, and else to none.
    fn focus(&self, app: &App) {
        let Some(form) = &self.adding else { return };
        match self.input(form.field) {
            Some(input) => input.focus(),
            None => app.blur(),
        }
    }

    /// The input of `field`, if the user types in it.
    fn input(&self, field: Field) -> Option<&Input> {
        match field {
            Field::Prompt => Some(&self.prompt),
            Field::Name => Some(&self.name),
            Field::Time => Some(&self.time),
            Field::When => Some(&self.when),
            Field::Every => Some(&self.every),
            Field::Project | Field::Workspace | Field::Repeats | Field::Days => None,
        }
    }

    /// Draws the view as it stands, at `now`, in milliseconds since the Unix epoch, with the daemon's `projects`, of the
    /// machine named `machine` where the interface links to more than one, and, if the link is down, `down`, what the
    /// bar says of it.
    pub fn draw(&mut self, app: &App, projects: &[Project], machine: Option<&str>, now: u64, down: Option<&str>) {
        let theme = app.theme();
        dialog::dress(app, &self.title, Some(&self.zone_text), &self.keys);
        self.notice.fg(theme.error);
        for quiet in [&self.minutes, &self.hint] {
            quiet.fg(theme.muted);
        }
        for input in [&self.prompt, &self.name, &self.time, &self.when, &self.every] {
            input.in_theme(&theme);
        }
        for FieldRow { mark, value, .. } in &self.field_rows {
            mark.fg(theme.foreground);
            value.fg(theme.foreground);
        }
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let heading = if self.adding.is_some() { "New scheduled task" } else { "Scheduled tasks" };
        let heading = &match machine {
            Some(machine) => format!("{heading} on {machine}"),
            None => heading.to_owned(),
        };
        let zone = match down {
            Some(down) => down.to_owned(),
            None => format!("times in {}", self.zone.iana_name().unwrap_or("UTC")),
        };
        let zone_room = inside.saturating_sub(columns(app, heading) + 2);
        self.zone_text.set_text(cut_end(app, &zone, zone_room));
        self.title.set_text(cut_end(app, heading, inside));
        let said = match (&self.confirming, &self.said) {
            (Some(confirming), _) => {
                let title = self.tasks.iter().find(|task| task.id == confirming.task).map_or("", |task| &task.title);
                Some((format!("Delete “{}”? This cannot be undone.", one_line(app, title)), false))
            }
            (None, Some(said)) => Some((said.clone(), true)),
            (None, None) => None,
        };
        let notice_lines = match &said {
            Some((text, _)) => wrapped(app, text, inside),
            None => Vec::new(),
        };
        self.notice.set_text(notice_lines.join("\n"));
        self.notice.fg(if said.as_ref().is_some_and(|(_, refusing)| *refusing) {
            theme.error
        } else {
            theme.foreground
        });
        self.notice.visible(!notice_lines.is_empty());
        let keys: &[Hint] = match (&self.adding, &self.confirming) {
            (Some(form), _) => match form.field {
                Field::Project | Field::Workspace | Field::Repeats => CHOICE_KEYS,
                Field::Days => DAY_KEYS,
                _ => TEXT_KEYS,
            },
            (None, Some(_)) => CONFIRM_KEYS,
            (None, None) if self.tasks.is_empty() => EMPTY_KEYS,
            (None, None) if self.tasks.get(self.cursor).is_some_and(|task| !task.enabled) => PAUSED_KEYS,
            (None, None) => KEYS,
        };
        let question = self.adding.is_none() && self.confirming.is_some();
        let named = match question {
            true => self.named.asked(app, keys, usize::from(width)),
            false => self.named.row(app, keys.to_vec(), usize::from(width)),
        };
        self.keys.set_text(named);
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + notice_lines.len());
        self.rows.clear();
        self.rows.visible(self.adding.is_none());
        if self.adding.is_some() {
            self.draw_form(app, projects, inside);
            return;
        }
        if self.tasks.is_empty() {
            let empty = if self.told { "  No scheduled tasks." } else { "  Reading the scheduled tasks…" };
            self.rows.add(&Text::new(app, cut_end(app, empty, inside)).fg(theme.muted).padding_x(1));
            return;
        }
        let per_task = 2;
        let fit = (room / per_task).max(1);
        let shown = self.window.show_with(self.tasks.len(), fit, self.cursor);
        for (at, task) in self.tasks.iter().enumerate().skip(shown.start).take(shown.len()) {
            let chosen = at == self.cursor;
            let (state, color) = match task.last_run_status {
                RunStatus::Never => ("", theme.muted),
                RunStatus::Running => ("running", theme.foreground),
                RunStatus::Succeeded => ("succeeded", theme.muted),
                RunStatus::Failed => ("failed", theme.error),
            };
            let when = format!("{} · {}", schedule_label(&task.schedule, &self.zone), next_label(task, now));
            let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            let below = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            if chosen {
                line.bg(theme.highlight_bg);
                below.bg(theme.highlight_bg);
            }
            let rest = inside.saturating_sub(2 + STATE_COLUMNS);
            let when_room = rest.saturating_sub(2).min(columns(app, &when));
            let title_room = rest.saturating_sub(when_room + 2);
            line.add(&Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None));
            line.add(&Text::new(app, state).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
            line.add(
                &Text::new(app, cut_end(app, &one_line(app, &task.title), title_room)).grow(1.0).wrap(WrapMode::None),
            );
            line.add(
                &Text::new(app, format!("  {}", cut_end(app, &when, when_room))).fg(theme.muted).wrap(WrapMode::None),
            );
            let (said, said_color) = match (&task.last_run_error, task.last_run_status) {
                (Some(error), RunStatus::Failed) => (error.as_str(), theme.error),
                _ => (task.prompt.as_str(), theme.muted),
            };
            below.add(&Text::new(app, " ".repeat(2 + STATE_COLUMNS)).shrink(0.0).wrap(WrapMode::None));
            below.add(&Text::new(app, cut_end(app, &one_line(app, said), rest)).fg(said_color).wrap(WrapMode::None));
            self.window.row(&line, at);
            self.window.row(&below, at);
            self.rows.add(&line);
            self.rows.add(&below);
        }
    }

    /// Draws the form of the task being added, in `inside` columns.
    fn draw_form(&self, app: &App, projects: &[Project], inside: usize) {
        let theme = app.theme();
        let Some(form) = &self.adding else { return };
        let value_room = inside.saturating_sub(2 + LABEL_COLUMNS);
        let shown = fields(form.repeats);
        for FieldRow { field, row, mark, label, value } in &self.field_rows {
            let chosen = *field == form.field;
            row.visible(shown.contains(field));
            mark.set_text(if chosen { "› " } else { "  " });
            label.fg(if chosen { theme.foreground } else { theme.muted });
            let text = match field {
                Field::Project => {
                    let project = projects.iter().find(|project| project.id == form.project);
                    one_line(app, project.map_or("No project", |project| &project.title))
                }
                Field::Workspace if form.worktree => "Create a new worktree".to_owned(),
                Field::Workspace => "Use the project checkout".to_owned(),
                Field::Repeats => match form.repeats {
                    Repeats::AtTime => "At a time",
                    Repeats::Once => "Once",
                    Repeats::Interval => "Every interval",
                }
                .to_owned(),
                _ => continue,
            };
            let text = if chosen { format!("‹ {text} ›") } else { text };
            value.set_text(cut_end(app, &text, value_room));
        }
        let on_days = form.field == Field::Days;
        for (day, text) in self.day_texts.iter().enumerate() {
            text.fg(if form.days[day] { theme.foreground } else { theme.muted });
            text.bg(if on_days && day == form.day { theme.highlight_bg } else { theme.background });
        }
        let hint = match form.field {
            Field::Name => "Optional: the prompt's first line if left empty.",
            Field::When => "As 2026-11-28 14:30, in the daemon's time zone.",
            Field::Time => "As 09:30, in the daemon's time zone.",
            Field::Days => "The days shown bright are on; with none on, it runs every day.",
            _ => "",
        };
        self.hint.set_text(cut_end(app, hint, inside));
    }
}

/// What says whether a confirmation has shown for [`ARM_AFTER`] from now, while it is held.
fn armed_after(app: &App) -> Rc<Cell<bool>> {
    let armed = Rc::new(Cell::new(false));
    let weak: Weak<Cell<bool>> = Rc::downgrade(&armed);
    app.set_timeout(ARM_AFTER, move |_| {
        if let Some(armed) = weak.upgrade() {
            armed.set(true);
        }
    });
    armed
}

/// The fields a task that repeats as `repeats` has, in order.
fn fields(repeats: Repeats) -> Vec<Field> {
    let when: &[Field] = match repeats {
        Repeats::AtTime => &[Field::Time, Field::Days],
        Repeats::Once => &[Field::When],
        Repeats::Interval => &[Field::Every],
    };
    [Field::Prompt, Field::Name, Field::Project, Field::Workspace, Field::Repeats]
        .into_iter()
        .chain(when.iter().copied())
        .collect()
}

/// Every field, in the order they show.
const ALL_FIELDS: [Field; 9] = [
    Field::Prompt,
    Field::Name,
    Field::Project,
    Field::Workspace,
    Field::Repeats,
    Field::Time,
    Field::Days,
    Field::When,
    Field::Every,
];

fn label(field: Field) -> &'static str {
    match field {
        Field::Prompt => "Prompt",
        Field::Name => "Name",
        Field::Project => "Project",
        Field::Workspace => "Workspace",
        Field::Repeats => "Schedule",
        Field::Time => "Time",
        Field::Days => "Days",
        Field::When => "When",
        Field::Every => "Every",
    }
}

/// When `schedule` runs, in words, as T3 Code's settings say it, in `zone`.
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
                        days.iter().filter_map(|day| WEEKDAYS.get(usize::from(*day)).copied()).collect();
                    format!("{} at {time} {zone}", names.join(", "))
                }
            }
        }
    }
}

/// When `task` runs next, as T3 Code's settings say it, at `now`.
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

#[cfg(test)]
mod tests {
    use crate::testing::{EPOCH, PROJECT, in_settings, listing, project, project_of, settled, threads};
    use lithium_protocol::{ClientMessage, DaemonMessage, Project, Schedule, ScheduleAct};

    /// The time typed for a task that runs once is read on the daemon's clock, in the time zone it keeps, whatever
    /// the interface's, so that the task runs when the user meant.
    #[test]
    fn a_time_typed_for_a_task_that_runs_once_is_read_in_the_daemons_time_zone() {
        let (app, sent) = listing(100, 20, threads());
        in_settings(&app, &["Scheduled tasks"]);
        app.proxy().send(DaemonMessage::Schedules { tasks: Vec::new(), time_zone: "Asia/Tokyo".to_owned() }).unwrap();
        settled(&app);
        app.press("n");
        app.type_text("Ship the release");
        (0..4).for_each(|_| app.press("down"));
        app.press("right");
        app.press("down");
        (0.."2026-01-01 10:00".len()).for_each(|_| app.press("backspace"));
        app.type_text("2026-01-02 09:00");
        app.press("enter");

        let sent = sent.borrow();
        let Some(ClientMessage::Schedule { act: ScheduleAct::Add { task }, .. }) = sent.last() else {
            panic!("no task was sent: {sent:?}");
        };
        assert_eq!(task.schedule, Schedule::Once { run_at: (EPOCH + 86_400) * 1_000 });
        assert_eq!(task.prompt, "Ship the release");
    }

    /// A task is saved in the project the form showed, though another project comes to work meanwhile and moves to
    /// the top of the list, so that its prompt runs where the user chose.
    #[test]
    fn a_task_is_saved_in_the_project_the_form_showed_though_the_projects_reorder_meanwhile() {
        let (app, sent) = listing(100, 20, threads());
        in_settings(&app, &["Scheduled tasks"]);
        app.proxy().send(DaemonMessage::Schedules { tasks: Vec::new(), time_zone: "UTC".to_owned() }).unwrap();
        settled(&app);
        app.press("n");
        app.type_text("Ship the release");
        let site = Project { active: Some(EPOCH * 1_000), ..project("/srv/site") };
        app.proxy().send(DaemonMessage::ProjectListed { project: site }).unwrap();
        settled(&app);
        app.press("enter");

        let sent = sent.borrow();
        let Some(ClientMessage::Schedule { act: ScheduleAct::Add { task }, .. }) = sent.last() else {
            panic!("no task was sent: {sent:?}");
        };
        assert_eq!(task.project, project_of(PROJECT));
    }
}
