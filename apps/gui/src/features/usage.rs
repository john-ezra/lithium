//! The usage dialog, `/usage` and Alt+U: each connected provider's limits on the thread's machine, and what the group's
//! threads used and cost over the past day, week, month or quarter. What it shows is the client library's, in
//! [`lithium_client::usage`] and [`lithium_client::limits`], as the terminal interface's is; this draws it.

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::limits::Columns;
use crate::look::{
    self, DETAIL, EMPHASIS, HAIRLINE, HEADLINE, HEADLINE_LINE, LINE, Look, MARGIN, SMALL, SMALL_LINE, STROKE, TEXT,
    UNIT, tabular,
};
use crate::parts;
use crate::shown::Showing;
use crate::tabs;
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, Hsla, InteractiveElement, IntoElement, Keystroke, ParentElement,
    Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div, point, px, relative,
};
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::link::DROPPED;
use lithium_client::meters::{self, Meter, NO_LIMITS_HERE, Shows, Source};
use lithium_client::palette::Tone;
use lithium_client::response::Response;
use lithium_client::response::usage::UsageResponse;
use lithium_client::usage::{Asked, Breakdown, Came, Chart, Chosen, Measure, Past, Spent, Tab};
use std::time::{SystemTime, UNIX_EPOCH};

/// The chart's height, the terminal's eight rows.
const PLOT: Pixels = px(160.);
/// The axis's labels, beside the chart.
const AXIS: Pixels = px(56.);
/// The side of the mark of what a row is of.
const MARK: Pixels = px(8.);
/// The least a part of a whole is drawn, so that any part at all shows.
const SLIVER: Pixels = px(2.);
/// The columns of figures, right of the name each row takes the rest for.
const FIGURE: Pixels = px(104.);
const SHARE: Pixels = px(64.);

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
            return div().child(machine.unwrap_or_default()).into_any_element();
        }
        let pasts = Past::ALL.into_iter().enumerate().map(|(at, past)| {
            tabs::plain(("past", at), past.name(), past == self.chosen.past, cx).on_click(cx.listener(
                move |usage, _, _, cx| {
                    usage.chosen.past = past;
                    cx.notify();
                },
            ))
        });
        div().flex().gap(UNIT * 3.).font_features(tabular()).children(pasts).into_any_element()
    }

    /// The views, named in the bar where a dialog's title stands, the one that shows lit.
    fn title(&self, cx: &mut Context<Self>) -> Div {
        let names = Tab::ALL.map(|tab| tab.name().to_owned());
        let shown = Tab::ALL.iter().position(|tab| *tab == self.chosen.tab).unwrap_or_default();
        let usage = cx.weak_entity();
        let clicked = move |at: usize, _: &mut Window, cx: &mut App| {
            _ = usage.update(cx, |usage, cx| {
                usage.show_tab(Tab::ALL[at]);
                cx.notify();
            });
        };
        // The first one's box hangs into the margin, which leaves the views' names in line with what is under them.
        parts::choice(&names, shown, clicked, cx).ml(-UNIT * 2.)
    }

    fn body(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.chosen.tab.measure() {
            None => limits(window, cx),
            Some(measure) => self.counted(measure, cx),
        }
    }

    fn counted(&self, measure: Measure, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(asked) = &self.asked else { return Vec::new() };
        let sources = asked.sources().into_iter().map(|source| said(source, cx).into_any_element());
        let mut parts: Vec<AnyElement> = sources.collect();
        match self.spent(measure) {
            None => {}
            Some(Err(nothing)) => parts.push(said(nothing, cx).into_any_element()),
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
        let tones = Look::global(cx).tones;
        let total = div()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .font_features(tabular())
                    .child(
                        div()
                            .text_size(HEADLINE)
                            .line_height(HEADLINE_LINE)
                            .font_weight(EMPHASIS)
                            .child(spent.total.first.clone()),
                    )
                    .child(div().text_color(tones.note).child(spent.total.beside)),
            )
            .child(said(spent.total.under.clone(), cx).font_features(tabular()));
        let mut parts = vec![total.into_any_element()];
        parts.extend(chart(&spent.chart, measure, cx));
        parts.push(providers(spent, cx).into_any_element());
        parts.push(
            div()
                .child(heading("Totals", cx))
                .child(run_on(spent.totals.iter().map(|(name, said)| (None, *name, said.clone())), cx))
                .into_any_element(),
        );
        if let Some(types) = &spent.types {
            let whole: u64 = types.parts.iter().map(|part| part.amount).sum();
            let shares = types.parts.iter().map(|part| {
                let share = part.amount as f32 / whole.max(1) as f32;
                let drawn = div().h(STROKE).min_w(SLIVER).flex_basis(relative(share)).flex_shrink(1.);
                drawn.rounded(STROKE / 2.).bg(look::tone(part.tone, cx))
            });
            let named = types.parts.iter().map(|part| (Some(part.tone), part.name, part.said.clone()));
            parts.push(
                div()
                    .child(heading(types.title, cx))
                    .child(div().py(UNIT * 2.).flex().gap(UNIT / 2.).children(shares))
                    .child(run_on(named, cx))
                    .into_any_element(),
            );
        }
        parts.push(self.broken_down(spent, measure, cx).into_any_element());
        parts
    }

    fn broken_down(&self, spent: &Spent, measure: Measure, cx: &mut Context<Self>) -> Div {
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let broken = &spent.breakdown;
        let choices = [Breakdown::Model, Breakdown::Bar].into_iter().enumerate().map(|(at, by)| {
            tabs::plain(("breakdown", at), broken.names[at], by == broken.chosen, cx).on_click(cx.listener(
                move |usage, _, _, cx| {
                    usage.chosen.breakdown = by;
                    cx.notify();
                },
            ))
        });
        let head = div()
            .flex()
            .justify_between()
            .items_center()
            .child(heading("Breakdown", cx))
            .child(div().flex().gap(UNIT * 3.).text_size(SMALL).children(choices));
        let chosen = usize::from(broken.chosen == Breakdown::Bar);
        // What heads the columns, small and quiet, over a hairline.
        let named = row(
            div().text_color(tones.note).child(broken.names[chosen]),
            [("Cost", tones.note, FIGURE), ("Share", tones.note, SHARE), ("Tokens", tones.note, FIGURE)],
        )
        .text_size(SMALL);
        let lit = |lit: Measure| if lit == measure { colors.foreground } else { colors.muted };
        let rows = broken.rows.iter().map(|row_of| {
            let name = marked(row_of.tone, row_of.name.clone(), cx);
            let share = row_of.share.clone().unwrap_or_default();
            row(
                name,
                [
                    (row_of.cost.as_str(), lit(Measure::Cost), FIGURE),
                    (share.as_str(), tones.note, SHARE),
                    (row_of.tokens.as_str(), lit(Measure::Tokens), FIGURE),
                ],
            )
        });
        div().child(head).child(named).child(parts::rule(cx).my(UNIT / 2.)).children(rows)
    }
}

