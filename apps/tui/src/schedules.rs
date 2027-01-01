use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{columns, cut_end, one_line, wrapped};
use crate::frame::Room;
use crate::keys::{key_named, press};
use crate::keys_line::KeysLine;
use crate::theme::{Themed, toned};
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{ProjectId, ScheduleAct, ScheduleId, WORKFLOW_AGENT};
use lithium_client::keys::Hint;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::schedule::ScheduleResponse;
use lithium_client::revision::Revision;
use lithium_client::schedules::{
    ALL_FIELDS, Chosen, DELETE_CHOICES, Field, Offered, Tasks, Typed, WEEKDAYS, delete_question, last_run, under, when,
};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

pub enum SchedulesChoice {
    Act(ScheduleAct),
    Back,
}

/// Made once, so that the field the user types in keeps the focus as the form is drawn.
struct FieldRow {
    field: Field,
    row: View,
    mark: Text,
    label: Text,
    value: Text,
}

struct Confirming {
    task: ScheduleId,
    title: String,
    choice: Confirm,
}

/// The list and its form, whose rules are the client library's ([`Tasks`]); this draws them, holds what is typed in
/// the form's fields, and asks for confirmation before deleting.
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
    pub named: KeysLine,
    tasks: Tasks<Ticket>,
    window: Window<usize>,
    form_rows: Window<FormRow>,
    confirming: Option<Confirming>,
    /// Where the workflows a task can run were last listed.
    workflows_at: Option<Revision>,
    room: Room,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FormRow {
    Field(Field),
    Day(usize),
}

/// Its longest word and a gap.
const STATE_COLUMNS: usize = 11;

