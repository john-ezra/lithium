//! The usage dialog, `/usage` and Alt+U: each connected provider's limits on the thread's machine, and what the group's
//! threads used and cost over the past day, week, month or quarter. What it shows is the client library's, in
//! [`lithium_client::usage`] and [`lithium_client::limits`], as the terminal interface's is; this draws it.

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look::{self, LINE, Look, MARGIN, SMALL, UNIT, hsla};
use crate::shown::Showing;
use crate::tabs;
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, FontFeatures, FontWeight, Hsla, InteractiveElement, IntoElement,
    Keystroke, ParentElement, Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window,
    div, point, px, relative,
};
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::limits::{AccountLimits, AccountShows, Gauge, NO_LIMITS_HERE, filled, of_accounts};
use lithium_client::link::DROPPED;
use lithium_client::palette::Tone;
use lithium_client::response::Response;
use lithium_client::response::usage::UsageResponse;
use lithium_client::usage::{Asked, Breakdown, Came, Chart, Chosen, Measure, Past, Spent, Tab};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The chart's height, the terminal's eight rows.
const PLOT: Pixels = px(160.);
/// The axis's labels, beside the chart.
const AXIS: Pixels = px(56.);
/// A meter's, and the line of the split by type.
const STROKE: Pixels = px(4.);
const MARK: Pixels = px(8.);
/// The columns of figures, right of the name each row takes the rest for.
const FIGURE: Pixels = px(104.);
const SHARE: Pixels = px(64.);
/// A limit's window, as "7d Opus", and its reset, as "resets in 25h".
const WINDOW_NAME: Pixels = px(132.);
const PERCENT: Pixels = px(48.);
const RESET: Pixels = px(128.);

pub struct Usage {
    focus: FocusHandle,
    scroll: ScrollHandle,
    chosen: Chosen,
    /// Since the dialog was last put up.
    asked: Option<Asked<Ticket>>,
    /// What it shows is longer than its room, as last laid out, which the keys line names a key for.
    overflows: bool,
}

/// Seconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Figures in columns line up, digit under digit.
fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

fn color(tone: Tone, cx: &App) -> Hsla {
    hsla(Look::global(cx).palette.tone(tone))
}

impl Usage {
    /// Every machine of the group, as the terminal asks it.
    fn ask(cx: &App) -> Asked<Ticket> {
        let daemons = Daemons::global(cx);
        let snapshot = daemons.snapshot();
        let roster = snapshot.roster();
        let machines = roster.all().into_iter().map(|machine| (machine, roster.paired_name(machine))).collect();
        let listed = snapshot.list().listed.clone();
        Asked::now(now(), machines, &listed, |machine, starts| match daemons.client() {
            Some(client) => Ok(client.usage(machine, starts)),
            None => Err(lithium_client::daemons::NotSent::Down.to_string()),
        })
    }

    fn show_tab(&mut self, tab: Tab) {
        if self.chosen.tab != tab {
            self.chosen.tab = tab;
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
    }

    /// `by` lines down, or up where negative, within what there is.
    fn scroll_by(&self, by: Pixels) {
        let (offset, most) = (self.scroll.offset(), self.scroll.max_offset());
        self.scroll.set_offset(point(offset.x, (offset.y - by).clamp(-most.y, px(0.))));
    }

    /// `None` until a machine has answered; else what it used, or why nothing shows.
    fn spent(&self, measure: Measure) -> Option<Result<Spent, &'static str>> {
        self.asked.as_ref()?.spent(&self.chosen, measure)
    }

    fn beside(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.chosen.tab.measure().is_none() {
            let roster = Daemons::global(cx).snapshot().roster();
            let machine = roster.several().then(|| roster.name(Showing::global(cx).machine()));
            return look::note(machine.unwrap_or_default(), cx).into_any_element();
        }
        let pasts = Past::ALL.into_iter().enumerate().map(|(at, past)| {
            tabs::plain(("past", at), past.name(), past == self.chosen.past, cx).on_click(cx.listener(
                move |usage, _, _, cx| {
                    usage.chosen.past = past;
                    cx.notify();
                },
            ))
        });
        div().flex().gap(UNIT * 3.).children(pasts).into_any_element()
    }

