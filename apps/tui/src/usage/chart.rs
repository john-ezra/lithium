//! Bars drawn in text.

use super::Line;
use super::figures::Sum;
use super::spent::Measure;
use crate::fit::columns;
use opentui::prelude::*;
use opentui::style::Span;

/// Even, so that the line half way up falls between two of them.
const ROWS: usize = 8;
const HALF: usize = ROWS / 2;

/// What a row divides into.
const EIGHTHS: usize = 8;

const BLOCKS: [&str; EIGHTHS] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// Along the top of its row.
const LINE: &str = "▔";

/// In billionths of a dollar.
const CENT: u64 = 10_000_000;

pub struct Chart {
    /// Left to right, each from the bottom up.
    pub bars: Vec<Vec<(Sum, Color)>>,
    /// Under the first bar, the middle one, and the last.
    pub labels: [String; 3],
}

#[derive(Default)]
struct Axis {
    top: u64,
    most: String,
    half: String,
}

impl Axis {
    fn width(&self, app: &App) -> usize {
        columns(app, &self.most).max(columns(app, &self.half))
    }
}

impl Chart {
    fn axis(&self, measure: Measure) -> Axis {
        let tallest = self.bars.iter().map(|bar| bar.iter().map(|(sum, _)| measure.of(sum)).sum()).max().unwrap_or(0);
        if tallest == 0 {
            return Axis::default();
        }
        let top = scale(tallest, if measure == Measure::Cost { CENT } else { 1 });
        let label = |amount| measure.said(amount).trim_end_matches(".00").to_owned();
        Axis { top, most: label(top), half: label(top / 2) }
    }

    /// Nothing where there is nothing to show or the bars do not fit.
    pub fn lines(&self, app: &App, width: usize, measure: Measure) -> Vec<Line> {
        let theme = app.theme();
        let cost = self.axis(Measure::Cost);
        let tokens = self.axis(Measure::Tokens);
        let side = cost.width(app).max(tokens.width(app));
        let Axis { top, most, half } = match measure {
            Measure::Cost => cost,
            Measure::Tokens => tokens,
        };
        let slot = width.saturating_sub(side + 1) / self.bars.len().max(1);
        if slot == 0 || top == 0 {
            return Vec::new();
        }
        let gap = (slot / 4).max(usize::from(slot > 1));
        let plot = slot * self.bars.len() - gap;
        let named = |name: &str| format!("{name:>side$} ").fg(theme.muted);
        let tops: Vec<Vec<(usize, Color)>> = self.bars.iter().map(|bar| tops(bar, top, measure)).collect();
        let mut lines = Vec::new();
        for row in (0..ROWS).rev() {
            let (name, empty) = match row + 1 {
                ROWS => (most.as_str(), LINE),
                HALF => (half.as_str(), LINE),
                _ => ("", " "),
            };
            let mut line = vec![named(name)];
            for (at, tops) in tops.iter().enumerate() {
                line.push(cell(tops, row * EIGHTHS, slot - gap, empty, &theme));
                let last = at + 1 == self.bars.len();
                line.push(empty.repeat(if last { 0 } else { gap }).fg(theme.track));
            }
            lines.push(line);
        }
        lines.push(vec![named("0"), LINE.repeat(plot).fg(theme.track)]);
        lines.push(vec![named(""), self.under(app, slot, plot).fg(theme.muted)]);
        lines
    }

    fn under(&self, app: &App, slot: usize, plot: usize) -> String {
        let [first, middle, last] = &self.labels;
        let mut under = first.clone();
        let last_at = plot.saturating_sub(columns(app, last));
        for (label, at) in [(middle, self.bars.len() / 2 * slot), (last, last_at)] {
            let used = columns(app, &under);
            let fits = at > used && (at + columns(app, label) < last_at || at == last_at);
            if fits {
                under.push_str(&" ".repeat(at - used));
                under.push_str(label);
            }
        }
        under
    }
}

/// The least round number of units that holds `tallest`, whose half is round too.
fn scale(tallest: u64, unit: u64) -> u64 {
    let mut step = unit;
    while step.saturating_mul(10) < tallest {
        step = step.saturating_mul(10);
    }
    [2, 4, 6, 8, 10].map(|steps| step.saturating_mul(steps)).into_iter().find(|top| *top >= tallest).unwrap_or(tallest)
}

/// Where each part of a bar ends, in eighths of a row from the bottom. A bar of anything at all shows.
fn tops(bar: &[(Sum, Color)], top: u64, measure: Measure) -> Vec<(usize, Color)> {
    let mut held: u64 = 0;
    let mut tops: Vec<(usize, Color)> = Vec::new();
    for (sum, color) in bar {
        held += measure.of(sum);
        let share = u128::from(held) * (ROWS * EIGHTHS) as u128 / u128::from(top.max(1));
        tops.push(((share as usize).max(usize::from(held > 0)), *color));
    }
    tops
}

/// One row of one bar, from `floor` up. Text holds two colors at most, so the least of three in a row gives way.
fn cell(tops: &[(usize, Color)], floor: usize, width: usize, empty: &str, theme: &Theme) -> Span<'static> {
    let (mut parts, mut from): (Vec<(usize, Option<Color>)>, _) = (Vec::new(), floor);
    let ends = tops.iter().map(|(top, color)| (*top, Some(*color))).chain([(usize::MAX, None)]);
    for (end, color) in ends {
        let to = end.clamp(from, floor + EIGHTHS);
        if to > from {
            parts.push((to - from, color));
        }
        from = to;
    }
    while parts.len() > 2
        && let Some(least) = (0..parts.len()).min_by_key(|at| parts[*at].0)
    {
        let (height, _) = parts.remove(least);
        parts[least.saturating_sub(1)].0 += height;
    }
    match parts[..] {
        [(height, Some(color))] | [(height, Some(color)), (_, None)] => BLOCKS[height - 1].repeat(width).fg(color),
        [(height, Some(color)), (_, Some(over))] => BLOCKS[height - 1].repeat(width).fg(color).bg(over),
        _ => empty.repeat(width).fg(theme.track),
    }
}

/// One bar shared out between the parts, a column apart, with any part at all showing.
pub fn shared(width: usize, parts: &[(u64, Color)]) -> Line {
    let whole: u64 = parts.iter().map(|(amount, _)| amount).sum();
    let room = (width + 1).saturating_sub(parts.len());
    let share = |amount: u64| (u128::from(amount) * room as u128 / u128::from(whole.max(1))) as usize;
    let mut widths: Vec<usize> = parts.iter().map(|(amount, _)| share(*amount).max(1)).collect();
    let others: usize = widths.iter().sum::<usize>() - widths.iter().max().unwrap_or(&0);
    if let Some(widest) = widths.iter_mut().max() {
        *widest = room.saturating_sub(others);
    }
    let mut line = Line::new();
    for ((_, color), width) in parts.iter().zip(widths) {
        if !line.is_empty() {
            line.push(" ".into());
        }
        line.push("━".repeat(width).fg(*color));
    }
    line
}
