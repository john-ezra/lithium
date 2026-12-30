//! Group membership, pairing and the connection settings of one machine: the group's
//! members, this machine's kind and how it can be reached, a member's connections and switches, and adding a machine by
//! a Tailscale device or a code. What it shows, what its keys do, what it asks and the words of each are the client
//! library's ([`lithium_client::machines_page`]); this draws its lines, hands it the keys, and asks the shell to
//! confirm what cannot be taken back.
//!
//! A pairing code is a secret while it lives. The library holds the one made here while the page shows it, and what
//! is typed where a code goes, which no text field sees; a click on the code or a pairing link copies it, as selecting
//! it in a terminal does. Nothing of either is noted, logged or kept, and a phone's link is drawn as a QR code for
//! only as long as it is good.

use super::settings::{Menu, Menus, select};
use crate::daemons::{Daemons, Link};
use crate::dialog;
use crate::feature::{Ask, Confirmation, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{self, Command, DialogKind, Hint, Owner};
use crate::look::{self, CHOICE, DETAIL, LINE, Look, MARGIN, TEXT, UNIT};
use crate::parts::{self, Lit};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, Div, EventEmitter, FocusHandle, InteractiveElement, IntoElement,
    Keystroke, ParentElement, Pixels, Render, ScrollHandle, StatefulInteractiveElement, Styled, Task, Window, canvas,
    div, fill, point, px, size,
};
use lithium_client::client::{Client, Notice, Outcome, Part, Snapshot, Ticket};
use lithium_client::daemons::{MachinesListed, Reachability};
use lithium_client::data::{Phones, ReleaseAction};
use lithium_client::home::pairing_title;
use lithium_client::keys::{Key, KeyCode, Modifiers, Press};
use lithium_client::link::Disconnected;
use lithium_client::machine::Machine;
use lithium_client::machines_page::{self, Asked, Asking, Cell, Leave, Line, Mark, Qr, Row, Switch};
use lithium_client::palette::Tone;
use lithium_client::revision::Revision;
use lithium_client::settings::{Fit, Section};
use lithium_client::welcome::Setup;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How wide a setting's name is set, so that the values beside the names line up.
const NAMES: Pixels = px(200.);

/// How often the page counts down a code and how long a connection has stood, while it shows.
const TICK: Duration = Duration::from_secs(1);

pub struct Machines {
    focus: FocusHandle,
    scroll: ScrollHandle,
    model: machines_page::MachinesPage<Ticket>,
    connection: Option<Machine>,
    menu: Option<Menu>,
    /// Said under the lines once a click copied the code or a link, until the next key or the code is gone.
    copied: bool,
    /// When the page was last drawn: the ticks stop once it no longer is, as it no longer shows.
    drawn: Instant,
    ticking: Option<Task<()>>,
}

/// What the page asks, through the client, and what it reads of the snapshot.
struct Asks<'a> {
    client: &'a Client,
    snapshot: &'a Snapshot,
}

impl Asking for Asks<'_> {
    type Ticket = Ticket;

    fn ask(&mut self, asked: Asked) -> Ticket {
        let client = self.client;
        match asked {
            Asked::Refresh => client.refresh_machines(),
            Asked::Devices => client.list_tailnet(),
            Asked::Allow(name, kind) => client.make_pairing_code(name, kind),
            Asked::Approve(request, kind) => client.approve_pairing(request.id, kind),
            Asked::InspectPairing { name, link } => client.inspect_pairing(name, link),
            Asked::Discover => client.discover(),
            Asked::ConfirmPairing(plan) => client.confirm_pairing(plan),
            Asked::Hub(action) => client.hub(action),
            Asked::Forget(name) => client.forget_machine(name),
            Asked::Switch { name, on } => client.switch_machine(name, on),
            Asked::SetLan(on) => client.set_lan(on),
            Asked::SetReachability(by) => client.set_reachability(by),
            Asked::SetKind { machine, kind } => client.set_kind(machine, kind),
            Asked::Revoke(machine, code) => client.revoke_pairing_code(machine, code),
            Asked::AllowPhone(machine) => client.make_phone_code(machine, None),
            Asked::ForgetPhone(machine, name) => client.forget_phone(machine, name),
        }
    }

    fn stop_hearing(&mut self, ticket: Ticket) {
        self.client.stop_hearing(ticket);
    }

    fn release_status(&mut self) -> Ticket {
        self.client.manage_release(None, ReleaseAction::Status)
    }

    fn startup(&mut self, machine: Option<String>, enabled: Option<bool>) -> Ticket {
        self.client.startup(machine, enabled)
    }

    fn phones(&mut self, machine: String, known: Option<Phones>) -> Ticket {
        self.client.phones(Some(machine), known)
    }

    fn group_told(&mut self) -> (Revision, Revision) {
        self.snapshot.group_told()
    }

    fn machines_listed(&mut self) -> Option<MachinesListed> {
        self.snapshot.machines_listed()
    }

    fn reachability(&mut self) -> Option<Reachability> {
        self.snapshot.reachability()
    }
}