const LABEL_COLUMNS: usize = 11;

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
                let label = Text::new(app, field.label()).width(LABEL_COLUMNS as u16).shrink(0.0).wrap(WrapMode::None);
                let value = Text::new(app, "").wrap(WrapMode::None);
                let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).child(&mark).child(&label);
                match field {
                    Field::Prompt => row.add(&prompt),
                    Field::Name => row.add(&name),
                    Field::Time => row.add(&time),
                    Field::When => row.add(&when),
                    Field::Every => row.add(&every).add(&minutes),
                    Field::Days => day_texts.iter().fold(row.clone(), |row, day| row.add(day)),
                    Field::Project | Field::Runs | Field::Workspace | Field::Repeats => row.add(&value),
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
            tasks: Tasks::default(),
            window,
            form_rows,
            confirming: None,
            workflows_at: None,
            room: room.clone(),
        }
    }

    /// A deletion asked of a task no longer listed is asked no more.
    fn still_asks(&mut self) {
        let tasks = self.tasks.tasks();
        if self.confirming.as_ref().is_some_and(|confirming| !tasks.iter().any(|task| task.id == confirming.task)) {
            self.confirming = None;
        }
    }

    pub fn passes(&self, key: &KeyEvent) -> bool {
        let Some(form) = self.tasks.form() else { return false };
        form.passes(&press(key)) && !key.matches("ctrl+c")
    }

    fn typed(&self) -> Typed {
        Typed {
            prompt: self.prompt.value(),
            name: self.name.value(),
            time: self.time.value(),
            when: self.when.value(),
            every: self.every.value(),
        }
    }

    /// `offered` is what the machine has for a task, and `here` is the project of the page shown, which a new task starts in.
    /// `now` is milliseconds since the Unix epoch.
    pub fn key(
        &mut self,
        app: &App,
        key: &KeyEvent,
        offered: &Offered,
        here: Option<ProjectId>,
        now: u64,
        reachable: bool,
    ) -> Option<SchedulesChoice> {
        if let Some(confirming) = &mut self.confirming {
            let answer = confirming.choice.key(key)?;
            let confirming = self.confirming.take()?;
            if answer == 0 {
                return None;
            }
            let delete = self.tasks.delete(confirming.task, reachable);
            return self.chosen(app, delete);
        }
        let typed = self.typed();
        let chosen = self.tasks.key(&press(key), offered, here, now, reachable, || typed);
        let chosen = self.chosen(app, chosen);
        self.focus(app);
        chosen
    }

    fn chosen(&mut self, app: &App, chosen: Option<Chosen>) -> Option<SchedulesChoice> {
        match chosen? {
            Chosen::Act(act) => return Some(SchedulesChoice::Act(act)),
            Chosen::Back => return Some(SchedulesChoice::Back),
            Chosen::Delete(task) => {
                let choice = Confirm::new(DELETE_CHOICES[0], DELETE_CHOICES[1]);
                self.confirming = Some(Confirming { task: task.id, title: task.title, choice });
            }
            Chosen::Begun(typed) => {
                self.prompt.set_value(&typed.prompt);
                self.name.set_value(&typed.name);
                self.time.set_value(&typed.time);
                self.every.set_value(&typed.every);
                self.when.set_value(&typed.when);
                self.form.visible(true);
            }
            Chosen::Ended => {
                self.form.visible(false);
                app.blur();
            }
        }
        None
    }

    /// `None` for an act the daemon could not be sent.
    fn sent(&mut self, act: &ScheduleAct, ticket: Option<Ticket>) {
        self.tasks.sent(act, ticket);
    }

    fn acted(&mut self, ticket: Ticket, refused: Option<&str>) {
        if self.tasks.acted(ticket, refused) && self.tasks.form().is_none() {
            self.form.visible(false);
        }
    }

    fn focus(&self, app: &App) {
        let Some(form) = self.tasks.form() else { return };
        match self.input(form.field()) {
            Some(input) => input.focus(),
            None => app.blur(),
        }
    }

    fn input(&self, field: Field) -> Option<&Input> {
        match field {
            Field::Prompt => Some(&self.prompt),
            Field::Name => Some(&self.name),
            Field::Time => Some(&self.time),
            Field::When => Some(&self.when),
            Field::Every => Some(&self.every),
            Field::Project | Field::Runs | Field::Workspace | Field::Repeats | Field::Days => None,
        }
    }

    /// `now` is milliseconds since the Unix epoch.
    pub fn draw(&mut self, app: &App, offered: &Offered, machine: Option<&str>, now: u64, down: Option<&str>) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.zone_text), &self.keys);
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
        let heading = self.tasks.heading(machine);
        let zone = self.tasks.beside(down);
        let zone_room = inside.saturating_sub(columns(app, &heading) + 2);
        self.zone_text.set_text(cut_end(app, &zone, zone_room));
        self.title.set_text(cut_end(app, &heading, inside));
        let said = match (&self.confirming, self.tasks.said()) {
            (Some(confirming), _) => Some((delete_question(&one_line(app, &confirming.title)), false)),
            (None, Some(said)) => Some((said.to_owned(), true)),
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
        let keys = if self.confirming.is_some() { &[] } else { self.tasks.keys() };
        let named = match &self.confirming {
            Some(confirming) => confirming.choice.draw(
                app,
                &self.named,
                usize::from(width),
                usize::from(height).saturating_sub(1 + notice_lines.len()),
            ),
            None => self.named.row(app, keys.to_vec(), usize::from(width)),
        };
        self.keys.set_text(named);
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + notice_lines.len());
        self.rows.clear();
        self.rows.visible(self.tasks.form().is_none());
        if self.tasks.form().is_some() {
            self.draw_form(app, offered, inside);
            return;
        }
        if self.tasks.tasks().is_empty() {
            let empty = format!("  {}", self.tasks.empty());
            self.rows.add(&Text::new(app, cut_end(app, &empty, inside)).fg(theme.muted).padding_x(1));
            return;
        }
        let per_task = 2;
        let fit = (room / per_task).max(1);
        let shown = self.window.show_with(self.tasks.tasks().len(), fit, self.tasks.cursor());
        for (at, task) in self.tasks.tasks().iter().enumerate().skip(shown.start).take(shown.len()) {
            let chosen = at == self.tasks.cursor();
            let (state, tone) = last_run(task);
            let when = when(task, self.tasks.zone(), now);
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
            line.add(&Text::new(app, state).fg(toned(&theme, tone)).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
            line.add(
                &Text::new(app, cut_end(app, &one_line(app, &task.title), title_room)).grow(1.0).wrap(WrapMode::None),
            );
            line.add(
                &Text::new(app, format!("  {}", cut_end(app, &when, when_room))).fg(theme.muted).wrap(WrapMode::None),
            );
            let (said, said_tone) = under(task, offered);
            below.add(&Text::new(app, " ".repeat(2 + STATE_COLUMNS)).shrink(0.0).wrap(WrapMode::None));
            below.add(
                &Text::new(app, cut_end(app, &one_line(app, &said), rest))
                    .fg(toned(&theme, said_tone))
                    .wrap(WrapMode::None),
            );
            self.window.row(&line, at);
            self.window.row(&below, at);
            self.rows.add(&line);
            self.rows.add(&below);
        }
    }

    fn draw_form(&self, app: &App, offered: &Offered, inside: usize) {
        let theme = app.theme();
        let Some(form) = self.tasks.form() else { return };
        let value_room = inside.saturating_sub(2 + LABEL_COLUMNS);
        let shown = form.fields(offered);
        for FieldRow { field, row, mark, label, value } in &self.field_rows {
            let chosen = *field == form.field();
            row.visible(shown.contains(field));
            mark.set_text(if chosen { "› " } else { "  " });
            label.fg(if chosen { theme.foreground } else { theme.muted });
            let Some(text) = form.value(*field, offered, |name| one_line(app, name)) else { continue };
            let text = if chosen { format!("‹ {text} ›") } else { text };
            value.set_text(cut_end(app, &text, value_room));
        }
        let on_days = form.field() == Field::Days;
        for (day, text) in self.day_texts.iter().enumerate() {
            text.fg(if form.day_on(day) { theme.foreground } else { theme.muted });
            text.bg(if on_days && day == form.day() { theme.highlight_bg } else { theme.background });
        }
        self.hint.set_text(cut_end(app, form.field().hint(), inside));
    }
}

