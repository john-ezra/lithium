//! What the chart shows: a bar for each hour, day or week of the stretch, each stacked by provider, and the scale of
//! its axis. An app draws it.

use super::{Measure, Sum};
use crate::palette::Tone;

/// In billionths of a dollar.
const CENT: u64 = 10_000_000;

pub struct Chart {
    /// As "Daily cost".
    pub title: String,
    /// Left to right, each from the bottom up, each part in its provider's tone.
    pub bars: Vec<Vec<(Sum, Tone)>>,
    /// Under the first bar, the middle one, and the last.
    pub labels: [String; 3],
}

/// The axis up the chart's side: what its top stands for, and the labels at its top and half way up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Axis {
    /// In the measure's units; 0 where nothing is to show.
    pub top: u64,
    pub most: String,
    pub half: String,
}

impl Chart {
    /// The least round amount that holds the tallest bar and whose half is round too.
    pub fn axis(&self, measure: Measure) -> Axis {
        let tallest = self.bars.iter().map(|bar| bar.iter().map(|(sum, _)| measure.of(sum)).sum()).max().unwrap_or(0);
        if tallest == 0 {
            return Axis::default();
        }
        let top = scale(tallest, if measure == Measure::Cost { CENT } else { 1 });
        let label = |amount| measure.said(amount).trim_end_matches(".00").to_owned();
        Axis { top, most: label(top), half: label(top / 2) }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Tokens;

    #[test]
    fn the_axis_tops_the_tallest_bar_at_the_least_round_amount_whose_half_is_round() {
        let bar = |output| {
            vec![(Sum { tokens: Tokens { output, ..Tokens::NONE }, cost: None, unpriced: false }, Tone::Accent)]
        };
        let chart = |bars| Chart { title: String::new(), bars, labels: Default::default() };
        let tops =
            [7, 10, 11, 21, 4_100, 9_000_001].map(|tallest| chart(vec![bar(1), bar(tallest)]).axis(Measure::Tokens));
        let tops = tops.map(|axis| axis.top);
        assert_eq!(tops, [8, 10, 20, 40, 6_000, 10_000_000]);
        assert_eq!(chart(vec![bar(0), bar(0)]).axis(Measure::Tokens), Axis::default());
    }
}