    fn title(&self, cx: &mut Context<Self>) -> Div {
        let tabs = Tab::ALL.into_iter().enumerate().map(|(at, tab)| {
            tabs::boxed(("tab", at), tab.name(), tab == self.chosen.tab, cx).on_click(cx.listener(
                move |usage, _, _, cx| {
                    usage.show_tab(tab);
                    cx.notify();
                },
            ))
        });
        // Its box hangs into the margin, which leaves the views' names in line with what is under them.
        div().flex().ml(-UNIT * 2.).children(tabs)
    }

    fn body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.chosen.tab.measure() {
            None => limits(cx),
            Some(measure) => self.counted(measure, cx),
        }
    }

    fn counted(&self, measure: Measure, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(asked) = &self.asked else { return Vec::new() };
        let sources = asked.sources().into_iter().map(|source| look::note(source, cx).into_any_element());
        let mut parts: Vec<AnyElement> = sources.collect();
        match self.spent(measure) {
            None => {}
            Some(Err(nothing)) => parts.push(look::note(nothing, cx).into_any_element()),
            Some(Ok(spent)) => {
                if !parts.is_empty() {
                    parts.push(div().h(LINE).into_any_element());
                }
                parts.extend(self.drawn(&spent, measure, cx));
            }
        }
        parts
    }

    /// Each part a line apart, as the terminal sets them.
    fn drawn(&self, spent: &Spent, measure: Measure, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = Look::global(cx).colors;
        let total = div()
            .child(
                div()
                    .flex()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(spent.total.first.clone()))
                    .child(div().text_color(colors.muted).child(spent.total.beside)),
            )
            .child(look::note(spent.total.under.clone(), cx));
        let mut parts = vec![total.into_any_element()];
        parts.extend(chart(&spent.chart, measure, cx));
        parts.push(providers(spent, cx).into_any_element());
        parts.push(
            div()
                .child(look::heading("Totals"))
                .child(run_on(spent.totals.iter().map(|(name, said)| (None, *name, said.clone())), cx))
                .into_any_element(),
        );
        if let Some(types) = &spent.types {
            let whole: u64 = types.parts.iter().map(|part| part.amount).sum();
            let shares = types.parts.iter().map(|part| {
                let share = part.amount as f32 / whole.max(1) as f32;
                div().h(STROKE).min_w(px(2.)).flex_basis(relative(share)).flex_shrink(1.).bg(color(part.tone, cx))
            });
            let named = types.parts.iter().map(|part| (Some(part.tone), part.name, part.said.clone()));
            parts.push(
                div()
                    .child(look::heading(types.title))
                    .child(div().py(UNIT * 2.).flex().gap(UNIT).children(shares))
                    .child(run_on(named, cx))
                    .into_any_element(),
            );
        }
        parts.push(self.broken_down(spent, measure, cx).into_any_element());
        parts
    }

    fn broken_down(&self, spent: &Spent, measure: Measure, cx: &mut Context<Self>) -> Div {
        let colors = Look::global(cx).colors;
        let broken = &spent.breakdown;
        let choices = [Breakdown::Model, Breakdown::Bar].into_iter().enumerate().map(|(at, by)| {
            tabs::plain(("breakdown", at), broken.names[at], by == broken.chosen, cx).on_click(cx.listener(
                move |usage, _, _, cx| {
                    usage.chosen.breakdown = by;
                    cx.notify();
                },
            ))
        });
        let heading = div()
            .flex()
            .justify_between()
            .items_center()
            .child(look::heading("Breakdown"))
            .child(div().flex().gap(UNIT * 3.).children(choices));
        let chosen = usize::from(broken.chosen == Breakdown::Bar);
        let named = row(
            div().text_color(colors.muted).child(broken.names[chosen]),
            [("Cost", colors.muted, FIGURE), ("Share", colors.muted, SHARE), ("Tokens", colors.muted, FIGURE)],
        );
        let lit = |lit: Measure| if lit == measure { colors.foreground } else { colors.muted };
        let rows = broken.rows.iter().map(|row_of| {
            let name = marked(row_of.tone, row_of.name.clone(), cx);
            let share = row_of.share.clone().unwrap_or_default();
            row(
                name,
                [
                    (row_of.cost.as_str(), lit(Measure::Cost), FIGURE),
                    (share.as_str(), colors.muted, SHARE),
                    (row_of.tokens.as_str(), lit(Measure::Tokens), FIGURE),
                ],
            )
        });
        div().child(heading).child(named).children(rows)
    }
}