impl gpui::EventEmitter<Ask> for Usage {}

/// A heading over a part of what the dialog shows: a quiet label.
fn heading(text: impl Into<SharedString>, cx: &App) -> Div {
    parts::aside(text, cx).font_weight(EMPHASIS)
}

/// Said of what is shown, or in place of it: a note, at the size of what is around it.
fn said(text: impl Into<SharedString>, cx: &App) -> Div {
    div().line_height(LINE).text_color(Look::global(cx).tones.note).child(text.into())
}

/// The mark of what a row or a part is of, in the tone its bars are drawn in.
fn swatch(tone: Tone, cx: &App) -> Div {
    div().flex_none().size(MARK).mr(UNIT * 2.).rounded(MARK / 4.).bg(look::tone(tone, cx))
}

/// The provider's mark in its tone, where it has one, before the name, which gives way at its end.
fn marked(tone: Option<Tone>, name: String, cx: &App) -> Div {
    let mark = tone.map(|tone| swatch(tone, cx));
    div().flex().items_center().min_w_0().children(mark).child(div().min_w_0().truncate().child(name))
}

/// The name takes the room the figures leave, and they line up on the right, digit under digit.
fn row<const N: usize>(name: Div, figures: [(&str, Hsla, Pixels); N]) -> Div {
    let figures = figures.into_iter().map(|(said, color, wide)| {
        div().w(wide).flex_none().text_right().text_color(color).font_features(tabular()).child(said.to_owned())
    });
    div().flex().line_height(DETAIL).child(name.flex_1().min_w_0()).children(figures)
}

