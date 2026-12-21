mod chart;
mod figures;
mod spent;

use crate::accounts::{by_provider, provider_name};
use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::{KeysLine, Line as ClickedLine, NamedKeys};
use crate::limits::{self, Gauge, LimitGauges};
use crate::window::Window;
use figures::{Calendar, Figures, Past};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Account, Limits};
use lithium_client::keys::Hint;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::usage::{GroupUsage, UsageResponse};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use spent::{Breakdown, Measure, Spent};
use std::ops::Range;

type Line = Vec<Span<'static>>;

const NOT_YET_KNOWN: &str = "Not yet known. They show once the provider has said them.";
const NOT_AVAILABLE: &str = "Not available. The provider gives none for an API key, which no plan's limits apply \
                             to, or while it is not signed in.";
const NONE_REPORTED: &str = "The provider reported none.";
const NO_SOURCE: &str = "No usage limits available on this machine.";

/// As "100%".
const PERCENT: usize = 4;

const GAP: &str = "  ";

/// Narrower than this, a window's meter is left out.
const METER_LEAST: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    /// T3 Code's default.
    #[default]
    Limits,
    Cost,
    Tokens,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Limits, Self::Cost, Self::Tokens];

    fn name(self) -> &'static str {
        match self {
            Self::Limits => "Limits",
            Self::Cost => "Cost",
            Self::Tokens => "Tokens",
        }
    }

    /// What the key that goes to it is named.
    fn hint(self) -> &'static str {
        match self {
            Self::Limits => "limits",
            Self::Cost => "cost",
            Self::Tokens => "tokens",
        }
    }

    fn measure(self) -> Option<Measure> {
        match self {
            Self::Limits => None,
            Self::Cost => Some(Measure::Cost),
            Self::Tokens => Some(Measure::Tokens),
        }
    }
}

/// What every machine was asked for when the dialog opened, and what has come back.
struct Asked {
    calendar: Calendar,
    group: GroupUsage,
    waiting: Vec<(Ticket, Option<String>)>,
}

impl Asked {
    fn now(around: &mut dyn DialogSurroundings) -> Self {
        let now = i64::try_from(around.now()).ok().and_then(|now| Timestamp::from_second(now).ok());
        let calendar = Calendar::new(&now.unwrap_or_else(Timestamp::now).to_zoned_datetime(TimeZone::system()));
        let (mut waiting, mut group) = (Vec::new(), GroupUsage::default());
        let machines = around.daemons().machines();
        let list = around.daemons().thread_list().read();
        for machine in machines.all() {
            let name = machines.paired_name(machine);
            if machine != Machine::HERE && !list.listed.contains(&machine) {
                group.failed(name, "no figures have been confirmed".into());
                continue;
            }
            match around.daemons().usage(machine, calendar.starts()) {
                Ok(ticket) => {
                    around.hear(ticket);
                    waiting.push((ticket, name));
                }
                Err(error) => group.failed(name, error.to_string()),
            }
        }
        Self { calendar, group, waiting }
    }

    fn sources(&self, app: &App) -> Vec<String> {
        let name = |owner: Option<&str>| one_line(app, owner.unwrap_or("This machine"));
        let missing = self.group.missing().map(|(owner, why)| format!("{} is not included. {why}.", name(owner)));
        let cached = self.group.cached().map(|(owner, at)| {
            format!("{} included from the last listing at {}.", one_line(app, owner), crate::machines::clock(at / 1000))
        });
        let names: Vec<_> = self.waiting.iter().map(|(_, owner)| name(owner.as_deref())).collect();
        let waiting = (!names.is_empty()).then(|| format!("Waiting for {}.", names.join(", ")));
        missing.chain(cached).chain(waiting).collect()
    }
}

/// Choices side by side, each chosen by a click on it.
struct Choices {
    shown: NamedKeys,
    among: u64,
}

impl Choices {
    fn of(clicks: &Clicks, widget: &Text) -> Self {
        let shown = NamedKeys::new(clicks);
        shown.clicked_in(widget);
        Self { shown, among: clicks.rows() }
    }