impl gpui::EventEmitter<Ask> for Usage {}

/// The provider's mark in its tone, where it has one, before the name, which gives way at its end.
fn marked(tone: Option<Tone>, name: String, cx: &App) -> Div {
    let mark = tone.map(|tone| div().flex_none().size(MARK).mr(UNIT * 2.).bg(color(tone, cx)));
    div().flex().items_center().min_w_0().children(mark).child(div().min_w_0().truncate().child(name))
}

/// The name takes the room the figures leave, and they line up on the right.
fn row<const N: usize>(name: Div, figures: [(&str, Hsla, Pixels); N]) -> Div {
    let figures = figures.into_iter().map(|(said, color, wide)| {
        div().w(wide).flex_none().text_right().text_color(color).font_features(tabular()).child(said.to_owned())
    });
    div().flex().line_height(LINE).child(name.flex_1().min_w_0()).children(figures)
}

/// Each with its name, and the mark of its tone where it has one, as many to a line as fit.
fn run_on(parts: impl Iterator<Item = (Option<Tone>, &'static str, String)>, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let parts = parts.map(|(tone, name, said)| {
        let mark = tone.map(|tone| div().size(MARK).mr(UNIT * 2.).bg(color(tone, cx)));
        div()
            .flex()
            .items_center()
            .children(mark)
            .child(div().text_color(colors.muted).mr(UNIT * 2.).child(name))
            .child(div().font_features(tabular()).child(said))
    });
    div().flex().flex_wrap().gap_x(UNIT * 6.).line_height(LINE).children(parts)
}

fn providers(spent: &Spent, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let rows = spent.providers.iter().map(|provider| {
        let share = provider.share.clone().unwrap_or_default();
        row(
            marked(Some(provider.tone), provider.name.clone(), cx),
            [
                (provider.threads.as_str(), colors.muted, FIGURE),
                (provider.beside.as_str(), colors.muted, FIGURE),
                (share.as_str(), colors.muted, SHARE),
                (provider.last.as_str(), colors.foreground, FIGURE),
            ],
        )
    });
    div().children(rows).children(spent.providers_note.map(|note| look::note(note, cx)))
}