fn offered(on: Machine, around: &dyn DialogSurroundings) -> Offered {
    Offered::new(around.list().on(on).projects(), around.model().models_on(on, WORKFLOW_AGENT))
}

impl Dialog for Schedules {
    fn has_input(&self) -> bool {
        self.tasks.form().is_some() && (!self.prompt.value().is_empty() || !self.name.value().is_empty())
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the scheduled tasks", self.named.all())
    }

    /// The tasks are followed from the first time the view shows on a machine.
    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        let on = around.on();
        if around.reachable() {
            // Not sent stays unfollowed, and is asked again the next time the view shows.
            let _ = around.daemons().follow_schedules(on);
            around.daemons().ask_models(on, WORKFLOW_AGENT.to_owned());
        }
        if self.tasks.on() != on {
            self.tasks.show_on(on, around.daemons().schedules(on));
            self.confirming = None;
            self.form.visible(false);
        }
        self.view.visible(true);
        Dialog::draw(self, app, around);
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.tasks.hide();
        self.confirming = None;
        self.form.visible(false);
    }

    fn shown_again(&mut self, _: &App) {
        if let Some(confirming) = &mut self.confirming {
            confirming.choice.reset();
        }
    }

    fn key(&mut self, app: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if self.passes(key) {
            return DialogOutcome::Passed;
        }
        let on = self.tasks.on();
        let (offered, here) = (offered(on, around), around.here().2.map(|project| project.id));
        let now = around.now().saturating_mul(1_000);
        match Schedules::key(self, app, key, &offered, here, now, around.reachable()) {
            Some(SchedulesChoice::Back) => return DialogOutcome::Settings(None),
            Some(SchedulesChoice::Act(act)) => {
                let ticket = around.daemons().act_on_schedule(on, act.clone()).ok();
                if let Some(ticket) = ticket {
                    around.hear(ticket);
                }
                self.sent(&act, ticket);
            }
            None => {}
        }
        DialogOutcome::Took
    }

    /// A task takes the mark and no more, since each of the keys named does something else with it.
    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        let Some(pointed) = self.form_rows.pointed(row) else {
            let at = self.window.pointed(row).filter(|_| self.confirming.is_none())?;
            if self.tasks.form().is_some() {
                return None;
            }
            self.tasks.point(at);
            return Some(PointerAction::Marked);
        };
        let form = self.tasks.form_mut()?;
        let press = match pointed {
            FormRow::Field(field) => form.choose(field).then_some(field.turns().then_some("right")),
            FormRow::Day(day) => form.choose_day(day).then_some(Some("space")),
        }?;
        self.focus(app);
        Some(press.and_then(key_named).map_or(PointerAction::Marked, PointerAction::Press))
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let on = self.tasks.on();
        let offered = offered(on, around);
        let machine = around.machine_named(app, on);
        let now = around.now().saturating_mul(1_000);
        Schedules::draw(self, app, &offered, machine.as_deref(), now, around.down());
    }
}