    /// With `apart` between them.
    fn spans<const N: usize>(&self, app: &App, choices: [Span<'static>; N], apart: &'static str) -> Line {
        let (mut line, mut clicks, mut from) = (Vec::new(), Vec::new(), 0);
        for (at, choice) in choices.into_iter().enumerate() {
            if at > 0 {
                line.push(apart.into());
                from += apart.len();
            }
            let to = from + columns(app, &choice.content);
            clicks.push((from..to, Click::Row(RowClick { among: self.among, at })));
            line.push(choice);
            from = to;
        }
        self.shown.show(vec![ClickedLine::clickable(clicks)]);
        line
    }

    fn none(&self) {
        self.shown.show(Vec::new());
    }

    fn pointed(&self, row: RowClick) -> Option<usize> {
        (row.among == self.among).then_some(row.at)
    }
}

fn choice(name: &'static str, chosen: bool, theme: &Theme) -> Span<'static> {
    if chosen { name.fg(theme.foreground).bold() } else { name.fg(theme.muted) }
}

/// In a box that is lit when chosen. One not chosen keeps the box's room, so that choosing moves none of them.
fn boxed(name: &'static str, chosen: bool, theme: &Theme) -> Span<'static> {
    let name = format!(" {name} ");
    if chosen { name.fg(theme.highlight_fg).bg(theme.highlight_bg).bold() } else { name.fg(theme.muted) }
}

pub struct Usage {
    pub view: View,
    title: Text,
    aside: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    window: Window,
    tabs: Choices,
    pasts: Choices,
    tab: Tab,
    past: Past,
    breakdown: Breakdown,
    /// While the dialog shows.
    asked: Option<Asked>,
}

fn follows_limits(account: &Account) -> bool {
    account.active() && account.limits != Limits::NoSource
}

impl Usage {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let aside = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, Some(&aside), &rows, &keys);
        // Only the view chosen is bold.
        title.attributes(Attributes::NONE);
        // Its box hangs a column into the margin, which leaves the views' names in line with what is under them.
        title.margin_edge(Edge::Left, -1);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        let (tabs, pasts) = (Choices::of(clicks, &title), Choices::of(clicks, &aside));
        let (tab, past, breakdown, asked) = Default::default();
        let room = room.clone();
        Self { view, title, aside, rows, keys, named, room, window, tabs, pasts, tab, past, breakdown, asked }
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        dialog::apply_theme(app, &self.title, Some(&self.aside), &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let theme = app.theme();
        let title = self.tabs.spans(app, Tab::ALL.map(|tab| boxed(tab.name(), tab == self.tab, &theme)), "");
        // A column of the title hangs in the margin, and a column parts it from what is beside it.
        let beside = inside.saturating_sub(title.iter().map(|span| columns(app, &span.content)).sum::<usize>());
        self.title.set_text(title);
        let (mut lines, headings, turned) = match self.tab.measure() {
            Some(measure) => {
                let (lines, turned) = self.spent(app, inside, measure);
                (lines, Vec::new(), turned)
            }
            None => {
                let (lines, headings) = limits_lines(app, inside, around);
                (lines, headings, None)
            }
        };
        let mut hints = vec![Hint::own("tab", self.beside(1).hint())];
        if self.tab.measure().is_some() {
            hints.push(Hint::own("←→", "time"));
        }
        if turned.is_some() {
            let by = if self.breakdown == Breakdown::Model { self.past.by() } else { "by model" };
            hints.push(Hint::own("b", by));
        }
        if lines.len() > usize::from(height).saturating_sub(4) {
            hints.push(Hint::own("↑↓", "scroll"));
        }
        hints.push(Hint::own("esc", "close"));
        self.keys.set_text(self.named.row(app, hints, usize::from(width)));
        self.rows.clear();
        let room = usize::from(height).saturating_sub(3 + self.named.rows());
        let shown = self.window.show(lines.len(), room, None);
        if self.tab.measure().is_some() {
            let pasts = Past::ALL.map(|past| choice(past.name(), past == self.past, &theme));
            self.aside.set_text(self.pasts.spans(app, pasts, GAP));
        } else {
            self.pasts.none();
            // Keep the account above its readings even when its heading has scrolled out of view.
            let continued = headings.into_iter().find(|(range, _)| range.contains(&shown.start)).map(|(_, name)| name);
            let machine = around.machine_named(app, around.on());
            let aside = continued.into_iter().chain(machine).collect::<Vec<_>>().join(" · ");
            self.aside.set_text(cut_end(app, &aside, beside));
        }
        let turned = turned.filter(|turned| shown.contains(turned)).map(|turned| turned - shown.start);
        for (at, line) in lines.drain(shown).enumerate() {
            let line = Text::new(app, line).height(1).padding_x(1).wrap(WrapMode::None);
            if turned == Some(at) {
                self.window.row(&line, ());
            }
            self.rows.add(&line);
        }
    }

    fn spent(&self, app: &App, inside: usize, measure: Measure) -> (Vec<Line>, Option<usize>) {
        let Some(asked) = &self.asked else { return (Vec::new(), None) };
        let quiet = |text: &str| said(app, text, inside);
        let mut lines: Vec<Line> = asked.sources(app).iter().flat_map(|source| quiet(source)).collect();
        if asked.group.reports().len() == 0 {
            return (lines, None);
        }
        if !lines.is_empty() {
            lines.push(vec![]);
        }
        let figures = Figures::of(&asked.calendar, asked.group.reports(), self.past);
        let (past, breakdown) = (self.past, self.breakdown);
        let (more, turned) = Spent { app, inside, figures: &figures, past, measure, breakdown }.lines();
        let turned = turned.map(|turned| lines.len() + turned);
        lines.extend(more);
        (lines, turned)
    }

    fn show_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.window.to_first();
        }
    }

