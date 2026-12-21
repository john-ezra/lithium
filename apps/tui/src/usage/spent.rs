//! The client library's Cost and Tokens views, laid out in lines of text.

use super::chart::{self, shared};
use super::{GAP, Line};
use crate::fit::{columns, cut_end, one_line};
use crate::theme::toned;
use lithium_client::palette::Tone;
use lithium_client::usage::{Breakdown, Measure, Row, Spent};
use opentui::prelude::*;
use opentui::style::Span;

pub struct Drawn<'a> {
    pub app: &'a App,
    pub inside: usize,
    pub spent: &'a Spent,
    pub measure: Measure,
}

impl Drawn<'_> {
    /// With the place of the line a click on which changes the breakdown.
    pub fn lines(&self) -> (Vec<Line>, usize) {
        let chart = chart::lines(&self.spent.chart, self.app, self.inside, self.measure);
        let parts = [self.total(), chart, self.providers(), self.totals(), self.types()];
        let mut lines = Vec::new();
        for part in parts.into_iter().filter(|part| !part.is_empty()) {
            lines.extend(part);
            lines.push(vec![]);
        }
        let at = lines.len();
        lines.extend(self.broken_down());
        (lines, at)
    }

    fn color(&self, tone: Tone) -> Color {
        toned(&self.app.theme(), tone)
    }

    fn quiet(&self, text: &str) -> Vec<Line> {
        super::said(self.app, text, self.inside)
    }

    fn total(&self) -> Vec<Line> {
        let theme = self.app.theme();
        let total = &self.spent.total;
        vec![
            vec![total.first.clone().fg(theme.foreground).bold(), total.beside.fg(theme.muted)],
            vec![total.under.clone().fg(theme.muted)],
        ]
    }

    fn providers(&self) -> Vec<Line> {
        let theme = self.app.theme();
        let row = |row: &lithium_client::usage::ProviderRow| {
            let name = vec![self.mark(row.tone), row.name.clone().fg(theme.foreground)];
            let cells = vec![
                row.threads.clone().fg(theme.muted),
                row.beside.clone().fg(theme.muted),
                self.share(&row.share),
                row.last.clone().fg(theme.foreground),
            ];
            (name, cells)
        };
        let mut lines = self.table(self.spent.providers.iter().map(row).collect());
        if let Some(note) = self.spent.providers_note {
            lines.extend(self.quiet(note));
        }
        lines
    }

    fn totals(&self) -> Vec<Line> {
        let parts = self.spent.totals.iter().map(|(name, said)| (None, *name, said.clone()));
        [self.heading("Totals")].into_iter().chain(self.run_on(parts.collect())).collect()
    }

    fn types(&self) -> Vec<Line> {
        let Some(types) = &self.spent.types else { return Vec::new() };
        let amounts: Vec<_> = types.parts.iter().map(|part| (part.amount, self.color(part.tone))).collect();
        let named = types.parts.iter().map(|part| (Some(self.color(part.tone)), part.name, part.said.clone()));
        let mut lines = vec![self.heading(types.title), shared(self.inside, &amounts)];
        lines.extend(self.run_on(named.collect()));
        lines
    }

    fn broken_down(&self) -> Vec<Line> {
        let theme = self.app.theme();
        let broken = &self.spent.breakdown;
        let of = |row: &Row| {
            let lit = |measure| if measure == self.measure { theme.foreground } else { theme.muted };
            let cost = row.cost.clone().fg(lit(Measure::Cost));
            vec![cost, self.share(&row.share), row.tokens.clone().fg(lit(Measure::Tokens))]
        };
        let name = |row: &Row| {
            let name = one_line(self.app, &row.name).fg(theme.foreground);
            row.tone.map(|tone| self.mark(tone)).into_iter().chain([name]).collect()
        };
        let rows = broken.rows.iter().map(|row| (name(row), of(row)));
        let chosen = usize::from(broken.chosen == Breakdown::Bar);
        let [model, bar] = [0, 1].map(|at| super::choice(broken.names[at], at == chosen, &theme));
        let heading = self.spread(self.heading("Breakdown"), vec![model, GAP.into(), bar]);
        let quiet = |name: &str| name.to_owned().fg(theme.muted);
        let named = (vec![quiet(broken.names[chosen])], vec![quiet("Cost"), quiet("Share"), quiet("Tokens")]);
        let mut lines = vec![heading];
        lines.extend(self.table([named].into_iter().chain(rows).collect()));
        lines
    }

    fn heading(&self, text: &'static str) -> Line {
        vec![text.fg(self.app.theme().foreground).bold()]
    }

    fn mark(&self, tone: Tone) -> Span<'static> {
        "● ".fg(self.color(tone))
    }

    fn share(&self, share: &Option<String>) -> Span<'static> {
        share.clone().map_or_else(|| "".into(), |share| share.fg(self.app.theme().muted))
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