/// It hears what came of each act it asked, a link dropped first among them.
impl Feature for Schedules {
    /// Lists the tasks of its machine whenever they differ from what it last listed, shown or not, so that a page
    /// reopened shows what changed while it was away. `shown` lists the new machine's as it moves there, so what was
    /// listed is always of `self.on`.
    fn refresh(&mut self, _: &App, cx: &mut dyn Context) -> bool {
        let listed = self.tasks.refresh(cx.daemons().schedules(self.tasks.on()));
        if listed {
            self.still_asks();
        }
        let workflows_at = cx.daemons().models().listed_at(self.tasks.on(), WORKFLOW_AGENT);
        let named = self.workflows_at != workflows_at;
        self.workflows_at = workflows_at;
        listed || named
    }

    fn heard(&mut self, _: &App, ticket: Ticket, _: Machine, answer: Answer, _: &mut dyn Context) {
        let refused = match answer {
            Answer::Response(Response::Schedule(ScheduleResponse::Acted(acted))) => acted.err(),
            Answer::Dropped => Some(DROPPED.to_owned()),
            _ => return,
        };
        self.acted(ticket, refused.as_deref());
    }
}
#[cfg(test)]
mod tests {
    use crate::testing::{EPOCH, PROJECT, in_settings, listing, project, project_of, settled, threads};
    use lithium_protocol::request;
    use lithium_protocol::{ClientMessage, Project, Schedule, ScheduleAct, ScheduleList, WorkspaceUpdate};

    #[test]
    fn a_time_typed_for_a_task_that_runs_once_is_read_in_the_daemons_time_zone() {
        let (app, sent) = listing(100, 20, threads());
        in_settings(&app, &["Scheduled tasks"]);
        app.proxy().send(ScheduleList { tasks: Vec::new(), time_zone: "Asia/Tokyo".to_owned() }).unwrap();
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
        let Some(ClientMessage::Schedule(request::Schedule { act: ScheduleAct::Add { task }, .. })) = sent.last()
        else {
            panic!("no task was sent: {sent:?}");
        };
        assert_eq!(task.schedule, Schedule::Once { run_at: (EPOCH + 86_400) * 1_000 });
        assert_eq!(task.prompt, "Ship the release");
    }

    #[test]
    fn a_task_is_saved_in_the_project_the_form_showed_though_the_projects_reorder_meanwhile() {
        let (app, sent) = listing(100, 20, threads());
        in_settings(&app, &["Scheduled tasks"]);
        app.proxy().send(ScheduleList { tasks: Vec::new(), time_zone: "UTC".to_owned() }).unwrap();
        settled(&app);
        app.press("n");
        app.type_text("Ship the release");
        let site = Project { active: Some(EPOCH * 1_000), ..project("/srv/site") };
        app.proxy().send(WorkspaceUpdate::ProjectListed { project: site }).unwrap();
        settled(&app);
        app.press("enter");

        let sent = sent.borrow();
        let Some(ClientMessage::Schedule(request::Schedule { act: ScheduleAct::Add { task }, .. })) = sent.last()
        else {
            panic!("no task was sent: {sent:?}");
        };
        assert_eq!(task.project, project_of(PROJECT));
    }
}