    /// Round from the last to the first.
    fn beside(&self, on: usize) -> Tab {
        let at = Tab::ALL.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        Tab::ALL[(at + on) % Tab::ALL.len()]
    }

    fn turn_breakdown(&mut self) {
        self.breakdown = match self.breakdown {
            Breakdown::Model => Breakdown::Bar,
            Breakdown::Bar => Breakdown::Model,
        };
    }

    fn step_past(&mut self, by: isize) {
        let at = Past::ALL.iter().position(|past| *past == self.past).unwrap_or(0);
        if let Some(past) = at.checked_add_signed(by).and_then(|at| Past::ALL.get(at)) {
            self.past = *past;
        }
    }
}

fn said(app: &App, text: &str, inside: usize) -> Vec<Line> {
    let muted = app.theme().muted;
    wrapped(app, text, inside).into_iter().map(|line| vec![line.fg(muted)]).collect()
}

/// With each account's heading and the lines under it.
fn limits_lines(app: &App, inside: usize, around: &dyn DialogSurroundings) -> (Vec<Line>, Vec<(Range<usize>, String)>) {
    let theme = app.theme();
    let model = around.model();
    let accounts = model.offered(model.on()).map(|offer| offer.accounts).unwrap_or_default();
    let now = around.now();
    let read = |account: Account| {
        let readings = limits::gauges(&account.limits, now, &theme);
        (account, readings)
    };
    let groups: Vec<_> = by_provider(accounts).into_iter().filter(follows_limits).map(read).collect();
    let layout = GaugeLayout::new(app, inside, &groups);
    let mut headings = Vec::new();
    let mut lines = Vec::new();
    let said = |text: &str| said(app, text, inside);
    for (account, readings) in groups {
        let (rows, age) = match readings {
            LimitGauges::Heard { windows, age } if !windows.is_empty() => (layout.rows(app, windows, &theme), age),
            LimitGauges::Heard { .. } => (said(NONE_REPORTED), None),
            LimitGauges::Unknown(_) if account.limits == Limits::NotYetKnown => (said(NOT_YET_KNOWN), None),
            LimitGauges::Unknown(_) => (said(NOT_AVAILABLE), None),
        };
        if !lines.is_empty() {
            lines.push(vec![]);
        }
        let provider = provider_name(&account.provider);
        let mut heading = provider.to_owned();
        if account.name != provider {
            heading.push_str(&format!(" · {}", account.name));
        }
        if let Some(age) = age {
            heading.push_str(&format!(" · {age}"));
        }
        let start = lines.len();
        let heading = one_line(app, &heading);
        lines.extend(wrapped(app, &heading, inside).into_iter().map(|line| vec![line.fg(theme.foreground).bold()]));
        lines.extend(rows);
        headings.push((start + 1..lines.len(), heading));
    }
    if lines.is_empty() {
        lines = said(NO_SOURCE);
    }
    (lines, headings)
}

