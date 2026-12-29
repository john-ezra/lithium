//! What the usage dialog shows, apart from drawing: what every machine of the group is asked for and which it leaves
//! out, the figures added up for each stretch of time, and the words and tones each part is told in. Both apps draw
//! from this, so that they can never show different numbers. The limits it shows are [`crate::limits`]'.

mod chart;
mod figures;
mod hourly;
mod spent;

pub use chart::{Axis, Chart};
pub use figures::{Calendar, Figures, Past, Sum};
pub use hourly::{Cached, HourUsage, Hourly};
pub use spent::{BrokenDown, NOTHING_COUNTED, Part, ProviderRow, Row, Spent, Total, Types};

use crate::amounts::clock;
use crate::data::UsageReport;
use crate::machine::Machine;
use crate::response::usage::GroupUsage;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use std::collections::HashSet;

/// The views of the dialog, in the order Tab steps through them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Limits,
    Cost,
    Tokens,
}

impl Tab {
    pub const ALL: [Self; 3] = [Self::Limits, Self::Cost, Self::Tokens];

    pub fn name(self) -> &'static str {
        match self {
            Self::Limits => "Limits",
            Self::Cost => "Cost",
            Self::Tokens => "Tokens",
        }
    }

    /// What the key that goes to it is named.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Limits => "limits",
            Self::Cost => "cost",
            Self::Tokens => "tokens",
        }
    }

    /// What the view counts, where it counts.
    pub fn measure(self) -> Option<Measure> {
        match self {
            Self::Limits => None,
            Self::Cost => Some(Measure::Cost),
            Self::Tokens => Some(Measure::Tokens),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    Cost,
    Tokens,
}

impl Measure {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cost => "cost",
            Self::Tokens => "tokens",
        }
    }

    /// In billionths of a dollar or in tokens. What has no price counts as none of the cost.
    pub fn of(self, sum: &Sum) -> u64 {
        match self {
            Self::Cost => sum.cost.map_or(0, |cost| cost.total()),
            Self::Tokens => sum.tokens.total(),
        }
    }

    pub fn said(self, amount: u64) -> String {
        match self {
            Self::Cost => crate::amounts::dollars(amount),
            Self::Tokens => crate::amounts::tokens(amount),
        }
    }
}

/// What the breakdown under the chart lists a row for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Breakdown {
    #[default]
    Model,
    /// Each bar of the chart: an hour, a day or a week.
    Bar,
}

/// What the dialog shows: its view, the stretch of time, and the breakdown, as the user's keys and clicks move them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Chosen {
    pub tab: Tab,
    pub past: Past,
    pub breakdown: Breakdown,
}

impl Chosen {
    /// `on` views along, round from the last to the first.
    pub fn beside(&self, on: usize) -> Tab {
        let at = Tab::ALL.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        Tab::ALL[(at + on) % Tab::ALL.len()]
    }

    /// The view before the one shown, round from the first to the last.
    pub fn before(&self) -> Tab {
        self.beside(Tab::ALL.len() - 1)
    }

    pub fn turn_breakdown(&mut self) {
        self.breakdown = match self.breakdown {
            Breakdown::Model => Breakdown::Bar,
            Breakdown::Bar => Breakdown::Model,
        };
    }

    /// `by` stretches along, stopping at the shortest and the longest.
    pub fn step_past(&mut self, by: isize) {
        let at = Past::ALL.iter().position(|past| *past == self.past).unwrap_or(0);
        if let Some(past) = at.checked_add_signed(by).and_then(|at| Past::ALL.get(at)) {
            self.past = *past;
        }
    }

    /// What the key that turns the breakdown is named: the breakdown it turns to.
    pub fn turns_to(&self) -> &'static str {
        match self.breakdown {
            Breakdown::Model => self.past.by(),
            Breakdown::Bar => "by model",
        }
    }
}

/// What every machine was asked for when the dialog opened, and what has come back, each answer known by the ticket
/// `T` it was asked under.
pub struct Asked<T> {
    calendar: Calendar,
    group: GroupUsage,
    waiting: Vec<(T, Option<String>)>,
}

/// What came of a machine's asking.
pub enum Came {
    Reported(UsageReport),
    /// Its figures are left out, for the reason given in words for the user.
    Failed(String),
    /// An answer that says nothing of its figures.
    Other,
}

/// Said of a member the group has not listed, which so far has no figures to give.
const UNCONFIRMED: &str = "no figures have been confirmed";

impl<T: PartialEq> Asked<T> {
    /// Asks each machine, given as it is named in the group, for its figures since the first bar of the longest
    /// stretch, as of `now` in seconds since the Unix epoch and in this machine's time zone. A member the group has not
    /// `listed` is left out rather than asked.
    pub fn now(
        now: u64,
        machines: Vec<(Machine, Option<String>)>,
        listed: &HashSet<Machine>,
        mut ask: impl FnMut(Machine, Vec<u64>) -> Result<T, String>,
    ) -> Self {
        let now = i64::try_from(now).ok().and_then(|now| Timestamp::from_second(now).ok());
        let calendar = Calendar::new(&now.unwrap_or_else(Timestamp::now).to_zoned_datetime(TimeZone::system()));
        let (mut waiting, mut group) = (Vec::new(), GroupUsage::default());
        for (machine, name) in machines {
            if machine != Machine::HERE && !listed.contains(&machine) {
                group.failed(name, UNCONFIRMED.into());
                continue;
            }
            match ask(machine, calendar.starts()) {
                Ok(ticket) => waiting.push((ticket, name)),
                Err(error) => group.failed(name, error),
            }
        }
        Self { calendar, group, waiting }
    }

    /// Takes what came of the ticket, and says whether it was one this asked under.
    pub fn answered(&mut self, ticket: &T, came: Came) -> bool {
        let Some(at) = self.waiting.iter().position(|(waiting, _)| waiting == ticket) else { return false };
        let (_, name) = self.waiting.remove(at);
        match came {
            Came::Reported(report) => self.group.received(name, report),
            Came::Failed(reason) => self.group.failed(name, reason),
            Came::Other => {}
        }
        true
    }

    /// Each ticket still unanswered.
    pub fn waiting(&self) -> impl Iterator<Item = &T> {
        self.waiting.iter().map(|(ticket, _)| ticket)
    }

    /// A sentence for each machine whose figures are left out and why, each included from an older listing, and those
    /// still to answer.
    pub fn sources(&self) -> Vec<String> {
        let name = |owner: Option<&str>| owner.unwrap_or("This machine").to_owned();
        let missing = self.group.missing().map(|(owner, why)| format!("{} is not included. {why}.", name(owner)));
        let cached = self
            .group
            .cached()
            .map(|(owner, at)| format!("{owner} included from the last listing at {}.", clock(at / 1000)));
        let names: Vec<_> = self.waiting.iter().map(|(_, owner)| name(owner.as_deref())).collect();
        let waiting = (!names.is_empty()).then(|| format!("Waiting for {}.", names.join(", ")));
        missing.chain(cached).chain(waiting).collect()
    }

    /// What the machines that answered used in the stretch, as the view counts it, broken down as chosen. `None` until
    /// one has answered; [`NOTHING_COUNTED`] where they used nothing in it.
    pub fn spent(&self, chosen: &Chosen, measure: Measure) -> Option<Result<Spent, &'static str>> {
        if self.group.reports().len() == 0 {
            return None;
        }
        let figures = Figures::of(&self.calendar, self.group.reports(), chosen.past);
        Some(Spent::of(&figures, chosen.past, measure, chosen.breakdown).ok_or(NOTHING_COUNTED))
    }
}
