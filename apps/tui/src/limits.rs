//! The client library's limits, drawn in a terminal: its forms as spans, a meter as a line of cells, and a window as a
//! row, or over a meter of its own.

use crate::fit::columns;
use crate::theme::toned;
use lithium_client::limits::{Form, Gauge, filled};
use lithium_client::palette::Tone;
use opentui::prelude::*;
use opentui::style::Span;

type Line = Vec<Span<'static>>;

/// As "100%".
const PERCENT: usize = 4;

const GAP: usize = 2;

/// Narrower than this, a row's meter is left out.
const METER_LEAST: usize = 6;

pub fn spans(Form(parts): &Form, theme: &Theme) -> Vec<Span<'static>> {
    parts.iter().map(|(text, tone)| text.clone().fg(toned(theme, *tone))).collect()
}

/// `width` columns, the part used in its tone.
pub fn meter(width: usize, percent: u8, tone: Tone, theme: &Theme) -> Line {
    let used = filled(width, percent);
    vec!["━".repeat(used).fg(toned(theme, tone)), "━".repeat(width - used).fg(theme.track)]
}

/// The columns that windows drawn under one another share, so that their names, how much of each is used, their meters
/// and when they reset line up.
pub struct Grid {
    inside: usize,
    named: usize,
    reset: usize,
}

impl Grid {
    /// `inside` columns wide, for `rows` and for `heads`, which share its first columns alone.
    pub fn new<'a>(
        app: &App,
        inside: usize,
        rows: impl IntoIterator<Item = &'a Gauge>,
        heads: impl IntoIterator<Item = &'a Gauge>,
    ) -> Self {
        let (mut named, mut reset) = (0, 0);
        for gauge in rows {
            named = named.max(columns(app, &gauge.name));
            reset = reset.max(gauge.reset.as_deref().map_or(0, |reset| columns(app, reset)));
        }
        for gauge in heads {
            named = named.max(columns(app, &gauge.name));
        }
        Self { inside, named, reset }
    }

    /// The window's name and how much of it is used, with when it resets at the right, over a meter as wide as the
    /// grid.
    pub fn head(&self, app: &App, gauge: Gauge) -> Vec<Line> {
        let theme = app.theme();
        let mut line = self.figure(app, &gauge, &theme);
        let meter = gauge.used.map(|(used, tone)| meter(self.inside, used, tone, &theme));
        let reset = gauge.reset.map(|reset| (self.inside.checked_sub(width(app, &line) + columns(app, &reset)), reset));
        match reset {
            Some((Some(gap), reset)) if gap >= GAP => {
                line.extend([" ".repeat(gap).into(), reset.fg(theme.muted)]);
                [line].into_iter().chain(meter).collect()
            }
            Some((_, reset)) => [line].into_iter().chain(meter).chain([vec![reset.fg(theme.muted)]]).collect(),
            None => [line].into_iter().chain(meter).collect(),
        }
    }

    /// In one row: the window's name, how much of it is used, a meter of that where there is room for one, and when it
    /// resets, which goes under the row where there is none for it.
    pub fn row(&self, app: &App, gauge: Gauge) -> Vec<Line> {
        let theme = app.theme();
        let mut line = self.figure(app, &gauge, &theme);
        let text = self.named + GAP + PERCENT;
        let below = text + GAP + self.reset > self.inside;
        let beside = if below || self.reset == 0 { 0 } else { GAP + self.reset };
        let room = self.inside.saturating_sub(text + beside + GAP);
        if let Some((used, tone)) = gauge.used.filter(|_| room >= METER_LEAST) {
            line.push(" ".repeat(GAP).into());
            line.extend(meter(room, used, tone, &theme));
        }
        match gauge.reset {
            Some(reset) if below => vec![line, vec![reset.fg(theme.muted)]],
            Some(reset) => {
                let gap = self.inside.saturating_sub(width(app, &line) + columns(app, &reset));
                line.extend([" ".repeat(gap).into(), reset.fg(theme.muted)]);
                vec![line]
            }
            None => vec![line],
        }
    }

    /// The first columns: the name, and how much is used where that is known.
    fn figure(&self, app: &App, gauge: &Gauge, theme: &Theme) -> Line {
        let name = format!("{}{}", gauge.name, " ".repeat(self.named - columns(app, &gauge.name)));
        let (figure, tone) = gauge.figure().unwrap_or((String::new(), Tone::Muted));
        vec![name.fg(theme.muted), " ".repeat(GAP).into(), format!("{figure:>PERCENT$}").fg(toned(theme, tone))]
    }
}

fn width(app: &App, line: &[Span<'_>]) -> usize {
    line.iter().map(|span| columns(app, &span.content)).sum()
}