struct GaugeLayout {
    named: usize,
    meter: usize,
    reset_below: bool,
}

impl GaugeLayout {
    fn new(app: &App, inside: usize, groups: &[(Account, LimitGauges)]) -> Self {
        let windows = groups.iter().flat_map(|(_, readings)| match readings {
            LimitGauges::Heard { windows, .. } => windows.as_slice(),
            LimitGauges::Unknown(_) => &[],
        });
        let named = windows.clone().map(|gauge| columns(app, &gauge.name)).max().unwrap_or(0);
        let resets = windows.filter_map(|gauge| gauge.reset.as_deref()).map(|reset| columns(app, reset)).max();
        let text = named + GAP.len() + PERCENT + resets.map_or(0, |width| GAP.len() + width);
        let meter = inside.saturating_sub(text + GAP.len());
        let meter = if meter >= METER_LEAST { meter } else { 0 };
        Self { named, meter, reset_below: text > inside }
    }

    fn rows(&self, app: &App, windows: Vec<Gauge>, theme: &Theme) -> Vec<Line> {
        let mut rows = Vec::new();
        for Gauge { name, used, reset } in windows {
            let padded = format!("{name}{}", " ".repeat(self.named - columns(app, &name)));
            let mut line = vec![padded.fg(theme.foreground), GAP.into()];
            if let Some((used, color)) = used {
                line.push(format!("{:>PERCENT$}", format!("{used}%")).fg(color));
                if self.meter > 0 {
                    line.push(GAP.into());
                    line.extend(limits::meter(self.meter, used, color, theme));
                }
            } else {
                let blank = PERCENT + if self.meter > 0 { GAP.len() + self.meter } else { 0 };
                line.push(" ".repeat(blank).into());
            }
            if let Some(reset) = reset {
                if self.reset_below {
                    rows.push(line);
                    line = Vec::new();
                } else {
                    line.push(GAP.into());
                }
                line.push(reset.fg(theme.muted));
            }
            rows.push(line);
        }
        rows
    }
}

impl Dialog for Usage {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in Usage", self.named.all())
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.window.to_first();
        self.asked = Some(Asked::now(around));
        self.view.visible(true);
        self.draw(app, around);
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        for (ticket, _) in self.asked.take().into_iter().flat_map(|asked| asked.waiting) {
            around.stop_hearing(ticket);
        }
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        match () {
            () if key.matches("escape") => return DialogOutcome::Close,
            () if key.matches("tab") => self.show_tab(self.beside(1)),
            () if key.matches("shift+tab") => self.show_tab(self.beside(Tab::ALL.len() - 1)),
            () if self.tab.measure().is_some() && key.matches("left") => self.step_past(-1),
            () if self.tab.measure().is_some() && key.matches("right") => self.step_past(1),
            () if self.tab.measure().is_some() && key.matches("b") => self.turn_breakdown(),
            () if key.matches("up") => self.window.scroll(-1),
            () if key.matches("down") => self.window.scroll(1),
            () if key.matches("home") => self.window.to_first(),
            () if key.matches("end") => self.window.scroll(isize::MAX),
            _ => {}
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        match () {
            () if let Some(tab) = self.tabs.pointed(row) => self.show_tab(*Tab::ALL.get(tab)?),
            () if let Some(past) = self.pasts.pointed(row) => self.past = *Past::ALL.get(past)?,
            () => self.window.pointed(row).map(|()| self.turn_breakdown())?,
        }
        Some(PointerAction::Marked)
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        Usage::draw(self, app, around);
    }
}

impl Feature for Usage {
    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, _: &mut dyn Context) {
        let Some(asked) = &mut self.asked else { return };
        let Some(at) = asked.waiting.iter().position(|(waiting, _)| *waiting == ticket) else { return };
        let (_, name) = asked.waiting.remove(at);
        match answer {
            Answer::Response(Response::Usage(UsageResponse::Reported(report))) => asked.group.received(name, report),
            Answer::Response(Response::Refused(why)) => asked.group.failed(name, shown_reason(app, &why)),
            Answer::Response(_) => {}
            Answer::Dropped => asked.group.failed(name, DROPPED.to_owned()),
        }
    }
}