/// A name on one line, and a reason as it is, which its line wraps.
struct DesktopFit;

impl Fit for DesktopFit {
    fn one_line(&self, text: &str) -> String {
        look::one_line(text)
    }

    fn wrapped(&self, text: &str) -> Vec<String> {
        vec![self.one_line(text)]
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs())
}

impl Machines {
    /// Runs `ask` with what the page asks through, once the client has started.
    fn with<R>(
        &mut self,
        cx: &App,
        ask: impl FnOnce(&mut machines_page::MachinesPage<Ticket>, &mut Asks) -> R,
    ) -> Option<R> {
        let daemons = Daemons::global(cx);
        let client = daemons.client()?;
        Some(ask(&mut self.model, &mut Asks { client, snapshot: daemons.snapshot() }))
    }

    /// A question the library asks to confirm goes to the shell, which asks it over everything.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(asked) = self.model.confirming(&DesktopFit) {
            self.model.ask_apart();
            let choices = asked.choices();
            cx.emit(Ask::Confirm(Confirmation::new(asked.question, asked.says, choices)));
        }
    }

    fn press(&mut self, press: &Press, cx: &mut Context<Self>) {
        self.copied = false;
        // As the terminal does after every event, what moved is taken and what the page shows now is read.
        let leave = self
            .with(cx, |model, asks| {
                let leave = model.key(press, asks);
                model.follow(asks);
                leave
            })
            .flatten();
        self.confirm(cx);
        self.leave(leave, cx);
        self.scroll_to_cursor();
        cx.notify();
    }

    fn leave(&mut self, leave: Option<Leave>, cx: &mut Context<Self>) {
        match leave {
            None => {}
            Some(Leave::Back) => match self.model.from_settings() {
                true => cx.emit(Ask::PutUp(
                    self.connection.map_or(Opening::Plain(DialogKind::Settings), Opening::SettingsBack),
                )),
                false if crate::preferences::setup(cx) == Some(Setup::Welcome) => {
                    cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Welcome)));
                }
                false => cx.emit(Ask::Close),
            },
            Some(Leave::CopyLink) => self.model.copy_link(|link| {
                cx.write_to_clipboard(ClipboardItem::new_string(link.to_owned()));
                true
            }),
            Some(Leave::Updates) => cx.emit(Ask::PutUp(Opening::Settings(Section::Updates))),
        }
    }

    /// The row the cursor is on comes into view, with the line over it where going up.
    fn scroll_to_cursor(&self) {
        let lines = self.model.lines(&DesktopFit, &|_| None);
        if let Some(at) = lines.iter().position(chosen) {
            self.scroll.scroll_to_item(at.saturating_sub(1));
            self.scroll.scroll_to_item(at);
        }
    }

    /// Counts down while the page is drawn, and stops once it has not been for a while, as it is put away.
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.drawn = Instant::now();
        self.ticking = Some(cx.spawn(async move |page, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let shown = page.update(cx, |page, cx| {
                    let shown = page.drawn.elapsed() < TICK * 3;
                    if shown {
                        cx.notify();
                    }
                    shown
                });
                if !matches!(shown, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn line(&self, at: usize, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let row = |mark: &Mark, chosen: bool, name: AnyElement, cx: &mut Context<Self>| {
            let mark = mark.clone();
            dialog::row(("machines", at), chosen, name, None, cx).on_click(cx.listener(move |page, _, window, cx| {
                window.focus(&page.focus, cx);
                if page.model.point(&mark) {
                    page.press(&Press::of(Key::new(KeyCode::Enter, Modifiers::NONE)), cx);
                }
            }))
        };
        match line {
            Line::Machine { mark, chosen, name, beside, right } => {
                let on = dialog::lit(*chosen && mark.is_some());
                let name = div()
                    .flex()
                    .items_center()
                    .gap(UNIT * 4.)
                    .child(div().w(NAMES).flex_none().truncate().child(name.clone()))
                    .child(div().flex_1().min_w_0().truncate().children(beside.as_ref().map(|said| cell(said, on, cx))))
                    .children(right.as_ref().map(|stands| parts::tag(stands.tone, cx).child(stands.text.clone())))
                    .into_any_element();
                match mark {
                    Some(mark) => row(mark, *chosen, name, cx).into_any_element(),
                    None => {
                        let unmarked =
                            div().flex_none().h(CHOICE).px(MARGIN).flex().items_center().text_color(tones.rest);
                        unmarked.child(div().flex_1().min_w_0().child(name)).into_any_element()
                    }
                }
            }
            Line::Setting { mark, chosen, name, cells, .. } => {
                let on = dialog::lit(*chosen);
                let value = cells.first();
                let control = match mark {
                    Mark::Row(action) if let Some(enabled) = self.model.switch(action) => {
                        Some(parts::switch(enabled, cx))
                    }
                    Mark::Row(Row::Reachable | Row::Kind | Row::Switch(Switch::Kind)) => {
                        value.map(|state| select(state.text.clone(), false, cx))
                    }
                    Mark::Row(Row::Switch(Switch::Remove)) => None,
                    _ => value.map(|state| cell(state, on, cx)),
                };
                let detail = cells.get(usize::from(control.is_some())).filter(|cell| !cell.text.is_empty());
                let label = div()
                    .flex()
                    .gap(UNIT * 2.)
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .children(control)
                    .into_any_element();
                let detail = detail.map(|note| parts::aside(note.text.clone(), cx).text_color(colors.muted).pb(UNIT));
                row(mark, *chosen, label, cx).py(UNIT).children(detail).into_any_element()
            }
            Line::Detail { name, value } => div()
                .flex_none()
                .pl(dialog::set_in())
                .pr(MARGIN)
                .flex()
                .gap(UNIT * 4.)
                .line_height(DETAIL)
                .child(
                    div().w(NAMES - dialog::set_in() + MARGIN).flex_none().text_color(tones.note).child(name.clone()),
                )
                .child(div().min_w_0().truncate().text_color(tones.rest).child(value.clone()))
                .into_any_element(),
            Line::Action { mark, chosen, name } => {
                row(mark, *chosen, div().child(name.clone()).into_any_element(), cx).into_any_element()
            }
            Line::Value { mark, chosen, in_force, name } => {
                let name = dialog::valued(dialog::lit(*chosen), *in_force, name.clone(), "", cx).into_any_element();
                row(mark, *chosen, name, cx).into_any_element()
            }
            // What it heads is named in the weight that sets a heading apart, and what is said beside that is a note.
            Line::Heading { cells, right } => {
                let mut cells = cells.iter();
                let first = cells.next().map(|first| look::heading(first.text.clone()).flex_none());
                div()
                    .flex_none()
                    .min_h(CHOICE)
                    .px(MARGIN)
                    .flex()
                    .items_center()
                    .gap(UNIT * 2.5)
                    .text_color(colors.foreground)
                    .children(first)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .gap(UNIT * 2.5)
                            .children(cells.map(|said| cell(said, Lit::No, cx))),
                    )
                    .children(right.as_ref().map(|stands| parts::tag(stands.tone, cx).child(stands.text.clone())))
                    .into_any_element()
            }
            Line::Said { text, indent, tone } => div()
                .flex_none()
                .pl(if *indent == 0 { MARGIN } else { dialog::set_in() })
                .pr(MARGIN)
                .line_height(LINE)
                .text_color(look::tone(*tone, cx))
                .child(text.clone())
                .into_any_element(),
            Line::Gap => div().flex_none().h(UNIT * 2.).into_any_element(),
            // A secret is read as it is printed and copied whole, so it sits in a well, and a click on the well copies
            // it.
            Line::Secret { text, code } => {
                let copied = text.clone();
                let secret = parts::well(cx)
                    .id(("secret", at))
                    .min_w_0()
                    .px(UNIT * 2.)
                    .py(UNIT)
                    .line_height(LINE)
                    .font_family(look.mono.clone())
                    .text_size(look::CODE)
                    .text_color(if *code { colors.foreground } else { tones.rest })
                    .cursor_pointer()
                    .child(text.clone())
                    .on_click(cx.listener(move |page, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        page.copied = true;
                        cx.notify();
                    }));
                div().flex_none().pl(dialog::set_in()).pr(MARGIN).py(UNIT).flex().child(secret).into_any_element()
            }
            Line::Qr(code) => div()
                .flex_none()
                .pl(dialog::set_in())
                .pr(MARGIN)
                .py(UNIT)
                .flex()
                .child(squares(code))
                .into_any_element(),
        }
    }
}