/// Each with its name, and the mark of its tone where it has one, as many to a line as fit.
fn run_on(parts: impl Iterator<Item = (Option<Tone>, &'static str, String)>, cx: &App) -> Div {
    let note = Look::global(cx).tones.note;
    let parts = parts.map(|(tone, name, said)| {
        div()
            .flex()
            .items_center()
            .children(tone.map(|tone| swatch(tone, cx)))
            .child(div().text_color(note).mr(UNIT * 2.).child(name))
            .child(div().font_features(tabular()).child(said))
    });
    div().flex().flex_wrap().gap_x(UNIT * 6.).line_height(DETAIL).children(parts)
}

fn providers(spent: &Spent, cx: &App) -> Div {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let rows = spent.providers.iter().map(|provider| {
        let share = provider.share.clone().unwrap_or_default();
        row(
            marked(Some(provider.tone), provider.name.clone(), cx),
            [
                (provider.threads.as_str(), tones.note, FIGURE),
                (provider.beside.as_str(), tones.note, FIGURE),
                (share.as_str(), tones.note, SHARE),
                (provider.last.as_str(), colors.foreground, FIGURE),
            ],
        )
    });
    div().children(rows).children(spent.providers_note.map(|note| said(note, cx)))
}

/// Its title, the axis up its side with hairlines across at its top, half way and its foot, the bars in the tones of
/// what they count, and the times under them. Nothing where nothing is to show.
fn chart(chart: &Chart, measure: Measure, cx: &App) -> Option<AnyElement> {
    let tones = Look::global(cx).tones;
    let axis = chart.axis(measure);
    if axis.top == 0 || chart.bars.is_empty() {
        return None;
    }
    let label = |said: &str, at: Pixels| {
        div().absolute().right(UNIT * 2.).top(at - SMALL_LINE / 2.).line_height(SMALL_LINE).child(said.to_owned())
    };
    let side = div()
        .relative()
        .w(AXIS)
        .h(PLOT)
        .flex_none()
        .text_size(SMALL)
        .text_color(tones.note)
        .font_features(tabular())
        .child(label(&axis.most, px(0.)))
        .child(label(&axis.half, PLOT / 2.))
        .child(label("0", PLOT));
    let across = |at: Pixels| div().absolute().left_0().right_0().top(at).h(HAIRLINE).bg(tones.line);
    let count = chart.bars.len();
    // A quarter of each bar's room parts it from the next, as in the terminal.
    let gap = ((dialog::WIDE - MARGIN * 2. - AXIS) / count as f32 / 4.).max(HAIRLINE);
    let bars = chart.bars.iter().map(|bar| {
        let parts = bar.iter().rev().map(|(sum, tone)| {
            let amount = measure.of(sum);
            // Anything at all shows.
            let tall = (PLOT * (amount as f32 / axis.top as f32)).max(if amount > 0 { HAIRLINE } else { px(0.) });
            div().h(tall).flex_none().bg(look::tone(*tone, cx))
        });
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
        .children(bars)
        .child(across(PLOT - HAIRLINE));
    let [first, middle, last] = &chart.labels;
    let under = div()
        .relative()
        .h(LINE)
        .text_size(SMALL)
        .line_height(LINE)
        .text_color(tones.note)
        .font_features(tabular())
        .child(div().absolute().left_0().child(first.clone()))
        .child(div().absolute().left(relative((count / 2) as f32 / count as f32)).child(middle.clone()))
        .child(div().absolute().right_0().child(last.clone()));
    let drawn = div()
        .child(heading(chart.title.clone(), cx))
        .child(div().pt(UNIT * 3.).flex().child(side).child(plot))
        .child(div().flex().child(div().w(AXIS).flex_none()).child(under.flex_1()));
    Some(drawn.into_any_element())
}

/// Every source of limits on the thread's machine, a pool's accounts after its own meter, a row to a window and the
/// same columns for them all, with a hairline between one source and the next.
fn limits(window: &Window, cx: &App) -> Vec<AnyElement> {
    let offer = Daemons::global(cx).snapshot().offer(Showing::global(cx).machine());
    let shown = offer.map(|offer| meters::all(&offer, now())).unwrap_or_default();
    if shown.is_empty() {
        return vec![said(NO_LIMITS_HERE, cx).into_any_element()];
    }
    let meters = || shown.iter().flat_map(|source| [&source.meter].into_iter().chain(&source.accounts));
    let columns = Columns::new(meters().flat_map(Meter::gauges), window, cx);
    let source = |(at, Source { meter, accounts }): (usize, Source)| {
        let accounts = accounts.into_iter().map(|account| limit_meter(account, false, &columns, cx));
        let source = div().flex().flex_col().gap(UNIT * 4.).child(limit_meter(meter, true, &columns, cx));
        let source = source.children(accounts);
        let rule = (at > 0).then(|| parts::rule(cx).mb(LINE));
        div().children(rule).child(source).into_any_element()
    };
    shown.into_iter().enumerate().map(source).collect()
}

/// Its name, as a heading where it is the `whole` of what the limits are of, with what is beside it at the right and
/// what is said under it, over its windows or why there are none.
fn limit_meter(Meter { name, beside, says, shows }: Meter, whole: bool, columns: &Columns, cx: &App) -> Div {
    let rest = Look::global(cx).tones.rest;
    let name = if whole { look::heading(name) } else { div().line_height(LINE).text_color(rest).child(name) };
    let beside = beside.map(|beside| parts::aside(beside, cx).flex_none());
    let apart = if says.is_empty() { 0. } else { 2. };
    let named = div().flex().justify_between().items_center().gap(UNIT * 4.).child(name.min_w_0()).children(beside);
    let named = div().pb(UNIT * apart).child(named).children(says.into_iter().map(|says| said(says, cx)));
    match shows {
        Shows::Gauges(windows) => {
            div().child(named).children(windows.into_iter().map(|window| columns.row(window, cx)))
        }
        Shows::Nothing(why) => div().child(named).child(said(why, cx)),
    }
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
        let body = dialog::page("usage", &self.scroll, window)
            .gap(LINE)
            .px(MARGIN)
            .pt(UNIT * 2.)
            .pb(MARGIN)
            .children(self.body(window, cx));
        dialog::frame(self.title(cx), Some(self.beside(cx)), cx).track_focus(&self.focus).text_size(TEXT).child(body)
    }
}