/// Its title, the axis up its side with lines across at its top and half way, the bars, and the times under them.
/// Nothing where nothing is to show.
fn chart(chart: &Chart, measure: Measure, cx: &App) -> Option<AnyElement> {
    let colors = Look::global(cx).colors;
    let axis = chart.axis(measure);
    if axis.top == 0 || chart.bars.is_empty() {
        return None;
    }
    let label = |said: &str, at: Pixels| {
        div().absolute().right(UNIT * 2.).top(at - LINE / 2.).line_height(LINE).child(said.to_owned())
    };
    let side = div()
        .relative()
        .w(AXIS)
        .h(PLOT)
        .flex_none()
        .text_size(SMALL)
        .text_color(colors.muted)
        .font_features(tabular())
        .child(label(&axis.most, px(0.)))
        .child(label(&axis.half, PLOT / 2.))
        .child(label("0", PLOT));
    let across = |at: Pixels| div().absolute().left_0().right_0().top(at).h(look::HAIRLINE).bg(colors.track);
    let count = chart.bars.len();
    // A quarter of each bar's room parts it from the next, as in the terminal.
    let gap = ((dialog::WIDE - MARGIN * 2. - AXIS) / count as f32 / 4.).max(px(1.));
    let bars = chart.bars.iter().map(|bar| {
        let mut held = 0;
        let mut parts: Vec<Div> = bar
            .iter()
            .map(|(sum, tone)| {
                let amount = measure.of(sum);
                held += amount;
                // Anything at all shows.
                let tall = (PLOT * (amount as f32 / axis.top as f32)).max(px(if amount > 0 { 1. } else { 0. }));
                div().h(tall).flex_none().bg(color(*tone, cx))
            })
            .collect();
        parts.reverse();
        div().flex_1().h_full().flex().flex_col().justify_end().children(parts)
    });
    let plot = div()
        .relative()
        .flex_1()
        .h(PLOT)
        .flex()
        .gap(gap)
        .child(across(px(0.)))
        .child(across(PLOT / 2.))
        .child(across(PLOT - look::HAIRLINE))
        .children(bars);
    let [first, middle, last] = &chart.labels;
    let under = div()
        .relative()
        .h(LINE)
        .text_size(SMALL)
        .text_color(colors.muted)
        .child(div().absolute().left_0().child(first.clone()))
        .child(div().absolute().left(relative((count / 2) as f32 / count as f32)).child(middle.clone()))
        .child(div().absolute().right_0().child(last.clone()));
    let drawn = div()
        .child(look::heading(chart.title.clone()))
        .child(div().pt(UNIT * 2.).flex().child(side).child(plot))
        .child(div().flex().child(div().w(AXIS).flex_none()).child(under.flex_1()));
    Some(drawn.into_any_element())
}

/// Each provider's account on the thread's machine, with its windows or why there are none.
fn limits(cx: &App) -> Vec<AnyElement> {
    let snapshot = Daemons::global(cx).snapshot();
    let accounts = snapshot.offer(Showing::global(cx).machine()).map(|offer| offer.accounts).unwrap_or_default();
    let shown = of_accounts(accounts, now());
    if shown.is_empty() {
        return vec![look::note(NO_LIMITS_HERE, cx).into_any_element()];
    }
    let shown = shown.into_iter().map(|AccountLimits { heading, shows }| {
        let under: Vec<AnyElement> = match shows {
            AccountShows::Gauges(windows) => windows.into_iter().map(|gauge| gauge_row(gauge, cx)).collect(),
            AccountShows::Said(why) => vec![look::note(why, cx).into_any_element()],
        };
        div().child(look::heading(heading)).children(under).into_any_element()
    });
    shown.collect()
}

/// The window, how much of it is used and a meter of it, and when it resets.
fn gauge_row(Gauge { name, used, reset }: Gauge, cx: &App) -> AnyElement {
    let colors = Look::global(cx).colors;
    let percent = used.map(|(used, _)| format!("{used}%")).unwrap_or_default();
    let percent_color = used.map_or(colors.muted, |(_, tone)| color(tone, cx));
    let meter = used.map(|(used, tone)| {
        // In hundredths of the meter, any use at all showing.
        let share = filled(100, used) as f32 / 100.;
        div().h(STROKE).w_full().bg(colors.track).child(div().h_full().w(relative(share)).bg(color(tone, cx)))
    });
    div()
        .flex()
        .items_center()
        .line_height(LINE)
        .child(div().w(WINDOW_NAME).flex_none().child(name))
        .child(
            div().w(PERCENT).flex_none().text_right().text_color(percent_color).font_features(tabular()).child(percent),
        )
        .child(div().flex_1().px(UNIT * 4.).children(meter))
        .child(
            div()
                .w(RESET)
                .flex_none()
                .text_color(colors.muted)
                .child(reset.map(SharedString::from).unwrap_or_default()),
        )
        .into_any_element()
}

