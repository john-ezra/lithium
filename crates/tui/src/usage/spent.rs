//! What the Cost and Tokens views show of the figures.

use super::chart::{Chart, shared};
use super::figures::{Figures, Past, Sum};
use super::{GAP, Line};
use crate::accounts::provider_name;
use crate::amounts::{dollars, grouped, tokens};
use crate::fit::{columns, cut_end, one_line, wrapped};
use crate::theme::mixed;
use jiff::{ToSpan, ZonedDateTime};
use opentui::prelude::*;
use opentui::style::Span;

const UNPRICED: &str = "no price";

/// The least a cost is said in, in billionths of a dollar.
const CENT: u64 = 10_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    Cost,
    Tokens,
}

impl Measure {
    fn name(self) -> &'static str {
        match self {
            Self::Cost => "cost",
            Self::Tokens => "tokens",
        }
    }

    fn of(self, sum: &Sum) -> u64 {
        match self {
            Self::Cost => sum.cost.map_or(0, |cost| cost.total()),
            Self::Tokens => sum.tokens.total(),
        }
    }

    fn said(self, amount: u64) -> String {
        match self {
            Self::Cost => dollars(amount),
            Self::Tokens => tokens(amount),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Breakdown {
    #[default]
    Model,
    Bar,
}

pub struct Spent<'a> {
    pub app: &'a App,
    pub inside: usize,
    pub figures: &'a Figures<'a>,
    pub past: Past,
    pub measure: Measure,
    pub breakdown: Breakdown,
}

impl Spent<'_> {
    /// With the place of the line a click on which changes the breakdown.
    pub fn lines(&self) -> (Vec<Line>, Option<usize>) {
        let Some(all) = self.figures.all() else {
            return (self.quiet("Nothing counted in this time. Lithium counts only what its own threads use."), None);
        };
        let parts = [self.total(&all), self.chart(), self.providers(&all), self.totals(&all), self.types(&all)];
        let mut lines = Vec::new();
        for part in parts.into_iter().filter(|part| !part.is_empty()) {
            lines.extend(part);
            lines.push(vec![]);
        }
        let at = lines.len();
        lines.extend(self.broken_down(&all));
        (lines, Some(at))
    }

    fn quiet(&self, text: &str) -> Vec<Line> {
        let theme = self.app.theme();
        wrapped(self.app, text, self.inside).into_iter().map(|line| vec![line.fg(theme.muted)]).collect()
    }

    fn total(&self, all: &Sum) -> Vec<Line> {
        let theme = self.app.theme();
        let estimate = match all.cost {
            None => "",
            Some(_) if all.unpriced => " API estimate, part has no price",
            Some(_) => " API estimate",
        };
        let (cost, used) = (cost(all), format!("{} tokens", tokens(all.tokens.total())));
        let threads = threads(self.figures.all_threads());
        let (first, beside, under) = match self.measure {
            Measure::Cost => (cost, estimate, format!("{used} · {threads}")),
            Measure::Tokens => (used, "", format!("{cost}{estimate} · {threads}")),
        };
        vec![vec![first.fg(theme.foreground).bold(), beside.fg(theme.muted)], vec![under.fg(theme.muted)]]
    }

    fn chart(&self) -> Vec<Line> {
        let theme = self.app.theme();
        let mut bars = vec![Vec::new(); self.figures.bars.len()];
        for ((bar, provider), sum) in self.figures.by(|bar, used| (bar, Provider::of(&used.provider))) {
            bars[bar].push((self.measure.of(&sum), provider.color(&theme)));
        }
        let label = |bar: usize| self.figures.bars.get(bar).map_or(String::new(), |begins| self.begins(begins));
        let count = self.figures.bars.len();
        let chart = Chart {
            bars,
            labels: [label(0), label(count / 2), label(count.saturating_sub(1))],
            unit: if self.measure == Measure::Cost { CENT } else { 1 },
            said: |amount| self.measure.said(amount).trim_end_matches(".00").to_owned(),
        };
        let mut lines = chart.lines(self.app, self.inside);
        if !lines.is_empty() {
            let title = format!("{} {}", self.past.bars().0, self.measure.name());
            lines.insert(0, vec![title.fg(theme.foreground).bold()]);
        }
        lines
    }

    fn begins(&self, at: &ZonedDateTime) -> String {
        at.strftime(if self.past == Past::Day { "%H:%M" } else { "%b %-d" }).to_string()
    }

    fn providers(&self, all: &Sum) -> Vec<Line> {
        let theme = self.app.theme();
        let sums = self.figures.by(|_, used| Provider::of(&used.provider));
        let row = |(provider, sum): (&Provider, &Sum)| {
            let threads = threads(self.figures.threads(provider.kind)).fg(theme.muted);
            let (cost, used) = (cost(sum), format!("{} tokens", tokens(sum.tokens.total())));
            let (beside, last) = match self.measure {
                Measure::Cost => (used, cost),
                Measure::Tokens => (cost, used),
            };
            let name = vec![provider.mark(&theme), provider_name(provider.kind).to_owned().fg(theme.foreground)];
            (name, vec![threads, beside.fg(theme.muted), self.share(sum, all), last.fg(theme.foreground)])
        };
        let mut lines = self.table(sums.iter().map(row).collect());
        if sums.keys().any(|provider| provider.kind == "antigravity") {
            lines.extend(self.quiet("Antigravity does not say what its own subagents use."));
        }
        lines
    }

    /// The processed tokens are the next four together.
    fn totals(&self, all: &Sum) -> Vec<Line> {
        let of = all.tokens;
        let mut parts = vec![
            ("Processed", tokens(of.total())),
            ("Cached input", tokens(of.cache_read)),
            ("Uncached input", tokens(of.input)),
            ("Cache writes", tokens(of.cache_write)),
            ("Output", tokens(of.output)),
        ];
        parts.extend(all.cost.map(|cost| ("Cache savings", dollars(cost.saved))));
        let parts = parts.into_iter().map(|(name, said)| (None, name, said));
        [self.heading("Totals")].into_iter().chain(self.run_on(parts.collect())).collect()
    }

    /// Those there are none of are left out. Where a provider did not say how much of its output was thinking, the
    /// output is told whole.
    fn types(&self, all: &Sum) -> Vec<Line> {
        let theme = self.app.theme();
        let shade = |part: f32| mixed(theme.surface, theme.foreground, part);
        let (input, read, write, thinking, output) = (shade(0.5), shade(0.28), shade(0.7), shade(0.85), shade(1.0));
        let used = all.tokens;
        let parts = match (self.measure, all.cost) {
            (Measure::Cost, None) => return Vec::new(),
            (Measure::Cost, Some(cost)) => vec![
                ("Input", cost.input, input),
                ("Cache read", cost.cache_read, read),
                ("Cache write", cost.cache_write, write),
                ("Output", cost.output, output),
                ("Other", cost.unsplit, input),
            ],
            (Measure::Tokens, _) => {
                let thought = used.thinking.unwrap_or(0);
                let said = if thought > 0 { "Other output" } else { "Output" };
                vec![
                    ("Input", used.input, input),
                    ("Cache read", used.cache_read, read),
                    ("Cache write", used.cache_write, write),
                    ("Thinking", thought, thinking),
                    (said, used.output.saturating_sub(thought), output),
                ]
            }
        };
        let parts: Vec<_> = parts.into_iter().filter(|(_, amount, _)| *amount > 0).collect();
        let amounts: Vec<_> = parts.iter().map(|(_, amount, color)| (*amount, *color)).collect();
        let named = parts.iter().map(|(name, amount, color)| (Some(*color), *name, self.measure.said(*amount)));
        let title = match self.measure {
            Measure::Cost => "Cost by type",
            Measure::Tokens => "Tokens by type",
        };
        let mut lines = vec![self.heading(title), shared(self.inside, &amounts)];
        lines.extend(self.run_on(named.collect()));
        lines
    }

    /// The most first, or the latest, with nothing said of a time nothing was used in.
    fn broken_down(&self, all: &Sum) -> Vec<Line> {
        let theme = self.app.theme();
        let of = |sum: &Sum| {
            let lit = |measure| if measure == self.measure { theme.foreground } else { theme.muted };
            let used = tokens(sum.tokens.total()).fg(lit(Measure::Tokens));
            vec![cost(sum).fg(lit(Measure::Cost)), self.share(sum, all), used]
        };
        let rows: Vec<(Line, Line)> = match self.breakdown {
            Breakdown::Model => {
                let sums = self.figures.by(|_, used| (Provider::of(&used.provider), used.model.as_str()));
                let mut sums: Vec<_> = sums.into_iter().collect();
                sums.sort_by_key(|(_, sum)| std::cmp::Reverse((self.measure.of(sum), sum.tokens.total())));
                let name = |provider: Provider, model: &str| {
                    vec![provider.mark(&theme), one_line(self.app, model).fg(theme.foreground)]
                };
                sums.iter().map(|((provider, model), sum)| (name(*provider, model), of(sum))).collect()
            }
            Breakdown::Bar => {
                let sums = self.figures.by(|bar, _| bar);
                let name = |bar: usize| vec![self.covers(self.figures.bars[bar]).fg(theme.foreground)];
                sums.iter().rev().map(|(bar, sum)| (name(*bar), of(sum))).collect()
            }
        };
        let names = ["Model", self.past.bars().1];
        let chosen = usize::from(self.breakdown == Breakdown::Bar);
        let [model, bar] = [0, 1].map(|at| super::choice(names[at], at == chosen, &theme));
        let heading = self.spread(self.heading("Breakdown"), vec![model, GAP.into(), bar]);
        let quiet = |name: &str| name.to_owned().fg(theme.muted);
        let named = (vec![quiet(names[chosen])], vec![quiet("Cost"), quiet("Share"), quiet("Tokens")]);
        let mut lines = vec![heading];
        lines.extend(self.table([named].into_iter().chain(rows).collect()));
        lines
    }

    fn covers(&self, begins: &ZonedDateTime) -> String {
        match self.past {
            Past::Day => begins.strftime("%b %-d, %H:%M").to_string(),
            Past::Week | Past::Month => begins.strftime("%a, %b %-d").to_string(),
            Past::Quarter => {
                let next = self.figures.bars.iter().find(|bar| **bar > begins).map(|next| next.checked_sub(1.day()));
                let last = next.unwrap_or_else(|| begins.checked_add(6.days()));
                let last = last.map_or(String::new(), |last| format!(" to {}", self.begins(&last)));
                format!("{}{last}", self.begins(begins))
            }
        }
    }

    fn heading(&self, text: &'static str) -> Line {
        vec![text.fg(self.app.theme().foreground).bold()]
    }

    fn share(&self, sum: &Sum, all: &Sum) -> Span<'static> {
        let (part, whole) = (self.measure.of(sum), self.measure.of(all));
        let unknown = whole == 0 || self.measure == Measure::Cost && sum.cost.is_none();
        let share = part as f64 / whole as f64 * 100.0;
        if unknown { "".into() } else { format!("{share:.1}%").fg(self.app.theme().muted) }
    }

    fn width(&self, line: &[Span]) -> usize {
        line.iter().map(|span| columns(self.app, &span.content)).sum()
    }

    fn spread(&self, mut left: Line, right: Line) -> Line {
        let between = self.inside.saturating_sub(self.width(&left) + self.width(&right));
        left.push(" ".repeat(between).into());
        left.extend(right);
        left
    }

    /// The first column takes the room the others leave, and those line up on the right.
    fn table(&self, rows: Vec<(Line, Line)>) -> Vec<Line> {
        let width = |line: &[Span]| self.width(line);
        let count = rows.iter().map(|(_, cells)| cells.len()).max().unwrap_or(0);
        let widest = |at: usize| rows.iter().filter_map(|(_, cells)| cells.get(at..=at)).map(width).max().unwrap_or(0);
        let widths: Vec<usize> = (0..count).map(|at| widest(at) + GAP.len() + 1).collect();
        let room = self.inside.saturating_sub(widths.iter().sum());
        let row = |(mut line, cells): (Line, Line)| {
            if let Some(last) = line.pop() {
                let left = room.saturating_sub(width(&line));
                line.push(Span { content: cut_end(self.app, &last.content, left).into(), ..last });
            }
            line.push(" ".repeat(room.saturating_sub(width(&line))).into());
            for (cell, wide) in cells.into_iter().zip(&widths) {
                line.push(" ".repeat(wide.saturating_sub(width(std::slice::from_ref(&cell)))).into());
                line.push(cell);
            }
            line
        };
        rows.into_iter().map(row).collect()
    }

    /// Each with its name, and the mark of its color where it has one, as many to a line as fit.
    fn run_on(&self, parts: Vec<(Option<Color>, &'static str, String)>) -> Vec<Line> {
        let theme = self.app.theme();
        let (mut lines, mut used) = (vec![Line::new()], 0);
        for (color, name, said) in parts {
            let wide = columns(self.app, name) + 1 + columns(self.app, &said) + if color.is_some() { 2 } else { 0 };
            if used > 0 && used + GAP.len() + 1 + wide > self.inside {
                lines.push(Line::new());
                used = 0;
            }
            let Some(line) = lines.last_mut() else { continue };
            if used > 0 {
                line.push(format!("{GAP} ").into());
                used += GAP.len() + 1;
            }
            line.extend(color.map(|color| "■ ".fg(color)));
            line.extend([format!("{name} ").fg(theme.muted), said.fg(theme.foreground)]);
            used += wide;
        }
        lines
    }
}

/// With a plus where part of it has no price.
fn cost(sum: &Sum) -> String {
    let more = if sum.unpriced { "+" } else { "" };
    sum.cost.map_or(UNPRICED.to_owned(), |cost| format!("{}{more}", dollars(cost.total())))
}

fn threads(count: u64) -> String {
    format!("{} {}", grouped(count), if count == 1 { "thread" } else { "threads" })
}

/// In the order they stack and are listed in, which what they used does not change.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Provider<'a> {
    place: usize,
    kind: &'a str,
}

impl<'a> Provider<'a> {
    fn of(kind: &'a str) -> Self {
        let place = ["claude", "codex", "antigravity"].into_iter().position(|known| known == kind);
        Self { place: place.unwrap_or(usize::MAX), kind }
    }

    /// Its own, however many others are shown.
    fn color(self, theme: &Theme) -> Color {
        match self.place {
            0 => theme.accent,
            1 => theme.foreground,
            2 => theme.muted,
            _ => theme.border,
        }
    }

    fn mark(self, theme: &Theme) -> Span<'static> {
        "● ".fg(self.color(theme))
    }
}
