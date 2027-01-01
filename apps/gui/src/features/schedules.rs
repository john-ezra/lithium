//! Scheduled tasks, shown in Settings' place as the terminal interface shows them from Settings > Scheduled tasks: the
//! tasks of the page's machine, each run now, paused or resumed, and deleted once confirmed, and a form a new one is
//! made in. Which tasks show, what each key does, what the form offers and refuses and every word said are the client
//! library's, in [`lithium_client::schedules`]; this draws them and holds what is typed in the form's fields.

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Confirmation, Feature, Heard, Opening, Place, View};
use crate::keys::{self, DialogKind, Hint, Owner};
use crate::look::{self, Look, MARGIN, TEXT, UNIT};
use crate::parts::{self, Edge, Icon, Lit};
use crate::shown::Showing;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    Keystroke, ParentElement, Pixels, Render, ScrollHandle, StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use gpui_component::input::{Input, InputState};
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::{ScheduleAct, ScheduleId, WORKFLOW_AGENT};
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::palette::Tone;
use lithium_client::response::Response;
use lithium_client::response::schedule::ScheduleResponse;
use lithium_client::schedules::{
    Chosen, DELETE_CHOICES, Field, Offered, Tasks, Typed, WEEKDAYS, delete_question, last_run, under, when,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How often the times said of the tasks are said again, as the terminal ages them.
const AGES_EVERY: Duration = Duration::from_secs(30);
/// A field's name, beside its value.
const LABEL: Pixels = px(96.);
/// The field a count of minutes is typed in.
const EVERY: Pixels = px(72.);

pub struct Schedules {
    focus: FocusHandle,
    scroll: ScrollHandle,
    tasks: Tasks<Ticket>,
    prompt: Entity<InputState>,
    name: Entity<InputState>,
    time: Entity<InputState>,
    when: Entity<InputState>,
    every: Entity<InputState>,
    /// The task whose deletion was asked to be confirmed.
    deleting: Option<ScheduleId>,
    _ages: Task<()>,
}

/// Milliseconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

/// The project of the page shown: its thread's, or the one its new thread's folder is.
pub(super) fn page_project(cx: &App) -> Option<ProjectAt> {
    let snapshot = Daemons::global(cx).snapshot();
    match Showing::global(cx).page() {
        Page::Thread(at) => snapshot.thread(at).map(|of| ProjectAt::new(at.machine, of.thread().project)),
        Page::New(machine) => {
            let project = snapshot.list().project_in(machine, &snapshot.new_thread().choices.folder)?.id;
            Some(ProjectAt::new(machine, project))
        }
    }
}

/// The projects on the machine a task can run in, in the list's order, and their workflows.
fn offered_on(on: Machine, cx: &App) -> Offered {
    let snapshot = Daemons::global(cx).snapshot();
    if !snapshot.roster().hosts_projects(on) {
        return Offered::default();
    }
    Offered::new(snapshot.list().projects_on(on), snapshot.models(on, WORKFLOW_AGENT.to_owned()))
}

impl Schedules {
    fn on(&self) -> Machine {
        self.tasks.on()
    }

    fn input(&self, field: Field) -> Option<&Entity<InputState>> {
        match field {
            Field::Prompt => Some(&self.prompt),
            Field::Name => Some(&self.name),
            Field::Time => Some(&self.time),
            Field::When => Some(&self.when),
            Field::Every => Some(&self.every),
            Field::Project | Field::Runs | Field::Workspace | Field::Repeats | Field::Days => None,
        }
    }

    fn typed(&self, cx: &App) -> Typed {
        let read = |input: &Entity<InputState>| input.read(cx).value().to_string();
        Typed {
            prompt: read(&self.prompt),
            name: read(&self.name),
            time: read(&self.time),
            when: read(&self.when),
            every: read(&self.every),
        }
    }

    /// The keys go to the field chosen, where it is typed in, and else to the dialog.
    fn focus_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.tasks.form().and_then(|form| self.input(form.field()));
        match field {
            Some(input) => window.focus(&input.focus_handle(cx), cx),
            None => window.focus(&self.focus, cx),
        }
    }

    fn chosen(&mut self, chosen: Option<Chosen>, window: &mut Window, cx: &mut Context<Self>) {
        match chosen {
            Some(Chosen::Act(act)) => self.send(act, cx),
            Some(Chosen::Back) => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Settings))),
            Some(Chosen::Delete(task)) => {
                self.deleting = Some(task.id);
                let question = delete_question(&look::one_line(&task.title));
                cx.emit(Ask::Confirm(Confirmation::new(question, "", DELETE_CHOICES)));
            }
            Some(Chosen::Begun(typed)) => {
                let fields = [
                    (&self.prompt, typed.prompt),
                    (&self.name, typed.name),
                    (&self.time, typed.time),
                    (&self.when, typed.when),
                    (&self.every, typed.every),
                ];
                for (input, value) in fields {
                    input.update(cx, |input, cx| input.set_value(value, window, cx));
                }
            }
            Some(Chosen::Ended) | None => {}
        }
        self.focus_field(window, cx);
    }

    fn send(&mut self, act: ScheduleAct, cx: &mut Context<Self>) {
        let ticket = Daemons::global(cx).client().map(|client| client.act_on_schedule(self.on(), act.clone()));
        self.tasks.sent(&act, ticket);
    }

    /// Follows the machine's tasks, which the library then holds, and lists them.
    fn follow(&mut self, cx: &App) {
        let daemons = Daemons::global(cx);
        let on = Showing::global(cx).machine();
        if daemons.reaches(on)
            && let Some(client) = daemons.client()
        {
            client.follow_schedules(on);
            client.ask_models(on, WORKFLOW_AGENT.to_owned());
        }
        let held = daemons.snapshot().schedules(on);
        self.tasks.show_on(on, held.as_ref());
        self.tasks.refresh(held.as_ref());
    }

    fn title(&self, cx: &App) -> String {
        let roster = Daemons::global(cx).snapshot().roster();
        let machine = roster.several().then(|| roster.name(self.on()));
        self.tasks.heading(machine.as_deref())
    }

    fn beside(&self, cx: &App) -> String {
        let down = Daemons::global(cx).down_word(self.on(), cx).map(|(word, _)| word);
        self.tasks.beside(down)
    }

    fn list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.tasks.tasks().is_empty() {
            return vec![dialog::said(self.tasks.empty(), cx).into_any_element()];
        }
        let (zone, now, offered) = (self.tasks.zone().clone(), now(), offered_on(self.on(), cx));
        let tasks = self.tasks.tasks().iter().enumerate();
        tasks
            .map(|(at, task)| {
                let on = dialog::lit(at == self.tasks.cursor());
                // How its last run went, where it has run: a word that has to be seen, in the tone it is told in.
                let (state, tone) = last_run(task);
                let state = (!state.is_empty()).then(|| parts::tag(tone, cx).child(state));
                let name = div()
                    .flex()
                    .items_center()
                    .gap(UNIT * 2.)
                    .child(div().min_w_0().truncate().child(look::one_line(&task.title)))
                    .children(state);
                let (said, said_tone) = under(task, &offered);
                let under = dialog::under(look::one_line(&said), on, cx);
                let under = if said_tone == Tone::Muted { under } else { under.text_color(look::tone(said_tone, cx)) };
                dialog::row(("task", at), on, name, Some(when(task, &zone, now).into()), cx)
                    .child(under)
                    .on_click(cx.listener(move |schedules, _, window, cx| {
                        schedules.tasks.point(at);
                        window.focus(&schedules.focus, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// The form's fields, one under another: each named at the left, and at the right what it holds. What is typed
    /// stands in a text field, and so does a value the keys turn, between the marks of that while it has the keys; the
    /// field the keys are on has the edge that tells so.
    fn form(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(form) = self.tasks.form() else { return Vec::new() };
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let offered = offered_on(self.on(), cx);
        let mut rows: Vec<AnyElement> = form
            .fields(&offered)
            .into_iter()
            .map(|field| {
                let chosen = field == form.field();
                let boxed = || {
                    let edge = if chosen { Edge::Keyed } else { Edge::Rest };
                    dialog::line(edge, cx).gap(UNIT * 2.)
                };
                let typed = |input: &Entity<InputState>| {
                    div().flex_1().min_w_0().child(Input::new(input).appearance(false).px_0())
                };
                let value: AnyElement = match (field, self.input(field)) {
                    (Field::Days, _) => self.days(cx).into_any_element(),
                    (Field::Every, Some(input)) => div()
                        .flex()
                        .items_center()
                        .gap(UNIT * 2.)
                        .child(boxed().w(EVERY).child(typed(input)))
                        .child(div().text_color(tones.note).child("minutes"))
                        .into_any_element(),
                    (_, Some(input)) => boxed().child(typed(input)).into_any_element(),
                    (_, None) => {
                        let value = form.value(field, &offered, look::one_line).unwrap_or_default();
                        let turn = |turns: Icon| chosen.then(|| parts::small_icon(turns, colors.muted));
                        boxed()
                            .children(turn(Icon::Earlier))
                            .child(div().min_w_0().truncate().child(value))
                            .children(turn(Icon::Later))
                            .into_any_element()
                    }
                };
                let label = div()
                    .w(LABEL)
                    .flex_none()
                    .text_color(if chosen { colors.foreground } else { tones.note })
                    .child(field.label());
                div()
                    .id(("field", field as usize))
                    .flex_none()
                    .px(MARGIN)
                    .py(UNIT)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(label)
                    .child(div().flex_1().min_w_0().child(value))
                    .on_click(cx.listener(move |schedules, _, window, cx| {
                        let offered = offered_on(schedules.on(), cx);
                        if let Some(form) = schedules.tasks.form_mut()
                            && form.choose(field)
                            && field.turns()
                        {
                            form.turn(1, &offered);
                        }
                        schedules.focus_field(window, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let hint = form.field().hint();
        if !hint.is_empty() {
            rows.push(dialog::said(hint, cx).into_any_element());
        }
        rows
    }

    /// Each day, ticked and bright where it is on, the one the keys are on lit while the days are chosen. A click turns
    /// one on or off.
    fn days(&self, cx: &mut Context<Self>) -> Div {
        let Some(form) = self.tasks.form() else { return div() };
        let on_days = form.field() == Field::Days;
        let days = WEEKDAYS.iter().enumerate().map(|(day, name)| {
            let lit = if on_days && day == form.day() { Lit::Marked } else { Lit::No };
            let (tick, ink) = match form.day_on(day) {
                true => (Icon::Ticked, lit.ink(cx)),
                false => (Icon::Unticked, lit.note(cx)),
            };
            parts::row(lit, cx)
                .id(("day", day))
                .flex_none()
                .gap(UNIT * 1.5)
                .cursor_pointer()
                .text_color(ink)
                .child(parts::small_icon(tick, ink))
                .child(*name)
                .on_click(cx.listener(move |schedules, _, window, cx| {
                    if let Some(form) = schedules.tasks.form_mut()
                        && form.choose_day(day)
                    {
                        form.toggle_day();
                    }
                    schedules.focus_field(window, cx);
                    cx.notify();
                }))
        });
        div().flex().flex_wrap().children(days)
    }
}

/// Why the act sent was not done, `None` where it was; nothing where the outcome tells nothing of it.
fn refused(outcome: &Outcome) -> Option<Option<String>> {
    match outcome {
        Outcome::Response(Response::Schedule(ScheduleResponse::Acted(acted))) => Some(acted.clone().err()),
        Outcome::Response(Response::Refused(why)) => Some(Some(why.clone())),
        Outcome::NotSent(not_sent) => Some(Some(not_sent.to_string())),
        Outcome::Dropped => Some(Some(DROPPED.to_owned())),
        _ => None,
    }
}

impl View for Schedules {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Schedules)];

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::typed(keystroke, false) else { return false };
        if self.tasks.form().is_some_and(|form| form.passes(&press)) {
            return false;
        }
        let on = self.on();
        let (offered, now) = (offered_on(on, cx), now());
        let here = page_project(cx).filter(|at| at.machine == on).map(|at| at.id);
        let reachable = Daemons::global(cx).reaches(on);
        let typed = self.typed(cx);
        let chosen = self.tasks.key(&press, &offered, here, now, reachable, || typed);
        self.chosen(chosen, window, cx);
        cx.notify();
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        self.tasks.keys().to_vec()
    }

    fn has_input(&self, cx: &App) -> bool {
        let typed = |input: &Entity<InputState>| !input.read(cx).value().is_empty();
        self.tasks.form().is_some() && (typed(&self.prompt) || typed(&self.name))
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        let field = self.tasks.form().and_then(|form| self.input(form.field()));
        Some(field.map_or_else(|| self.focus.clone(), |input| input.focus_handle(cx)))
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                let Some(refused) = refused(outcome) else { return };
                let saving = self.tasks.form().is_some();
                if self.tasks.acted(*ticket, refused.as_deref()) {
                    if saving && self.tasks.form().is_none() {
                        self.focus_field(window, cx);
                    }
                    cx.notify();
                }
            }
            Heard::Notice(Notice::Changed(Part::Schedules)) => {
                if self.tasks.refresh(Daemons::global(cx).snapshot().schedules(self.on()).as_ref()) {
                    if self.deleting.is_some_and(|id| !self.tasks.tasks().iter().any(|task| task.id == id)) {
                        self.deleting = None;
                    }
                    cx.notify();
                }
            }
            Heard::Notice(Notice::Changed(Part::Machines | Part::List | Part::Models)) | Heard::Link => {
                // A machine come back is followed again; the library keeps following it from the first asking.
                cx.notify();
            }
            Heard::Confirmed(1) => {
                let Some(task) = self.deleting.take() else { return };
                let chosen = self.tasks.delete(task, Daemons::global(cx).reaches(self.on()));
                self.chosen(chosen, window, cx);
                cx.notify();
            }
            _ => {}
        }
    }

    /// Lists the page's machine's tasks, following them from the first time it shows there.
    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.tasks.hide();
        self.deleting = None;
        self.follow(cx);
        self.scroll.scroll_to_item(0);
        window.focus(&self.focus, cx);
        cx.notify();
    }
}

impl Feature for Schedules {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = || cx.new(|cx| InputState::new(window, cx));
        let (prompt, name, time, when, every) = (field(), field(), field(), field(), field());
        let ages = cx.spawn(async move |schedules, cx| {
            loop {
                cx.background_executor().timer(AGES_EVERY).await;
                if schedules.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            tasks: Tasks::default(),
            prompt,
            name,
            time,
            when,
            every,
            deleting: None,
            _ages: ages,
        }
    }
}

impl gpui::EventEmitter<Ask> for Schedules {}

impl Render for Schedules {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let rows = if self.tasks.form().is_some() { self.form(cx) } else { self.list(cx) };
        let list = dialog::page("schedules", &self.scroll, window).children(rows);
        let said = self.tasks.said().map(|said| dialog::said(said.to_owned(), cx).text_color(colors.error));
        dialog::frame(self.title(cx), Some(self.beside(cx)), cx)
            .track_focus(&self.focus)
            .text_size(TEXT)
            .child(list)
            .children(said)
    }
}
