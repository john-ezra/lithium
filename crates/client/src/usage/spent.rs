//! What the Cost and Tokens views show of the figures, each part in words and tones, for an app to lay out.

use super::chart::Chart;
use super::figures::{Figures, Past, Sum};
use super::{Breakdown, Measure};
use crate::amounts::{dollars, grouped, tokens};
use crate::limits::provider_name;
use crate::palette::Tone;
use jiff::{ToSpan, ZonedDateTime};

/// Said where the machines that answered used nothing in the stretch.
pub const NOTHING_COUNTED: &str = "Nothing counted in this time. Lithium counts only what its own threads use.";

const UNPRICED: &str = "no price";

/// Top to bottom.
pub struct Spent {
    pub total: Total,
    pub chart: Chart,
    pub providers: Vec<ProviderRow>,
    /// Said under the providers, of one among them.
    pub providers_note: Option<&'static str>,
    /// The processed tokens, then the four kinds they are made of, then what the cache saved where anything has a price.
    pub totals: Vec<(&'static str, String)>,
    /// `None` for the cost where none of it has a price.
    pub types: Option<Types>,
    pub breakdown: BrokenDown,
}

/// The whole, in what the view counts, with what it is beside it, and the other measure and the threads under it.
pub struct Total {
    pub first: String,
    pub beside: &'static str,
    pub under: String,
}

/// One provider's part, in the tone its bars are drawn in.
pub struct ProviderRow {
    pub tone: Tone,
    pub name: String,
    pub threads: String,
    /// The other measure.
    pub beside: String,
    pub share: Option<String>,
    /// What the view counts.
    pub last: String,
}

/// The whole split by type of token.
pub struct Types {
    pub title: &'static str,
    /// Those there are none of are left out.
    pub parts: Vec<Part>,
}

pub struct Part {
    pub name: &'static str,
    pub amount: u64,
    pub said: String,
    pub tone: Tone,
}

pub struct BrokenDown {
    pub chosen: Breakdown,
    /// What each row is, by model and by bar, as the heading's choice and the column name say them.
    pub names: [&'static str; 2],
    pub rows: Vec<Row>,
}

/// A model, in its provider's tone, or one bar's time, with what it used.
pub struct Row {
    pub tone: Option<Tone>,
    pub name: String,
    pub cost: String,
    pub share: Option<String>,
    pub tokens: String,
}

impl Spent {
    /// `None` where nothing was used.
    pub fn of(figures: &Figures, past: Past, measure: Measure, breakdown: Breakdown) -> Option<Self> {
        let all = figures.all()?;
        let of = Of { figures, past, measure, all };
        Some(Self {
            total: of.total(),
            chart: of.chart(),
            providers: of.providers(),
            providers_note: figures
                .by(|_, used| used.provider == "antigravity")
                .contains_key(&true)
                .then_some("Antigravity does not say what its own subagents use."),
            totals: of.totals(),
            types: of.types(),
            breakdown: of.broken_down(breakdown),
        })
    }
}

struct Of<'a> {
    figures: &'a Figures<'a>,
    past: Past,
    measure: Measure,
    all: Sum,
}

impl Of<'_> {
    fn total(&self) -> Total {
        let all = &self.all;
        let estimate = match all.cost {
            None => "",
            Some(_) if all.unpriced => " API estimate, part has no price",
            Some(_) => " API estimate",
        };
        let (cost, used) = (cost(all), format!("{} tokens", tokens(all.tokens.total())));
        let threads = threads(self.figures.all_threads());
        match self.measure {
            Measure::Cost => Total { first: cost, beside: estimate, under: format!("{used} · {threads}") },
            Measure::Tokens => Total { first: used, beside: "", under: format!("{cost}{estimate} · {threads}") },
        }
    }

    fn chart(&self) -> Chart {
        let mut bars = vec![Vec::new(); self.figures.bars.len()];
        for ((bar, provider), sum) in self.figures.by(|bar, used| (bar, Provider::of(&used.provider))) {
            bars[bar].push((sum, provider.tone()));
        }
        let label = |bar: usize| self.figures.bars.get(bar).map_or(String::new(), |begins| self.begins(begins));
        let count = self.figures.bars.len();
        let title = format!("{} {}", self.past.bars().0, self.measure.name());
        Chart { title, bars, labels: [label(0), label(count / 2), label(count.saturating_sub(1))] }
    }