/// A QR code, black on white whatever the theme, as a camera needs. A square is one [`UNIT`] wide, which is a whole
/// number of the screen's own pixels at every scale a desktop offers, so that no seam shows between two of them.
fn squares(code: &Qr) -> Div {
    let (code, side) = (code.clone(), UNIT * code.side() as f32);
    let dark = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            for (down, row) in code.rows().enumerate() {
                // A run of dark squares is painted as one.
                let mut from = 0;
                for run in row.chunk_by(|a, b| a == b) {
                    if run[0] {
                        let at = point(bounds.origin.x + UNIT * from as f32, bounds.origin.y + UNIT * down as f32);
                        window.paint_quad(fill(Bounds::new(at, size(UNIT * run.len() as f32, UNIT)), gpui::black()));
                    }
                    from += run.len();
                }
            }
        },
    );
    div().flex_none().size(side).rounded(look::round::BLOCK).bg(gpui::white()).child(dark.size_full())
}

/// What a row lit so says beside its name, in the tone the library tells it in: the row's own ink where that is the
/// text's, the row's note where it is muted, and else the palette's color for it.
fn cell(cell: &Cell, on: Lit, cx: &App) -> Div {
    let said = div().flex_none().child(cell.text.clone());
    match cell.tone {
        Tone::Foreground => said,
        Tone::Muted => said.text_color(on.note(cx)),
        told => said.text_color(look::tone(told, cx)),
    }
}