/// What came of a usage command, for what it says of the machine's figures.
fn came(outcome: &Outcome) -> Came {
    match outcome {
        Outcome::Response(Response::Usage(UsageResponse::Reported(report))) => Came::Reported(report.clone()),
        Outcome::Response(Response::Refused(why)) => Came::Failed(why.clone()),
        Outcome::NotSent(not_sent) => Came::Failed(not_sent.to_string()),
        Outcome::Dropped => Came::Failed(DROPPED.to_owned()),
        _ => Came::Other,
    }
}

impl View for Usage {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Usage)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let modifiers = &keystroke.modifiers;
        let counts = self.chosen.tab.measure().is_some();
        match keystroke.key.as_str() {
            "escape" if !modifiers.modified() => {
                cx.emit(Ask::Close);
                return true;
            }
            "tab" if modifiers.shift => self.show_tab(self.chosen.before()),
            "tab" => self.show_tab(self.chosen.beside(1)),
            "left" if counts => self.chosen.step_past(-1),
            "right" if counts => self.chosen.step_past(1),
            "b" if counts && !modifiers.modified() => self.chosen.turn_breakdown(),
            "up" => self.scroll_by(-LINE),
            "down" => self.scroll_by(LINE),
            "home" => self.scroll.set_offset(point(px(0.), px(0.))),
            "end" => self.scroll_by(self.scroll.max_offset().y),
            _ => return false,
        }
        cx.notify();
        true
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Usage), ..KeyState::default() }
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        let measure = self.chosen.tab.measure();
        let mut hints = vec![Hint::own("tab", self.chosen.beside(1).hint())];
        if measure.is_some() {
            hints.push(Hint::own("←→", "time"));
        }
        if measure.and_then(|measure| self.spent(measure)).is_some_and(|spent| spent.is_ok()) {
            hints.push(Hint::own("b", self.chosen.turns_to()));
        }
        if self.overflows {
            hints.push(Hint::own("↑↓", "scroll"));
        }
        hints.push(Hint::own("esc", "close"));
        hints
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        let moved = match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                self.asked.as_mut().is_some_and(|asked| asked.answered(ticket, came(outcome)))
            }
            Heard::Notice(Notice::Changed(Part::Offers | Part::Machines)) | Heard::Shown => true,
            _ => false,
        };
        if moved {
            cx.notify();
        }
    }

    /// Asks every machine afresh, from the top, on the view and the time last chosen, as the terminal does.
    fn opened(&mut self, _opening: &Opening, _window: &mut Window, cx: &mut Context<Self>) {
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.asked = Some(Self::ask(cx));
        cx.notify();
    }
}

impl Feature for Usage {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (focus, scroll) = (cx.focus_handle(), ScrollHandle::new());
        Self { focus, scroll, chosen: Chosen::default(), asked: None, overflows: false }
    }
}

impl Render for Usage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Whether it scrolls is known only once laid out, and the keys line is drawn before, so it is drawn again then.
        cx.on_next_frame(window, |usage, _, cx| {
            let overflows = usage.scroll.max_offset().y > px(0.);
            if overflows != usage.overflows {
                usage.overflows = overflows;
                cx.notify();
            }
        });
        // As much of the window as the palette's list takes, where what is longer scrolls.
        let room = window.viewport_size().height * 0.6;
        let body = div()
            .id("usage")
            .max_h(room)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap(LINE)
            .px(MARGIN)
            .pt(UNIT * 2.)
            .pb(MARGIN)
            .children(self.body(cx));
        dialog::frame(self.title(cx), Some(self.beside(cx)), cx).track_focus(&self.focus).child(body)
    }
}