    fn begins(&self, at: &ZonedDateTime) -> String {
        at.strftime(if self.past == Past::Day { "%H:%M" } else { "%b %-d" }).to_string()
    }

    fn providers(&self) -> Vec<ProviderRow> {
        let sums = self.figures.by(|_, used| Provider::of(&used.provider));
        let row = |(provider, sum): (&Provider, &Sum)| {
            let (cost, used) = (cost(sum), format!("{} tokens", tokens(sum.tokens.total())));
            let (beside, last) = match self.measure {
                Measure::Cost => (used, cost),
                Measure::Tokens => (cost, used),
            };
            ProviderRow {
                tone: provider.tone(),
                name: provider_name(provider.kind).to_owned(),
                threads: threads(self.figures.threads(provider.kind)),
                beside,
                share: self.share(sum),
                last,
            }
        };
        sums.iter().map(row).collect()
    }

    fn totals(&self) -> Vec<(&'static str, String)> {
        let of = self.all.tokens;
        let mut parts = vec![
            ("Processed", tokens(of.total())),
            ("Cached input", tokens(of.cache_read)),
            ("Uncached input", tokens(of.input)),
            ("Cache writes", tokens(of.cache_write)),
            ("Output", tokens(of.output)),
        ];
        parts.extend(self.all.cost.map(|cost| ("Cache savings", dollars(cost.saved))));
        parts
    }

    /// Where a provider did not say how much of its output was thinking, the output is told whole.
    fn types(&self) -> Option<Types> {
        let (input, read, write, thinking, output) =
            (Tone::Shade(50), Tone::Shade(28), Tone::Shade(70), Tone::Shade(85), Tone::Shade(100));
        let used = self.all.tokens;
        let parts = match (self.measure, self.all.cost) {
            (Measure::Cost, None) => return None,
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
        let parts = parts.into_iter().filter(|(_, amount, _)| *amount > 0);
        let parts = parts.map(|(name, amount, tone)| Part { name, amount, said: self.measure.said(amount), tone });
        let title = match self.measure {
            Measure::Cost => "Cost by type",
            Measure::Tokens => "Tokens by type",
        };
        Some(Types { title, parts: parts.collect() })
    }

    /// The most first, or the latest, with nothing said of a time nothing was used in.
    fn broken_down(&self, chosen: Breakdown) -> BrokenDown {
        let row = |tone, name, sum: &Sum| Row {
            tone,
            name,
            cost: cost(sum),
            share: self.share(sum),
            tokens: tokens(sum.tokens.total()),
        };
        let rows = match chosen {
            Breakdown::Model => {
                let sums = self.figures.by(|_, used| (Provider::of(&used.provider), used.model.as_str()));
                let mut sums: Vec<_> = sums.into_iter().collect();
                sums.sort_by_key(|(_, sum)| std::cmp::Reverse((self.measure.of(sum), sum.tokens.total())));
                sums.iter()
                    .map(|((provider, model), sum)| row(Some(provider.tone()), (*model).to_owned(), sum))
                    .collect()
            }
            Breakdown::Bar => {
                let sums = self.figures.by(|bar, _| bar);
                sums.iter().rev().map(|(bar, sum)| row(None, self.covers(self.figures.bars[*bar]), sum)).collect()
            }
        };
        BrokenDown { chosen, names: ["Model", self.past.bars().1], rows }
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

    /// `None` where the whole is nothing, or of the cost where this part has no price.
    fn share(&self, sum: &Sum) -> Option<String> {
        let (part, whole) = (self.measure.of(sum), self.measure.of(&self.all));
        let unknown = whole == 0 || self.measure == Measure::Cost && sum.cost.is_none();
        (!unknown).then(|| format!("{:.1}%", part as f64 / whole as f64 * 100.0))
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
    fn tone(self) -> Tone {
        match self.place {
            0 => Tone::Accent,
            1 => Tone::Foreground,
            2 => Tone::Muted,
            _ => Tone::Border,
        }
    }
}