fn chosen(line: &Line) -> bool {
    match line {
        Line::Machine { chosen, .. }
        | Line::Setting { chosen, .. }
        | Line::Action { chosen, .. }
        | Line::Value { chosen, .. } => *chosen,
        _ => false,
    }
}

impl EventEmitter<Ask> for Machines {}

impl Menus for Machines {
    fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }
    fn menu_mut(&mut self) -> &mut Option<Menu> {
        &mut self.menu
    }
    fn remote(&self) -> Option<Machine> {
        self.connection.filter(|on| *on != Machine::HERE)
    }
    fn switch(&mut self, machine: Machine, window: &mut Window, cx: &mut Context<Self>) {
        self.opened(&Opening::Connection(machine), window, cx);
    }
}

impl View for Machines {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Machines)];

    fn available(&self, command: Command, cx: &App) -> bool {
        let daemons = Daemons::global(cx);
        daemons.link() == Link::Linked
            && lithium_client::pairing::available(command, daemons.snapshot().machines_listed().as_ref())
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        match command {
            Command::Pair => {
                Daemons::global(cx).snapshot().machines_listed().as_ref().map_or("Pair a machine", pairing_title)
            }
            command => keys::entry_of(command).title,
        }
    }

    fn run(&mut self, command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Ask::PutUp(Opening::Pairing(command)));
    }

    fn opened(&mut self, opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.copied = false;
        self.menu = None;
        self.connection = match opening {
            Opening::Connection(machine) => Some(*machine),
            _ => None,
        };
        self.with(cx, |model, asks| match opening {
            Opening::Pairing(command) => model.open(Some(*command), asks),
            Opening::Plain(DialogKind::Machines) => model.open(None, asks),
            Opening::Connection(machine) => model.connection(asks.snapshot.roster().paired_name(*machine), asks),
            _ => {}
        });
        self.confirm(cx);
        self.scroll.scroll_to_item(0);
        window.focus(&self.focus, cx);
        self.tick(cx);
        cx.notify();
    }

    fn put_away(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.with(cx, |model, asks| model.close(asks));
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.menu_key(keystroke, window, cx) {
            return true;
        }
        let Some(press) = keys::typed(keystroke, false) else { return true };
        if press.matches("ctrl+v") {
            if let Some(text) = cx.read_from_clipboard().and_then(|clipboard| clipboard.text()) {
                self.model.paste(&text);
            }
            cx.notify();
            return true;
        }
        self.press(&press, cx);
        true
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Pair), ..KeyState::default() }
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        self.menu_hints(self.model.hints())
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                let answer = match outcome {
                    Outcome::Response(response) => Some(response.clone()),
                    Outcome::Dropped | Outcome::NotSent(_) | Outcome::Ended => None,
                    Outcome::Taken | Outcome::Sent(_) | Outcome::Draft(_) => return,
                };
                if self.with(cx, |model, asks| model.heard(*ticket, answer, asks, &DesktopFit)) == Some(true) {
                    self.scroll_to_cursor();
                }
                self.confirm(cx);
                if let Some(step) = self.model.take_paired() {
                    let due = crate::preferences::permissions_due(cx);
                    if due {
                        crate::preferences::set_setup(Some(step.clone()), cx);
                    }
                    if step == Setup::Later {
                        cx.emit(Ask::GroupProjects);
                    } else if due {
                        cx.emit(Ask::PutUp(Opening::ResumeSetup));
                    }
                }
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::Group)) => {
                self.with(cx, |model, asks| model.follow(asks));
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::Machines)) => cx.notify(),
            Heard::Link => {
                match Daemons::global(cx).link() {
                    Link::Down(_) => self.model.daemon_lost(),
                    Link::Linked => _ = self.with(cx, |model, asks| model.follow(asks)),
                    Link::Starting => {}
                }
                cx.notify();
            }
            Heard::Confirmed(choice) => {
                self.with(cx, |model, asks| model.confirmed(choice == 1, asks));
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Feature for Machines {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            model: machines_page::MachinesPage::default(),
            copied: false,
            connection: None,
            menu: None,
            drawn: Instant::now(),
            ticking: None,
        }
    }
}

