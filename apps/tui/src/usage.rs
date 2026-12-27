mod chart;
mod spent;

use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::{KeysLine, Line as ClickedLine, NamedKeys};
use crate::limits::Grid;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::keys::{Command, Hint};
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::meters::{self, Meter, NO_LIMITS_HERE, Shows, Source};
use lithium_client::response::Response;
use lithium_client::response::usage::UsageResponse;
use lithium_client::usage::{Asked, Came, Chosen, Measure, Past, Tab};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use spent::Drawn;
use std::ops::Range;

type Line = Vec<Span<'static>>;

const GAP: &str = "  ";

/// The library's sentences about which machines the figures include, each fitted to one line.
fn sources(app: &App, asked: &Asked<Ticket>) -> Vec<String> {
    asked.sources().iter().map(|source| one_line(app, source)).collect()
}

/// Asks every machine of the group.
fn ask(around: &mut dyn DialogSurroundings) -> Asked<Ticket> {
    let machines = around.daemons().machines();
    let machines = machines.all().into_iter().map(|machine| (machine, machines.paired_name(machine))).collect();
    let listed = around.daemons().thread_list().read().listed.clone();
    let now = around.now();
    Asked::now(now, machines, &listed, |machine, starts| {
        let ticket = around.daemons().usage(machine, starts).map_err(|error| error.to_string())?;
        around.hear(ticket);
        Ok(ticket)
    })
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
    chosen: Chosen,
    /// While the dialog shows.
    asked: Option<Asked<Ticket>>,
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
        let (chosen, asked) = Default::default();
        let room = room.clone();
        Self { view, title, aside, rows, keys, named, room, window, tabs, pasts, chosen, asked }
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        dialog::apply_theme(app, &self.title, Some(&self.aside), &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let theme = app.theme();
        let title = self.tabs.spans(app, Tab::ALL.map(|tab| boxed(tab.name(), tab == self.chosen.tab, &theme)), "");
        // A column of the title hangs in the margin, and a column parts it from what is beside it.
        let beside = inside.saturating_sub(title.iter().map(|span| columns(app, &span.content)).sum::<usize>());
        self.title.set_text(title);
        let (mut lines, headings, turned) = match self.chosen.tab.measure() {
            Some(measure) => {
                let (lines, turned) = self.spent(app, inside, measure);
                (lines, Vec::new(), turned)
            }
            None => {
                let (lines, headings) = limits_lines(app, inside, around);
                (lines, headings, None)
            }
        };
        let mut hints = vec![Hint::own("tab", self.chosen.beside(1).hint())];
        if self.chosen.tab.measure().is_some() {
            hints.push(Hint::own("←→", "time"));
        }
        if turned.is_some() {
            hints.push(Hint::own("b", self.chosen.turns_to()));
        }
        if lines.len() > usize::from(height).saturating_sub(4) {
            hints.push(Hint::own("↑↓", "scroll"));
        }
        hints.push(Hint::own("esc", "close"));
        self.keys.set_text(self.named.row(app, hints, usize::from(width)));
        self.rows.clear();
        let room = usize::from(height).saturating_sub(3 + self.named.rows());
        let shown = self.window.show(lines.len(), room, None);
        if self.chosen.tab.measure().is_some() {
            let pasts = Past::ALL.map(|past| choice(past.name(), past == self.chosen.past, &theme));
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
        let mut lines: Vec<Line> = sources(app, asked).iter().flat_map(|source| said(app, source, inside)).collect();
        let Some(spent) = asked.spent(&self.chosen, measure) else { return (lines, None) };
        if !lines.is_empty() {
            lines.push(vec![]);
        }
        match spent {
            Ok(spent) => {
                let (more, turned) = Drawn { app, inside, spent: &spent, measure }.lines();
                let turned = lines.len() + turned;
                lines.extend(more);
                (lines, Some(turned))
            }
            Err(nothing) => {
                lines.extend(said(app, nothing, inside));
                (lines, None)
            }
        }
    }

    fn show_tab(&mut self, tab: Tab) {
        if self.chosen.tab != tab {
            self.chosen.tab = tab;
            self.window.to_first();
        }
    }
}

fn said(app: &App, text: &str, inside: usize) -> Vec<Line> {
    let muted = app.theme().muted;
    wrapped(app, text, inside).into_iter().map(|line| vec![line.fg(muted)]).collect()
}

/// Every source of limits, a pool's accounts after its own meter, a row to a window and one grid for them all. With
/// the name over each run of rows.
fn limits_lines(app: &App, inside: usize, around: &dyn DialogSurroundings) -> (Vec<Line>, Vec<(Range<usize>, String)>) {
    let model = around.model();
    let shown = model.offered(model.on()).map(|offer| meters::all(&offer, around.now())).unwrap_or_default();
    let meters = || shown.iter().flat_map(|source| [&source.meter].into_iter().chain(&source.accounts));
    let grid = Grid::new(app, inside, meters().flat_map(Meter::gauges), []);
    let theme = app.theme();
    let (mut lines, mut headings) = (Vec::new(), Vec::new());
    for Source { meter, accounts } in shown {
        // A line parts it from the one before it.
        if !lines.is_empty() {
            lines.extend([vec![], vec!["─".repeat(inside).fg(theme.border)], vec![]]);
        }
        let of = one_line(app, &meter.name);
        let under = accounts.into_iter().map(|account| (format!("{of} · {}", one_line(app, &account.name)), account));
        for (at, (over, Meter { name, beside, says, shows })) in
            [(of.clone(), meter)].into_iter().chain(under).enumerate()
        {
            let name = one_line(app, &name).fg(theme.foreground);
            if at > 0 {
                lines.push(vec![]);
            }
            lines.extend(named(app, inside, if at == 0 { name.bold() } else { name }, &beside.unwrap_or_default()));
            lines.extend(says.iter().flat_map(|says| said(app, says, inside)));
            if !says.is_empty() {
                lines.push(vec![]);
            }
            let from = lines.len();
            match shows {
                Shows::Gauges(windows) => lines.extend(windows.into_iter().flat_map(|window| grid.row(app, window))),
                Shows::Nothing(why) => lines.extend(said(app, &why, inside)),
            }
            headings.push((from..lines.len(), over));
        }
    }
    if lines.is_empty() {
        lines = said(app, NO_LIMITS_HERE, inside);
    }
    (lines, headings)
}

/// The name, with what is beside it at the right, or under it where the two do not fit in one row.
fn named(app: &App, inside: usize, name: Span<'static>, beside: &str) -> Vec<Line> {
    let muted = app.theme().muted;
    match inside.checked_sub(columns(app, &name.content) + columns(app, beside)) {
        Some(gap) if gap >= GAP.len() => vec![vec![name, " ".repeat(gap).into(), beside.to_owned().fg(muted)]],
        _ => {
            let rows = wrapped(app, &name.content, inside).into_iter();
            let rows = rows.map(|row| vec![Span { content: row.into(), ..name.clone() }]);
            rows.chain(said(app, beside, inside)).collect()
        }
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

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Usage)
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.window.to_first();
        self.asked = Some(ask(around));
        self.view.visible(true);
        self.draw(app, around);
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        if let Some(asked) = self.asked.take() {
            for ticket in asked.waiting() {
                around.stop_hearing(*ticket);
            }
        }
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        match () {
            () if back || key.matches("escape") => return DialogOutcome::Close,
            () if key.matches("tab") => self.show_tab(self.chosen.beside(1)),
            () if key.matches("shift+tab") => self.show_tab(self.chosen.before()),
            () if self.chosen.tab.measure().is_some() && key.matches("left") => self.chosen.step_past(-1),
            () if self.chosen.tab.measure().is_some() && key.matches("right") => self.chosen.step_past(1),
            () if self.chosen.tab.measure().is_some() && key.matches("b") => self.chosen.turn_breakdown(),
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
            () if let Some(past) = self.pasts.pointed(row) => self.chosen.past = *Past::ALL.get(past)?,
            () => self.window.pointed(row).map(|()| self.chosen.turn_breakdown())?,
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
        let came = match answer {
            Answer::Response(Response::Usage(UsageResponse::Reported(report))) => Came::Reported(report),
            Answer::Response(Response::Refused(why)) => Came::Failed(shown_reason(app, &why)),
            Answer::Response(_) => Came::Other,
            Answer::Dropped => Came::Failed(DROPPED.to_owned()),
        };
        asked.answered(&ticket, came);
    }
}