impl Render for Machines {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn = Instant::now();
        self.model.at(now());
        let colors = Look::global(cx).colors;
        let snapshot = Daemons::global(cx).snapshot();
        let machines = snapshot.machines();
        let down = |name: &str| -> Option<Disconnected> {
            machines.iter().find(|state| state.machine != Machine::HERE && state.name == name)?.down.clone()
        };
        let lines = self.model.lines(&DesktopFit, &down);
        let rows: Vec<AnyElement> = lines.iter().enumerate().map(|(at, line)| self.line(at, line, cx)).collect();
        let list = dialog::page("machines-rows", &self.scroll, window).children(rows);
        // What is typed where a code goes is the library's, and no text field's: it is shown in a field's place.
        let prompt = self.model.prompt(&DesktopFit).map(|(question, typed)| {
            div().flex_none().pt(UNIT).pb(UNIT * 2.).child(dialog::typing(Some(&question), typed, cx))
        });
        let notice = match (self.model.notice(), self.copied) {
            (Some((said, refusing)), _) => Some((said, refusing)),
            (None, true) if self.model.counts_down() => {
                // On a machine's connection page the only link is a phone's.
                let next =
                    if self.connection.is_some() { "Open it on the phone" } else { "Paste it on the other machine" };
                Some((format!("Copied. {next} while the code is good."), false))
            }
            (None, _) => None,
        };
        let notice: Option<Div> = notice.map(|(said, refusing)| {
            dialog::said(said, cx).when(refusing, |said| said.text_color(colors.error)).whitespace_normal()
        });
        let title = match self.connection {
            Some(_) => Section::Connection.name(),
            None if self.model.from_settings() => Section::Environments.name(),
            None => "Machines",
        };
        dialog::frame(self.scoped_title(title, window, cx), None::<gpui::SharedString>, cx)
            .track_focus(&self.focus)
            .text_size(TEXT)
            .child(list)
            .children(prompt)
            .children(notice)
    }
}
